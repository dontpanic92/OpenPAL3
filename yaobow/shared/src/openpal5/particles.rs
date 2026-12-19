use std::{collections::HashMap, rc::Rc};

use crosscom::ComRc;
use fileformats::{
    pal5::particle::{ParticleTable, SpriteAppearance, SpriteEmission},
    role_bin::RoleAttachment,
    rwbs::{
        clump::Clump,
        particle::{AtomicSpriteEmitter, SizeKey},
    },
};
use radiance::{
    comdef::{IEntity, IEntityExt, IScene},
    math::{Mat44, Vec2, Vec3},
    rendering::{
        BlendMode, CullMode, MaterialDef, MaterialParams, ShaderProgram, TextureStore,
        VertexBuffer, VertexComponents,
    },
    scene::CoreEntity,
};

use super::asset_loader::AssetLoader;
use crate::loaders::dff::DFF_ATOMIC_TAG;

struct SpriteTemplate {
    emission: SpriteEmission,
    appearance: SpriteAppearance,
    size_keys: Vec<SizeKey>,
    material: MaterialDef,
    frames: Vec<[f32; 4]>,
    birth_rotation: [f32; 2],
    capacity: usize,
}

impl SpriteTemplate {
    fn load(loader: &AssetLoader, table: &ParticleTable<'_>, id: u32) -> Option<Self> {
        let emission = table.sprite_emission(id)?;
        let appearance = table.sprite_appearance(id)?;
        let frames = table.sprite_frames(id, loader.sprite_uvlist()?)?;
        let atlas = &frames.first()?.atlas;
        if frames.iter().any(|frame| &frame.atlas != atlas)
            || (frames.len() > 1 && !table.sprite_randomizes_atlas(id)?)
        {
            return None;
        }
        let path = format!("/Texture/{}.dds", atlas.replace('\\', "/"));
        let bytes = loader.read_file(&path).ok()?;
        Self::new(
            emission,
            appearance,
            Vec::new(),
            frames.iter().map(|f| [f.u0, f.u1, f.v0, f.v1]).collect(),
            table.sprite_birth_rotation(id)?,
            path,
            &bytes,
        )
    }

    fn new(
        emission: SpriteEmission,
        appearance: SpriteAppearance,
        size_keys: Vec<SizeKey>,
        frames: Vec<[f32; 4]>,
        birth_rotation: [f32; 2],
        texture_key: String,
        bytes: &[u8],
    ) -> Option<Self> {
        let blend = match appearance.blend {
            [5, 6] => BlendMode::AlphaBlend,
            // PAL5's embedded additive tanks draw with SRCALPHA/ONE even
            // when the DFF stores ONE/ONE.
            [2, 2] => BlendMode::Additive,
            _ => return None,
        };
        let min_interval = emission.interval - emission.interval_bias.abs();
        let max_life = emission.lifetime + emission.lifetime_bias.abs();
        let max_burst = emission
            .burst_count
            .checked_add(emission.burst_count_bias.checked_abs()?)?;
        if !min_interval.is_finite()
            || min_interval <= 0.0
            || !max_life.is_finite()
            || max_life <= 0.0
            || max_burst <= 0
        {
            return None;
        }
        // The serialized batch size is an allocation granularity, not a live-particle limit.
        let capacity = ((max_life / min_interval).ceil() as usize)
            .checked_add(1)?
            .checked_mul(max_burst as usize)?;
        if capacity > 4096 {
            return None;
        }
        let image = image::load_from_memory(bytes).ok()?.to_rgba8();
        let material = MaterialDef::builder(ShaderProgram::Pal4Effect)
            .debug_name("PAL5 sprite emitter")
            .textures(vec![TextureStore::get_or_update_straight(
                &texture_key,
                || Some(image),
            )])
            .params(MaterialParams {
                alpha_ref: -1.0,
                ..Default::default()
            })
            .blend(blend)
            .cull(CullMode::None)
            .build();
        Some(Self {
            emission,
            appearance,
            size_keys,
            material,
            frames,
            birth_rotation,
            capacity,
        })
    }
}

pub(super) struct ParticleTemplates<'a> {
    loader: &'a AssetLoader,
    bytes: Option<Vec<u8>>,
    templates: HashMap<u32, Option<Rc<SpriteTemplate>>>,
    embedded: HashMap<String, Vec<(String, Rc<SpriteTemplate>)>>,
}

impl<'a> ParticleTemplates<'a> {
    pub fn new(loader: &'a AssetLoader) -> Self {
        Self {
            loader,
            bytes: None,
            templates: HashMap::new(),
            embedded: HashMap::new(),
        }
    }

    pub fn load_embedded(&mut self, model: &ComRc<IEntity>, clumps: &[Clump]) -> bool {
        let path = model.name();
        let loader = self.loader;
        !self
            .embedded
            .entry(path.clone())
            .or_insert_with(|| {
                let mut templates = Vec::new();
                for (clump_index, clump) in clumps.iter().enumerate() {
                    for (atomic_index, atomic) in clump.atomics.iter().enumerate() {
                        if let Some(template) =
                            Self::load_embedded_template(loader, &path, &atomic.extensions)
                        {
                            templates.push((
                                format!("{DFF_ATOMIC_TAG}{clump_index}:{atomic_index}"),
                                Rc::new(template),
                            ));
                        }
                    }
                }
                templates
            })
            .is_empty()
    }

    pub fn attach_embedded(
        &self,
        scene: &ComRc<IScene>,
        model: &ComRc<IEntity>,
        seed: u32,
        out: &mut Vec<SpriteEmitter>,
    ) {
        if let Some(templates) = self.embedded.get(&model.name()) {
            for (i, (tag, template)) in templates.iter().enumerate() {
                if let Some(anchor) = find_atomic_frame(model, tag) {
                    out.push(self.spawn(
                        scene,
                        *anchor.world_transform().matrix(),
                        [0.0; 3],
                        template.clone(),
                        seed.wrapping_mul(17).wrapping_add(i as u32),
                    ));
                }
            }
        }
    }

    fn load_embedded_template(
        loader: &AssetLoader,
        path: &str,
        extensions: &[fileformats::rwbs::extension::Extension],
    ) -> Option<SpriteTemplate> {
        let AtomicSpriteEmitter {
            emission,
            appearance,
            size_keys,
            texture,
            uv,
        } = AtomicSpriteEmitter::from_extensions(extensions)?;
        let bytes = loader.load_particle_texture(path, &texture.name)?;
        SpriteTemplate::new(
            emission,
            appearance,
            size_keys,
            vec![uv],
            [0.0; 2],
            format!("{path}::{}", texture.name),
            &bytes,
        )
    }

    pub fn attach(
        &mut self,
        scene: &ComRc<IScene>,
        model: &ComRc<IEntity>,
        attachment: &RoleAttachment,
        seed: u32,
    ) -> Option<SpriteEmitter> {
        if attachment.kind != 2 {
            return None;
        }
        let mount = u8::try_from(attachment.mount).ok()?;
        let tag = format!("[@{}]", char::from(mount));
        let (_, anchor) = find_mount(model, &tag)?;
        let bytes = self.bytes.get_or_insert_with(|| {
            self.loader
                .read_file("/Config/Particle.tb")
                .unwrap_or_default()
        });
        let template = self
            .templates
            .entry(attachment.resource_id)
            .or_insert_with(|| {
                SpriteTemplate::load(
                    self.loader,
                    &ParticleTable::read(bytes)?,
                    attachment.resource_id,
                )
                .map(Rc::new)
            })
            .clone()?;
        Some(self.spawn(
            scene,
            *anchor.world_transform().matrix(),
            attachment.offset,
            template,
            seed,
        ))
    }

    fn spawn(
        &self,
        scene: &ComRc<IScene>,
        mount: Mat44,
        offset: [f32; 3],
        template: Rc<SpriteTemplate>,
        seed: u32,
    ) -> SpriteEmitter {
        let origin = Vec3::crossed_mat(&vec3(offset), &mount);
        let vertices = VertexBuffer::new(
            VertexComponents::POSITION
                | VertexComponents::DIFFUSE_ARGB
                | VertexComponents::TEXCOORD,
            template.capacity * 4,
        );
        let mut indices = Vec::with_capacity(template.capacity * 6);
        for i in 0..template.capacity as u32 {
            let a = i * 4;
            indices.extend_from_slice(&[a, a + 1, a + 2, a, a + 2, a + 3]);
        }
        let factory = self.loader.component_factory();
        let render = factory.create_render_object(vertices, indices, &template.material, true);
        let entity = CoreEntity::create("PAL5 sprite emitter".to_string(), true);
        entity.transform().borrow_mut().set_position(&origin);
        entity.set_rendering_component(Some(
            factory.create_rendering_component(vec![render]).into(),
        ));
        scene.add_entity(entity.clone());
        SpriteEmitter {
            particles: Vec::with_capacity(template.capacity),
            template,
            entity,
            mount,
            seed,
            until_burst: 0.0,
        }
    }
}

fn find_atomic_frame(root: &ComRc<IEntity>, tag: &str) -> Option<ComRc<IEntity>> {
    if root.tags().iter().any(|name| name == tag) {
        Some(root.clone())
    } else {
        root.children()
            .iter()
            .find_map(|child| find_atomic_frame(child, tag))
    }
}

fn find_mount(root: &ComRc<IEntity>, tag: &str) -> Option<((usize, usize), ComRc<IEntity>)> {
    let tags = root.tags();
    let own = tags
        .iter()
        .any(|name| name.contains(tag))
        .then(|| {
            tags.iter()
                .filter_map(|name| {
                    let (clump, atomic) = name.strip_prefix(DFF_ATOMIC_TAG)?.split_once(':')?;
                    Some((clump.parse().ok()?, atomic.parse().ok()?))
                })
                .min()
                .map(|rank| (rank, root.clone()))
        })
        .flatten();
    // Retail searches atomics, not frame traversal order, and stops at the first match.
    own.into_iter()
        .chain(
            root.children()
                .iter()
                .filter_map(|child| find_mount(child, tag)),
        )
        .min_by_key(|(rank, _)| *rank)
}

struct Particle {
    position: Vec3,
    velocity: Vec3,
    age: f32,
    life: f32,
    frame: usize,
    angle: f32,
    start_size: [f32; 2],
    intermediate_sizes: Vec<[f32; 2]>,
    end_size: [f32; 2],
}

pub(super) struct SpriteEmitter {
    template: Rc<SpriteTemplate>,
    entity: ComRc<IEntity>,
    mount: Mat44,
    particles: Vec<Particle>,
    seed: u32,
    until_burst: f32,
}

impl SpriteEmitter {
    pub fn update(&mut self, dt: f32, right: Vec3, up: Vec3) {
        let dt = dt.clamp(0.0, 0.1);
        for particle in &mut self.particles {
            particle.age += dt;
        }
        self.particles.retain(|p| p.age < p.life);
        self.until_burst -= dt;
        while self.until_burst <= 0.0 {
            self.emit(-self.until_burst);
            let e = &self.template.emission;
            self.until_burst +=
                (e.interval + random_signed(&mut self.seed) * e.interval_bias).max(0.001);
        }
        let Some(component) = self.entity.get_rendering_component() else {
            return;
        };
        let Some(render) = component.render_objects().first() else {
            return;
        };
        let template = &self.template;
        let acceleration = vec3(template.emission.acceleration);
        render.as_dyn().update_vertices(&|mut vertices| {
            for (i, p) in self.particles.iter().enumerate() {
                let t = p.age / p.life;
                let color = color_at(&template.appearance.colors, t);
                let position = Vec3::add(
                    &Vec3::add(&p.position, &Vec3::scalar_mul(p.age, &p.velocity)),
                    &Vec3::scalar_mul(0.5 * p.age * p.age, &acceleration),
                );
                let [width, height] = p.size_at(&template.size_keys, t);
                let (sin, cos) = p.angle.sin_cos();
                let rotated_right =
                    Vec3::add(&Vec3::scalar_mul(cos, &right), &Vec3::scalar_mul(sin, &up));
                let rotated_up =
                    Vec3::sub(&Vec3::scalar_mul(cos, &up), &Vec3::scalar_mul(sin, &right));
                let right = Vec3::scalar_mul(0.5 * width, &rotated_right);
                let up = Vec3::scalar_mul(0.5 * height, &rotated_up);
                let [u0, u1, v0, v1] = template.frames[p.frame];
                let quad = [
                    (false, true, u0, v0),
                    (true, true, u1, v0),
                    (true, false, u1, v1),
                    (false, false, u0, v1),
                ];
                for (j, (x, y, u, v)) in quad.into_iter().enumerate() {
                    let index = i * 4 + j;
                    let p = if x {
                        Vec3::add(&position, &right)
                    } else {
                        Vec3::sub(&position, &right)
                    };
                    let p = if y {
                        Vec3::add(&p, &up)
                    } else {
                        Vec3::sub(&p, &up)
                    };
                    vertices.set_component(index, VertexComponents::POSITION, |out: &mut Vec3| {
                        *out = p
                    });
                    vertices.set_component(
                        index,
                        VertexComponents::DIFFUSE_ARGB,
                        |out: &mut u32| *out = color,
                    );
                    vertices.set_component(index, VertexComponents::TEXCOORD, |out: &mut Vec2| {
                        *out = Vec2::new(u, v)
                    });
                }
            }
            for index in self.particles.len() * 4..vertices.count() {
                vertices.set_component(index, VertexComponents::POSITION, |out: &mut Vec3| {
                    *out = Vec3::new_zeros()
                });
            }
        });
    }

    fn emit(&mut self, age: f32) {
        let e = &self.template.emission;
        let a = &self.template.appearance;
        let count =
            e.burst_count + (random_signed(&mut self.seed) * e.burst_count_bias as f32) as i32;
        for _ in 0..count {
            let life = e.lifetime + random_signed(&mut self.seed) * e.lifetime_bias;
            if life <= age || self.particles.len() == self.template.capacity {
                continue;
            }
            let dir =
                Vec3::normalized(&vec3(biased(&mut self.seed, e.direction, e.direction_bias)));
            let speed = e.speed + random_signed(&mut self.seed) * e.speed_bias;
            let position = biased(&mut self.seed, [0.0; 3], e.spawn_half_extents);
            let [angle, bias] = self.template.birth_rotation;
            let angle = angle + random_index(&mut self.seed, (bias * 100.0) as usize) as f32 * 0.01;
            self.particles.push(Particle {
                position: transform_vector(&self.mount, vec3(position)),
                velocity: transform_vector(&self.mount, Vec3::scalar_mul(speed, &dir)),
                age,
                life,
                frame: random_index(&mut self.seed, self.template.frames.len()),
                angle,
                start_size: biased(&mut self.seed, a.start_size, a.start_size_bias),
                intermediate_sizes: self
                    .template
                    .size_keys
                    .iter()
                    .map(|key| biased(&mut self.seed, key.value, key.bias))
                    .collect(),
                end_size: biased(&mut self.seed, a.end_size, a.end_size_bias),
            });
        }
    }
}

impl Particle {
    fn size_at(&self, keys: &[SizeKey], t: f32) -> [f32; 2] {
        let (mut t0, mut a) = (0.0, self.start_size);
        for (t1, b) in keys
            .iter()
            .map(|key| key.time)
            .zip(self.intermediate_sizes.iter().copied())
            .chain(std::iter::once((1.0, self.end_size)))
        {
            if t <= t1 {
                let amount = (t - t0) / (t1 - t0);
                return std::array::from_fn(|i| lerp(a[i], b[i], amount));
            }
            (t0, a) = (t1, b);
        }
        self.end_size
    }
}

fn random_signed(seed: &mut u32) -> f32 {
    (random_word(seed) as f64 / 2147483648.0 - 1.0) as f32
}

fn random_word(seed: &mut u32) -> u32 {
    *seed = seed.wrapping_mul(0x0bb3_8435).wrapping_add(0x3619_636b);
    *seed
}

fn random_index(seed: &mut u32, count: usize) -> usize {
    if count <= 1 {
        0
    } else {
        // Take the high bits: low bits of this LCG are not independent.
        let count = count.min(u32::MAX as usize) as u64;
        ((u64::from(random_word(seed)) * count) >> 32) as usize
    }
}

fn biased<const N: usize>(seed: &mut u32, base: [f32; N], bias: [f32; N]) -> [f32; N] {
    std::array::from_fn(|i| base[i] + random_signed(seed) * bias[i])
}

fn color_at(keys: &[(f32, [u8; 4])], t: f32) -> u32 {
    let [r, g, b, a] = keys
        .windows(2)
        .find_map(|window| {
            let [(t0, a), (t1, b)] = window else {
                unreachable!()
            };
            (t <= *t1).then(|| {
                let pct = ((t - t0) / (t1 - t0)).clamp(0.0, 1.0);
                std::array::from_fn(|i| lerp(a[i].into(), b[i].into(), pct) as u8)
            })
        })
        .unwrap_or_else(|| keys.last().unwrap().1);
    u32::from_be_bytes([a, r, g, b])
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

fn vec3([x, y, z]: [f32; 3]) -> Vec3 {
    Vec3::new(x, y, z)
}

fn transform_vector(m: &Mat44, v: Vec3) -> Vec3 {
    let row = |r: usize| m[r][0] * v.x + m[r][1] * v.y + m[r][2] * v.z;
    Vec3::new(row(0), row(1), row(2))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duplicate_mounts_follow_atomic_order_not_frame_order() {
        let model = CoreEntity::create("model".into(), true);
        for (name, rank) in [("[@1]Box01", 4), ("[C]RwEmitter", 2), ("[@1]Box02", 3)] {
            let frame = CoreEntity::create(name.into(), true);
            frame.add_tag(name);
            frame.add_tag(&format!("{DFF_ATOMIC_TAG}0:{rank}"));
            model.attach(frame);
        }
        let (_, selected) = find_mount(&model, "[@1]").unwrap();
        assert_eq!(selected.name(), "[@1]Box02");
        assert!(find_mount(&model, "[@2]").is_none());
    }

    #[test]
    fn color_curve_reaches_authored_intermediate_key() {
        let keys = [
            (0.0, [0, 0, 0, 0]),
            (0.25, [200, 150, 100, 48]),
            (1.0, [200, 150, 100, 0]),
        ];
        assert_eq!(color_at(&keys, 0.125).to_be_bytes(), [24, 100, 75, 50]);
        assert_eq!(color_at(&keys, 0.25).to_be_bytes(), [48, 200, 150, 100]);
        assert_eq!(color_at(&keys, 0.625).to_be_bytes(), [24, 200, 150, 100]);
    }

    #[test]
    fn size_curve_passes_through_the_sampled_intermediate_size() {
        let particle = Particle {
            position: Vec3::new_zeros(),
            velocity: Vec3::new_zeros(),
            age: 0.0,
            life: 3.0,
            frame: 0,
            angle: 0.0,
            start_size: [10.0; 2],
            intermediate_sizes: vec![[74.0, 76.0]],
            end_size: [120.0; 2],
        };
        let keys = [SizeKey {
            time: 0.25,
            value: [75.0; 2],
            bias: [1.0; 2],
        }];
        assert_eq!(particle.size_at(&keys, 0.125), [42.0, 43.0]);
        assert_eq!(particle.size_at(&keys, 0.25), [74.0, 76.0]);
        assert_eq!(particle.size_at(&keys, 0.625), [97.0, 98.0]);
    }
}
