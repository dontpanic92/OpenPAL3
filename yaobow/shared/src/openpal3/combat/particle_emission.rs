use fileformats::pal3::particle::ParticleEmitter;

use super::{
    effect_playback::PlaybackError,
    particle_parameters::{sample_components, sample_curve},
    particle_runtime::X87,
    particle_shapes::ParticleRng,
};

/// Native ComputeEmitterData only: updates sampled ranges and fractional carry,
/// returning a signed requested count without allocating or creating any units.
/// `elapsed` is the group's already-advanced clock. Nonpositive durations and
/// out-of-range integer conversions are unsupported instead of emulating native
/// divide-by-zero/unchecked count wrapping.
pub fn compute_emission(
    emitter: &ParticleEmitter,
    elapsed: f64,
    delta: f64,
    data: &mut [u32; 10],
    remainder: &mut f64,
    rng: &mut ParticleRng,
) -> Result<i32, PlaybackError> {
    compute_emission_with_loop(emitter, elapsed, delta, data, remainder, rng, None)
}

pub(super) fn compute_emission_with_loop(
    emitter: &ParticleEmitter,
    elapsed: f64,
    delta: f64,
    data: &mut [u32; 10],
    remainder: &mut f64,
    rng: &mut ParticleRng,
    loop_override: Option<bool>,
) -> Result<i32, PlaybackError> {
    if !elapsed.is_finite() {
        return Err(PlaybackError::InvalidClock);
    }
    let end = f32::from_bits(emitter.settings[0]);
    let start = f32::from_bits(emitter.settings[1]);
    if !end.is_finite() || !start.is_finite() || end <= start {
        return Err(PlaybackError::InvalidParameters);
    }
    let duration = wide(end).add(wide(-start));
    let mut time = X87::from(elapsed);
    let cycle = time
        .divide(duration)
        .and_then(X87::truncate_i32)
        .ok_or(PlaybackError::InvalidClock)?;
    if cycle > 1 {
        if !loop_override.unwrap_or(emitter.settings[2] != 0) {
            return Ok(0);
        }
        time = time.add(X87::from(f64::from(cycle)).multiply(duration).negate());
    }
    if !delta.is_finite() || !remainder.is_finite() {
        return Err(PlaybackError::InvalidClock);
    }
    // Native neither subtracts `start` nor wraps the interval [1, 2).
    let normalized = time
        .divide(duration)
        .ok_or(PlaybackError::InvalidParameters)?
        .store_f32();
    let mut sampled = *data;
    sampled[..3].copy_from_slice(&sample_curve(&emitter.curves[0], normalized)?.map(f32::to_bits));
    for pair in 0..3 {
        let [x, y] = sample_components::<2>(&emitter.curves[pair + 1], normalized)?;
        let values = if x > y { [x, y] } else { [y, x] };
        sampled[3 + pair * 2..5 + pair * 2].copy_from_slice(&values.map(f32::to_bits));
    }
    let mut next = *rng;
    let sum = next
        .random(f32::from_bits(sampled[6]), f32::from_bits(sampled[5]))
        .multiply(X87::from(delta))
        .add(X87::from(*remainder));
    let count = sum.truncate_i32().ok_or(PlaybackError::InvalidParameters)?;
    let carry = sum.add(X87::from(-f64::from(count))).store();
    if !carry.is_finite() {
        return Err(PlaybackError::InvalidParameters);
    }
    *data = sampled;
    *remainder = carry;
    *rng = next;
    Ok(count)
}

fn wide(value: f32) -> X87 {
    X87::from(f64::from(value))
}

#[cfg(test)]
mod tests {
    use super::*;
    use fileformats::pal3::particle::{ParticleCurve, ParticleFile};

    fn emitter() -> ParticleEmitter {
        let values = [
            [1f32, -2., 3.],
            [2., 5., f32::NAN],
            [3., 3., f32::NAN],
            [4., -1., f32::NAN],
        ];
        ParticleEmitter {
            name: [0; 64],
            vectors: [0; 6],
            kind: 0,
            shape: None,
            settings: [1f32.to_bits(), 0, 1, 0],
            word_pair: 0,
            scalar_words: [0; 6],
            curves: std::array::from_fn(|curve| ParticleCurve {
                metadata: [u32::MAX; 56],
                controls: [u32::MAX; 180],
                samples: std::array::from_fn(|axis| {
                    std::array::from_fn(|i| {
                        [
                            if axis == 0 {
                                (i as f32 / 100.).to_bits()
                            } else {
                                f32::NAN.to_bits()
                            },
                            values.get(curve).map_or(f32::NAN, |v| v[axis]).to_bits(),
                            u32::MAX,
                        ]
                    })
                }),
            }),
        }
    }

    #[test]
    fn counts_truncate_extended_products_before_storing_fractional_carry() {
        let emitter = emitter();
        let mut data = [u32::MAX; 10];
        let mut carry = 0.;
        let mut rng = ParticleRng::new(0);
        for (delta, count, remainder) in [
            (1. / 3., 0, 1.),
            (0., 1, 0.),
            (-1. / 3., 0, -1.),
            (0., -1, 0.),
            (0.5, 1, 0.5),
            (-0.5, -1, 0.),
        ] {
            assert_eq!(
                compute_emission(&emitter, 0.25, delta, &mut data, &mut carry, &mut rng).unwrap(),
                count
            );
            assert_eq!(carry, remainder);
        }
        assert_eq!(rng.draws(), 6);
        assert_eq!(&data[3..9], &[5f32, 2., 3., 3., 4., -1.].map(f32::to_bits));
        assert_eq!(data[9], u32::MAX);
    }

    #[test]
    fn timing_uses_duration_without_start_offset_and_only_wraps_after_first_two_intervals() {
        let mut emitter = emitter();
        emitter.settings[..3].copy_from_slice(&[251f32.to_bits(), 250f32.to_bits(), 0]);
        for i in 0..101 {
            emitter.curves[0].samples[0][i][1] = (i as f32 / 100.).to_bits();
        }
        let mut data = [u32::MAX; 10];
        let mut carry = 0.;
        let mut rng = ParticleRng::new(7);
        for (time, value) in [
            (0.5, 0.5f32),
            (1.5, 1.),
            (f64::from_bits(2f64.to_bits() - 1), 1.),
        ] {
            compute_emission(&emitter, time, 0., &mut data, &mut carry, &mut rng).unwrap();
            assert_eq!(data[0], value.to_bits());
        }
        let before = data;
        let state = rng.state();
        carry = f64::NAN;
        assert_eq!(
            compute_emission(&emitter, 2., f64::NAN, &mut data, &mut carry, &mut rng).unwrap(),
            0
        );
        assert_eq!(data, before);
        assert_eq!((rng.state(), rng.draws()), (state, 3));
        assert!(carry.is_nan());
        emitter.settings[2] = 0x100;
        carry = 0.;
        compute_emission(&emitter, 2.5, 0., &mut data, &mut carry, &mut rng).unwrap();
        assert_eq!(data[0], 0.5f32.to_bits());
        assert_eq!(rng.draws(), 4);
    }

    #[test]
    fn invalid_inputs_and_overflow_do_not_partially_update_payload_carry_or_rng() {
        let mut emitter = emitter();
        let original = [0x7fc00123; 10];
        let mut data = original;
        let mut carry: f64 = 0.375;
        let mut rng = ParticleRng::new(7);
        for (elapsed, delta) in [
            (f64::NAN, 1.),
            (0., f64::INFINITY),
            (1e20, 0.125),
            (0.25, 1e20),
            (0.25, -1e20),
        ] {
            assert!(
                compute_emission(&emitter, elapsed, delta, &mut data, &mut carry, &mut rng)
                    .is_err()
            );
            assert_eq!(data, original);
            assert_eq!(carry.to_bits(), 0.375f64.to_bits());
            assert_eq!((rng.state(), rng.draws()), (7, 0));
        }
        emitter.settings[0] = 0;
        assert!(compute_emission(&emitter, 0., 0.125, &mut data, &mut carry, &mut rng).is_err());
        emitter.settings[0] = (-1f32).to_bits();
        assert!(compute_emission(&emitter, 0., 0.125, &mut data, &mut carry, &mut rng).is_err());
        assert_eq!(
            (data, carry, rng.state(), rng.draws()),
            (original, 0.375, 7, 0)
        );
    }

    #[test]
    #[ignore = "requires PAL3_PARTICLE_EMISSION_ORACLE and PAL3_ASSET_PATH"]
    fn original_authored_emission_ranges_counts_carry_and_rng_match() {
        use common::store_ext::StoreExt2;
        use serde_json::Value;
        use std::collections::HashSet;

        let fixture: Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_PARTICLE_EMISSION_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        let vfs = packfs::init_virtual_fs(std::env::var("PAL3_ASSET_PATH").unwrap(), None);
        let words = |value: &Value| {
            value
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_u64().unwrap() as u32)
                .collect::<Vec<_>>()
        };
        let mut authored = HashSet::new();
        let mut assets = HashSet::new();
        let mut states = 0;
        for case in fixture["cases"].as_array().unwrap() {
            let name = case["name"].as_str().unwrap();
            let index = case["emitter"].as_u64().unwrap() as usize;
            let label = case["label"].as_str().unwrap();
            let bytes = vfs
                .read_to_end(format!("/basedata/basedata/{}", name.replace('\\', "/")))
                .unwrap();
            let mut file = ParticleFile::read(&bytes).unwrap();
            let emitter = &mut file.emitters[index];
            if label == "authored" {
                authored.insert((name, index));
                assets.insert(name);
            }
            if case["settings"].is_array() {
                emitter.settings[..3].copy_from_slice(&words(&case["settings"]));
            }
            for (index, samples) in case["curves"].as_object().unwrap() {
                emitter.curves[index.parse::<usize>().unwrap()].samples =
                    std::array::from_fn(|axis| {
                        std::array::from_fn(|i| words(&samples[axis][i]).try_into().unwrap())
                    });
            }
            for trace in case["traces"].as_array().unwrap() {
                let mut data: [u32; 10] = words(&trace["data"]).try_into().unwrap();
                let mut carry = f64::from_bits(trace["remainder"].as_u64().unwrap());
                let mut rng = ParticleRng::new(trace["seed"].as_u64().unwrap() as u32);
                for (step, sample) in trace["samples"].as_array().unwrap().iter().enumerate() {
                    let elapsed = f64::from_bits(sample["elapsed"].as_u64().unwrap());
                    let delta = f64::from_bits(sample["delta"].as_u64().unwrap());
                    let count =
                        compute_emission(emitter, elapsed, delta, &mut data, &mut carry, &mut rng)
                            .unwrap_or_else(|error| panic!("{name} {label} {step}: {error:?}"));
                    assert_eq!(
                        i64::from(count),
                        sample["count"].as_i64().unwrap(),
                        "{name} {label} {step}: requested count"
                    );
                    assert_eq!(
                        data.as_slice(),
                        words(&sample["data"]),
                        "{name} {label} {step}: data"
                    );
                    assert_eq!(
                        carry.to_bits(),
                        sample["remainder"].as_u64().unwrap(),
                        "{name} {label} {step}: remainder"
                    );
                    assert_eq!(u64::from(rng.state()), sample["state"].as_u64().unwrap());
                    assert_eq!(u64::from(rng.draws()), sample["draws"].as_u64().unwrap());
                    states += 1;
                }
            }
        }
        assert_eq!(assets.len(), 57);
        assert_eq!(authored.len(), 68);
        assert_eq!(states, 4636);
        println!(
            "Verified {states} native emission states across {} authored emitters",
            authored.len()
        );
    }
}
