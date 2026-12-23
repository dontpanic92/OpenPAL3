//! PAL3 / PAL3A scene fog modes and encoding into `SceneLighting::custom_fog_*`.

use radiance::scene::SceneLighting;

/// PAL3 / PAL3A authored fog modes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Pal3Fog {
    Height {
        color: [f32; 3],
        plane_offset: f32,
        affects_vertex_color: bool,
    },
    Depth {
        color: [f32; 3],
        start: f32,
        end: f32,
        strength: f32,
    },
}

/// Encode `Pal3Fog` into the generic `(custom_fog_params, custom_fog_color)` pair
/// consumed by PAL3 shaders at `PerFrameUbo` offsets 960 and 976.
pub fn encode_pal3_fog(fog: Option<Pal3Fog>) -> ([f32; 4], [f32; 4]) {
    let (params, color) = match fog {
        Some(Pal3Fog::Height {
            color,
            plane_offset,
            affects_vertex_color,
        }) => (
            [
                2.,
                plane_offset,
                100.,
                if affects_vertex_color { 1. } else { 0. },
            ],
            color,
        ),
        Some(Pal3Fog::Depth {
            color,
            start,
            end,
            strength,
        }) => ([1., start, end, strength], color),
        None => ([0.; 4], [0.; 3]),
    };
    (params, [color[0], color[1], color[2], 0.])
}

/// Decode `SceneLighting::custom_fog_*` back into `Option<Pal3Fog>`.
pub fn decode_pal3_fog(lighting: &SceneLighting) -> Option<Pal3Fog> {
    let p = lighting.custom_fog_params;
    let c = lighting.custom_fog_color;
    if p[0] == 2. {
        Some(Pal3Fog::Height {
            color: [c[0], c[1], c[2]],
            plane_offset: p[1],
            affects_vertex_color: p[3] != 0.,
        })
    } else if p[0] == 1. {
        Some(Pal3Fog::Depth {
            color: [c[0], c[1], c[2]],
            start: p[1],
            end: p[2],
            strength: p[3],
        })
    } else {
        None
    }
}

/// Apply `Option<Pal3Fog>` onto `SceneLighting::custom_fog_*`.
pub fn apply_pal3_fog(lighting: &mut SceneLighting, fog: Option<Pal3Fog>) {
    let (params, color) = encode_pal3_fog(fog);
    lighting.custom_fog_params = params;
    lighting.custom_fog_color = color;
}
