use fileformats::pal3::particle::ParticleFile;

use super::{
    effect_playback::PlaybackError,
    particle_parameters::{sample_components, sample_curve},
    particle_runtime::{ParticleGroupState, X87},
    particle_shapes::{ParticleEmitterShape, ParticleRng},
};

/// One native CreateOneParticle request, not a physical update or frame kernel.
/// The shape/matrix must belong to this group's emitter; `world` is the effect's
/// cached native matrix. Untouched slot words survive replacement and reset.
pub fn create_particle(
    definition: &ParticleFile,
    group_index: usize,
    state: &mut ParticleGroupState,
    shape: &ParticleEmitterShape,
    shape_matrix: &[f32; 16],
    world: &[f32; 16],
    rng: &mut ParticleRng,
) -> Result<Option<usize>, PlaybackError> {
    if state.capacity != definition.capacity_per_group as usize
        || state.live > state.capacity
        || state.units.len() < state.live
        || state.units.len() > state.capacity
    {
        return Err(PlaybackError::InvalidParameters);
    }
    let appending = state.live < state.capacity;
    let mut next = *rng;
    let index = if appending {
        state.live
    } else {
        match definition.settings[1] {
            0 => return Ok(None),
            1 => {
                let mut oldest = -1.;
                let mut selected = None;
                for (index, unit) in state.units[..state.live].iter().enumerate() {
                    let elapsed = f64::from_bits(u64::from(unit[2]) | (u64::from(unit[3]) << 32));
                    if !elapsed.is_finite() {
                        return Err(PlaybackError::InvalidParameters);
                    }
                    if elapsed > oldest {
                        oldest = elapsed;
                        selected = Some(index);
                    }
                }
                // Native leaves its index uninitialized when no age exceeds -1.
                selected.ok_or(PlaybackError::InvalidParameters)?
            }
            _ => {
                if state.capacity == 0 {
                    return Err(PlaybackError::InvalidParameters);
                }
                next.next_u15() as usize % state.capacity
            }
        }
    };
    let binding = definition
        .groups
        .get(group_index)
        .ok_or(PlaybackError::InvalidParameters)?;
    let parameters = definition
        .parameters
        .get(binding.parameter as usize)
        .ok_or(PlaybackError::InvalidParameters)?;
    let frames = parameters.settings[9];
    if frames == 0 || frames > i32::MAX as u32 {
        return Err(PlaybackError::InvalidParameters);
    }
    let mut unit = state.units.get(index).copied().unwrap_or([0; 22]);
    unit[0] = 1;
    unit[2..4].fill(0);
    let lifetime = [state.emitter_data[8], state.emitter_data[7]].map(f32::from_bits);
    if lifetime.iter().any(|v| !v.is_finite()) {
        return Err(PlaybackError::InvalidParameters);
    }
    let lifetime = next.random(lifetime[0], lifetime[1]).store_f32();
    if !lifetime.is_finite() {
        return Err(PlaybackError::InvalidParameters);
    }
    unit[4] = lifetime.to_bits();
    unit[20] = if parameters.settings[6] != 0 && next.next_u15() & 1 != 0 {
        u32::MAX
    } else {
        1
    };
    unit[5] = 0;
    unit[6] = next.next_u15() % frames;
    unit[16] = sample_components::<1>(&parameters.curves[0], 0.)?[0].to_bits();
    // Curve 1 is evaluated natively, but none of its returned words are used.
    let alpha = sample_components::<1>(&parameters.curves[2], 0.)?[0];
    unit[17] = alpha.to_bits();
    unit[19] = 0;
    let [red, green, blue] = sample_curve(&parameters.curves[3], 0.)?.map(|v| native_byte(wide(v)));
    unit[18] = u32::from_be_bytes([
        native_byte(wide(alpha).multiply(wide(255.))),
        red,
        green,
        blue,
    ]);
    let mut velocity = shape.velocity(&mut next, &state.emitter_data)?;
    let mut position = shape.position(&mut next, shape_matrix)?;
    if definition.settings[0] == 0 {
        if !definition.space_scale.is_finite() || world.iter().any(|v| !v.is_finite()) {
            return Err(PlaybackError::InvalidParameters);
        }
        position = position.map(|v| wide(v).multiply(wide(definition.space_scale)).store_f32());
        if position.iter().any(|v| !v.is_finite()) {
            return Err(PlaybackError::InvalidParameters);
        }
        let [x, y, z] = position.map(wide);
        let m = world.map(wide);
        // Native point/vector helpers use different summation orders.
        position = [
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
        let [x, y, z] = velocity.map(wide);
        velocity = [
            m[4].multiply(y).add(m[8].multiply(z)).add(m[0].multiply(x)),
            m[1].multiply(x).add(m[5].multiply(y)).add(m[9].multiply(z)),
            m[2].multiply(x)
                .add(m[6].multiply(y))
                .add(m[10].multiply(z)),
        ]
        .map(X87::store_f32);
    }
    if position.iter().chain(&velocity).any(|v| !v.is_finite()) {
        return Err(PlaybackError::InvalidParameters);
    }
    unit[7..10].copy_from_slice(&velocity.map(f32::to_bits));
    unit[13..16].copy_from_slice(&position.map(f32::to_bits));
    *state.storage_for(index)? = unit;
    state.live += usize::from(appending);
    *rng = next;
    Ok(Some(index))
}

fn wide(value: f32) -> X87 {
    X87::from(f64::from(value))
}

// Native truncates/wraps, including low-byte zero for integer-indefinite.
pub(super) fn native_byte(value: X87) -> u8 {
    value.truncate_i64().unwrap_or(i64::MIN) as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    const IDENTITY: [f32; 16] = [
        1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.,
    ];

    fn definition() -> ParticleFile {
        let mut bytes = b"sgpar\0".to_vec();
        for word in [0x10001, 3, 1, 1, 1f32.to_bits(), 1, 1, 1] {
            bytes.extend(word.to_le_bytes());
        }
        bytes.resize(38 + 21560 + 32008 + 76, 0);
        let mut file = ParticleFile::read(&bytes).unwrap();
        let parameter = &mut file.parameters[0];
        parameter.settings[6] = 0x100;
        parameter.settings[9] = 1;
        let values = [
            [2.25f32, f32::NAN, f32::NAN],
            [f32::NAN; 3],
            [1.5, f32::NAN, f32::NAN],
            [256.75, -1.75, 511.9],
        ];
        for (curve, values) in parameter.curves.iter_mut().zip(values) {
            for (channel, value) in curve.samples.iter_mut().zip(values) {
                for sample in channel {
                    *sample = [0, value.to_bits(), u32::MAX];
                }
            }
        }
        file.emitters[0].vectors = [10f32, -20., 30., 1.5, 2.25, 3.5].map(f32::to_bits);
        file.emitters[0].scalar_words = [-2f32, 5., -7., 3., -4., 9.].map(f32::to_bits);
        file
    }

    fn group(capacity: usize) -> ParticleGroupState {
        ParticleGroupState {
            capacity,
            elapsed: 0.,
            emitter_data: [0.25f32, -2., 3.5, 5., 2., 9., 3., 7., 2., f32::NAN].map(f32::to_bits),
            remainder: 0.,
            live: 0,
            units: (0..capacity)
                .map(|slot| {
                    let mut unit =
                        std::array::from_fn(|i| 0x3e000000 + slot as u32 * 32 + i as u32);
                    unit[0] = 0;
                    unit[2..4].fill(0);
                    unit
                })
                .collect(),
        }
    }

    #[test]
    fn original_birth_words_and_rng_order_match_with_wrapped_colors_and_unused_nan_controls() {
        let mut file = definition();
        file.settings[1] = 0;
        file.space_scale = f32::NAN;
        let shape = ParticleEmitterShape::new(&file.emitters[0], None).unwrap();
        let mut state = group(3);
        let mut rng = ParticleRng::new(0);
        assert_eq!(
            create_particle(
                &file,
                0,
                &mut state,
                &shape,
                &IDENTITY,
                &[f32::NAN; 16],
                &mut rng
            )
            .unwrap(),
            Some(0)
        );
        assert_eq!(
            state.units[0],
            [
                1,
                0x3e000001,
                0,
                0,
                0x40005f01,
                0,
                0,
                0xbe08b310,
                0xc0a26f95,
                0x40c22c85,
                0x3e00000a,
                0x3e00000b,
                0x3e00000c,
                0x414ed2be,
                0xc18ef64e,
                0x4217ca78,
                0x40100000,
                0x3fc00000,
                0x7e00ffff,
                0,
                u32::MAX,
                0x3e000015,
            ]
        );
        assert_eq!((state.live, rng.state(), rng.draws()), (1, 2006221698, 10));
    }

    #[test]
    fn full_groups_drop_or_replace_the_first_oldest_slot_even_if_its_alive_flag_is_clear() {
        let mut file = definition();
        let shape = ParticleEmitterShape::new(&file.emitters[0], None).unwrap();
        let mut state = group(3);
        state.live = 3;
        for (unit, age) in state.units.iter_mut().zip([2f64, 5., 5.]) {
            let bits = age.to_bits();
            unit[2] = bits as u32;
            unit[3] = (bits >> 32) as u32;
        }
        let initial = state.units.clone();
        let mut rng = ParticleRng::new(7);
        for expected in [1, 2, 0] {
            assert_eq!(
                create_particle(&file, 0, &mut state, &shape, &IDENTITY, &IDENTITY, &mut rng)
                    .unwrap(),
                Some(expected)
            );
            for offset in [1, 10, 11, 12, 21] {
                assert_eq!(state.units[expected][offset], initial[expected][offset]);
            }
            assert_eq!(state.live, 3);
        }
        file.settings[1] = 0;
        let before = state.units.clone();
        let random = (rng.state(), rng.draws());
        assert_eq!(
            create_particle(&file, 0, &mut state, &shape, &IDENTITY, &IDENTITY, &mut rng).unwrap(),
            None
        );
        assert_eq!(state.units, before);
        assert_eq!((rng.state(), rng.draws()), random);
    }

    #[test]
    fn world_birth_preserves_native_cancellation_order_and_scales_only_position() {
        let mut file = definition();
        file.settings = [0, 2];
        file.parameters[0].settings[6] = 0;
        file.parameters[0].settings[9] = 65536;
        file.emitters[0].vectors = [0; 6];
        file.emitters[0].scalar_words = [1e20f32, 1e20, 1., 1e20, 1e20, 1.].map(f32::to_bits);
        let shape = ParticleEmitterShape::new(&file.emitters[0], None).unwrap();
        let matrix = [
            1., 1., 1., 0., -1., -1., -1., 0., 1., 1., 1., 0., 0., 0., 0., 1.,
        ];
        let mut state = group(3);
        let mut rng = ParticleRng::new(0);
        create_particle(&file, 0, &mut state, &shape, &IDENTITY, &matrix, &mut rng).unwrap();
        assert_eq!(&state.units[0][13..16], &[1f32.to_bits(), 0, 0]);
        assert_eq!(&state.units[0][7..10], &[0x41b571eb; 3]);
        assert_eq!(state.units[0][6], 0x1e27);
        assert_eq!((rng.state(), rng.draws()), (2832368235, 9));

        file.space_scale = 2.;
        file.emitters[0].scalar_words = [1f32, 2., 3., 1., 2., 3.].map(f32::to_bits);
        let shape = ParticleEmitterShape::new(&file.emitters[0], None).unwrap();
        let mut state = group(3);
        state.emitter_data[3..5].fill(5f32.to_bits());
        let mut rng = ParticleRng::new(0);
        create_particle(&file, 0, &mut state, &shape, &IDENTITY, &IDENTITY, &mut rng).unwrap();
        assert_eq!(&state.units[0][13..16], &[2f32, 4., 6.].map(f32::to_bits));
        assert_eq!(
            &state.units[0][7..10],
            &[1.25f32, -10., 17.5].map(f32::to_bits)
        );
    }

    #[test]
    fn invalid_native_edge_cases_and_late_errors_do_not_create_slots_or_consume_rng() {
        let mut file = definition();
        let shape = ParticleEmitterShape::new(&file.emitters[0], None).unwrap();
        let mut state = group(3);
        let initial = state.units.clone();
        let mut rng = ParticleRng::new(7);
        file.settings[0] = 0;
        assert!(
            create_particle(
                &file,
                0,
                &mut state,
                &shape,
                &IDENTITY,
                &[f32::NAN; 16],
                &mut rng
            )
            .is_err()
        );
        file.settings[0] = 1;
        file.parameters[0].settings[9] = 0;
        assert!(
            create_particle(&file, 0, &mut state, &shape, &IDENTITY, &IDENTITY, &mut rng).is_err()
        );
        assert_eq!((state.live, rng.state(), rng.draws()), (0, 7, 0));
        assert_eq!(state.units, initial);
        file.capacity_per_group = 0;
        let mut empty = group(0);
        for policy in [1, 2] {
            file.settings[1] = policy;
            assert!(
                create_particle(&file, 0, &mut empty, &shape, &IDENTITY, &IDENTITY, &mut rng)
                    .is_err()
            );
        }
        file.settings[1] = 0;
        assert_eq!(
            create_particle(&file, 0, &mut empty, &shape, &IDENTITY, &IDENTITY, &mut rng).unwrap(),
            None
        );
        assert_eq!((empty.live, rng.state(), rng.draws()), (0, 7, 0));
        file.capacity_per_group = 3;
        file.settings[1] = 1;
        file.parameters[0].settings[9] = 1;
        state.live = 3;
        for unit in &mut state.units {
            unit[2] = (-1f64).to_bits() as u32;
            unit[3] = ((-1f64).to_bits() >> 32) as u32;
        }
        let before = state.units.clone();
        assert!(
            create_particle(&file, 0, &mut state, &shape, &IDENTITY, &IDENTITY, &mut rng).is_err()
        );
        assert_eq!(state.units, before);
        assert_eq!((state.live, rng.state(), rng.draws()), (3, 7, 0));
    }

    #[test]
    #[ignore = "requires PAL3_PARTICLE_BIRTH_ORACLE and PAL3_ASSET_PATH"]
    fn original_authored_birth_slots_full_unit_words_transforms_and_rng_match() {
        use super::super::particle_shapes::csf_resource_name;
        use common::store_ext::StoreExt2;
        use fileformats::pal3::csf::CsfFile;
        use serde_json::Value;
        use std::{collections::HashSet, rc::Rc};

        let fixture: Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_PARTICLE_BIRTH_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        let words = |v: &Value| {
            v.as_array()
                .unwrap()
                .iter()
                .map(|w| w.as_u64().unwrap() as u32)
                .collect::<Vec<_>>()
        };
        let vfs = packfs::init_virtual_fs(std::env::var("PAL3_ASSET_PATH").unwrap(), None);
        let read = |name: &str| {
            vfs.read_to_end(format!("/basedata/basedata/{}", name.replace('\\', "/")))
                .unwrap()
        };
        let mut authored = HashSet::new();
        let mut assets = HashSet::new();
        let mut states = 0;
        for case in fixture["cases"].as_array().unwrap() {
            let name = case["name"].as_str().unwrap();
            let index = case["group"].as_u64().unwrap() as usize;
            let label = case["label"].as_str().unwrap();
            let mut file = ParticleFile::read(&read(name)).unwrap();
            file.capacity_per_group = case["capacity"].as_u64().unwrap() as u32;
            for (field, slot) in [("coordinate", 0), ("mode", 1)] {
                if let Some(value) = case[field].as_u64() {
                    file.settings[slot] = value as u32;
                }
            }
            if let Some(value) = case["scale"].as_u64() {
                file.space_scale = f32::from_bits(value as u32);
            }
            let parameter = &mut file.parameters[file.groups[index].parameter as usize];
            for (field, slot) in [("flag", 6), ("frames", 9)] {
                if let Some(value) = case[field].as_u64() {
                    parameter.settings[slot] = value as u32;
                }
            }
            for (number, samples) in case["curves"].as_object().unwrap() {
                parameter.curves[number.parse::<usize>().unwrap()].samples =
                    std::array::from_fn(|axis| {
                        std::array::from_fn(|i| words(&samples[axis][i]).try_into().unwrap())
                    });
            }
            let emitter = &mut file.emitters[file.groups[index].emitter as usize];
            if case["geometry"] == true {
                emitter.vectors = [10f32, -20., 30., 1.5, 2.25, 3.5].map(f32::to_bits);
                emitter.scalar_words = [-2f32, 5., -7., 3., -4., 9.].map(f32::to_bits);
            }
            if case["cancellation"] == true {
                emitter.vectors = [0; 6];
                emitter.scalar_words = [1e20f32, 1e20, 1., 1e20, 1e20, 1.].map(f32::to_bits);
            }
            let csf = csf_resource_name(name, emitter)
                .unwrap()
                .map(|name| Rc::new(CsfFile::read(&read(&name)).unwrap()));
            let shape = ParticleEmitterShape::new(emitter, csf).unwrap();
            let matrix = |v| {
                words(v)
                    .into_iter()
                    .map(f32::from_bits)
                    .collect::<Vec<_>>()
                    .try_into()
                    .unwrap()
            };
            let world: [f32; 16] = matrix(&case["world"]);
            let shape_matrix: [f32; 16] = matrix(&case["shape"]);
            if label == "authored" {
                authored.insert((name, index));
                assets.insert(name);
            }
            for trace in case["traces"].as_array().unwrap() {
                let mut state = group(file.capacity_per_group as usize);
                state.emitter_data = words(&case["data"]).try_into().unwrap();
                state.units = trace["initial"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|v| words(v).try_into().unwrap())
                    .collect();
                let mut rng = ParticleRng::new(trace["seed"].as_u64().unwrap() as u32);
                for (step, record) in trace["records"].as_array().unwrap().iter().enumerate() {
                    match record["action"].as_str().unwrap() {
                        "birth" => {
                            let slot = create_particle(
                                &file,
                                index,
                                &mut state,
                                &shape,
                                &shape_matrix,
                                &world,
                                &mut rng,
                            )
                            .unwrap_or_else(|e| panic!("{name} {label} {step}: {e:?}"));
                            assert_eq!(slot, record["slot"].as_u64().map(|v| v as usize));
                        }
                        "ages" => {
                            for (unit, age) in state.units.iter_mut().zip([2f64, 5., 5.]) {
                                let bits = age.to_bits();
                                unit[2] = bits as u32;
                                unit[3] = (bits >> 32) as u32;
                            }
                            if state.capacity != 0 {
                                state.units[1][0] = 0;
                            }
                        }
                        "reset" => state.reset(),
                        _ => panic!("unknown native action"),
                    }
                    let expected: Vec<[u32; 22]> = record["units"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|v| words(v).try_into().unwrap())
                        .collect();
                    assert_eq!(state.units, expected, "{name} {label} {step}: unit words");
                    assert_eq!(state.live, record["live"].as_u64().unwrap() as usize);
                    assert_eq!(u64::from(rng.state()), record["state"].as_u64().unwrap());
                    assert_eq!(u64::from(rng.draws()), record["draws"].as_u64().unwrap());
                    states += 1;
                }
            }
        }
        assert_eq!(assets.len(), 57);
        assert_eq!(authored.len(), 70);
        assert_eq!(states, 4800);
        println!(
            "Verified {states} native birth states across {} authored group bindings",
            authored.len()
        );
    }
}
