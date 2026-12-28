//! PAL5/PAL5Q-specific presentation helpers that pack into `radiance::scene::SceneLighting::custom_frame_params`.
//!
//! Slot mapping matches the std140 UBO layout expected by `yaobow/shared/shaders/openpal5/*.frag`:
//! - Slot 0 (`1024`): `pal5StaticGlossLift` — `[r, g, b, 1.0]` when active, `[0; 4]` otherwise
//! - Slot 1 (`1040`): `pal5SkinLighting` — `[mix, 1.0, 0.0, 0.0]` when active, `[0; 4]` otherwise
//! - Slot 2 (`1056`): `pal5PrelitAmbient` — `[r, g, b, 1.0]` when active, `[0; 4]` otherwise
//! - Slot 3 (`1072`): `pal5PrelitSun` — `[r, g, b, 0.0]` when active, `[0; 4]` otherwise
//! - Slot 4 (`1088`): `[gloss_specular, unshadowed_skin_ambient_scale, 0.0, unshadowed_override_enabled]`

use radiance::scene::SceneLighting;

/// Lighting overrides for PAL5 scenes without sun shadows (e.g. retail PAL5).
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Pal5UnshadowedLighting {
    /// Specular intensity for static gloss materials (`MapInfo.ini` `Reflection`).
    pub gloss_specular: f32,
    /// Scale applied to skin material ambient.
    pub skin_ambient_scale: f32,
}

const SLOT_STATIC_GLOSS_LIFT: usize = 0;
const SLOT_SKIN_LIGHTING: usize = 1;
const SLOT_PRELIT_AMBIENT: usize = 2;
const SLOT_PRELIT_SUN: usize = 3;
const SLOT_GLOSS_AND_UNSHADOWED: usize = 4;

pub fn set_static_gloss_lift(lighting: &mut SceneLighting, lift: Option<[f32; 3]>) {
    lighting.custom_frame_params[SLOT_STATIC_GLOSS_LIFT] =
        lift.map_or([0.0; 4], |[r, g, b]| [r, g, b, 1.0]);
}

pub fn static_gloss_lift(lighting: &SceneLighting) -> Option<[f32; 3]> {
    let slot = lighting.custom_frame_params[SLOT_STATIC_GLOSS_LIFT];
    (slot[3] != 0.0).then_some([slot[0], slot[1], slot[2]])
}

pub fn set_skin_ambient_mix(lighting: &mut SceneLighting, mix: Option<f32>) {
    lighting.custom_frame_params[SLOT_SKIN_LIGHTING] = mix.map_or([0.0; 4], |m| [m, 1.0, 0.0, 0.0]);
}

pub fn skin_ambient_mix(lighting: &SceneLighting) -> Option<f32> {
    let slot = lighting.custom_frame_params[SLOT_SKIN_LIGHTING];
    (slot[1] != 0.0).then_some(slot[0])
}

pub fn set_prelit_colors(lighting: &mut SceneLighting, colors: Option<([f32; 3], [f32; 3])>) {
    let (ambient, sun) = colors.map_or(([0.0; 4], [0.0; 4]), |([ar, ag, ab], [sr, sg, sb])| {
        ([ar, ag, ab, 1.0], [sr, sg, sb, 0.0])
    });
    lighting.custom_frame_params[SLOT_PRELIT_AMBIENT] = ambient;
    lighting.custom_frame_params[SLOT_PRELIT_SUN] = sun;
}

pub fn prelit_colors(lighting: &SceneLighting) -> Option<([f32; 3], [f32; 3])> {
    let amb = lighting.custom_frame_params[SLOT_PRELIT_AMBIENT];
    let sun = lighting.custom_frame_params[SLOT_PRELIT_SUN];
    (amb[3] != 0.0).then_some(([amb[0], amb[1], amb[2]], [sun[0], sun[1], sun[2]]))
}

pub fn update_prelit_ambient(lighting: &mut SceneLighting, ambient: [f32; 3]) {
    if lighting.custom_frame_params[SLOT_PRELIT_AMBIENT][3] != 0.0 {
        lighting.custom_frame_params[SLOT_PRELIT_AMBIENT] =
            [ambient[0], ambient[1], ambient[2], 1.0];
    }
}

pub fn update_prelit_sun(lighting: &mut SceneLighting, sun: [f32; 3]) {
    if lighting.custom_frame_params[SLOT_PRELIT_AMBIENT][3] != 0.0 {
        lighting.custom_frame_params[SLOT_PRELIT_SUN] = [sun[0], sun[1], sun[2], 0.0];
    }
}

pub fn set_unshadowed_lighting(
    lighting: &mut SceneLighting,
    unshadowed: Option<Pal5UnshadowedLighting>,
) {
    lighting.custom_frame_params[SLOT_GLOSS_AND_UNSHADOWED] = unshadowed.map_or([0.0; 4], |u| {
        [u.gloss_specular, u.skin_ambient_scale, 0.0, 1.0]
    });
}

pub fn set_gloss_specular(lighting: &mut SceneLighting, specular: f32) {
    lighting.custom_frame_params[SLOT_GLOSS_AND_UNSHADOWED][0] = specular;
}

/// PAL5/PAL5Q [`ScenePreparer`] that owns harbor/planar water reflection policy
/// (sky extraction, `WaterReflectionScope` filtering, deferred blended-skin
/// classification, and harbor reflection camera settings) while delegating all
/// other view preparation to an inner preparer.
pub struct Pal5ScenePreparer {
    inner: std::rc::Rc<dyn radiance::rendering::ScenePreparer>,
    has_static_map_props: bool,
    half_size_planar_reflection: bool,
    reflect_before_shadows: bool,
    scoped_planar_reflection: bool,
    planar_refraction_snapshot: bool,
}

// Only the map loader assigns this tag; install records whether any were assigned.
pub(super) const STATIC_MAP_PROP_TAG: &str = "pal5.static_map_prop";

impl Pal5ScenePreparer {
    /// Wrap the current preparer with PAL5 reflection and static prop policy.
    pub(super) fn install(
        scene: &crosscom::ComRc<radiance::comdef::IScene>,
        has_static_map_props: bool,
        game: crate::GameType,
    ) {
        use radiance::scene::CoreScene;
        let core = scene.inner::<CoreScene>();
        let inner = core.scene_preparer();
        core.set_scene_preparer(std::rc::Rc::new(Self {
            inner,
            has_static_map_props,
            half_size_planar_reflection: game == crate::GameType::PAL5
                && std::env::var_os("YAOBOW_PAL5_HALF_REFLECTION").is_some_and(|v| v == "1"),
            reflect_before_shadows: game == crate::GameType::PAL5
                && std::env::var_os("YAOBOW_PAL5_REFLECT_BEFORE_SHADOWS").is_some_and(|v| v == "1"),
            scoped_planar_reflection: game == crate::GameType::PAL5
                && std::env::var_os("YAOBOW_PAL5_REFLECTION_SCOPE").is_some_and(|v| v == "1"),
            planar_refraction_snapshot: game == crate::GameType::PAL5
                && std::env::var_os("YAOBOW_PAL5_REFRACTION_SNAPSHOT").is_some_and(|v| v == "1"),
        }));
    }
}

impl radiance::rendering::ScenePreparer for Pal5ScenePreparer {
    fn wants_planar_refraction_snapshot(&self) -> bool {
        self.planar_refraction_snapshot
    }

    fn use_half_size_planar_reflection(&self) -> bool {
        self.half_size_planar_reflection
    }

    fn planar_reflection_height(&self, surface_y: f32) -> f32 {
        if self.scoped_planar_reflection {
            surface_y.trunc()
        } else {
            self.inner.planar_reflection_height(surface_y)
        }
    }

    fn reuse_visible_render_roster(&self) -> bool {
        true
    }

    fn static_world_tag(&self) -> Option<&'static str> {
        self.has_static_map_props.then_some(STATIC_MAP_PROP_TAG)
    }

    fn rigid_producer_filter(&self) -> Option<fn(&radiance::scene::CoreEntity) -> bool> {
        use crate::compat::rw::deferred::RwDeferredEntityExt;
        Some(|entity| entity.deferred_atomic().is_none())
    }

    fn prepare_view(
        &self,
        ctx: &radiance::rendering::ScenePrepareContext<'_>,
    ) -> radiance::rendering::PreparedView {
        let mut view = self.inner.prepare_view(ctx);
        if self.reflect_before_shadows {
            view.plan.move_unshadowed_reflection_before_shadows();
        }
        view
    }

    fn begin_view_culling(
        &self,
        camera: &radiance::scene::Camera,
        frustum: &radiance::scene::Frustum,
    ) {
        self.inner.begin_view_culling(camera, frustum)
    }

    fn evaluate_deferred_entity(
        &self,
        entity: &crosscom::ComRc<radiance::comdef::IEntity>,
        world: &radiance::math::Mat44,
        camera: &radiance::scene::Camera,
        frustum: &radiance::scene::Frustum,
    ) -> Option<radiance::rendering::DeferredEntityDecision> {
        self.inner
            .evaluate_deferred_entity(entity, world, camera, frustum)
    }

    fn reorder_deferred_pass(&self, pass: u8, entries: &mut [(f32, u64, usize)]) -> bool {
        self.inner.reorder_deferred_pass(pass, entries)
    }

    fn select_instance_lights(
        &self,
        program: radiance::rendering::ProgramKey,
        blend: radiance::rendering::BlendMode,
        world_point: radiance::math::Vec3,
        lights: &[radiance::scene::SceneLightShading],
        custom_flags: [f32; 4],
    ) -> [Option<radiance::scene::SceneLightShading>; 2] {
        self.inner
            .select_instance_lights(program, blend, world_point, lights, custom_flags)
    }

    fn classify_reflection_object(
        &self,
        surface_role: radiance::rendering::SurfaceRole,
        blend: radiance::rendering::BlendMode,
        depth: radiance::rendering::DepthMode,
        harbor: bool,
        scope: radiance::scene::WaterReflectionScope,
    ) -> radiance::rendering::ReflectionRole {
        use radiance::rendering::{BlendMode, DepthMode, ReflectionRole, SurfaceRole};
        use radiance::scene::WaterReflectionScope;

        if !harbor && !self.scoped_planar_reflection {
            return self
                .inner
                .classify_reflection_object(surface_role, blend, depth, false, scope);
        }
        if depth == DepthMode::Skybox && (!harbor || blend == BlendMode::Opaque) {
            return ReflectionRole::Sky;
        }
        match scope {
            WaterReflectionScope::SkyOnly => ReflectionRole::Exclude,
            WaterReflectionScope::TerrainOnly => {
                if surface_role == SurfaceRole::Terrain && blend == BlendMode::Opaque {
                    ReflectionRole::World
                } else {
                    ReflectionRole::Exclude
                }
            }
            WaterReflectionScope::Full => {
                if harbor
                    && surface_role == SurfaceRole::DeferredSkin
                    && blend == BlendMode::AlphaBlend
                {
                    ReflectionRole::DeferredAfterSun
                } else if matches!(blend, BlendMode::Opaque | BlendMode::AlphaTest) {
                    ReflectionRole::World
                } else {
                    ReflectionRole::Exclude
                }
            }
        }
    }

    fn reflection_clips_program(&self, program: radiance::rendering::ProgramKey) -> bool {
        use crate::programs::{
            PAL5_NORMAL_LIT_PROGRAM, PAL5_PRELIT_GLOSS_PROGRAM, PAL5_RIGID_NORMAL_LIT_PROGRAM,
            PAL5_SKIN_LIT_PROGRAM, STATIC_VERTEX_GLOSS_PROGRAM, TERRAIN_SPLAT_PROGRAM,
            is_pal5_skin_normal_lit,
        };

        program == radiance::rendering::TEXTURED_DYNAMIC_LIT_PROGRAM.key()
            || program == TERRAIN_SPLAT_PROGRAM.key()
            || program == PAL5_PRELIT_GLOSS_PROGRAM.key()
            || program == STATIC_VERTEX_GLOSS_PROGRAM.key()
            || program == PAL5_NORMAL_LIT_PROGRAM.key()
            || program == PAL5_RIGID_NORMAL_LIT_PROGRAM.key()
            || program == PAL5_SKIN_LIT_PROGRAM.key()
            || is_pal5_skin_normal_lit(program)
            || self.inner.reflection_clips_program(program)
    }

    fn water_reflection_camera_policy(
        &self,
        water_y: f32,
        harbor: bool,
        far_scale: f32,
        scope: radiance::scene::WaterReflectionScope,
    ) -> radiance::rendering::WaterReflectionCameraPolicy {
        use radiance::scene::WaterReflectionScope;

        if !harbor {
            let mut policy = self
                .inner
                .water_reflection_camera_policy(water_y, false, far_scale, scope);
            if self.reflect_before_shadows {
                policy.sample_shadows = false;
            }
            if self.scoped_planar_reflection {
                policy.far_scale = far_scale;
                policy.use_sky_camera = true;
                policy.use_sun_camera = scope == WaterReflectionScope::Full;
                policy.cull_reflection_only = scope != WaterReflectionScope::SkyOnly;
                policy.world_clip_y = policy.cull_reflection_only.then_some(water_y);
            }
            return policy;
        }
        radiance::rendering::WaterReflectionCameraPolicy {
            far_scale,
            sample_shadows: false,
            use_secondary_world_fog: scope != WaterReflectionScope::SkyOnly,
            world_clip_y: Some(water_y),
            use_sky_camera: true,
            use_sun_camera: scope == WaterReflectionScope::Full,
            use_harbor_target: true,
            cull_reflection_only: scope != WaterReflectionScope::SkyOnly,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use radiance::rendering::{
        BlendMode, DefaultScenePreparer, DepthMode, ReflectionRole, ScenePreparer, SurfaceRole,
    };
    use radiance::scene::WaterReflectionScope;
    use std::rc::Rc;

    fn preparer() -> Pal5ScenePreparer {
        Pal5ScenePreparer {
            inner: Rc::new(DefaultScenePreparer),
            has_static_map_props: false,
            half_size_planar_reflection: false,
            reflect_before_shadows: false,
            scoped_planar_reflection: false,
            planar_refraction_snapshot: false,
        }
    }

    #[test]
    fn pal5_reflection_clip_policy_matches_static_prop_shaders() {
        use crate::programs::{PAL5_PRELIT_LIT_PROGRAM, STATIC_VERTEX_GLOSS_PROGRAM};

        let p = preparer();
        assert!(p.reflection_clips_program(STATIC_VERTEX_GLOSS_PROGRAM.key()));
        assert!(!p.reflection_clips_program(PAL5_PRELIT_LIT_PROGRAM.key()));
    }

    #[test]
    fn original_scope_limits_planar_buckets_without_enabling_harbor() {
        use WaterReflectionScope::{Full, SkyOnly, TerrainOnly};
        let mut p = preparer();
        assert_eq!(p.planar_reflection_height(1.26), 1.26);
        let role = |p: &Pal5ScenePreparer, scope, surface, blend, depth| {
            p.classify_reflection_object(surface, blend, depth, false, scope)
        };
        assert_eq!(
            role(
                &p,
                SkyOnly,
                SurfaceRole::Terrain,
                BlendMode::Opaque,
                DepthMode::TestWrite
            ),
            ReflectionRole::World
        );
        p.scoped_planar_reflection = true;
        assert_eq!(p.planar_reflection_height(1.26), 1.0);
        assert_eq!(p.planar_reflection_height(-1.26), -1.0);
        assert_eq!(
            role(
                &p,
                SkyOnly,
                SurfaceRole::Terrain,
                BlendMode::Opaque,
                DepthMode::TestWrite
            ),
            ReflectionRole::Exclude
        );
        assert_eq!(
            role(
                &p,
                SkyOnly,
                SurfaceRole::Terrain,
                BlendMode::AlphaBlend,
                DepthMode::Skybox
            ),
            ReflectionRole::Sky
        );
        assert_eq!(
            role(
                &p,
                TerrainOnly,
                SurfaceRole::Terrain,
                BlendMode::Opaque,
                DepthMode::TestWrite
            ),
            ReflectionRole::World
        );
        assert_eq!(
            role(
                &p,
                TerrainOnly,
                SurfaceRole::DeferredSkin,
                BlendMode::Opaque,
                DepthMode::TestWrite
            ),
            ReflectionRole::Exclude
        );
        assert_eq!(
            role(
                &p,
                Full,
                SurfaceRole::DeferredSkin,
                BlendMode::AlphaBlend,
                DepthMode::TestOnly
            ),
            ReflectionRole::Exclude
        );
        let policy = p.water_reflection_camera_policy(1., false, 0.5, TerrainOnly);
        assert_eq!(policy.far_scale, 0.5);
        assert!(policy.use_sky_camera);
        assert!(policy.cull_reflection_only);
        assert_eq!(policy.world_clip_y, Some(1.));
        assert!(!policy.use_sun_camera);
        assert!(
            p.water_reflection_camera_policy(1., false, 1., Full)
                .use_sun_camera
        );
        let sky = p.water_reflection_camera_policy(1., false, 1., SkyOnly);
        assert!(!sky.cull_reflection_only);
        assert_eq!(sky.world_clip_y, None);
        assert!(!policy.use_harbor_target);
    }

    #[test]
    fn harbor_reflection_classifies_sky_terrain_and_deferred_skin() {
        let p = preparer();
        // Skybox opaque always goes to Sky regardless of harbor scope.
        for scope in [
            WaterReflectionScope::SkyOnly,
            WaterReflectionScope::TerrainOnly,
            WaterReflectionScope::Full,
        ] {
            assert_eq!(
                p.classify_reflection_object(
                    SurfaceRole::Standard,
                    BlendMode::Opaque,
                    DepthMode::Skybox,
                    true,
                    scope,
                ),
                ReflectionRole::Sky,
            );
        }

        // SkyOnly excludes terrain and deferred skin.
        assert_eq!(
            p.classify_reflection_object(
                SurfaceRole::Terrain,
                BlendMode::Opaque,
                DepthMode::TestWriteLessEqual,
                true,
                WaterReflectionScope::SkyOnly,
            ),
            ReflectionRole::Exclude,
        );

        // TerrainOnly admits opaque terrain and excludes non-terrain + cutouts.
        assert_eq!(
            p.classify_reflection_object(
                SurfaceRole::Terrain,
                BlendMode::Opaque,
                DepthMode::TestWriteLessEqual,
                true,
                WaterReflectionScope::TerrainOnly,
            ),
            ReflectionRole::World,
        );
        assert_eq!(
            p.classify_reflection_object(
                SurfaceRole::Standard,
                BlendMode::Opaque,
                DepthMode::TestWriteLessEqual,
                true,
                WaterReflectionScope::TerrainOnly,
            ),
            ReflectionRole::Exclude,
        );

        // Full admits opaque/cutout world and routes AlphaBlend DeferredSkin to DeferredAfterSun.
        assert_eq!(
            p.classify_reflection_object(
                SurfaceRole::DeferredSkin,
                BlendMode::AlphaBlend,
                DepthMode::TestWriteLessEqual,
                true,
                WaterReflectionScope::Full,
            ),
            ReflectionRole::DeferredAfterSun,
        );
        assert_eq!(
            p.classify_reflection_object(
                SurfaceRole::Standard,
                BlendMode::AlphaTest,
                DepthMode::TestWriteLessEqual,
                true,
                WaterReflectionScope::Full,
            ),
            ReflectionRole::World,
        );
        assert_eq!(
            p.classify_reflection_object(
                SurfaceRole::Standard,
                BlendMode::AlphaBlend,
                DepthMode::TestOnlyLessEqual,
                true,
                WaterReflectionScope::Full,
            ),
            ReflectionRole::Exclude,
        );
    }

    #[test]
    fn harbor_camera_policy_differs_from_standard_water() {
        let p = preparer();
        let harbor_full =
            p.water_reflection_camera_policy(12.5, true, 0.75, WaterReflectionScope::Full);
        assert!((harbor_full.far_scale - 0.75).abs() < 1e-6);
        assert!(!harbor_full.sample_shadows);
        assert!(harbor_full.use_secondary_world_fog);
        assert_eq!(harbor_full.world_clip_y, Some(12.5));
        assert!(harbor_full.use_sky_camera);
        assert!(harbor_full.use_sun_camera);
        assert!(harbor_full.use_harbor_target);
        assert!(harbor_full.cull_reflection_only);

        let harbor_sky =
            p.water_reflection_camera_policy(12.5, true, 0.75, WaterReflectionScope::SkyOnly);
        assert!(!harbor_sky.use_sun_camera);
        assert!(!harbor_sky.use_secondary_world_fog);
        assert!(!harbor_sky.cull_reflection_only);

        let harbor_terrain =
            p.water_reflection_camera_policy(12.5, true, 0.75, WaterReflectionScope::TerrainOnly);
        assert!(harbor_terrain.use_secondary_world_fog);

        let non_harbor =
            p.water_reflection_camera_policy(12.5, false, 0.75, WaterReflectionScope::SkyOnly);
        assert!((non_harbor.far_scale - 1.0).abs() < 1e-6);
        assert!(non_harbor.sample_shadows);
        assert!(!non_harbor.use_secondary_world_fog);
        assert_eq!(non_harbor.world_clip_y, None);
        assert!(!non_harbor.use_sky_camera);
        assert!(!non_harbor.use_sun_camera);
        assert!(!non_harbor.use_harbor_target);
        assert!(!non_harbor.cull_reflection_only);
    }
}
