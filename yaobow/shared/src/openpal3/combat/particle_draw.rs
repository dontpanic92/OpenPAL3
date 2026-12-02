use encoding::{DecoderTrap, Encoding};
use fileformats::pal3::particle::{ParticleFile, ParticleParameters};

use super::{
    effect_playback::PlaybackError,
    particle_runtime::{ParticleGroupState, X87},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParticleBlendFactor {
    One,
    SourceAlpha,
    InverseSourceAlpha,
}

/// Assigned p_add/p_alpha GBF states, not a fully resolved device pipeline.
/// None means inherited. Culling, fog, alpha comparison/reference, mip filtering
/// and all other unlisted states must also come from the actual render context.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ParticleMaterialContract {
    pub resource_name: &'static str,
    pub source_blend: ParticleBlendFactor,
    pub destination_blend: ParticleBlendFactor,
    pub depth_test: Option<bool>,
    pub alpha_test: bool,
    pub alpha_modulate: Option<bool>,
    pub linear_min_mag: Option<bool>,
}

impl ParticleMaterialContract {
    pub fn from_parameters(parameters: &ParticleParameters) -> Self {
        if parameters.settings[11] == 0 {
            Self {
                resource_name: "gfxscript\\p_add.gbf",
                source_blend: ParticleBlendFactor::One,
                destination_blend: ParticleBlendFactor::One,
                depth_test: Some(true),
                alpha_test: false,
                alpha_modulate: None,
                linear_min_mag: None,
            }
        } else {
            Self {
                resource_name: "gfxscript\\p_alpha.gbf",
                source_blend: ParticleBlendFactor::SourceAlpha,
                destination_blend: ParticleBlendFactor::InverseSourceAlpha,
                depth_test: None,
                alpha_test: true,
                alpha_modulate: Some(true),
                linear_min_mag: Some(true),
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
#[repr(C)]
pub struct ParticleVertex {
    pub position: [f32; 3],
    pub argb: u32,
    pub uv: [f32; 2],
}

/// Camera-space triangles submitted with identity, not a GPU draw. Both GBFs
/// disable lighting/depth writes and modulate texture*diffuse RGB.
pub struct ParticleDrawPacket {
    pub vertices: Vec<ParticleVertex>,
    pub texture_name: Option<String>,
    pub material: ParticleMaterialContract,
}

/// Actual 1002b770 CPU preparation. `matrix` is the current native matrix-stack
/// top, including any caller-owned world/view composition. No second transform
/// is applied after billboarding. State, slot flags, raw alpha and RNG are not
/// changed; the live prefix determines which slots render.
pub fn prepare_group(
    par: &str,
    definition: &ParticleFile,
    index: usize,
    group: &ParticleGroupState,
    matrix: &[f32; 16],
) -> Result<ParticleDrawPacket, PlaybackError> {
    if group.capacity != definition.capacity_per_group as usize
        || group.live > group.capacity
        || group.units.len() < group.live
        || group.units.len() > group.capacity
        || !definition.space_scale.is_finite()
        || matrix.iter().any(|v| !v.is_finite())
    {
        return Err(PlaybackError::InvalidParameters);
    }
    let parameter = definition
        .groups
        .get(index)
        .and_then(|binding| definition.parameters.get(binding.parameter as usize))
        .ok_or(PlaybackError::InvalidParameters)?;
    let mut reciprocal = [0.; 2];
    for (axis, field) in [10, 9].into_iter().enumerate() {
        let count = i32::try_from(parameter.settings[field])
            .ok()
            .filter(|&count| count > 0)
            .ok_or(PlaybackError::InvalidParameters)?;
        reciprocal[axis] = wide(1.)
            .divide(X87::from(f64::from(count)))
            .ok_or(PlaybackError::InvalidParameters)?
            .store_f32();
    }
    let count = group
        .live
        .checked_mul(6)
        .filter(|&count| count <= i32::MAX as usize)
        .ok_or(PlaybackError::AllocationFailed)?;
    let mut vertices = Vec::new();
    vertices
        .try_reserve_exact(count)
        .map_err(|_| PlaybackError::AllocationFailed)?;
    for unit in &group.units[..group.live] {
        let mut center = [value(unit[13])?, value(unit[14])?, value(unit[15])?];
        if definition.settings[0] != 0 {
            for value in &mut center {
                *value = finite(
                    wide(definition.space_scale)
                        .multiply(wide(*value))
                        .store_f32(),
                )?;
            }
        }
        let [x, y, z] = center.map(wide);
        let m = matrix.map(wide);
        center = [
            m[4].multiply(y)
                .add(m[0].multiply(x))
                .add(m[8].multiply(z))
                .add(m[12]),
            m[5].multiply(y)
                .add(m[9].multiply(z))
                .add(m[1].multiply(x))
                .add(m[13]),
            m[10]
                .multiply(z)
                .add(m[6].multiply(y))
                .add(m[2].multiply(x))
                .add(m[14]),
        ]
        .map(X87::store_f32);
        if center.iter().any(|v| !v.is_finite()) {
            return Err(PlaybackError::InvalidParameters);
        }
        let half = finite(
            wide(definition.space_scale)
                .multiply(wide(value(unit[16])?))
                .multiply(wide(0.5))
                .store_f32(),
        )?;
        let radians = wide(value(unit[19])?)
            .multiply(wide(f32::from_bits(0x3c8efa35)))
            .store();
        if radians.abs() >= 9223372036854775808. {
            return Err(PlaybackError::InvalidParameters);
        }
        // Controlled CPU-oracle behavior, not live Windows x87 acceptance.
        let cosine = wide(radians.cos() as f32);
        let sine = wide(radians.sin() as f32);
        let negative_cosine = wide(finite(wide(-half).multiply(cosine).store_f32())?);
        let negative_sine = wide(-half).multiply(sine);
        let positive_cosine = wide(half).multiply(cosine);
        let stored_cosine = wide(finite(positive_cosine.store_f32())?);
        let positive_sine = wide(half).multiply(sine);
        let [x, y, _] = center.map(wide);
        // Keep the native asymmetric spills: corner1 retains its X cosine
        // product, while later corners reload that product from f32.
        let corners = [
            [
                negative_cosine.add(negative_sine.negate()).add(x),
                negative_cosine.add(negative_sine).add(y),
            ],
            [
                positive_cosine.add(negative_sine.negate()).add(x),
                positive_sine.add(negative_cosine).add(y),
            ],
            [
                stored_cosine.add(positive_sine.negate()).add(x),
                stored_cosine.add(positive_sine).add(y),
            ],
            [
                negative_cosine.add(positive_sine.negate()).add(x),
                stored_cosine.add(negative_sine).add(y),
            ],
        ];
        let u = X87::from(f64::from(unit[5] as i32)).multiply(wide(reciprocal[0]));
        let v = wide(1.).add(
            X87::from(f64::from(unit[6].wrapping_add(1) as i32))
                .multiply(wide(reciprocal[1]))
                .negate(),
        );
        let uv = [
            [u, v],
            [u.add(wide(reciprocal[0])), v],
            [u.add(wide(reciprocal[0])), v.add(wide(reciprocal[1]))],
            [u, v.add(wide(reciprocal[1]))],
        ];
        let mut quad = [ParticleVertex {
            position: [0.; 3],
            argb: unit[18],
            uv: [0.; 2],
        }; 4];
        for corner in 0..4 {
            quad[corner].position = [
                finite(corners[corner][0].store_f32())?,
                finite(corners[corner][1].store_f32())?,
                center[2],
            ];
            quad[corner].uv = uv[corner].map(X87::store_f32);
        }
        vertices.extend([0, 1, 2, 0, 2, 3].map(|corner| quad[corner]));
    }
    Ok(ParticleDrawPacket {
        vertices,
        texture_name: texture_resource_name(par, parameter)?,
        material: ParticleMaterialContract::from_parameters(parameter),
    })
}

/// The native loader explicitly strips texture directories, then inserts
/// partexture under the full PAR directory. This is not an archive-name fallback.
pub fn texture_resource_name(
    par: &str,
    parameters: &ParticleParameters,
) -> Result<Option<String>, PlaybackError> {
    let end = parameters
        .texture
        .iter()
        .position(|&b| b == 0)
        .ok_or(PlaybackError::InvalidParameters)?;
    if end == 0 {
        return Ok(None);
    }
    // Original strrchr searches bytes, including 0x5c inside a GBK character.
    let basename = parameters.texture[..end]
        .rsplit(|&b| b == b'/' || b == b'\\')
        .next()
        .unwrap();
    let name = encoding::all::GBK
        .decode(basename, DecoderTrap::Strict)
        .map_err(|_| PlaybackError::InvalidParameters)?;
    let par = par.replace('\\', "/");
    if name.is_empty()
        || matches!(name.as_str(), "." | "..")
        || name.contains(':')
        || name.chars().any(char::is_control)
        || par.split('/').any(|part| {
            part.is_empty()
                || matches!(part, "." | "..")
                || part.contains(':')
                || part.chars().any(char::is_control)
        })
    {
        return Err(PlaybackError::InvalidParameters);
    }
    let (parent, _) = par
        .rsplit_once('/')
        .ok_or(PlaybackError::InvalidParameters)?;
    Ok(Some(format!("{parent}/partexture/{name}").to_lowercase()))
}

fn value(bits: u32) -> Result<f32, PlaybackError> {
    finite(f32::from_bits(bits))
}

fn finite(value: f32) -> Result<f32, PlaybackError> {
    if value.is_finite() {
        Ok(value)
    } else {
        Err(PlaybackError::InvalidParameters)
    }
}

fn wide(value: f32) -> X87 {
    X87::from(f64::from(value))
}

#[cfg(test)]
mod tests {
    use super::*;

    const IDENTITY: [f32; 16] = [
        1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.,
    ];

    fn definition() -> ParticleFile {
        let mut bytes = b"sgpar\0".to_vec();
        for word in [0x10001, 3, 0x100, 0, 2f32.to_bits(), 1, 1, 1] {
            bytes.extend(word.to_le_bytes());
        }
        bytes.resize(38 + 21560 + 32008 + 76, 0);
        let mut file = ParticleFile::read(&bytes).unwrap();
        file.parameters[0].settings[9] = 2;
        file.parameters[0].settings[10] = 4;
        let texture = b"C:\\old\\nested\\foo.jpg";
        file.parameters[0].texture[..texture.len()].copy_from_slice(texture);
        file
    }

    fn group() -> ParticleGroupState {
        let mut unit = [f32::NAN.to_bits(); 22];
        unit[0] = 0;
        unit[5] = 1;
        unit[6] = 0;
        unit[13..17].copy_from_slice(&[1f32, 2., 3., 4.].map(f32::to_bits));
        unit[18] = 0x1234abcd;
        unit[19] = 0;
        unit[20] = u32::MAX;
        ParticleGroupState {
            capacity: 3,
            elapsed: f64::NAN,
            emitter_data: [u32::MAX; 10],
            remainder: f64::NAN,
            live: 1,
            units: vec![unit],
        }
    }

    #[test]
    fn particle_draw_uses_live_prefix_camera_space_and_native_atlas_axes() {
        let mut file = definition();
        let state = group();
        let before = state.units.clone();
        let packet =
            prepare_group("effect/gbparticle/test.par", &file, 0, &state, &IDENTITY).unwrap();
        assert_eq!(
            packet.texture_name.as_deref(),
            Some("effect/gbparticle/partexture/foo.jpg")
        );
        for (vertex, (position, uv)) in packet.vertices.iter().zip([
            ([-2., 0., 6.], [0.25, 0.5]),
            ([6., 0., 6.], [0.5, 0.5]),
            ([6., 8., 6.], [0.5, 1.]),
            ([-2., 0., 6.], [0.25, 0.5]),
            ([6., 8., 6.], [0.5, 1.]),
            ([-2., 8., 6.], [0.25, 1.]),
        ]) {
            assert_eq!(vertex.position, position);
            assert_eq!(vertex.uv, uv);
            assert_eq!(vertex.argb, 0x1234abcd);
        }
        assert_eq!(state.units, before);
        file.settings[0] = 0;
        let packet = prepare_group("effect/test.par", &file, 0, &state, &IDENTITY).unwrap();
        assert_eq!(packet.vertices[0].position, [-3., -2., 3.]);
        assert_eq!(
            packet.texture_name.as_deref(),
            Some("effect/partexture/foo.jpg")
        );
    }

    #[test]
    fn particle_draw_preserves_point_summation_order_and_rejects_unsafe_used_values() {
        let mut file = definition();
        file.settings[0] = 0;
        let mut state = group();
        state.units[0][13..17].copy_from_slice(&[1e20f32, 1e20, 1., 0.].map(f32::to_bits));
        let matrix = [
            1., 1., 1., 0., -1., -1., -1., 0., 1., 1., 1., 0., 0., 0., 0., 1.,
        ];
        let packet = prepare_group("effect/a.par", &file, 0, &state, &matrix).unwrap();
        assert!(packet.vertices.iter().all(|v| v.position == [1., 0., 0.]));
        state.units[0][19] = f32::MAX.to_bits();
        let before = state.units.clone();
        assert!(prepare_group("effect/a.par", &file, 0, &state, &matrix).is_err());
        assert_eq!(state.units, before);
        state.units[0][19] = 0;
        file.parameters[0].settings[10] = 0;
        assert!(prepare_group("effect/a.par", &file, 0, &state, &matrix).is_err());
        file.parameters[0].texture.fill(b'a');
        assert!(texture_resource_name("effect/a.par", &file.parameters[0]).is_err());
        file.parameters[0].texture.fill(0);
        file.parameters[0].texture[..8].copy_from_slice(b"foo.jpg\0");
        assert!(texture_resource_name("effect/../a.par", &file.parameters[0]).is_err());
        file.parameters[0].texture.fill(0);
        file.parameters[0].texture[..6].copy_from_slice(&[0x81, 0x5c, b'.', b'j', b'p', b'g']);
        assert_eq!(
            texture_resource_name("effect/a.par", &file.parameters[0])
                .unwrap()
                .as_deref(),
            Some("effect/partexture/.jpg")
        );
    }

    #[test]
    fn particle_runtime_draw_selects_one_group_without_reapplying_cached_world_or_time() {
        use super::super::particle_runtime::ParticleRuntime;
        use std::rc::Rc;

        let mut runtime = ParticleRuntime::new(Rc::new(definition())).unwrap();
        assert!(
            runtime
                .prepare_group_draw("effect/a.par", 0, &[f32::NAN; 16])
                .unwrap()
                .is_none()
        );
        runtime.update_frame(0., 1., 1.).unwrap();
        runtime.update_frame(0., 0.125, 1.).unwrap();
        let mut cached_world = IDENTITY;
        cached_world[12] = 1000.;
        let initial = group().units[0];
        runtime
            .drain_with(cached_world, |_, _, state, _| {
                *state.storage_for(0)? = initial;
                state.live = 1;
                Ok(())
            })
            .unwrap();
        let mut queue_matrix = IDENTITY;
        queue_matrix[12..15].copy_from_slice(&[10., 20., 30.]);
        for _ in 0..2 {
            let packet = runtime
                .prepare_group_draw("effect/a.par", 0, &queue_matrix)
                .unwrap()
                .unwrap();
            assert_eq!(packet.vertices[0].position, [8., 20., 36.]);
            assert_eq!(runtime.elapsed(), 0.125);
        }
        assert!(
            runtime
                .prepare_group_draw("effect/a.par", 1, &queue_matrix)
                .is_err()
        );
    }

    #[test]
    #[ignore = "requires PAL3_PARTICLE_DRAW_ORACLE and PAL3_ASSET_PATH"]
    fn original_particle_camera_vertices_atlas_materials_and_resources_match() {
        use common::store_ext::StoreExt2;
        use serde_json::Value;
        use std::collections::HashSet;

        fn words(value: &Value) -> Vec<u32> {
            value
                .as_array()
                .unwrap()
                .iter()
                .map(|w| w.as_u64().unwrap() as u32)
                .collect()
        }
        let fixture: Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_PARTICLE_DRAW_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        let vfs = packfs::init_virtual_fs(std::env::var("PAL3_ASSET_PATH").unwrap(), None);
        let read = |name: &str| {
            vfs.read_to_end(format!("/basedata/basedata/{}", name.replace('\\', "/")))
                .unwrap()
        };
        let mut authored = HashSet::new();
        let mut assets = HashSet::new();
        let mut draws = 0;
        let mut failures = 0;
        for case in fixture["cases"].as_array().unwrap() {
            let name = case["name"].as_str().unwrap();
            let index = case["group"].as_u64().unwrap() as usize;
            let label = case["label"].as_str().unwrap();
            let mut file = ParticleFile::read(&read(name)).unwrap();
            file.capacity_per_group = 3;
            file.settings[0] = case["coordinate"].as_u64().unwrap() as u32;
            file.space_scale = f32::from_bits(case["scale"].as_u64().unwrap() as u32);
            let parameter = &mut file.parameters[file.groups[index].parameter as usize];
            parameter.settings = words(&case["settings"]).try_into().unwrap();
            if let Some(texture) = case["texture"].as_array() {
                parameter.texture.fill(0);
                for (destination, source) in parameter.texture.iter_mut().zip(texture) {
                    *destination = source.as_u64().unwrap() as u8;
                }
            }
            let units = case["units"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| words(v).try_into().unwrap())
                .collect::<Vec<_>>();
            let group = ParticleGroupState {
                capacity: 3,
                elapsed: 0.,
                emitter_data: [0; 10],
                remainder: 0.,
                live: units.len(),
                units,
            };
            if label == "authored" {
                assets.insert(name);
                authored.insert((name, index));
            }
            for record in case["records"].as_array().unwrap() {
                if record["fail"] == true {
                    assert!(words(&record["vertices"]).iter().all(|&w| w == 0xcccccccc));
                    assert_eq!(record["events"].as_array().unwrap().len(), 2);
                    assert_eq!(record["dirty"], 1);
                    failures += 1;
                    continue;
                }
                let context = format!("{name} group{index} {label}");
                let matrix = words(&record["matrix"])
                    .into_iter()
                    .map(f32::from_bits)
                    .collect::<Vec<_>>()
                    .try_into()
                    .unwrap();
                let packet = prepare_group(name, &file, index, &group, &matrix)
                    .unwrap_or_else(|e| panic!("{context}: {e:?}"));
                let native = words(&record["vertices"]);
                let actual = packet
                    .vertices
                    .iter()
                    .flat_map(|v| {
                        [
                            v.position[0].to_bits(),
                            v.position[1].to_bits(),
                            v.position[2].to_bits(),
                            v.argb,
                            v.uv[0].to_bits(),
                            v.uv[1].to_bits(),
                        ]
                    })
                    .collect::<Vec<_>>();
                assert_eq!(actual.len(), native.len(), "{context}");
                for (word, (&actual, &expected)) in actual.iter().zip(&native).enumerate() {
                    assert_eq!(actual, expected, "{context} word{word}");
                }
                assert_eq!(
                    packet.texture_name.as_deref(),
                    Some(
                        case["resolved_texture"]
                            .as_str()
                            .unwrap()
                            .replace('\\', "/")
                            .to_lowercase()
                            .as_str()
                    ),
                    "{context}"
                );
                let material = packet.material;
                assert_eq!(
                    material.resource_name,
                    case["material"].as_str().unwrap(),
                    "{context}"
                );
                let states = &fixture["materials"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|m| m["name"] == material.resource_name)
                    .unwrap()["states"];
                let boolean = |key: &str| states[key].as_str().map(|v| v == "true");
                let blend = |factor| match factor {
                    ParticleBlendFactor::One => "one",
                    ParticleBlendFactor::SourceAlpha => "srcalpha",
                    ParticleBlendFactor::InverseSourceAlpha => "invsrcalpha",
                };
                assert_eq!(states["srcblend"], blend(material.source_blend));
                assert_eq!(states["destblend"], blend(material.destination_blend));
                assert_eq!(boolean("zenable"), material.depth_test);
                assert_eq!(boolean("alphatestenable"), Some(material.alpha_test));
                assert_eq!(
                    states["alphaop[0]"].as_str().map(|v| v == "modulate"),
                    material.alpha_modulate
                );
                for filter in ["minfilter[0]", "magfilter[0]"] {
                    assert_eq!(
                        states[filter].as_str().map(|v| v == "linear"),
                        material.linear_min_mag
                    );
                }
                assert_eq!(boolean("lighting"), Some(false));
                assert_eq!(boolean("zwriteenable"), Some(false));
                assert_eq!(states["colorop[0]"], "modulate");
                for inherited in [
                    "cullmode",
                    "fogenable",
                    "alphafunc",
                    "alpharef",
                    "mipfilter[0]",
                ] {
                    assert!(states[inherited].is_null());
                }
                assert_eq!(record["events"].as_array().unwrap().len(), 3);
                assert_eq!(record["dirty"], 0);
                draws += 1;
            }
        }
        assert_eq!((assets.len(), authored.len()), (57, 70));
        assert_eq!((draws, failures), (756, 252));
        println!(
            "native particle draw: {draws} full CPU packets and {failures} native lock-failure states"
        );
    }
}
