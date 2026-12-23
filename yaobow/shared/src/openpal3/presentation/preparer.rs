//! PAL3 / PAL3A `ScenePreparer` implementation: composes `DefaultScenePreparer`
//! and supplies PAL3's per-draw nearest-2 light selection policy.

use radiance::{
    math::Vec3,
    rendering::{
        BlendMode, DefaultScenePreparer, PreparedView, ProgramKey, ScenePrepareContext,
        ScenePreparer,
    },
    scene::SceneLightShading,
};

use super::programs::{PAL3_GEOM_PROGRAM, PAL3_LIGHTMAP_PROGRAM};

/// PAL3 / PAL3A scene preparer.
pub struct Pal3ScenePreparer;

impl Pal3ScenePreparer {
    /// Original PAL3 nearest-2 light selection by attenuated mean diffuse intensity.
    pub fn select_lights(
        point: Vec3,
        lights: impl IntoIterator<Item = SceneLightShading>,
    ) -> [Option<SceneLightShading>; 2] {
        let mut selected = [None; 2];
        let mut scores = [0.; 2];
        for light in lights {
            let distance = Vec3::sub(&light.position, &point).norm();
            let [a0, a1, a2] = light.attenuation;
            let attenuation = (1. / (a0 + distance * (a1 + distance * a2))).min(1.);
            let score = light.diffuse.iter().sum::<f32>() / 3. * attenuation;
            if score > scores[0] {
                selected[1] = selected[0];
                scores[1] = scores[0];
                selected[0] = Some(light);
                scores[0] = score;
            } else if score > scores[1] {
                selected[1] = Some(light);
                scores[1] = score;
            }
        }
        selected
    }
}

impl ScenePreparer for Pal3ScenePreparer {
    fn prepare_view(&self, ctx: &ScenePrepareContext<'_>) -> PreparedView {
        DefaultScenePreparer.prepare_view(ctx)
    }

    fn select_instance_lights(
        &self,
        program: ProgramKey,
        _blend: BlendMode,
        world_point: Vec3,
        scene_lights: &[SceneLightShading],
        custom_flags: [f32; 4],
    ) -> [Option<SceneLightShading>; 2] {
        let baked_lightmap = program == PAL3_LIGHTMAP_PROGRAM.key()
            || (program == PAL3_GEOM_PROGRAM.key() && custom_flags[0] > 0.5);
        Self::select_lights(
            world_point,
            scene_lights
                .iter()
                .copied()
                .filter(|light| !baked_lightmap || light.affects_baked),
        )
    }
}
