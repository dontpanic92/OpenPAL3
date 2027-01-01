use std::rc::Rc;
use std::time::Instant;

use crosscom::ComRc;
use imgui_rs_vitagl_renderer::ImguiRenderer;
use vitagl_sys::*;

use crate::{
    comdef::IScene,
    imgui::ImguiFrame,
    math::{Mat44, Rect, Vec3},
    rendering::{
        AddressMode, BackendCapabilities, BlendMode, ComponentFactory, CullMode,
        DefaultScenePreparer, DepthMode, DepthPolicy, FrameClocks, FrameOutcome, LoadOp,
        RenderCandidate, RenderingEngine, ScenePrepareContext, VertexComponents, ViewPurpose,
        scene_preparer::{PrimaryViewTraversal, basic_main_order, prepare_main_view},
    },
    scene::{CoreScene, IEntityExt, ISceneExt, SceneLighting, Viewport},
};

use super::{
    factory::VitaGLComponentFactory, material::VitaGLMaterial, render_object::VitaGLRenderObject,
    shader::ATTRIBUTES,
};

const WIDTH: i32 = 960;
const HEIGHT: i32 = 544;

struct VitaDraw {
    candidate: RenderCandidate,
    object: Rc<VitaGLRenderObject>,
    model: Mat44,
    transparent_order: (bool, Option<(u8, u64)>),
}

pub struct VitaGLRenderingEngine {
    factory: Rc<VitaGLComponentFactory>,
    imgui: ImguiRenderer,
    started: Instant,
    draws: Vec<VitaDraw>,
    candidates: Vec<RenderCandidate>,
    reported_baseline: bool,
    reported_unknown_transparency: bool,
    last_view_error: Option<String>,
    frame_outcome: Option<FrameOutcome>,
}

impl VitaGLRenderingEngine {
    pub fn new() -> Self {
        unsafe {
            vglInit(0x800000);
            vglWaitVblankStart(GL_TRUE as u8);
            glClearColor(0., 0., 0., 0.);

            glMatrixMode(GL_PROJECTION);
            glLoadIdentity();
            gluPerspective(90., 960. / 544., 0.01, 100.);
        }

        Self {
            factory: Rc::new(VitaGLComponentFactory::new()),
            imgui: ImguiRenderer::new(),
            started: Instant::now(),
            draws: Vec::new(),
            candidates: Vec::new(),
            reported_baseline: false,
            reported_unknown_transparency: false,
            last_view_error: None,
            frame_outcome: None,
        }
    }

    fn render_main(
        &mut self,
        scene: Option<&ComRc<IScene>>,
        viewport: Viewport,
    ) -> anyhow::Result<()> {
        self.draws.clear();
        self.candidates.clear();
        let rect = match viewport {
            Viewport::FullExtent(_) => Rect::new(0., 0., WIDTH as f32, HEIGHT as f32),
            Viewport::CustomViewport(rect) => rect,
        };
        if !(rect.width >= 1.0
            && rect.height >= 1.0
            && rect.x.is_finite()
            && rect.y.is_finite()
            && rect.width.is_finite()
            && rect.height.is_finite())
        {
            clear_attachments(LoadOp::Clear, DepthPolicy::Clear);
            return Ok(());
        }
        let width = rect.width as i32;
        let height = rect.height as i32;
        let core = scene.map(|scene| scene.inner::<CoreScene>());
        let camera = core.map(CoreScene::camera);
        let scene_preparer = core.map(CoreScene::scene_preparer);
        let preparer = match scene_preparer.as_deref() {
            Some(preparer) if preparer.supports_basic_main_view() => preparer,
            Some(_) => {
                if !self.reported_baseline {
                    log::error!(
                        "VitaGL is using baseline scene order without advanced traversal policy"
                    );
                    self.reported_baseline = true;
                }
                &DefaultScenePreparer
            }
            None => &DefaultScenePreparer,
        };
        if let (Some(scene), Some(camera)) = (scene, camera.as_deref()) {
            let frustum = camera.frustum();
            let traversal = PrimaryViewTraversal::begin(Some(preparer), camera, &frustum, true);
            let eye = camera.transform().position();
            for (entity_index, entity) in scene.visible_entities().iter().enumerate() {
                let Some(component) = entity.get_rendering_component() else {
                    continue;
                };
                component.check_vitagl_owner(self.factory.resource_owner(), entity_index)?;
                let mut model = *entity.world_transform().matrix();
                if traversal.visit(entity_index, entity, &mut model) == Some(false) {
                    continue;
                }
                for (object_index, object) in component.vitagl_render_objects().iter().enumerate() {
                    if object.index_count() == 0 {
                        continue;
                    }
                    let material = object.material();
                    let key = material.key();
                    let world_bounds = object.world_bounds(&model);
                    let camera_distance_sq = world_bounds.map_or(f32::NAN, |b| {
                        Vec3::sub(&Vec3::new(b.center[0], b.center[1], b.center[2]), &eye).norm2()
                    });
                    if !self.reported_unknown_transparency
                        && !matches!(key.blend, BlendMode::Opaque | BlendMode::AlphaTest)
                        && !camera_distance_sq.is_finite()
                    {
                        log::error!(
                            "VitaGL keeps transparent draws without bounds in traversal order after distance-sorted draws"
                        );
                        self.reported_unknown_transparency = true;
                    }
                    let order = component.transparent_order(object_index);
                    self.draws.push(VitaDraw {
                        candidate: RenderCandidate {
                            candidate_index: 0,
                            entity_index,
                            object_index,
                            program: key.program,
                            surface_role: material.program_spec().surface_role(),
                            blend: key.blend,
                            depth: key.depth,
                            cull: key.cull,
                            casts_shadow: material.params().casts_shadow,
                            world_bounds,
                            camera_distance_sq,
                        },
                        object: object.clone(),
                        model,
                        transparent_order: (
                            material.params().render_last || order.is_some(),
                            order,
                        ),
                    });
                }
            }
        }
        self.draws.sort_unstable_by(|a, b| {
            basic_main_order(
                &a.candidate,
                a.transparent_order,
                &b.candidate,
                b.transparent_order,
            )
        });
        self.candidates
            .extend(
                self.draws
                    .iter()
                    .enumerate()
                    .map(|(index, draw)| RenderCandidate {
                        candidate_index: index,
                        ..draw.candidate
                    }),
            );
        let opaque_count = self
            .candidates
            .iter()
            .take_while(|c| c.blend == BlendMode::Opaque)
            .count();
        let cutout_count = self.candidates[opaque_count..]
            .iter()
            .take_while(|c| c.blend == BlendMode::AlphaTest)
            .count();

        let elapsed = core
            .and_then(CoreScene::capture_elapsed)
            .unwrap_or_else(|| self.started.elapsed());
        let default_lighting = SceneLighting::default();
        let lighting = core.map(CoreScene::lighting);
        let ctx = ScenePrepareContext {
            view_purpose: ViewPurpose::Main,
            camera: camera.as_deref(),
            viewport_extent: (width as u32, height as u32),
            clocks: FrameClocks {
                elapsed_seconds: elapsed.as_secs_f32(),
                elapsed_ms: elapsed.as_millis() as u64,
                water_time: core.and_then(CoreScene::water_time),
            },
            capabilities: BackendCapabilities::BASIC_OFFSCREEN,
            candidates: &self.candidates,
            lighting: lighting.as_deref().unwrap_or(&default_lighting),
            opaque_count,
            cutout_count,
            transparent_count: self.candidates.len() - opaque_count - cutout_count,
            shadow_cascade_counts: &[],
            reflection_sky_count: 0,
            reflection_opaque_count: 0,
            reflection_cutout_count: 0,
            reflection_sun_count: 0,
            reflection_only_count: 0,
            reflection_deferred_skin_count: 0,
            primary_water: None,
            has_water_refraction: false,
            custom_fullscreen_effect: None,
            color_visibility_probe: None,
            shadow_tile_size: None,
        };
        let selected = prepare_main_view(preparer, &ctx)?;
        let passes = selected.basic_main_passes()?;
        for pass in passes.clone() {
            for index in pass.candidate_indices() {
                let object = &self.draws[index].object;
                for material in std::iter::once(object.material()).chain(object.follow_up()) {
                    let missing = object.missing_attributes(material);
                    anyhow::ensure!(
                        missing.is_empty(),
                        "pass {:?}: program {:?} is missing vertex attributes {missing:?}",
                        pass.label,
                        material.key().program,
                    );
                }
            }
        }
        let (view, proj) = camera.as_ref().map_or_else(
            || (Mat44::new_identity(), Mat44::new_identity()),
            |camera| {
                (
                    Mat44::inversed(camera.transform().matrix()),
                    *camera.projection_matrix(),
                )
            },
        );
        unsafe {
            glViewport(
                rect.x as i32,
                (HEIGHT as f32 - rect.y - rect.height) as i32,
                width,
                height,
            );
            glDisable(GL_SCISSOR_TEST);
        }
        let mut stage_zero_address = [AddressMode::Repeat; 2];
        for pass in passes {
            clear_attachments(pass.load, pass.depth);
            for index in pass.candidate_indices() {
                let draw = &self.draws[index];
                for material in
                    std::iter::once(draw.object.material()).chain(draw.object.follow_up())
                {
                    draw_object(
                        draw,
                        material,
                        &view,
                        &proj,
                        ctx.lighting,
                        &mut stage_zero_address,
                    );
                }
            }
        }
        Ok(())
    }
}

fn clear_attachments(load: LoadOp, depth: DepthPolicy) {
    let mut mask = 0;
    unsafe {
        if load == LoadOp::Clear {
            glColorMask(GL_TRUE as u8, GL_TRUE as u8, GL_TRUE as u8, GL_TRUE as u8);
            mask |= GL_COLOR_BUFFER_BIT;
        }
        if depth == DepthPolicy::Clear {
            glDepthMask(GL_TRUE as u8);
            mask |= GL_DEPTH_BUFFER_BIT;
        }
        if mask != 0 {
            glDisable(GL_SCISSOR_TEST);
            glClear(mask);
        }
    }
}

fn draw_object(
    draw: &VitaDraw,
    material: &VitaGLMaterial,
    view: &Mat44,
    proj: &Mat44,
    lighting: &SceneLighting,
    stage_zero_address: &mut [AddressMode; 2],
) {
    let object = &draw.object;
    let shader = material.shader();
    let key = material.key();
    unsafe {
        match key.cull {
            CullMode::None => glDisable(GL_CULL_FACE),
            CullMode::Front | CullMode::Back => {
                glEnable(GL_CULL_FACE);
                glCullFace(if key.cull == CullMode::Front {
                    GL_FRONT
                } else {
                    GL_BACK
                });
            }
        }
        if key.depth == DepthMode::Disabled {
            glDisable(GL_DEPTH_TEST);
        } else {
            glEnable(GL_DEPTH_TEST);
            glDepthFunc(match key.depth {
                DepthMode::Skybox
                | DepthMode::TestOnlyLessEqual
                | DepthMode::TestWriteLessEqual => GL_LEQUAL,
                _ => GL_LESS,
            });
        }
        glDepthMask(u8::from(matches!(
            key.depth,
            DepthMode::TestWrite | DepthMode::TestWriteLessEqual
        )));
        glDepthRangef(
            if key.depth == DepthMode::Skybox {
                1.0
            } else {
                0.0
            },
            1.0,
        );

        if key.blend == BlendMode::Opaque
            || (key.blend == BlendMode::AlphaTest
                && material.program_spec().alpha_test_disables_blend())
        {
            glDisable(GL_BLEND);
        } else {
            glEnable(GL_BLEND);
            glBlendEquation(GL_FUNC_ADD);
            let factors = match key.blend {
                BlendMode::Opaque => unreachable!(),
                BlendMode::AlphaTest | BlendMode::AlphaBlend => (
                    GL_SRC_ALPHA,
                    GL_ONE_MINUS_SRC_ALPHA,
                    GL_ONE,
                    GL_ONE_MINUS_SRC_ALPHA,
                ),
                BlendMode::Additive => (GL_SRC_ALPHA, GL_ONE, GL_ZERO, GL_ONE),
                BlendMode::Multiply => (GL_DST_COLOR, GL_ZERO, GL_ZERO, GL_ONE),
                BlendMode::MultiplyInverseSourceColor => {
                    (GL_ZERO, GL_ONE_MINUS_SRC_COLOR, GL_ZERO, GL_ONE)
                }
                BlendMode::Screen => (
                    GL_ONE,
                    GL_ONE_MINUS_SRC_COLOR,
                    GL_ONE,
                    GL_ONE_MINUS_SRC_ALPHA,
                ),
                BlendMode::InverseAlphaBlend => (
                    GL_ONE_MINUS_SRC_ALPHA,
                    GL_SRC_ALPHA,
                    GL_ONE_MINUS_SRC_ALPHA,
                    GL_SRC_ALPHA,
                ),
                BlendMode::SourceDestinationAlpha => {
                    (GL_SRC_ALPHA, GL_DST_ALPHA, GL_SRC_ALPHA, GL_DST_ALPHA)
                }
                BlendMode::AlphaScreen => (
                    GL_SRC_ALPHA,
                    GL_ONE_MINUS_SRC_COLOR,
                    GL_SRC_ALPHA,
                    GL_ONE_MINUS_SRC_ALPHA,
                ),
                BlendMode::ColorScreen => (
                    GL_SRC_COLOR,
                    GL_ONE_MINUS_SRC_COLOR,
                    GL_SRC_ALPHA,
                    GL_ONE_MINUS_SRC_ALPHA,
                ),
            };
            glBlendFuncSeparate(factors.0, factors.1, factors.2, factors.3);
        }

        glUseProgram(shader.program());
        for (uniform, matrix) in [
            (shader.uniform_view_matrix(), view),
            (shader.uniform_projection_matrix(), proj),
            (shader.uniform_model_matrix(), &draw.model),
        ] {
            if uniform >= 0 {
                glUniformMatrix4fv(
                    uniform,
                    1,
                    GL_FALSE as u8,
                    matrix.floats().as_ptr() as *const _,
                );
            }
        }
        if shader.uniform_alpha_ref() >= 0 {
            glUniform1f(
                shader.uniform_alpha_ref(),
                if key.blend == BlendMode::AlphaTest {
                    material.params().alpha_ref
                } else {
                    -1.0
                },
            );
        }
        shader.bind_material(material.params(), key.blend, key.depth, lighting);
        material.bind_textures(stage_zero_address);

        glBindBuffer(GL_ARRAY_BUFFER, object.vertex_buffer());
        for (slot, (component, _, size)) in ATTRIBUTES.iter().enumerate() {
            let slot = slot as u32;
            if !shader.components().contains(*component) {
                glDisableVertexAttribArray(slot);
            } else {
                let offset = object
                    .attribute_offset(*component)
                    .expect("vertex attributes preflighted for this view");
                let color = *component == VertexComponents::DIFFUSE_ARGB;
                glEnableVertexAttribArray(slot);
                glVertexAttribPointer(
                    slot,
                    *size,
                    if color { GL_UNSIGNED_BYTE } else { GL_FLOAT },
                    u8::from(color),
                    object.stride(),
                    offset as *const _,
                );
            }
        }
        glBindBuffer(GL_ELEMENT_ARRAY_BUFFER, object.index_buffer());
        glDrawElements(
            GL_TRIANGLES,
            object.index_count(),
            GL_UNSIGNED_INT,
            std::ptr::null(),
        );
    }
}

impl RenderingEngine for VitaGLRenderingEngine {
    fn render(&mut self, scene: Option<ComRc<IScene>>, viewport: Viewport, _ui_frame: ImguiFrame) {
        match self.render_main(scene.as_ref(), viewport) {
            Ok(()) => self.last_view_error = None,
            Err(error) => {
                let error = error.to_string();
                if self.last_view_error.as_ref() != Some(&error) {
                    log::error!("VitaGL skipped the main view: {error}");
                    self.last_view_error = Some(error);
                }
                clear_attachments(LoadOp::Clear, DepthPolicy::Clear);
            }
        }
        self.draws.clear();
        unsafe {
            glDepthRangef(0.0, 1.0);
            glViewport(0, 0, WIDTH, HEIGHT);
            for slot in 0..ATTRIBUTES.len() as u32 {
                glDisableVertexAttribArray(slot);
            }
            self.imgui.render();
            vglSwapBuffers(GL_FALSE as u8);
        }
        self.frame_outcome = Some(FrameOutcome::Presented);
    }

    fn frame_outcome(&self) -> Option<FrameOutcome> {
        self.frame_outcome
    }

    fn view_extent(&self) -> (u32, u32) {
        (WIDTH as u32, HEIGHT as u32)
    }

    fn confirmed_scene_extent(&self) -> Option<(u32, u32)> {
        Some(self.view_extent())
    }

    fn component_factory(&self) -> Rc<dyn ComponentFactory> {
        self.factory.clone()
    }

    fn begin_frame(&mut self) {
        self.frame_outcome = None;
        self.imgui.new_frame();
    }

    fn end_frame(&mut self) {}
}

impl Drop for VitaGLRenderingEngine {
    fn drop(&mut self) {}
}
