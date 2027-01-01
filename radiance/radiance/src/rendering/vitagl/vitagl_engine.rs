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
        AddressMode, BackendCapabilities, BillboardMode, BlendAlphaPolicy, BlendMode,
        ComponentFactory, CullMode, CustomFullscreenEffect, DefaultScenePreparer, DepthMode,
        DepthPolicy, FrameClocks, FrameOutcome, LoadOp, Pal4WorldShadow, Pal4WorldShadowSource,
        RenderCandidate, RenderTarget, RenderTargetError, RenderingEngine, ScenePrepareContext,
        VertexComponents, ViewPurpose,
        scene_preparer::{PrimaryViewTraversal, basic_main_order, prepare_main_view},
    },
    scene::{CoreScene, IEntityExt, ISceneExt, SceneLightShading, SceneLighting, Viewport},
};

use super::{
    factory::VitaGLComponentFactory,
    fullscreen::FullscreenPass,
    material::VitaGLMaterial,
    projected_mask::ProjectedMasks,
    render_object::VitaGLRenderObject,
    render_target::VitaGLRenderTarget,
    shader::{ATTRIBUTES, has_uniform},
};

const WIDTH: i32 = 960;
const HEIGHT: i32 = 544;

struct VitaDraw {
    candidate: RenderCandidate,
    object: Rc<VitaGLRenderObject>,
    model: Mat44,
    transparent_order: (bool, Option<(u8, u64)>),
}

enum ViewOutput<'a> {
    Main(Viewport),
    Offscreen(&'a VitaGLRenderTarget),
}

pub struct VitaGLRenderingEngine {
    factory: Rc<VitaGLComponentFactory>,
    imgui: ImguiRenderer,
    started: Instant,
    draws: Vec<VitaDraw>,
    candidates: Vec<RenderCandidate>,
    projected_masks: Option<ProjectedMasks>,
    last_shadow_error: Option<String>,
    fullscreen: FullscreenPass,
    fullscreen_effect: Option<CustomFullscreenEffect>,
    last_fullscreen_error: Option<String>,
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
            projected_masks: None,
            last_shadow_error: None,
            fullscreen: FullscreenPass::default(),
            fullscreen_effect: None,
            last_fullscreen_error: None,
            reported_baseline: false,
            reported_unknown_transparency: false,
            last_view_error: None,
            frame_outcome: None,
        }
    }

    fn render_view(
        &mut self,
        scene: Option<&ComRc<IScene>>,
        output: ViewOutput<'_>,
    ) -> Result<(), RenderTargetError> {
        self.draws.clear();
        self.candidates.clear();
        let (purpose, rect, target) = match output {
            ViewOutput::Main(viewport) => {
                let rect = match viewport {
                    Viewport::FullExtent(_) => Rect::new(0., 0., WIDTH as f32, HEIGHT as f32),
                    Viewport::CustomViewport(rect) => rect,
                };
                (ViewPurpose::Main, rect, None)
            }
            ViewOutput::Offscreen(target) => {
                let (width, height) = target.extent();
                (
                    ViewPurpose::OffscreenTarget,
                    Rect::new(0., 0., width as f32, height as f32),
                    Some(target),
                )
            }
        };
        let primary = purpose == ViewPurpose::Main;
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
            Some(preparer) if !primary || preparer.supports_basic_main_view() => preparer,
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
            let traversal = PrimaryViewTraversal::begin(Some(preparer), camera, &frustum, primary);
            let eye = camera.transform().position();
            for (entity_index, entity) in scene.visible_entities().iter().enumerate() {
                let Some(component) = entity.get_rendering_component() else {
                    continue;
                };
                component
                    .check_vitagl_owner(self.factory.resource_owner(), entity_index)
                    .map_err(RenderTargetError::DrawResource)?;
                let mut model = *entity.world_transform().matrix();
                if traversal.visit(entity_index, entity, &mut model) == Some(false) {
                    continue;
                }
                for (object_index, object) in component.vitagl_render_objects().iter().enumerate() {
                    if object.index_count() == 0 {
                        continue;
                    }
                    let material = object.material();
                    let model =
                        if material.program_spec().billboard_mode() == BillboardMode::ViewAligned {
                            let mut billboard = *camera.transform().matrix();
                            for row in 0..3 {
                                billboard[row][3] = model[row][3];
                            }
                            billboard
                        } else {
                            model
                        };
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
                    let order = primary
                        .then(|| component.transparent_order(object_index))
                        .flatten();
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
            view_purpose: purpose,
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
        let selected = prepare_main_view(preparer, &ctx)
            .map_err(|error| RenderTargetError::backend("prepare VitaGL view", error))?;
        let passes = selected
            .basic_main_passes()
            .map_err(|error| RenderTargetError::backend("validate VitaGL passes", error))?;
        for pass in passes.clone() {
            for index in pass.candidate_indices() {
                let object = &self.draws[index].object;
                for material in std::iter::once(object.material()).chain(object.follow_up()) {
                    let missing = object.missing_attributes(material);
                    if !missing.is_empty() {
                        return Err(RenderTargetError::backend(
                            "validate VitaGL draw",
                            format!(
                                "pass {:?}: program {:?} is missing vertex attributes {missing:?}",
                                pass.label,
                                material.key().program,
                            ),
                        ));
                    }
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
        let mut shadow_boundary = if primary {
            prepare_projected_masks(&mut self.projected_masks, &mut self.last_shadow_error, core)
                .map(|before_pass| {
                    self.draws
                        .iter()
                        .position(|draw| {
                            draw.transparent_order
                                .1
                                .zip(before_pass)
                                .is_some_and(|((pass, _), boundary)| pass >= boundary)
                        })
                        .unwrap_or(usize::MAX)
                })
        } else {
            None
        };
        let world_to_clip = shadow_boundary.map(|_| Mat44::multiplied(&proj, &view));
        let mask_draw = world_to_clip.as_ref().zip(self.projected_masks.as_ref());
        let restore = target.map(VitaGLRenderTarget::bind_scene);
        let proj = target.map_or(proj, |target| target.adjust_projection(&proj));
        if primary {
            unsafe {
                glViewport(
                    rect.x as i32,
                    (HEIGHT as f32 - rect.y - rect.height) as i32,
                    width,
                    height,
                );
                glDisable(GL_SCISSOR_TEST);
            }
        } else {
            match passes.clone().next() {
                None => clear_attachments(LoadOp::Clear, DepthPolicy::Clear),
                Some(first) if first.load == LoadOp::DontCare => {
                    clear_attachments(LoadOp::Clear, DepthPolicy::Preserve)
                }
                _ => {}
            }
        }
        let mut stage_zero_address = [AddressMode::Repeat; 2];
        let scene_lights: Vec<_> = ctx
            .lighting
            .lights
            .iter()
            .filter_map(|light| light.shading)
            .collect();
        for pass in passes {
            clear_attachments(pass.load, pass.depth);
            for index in pass.candidate_indices() {
                if shadow_boundary.is_some_and(|boundary| index >= boundary) {
                    shadow_boundary = None;
                    if let Some((matrix, masks)) = mask_draw {
                        masks.draw_receivers(matrix);
                    }
                }
                let draw = &self.draws[index];
                for material in
                    std::iter::once(draw.object.material()).chain(draw.object.follow_up())
                {
                    let params = material.params();
                    let instance_lights =
                        material.program_spec().uses_instance_lights().then(|| {
                            if params.uses_vertex_color || scene_lights.is_empty() {
                                return [None; 2];
                            }
                            let local = params.light_sample_point.map_or_else(
                                || draw.object.light_sample_point(),
                                |[x, y, z]| Vec3::new(x, y, z),
                            );
                            preparer.select_instance_lights(
                                material.program_spec().key(),
                                material.key().blend,
                                Vec3::crossed_mat(&local, &draw.model),
                                &scene_lights,
                                [0., params.custom_opacity.unwrap_or(1.), 0., 0.],
                            )
                        });
                    draw_object(
                        draw,
                        material,
                        &view,
                        &proj,
                        ctx.lighting,
                        instance_lights,
                        ctx.clocks.elapsed_ms,
                        &mut stage_zero_address,
                        !primary,
                    );
                }
            }
        }
        if shadow_boundary.is_some()
            && let Some((matrix, masks)) = mask_draw
        {
            masks.draw_receivers(matrix);
        }
        let result = target.map_or(Ok(()), VitaGLRenderTarget::resolve);
        drop(restore);
        result
    }
}

fn prepare_projected_masks(
    cache: &mut Option<ProjectedMasks>,
    last_error: &mut Option<String>,
    scene: Option<&CoreScene>,
) -> Option<Option<u8>> {
    let Some((scene, source)) =
        scene.and_then(|scene| Some((scene, scene.user_data::<Pal4WorldShadowSource>()?)))
    else {
        *cache = None;
        return None;
    };
    let config = source.native_mask?;
    let shadows = Pal4WorldShadow::for_scene(scene)?;
    if shadows.is_empty() {
        return None;
    }
    let preparation = (|| {
        if cache.as_ref().is_none_or(|current| !current.uses(config)) {
            *cache = Some(ProjectedMasks::new(config)?);
        }
        cache.as_mut().unwrap().prepare(&shadows)
    })();
    match preparation {
        Ok(()) => {
            *last_error = None;
            Some(source.first_effect_pass)
        }
        Err(error) => {
            let error = error.to_string();
            if last_error.as_ref() != Some(&error) {
                log::warn!("VitaGL skipped projected shadows: {error}");
                *last_error = Some(error);
            }
            None
        }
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
    instance_lights: Option<[Option<SceneLightShading>; 2]>,
    elapsed_ms: u64,
    stage_zero_address: &mut [AddressMode; 2],
    premultiply: bool,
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

        let replaces_color = key.blend == BlendMode::Opaque
            || (key.blend == BlendMode::AlphaTest
                && material.program_spec().alpha_test_disables_blend());
        if replaces_color && !premultiply {
            glDisable(GL_BLEND);
        } else {
            glEnable(GL_BLEND);
            glBlendEquation(GL_FUNC_ADD);
            let factors = match key.blend {
                _ if replaces_color => (GL_SRC_ALPHA, GL_ZERO, GL_ONE, GL_ZERO),
                BlendMode::Opaque => unreachable!(),
                BlendMode::AlphaTest | BlendMode::AlphaBlend => (
                    GL_SRC_ALPHA,
                    GL_ONE_MINUS_SRC_ALPHA,
                    GL_ONE,
                    GL_ONE_MINUS_SRC_ALPHA,
                ),
                BlendMode::Additive => {
                    let src = if matches!(
                        material.program_spec().blend_alpha_policy(),
                        BlendAlphaPolicy::AdditiveOne | BlendAlphaPolicy::StraightAlphaAdditiveOne
                    ) {
                        GL_ONE
                    } else {
                        GL_SRC_ALPHA
                    };
                    (src, GL_ONE, GL_ZERO, GL_ONE)
                }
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
            if has_uniform(uniform) {
                glUniformMatrix4fv(
                    uniform,
                    1,
                    GL_FALSE as u8,
                    matrix.floats().as_ptr() as *const _,
                );
            }
        }
        if has_uniform(shader.uniform_alpha_ref()) {
            glUniform1f(
                shader.uniform_alpha_ref(),
                if key.blend == BlendMode::AlphaTest {
                    material.params().alpha_ref
                } else {
                    -1.0
                },
            );
        }
        shader.bind_material(
            &object.draw_params(material),
            key.blend,
            key.depth,
            lighting,
            &draw.model,
            instance_lights,
        );
        material.bind_textures(stage_zero_address, elapsed_ms);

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
        match self.render_view(scene.as_ref(), ViewOutput::Main(viewport)) {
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
        }
        let effect = self
            .fullscreen_effect
            .as_ref()
            .filter(|effect| FullscreenPass::supports(effect));
        if effect.is_some_and(|effect| effect.capture_ui) {
            self.imgui.render();
        }
        if let Some(effect) = effect {
            match self.fullscreen.draw(effect, WIDTH as u32, HEIGHT as u32) {
                Ok(()) => self.last_fullscreen_error = None,
                Err(error) => {
                    let error = error.to_string();
                    if self.last_fullscreen_error.as_ref() != Some(&error) {
                        log::warn!("VitaGL skipped fullscreen effect '{}': {error}", effect.id);
                        self.last_fullscreen_error = Some(error);
                    }
                }
            }
        } else {
            self.fullscreen.reset();
            self.last_fullscreen_error = None;
        }
        if effect.is_none_or(|effect| !effect.capture_ui) {
            self.imgui.render();
        }
        unsafe { vglSwapBuffers(GL_FALSE as u8) };
        self.frame_outcome = Some(FrameOutcome::Presented);
    }

    fn replace_custom_fullscreen_effect(
        &mut self,
        effect: Option<CustomFullscreenEffect>,
    ) -> Option<CustomFullscreenEffect> {
        std::mem::replace(&mut self.fullscreen_effect, effect)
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

    fn try_render_scene_to_target(
        &mut self,
        scene: ComRc<IScene>,
        target: &mut dyn RenderTarget,
    ) -> Result<(), RenderTargetError> {
        let target = target
            .as_vitagl_mut()
            .ok_or(RenderTargetError::WrongBackend)?;
        if !target.belongs_to(self.factory.resource_owner()) {
            return Err(RenderTargetError::WrongOwner);
        }
        let result = self.render_view(Some(&scene), ViewOutput::Offscreen(target));
        self.draws.clear();
        self.candidates.clear();
        result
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
