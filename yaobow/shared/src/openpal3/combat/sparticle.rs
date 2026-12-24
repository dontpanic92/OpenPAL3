use std::{collections::BTreeMap, io, rc::Rc};

use common::store_ext::StoreExt2;
use fileformats::pal3::sparticle::{SParticleEmitter, SParticleFile, SParticleShape};
use radiance::rendering::{
    BlendMode, ClipSpaceQuadDraw, CullMode, DepthMode, FilterMode, MaterialDef, MaterialParams,
};

use super::{
    effect_playback::PlaybackError,
    particle_draw::{ParticleVertex, gpu_draw},
    particle_shapes::ParticleRng,
    quad_material::{QuadRenderContext, QuadTextureResource},
    quad_projection::QuadProjection,
};

pub(in crate::openpal3) struct SParticleAsset {
    file: SParticleFile,
    pub textures: Vec<String>,
}

impl SParticleAsset {
    pub fn load(vfs: &mini_fs::MiniFs, name: &str) -> io::Result<Self> {
        let file = SParticleFile::read(&vfs.read_to_end(format!("/basedata/basedata/{name}"))?)?;
        let directory = name.rsplit_once('/').map(|(dir, _)| dir);
        let textures = file
            .groups
            .iter()
            .map(|group| match directory {
                Some(dir) => format!("{dir}/{}", group.texture),
                None => group.texture.clone(),
            })
            .collect();
        Ok(Self { file, textures })
    }
}

pub(in crate::openpal3) struct SParticleRuntime {
    asset: Rc<SParticleAsset>,
    groups: Vec<GroupState>,
}

#[derive(Default)]
struct GroupState {
    clock: f32,
    key: usize,
    remainder: f32,
    path_index: usize,
    path_remainder: f32,
    particles: Vec<Particle>,
}

struct Particle {
    position: [f32; 3],
    velocity: [f32; 3],
    color: [f32; 4],
    angle: f32,
    spin: f32,
    age: f32,
    life: f32,
    size: f32,
    frame: usize,
}

impl SParticleRuntime {
    pub fn new(asset: Rc<SParticleAsset>) -> Self {
        let groups = (0..asset.file.groups.len())
            .map(|_| GroupState::default())
            .collect();
        Self { asset, groups }
    }

    pub fn reset(&mut self) {
        for state in &mut self.groups {
            *state = GroupState::default();
        }
    }

    pub fn is_empty(&self) -> bool {
        self.groups.iter().all(|group| group.particles.is_empty())
    }

    pub fn step(&mut self, dt: f32, rng: &mut ParticleRng) {
        for (group, state) in self.asset.file.groups.iter().zip(&mut self.groups) {
            let last = group.keys.last().unwrap().time;
            state.clock += dt;
            if state.clock > last {
                (state.clock, state.key) = if group.settings[1] == 0 {
                    (last, group.keys.len() - 1)
                } else {
                    (0., 0)
                };
            } else {
                state.key = group
                    .keys
                    .partition_point(|key| key.time < state.clock)
                    .saturating_sub(1);
            }
            let start = &group.keys[state.key];
            let end = &group.keys[(state.key + 1).min(group.keys.len() - 1)];
            let t = if end.time > start.time {
                ((state.clock - start.time) / (end.time - start.time)).clamp(0., 1.)
            } else {
                0.
            };
            if group.settings[0] != 1 && group.capacity > 0 {
                let rate = sample(
                    rng,
                    start.rate.map(|v| v as f32),
                    end.rate.map(|v| v as f32),
                    t,
                );
                let count = rate * dt + state.remainder;
                state.remainder = count.fract();
                let births = (count as usize).min(group.capacity - state.particles.len());
                let mut center = mix(start.position, end.position, t);
                if let Some((rate, points)) = &start.path
                    && !points.is_empty()
                {
                    let advance = state.path_remainder + (dt * *rate).max(0.);
                    state.path_remainder = advance.fract();
                    state.path_index = state.path_index.saturating_add(advance as usize);
                    if state.path_index >= points.len() {
                        state.path_index = 0;
                    }
                    center = points[state.path_index];
                }
                state.particles.extend(
                    (0..births).filter_map(|_| Particle::birth(start, end, t, center, rng)),
                );
            }
            state.particles.retain_mut(|particle| {
                particle.age += dt;
                if particle.age >= particle.life {
                    return false;
                }
                particle.step(dt, start, rng);
                particle.position.iter().all(|v| v.is_finite())
            });
        }
    }

    pub fn prepare_draws(
        &self,
        position: [f32; 3],
        rotation: &[[f32; 4]; 4],
        view: &[[f32; 4]; 4],
        projection: &QuadProjection,
        resources: &BTreeMap<String, QuadTextureResource>,
        context: QuadRenderContext,
        out: &mut Vec<ClipSpaceQuadDraw>,
    ) -> Result<(), PlaybackError> {
        let (name, blend) = match self.asset.file.blend {
            1 => ("Particle1.gbf", BlendMode::SourceDestinationAlpha),
            2 => ("Particle2.gbf", BlendMode::AlphaScreen),
            3 => ("Particle3.gbf", BlendMode::ColorScreen),
            _ => ("ParticleNotBlend.gbf", BlendMode::Opaque),
        };
        let mut sampler = context.sampler;
        sampler.min_filter = FilterMode::Linear;
        sampler.mag_filter = FilterMode::Linear;
        sampler.anisotropy = false;
        for ((group, state), texture) in self
            .asset
            .file
            .groups
            .iter()
            .zip(&self.groups)
            .zip(&self.asset.textures)
        {
            let Some(resource) = resources.get(texture) else {
                continue;
            };
            let mut vertices = Vec::with_capacity(state.particles.len() * 6);
            let key = &group.keys[state.key];
            for particle in &state.particles {
                let world: [f32; 3] = std::array::from_fn(|i| {
                    position[i]
                        + (0..3)
                            .map(|j| particle.position[j] * rotation[j][i])
                            .sum::<f32>()
                });
                let center: [f32; 3] = std::array::from_fn(|i| {
                    view[3][i] + (0..3).map(|j| world[j] * view[j][i]).sum::<f32>()
                });
                let frame = particle.frame(key, group.frames.len());
                particle.vertices(center, group.frames[frame], key, &mut vertices);
            }
            if vertices.is_empty() {
                continue;
            }
            let material =
                MaterialDef::builder(&crate::openpal3::presentation::PAL3_PARTICLE_PROGRAM)
                    .debug_name(name)
                    .textures_with_samplers(vec![resource.texture.clone()], vec![sampler])
                    .blend(blend)
                    .depth(if context.depth_test {
                        DepthMode::TestOnly
                    } else {
                        DepthMode::Disabled
                    })
                    .cull(CullMode::Back)
                    .params(MaterialParams {
                        alpha_ref: -1.,
                        fog_exempt: !context.fog_enabled,
                        ..MaterialParams::default()
                    })
                    .build();
            out.push(gpu_draw(&vertices, projection, material)?);
        }
        Ok(())
    }
}

impl Particle {
    fn birth(
        a: &SParticleEmitter,
        b: &SParticleEmitter,
        t: f32,
        center: [f32; 3],
        rng: &mut ParticleRng,
    ) -> Option<Self> {
        let life = sample(rng, a.life, b.life, t);
        if life <= 0. {
            return None;
        }
        let offset = match &a.shape {
            SParticleShape::Point => [0.; 3],
            SParticleShape::Disc(radius) => {
                let radius = random(rng, 0., *radius);
                let (s, c) = random(rng, 0., std::f32::consts::TAU).sin_cos();
                [c * radius, 0., s * radius]
            }
            SParticleShape::Box { min, max } => {
                std::array::from_fn(|i| random(rng, min[i], max[i]))
            }
            SParticleShape::Points(points) => points
                .get((rng.next_u15() as usize * points.len()) / 32768)
                .copied()
                .unwrap_or_default(),
        };
        Some(Self {
            position: std::array::from_fn(|i| center[i] + offset[i]),
            velocity: derived(rng, a.velocity, b.velocity, t),
            color: derived(rng, a.color, b.color, t),
            angle: sample(rng, a.angle_z, b.angle_z, t),
            spin: sample(rng, a.spin_z, b.spin_z, t),
            age: 0.,
            life,
            size: sample(rng, a.size, b.size, t),
            frame: random(rng, a.frame[0] as f32, a.frame[1] as f32) as usize,
        })
    }

    fn step(&mut self, dt: f32, key: &SParticleEmitter, rng: &mut ParticleRng) {
        let progress = self.age / self.life;
        let motion = &key.modifiers[0];
        match motion.kind {
            0 => {}
            1 => self.translate(dt),
            2 => {
                for (speed, force) in self.velocity.iter_mut().zip(&motion.values) {
                    *speed += force * dt;
                }
                self.translate(dt);
            }
            3 => {
                let speed = self.velocity.iter().map(|v| v * v).sum::<f32>().sqrt();
                for (v, force) in self.velocity.iter_mut().zip(&motion.values) {
                    let drag = self.size * motion.values[3] * speed * *v;
                    *v += (force - drag) * dt;
                }
                self.translate(dt);
            }
            4..=6 => {
                let delta: [f32; 3] = std::array::from_fn(|i| key.position[i] - self.position[i]);
                let distance = delta.iter().map(|v| v * v).sum::<f32>().sqrt();
                if distance > 0. {
                    let weight = match motion.kind {
                        4 => 1.,
                        5 => 1. - progress,
                        _ => progress,
                    };
                    for (pos, delta) in self.position.iter_mut().zip(delta) {
                        *pos += delta / distance * weight * dt;
                    }
                }
            }
            _ => unreachable!(),
        }
        self.angle += match key.modifiers[1].kind {
            1 => self.spin * dt,
            2 => random(rng, -1., 1.) * dt,
            _ => 0.,
        };
    }

    fn translate(&mut self, dt: f32) {
        for (position, velocity) in self.position.iter_mut().zip(self.velocity) {
            *position += velocity * dt;
        }
    }

    fn frame(&self, key: &SParticleEmitter, count: usize) -> usize {
        let animation = &key.modifiers[4];
        if let [period] = *animation.values.as_slice()
            && period > 0.
        {
            let frame = (self.age / period) as usize;
            if animation.kind == 2 {
                frame % count
            } else {
                frame.min(count - 1)
            }
        } else {
            self.frame.min(count - 1)
        }
    }

    fn vertices(
        &self,
        center: [f32; 3],
        [u0, v0, u1, v1]: [f32; 4],
        key: &SParticleEmitter,
        vertices: &mut Vec<ParticleVertex>,
    ) {
        let (s, c) = self.angle.sin_cos();
        let size = self.size;
        if size <= 0. || !size.is_finite() || center.iter().any(|v| !v.is_finite()) {
            return;
        }
        let progress = self.age / self.life;
        let mut color = self.color;
        if let [r0, g0, b0, r1, g1, b1] = *key.modifiers[2].values.as_slice() {
            color[..3].copy_from_slice(&mix([r0, g0, b0], [r1, g1, b1], progress));
        }
        color[3] = match key.modifiers[3].kind {
            1 => 1. - progress,
            2 => progress,
            _ => color[3],
        };
        let argb = [3, 0, 1, 2].into_iter().fold(0, |packed, i| {
            (packed << 8) | (color[i].clamp(0., 1.) * 255.) as u32
        });
        let quad = [
            ([-1., 1.], [u0, v0]),
            ([1., 1.], [u1, v0]),
            ([1., -1.], [u1, v1]),
            ([-1., -1.], [u0, v1]),
        ];
        vertices.extend([0, 1, 2, 0, 2, 3].map(|i| {
            let ([x, y], uv) = quad[i];
            ParticleVertex {
                position: [
                    center[0] + (c * x - s * y) * size,
                    center[1] + (s * x + c * y) * size,
                    center[2],
                ],
                argb,
                uv,
            }
        }));
    }
}

fn random(rng: &mut ParticleRng, a: f32, b: f32) -> f32 {
    rng.random(a, b).store_f32()
}

fn mix<const N: usize>(a: [f32; N], b: [f32; N], t: f32) -> [f32; N] {
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t)
}

fn sample(rng: &mut ParticleRng, a: [f32; 2], b: [f32; 2], t: f32) -> f32 {
    let [min, max] = mix(a, b, t);
    random(rng, min, max)
}

fn derived<const N: usize>(
    rng: &mut ParticleRng,
    a: [[f32; N]; 2],
    b: [[f32; N]; 2],
    t: f32,
) -> [f32; N] {
    std::array::from_fn(|i| sample(rng, [a[0][i], a[1][i]], [b[0][i], b[1][i]], t))
}
