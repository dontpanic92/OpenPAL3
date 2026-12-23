//! PAL5/PAL5Q-specific presentation helpers that pack into `radiance::scene::SceneLighting::custom_frame_params`.
//!
//! Slot mapping matches the std140 UBO layout expected by `yaobow/shared/shaders/openpal5/*.frag`:
//! - Slot 0 (`1024`): `pal5StaticGlossLift` — `[r, g, b, 1.0]` when active, `[0; 4]` otherwise
//! - Slot 1 (`1040`): `pal5SkinLighting` — `[mix, 1.0, 0.0, 0.0]` when active, `[0; 4]` otherwise
//! - Slot 2 (`1056`): `pal5PrelitAmbient` — `[r, g, b, 1.0]` when active, `[0; 4]` otherwise
//! - Slot 3 (`1072`): `pal5PrelitSun` — `[r, g, b, 0.0]` when active, `[0; 4]` otherwise
//! - Slot 4 (`1088`): `pal5Unshadowed` — `[gloss_specular, skin_ambient_scale, 0.0, 1.0]` when active

use radiance::scene::SceneLighting;

/// Lighting overrides for PAL5 scenes without sun shadows (e.g. retail PAL5).
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Pal5UnshadowedLighting {
    /// Specular intensity for static gloss materials (`MapInfo.ini` `GlossSpecular`).
    pub gloss_specular: f32,
    /// Scale applied to skin material ambient.
    pub skin_ambient_scale: f32,
}

const SLOT_STATIC_GLOSS_LIFT: usize = 0;
const SLOT_SKIN_LIGHTING: usize = 1;
const SLOT_PRELIT_AMBIENT: usize = 2;
const SLOT_PRELIT_SUN: usize = 3;
const SLOT_UNSHADOWED: usize = 4;

pub fn set_static_gloss_lift(lighting: &mut SceneLighting, lift: Option<[f32; 3]>) {
    lighting.custom_frame_params[SLOT_STATIC_GLOSS_LIFT] =
        lift.map_or([0.0; 4], |[r, g, b]| [r, g, b, 1.0]);
}

pub fn static_gloss_lift(lighting: &SceneLighting) -> Option<[f32; 3]> {
    let slot = lighting.custom_frame_params[SLOT_STATIC_GLOSS_LIFT];
    (slot[3] != 0.0).then_some([slot[0], slot[1], slot[2]])
}

pub fn set_skin_ambient_mix(lighting: &mut SceneLighting, mix: Option<f32>) {
    lighting.custom_frame_params[SLOT_SKIN_LIGHTING] =
        mix.map_or([0.0; 4], |m| [m, 1.0, 0.0, 0.0]);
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
    lighting.custom_frame_params[SLOT_UNSHADOWED] = unshadowed.map_or([0.0; 4], |u| {
        [u.gloss_specular, u.skin_ambient_scale, 0.0, 1.0]
    });
}
