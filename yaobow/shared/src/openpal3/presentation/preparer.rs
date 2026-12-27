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

use super::programs::{
    PAL3_ACTOR_PROGRAM, PAL3_GEOM_PROGRAM, PAL3_LIGHTMAP_PROGRAM, PAL3_MSH_ACTOR_PROGRAM,
    PAL3_MV3_ACTOR_PROGRAM,
};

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
        blend: BlendMode,
        world_point: Vec3,
        scene_lights: &[SceneLightShading],
        _custom_flags: [f32; 4],
    ) -> [Option<SceneLightShading>; 2] {
        let baked = program == PAL3_LIGHTMAP_PROGRAM.key()
            && matches!(
                blend,
                BlendMode::Opaque | BlendMode::AlphaTest | BlendMode::AlphaBlend
            );
        if !baked
            && program != PAL3_ACTOR_PROGRAM.key()
            && program != PAL3_MSH_ACTOR_PROGRAM.key()
            && program != PAL3_MV3_ACTOR_PROGRAM.key()
            && program != PAL3_GEOM_PROGRAM.key()
        {
            return [None; 2];
        }
        let mut selected = Self::select_lights(
            world_point,
            scene_lights
                .iter()
                .copied()
                .filter(|light| !baked || light.affects_baked),
        );
        if baked {
            selected[1] = None;
        } else if program == PAL3_MV3_ACTOR_PROGRAM.key() || program == PAL3_MSH_ACTOR_PROGRAM.key()
        {
            // Both retail actor effects feed the computed specular slot into their ambient constant.
            for light in selected.iter_mut().flatten() {
                if let Some(specular) = light.specular {
                    light.ambient = specular;
                }
            }
        }
        selected
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::openpal3::presentation::programs::PAL3_PROP_PROGRAM;

    fn test_light(x: f32, diffuse: f32, affects_baked: bool) -> SceneLightShading {
        SceneLightShading {
            position: Vec3::new(x, 0.0, 0.0),
            diffuse: [diffuse; 3],
            ambient: [0.0; 3],
            specular: None,
            attenuation: [1.0, 0.0, 0.0],
            affects_baked,
        }
    }

    #[test]
    fn baked_lightmap_selects_at_most_one_baked_light_and_only_for_eligible_blends() {
        let lights = [
            test_light(0.0, 1.0, false),
            test_light(1.0, 0.9, true),
            test_light(2.0, 0.8, true),
        ];

        for blend in [
            BlendMode::Opaque,
            BlendMode::AlphaTest,
            BlendMode::AlphaBlend,
        ] {
            let selected = Pal3ScenePreparer.select_instance_lights(
                PAL3_LIGHTMAP_PROGRAM.key(),
                blend,
                Vec3::new(0.0, 0.0, 0.0),
                &lights,
                [0.0; 4],
            );
            assert_eq!(selected[0].map(|l| l.position.x), Some(1.0));
            assert!(selected[1].is_none(), "baked lightmaps must cap at 1 light");
        }

        for blend in [BlendMode::Additive, BlendMode::Screen, BlendMode::Multiply] {
            let selected = Pal3ScenePreparer.select_instance_lights(
                PAL3_LIGHTMAP_PROGRAM.key(),
                blend,
                Vec3::new(0.0, 0.0, 0.0),
                &lights,
                [0.0; 4],
            );
            assert!(
                selected[0].is_none() && selected[1].is_none(),
                "blend {:?} must not receive baked lightmap lights",
                blend
            );
        }
    }

    #[test]
    fn actor_and_geom_select_two_lights_while_prop_opts_out() {
        let lights = [test_light(0.0, 1.0, false), test_light(1.0, 0.8, true)];

        for key in [
            PAL3_ACTOR_PROGRAM.key(),
            PAL3_MSH_ACTOR_PROGRAM.key(),
            PAL3_MV3_ACTOR_PROGRAM.key(),
            PAL3_GEOM_PROGRAM.key(),
        ] {
            let selected = Pal3ScenePreparer.select_instance_lights(
                key,
                BlendMode::Opaque,
                Vec3::new(0.0, 0.0, 0.0),
                &lights,
                [0.0; 4],
            );
            assert_eq!(selected[0].map(|l| l.position.x), Some(0.0));
            assert_eq!(selected[1].map(|l| l.position.x), Some(1.0));
        }

        assert!(!PAL3_PROP_PROGRAM.uses_instance_lights);
        let prop_selected = Pal3ScenePreparer.select_instance_lights(
            PAL3_PROP_PROGRAM.key(),
            BlendMode::Opaque,
            Vec3::new(0.0, 0.0, 0.0),
            &lights,
            [0.0; 4],
        );
        assert!(prop_selected[0].is_none() && prop_selected[1].is_none());
    }
}
