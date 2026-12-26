use std::{cell::RefCell, rc::Rc};

use fileformats::pal3::{csf::CsfFile, particle::ParticleEmitter};

use super::{CombatRng, effect_playback::PlaybackError, particle_runtime::X87};

/// DLL visual randomness has separate ownership from the executable's combat RNG.
/// Preserve this stream across effect/emitter instances, rather than reseeding births.
#[derive(Debug, Clone, Copy)]
pub struct ParticleRng(CombatRng);

pub(crate) type GraphicsParticleRng = Rc<RefCell<ParticleRng>>;

impl ParticleRng {
    pub fn new(seed: u32) -> Self {
        Self(CombatRng::new(seed))
    }

    pub fn state(&self) -> u32 {
        self.0.state()
    }

    pub fn draws(&self) -> u32 {
        self.0.draws()
    }

    pub(crate) fn next_u15(&mut self) -> u32 {
        self.0.next_u15()
    }

    pub(super) fn integer(&mut self, lower: i32, upper: i32) -> Result<i32, PlaybackError> {
        let width = i64::from(upper) - i64::from(lower) + 1;
        if width <= 0 || width > i64::from(i32::MAX) {
            return Err(PlaybackError::InvalidParameters);
        }
        Ok((i64::from(lower) + i64::from(self.next_u15()) % width) as i32)
    }

    pub(super) fn random(&mut self, lower: f32, upper: f32) -> X87 {
        wide(upper)
            .add(wide(-lower))
            .multiply(X87::from(f64::from(self.0.next_u15())))
            .multiply(wide(f32::from_bits(0x38000100)))
            .add(wide(lower))
    }
}

enum Shape {
    Box([f32; 6]),
    Sphere([f32; 2]),
    Csf(Rc<CsfFile>),
}

/// Native emitter-local initial values only; not a birth scheduler or unit kernel.
pub struct ParticleEmitterShape {
    origin: [f32; 3],
    spread: [f32; 3],
    shape: Shape,
}

impl ParticleEmitterShape {
    pub fn new(emitter: &ParticleEmitter, csf: Option<Rc<CsfFile>>) -> Result<Self, PlaybackError> {
        let vectors = emitter.vectors.map(f32::from_bits);
        if vectors.iter().any(|v| !v.is_finite()) {
            return Err(PlaybackError::InvalidParameters);
        }
        let shape = match emitter.kind {
            0 => {
                let bounds = emitter.scalar_words.map(f32::from_bits);
                if bounds.iter().any(|v| !v.is_finite()) {
                    return Err(PlaybackError::InvalidParameters);
                }
                Shape::Box(bounds)
            }
            1 => {
                let radii = [
                    f32::from_bits(emitter.word_pair as u32),
                    f32::from_bits((emitter.word_pair >> 32) as u32),
                ];
                if radii.iter().any(|v| !v.is_finite()) || !(radii[0] + radii[1]).is_finite() {
                    return Err(PlaybackError::InvalidParameters);
                }
                Shape::Sphere(radii)
            }
            2 => {
                let csf = csf.ok_or(PlaybackError::InvalidParameters)?;
                if csf.points.is_empty()
                    || csf.points.len() > i32::MAX as usize
                    || csf.points.iter().flatten().any(|v| !v.is_finite())
                {
                    return Err(PlaybackError::InvalidParameters);
                }
                Shape::Csf(csf)
            }
            _ => return Err(PlaybackError::InvalidParameters),
        };
        Ok(Self {
            origin: vectors[..3].try_into().unwrap(),
            spread: vectors[3..].try_into().unwrap(),
            shape,
        })
    }

    /// `transform` is the CSF emitter's native matrix, not the effect/world matrix.
    pub fn position(
        &self,
        rng: &mut ParticleRng,
        transform: &[f32; 16],
    ) -> Result<[f32; 3], PlaybackError> {
        let mut next = *rng;
        let result = match &self.shape {
            Shape::Box(bounds) => std::array::from_fn(|axis| {
                next.random(bounds[axis], bounds[axis + 3])
                    .add(wide(self.origin[axis]))
                    .store_f32()
            }),
            Shape::Sphere(radii) => {
                let upper = if next.0.next_u15() & 1 != 0 {
                    radii[0]
                } else {
                    (wide(radii[0]).add(wide(radii[1]))).store_f32()
                };
                let radius = next.random(0., upper).store_f32();
                let polar = next.random(0., 180.).store_f32();
                let radians = wide(f32::from_bits(0x3c8efa35));
                let azimuth = next.random(0., 360.).multiply(radians).store();
                let polar = wide(polar).multiply(radians).store();
                // Matches the controlled CPU oracle; live Windows x87 mode and
                // transcendental behavior remain an integration gate.
                let sin_polar = polar.sin() as f32;
                [
                    X87::from(azimuth.sin())
                        .multiply(wide(sin_polar))
                        .multiply(wide(radius))
                        .add(wide(self.origin[0]))
                        .store_f32(),
                    X87::from(polar.cos())
                        .multiply(wide(radius))
                        .add(wide(self.origin[1]))
                        .store_f32(),
                    X87::from(azimuth.cos())
                        .multiply(wide(sin_polar))
                        .multiply(wide(radius))
                        .add(wide(self.origin[2]))
                        .store_f32(),
                ]
            }
            Shape::Csf(csf) => {
                if transform.iter().any(|v| !v.is_finite()) {
                    return Err(PlaybackError::InvalidParameters);
                }
                // Native uses one inclusive integer draw, not segment lengths.
                let index = next.0.next_u15() as usize % csf.points.len();
                let [x, y, z] = csf.points[index].map(wide);
                let m = transform.map(wide);
                let transformed = [
                    m[4].multiply(y)
                        .add(m[8].multiply(z))
                        .add(m[0].multiply(x))
                        .add(m[12]),
                    m[1].multiply(x)
                        .add(m[5].multiply(y))
                        .add(m[9].multiply(z))
                        .add(m[13]),
                    m[2].multiply(x)
                        .add(m[6].multiply(y))
                        .add(m[10].multiply(z))
                        .add(m[14]),
                ]
                .map(X87::store_f32);
                std::array::from_fn(|axis| {
                    wide(transformed[axis])
                        .add(wide(self.origin[axis]))
                        .store_f32()
                })
            }
        };
        if result.iter().any(|v| !v.is_finite()) {
            return Err(PlaybackError::InvalidParameters);
        }
        *rng = next;
        Ok(result)
    }

    /// Native data words 0..3 are direction; words 3/4 are maximum/minimum speed.
    pub fn velocity(
        &self,
        rng: &mut ParticleRng,
        data: &[u32; 10],
    ) -> Result<[f32; 3], PlaybackError> {
        let values: [f32; 5] = std::array::from_fn(|axis| f32::from_bits(data[axis]));
        if values.iter().any(|v| !v.is_finite()) {
            return Err(PlaybackError::InvalidParameters);
        }
        let mut next = *rng;
        let speed = next.random(values[4], values[3]).store_f32();
        let result = std::array::from_fn(|axis| {
            let noise = next.random(-self.spread[axis], self.spread[axis]);
            wide(values[axis])
                .multiply(wide(speed))
                .add(noise)
                .store_f32()
        });
        if result.iter().any(|v| !v.is_finite()) {
            return Err(PlaybackError::InvalidParameters);
        }
        *rng = next;
        Ok(result)
    }
}

/// Resolve against the full PAR directory; duplicate CSF basenames are distinct.
pub fn csf_resource_name(
    par: &str,
    emitter: &ParticleEmitter,
) -> Result<Option<String>, PlaybackError> {
    if emitter.kind != 2 {
        return Ok(None);
    }
    let (name, _) = emitter
        .shape
        .as_ref()
        .ok_or(PlaybackError::InvalidParameters)?;
    let end = name
        .iter()
        .position(|&b| b == 0)
        .ok_or(PlaybackError::InvalidParameters)?;
    let name = encoding_rs::GBK
        .decode_without_bom_handling_and_without_replacement(&name[..end])
        .ok_or(PlaybackError::InvalidParameters)?
        .replace('\\', "/");
    let par = par.replace('\\', "/");
    for path in [&name, &par] {
        if path.split('/').any(|part| {
            part.is_empty()
                || matches!(part, "." | "..")
                || part.contains(':')
                || part.chars().any(char::is_control)
        }) {
            return Err(PlaybackError::InvalidParameters);
        }
    }
    let (parent, _) = par
        .rsplit_once('/')
        .ok_or(PlaybackError::InvalidParameters)?;
    Ok(Some(format!("{parent}/{name}").to_lowercase()))
}

fn wide(value: f32) -> X87 {
    X87::from(f64::from(value))
}

#[cfg(test)]
mod tests {
    use super::*;
    use fileformats::pal3::particle::ParticleCurve;

    const IDENTITY: [f32; 16] = [
        1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.,
    ];

    fn emitter(kind: u32) -> ParticleEmitter {
        ParticleEmitter {
            name: [0; 64],
            vectors: [0; 6],
            kind,
            shape: Some(([0; 64], 0)),
            settings: [0; 4],
            word_pair: 0,
            scalar_words: [0; 6],
            curves: std::array::from_fn(|_| ParticleCurve {
                metadata: [0; 56],
                controls: [0; 180],
                samples: [[[0; 3]; 101]; 3],
            }),
        }
    }

    #[test]
    fn degenerate_shapes_still_consume_native_draws_and_resolve_full_directories() {
        let mut source = emitter(2);
        source.shape.as_mut().unwrap().0[..12].copy_from_slice(b"csf\\test.csf");
        assert_eq!(
            csf_resource_name("effect\\gbparticle\\snow.par", &source).unwrap(),
            Some("effect/gbparticle/csf/test.csf".into())
        );
        assert_eq!(
            csf_resource_name("effect\\snow.par", &source).unwrap(),
            Some("effect/csf/test.csf".into())
        );
        let shape = ParticleEmitterShape::new(
            &source,
            Some(Rc::new(CsfFile {
                version: 777,
                points: vec![[1., -2., 3.]],
            })),
        )
        .unwrap();
        let mut rng = ParticleRng::new(0);
        assert_eq!(shape.position(&mut rng, &IDENTITY).unwrap(), [1., -2., 3.]);
        assert_eq!(rng.draws(), 1);
        assert_eq!(shape.velocity(&mut rng, &[0; 10]).unwrap(), [0.; 3]);
        assert_eq!(rng.draws(), 5);
        let box_shape = ParticleEmitterShape::new(&emitter(0), None).unwrap();
        assert_eq!(
            box_shape.position(&mut rng, &[f32::NAN; 16]).unwrap(),
            [0.; 3]
        );
        assert_eq!(rng.draws(), 8);
        let sphere = ParticleEmitterShape::new(&emitter(1), None).unwrap();
        assert_eq!(sphere.position(&mut rng, &IDENTITY).unwrap(), [0.; 3]);
        assert_eq!(rng.draws(), 12);
        source.shape.as_mut().unwrap().0[..12].copy_from_slice(b"..\\evil.csf\0");
        assert!(csf_resource_name("effect/snow.par", &source).is_err());
    }

    #[test]
    fn invalid_shapes_and_overflows_reject_without_consuming_randomness() {
        let mut source = emitter(0);
        source.vectors[0] = f32::MAX.to_bits();
        source.scalar_words = [f32::MAX.to_bits(); 6];
        let shape = ParticleEmitterShape::new(&source, None).unwrap();
        let mut rng = ParticleRng::new(7);
        assert!(shape.position(&mut rng, &IDENTITY).is_err());
        assert_eq!((rng.state(), rng.draws()), (7, 0));
        assert!(shape.velocity(&mut rng, &[f32::NAN.to_bits(); 10]).is_err());
        assert_eq!((rng.state(), rng.draws()), (7, 0));
        for points in [vec![], vec![[f32::NAN, 0., 0.]]] {
            assert!(
                ParticleEmitterShape::new(
                    &emitter(2),
                    Some(Rc::new(CsfFile {
                        version: 100,
                        points
                    }))
                )
                .is_err()
            );
        }
        assert!(ParticleEmitterShape::new(&emitter(3), None).is_err());
        assert!(ParticleEmitterShape::new(&emitter(2), None).is_err());
    }

    #[test]
    fn original_nontrivial_box_sphere_and_transformed_csf_vectors_match() {
        let expected = [
            (
                [0x410017c0, 0xc188f612, 0x42057b53],
                [0xbe08b310, 0xc0a26f95, 0x40c22c85],
                548247209,
                7,
            ),
            (
                [0x4122a7c2, 0xc1a17aed, 0x41f2a197],
                [0x3e90c622, 0xc0d71ffe, 0x4153c0c8],
                2115878600,
                8,
            ),
            (
                [0x41980000, 0xc1c90000, 0x42150000],
                [0x3f8f815f, 0xc0ea8525, 0x40fbafb7],
                2727824503,
                5,
            ),
        ];
        let mut data = [f32::NAN.to_bits(); 10];
        data[..5].copy_from_slice(&[0.25f32, -2., 3.5, 5., 2.].map(f32::to_bits));
        for (kind, (position, velocity, state, draws)) in expected.into_iter().enumerate() {
            let mut source = emitter(kind as u32);
            source.vectors = [10f32, -20., 30., 1.5, 2.25, 3.5].map(f32::to_bits);
            source.scalar_words = [-2f32, 5., -7., 3., -4., 9.].map(f32::to_bits);
            source.word_pair = u64::from(0.5f32.to_bits()) | (u64::from(1.25f32.to_bits()) << 32);
            let csf = Rc::new(CsfFile {
                version: 777,
                points: vec![[1.25, -2., 3.5]],
            });
            let shape = ParticleEmitterShape::new(&source, Some(csf)).unwrap();
            let mut rng = ParticleRng::new(0);
            let matrix = [
                0., 1.5, 0., 0., -2., 0., 0., 0., 0., 0., -0.5, 0., 5., -7., 9., 1.,
            ];
            assert_eq!(
                shape.position(&mut rng, &matrix).unwrap().map(f32::to_bits),
                position
            );
            assert_eq!(
                shape.velocity(&mut rng, &data).unwrap().map(f32::to_bits),
                velocity
            );
            assert_eq!((rng.state(), rng.draws()), (state, draws));
        }
    }

    #[test]
    #[ignore = "requires PAL3_PARTICLE_SHAPE_ORACLE and PAL3_ASSET_PATH"]
    fn original_csf_and_initial_position_velocity_samples_match() {
        use common::store_ext::StoreExt2;
        use fileformats::pal3::particle::ParticleFile;
        use serde_json::Value;

        let fixture: Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_PARTICLE_SHAPE_ORACLE").unwrap()).unwrap(),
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
        let bytes = |value: &Value| {
            words(value)
                .into_iter()
                .map(|v| v as u8)
                .collect::<Vec<_>>()
        };
        let read = |name: &str| {
            vfs.read_to_end(format!("/basedata/basedata/{}", name.replace('\\', "/")))
                .unwrap()
        };
        let mut shapes = 0;
        for case in fixture["csf"].as_array().unwrap() {
            let input = if case["input"].is_array() {
                bytes(&case["input"])
            } else {
                read(case["name"].as_str().unwrap())
            };
            let csf = CsfFile::read(&input).unwrap();
            assert_eq!(u64::from(csf.version), case["version"].as_u64().unwrap());
            assert_eq!(
                csf.points
                    .iter()
                    .flat_map(|point| point.map(f32::to_bits))
                    .collect::<Vec<_>>(),
                words(&case["points"])
            );
            shapes += 1;
        }
        let mut samples = 0;
        let mut references = 0;
        for case in fixture["emitters"].as_array().unwrap() {
            let name = case["name"].as_str().unwrap();
            let mut file = ParticleFile::read(&read(name)).unwrap();
            let emitter = &mut file.emitters[case["emitter"].as_u64().unwrap() as usize];
            for (offset, value) in case["overrides"].as_object().unwrap() {
                let values = words(value);
                match offset.parse::<u32>().unwrap() {
                    0x40 => emitter.vectors = values.try_into().unwrap(),
                    0xac => emitter.scalar_words = values.try_into().unwrap(),
                    0xc4 => emitter.word_pair = u64::from(values[0]) | (u64::from(values[1]) << 32),
                    _ => panic!("unknown native override"),
                }
            }
            let csf = csf_resource_name(name, emitter).unwrap().map(|path| {
                let input = case["shape_overrides"]
                    .as_object()
                    .and_then(|values| values.get(&path.replace('/', "\\")))
                    .map(&bytes)
                    .unwrap_or_else(|| read(&path));
                references += 1;
                Rc::new(CsfFile::read(&input).unwrap())
            });
            let shape = ParticleEmitterShape::new(emitter, csf).unwrap();
            let data: [u32; 10] = words(&case["data"]).try_into().unwrap();
            for trace in case["cases"].as_array().unwrap() {
                let matrix: [f32; 16] = words(&trace["matrix"])
                    .into_iter()
                    .map(f32::from_bits)
                    .collect::<Vec<_>>()
                    .try_into()
                    .unwrap();
                let seed = trace["seed"].as_u64().unwrap() as u32;
                let mut rng = ParticleRng::new(seed);
                for (index, sample) in trace["samples"].as_array().unwrap().iter().enumerate() {
                    assert_eq!(
                        shape
                            .position(&mut rng, &matrix)
                            .unwrap()
                            .map(f32::to_bits)
                            .as_slice(),
                        words(&sample["position"]),
                        "{name} position seed {seed} step {index}"
                    );
                    assert_eq!(
                        u64::from(rng.state()),
                        sample["after_position"].as_u64().unwrap()
                    );
                    assert_eq!(
                        u64::from(rng.draws()),
                        sample["position_draws"].as_u64().unwrap()
                    );
                    assert_eq!(
                        shape
                            .velocity(&mut rng, &data)
                            .unwrap()
                            .map(f32::to_bits)
                            .as_slice(),
                        words(&sample["velocity"]),
                        "{name} velocity seed {seed} step {index}"
                    );
                    assert_eq!(
                        u64::from(rng.state()),
                        sample["after_velocity"].as_u64().unwrap()
                    );
                    assert_eq!(u64::from(rng.draws()), sample["draws"].as_u64().unwrap());
                    samples += 1;
                }
            }
        }
        assert_eq!(shapes, 25);
        assert_eq!(references, 31);
        assert_eq!(samples, 11536);
    }
}
