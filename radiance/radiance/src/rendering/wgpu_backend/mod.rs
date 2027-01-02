use crate::scene::{IEntityExt, ISceneExt};
mod factory;
mod fullscreen;
mod pipeline;
mod ui;
#[path = "../vulkan/uniform_buffers.rs"]
mod uniform_buffers;

use super::*;
use crate::{
    comdef::IScene,
    imgui::{ImguiContext, ImguiFrame},
    math::{Mat44, Vec3},
    scene::{CoreScene, Viewport},
};
use crosscom::ComRc;
pub(super) use factory::WgpuRenderObject;
use factory::{GpuFactory, GpuTexture};
use pipeline::{Draw, Pipelines};
use std::{cell::RefCell, rc::Rc};
use uniform_buffers::{PerFrameUniformBuffer, PerInstanceUniformBuffer};
use wasm_bindgen::JsValue;
use wgpu::*;

struct Context {
    surface: Surface<'static>,
    config: SurfaceConfiguration,
    device: Device,
    queue: Queue,
}
thread_local! { static READY: RefCell<Option<Context>> = const { RefCell::new(None) }; }

pub async fn initialize_webgpu(canvas: web_sys::OffscreenCanvas) -> Result<(), JsValue> {
    let width = canvas.width();
    let height = canvas.height();
    let instance = Instance::new(InstanceDescriptor {
        backends: Backends::BROWSER_WEBGPU,
        ..InstanceDescriptor::new_without_display_handle()
    });
    let err = |e: &dyn std::fmt::Display| JsValue::from_str(&e.to_string());
    let surface = instance
        .create_surface(SurfaceTarget::OffscreenCanvas(canvas))
        .map_err(|e| err(&e))?;
    let adapter = instance
        .request_adapter(&RequestAdapterOptions {
            compatible_surface: Some(&surface),
            ..Default::default()
        })
        .await
        .map_err(|e| err(&e))?;
    let (device, queue) = adapter
        .request_device(&DeviceDescriptor::default())
        .await
        .map_err(|e| err(&e))?;
    let mut config = surface
        .get_default_config(&adapter, width, height)
        .ok_or_else(|| JsValue::from_str("WebGPU surface unsupported"))?;
    if surface
        .get_capabilities(&adapter)
        .usages
        .contains(TextureUsages::COPY_SRC)
    {
        config.usage |= TextureUsages::COPY_SRC;
    }
    surface.configure(&device, &config);
    READY.with(|r| {
        r.replace(Some(Context {
            surface,
            config,
            device,
            queue,
        }))
    });
    Ok(())
}

fn extent(w: u32, h: u32) -> Extent3d {
    Extent3d {
        width: w,
        height: h,
        depth_or_array_layers: 1,
    }
}
fn depth(device: &Device, w: u32, h: u32) -> TextureView {
    device
        .create_texture(&TextureDescriptor {
            label: Some("scene depth"),
            size: extent(w, h),
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: TextureFormat::Depth24Plus,
            usage: TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
            texture_binding_view_dimension: None,
        })
        .create_view(&TextureViewDescriptor::default())
}
fn bytes<T>(v: &T) -> &[u8] {
    unsafe { std::slice::from_raw_parts((v as *const T).cast(), std::mem::size_of::<T>()) }
}
fn slice_bytes<T>(v: &[T]) -> &[u8] {
    unsafe { std::slice::from_raw_parts(v.as_ptr().cast(), std::mem::size_of_val(v)) }
}

pub struct WgpuRenderingEngine {
    ctx: Context,
    factory: Rc<GpuFactory>,
    pipelines: Pipelines,
    ui: ui::UiRenderer,
    fullscreen: fullscreen::Fullscreen,
    effect: Option<CustomFullscreenEffect>,
    capture: Rc<RefCell<Capture>>,
    depth: TextureView,
    quads: Vec<ClipSpaceQuadDraw>,
    outcome: Option<FrameOutcome>,
    start: web_time::Instant,
}

impl WgpuRenderingEngine {
    pub fn new(
        imgui: &ImguiContext,
        _options: RenderingEngineOptions,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let ctx = READY
            .with(|r| r.borrow_mut().take())
            .ok_or("WebGPU not initialized")?;
        let factory = Rc::new(GpuFactory::new(
            ctx.device.clone(),
            ctx.queue.clone(),
            ctx.config.format,
        ));
        let pipelines = Pipelines::new(&factory, ctx.config.format);
        let mut ui = ui::UiRenderer::new(&factory, ctx.config.format);
        ui.font(&factory, imgui);
        let depth = depth(&ctx.device, ctx.config.width, ctx.config.height);
        let fullscreen = fullscreen::Fullscreen::new(
            &ctx.device,
            ctx.config.format,
            ctx.config.width,
            ctx.config.height,
        );
        Ok(Self {
            ctx,
            factory,
            pipelines,
            ui,
            fullscreen,
            effect: None,
            capture: Rc::new(RefCell::new(Capture::default())),
            depth,
            quads: vec![],
            outcome: None,
            start: web_time::Instant::now(),
        })
    }
    fn prepare(
        &self,
        scene: Option<&ComRc<IScene>>,
        primary: bool,
    ) -> (PerFrameUniformBuffer, Vec<Draw>) {
        use scene_preparer::{PrimaryViewTraversal, basic_main_order};
        let mut draws = Vec::new();
        let mut frame = PerFrameUniformBuffer::new(&Mat44::new_identity(), &Mat44::new_identity());
        if let Some(scene) = scene {
            let core = scene.inner::<CoreScene>();
            let camera = core.camera();
            let frustum = camera.frustum();
            let preparer = core.scene_preparer();
            let traversal =
                PrimaryViewTraversal::begin(Some(preparer.as_ref()), &camera, &frustum, primary);
            let eye = camera.transform().position();
            let lighting = core.lighting();
            frame = PerFrameUniformBuffer::new(
                &Mat44::inversed(camera.transform().matrix()),
                camera.projection_matrix(),
            );
            let lights: Vec<_> = lighting
                .lights
                .iter()
                .map(|l| ([l.position.x, l.position.y, l.position.z], l.color, l.range))
                .collect();
            let scene_lights: Vec<_> = lighting.lights.iter().filter_map(|l| l.shading).collect();
            frame.set_lighting(lighting.ambient, &lights);
            frame.set_sun(
                lighting
                    .sun
                    .map(|s| ([s.direction.x, s.direction.y, s.direction.z], s.color)),
            );
            frame.set_fog(lighting.fog);
            frame.set_custom_fog(lighting.custom_fog_params, lighting.custom_fog_color);
            frame.set_custom_params(lighting.custom_frame_params);
            frame.set_emissive_scale(lighting.emissive_scale);
            frame.set_time(
                core.capture_elapsed()
                    .unwrap_or_else(|| self.start.elapsed())
                    .as_secs_f32(),
            );
            for (entity_index, entity) in scene.visible_entities().iter().enumerate() {
                let Some(component) = entity.get_rendering_component() else {
                    continue;
                };
                let mut model = *entity.world_transform().matrix();
                if traversal.visit(entity_index, entity, &mut model) == Some(false) {
                    continue;
                }
                for (object_index, handle) in component.render_objects().iter().enumerate() {
                    let Some(object) = handle.as_wgpu() else {
                        continue;
                    };
                    if object.count.get() == 0 {
                        continue;
                    }
                    let mat = &object.material;
                    let model = if mat.program_spec().billboard_mode() == BillboardMode::ViewAligned
                    {
                        let mut v = *camera.transform().matrix();
                        for row in 0..3 {
                            v[row][3] = model[row][3];
                        }
                        v
                    } else {
                        model
                    };
                    let c = mat
                        .params()
                        .light_sample_point
                        .unwrap_or_else(|| object.local_centroid());
                    let point = Vec3::new(
                        model[0][0] * c[0] + model[0][1] * c[1] + model[0][2] * c[2] + model[0][3],
                        model[1][0] * c[0] + model[1][1] * c[1] + model[1][2] * c[2] + model[1][3],
                        model[2][0] * c[0] + model[2][1] * c[1] + model[2][2] * c[2] + model[2][3],
                    );
                    let params = object.params.get();
                    let instance = PerInstanceUniformBuffer::_new(&model).with_instance_lights(
                        preparer.select_instance_lights(
                            mat.program(),
                            mat.blend(),
                            point,
                            &scene_lights,
                            [
                                if params.uses_vertex_color { 1. } else { 0. },
                                params.custom_opacity.unwrap_or(1.),
                                0.,
                                0.,
                            ],
                        ),
                    );
                    let draw = Draw::new(object.clone(), instance, params);
                    let order = component.transparent_order(object_index);
                    let candidate = RenderCandidate {
                        candidate_index: 0,
                        entity_index,
                        object_index,
                        program: mat.program(),
                        surface_role: mat.program_spec().surface_role(),
                        blend: draw.key.blend,
                        depth: draw.key.depth,
                        cull: mat.cull(),
                        casts_shadow: params.casts_shadow,
                        world_bounds: None,
                        camera_distance_sq: Vec3::sub(&point, &eye).norm2(),
                    };
                    if let Some(coverage) = draw.coverage() {
                        draws.push((
                            RenderCandidate {
                                blend: coverage.key.blend,
                                depth: coverage.key.depth,
                                ..candidate
                            },
                            (false, None),
                            coverage,
                        ));
                    }
                    draws.push((
                        candidate,
                        (params.render_last || order.is_some(), order),
                        draw,
                    ));
                }
            }
            draws.sort_by(|a, b| basic_main_order(&a.0, a.1, &b.0, b.1));
        }
        (frame, draws.into_iter().map(|d| d.2).collect())
    }
}

impl RenderingEngine for WgpuRenderingEngine {
    fn replace_custom_fullscreen_effect(
        &mut self,
        effect: Option<CustomFullscreenEffect>,
    ) -> Option<CustomFullscreenEffect> {
        std::mem::replace(&mut self.effect, effect)
    }
    fn begin_frame(&mut self) {
        self.outcome = None;
        self.quads.clear();
    }
    fn end_frame(&mut self) {}
    fn submit_quads(
        &mut self,
        draws: Vec<ClipSpaceQuadDraw>,
    ) -> Result<(), Vec<ClipSpaceQuadDraw>> {
        self.quads.extend(draws);
        Ok(())
    }
    fn render(&mut self, scene: Option<ComRc<IScene>>, viewport: Viewport, ui_frame: ImguiFrame) {
        let frame = match self.ctx.surface.get_current_texture() {
            CurrentSurfaceTexture::Success(f) | CurrentSurfaceTexture::Suboptimal(f) => f,
            _ => {
                self.outcome = Some(FrameOutcome::SurfaceUnavailable);
                return;
            }
        };
        let target = frame.texture.create_view(&TextureViewDescriptor::default());
        let (uniform, mut draws) = self.prepare(scene.as_ref(), true);
        for quad in self.quads.drain(..) {
            let count = quad.vertices.count() as u32;
            let mut model = Mat44::new_zero();
            for i in 0..4 {
                model[i] = quad.local_to_clip[i];
            }
            let instance =
                PerInstanceUniformBuffer::_new(&model).with_quad_eye_depth(quad.eye_depth);
            let params = *quad.material.params();
            let object = self
                .factory
                .object(quad.vertices, (0..count).collect(), &quad.material);
            draws.push(Draw::new(object, instance, params));
        }
        let mut encoder = self
            .ctx
            .device
            .create_command_encoder(&CommandEncoderDescriptor::default());
        let size = self.view_extent();
        let rect = match viewport {
            Viewport::FullExtent(_) => (0., 0., size.0 as f32, size.1 as f32),
            Viewport::CustomViewport(r) => (r.x, r.y, r.width, r.height),
        };
        let effect = self
            .effect
            .as_ref()
            .filter(|e| self.fullscreen.prepare(&self.ctx.device, e));
        let scene_target = if effect.is_some() {
            self.fullscreen.view()
        } else {
            &target
        };
        self.pipelines.render(
            &self.factory,
            &mut encoder,
            scene_target,
            &self.depth,
            &uniform,
            &draws,
            rect,
            [0., 0., 0., 1.],
            self.start.elapsed().as_millis() as u64,
        );
        if ui_frame.frame_begun && effect.is_some_and(|e| e.capture_ui) {
            self.ui
                .render(&self.factory, &mut encoder, scene_target, size);
        }
        if let Some(effect) = effect {
            self.fullscreen
                .draw(&self.ctx.device, &mut encoder, &target, effect);
        }
        if ui_frame.frame_begun && !effect.is_some_and(|e| e.capture_ui) {
            self.ui.render(&self.factory, &mut encoder, &target, size);
        }
        let capture = if self.ctx.config.usage.contains(TextureUsages::COPY_SRC) {
            Capture::record(
                &self.capture,
                &self.ctx.device,
                &mut encoder,
                &frame.texture,
                size,
            )
        } else {
            None
        };
        self.ctx.queue.submit([encoder.finish()]);
        if let Some(buffer) = capture {
            Capture::finish(self.capture.clone(), buffer, size, self.ctx.config.format);
        }
        self.ctx.queue.present(frame);
        self.outcome = Some(FrameOutcome::Presented);
    }
    fn try_render_scene_to_target(
        &mut self,
        scene: ComRc<IScene>,
        target: &mut dyn RenderTarget,
    ) -> Result<(), RenderTargetError> {
        let target = target
            .as_wgpu_mut()
            .ok_or(RenderTargetError::WrongBackend)?;
        let (uniform, draws) = self.prepare(Some(&scene), false);
        let mut encoder = self
            .ctx
            .device
            .create_command_encoder(&CommandEncoderDescriptor::default());
        let (w, h) = target.extent();
        self.pipelines.render(
            &self.factory,
            &mut encoder,
            &target.color.view,
            &target.depth,
            &uniform,
            &draws,
            (0., 0., w as f32, h as f32),
            target.clear,
            self.start.elapsed().as_millis() as u64,
        );
        self.ctx.queue.submit([encoder.finish()]);
        Ok(())
    }
    fn capture_last_frame(&mut self) -> Option<CapturedFrame> {
        self.capture.borrow().last.clone()
    }
    fn frame_outcome(&self) -> Option<FrameOutcome> {
        self.outcome
    }
    fn view_extent(&self) -> (u32, u32) {
        (self.ctx.config.width, self.ctx.config.height)
    }
    fn confirmed_scene_extent(&self) -> Option<(u32, u32)> {
        Some(self.view_extent())
    }
    fn component_factory(&self) -> Rc<dyn ComponentFactory> {
        self.factory.clone()
    }
    fn update_imgui_font_atlas(&mut self, context: &ImguiContext) {
        self.ui.font(&self.factory, context);
    }
}

pub struct WgpuRenderTarget {
    device: Device,
    images: Rc<RefCell<std::collections::HashMap<usize, Rc<GpuTexture>>>>,
    id: imgui::TextureId,
    color: Rc<GpuTexture>,
    depth: TextureView,
    clear: [f32; 4],
    size: (u32, u32),
    format: TextureFormat,
}
impl WgpuRenderTarget {
    fn new(f: &GpuFactory, w: u32, h: u32) -> Result<Self, RenderTargetError> {
        if w == 0
            || h == 0
            || w > f.device.limits().max_texture_dimension_2d
            || h > f.device.limits().max_texture_dimension_2d
        {
            return Err(RenderTargetError::InvalidExtent {
                width: w,
                height: h,
            });
        }
        let color = Rc::new(GpuTexture::new(
            &f.device,
            w,
            h,
            f.format,
            TextureUsages::TEXTURE_BINDING | TextureUsages::RENDER_ATTACHMENT,
        ));
        let id = f.register(color.clone(), None);
        Ok(Self {
            device: f.device.clone(),
            images: f.images.clone(),
            id,
            color,
            depth: depth(&f.device, w, h),
            clear: [0., 0., 0., 1.],
            size: (w, h),
            format: f.format,
        })
    }
}
impl RenderTarget for WgpuRenderTarget {
    fn clear_color(&self) -> [f32; 4] {
        self.clear
    }
    fn set_clear_color(&mut self, c: [f32; 4]) {
        self.clear = c;
    }
    fn extent(&self) -> (u32, u32) {
        self.size
    }
    fn resize(&mut self, w: u32, h: u32) {
        let _ = self.try_resize(w, h);
    }
    fn try_resize(&mut self, w: u32, h: u32) -> Result<(), RenderTargetError> {
        if self.size == (w, h) {
            return Ok(());
        }
        if w == 0
            || h == 0
            || w > self.device.limits().max_texture_dimension_2d
            || h > self.device.limits().max_texture_dimension_2d
        {
            return Err(RenderTargetError::InvalidExtent {
                width: w,
                height: h,
            });
        }
        self.color = Rc::new(GpuTexture::new(
            &self.device,
            w,
            h,
            self.format,
            TextureUsages::TEXTURE_BINDING | TextureUsages::RENDER_ATTACHMENT,
        ));
        self.images
            .borrow_mut()
            .insert(self.id.id(), self.color.clone());
        self.depth = depth(&self.device, w, h);
        self.size = (w, h);
        Ok(())
    }
    fn imgui_texture_id(&self) -> u64 {
        self.id.id() as u64
    }
    fn as_wgpu_mut(&mut self) -> Option<&mut Self> {
        Some(self)
    }
}
impl Drop for WgpuRenderTarget {
    fn drop(&mut self) {
        self.images.borrow_mut().remove(&self.id.id());
    }
}

/// Headless regression for the original shader ABI and actual GPU draw path.
/// Synthetic texture only; no game assets or surface presentation required.
pub async fn test_webgpu_renderer(
    programs: &[&'static ProgramDesc],
    effect: CustomFullscreenEffect,
) -> Result<String, JsValue> {
    use crate::math::Vec2;
    let err = |e: &dyn std::fmt::Display| JsValue::from_str(&e.to_string());
    let instance = Instance::new(InstanceDescriptor {
        backends: Backends::BROWSER_WEBGPU,
        ..InstanceDescriptor::new_without_display_handle()
    });
    let adapter = instance
        .request_adapter(&RequestAdapterOptions::default())
        .await
        .map_err(|e| err(&e))?;
    let (device, queue) = adapter
        .request_device(&DeviceDescriptor::default())
        .await
        .map_err(|e| err(&e))?;
    let scope = device.push_error_scope(ErrorFilter::Validation);
    let format = TextureFormat::Rgba8Unorm;
    let factory = GpuFactory::new(device.clone(), queue.clone(), format);
    let mut pipelines = Pipelines::new(&factory, format);
    let mut vertices =
        VertexBuffer::new(VertexComponents::POSITION | VertexComponents::TEXCOORD, 3);
    let positions = [
        Vec3::new(-0.5, -0.5, 0.),
        Vec3::new(0.5, -0.5, 0.),
        Vec3::new(0., 0.5, 0.),
    ];
    for (i, p) in positions.iter().enumerate() {
        vertices.set_data(i, Some(p), None, None, Some(&Vec2::new(0., 0.)), None);
    }
    let material = SimpleMaterialDef::create_with_image(
        "webgpu-regression",
        Some(image::RgbaImage::from_pixel(
            1,
            1,
            image::Rgba([20, 210, 210, 255]),
        )),
    )
    .with_blend(BlendMode::Opaque)
    .with_cull(CullMode::None);
    let object = factory.object(vertices, vec![0, 1, 2], &material);
    let mut model = Mat44::new_identity();
    model[0] = [0., -1., 0., 0.1];
    model[1] = [1., 0., 0., 0.2];
    let uniform = PerFrameUniformBuffer::new(&Mat44::new_identity(), &Mat44::new_identity());
    let draws = [Draw::new(
        object,
        PerInstanceUniformBuffer::_new(&model),
        *material.params(),
    )];
    let t = GpuTexture::new(
        &device,
        128,
        128,
        format,
        TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
    );
    let depth = depth(&device, 128, 128);
    // Appraisal draws transparent preview targets through the actual ImGui
    // texture registry. Verify that path, not just rendering to an anonymous
    // GPU texture.
    let mut preview = factory.try_create_preview_target(128, 128).map_err(|e| err(&e))?;
    preview.set_clear_color([0.; 4]);
    let target = preview.as_wgpu_mut().ok_or(JsValue::from_str("preview backend mismatch"))?;
    let mut encoder = device.create_command_encoder(&Default::default());
    pipelines.render(
        &factory, &mut encoder, &target.color.view, &target.depth,
        &uniform, &draws, (0., 0., 128., 128.), target.clear, 0,
    );
    pipelines.render(
        &factory, &mut encoder, &t.view, &depth, &uniform, &[],
        (0., 0., 128., 128.), [0., 0., 0., 1.], 0,
    );
    let mut imgui = imgui::Context::create();
    imgui.set_ini_filename(None);
    imgui.io_mut().display_size = [128., 128.];
    imgui.io_mut().delta_time = 1. / 60.;
    imgui.fonts().build_rgba32_texture();
    let mut glyphs = factory
        .create_glyph_atlas_page([4, 4])
        .map_err(|e| err(&e))?;
    let glyph_id = glyphs.texture_id();
    glyphs
        .upload([2, 2], [2, 2], &[128; 4])
        .map_err(|e| err(&e))?;
    if glyphs.texture_id() != glyph_id {
        return Err(JsValue::from_str("glyph page changed its binding on upload"));
    }
    let draw = imgui.frame().get_background_draw_list();
    draw.add_image(
        imgui::TextureId::new(preview.imgui_texture_id() as usize),
        [0., 0.],
        [128., 128.],
    )
    .build();
    draw.add_image(imgui::TextureId::new(glyph_id.raw()), [0., 0.], [16., 16.])
        .uv_min([0.5, 0.5])
        .build();
    drop(draw);
    ui::UiRenderer::new(&factory, format).render(&factory, &mut encoder, &t.view, (128, 128));
    let read = device.create_buffer(&BufferDescriptor {
        label: None,
        size: 512,
        usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    for (x, y, offset) in [(80, 52, 0), (8, 8, 256)] {
        encoder.copy_texture_to_buffer(
            TexelCopyTextureInfo {
                texture: &t.texture,
                mip_level: 0,
                origin: Origin3d { x, y, z: 0 },
                aspect: TextureAspect::All,
            },
            TexelCopyBufferInfo {
                buffer: &read,
                layout: TexelCopyBufferLayout {
                    offset,
                    bytes_per_row: Some(256),
                    rows_per_image: None,
                },
            },
            extent(1, 1),
        );
    }
    queue.submit([encoder.finish()]);
    if let Some(e) = scope.pop().await {
        return Err(JsValue::from_str(&format!("WebGPU validation: {e:?}")));
    }
    let (tx, rx) = futures_channel::oneshot::channel();
    read.slice(..).map_async(MapMode::Read, move |r| {
        let _ = tx.send(r);
    });
    rx.await.map_err(|e| err(&e))?.map_err(|e| err(&e))?;
    let (pixel, glyph_pixel) = {
        let data = read
            .slice(..)
            .get_mapped_range()
            .map_err(|e| JsValue::from_str(&format!("{e:?}")))?;
        (data[..4].to_vec(), data[256..260].to_vec())
    };
    read.unmap();
    if pixel != [20, 210, 210, 255] {
        return Err(JsValue::from_str(&format!(
            "unexpected renderer pixel {pixel:?}"
        )));
    }
    if glyph_pixel != [128, 128, 128, 255] {
        return Err(JsValue::from_str(&format!(
            "unexpected glyph atlas pixel {glyph_pixel:?}"
        )));
    }
    // Compile and actually submit all PAL3-specific program pipelines, using
    // synthetic geometry and the same binding layout as a real game scene.
    let mut checked = 0;
    for &program in programs {
        let scope = device.push_error_scope(ErrorFilter::Validation);
        let components = program.vertex_components;
        let mut v = VertexBuffer::new(components, 3);
        for (i, pos) in positions.iter().enumerate() {
            v.set_component::<Vec3, _>(i, VertexComponents::POSITION, |p| *p = *pos);
            if components.contains(VertexComponents::NORMAL) {
                v.set_component::<Vec3, _>(i, VertexComponents::NORMAL, |p| {
                    *p = Vec3::new(0., 0., 1.)
                });
            }
            if components.contains(VertexComponents::TEXCOORD) {
                v.set_component::<Vec2, _>(i, VertexComponents::TEXCOORD, |p| {
                    *p = Vec2::new(0.5, 0.5)
                });
            }
            if components.contains(VertexComponents::TEXCOORD2) {
                v.set_component::<Vec2, _>(i, VertexComponents::TEXCOORD2, |p| {
                    *p = Vec2::new(0.5, 0.5)
                });
            }
            if components.contains(VertexComponents::DIFFUSE_ARGB) {
                v.set_component::<u32, _>(i, VertexComponents::DIFFUSE_ARGB, |p| *p = u32::MAX);
            }
        }
        let mat = material.clone().with_program(program);
        let obj = factory.object(v, vec![0, 1, 2], &mat);
        let draws = [Draw::new(
            obj,
            PerInstanceUniformBuffer::_new(&model),
            *mat.params(),
        )];
        let mut encoder = device.create_command_encoder(&Default::default());
        let old_count = pipelines.cached_pipeline_count();
        pipelines.render(
            &factory,
            &mut encoder,
            &t.view,
            &depth,
            &uniform,
            &draws,
            (0., 0., 128., 128.),
            [0., 0., 0., 1.],
            0,
        );
        queue.submit([encoder.finish()]);
        if let Some(e) = scope.pop().await {
            return Err(JsValue::from_str(&format!(
                "{} GPU validation: {e:?}",
                program.id
            )));
        }
        if pipelines.cached_pipeline_count() != old_count + 1 {
            return Err(JsValue::from_str(&format!(
                "{} pipeline missing",
                program.id
            )));
        }
        checked += 1;
    }
    let scope = device.push_error_scope(ErrorFilter::Validation);
    let mut full = fullscreen::Fullscreen::new(&device, format, 128, 128);
    if !full.prepare(&device, &effect) {
        return Err(JsValue::from_str("PAL3 fullscreen shader unavailable"));
    }
    let mut encoder = device.create_command_encoder(&Default::default());
    pipelines.render(
        &factory,
        &mut encoder,
        full.view(),
        &depth,
        &uniform,
        &draws,
        (0., 0., 128., 128.),
        [0., 0., 0., 1.],
        0,
    );
    full.draw(&device, &mut encoder, &t.view, &effect);
    queue.submit([encoder.finish()]);
    if let Some(e) = scope.pop().await {
        return Err(JsValue::from_str(&format!(
            "PAL3 fullscreen GPU validation: {e:?}"
        )));
    }
    Ok(format!(
        "Original shader ABI, real renderer: {pixel:?}; {checked} PAL3 programs, fullscreen and offscreen preview passed"
    ))
}

// WebGPU mapping is asynchronous in a worker; keep an occasional readback for
// the existing synchronous save-thumbnail API. Never wait on the GPU or map
// while the game is running.
#[derive(Default)]
struct Capture {
    last: Option<CapturedFrame>,
    pending: bool,
    at: Option<web_time::Instant>,
}
impl Capture {
    fn stride(width: u32) -> u32 {
        (width * 4).div_ceil(COPY_BYTES_PER_ROW_ALIGNMENT) * COPY_BYTES_PER_ROW_ALIGNMENT
    }
    fn record(
        state: &Rc<RefCell<Self>>,
        device: &Device,
        encoder: &mut CommandEncoder,
        texture: &wgpu::Texture,
        size: (u32, u32),
    ) -> Option<Buffer> {
        let mut st = state.borrow_mut();
        if st.pending || st.at.is_some_and(|last| last.elapsed().as_millis() < 250) {
            return None;
        }
        st.pending = true;
        st.at = Some(web_time::Instant::now());
        let stride = Self::stride(size.0);
        let buffer = device.create_buffer(&BufferDescriptor {
            label: Some("save thumbnail"),
            size: stride as u64 * size.1 as u64,
            usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        encoder.copy_texture_to_buffer(
            TexelCopyTextureInfo {
                texture,
                mip_level: 0,
                origin: Origin3d::ZERO,
                aspect: TextureAspect::All,
            },
            TexelCopyBufferInfo {
                buffer: &buffer,
                layout: TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(stride),
                    rows_per_image: Some(size.1),
                },
            },
            extent(size.0, size.1),
        );
        Some(buffer)
    }
    fn finish(state: Rc<RefCell<Self>>, buffer: Buffer, size: (u32, u32), format: TextureFormat) {
        let read = buffer.clone();
        buffer.slice(..).map_async(MapMode::Read, move |result| {
            let mut state = state.borrow_mut();
            state.pending = false;
            if result.is_err() {
                return;
            }
            if let Ok(mapped) = read.slice(..).get_mapped_range() {
                let mut rgba = Vec::with_capacity(size.0 as usize * size.1 as usize * 4);
                for row in mapped.chunks_exact(Self::stride(size.0) as usize) {
                    rgba.extend_from_slice(&row[..size.0 as usize * 4]);
                }
                if matches!(
                    format,
                    TextureFormat::Bgra8Unorm | TextureFormat::Bgra8UnormSrgb
                ) {
                    for pixel in rgba.chunks_exact_mut(4) {
                        pixel.swap(0, 2);
                    }
                }
                state.last = Some(CapturedFrame {
                    width: size.0,
                    height: size.1,
                    rgba,
                });
            }
            read.unmap();
        });
    }
}
