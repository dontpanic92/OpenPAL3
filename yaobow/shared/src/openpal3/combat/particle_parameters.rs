use fileformats::pal3::particle::{CURVE_SAMPLES, ParticleCurve};

use super::{effect_playback::PlaybackError, particle_runtime::X87};

/// Native gbPartParamControl::GetValue uses baked samples, not editor knots,
/// flags or the other channels' time coordinates.
pub fn sample_curve(curve: &ParticleCurve, time: f32) -> Result<[f32; 3], PlaybackError> {
    sample_components::<3>(curve, time)
}

pub(super) fn sample_components<const N: usize>(
    curve: &ParticleCurve,
    time: f32,
) -> Result<[f32; N], PlaybackError> {
    debug_assert!(N <= 3);
    if !time.is_finite() {
        return Err(PlaybackError::InvalidParameters);
    }
    let first = f32::from_bits(curve.samples[0][0][0]);
    if !first.is_finite() {
        return Err(PlaybackError::InvalidParameters);
    }
    let mut upper = 0;
    if time > first {
        upper = CURVE_SAMPLES;
        for index in 1..CURVE_SAMPLES {
            let next = f32::from_bits(curve.samples[0][index][0]);
            if !next.is_finite() {
                return Err(PlaybackError::InvalidParameters);
            }
            if time < next {
                upper = index;
                break;
            }
        }
    }
    let result = if upper == 0 || upper == CURVE_SAMPLES {
        let index = if upper == 0 { 0 } else { CURVE_SAMPLES - 1 };
        std::array::from_fn(|axis| f32::from_bits(curve.samples[axis][index][1]))
    } else {
        let wide = |bits| X87::from(f64::from(f32::from_bits(bits)));
        let lower_time = wide(curve.samples[0][upper - 1][0]);
        let upper_time = wide(curve.samples[0][upper][0]);
        let fraction = X87::from(f64::from(time))
            .add(lower_time.negate())
            .divide(upper_time.add(lower_time.negate()))
            .ok_or(PlaybackError::InvalidParameters)?;
        let complement = X87::from(1.).add(fraction.negate());
        std::array::from_fn(|axis| {
            let channel = &curve.samples[axis];
            let lower = f32::from_bits(channel[upper - 1][1]);
            let upper = f32::from_bits(channel[upper][1]);
            if !lower.is_finite() || !upper.is_finite() {
                return f32::NAN;
            }
            complement
                .multiply(X87::from(f64::from(lower)))
                .add(fraction.multiply(X87::from(f64::from(upper))))
                .store_f32()
        })
    };
    if result.iter().any(|value| !value.is_finite()) {
        return Err(PlaybackError::InvalidParameters);
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn baked_primary_timeline_controls_all_channels_including_duplicate_times() {
        let mut curve = ParticleCurve {
            metadata: [u32::MAX; 56],
            controls: [u32::MAX; 180],
            samples: std::array::from_fn(|axis| {
                std::array::from_fn(|i| {
                    [
                        if axis == 0 {
                            (i as f32).to_bits()
                        } else {
                            f32::NAN.to_bits()
                        },
                        (i as f32 * (axis + 1) as f32).to_bits(),
                        u32::MAX,
                    ]
                })
            }),
        };
        assert_eq!(sample_curve(&curve, -1.).unwrap(), [0., 0., 0.]);
        assert_eq!(sample_curve(&curve, 0.5).unwrap(), [0.5, 1., 1.5]);
        assert_eq!(sample_curve(&curve, 1000.).unwrap(), [100., 200., 300.]);
        curve.samples[0][1][0] = 0;
        assert_eq!(sample_curve(&curve, 0.).unwrap(), [0., 0., 0.]);
        assert_eq!(sample_curve(&curve, 1.).unwrap(), [1.5, 3., 4.5]);
        assert!(sample_curve(&curve, f32::NAN).is_err());
        curve.samples[0][2][0] = f32::NAN.to_bits();
        assert!(sample_curve(&curve, 1.).is_err());
        curve.samples[1][0][1] = f32::INFINITY.to_bits();
        assert!(sample_curve(&curve, 0.).is_err());
        curve.samples[1][0][1] = (-0f32).to_bits();
        assert_eq!(
            sample_curve(&curve, 0.).unwrap()[1].to_bits(),
            (-0f32).to_bits()
        );
    }

    #[test]
    fn interpolation_keeps_native_precision_at_knots_and_rounding_boundaries() {
        let values = [
            [0xb309b5c9, 0xc1ade168],
            [0xb523280c, 0x3584569f],
            [0xca3a9ef3, 0xb8884dea],
        ];
        let curve = ParticleCurve {
            metadata: [0; 56],
            controls: [0; 180],
            samples: std::array::from_fn(|axis| {
                std::array::from_fn(|i| {
                    [
                        if i == 1 {
                            0x3c23d70a
                        } else {
                            (i as f32).to_bits()
                        },
                        values[axis][usize::from(i != 0)],
                        0,
                    ]
                })
            }),
        };
        assert_eq!(
            sample_curve(&curve, f32::from_bits(0x3c23d709))
                .unwrap()
                .map(f32::to_bits),
            [0xc1ade167, 0x3584569e, 0xbe91d4b3],
        );
        let curve = ParticleCurve {
            metadata: [0; 56],
            controls: [0; 180],
            samples: std::array::from_fn(|_| {
                std::array::from_fn(|i| {
                    if i == 0 {
                        [0x3ef0a3d7, 0xbfd9999a, 0]
                    } else {
                        [0x3ef5c28f, 0xbfe66666, 0]
                    }
                })
            }),
        };
        assert_eq!(
            sample_curve(&curve, f32::from_bits(0x3ef20000))
                .unwrap()
                .map(f32::to_bits),
            [0xbfdd0001; 3],
        );
    }

    #[test]
    #[ignore = "requires PAL3_PARTICLE_PAR_ORACLE and PAL3_ASSET_PATH"]
    fn original_par_records_and_baked_parameter_samples_match() {
        use common::store_ext::StoreExt2;
        use fileformats::pal3::particle::ParticleFile;
        let fixtures: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_PARTICLE_PAR_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        let vfs = packfs::init_virtual_fs(std::env::var("PAL3_ASSET_PATH").unwrap(), None);
        let words = |value: &serde_json::Value| {
            value
                .as_array()
                .unwrap()
                .iter()
                .map(|w| w.as_u64().unwrap() as u32)
                .collect::<Vec<_>>()
        };
        let byte_words = |bytes: &[u8]| {
            bytes
                .chunks_exact(4)
                .map(|bytes| u32::from_le_bytes(bytes.try_into().unwrap()))
                .collect::<Vec<_>>()
        };
        let check_samples = |curve: &ParticleCurve, expected: &serde_json::Value, label: &str| {
            for sample in expected["samples"].as_array().unwrap() {
                let time = f32::from_bits(sample["time"].as_u64().unwrap() as u32);
                assert_eq!(
                    sample_curve(curve, time).unwrap().map(f32::to_bits),
                    words(&sample["value"]).as_slice(),
                    "{label}, time {time}"
                );
            }
        };
        let mut checked = std::collections::HashSet::new();
        let mut evaluations = 0;
        for case in fixtures["cases"].as_array().unwrap() {
            let name = case["name"].as_str().unwrap();
            let bytes = if let Some(input) = case["input"].as_array() {
                input
                    .iter()
                    .map(|v| u8::try_from(v.as_u64().unwrap()).unwrap())
                    .collect()
            } else {
                checked.insert(name.to_lowercase());
                vfs.read_to_end(format!("/basedata/basedata/{}", name.replace('\\', "/")))
                    .unwrap()
            };
            let file = ParticleFile::read(&bytes).unwrap();
            assert_eq!(file.version, case["version"].as_u64().unwrap() as u32);
            assert_eq!(
                [file.capacity_per_group, file.settings[0], file.settings[1]],
                words(&case["header"]).as_slice(),
                "{name}"
            );
            assert_eq!(
                file.space_scale.to_bits(),
                case["space_scale"].as_u64().unwrap() as u32
            );
            let parameters = case["parameter_prefixes"].as_array().unwrap();
            assert_eq!(file.parameters.len(), parameters.len());
            for (parameter, expected) in file.parameters.iter().zip(parameters) {
                let prefix: Vec<_> = byte_words(&parameter.name)
                    .into_iter()
                    .chain(parameter.header)
                    .chain(byte_words(&parameter.texture))
                    .chain(parameter.settings)
                    .collect();
                assert_eq!(prefix, words(expected), "{name} parameter prefix");
            }
            let emitters = case["emitter_prefixes"].as_array().unwrap();
            assert_eq!(file.emitters.len(), emitters.len());
            for (emitter, expected) in file.emitters.iter().zip(emitters) {
                let prefix = words(expected);
                assert_eq!(byte_words(&emitter.name), prefix[..16]);
                assert_eq!(emitter.vectors, prefix[16..22]);
                assert_eq!(emitter.kind, prefix[38]);
                if let Some((shape, word)) = &emitter.shape {
                    assert_eq!(byte_words(shape), prefix[22..38]);
                    assert_eq!(*word, prefix[70]);
                }
                assert_eq!(emitter.settings, prefix[39..43]);
                assert_eq!(
                    emitter.word_pair,
                    u64::from(prefix[49]) | (u64::from(prefix[50]) << 32)
                );
                assert_eq!(emitter.scalar_words, prefix[43..49]);
            }
            let native = case["curves"].as_array().unwrap();
            let curves: Vec<_> = file
                .parameters
                .iter()
                .flat_map(|p| &p.curves)
                .chain(file.emitters.iter().flat_map(|e| &e.curves))
                .collect();
            assert_eq!(curves.len(), native.len());
            for (index, (curve, expected)) in curves.iter().zip(native).enumerate() {
                let raw: Vec<u32> = curve
                    .metadata
                    .iter()
                    .chain(&curve.controls)
                    .chain(curve.samples.iter().flatten().flatten())
                    .copied()
                    .collect();
                assert_eq!(raw, words(&expected["words"]), "{name} curve {index}");
                check_samples(curve, expected, &format!("{name} curve {index}"));
                evaluations += expected["samples"].as_array().unwrap().len();
            }
            assert_eq!(file.groups.len(), case["groups"].as_array().unwrap().len());
            for (group, expected) in file.groups.iter().zip(case["groups"].as_array().unwrap()) {
                let name: String = group.name.iter().map(|b| format!("{b:02x}")).collect();
                assert_eq!(name, expected["name"].as_str().unwrap());
                assert_eq!(
                    group.parameter,
                    expected["parameter"].as_u64().unwrap() as u32
                );
                assert_eq!(group.emitter, expected["emitter"].as_u64().unwrap() as u32);
                assert_eq!(
                    file.capacity_per_group,
                    expected["capacity"].as_u64().unwrap() as u32
                );
            }
        }
        for control in fixtures["controls"].as_array().unwrap() {
            let raw = words(&control["words"]);
            let curve = ParticleCurve {
                metadata: raw[..56].try_into().unwrap(),
                controls: raw[56..236].try_into().unwrap(),
                samples: std::array::from_fn(|axis| {
                    std::array::from_fn(|i| {
                        let start = 236 + (axis * CURVE_SAMPLES + i) * 3;
                        raw[start..start + 3].try_into().unwrap()
                    })
                }),
            };
            check_samples(&curve, control, control["name"].as_str().unwrap());
            evaluations += control["samples"].as_array().unwrap().len();
        }
        use fileformats::pal3::effect::{EffectCatalog, EffectKind};
        let catalog = EffectCatalog::read(
            &vfs.read_to_end("/basedata/basedata/cbdata/flexeff.data")
                .unwrap(),
        )
        .unwrap();
        let references = fixtures["references"].as_array().unwrap();
        let mut count = 0;
        for template in catalog
            .templates()
            .filter(|t| t.kind == EffectKind::Particle)
        {
            let path = template
                .resource_name
                .as_ref()
                .unwrap()
                .replace('/', "\\")
                .to_lowercase();
            assert!(checked.contains(&path), "unverified PAR resource: {path}");
            let reference = references
                .iter()
                .find(|r| r["id"].as_u64() == Some(u64::from(template.id)))
                .unwrap();
            assert_eq!(path, reference["resource"].as_str().unwrap());
            assert_eq!(reference["present"], true);
            count += 1;
        }
        assert_eq!(count, references.len());
        eprintln!(
            "Verified {} distinct PAR assets, {count} Particle template references and {evaluations} bit-exact native curve evaluations",
            checked.len()
        );
    }
}
