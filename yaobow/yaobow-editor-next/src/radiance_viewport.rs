use std::{
    cell::{OnceCell, RefCell},
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicU8, Ordering},
    },
    time::Instant,
};

use anyhow::{Context, Result, anyhow};
use ash::vk;
use crosscom::ComRc;
use gpui::{DevicePixels, Pixels, Size};
use gpui_renderer_wgpu::{PreparedGpuSurface, WgpuGpuSurface};
use mini_fs::MiniFs;
use radiance::{
    comdef::{IArmatureComponent, IScene},
    components::mesh::armature::ArmatureComponent,
    math::Vec3,
    rendering::{
        BlendMode, CullMode, HostSceneRenderer, MipmapMode, SamplerDef, SimpleMaterialDef,
        TEXTURED_NO_LIGHT_PROGRAM, TextureStore, VertexBuffer, VertexComponents,
    },
    scene::{CoreEntity, CoreScene, IEntityExt, ISceneExt},
};
use send_wrapper::SendWrapper;
use wgpu::hal::api::Vulkan;

use crate::{
    model_preview::{Framing, ModelClip, ModelData, SceneEntry},
    pal3_model::Pal3Animation,
    vulkan_viewport::{create_target, encoder, extent, tracked_clear},
};

const PENDING: u8 = 0;
const COMPLETE: u8 = 1;
const DISCARDED: u8 = 2;
const CUBE_TEXTURE_NAMESPACE: &str = "editor-next:cube:";

struct Completion(Arc<AtomicU8>);

impl Completion {
    fn complete(self) {
        self.0.store(COMPLETE, Ordering::Release);
    }
}

impl Drop for Completion {
    fn drop(&mut self) {
        // A GPUI frame can be discarded after preparation but before submit.
        let _ = self
            .0
            .compare_exchange(PENDING, DISCARDED, Ordering::Release, Ordering::Relaxed);
    }
}

struct Frame {
    renderer: HostSceneRenderer,
    scene: ComRc<IScene>,
    framing: Option<Framing>,
    outline: Option<Rc<[SceneEntry]>>,
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    device: wgpu::Device,
    initialized: bool,
    completion: Option<Arc<AtomicU8>>,
    recorded_orbit: Option<Orbit>,
    armatures: Vec<ComRc<IArmatureComponent>>,
    embedded_animation: Option<Pal3Animation>,
    recorded_pose: Option<ModelPose>,
    clip_error: bool,
}

impl Drop for Frame {
    fn drop(&mut self) {
        if self
            .completion
            .as_ref()
            .is_some_and(|state| state.load(Ordering::Acquire) == PENDING)
        {
            // Closing a preview or tearing down the window may retire a live slot.
            if let Err(error) = self.device.poll(wgpu::PollType::wait_indefinitely()) {
                eprintln!("retire Radiance viewport at teardown: {error}");
            }
        }
        self.scene.unload();
    }
}

pub fn new() -> Arc<WgpuGpuSurface> {
    surface(None, Rc::default())
}

#[derive(Clone, Copy, PartialEq)]
pub struct Orbit {
    pub yaw: f32,
    pub pitch: f32,
    pub zoom: f32,
}

impl Default for Orbit {
    fn default() -> Self {
        Self {
            yaw: 0.45,
            pitch: 0.16,
            zoom: 1.,
        }
    }
}

#[derive(Default)]
pub struct ModelView {
    orbit: Orbit,
    pub error: Option<String>,
    pub outline: Option<Rc<[SceneEntry]>>,
    pub selected_entity: usize,
    last_paint_size: Option<(Size<Pixels>, f32)>,
    settled: bool,
    pub clip_name: Option<String>,
    pub clip_error: Option<String>,
    pub clip_loading: bool,
    clip: Option<Rc<ModelClip>>,
    playing_since: Option<Instant>,
    time: f32,
}

#[derive(Clone)]
struct ModelPose {
    clip: Rc<ModelClip>,
    time: f32,
}

impl PartialEq for ModelPose {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.clip, &other.clip) && self.time == other.time
    }
}

impl ModelView {
    pub fn set_clip(&mut self, clip: Option<(String, ModelClip)>) {
        let (name, clip) = match clip {
            Some((name, clip)) => (Some(name), Some(Rc::new(clip))),
            None => (None, None),
        };
        self.clip_name = name;
        self.clip = clip;
        self.time = 0.;
        self.playing_since = self.clip.as_ref().map(|_| Instant::now());
        self.clip_error = None;
        self.clip_loading = false;
        self.settled = false;
    }

    pub fn playing(&self) -> bool {
        self.playing_since.is_some()
    }

    pub fn toggle_playing(&mut self) {
        if self.playing() {
            self.pause();
        } else if self.clip.is_some() && self.clip_error.is_none() {
            self.playing_since = Some(Instant::now());
        }
        self.settled = false;
    }

    pub fn pause(&mut self) {
        if let Some(pose) = self.pose() {
            self.time = pose.time;
        }
        self.playing_since = None;
    }

    fn pose(&self) -> Option<ModelPose> {
        let clip = self.clip.clone()?;
        let elapsed = self
            .playing_since
            .map_or(0., |start| start.elapsed().as_secs_f32());
        Some(ModelPose {
            time: (self.time + elapsed) % clip.duration(),
            clip,
        })
    }

    pub fn adjust(&mut self, adjust: impl FnOnce(&mut Orbit)) {
        adjust(&mut self.orbit);
        self.settled = false;
    }

    pub fn needs_frame(&mut self, size: Size<Pixels>, scale: f32) -> bool {
        if self.last_paint_size.replace((size, scale)) != Some((size, scale)) {
            self.settled = false;
        }
        (!self.settled || self.playing())
            && f32::from(size.width) * scale >= 1.
            && f32::from(size.height) * scale >= 1.
    }
}

pub fn model_surface(model: ModelData, view: Rc<RefCell<ModelView>>) -> Arc<WgpuGpuSurface> {
    surface(Some(model), view)
}

fn surface(model: Option<ModelData>, view: Rc<RefCell<ModelView>>) -> Arc<WgpuGpuSurface> {
    let start = Instant::now();
    // GPUI's desktop window renderer invokes and releases the retained
    // surface on the UI thread. Radiance scene state must stay there.
    let state = SendWrapper::new((RefCell::new(None), OnceCell::new(), model, view));
    Arc::new(WgpuGpuSurface(Box::new(move |device, size| {
        let (frame, field_mount, model, view) = &*state;
        let (orbit, pose) = {
            let view = view.borrow();
            (view.orbit, view.pose())
        };
        let result = prepare(
            device,
            size,
            &mut frame.borrow_mut(),
            field_mount,
            start.elapsed().as_secs_f32(),
            model.as_ref(),
            orbit,
            pose.as_ref(),
        );
        match result {
            Err(error) if model.is_some() => {
                view.borrow_mut().error = Some(format!("{error:#}"));
                let (width, height) = extent(device, size)?;
                let texture = create_target(device, width, height, wgpu::TextureUsages::empty());
                let view = texture.create_view(&Default::default());
                Ok(PreparedGpuSurface {
                    commands: vec![tracked_clear(device, &view).finish()],
                    view,
                    on_complete: None,
                })
            }
            Ok(prepared) if model.is_some() => {
                let frame = frame.borrow();
                let mut view = view.borrow_mut();
                view.outline = frame.as_ref().and_then(|frame| frame.outline.clone());
                if frame.as_ref().is_some_and(|frame| frame.clip_error)
                    && !prepared.commands.is_empty()
                {
                    view.pause();
                    view.clip_error = Some(
                        match pose.as_ref().map(|pose| pose.clip.as_ref()) {
                            Some(ModelClip::Embedded { .. }) => {
                                "The model has no embedded animation to sample."
                            }
                            _ => "This animation does not match the model's bone tracks.",
                        }
                        .into(),
                    );
                }
                view.settled = prepared.commands.is_empty()
                    && frame.as_ref().is_some_and(|frame| {
                        frame.recorded_orbit == Some(orbit)
                            && frame.recorded_pose.as_ref() == pose.as_ref()
                            && frame.completion.as_ref().is_some_and(|completion| {
                                completion.load(Ordering::Acquire) == COMPLETE
                            })
                    });
                Ok(prepared)
            }
            result => result,
        }
    })))
}

fn prepare(
    device: &wgpu::Device,
    size: Size<DevicePixels>,
    slot: &mut Option<Frame>,
    field_mount: &OnceCell<Rc<MiniFs>>,
    seconds: f32,
    model: Option<&ModelData>,
    orbit: Orbit,
    pose: Option<&ModelPose>,
) -> Result<PreparedGpuSurface> {
    let (width, height) = extent(device, size)?;
    if slot.as_ref().is_some_and(|frame| frame.device != *device) {
        *slot = None;
    }
    if let Some(frame) = slot.as_mut() {
        device
            .poll(wgpu::PollType::Poll)
            .context("poll Radiance viewport")?;
        let completion = frame
            .completion
            .as_ref()
            .map(|state| state.load(Ordering::Acquire));
        match completion {
            Some(PENDING) => {
                return Ok(PreparedGpuSurface {
                    commands: Vec::new(),
                    view: frame.view.clone(),
                    on_complete: None,
                });
            }
            Some(COMPLETE) if !frame.initialized => {
                // SAFETY: the completion callback follows the submission
                // containing both the initialization and the first draw.
                unsafe { frame.renderer.release_staging() };
                frame.initialized = true;
            }
            _ => {}
        }
        if !frame.initialized
            || (frame.texture.width(), frame.texture.height()) != (width, height)
            || frame
                .recorded_pose
                .as_ref()
                .is_some_and(|old| pose.is_none_or(|pose| !Rc::ptr_eq(&old.clip, &pose.clip)))
        {
            *slot = None;
        } else if completion == Some(COMPLETE)
            && frame.recorded_orbit == Some(orbit)
            && frame.recorded_pose.as_ref() == pose
        {
            return Ok(PreparedGpuSurface {
                commands: Vec::new(),
                view: frame.view.clone(),
                on_complete: None,
            });
        }
    }

    let mut raw = encoder(device, "record Radiance scene");
    // SAFETY: all raw work uses GPUI's device and queue family, and the
    // prepared commands are submitted together by GPUI. The slot retains
    // the scene, attachments and uniforms until wgpu signals completion.
    let ash_device = unsafe {
        device
            .as_hal::<Vulkan>()
            .context("Radiance viewport requires Vulkan")?
            .raw_device()
            .clone()
    };
    let frame = unsafe {
        raw.as_hal_mut::<Vulkan, _, _>(|raw| -> Result<&mut Frame> {
            let commands = raw
                .context("Radiance viewport encoder is not Vulkan")?
                .raw_handle();
            if slot.is_none() {
                *slot = Some(create_frame(
                    device,
                    width,
                    height,
                    commands,
                    model,
                    field_mount,
                )?);
            }
            let frame = slot.as_mut().context("missing Radiance viewport frame")?;
            if let Some(pose) = pose {
                match pose.clip.as_ref() {
                    ModelClip::Skeletal { tracks, .. } => {
                        if !frame
                            .recorded_pose
                            .as_ref()
                            .is_some_and(|old| Rc::ptr_eq(&old.clip, &pose.clip))
                        {
                            frame.clip_error = frame.armatures.is_empty()
                                || frame.armatures.iter().any(|armature| {
                                    armature.inner::<ArmatureComponent>().bones().len()
                                        != tracks.len()
                                });
                            if !frame.clip_error {
                                for armature in &frame.armatures {
                                    ModelClip::install(tracks, armature);
                                }
                            }
                        }
                        if !frame.clip_error {
                            for armature in &frame.armatures {
                                armature
                                    .inner::<ArmatureComponent>()
                                    .seek_sampled_animation(pose.time);
                            }
                            frame.scene.update(0.);
                        }
                    }
                    ModelClip::Embedded { .. } => {
                        frame.clip_error = frame.embedded_animation.is_none();
                        if let Some(animation) = &frame.embedded_animation {
                            animation.sample(pose.time);
                            frame.scene.update(0.);
                        }
                    }
                }
            }
            let mut camera = frame.scene.camera_mut();
            if let Some(framing) = &frame.framing {
                let aspect = frame.texture.width() as f32 / frame.texture.height() as f32;
                let half_tan = 0.42 * aspect.min(1.);
                let distance = framing.radius / half_tan.atan().sin() * 1.15 * orbit.zoom;
                let horizontal = orbit.pitch.cos() * distance;
                let offset = Vec3::new(
                    orbit.yaw.sin() * horizontal,
                    orbit.pitch.sin() * distance,
                    orbit.yaw.cos() * horizontal,
                );
                camera.set_clip_planes(
                    (distance - framing.radius * 1.1).max(framing.radius * 0.01),
                    distance + framing.radius * 2.,
                );
                camera
                    .transform_mut()
                    .set_position(&Vec3::add(&framing.center, &offset))
                    .look_at(&framing.center);
            } else {
                let angle = seconds * 0.65;
                camera
                    .transform_mut()
                    .set_position(&Vec3::new(5. * angle.cos(), 3., 5. * angle.sin()))
                    .look_at(&Vec3::new(0., 0., 0.));
            }
            drop(camera);

            // The tracked clear and raw pass use the same color layout. Order
            // those writes explicitly, as well as reuse of the raw depth image.
            let depth = vk::PipelineStageFlags::EARLY_FRAGMENT_TESTS
                | vk::PipelineStageFlags::LATE_FRAGMENT_TESTS;
            let stages = vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT | depth;
            ash_device.cmd_pipeline_barrier(
                commands,
                stages,
                stages,
                vk::DependencyFlags::empty(),
                &[vk::MemoryBarrier::default()
                    .src_access_mask(
                        vk::AccessFlags::COLOR_ATTACHMENT_WRITE
                            | vk::AccessFlags::DEPTH_STENCIL_ATTACHMENT_WRITE,
                    )
                    .dst_access_mask(
                        vk::AccessFlags::COLOR_ATTACHMENT_WRITE
                            | vk::AccessFlags::DEPTH_STENCIL_ATTACHMENT_WRITE
                            | vk::AccessFlags::DEPTH_STENCIL_ATTACHMENT_READ,
                    )],
                &[],
                &[],
            );
            frame
                .renderer
                .record_scene(&frame.scene, [0.025, 0.045, 0.075, 1.], commands)
                .map_err(|error| anyhow!("record Radiance viewport: {error}"))?;
            Ok(frame)
        })?
    };

    let state = Arc::new(AtomicU8::new(PENDING));
    let completion = Completion(state.clone());
    frame.completion = Some(state);
    frame.recorded_orbit = model.map(|_| orbit);
    frame.recorded_pose = pose.cloned();
    let view = frame.view.clone();
    // wgpu tracks COLOR_TARGET across the raw pass and performs the barrier
    // from the raw attachment write to GPUI's subsequent sampled read.
    Ok(PreparedGpuSurface {
        commands: vec![tracked_clear(device, &view).finish(), raw.finish()],
        view,
        on_complete: Some(Box::new(move || completion.complete())),
    })
}

unsafe fn create_frame(
    device: &wgpu::Device,
    width: u32,
    height: u32,
    commands: vk::CommandBuffer,
    model: Option<&ModelData>,
    field_mount: &OnceCell<Rc<MiniFs>>,
) -> Result<Frame> {
    let usage = if cfg!(test) {
        wgpu::TextureUsages::COPY_SRC
    } else {
        wgpu::TextureUsages::empty()
    };
    let texture = create_target(device, width, height, usage);
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    let (instance, physical, raw_device, image) = unsafe {
        let host = device
            .as_hal::<Vulkan>()
            .context("missing host Vulkan device")?;
        let image = texture
            .as_hal::<Vulkan>()
            .context("missing host Vulkan image")?;
        (
            host.shared_instance().raw_instance().clone(),
            host.raw_physical_device(),
            host.raw_device().clone(),
            image.raw_handle(),
        )
    };
    let renderer = unsafe {
        HostSceneRenderer::new(
            instance,
            physical,
            raw_device,
            Rc::new((device.clone(), texture.clone())),
            image,
            vk::Extent2D { width, height },
            commands,
        )
    }
    .map_err(|error| anyhow!("create Radiance viewport: {error}"))?;
    let aspect = width as f32 / height as f32;
    let (scene, framing, outline, armatures, embedded_animation) = if let Some(model) = model {
        let crate::model_preview::ModelScene {
            scene,
            framing,
            outline,
            armatures,
            embedded_animation,
        } = model.scene(&renderer, field_mount)?;
        {
            let mut camera = scene.camera_mut();
            camera.set_aspect(aspect);
            camera.set_perspective_vertical_half_tan(0.42);
        }
        (scene, Some(framing), outline, armatures, embedded_animation)
    } else {
        let scene = cube(&renderer, aspect);
        TextureStore::evict_named_prefix(CUBE_TEXTURE_NAMESPACE);
        (scene?, None, None, vec![], None)
    };
    renderer.finish_initialization();
    Ok(Frame {
        renderer,
        scene,
        framing,
        outline,
        texture,
        view,
        device: device.clone(),
        initialized: false,
        completion: None,
        recorded_orbit: None,
        armatures,
        embedded_animation,
        recorded_pose: None,
        clip_error: false,
    })
}

fn cube(renderer: &HostSceneRenderer, aspect: f32) -> Result<ComRc<IScene>> {
    let scene = CoreScene::create();
    {
        let mut camera = scene.camera_mut();
        camera.set_aspect(aspect);
        camera.set_clip_planes(0.1, 100.);
        camera.set_perspective_vertical_half_tan(0.42);
    }
    let entity = CoreEntity::create("Viewport cube".into(), true);
    let factory = renderer.factory();
    let mut objects = Vec::new();
    for (face, (axis, side, color)) in [
        (0, 1., [245, 108, 59, 255]),
        (0, -1., [228, 80, 115, 255]),
        (1, 1., [255, 210, 87, 255]),
        (1, -1., [146, 110, 227, 255]),
        (2, 1., [64, 190, 246, 255]),
        (2, -1., [70, 215, 166, 255]),
    ]
    .into_iter()
    .enumerate()
    {
        let mut vertices = VertexBuffer::new(TEXTURED_NO_LIGHT_PROGRAM.vertex_components, 4);
        for (index, uv) in [[0., 0.], [1., 0.], [1., 1.], [0., 1.]]
            .into_iter()
            .enumerate()
        {
            let mut position = [0.; 3];
            position[axis] = side;
            position[(axis + 1) % 3] = 2. * uv[0] - 1.;
            position[(axis + 2) % 3] = 2. * uv[1] - 1.;
            vertices.set_component(index, VertexComponents::POSITION, |p: &mut [f32; 3]| {
                *p = position
            });
            vertices.set_component(index, VertexComponents::TEXCOORD, |p: &mut [f32; 2]| {
                *p = uv
            });
        }
        let texture = image::RgbaImage::from_fn(32, 32, |x, y| {
            let mut pixel = color;
            if (x / 8 + y / 8) % 2 != 0 {
                for channel in &mut pixel[..3] {
                    *channel /= 2;
                }
            }
            image::Rgba(pixel)
        });
        let material = SimpleMaterialDef::create_with_image_and_sampler(
            &format!("{CUBE_TEXTURE_NAMESPACE}{face}"),
            Some(texture),
            SamplerDef {
                anisotropy: false,
                mipmap_mode: MipmapMode::Disabled,
                ..SamplerDef::DEFAULT
            },
        )
        .with_blend(BlendMode::Opaque)
        .with_cull(CullMode::None);
        objects.push(
            factory
                .try_create_render_object(vertices, vec![0, 1, 2, 0, 2, 3], &material, false)
                .map_err(|error| anyhow!("upload viewport cube face: {error}"))?,
        );
    }
    entity.set_rendering_component(Some(Rc::new(factory.create_rendering_component(objects))));
    scene.add_entity(entity);
    scene.update(0.);
    Ok(scene)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{path::Path, time::Duration};

    fn model_drawer() -> Result<
        impl Fn(&ModelData, &mut Option<Frame>, i32, i32, Option<&ModelPose>) -> Result<Vec<u8>>,
    > {
        let (device, queue) = gpui::block_on(async {
            let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
                backends: wgpu::Backends::VULKAN,
                ..wgpu::InstanceDescriptor::new_without_display_handle()
            });
            let adapter = instance
                .request_adapter(&wgpu::RequestAdapterOptions::default())
                .await?;
            adapter
                .request_device(&wgpu::DeviceDescriptor::default())
                .await
                .context("create Vulkan test device")
        })?;
        let field_mount = OnceCell::new();

        Ok(
            move |model: &ModelData,
                  slot: &mut Option<Frame>,
                  width: i32,
                  height: i32,
                  pose: Option<&ModelPose>|
                  -> Result<Vec<u8>> {
                let prepared = prepare(
                    &device,
                    gpui::size(DevicePixels(width), DevicePixels(height)),
                    slot,
                    &field_mount,
                    0.,
                    Some(model),
                    Orbit::default(),
                    pose,
                )?;
                let frame = slot.as_ref().context("missing test frame")?;
                assert_eq!(frame.texture.size().width, width as u32);
                assert_eq!(frame.texture.size().height, height as u32);
                let bytes_per_row = width as u32 * 4;
                let readback = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("model viewport regression readback"),
                    size: u64::from(bytes_per_row) * height as u64,
                    usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                    mapped_at_creation: false,
                });
                let mut copy = encoder(&device, "read model viewport");
                copy.copy_texture_to_buffer(
                    frame.texture.as_image_copy(),
                    wgpu::TexelCopyBufferInfo {
                        buffer: &readback,
                        layout: wgpu::TexelCopyBufferLayout {
                            offset: 0,
                            bytes_per_row: Some(bytes_per_row),
                            rows_per_image: None,
                        },
                    },
                    frame.texture.size(),
                );
                let submission = queue
                    .submit(prepared.commands.into_iter().chain([copy.finish()]))
                    .context("submit model viewport readback")?;
                if let Some(complete) = prepared.on_complete {
                    queue.on_submitted_work_done(complete);
                }
                let (send, receive) = std::sync::mpsc::channel();
                readback
                    .slice(..)
                    .map_async(wgpu::MapMode::Read, move |result| {
                        let _ = send.send(result);
                    });
                device.poll(wgpu::PollType::Wait {
                    submission_index: Some(submission),
                    timeout: Some(Duration::from_secs(10)),
                })?;
                receive.recv_timeout(Duration::from_secs(10))??;
                Ok(readback.slice(..).get_mapped_range()?.to_vec())
            },
        )
    }

    #[test]
    #[ignore = "requires a local PAL4 installation and Vulkan"]
    fn pal4_field_scene_renders_and_keeps_its_outline_after_resize() -> Result<()> {
        let root = std::env::var_os("YAOBOW_TEST_PAL4").context("set YAOBOW_TEST_PAL4")?;
        let (game, _) = crate::game_library::GameSession::open(Path::new(&root))?;
        let path = "/gamedata/PALWorld/Q01/Q01/Q01.bsp";
        assert!(
            game.index
                .assets
                .iter()
                .any(|asset| asset.path.eq_ignore_ascii_case(path))
        );
        let model = ModelData::pal4_field(game.installation.root, path);
        let draw = model_drawer()?;
        let mut slot = None;
        let before = draw(&model, &mut slot, 320, 320, None)?;
        assert!(
            before
                .chunks_exact(4)
                .collect::<std::collections::HashSet<_>>()
                .len()
                > 100
        );
        let outline = slot
            .as_ref()
            .and_then(|frame| frame.outline.clone())
            .context("missing scene outline")?;
        assert!(outline.iter().any(|node| node.parent.is_some()));
        assert!(
            outline.len() > 5,
            "expected the full scene, not only BSP geometry"
        );
        draw(&model, &mut slot, 384, 256, None)?;
        let after = draw(&model, &mut slot, 320, 320, None)?;
        let rebuilt = slot
            .as_ref()
            .and_then(|frame| frame.outline.as_ref())
            .context("missing rebuilt outline")?;
        assert!(
            outline
                .iter()
                .map(|n| (&n.name, n.parent))
                .eq(rebuilt.iter().map(|n| (&n.name, n.parent)))
        );
        let changed = before
            .chunks_exact(4)
            .zip(after.chunks_exact(4))
            .filter(|(a, b)| a != b)
            .count();
        assert!(
            changed < 320 * 320 / 20,
            "scene changed after resize: {changed} pixels"
        );
        Ok(())
    }

    #[test]
    #[ignore = "requires a local PAL4 installation and Vulkan"]
    fn static_and_skinned_models_render_before_and_after_resize() -> Result<()> {
        let root = std::env::var_os("YAOBOW_TEST_PAL4").context("set YAOBOW_TEST_PAL4")?;
        let (game, vfs) = crate::game_library::GameSession::open(Path::new(&root))?;
        let draw = model_drawer()?;
        for path in [
            "/gamedata/PALActor/101/101.dff",
            "/gamedata/palweapon/WTC/WTC.dff",
            "/gamedata/Q01/q01/Q01/Q01.bsp",
        ] {
            let model = ModelData::load(&vfs, path)?;
            let mut slot = None;
            let before = draw(&model, &mut slot, 320, 320, None)
                .with_context(|| format!("render {path}"))?;
            let background = &before[..4];
            let colors: std::collections::HashSet<_> = before
                .chunks_exact(4)
                .filter(|pixel| *pixel != background)
                .collect();
            assert!(colors.len() > 100, "expected a textured model for {path}");
            draw(&model, &mut slot, 384, 256, None)?;
            let after = draw(&model, &mut slot, 320, 320, None)?;
            let changed = before
                .chunks_exact(4)
                .zip(after.chunks_exact(4))
                .filter(|(a, b)| a != b)
                .count();
            assert_eq!(changed, 0, "{path} pixels changed after resizing back");
            if path.ends_with("/101.dff") {
                let clip_asset = game
                    .index
                    .assets
                    .iter()
                    .find(|asset| {
                        let lower = asset.path.to_ascii_lowercase();
                        lower.starts_with("/gamedata/palactor/101/") && lower.ends_with(".anm")
                    })
                    .context("PAL4 actor 101 has no animation fixture")?;
                let clip = Rc::new(ModelClip::load(&vfs, &clip_asset.path)?);
                let first = ModelPose {
                    clip: clip.clone(),
                    time: 0.,
                };
                let later = ModelPose {
                    time: clip.duration() * 0.47,
                    clip,
                };
                let first = draw(&model, &mut slot, 320, 320, Some(&first))?;
                let later_pixels = draw(&model, &mut slot, 320, 320, Some(&later))?;
                assert!(
                    first != later_pixels,
                    "{} did not animate the model",
                    clip_asset.path
                );
                draw(&model, &mut slot, 384, 256, Some(&later))?;
                assert!(
                    later_pixels == draw(&model, &mut slot, 320, 320, Some(&later))?,
                    "resizing changed the sampled pose"
                );
                assert!(
                    before == draw(&model, &mut slot, 320, 320, None)?,
                    "clearing the animation did not restore bind pose"
                );
            }
        }
        Ok(())
    }

    #[test]
    #[ignore = "requires local PAL3/PAL3A installations and Vulkan"]
    fn pal3_models_render_and_keep_their_pose_and_textures_across_resize() -> Result<()> {
        use crate::{game_library::GameSession, pal3_model::Pal3ModelFormat};
        let draw = model_drawer()?;
        for (fixture, paths) in crate::pal3_model::tests::RETAIL_MODELS {
            let root = std::env::var_os(fixture).with_context(|| format!("set {fixture}"))?;
            let (game, vfs) = GameSession::open(Path::new(&root))?;
            for path in paths {
                let format = Pal3ModelFormat::from_path(game.installation.title, path).unwrap();
                let model = ModelData::load_pal3(&vfs, path, format)?;
                let clip = model.embedded_clip().map(Rc::new);
                let initial = clip.as_ref().map(|clip| ModelPose {
                    clip: clip.clone(),
                    time: 0.,
                });
                let later = clip.map(|clip| ModelPose {
                    time: clip.duration() * 0.47,
                    clip,
                });
                let mut slot = None;
                let first = draw(&model, &mut slot, 320, 320, initial.as_ref())
                    .with_context(|| format!("render {fixture} {path}"))?;
                let colors: std::collections::HashSet<_> = first.chunks_exact(4).collect();
                assert!(
                    colors.len() > 20,
                    "expected a textured model for {fixture} {path}, got {} colors",
                    colors.len()
                );
                let later_pixels = draw(&model, &mut slot, 320, 320, later.as_ref())?;
                if !path.ends_with(".pol") {
                    assert_ne!(
                        first.as_slice(),
                        later_pixels.as_slice(),
                        "{fixture} {path} did not animate"
                    );
                }
                draw(&model, &mut slot, 384, 256, later.as_ref())?;
                let rebuilt = draw(&model, &mut slot, 320, 320, later.as_ref())?;
                assert!(
                    later_pixels == rebuilt,
                    "{fixture} {path} changed after resizing"
                );
            }
        }
        Ok(())
    }
}
