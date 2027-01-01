use std::{
    cell::Cell,
    collections::HashMap,
    rc::{Rc, Weak},
};

use anyhow::{Context, Result, ensure};
use crosscom::ComRc;
use fileformats::{
    pal5::particle::{
        ParticleSpline, ParticleSplineSample, ParticleTable, SplinePointSelection,
        SpriteAppearance, SpriteEmission, SpriteEmitterShape, SpriteRotation, read_particle_spline,
    },
    pal5::special_effect::ParticleEffectChild,
    role_bin::RoleAttachment,
    rwbs::{
        clump::Clump,
        particle::{AtomicSpriteEmitter, SizeKey},
    },
};
use radiance::{
    comdef::{IEntity, IEntityExt, IScene, ISceneExt},
    math::{Mat44, Transform, Vec2, Vec3},
    rendering::{
        BlendMode, CullMode, DepthMode, MaterialDef, MaterialParams, TextureStore, VertexBuffer,
        VertexComponents,
    },
    scene::CoreEntity,
};

use super::asset_loader::AssetLoader;
use crate::loaders::dff::DFF_ATOMIC_TAG;

struct SpriteTemplate {
    emission: SpriteEmission,
    shape: SpawnShape,
    appearance: SpriteAppearance,
    size_keys: Vec<SizeKey>,
    material: MaterialDef,
    frames: Vec<[f32; 4]>,
    rotation: SpriteRotation,
    capacity: usize,
    cadence: SpriteCadence,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SpriteCadence {
    CatchUp,
    RetailTick,
}

#[derive(Clone, Copy, Default)]
struct RetailBurstClock {
    elapsed: f32,
    deadline: f32,
}

impl RetailBurstClock {
    fn advance(&mut self, dt: f32) -> bool {
        self.elapsed += dt;
        self.elapsed >= self.deadline
    }

    fn reschedule(&mut self, interval: f32, bias: f32, random: f32) {
        self.deadline = (f64::from(self.elapsed)
            + f64::from(interval)
            + f64::from(bias) * f64::from(random)) as f32;
    }
}

enum SpawnShape {
    Billboard(SpriteEmitterShape),
    Spline(Vec<ParticleSplineSample>),
}

#[derive(Clone, Copy)]
pub(super) enum SpriteDrawStyle {
    Stock(Option<DepthMode>),
    RetailPtank,
}

const BILLBOARD_CORNERS: [(bool, bool); 4] =
    [(false, true), (true, true), (true, false), (false, false)];

impl SpriteDrawStyle {
    fn quad_indices(self) -> [u32; 6] {
        match self {
            Self::Stock(_) => [0, 1, 2, 0, 2, 3],
            // PTank emits bottom-left first, with a bottom-left/top-right diagonal.
            Self::RetailPtank => [3, 2, 1, 3, 1, 0],
        }
    }

    fn material_override(self, material: &MaterialDef) -> Option<MaterialDef> {
        match self {
            Self::Stock(depth) => depth.map(|depth| material.clone().with_depth(depth)),
            Self::RetailPtank => Some(
                material
                    .clone()
                    .with_depth(DepthMode::TestOnlyLessEqual)
                    .with_cull(CullMode::Back),
            ),
        }
    }
}

impl SpriteTemplate {
    fn load_shape(
        loader: &AssetLoader,
        table: &ParticleTable<'_>,
        id: u32,
        shape: SpriteEmitterShape,
        cadence: SpriteCadence,
    ) -> Option<Self> {
        let emission = table.sprite_emission(id)?;
        let appearance = table.sprite_appearance(id)?;
        let frames = table.sprite_frames(id, loader.sprite_uvlist()?)?;
        if cadence == SpriteCadence::RetailTick
            && (!matches!(shape, SpriteEmitterShape::Standard) || frames.len() != 1)
        {
            return None;
        }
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
            shape,
            appearance,
            Vec::new(),
            frames.iter().map(|f| [f.u0, f.u1, f.v0, f.v1]).collect(),
            table.sprite_rotation(id)?,
            path,
            &bytes,
            cadence,
        )
    }

    fn new(
        emission: SpriteEmission,
        shape: SpriteEmitterShape,
        appearance: SpriteAppearance,
        size_keys: Vec<SizeKey>,
        frames: Vec<[f32; 4]>,
        rotation: SpriteRotation,
        texture_key: String,
        bytes: &[u8],
        cadence: SpriteCadence,
    ) -> Option<Self> {
        let blend = match appearance.blend {
            [5, 6] => BlendMode::AlphaBlend,
            // Particle.tb additive sprites use rwBLENDSRCALPHA/rwBLENDONE ([5, 2]);
            // embedded additive DFF tanks also draw with SRCALPHA/ONE even when
            // the DFF stores ONE/ONE ([2, 2]).
            [5, 2] | [2, 2] => BlendMode::Additive,
            _ => return None,
        };
        let min_interval = emission.interval - emission.interval_bias.abs();
        let max_life = emission.lifetime + emission.lifetime_bias.abs();
        let max_burst = emission
            .burst_count
            .checked_add(emission.burst_count_bias.checked_abs()?)?;
        if !min_interval.is_finite()
            || (cadence == SpriteCadence::RetailTick
                && !(emission.interval + emission.interval_bias.abs()).is_finite())
            || !max_life.is_finite()
            || max_life <= 0.0
            || max_burst <= 0
        {
            return None;
        }
        let capacity = match cadence {
            // Catch-up needs a positive interval to bound the number of bursts.
            SpriteCadence::CatchUp if min_interval > 0.0 => ((max_life / min_interval).ceil()
                as usize)
                .checked_add(1)?
                .checked_mul(max_burst as usize)?,
            SpriteCadence::CatchUp => return None,
            // This table-backed profile also uses the batch size as its PTank capacity.
            SpriteCadence::RetailTick => emission.batch_size as usize,
        };
        if capacity == 0 || capacity > 4096 {
            return None;
        }
        let image = image::load_from_memory(bytes).ok()?.to_rgba8();
        let material = MaterialDef::builder(&crate::programs::PAL4_EFFECT_PROGRAM)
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
            shape: SpawnShape::Billboard(shape),
            appearance,
            size_keys,
            material,
            frames,
            rotation,
            capacity,
            cadence,
        })
    }

    fn load_mounted(loader: &AssetLoader, table: &ParticleTable<'_>, id: u32) -> Option<Self> {
        if let Some(shape) = table.sprite_emitter_shape(id) {
            return matches!(shape, SpriteEmitterShape::Standard)
                .then(|| Self::load_shape(loader, table, id, shape, SpriteCadence::CatchUp))?;
        }
        let profile = table.spline_point_list(id)?;
        if !profile.use_directions
            || profile.selection != SplinePointSelection::Random
            || profile.sample_count > 4096
        {
            return None;
        }
        let bytes = loader
            .read_file(&format!("/Model/spline/{}", profile.filename))
            .ok()?;
        let fitted = ParticleSpline::fit(&read_particle_spline(&bytes)?)?;
        let mut template = Self::load_shape(
            loader,
            table,
            id,
            SpriteEmitterShape::Standard,
            SpriteCadence::CatchUp,
        )?;
        template.shape = SpawnShape::Spline(fitted.point_list(profile.sample_count).collect());
        Some(template)
    }
}

pub(super) struct MountedSprites {
    emitters: Vec<MountedSprite>,
    owner: Option<ComRc<IEntity>>,
    visible: Weak<Cell<bool>>,
    last_visible: bool,
    first_update: bool,
}

struct MountedSprite {
    emitter: SpriteEmitter,
    offset: Vec3,
    full_matrix: bool,
    #[cfg(feature = "agent")]
    particle_id: u16,
}

impl MountedSprites {
    pub fn spawn(
        loader: &AssetLoader,
        scene: &ComRc<IScene>,
        owner: &ComRc<IEntity>,
        specs: &[ParticleEffectChild],
        visible: Weak<Cell<bool>>,
    ) -> Result<Self> {
        ensure!(specs.len() == 4, "expected four recovery particle children");
        ensure!(
            specs
                .iter()
                .map(|spec| spec.particle_id)
                .eq([2174, 2175, 2218, 2219]),
            "unexpected recovery particle sequence",
        );
        let bytes = loader.read_file("/Config/Particle.tb")?;
        let table = ParticleTable::read(&bytes).context("invalid particle table")?;
        let profiles = specs
            .iter()
            .map(|spec| {
                ensure!(
                    spec.socket.is_none()
                        && spec.follow
                        && !spec.delete_immediately
                        && spec.start_delay == 0.0
                        && spec.duration == 0.0
                        && spec.repeat_interval == 0.0
                        && spec.offset.iter().all(|v| v.is_finite()),
                    "unsupported recovery particle mount for {}",
                    spec.particle_id,
                );
                let template =
                    SpriteTemplate::load_mounted(loader, &table, u32::from(spec.particle_id))
                        .with_context(|| {
                            format!("unsupported recovery particle {}", spec.particle_id)
                        })?;
                Ok((spec, Rc::new(template)))
            })
            .collect::<Result<Vec<_>>>()?;
        let factory = ParticleTemplates::new(loader);
        let basis = *owner.world_transform().matrix();
        let emitters = profiles
            .into_iter()
            .map(|(spec, template)| {
                let offset = vec3(spec.offset);
                let origin = Vec3::add(&matrix_origin(&basis), &offset);
                let mut emitter = factory
                    .create_emitter(
                        origin,
                        basis,
                        template,
                        u32::from(spec.particle_id),
                        SpriteDrawStyle::RetailPtank,
                    )
                    .with_context(|| {
                        format!("create PAL5 recovery particle {}", spec.particle_id)
                    })?;
                emitter.world_origin = Some(origin);
                emitter.entity.set_name(&format!(
                    "PAL5 Shushan recovery particle {}",
                    spec.particle_id
                ));
                emitter.entity.set_visible(false);
                Ok(MountedSprite {
                    emitter,
                    offset,
                    full_matrix: spec.full_matrix,
                    #[cfg(feature = "agent")]
                    particle_id: spec.particle_id,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        for sprite in &emitters {
            let entity = &sprite.emitter.entity;
            scene.add_entity(entity.clone());
            entity.update_world_transform(&Transform::new());
        }
        Ok(Self {
            emitters,
            owner: Some(owner.clone()),
            visible,
            last_visible: true,
            first_update: true,
        })
    }

    pub fn update(&mut self, scene: &ComRc<IScene>, dt: f32, right: Vec3, up: Vec3) -> bool {
        let state = self.visible.upgrade();
        let emitting = state.is_some();
        if let Some(state) = state {
            self.last_visible = state.get();
        }
        if !emitting {
            self.owner = None;
        }
        let basis = self
            .owner
            .as_ref()
            .map(|owner| *owner.world_transform().matrix());
        for MountedSprite {
            emitter,
            offset,
            full_matrix,
            ..
        } in &mut self.emitters
        {
            if let Some(basis) = basis.filter(|_| !self.first_update) {
                let offset = if *full_matrix {
                    emitter.mount = basis;
                    transform_vector(&basis, *offset)
                } else {
                    *offset
                };
                let origin = Vec3::add(&matrix_origin(&basis), &offset);
                emitter.world_origin = Some(origin);
                emitter
                    .entity
                    .transform()
                    .borrow_mut()
                    .set_position(&origin);
                emitter.entity.update_world_transform(&Transform::new());
            }
            emitter.update_emission(dt, right, up, emitting);
            emitter
                .entity
                .set_visible(self.last_visible && !emitter.particles.is_empty());
        }
        self.first_update = false;
        let live = emitting
            || self
                .emitters
                .iter()
                .any(|sprite| !sprite.emitter.particles.is_empty());
        if !live {
            for sprite in &self.emitters {
                scene.remove_entity(&sprite.emitter.entity);
            }
        }
        live
    }

    #[cfg(feature = "agent")]
    pub fn capture<'a>(
        &'a self,
        main: &'a radiance::scene::MainDrawOwners,
        frustum: radiance::scene::Frustum,
    ) -> impl Iterator<Item = agent_server::protocol::ShushanRecoveryParticle> + 'a {
        self.emitters.iter().map(move |sprite| {
            let emitter = &sprite.emitter;
            let origin = emitter.entity.transform().borrow().position();
            agent_server::protocol::ShushanRecoveryParticle {
                particle_id: sprite.particle_id,
                origin: [origin.x, origin.y, origin.z],
                visible: emitter.entity.visible(),
                emitting: self.visible.strong_count() > 0,
                live_particles: emitter.particles.len(),
                main_draws: emitter.capture_main_draws(main),
                cull_sample: emitter.capture_cull_sample(&frustum),
            }
        })
    }
}

fn matrix_origin(matrix: &Mat44) -> Vec3 {
    Vec3::crossed_mat(&Vec3::new_zeros(), matrix)
}

pub(super) struct ParticleTemplates<'a> {
    loader: &'a AssetLoader,
    bytes: Option<Vec<u8>>,
    templates: HashMap<(u32, bool), Option<Rc<SpriteTemplate>>>,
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
                    let matrix = *anchor.world_transform().matrix();
                    let origin = Vec3::crossed_mat(&Vec3::new_zeros(), &matrix);
                    match self.create_emitter(
                        origin,
                        matrix,
                        template.clone(),
                        seed.wrapping_mul(17).wrapping_add(i as u32),
                        SpriteDrawStyle::Stock(None),
                    ) {
                        Ok(emitter) => {
                            scene.add_entity(emitter.entity.clone());
                            out.push(emitter);
                        }
                        Err(error) => log::warn!("PAL5: create embedded particle {tag}: {error}"),
                    }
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
            SpriteEmitterShape::Standard,
            appearance,
            size_keys,
            vec![uv],
            SpriteRotation::default(),
            format!("{path}::{}", texture.name),
            &bytes,
            SpriteCadence::CatchUp,
        )
    }

    pub fn attach(
        &mut self,
        scene: &ComRc<IScene>,
        model: &ComRc<IEntity>,
        attachment: &RoleAttachment,
        seed: u32,
        mut draw_style: SpriteDrawStyle,
        retail_tick: bool,
    ) -> Option<SpriteEmitter> {
        let (origin, emission_basis) = resolve_attachment_transform(model, attachment)?;
        let bytes = self.bytes.get_or_insert_with(|| {
            self.loader
                .read_file("/Config/Particle.tb")
                .unwrap_or_default()
        });
        let template = self
            .templates
            .entry((attachment.resource_id, retail_tick))
            .or_insert_with(|| {
                let table = ParticleTable::read(bytes)?;
                SpriteTemplate::load_shape(
                    self.loader,
                    &table,
                    attachment.resource_id,
                    table.sprite_emitter_shape(attachment.resource_id)?,
                    if retail_tick {
                        SpriteCadence::RetailTick
                    } else {
                        SpriteCadence::CatchUp
                    },
                )
                .map(Rc::new)
            })
            .clone()?;
        if matches!(draw_style, SpriteDrawStyle::RetailPtank)
            && (template.material.blend() != BlendMode::Additive
                || self.map_sprite_appends_to_alpha_queue(attachment.resource_id) != Some(true))
        {
            log::warn!(
                "PAL5 map PTank probe declined particle {}: expected a direct additive append",
                attachment.resource_id
            );
            draw_style = SpriteDrawStyle::Stock(None);
        }
        match self.create_emitter(origin, emission_basis, template, seed, draw_style) {
            Ok(emitter) => {
                scene.add_entity(emitter.entity.clone());
                Some(emitter)
            }
            Err(error) => {
                log::warn!(
                    "PAL5: create map particle {}: {error}",
                    attachment.resource_id
                );
                None
            }
        }
    }

    pub fn map_sprite_appends_to_alpha_queue(&mut self, resource_id: u32) -> Option<bool> {
        let bytes = self.bytes.get_or_insert_with(|| {
            self.loader
                .read_file("/Config/Particle.tb")
                .unwrap_or_default()
        });
        ParticleTable::read(bytes)?.sprite_appends_to_alpha_queue(resource_id)
    }

    fn create_emitter(
        &self,
        origin: Vec3,
        mount: Mat44,
        template: Rc<SpriteTemplate>,
        seed: u32,
        draw_style: SpriteDrawStyle,
    ) -> Result<SpriteEmitter> {
        let vertices = VertexBuffer::new(
            VertexComponents::POSITION
                | VertexComponents::DIFFUSE_ARGB
                | VertexComponents::TEXCOORD,
            template.capacity * 4,
        );
        let mut indices = Vec::with_capacity(template.capacity * 6);
        let quad = draw_style.quad_indices();
        for i in 0..template.capacity as u32 {
            indices.extend(quad.map(|j| i * 4 + j));
        }
        let factory = self.loader.component_factory();
        let material = draw_style.material_override(&template.material);
        let render = factory
            .try_create_render_object(
                vertices,
                indices,
                material.as_ref().unwrap_or(&template.material),
                true,
            )
            .map_err(|error| anyhow::anyhow!("{error}"))?;
        let entity = CoreEntity::create("PAL5 sprite emitter".to_string(), true);
        entity.transform().borrow_mut().set_position(&origin);
        entity.set_rendering_component(Some(
            factory.create_rendering_component(vec![render]).into(),
        ));
        Ok(SpriteEmitter {
            particles: Vec::with_capacity(template.capacity),
            retail_clock: (template.cadence == SpriteCadence::RetailTick)
                .then(RetailBurstClock::default),
            template,
            entity,
            mount,
            seed,
            until_burst: 0.0,
            world_origin: None,
            use_live_index_prefix: matches!(draw_style, SpriteDrawStyle::RetailPtank),
        })
    }
}

fn resolve_attachment_transform(
    model: &ComRc<IEntity>,
    attachment: &RoleAttachment,
) -> Option<(Vec3, Mat44)> {
    if attachment.kind != 2 {
        return None;
    }
    // Retail branches on `(i32)mount < 0`: negative mounts (0xffffffff) compute
    // world position from the parent root matrix and call `set_pos`, keeping
    // the emitter's rotation/scale world-aligned (identity), whereas socket
    // mounts call `set_matrix` with the full `[@slot]` matrix.
    if (attachment.mount as i32) < 0 {
        let root = *model.world_transform().matrix();
        let origin = Vec3::crossed_mat(&vec3(attachment.offset), &root);
        return Some((origin, Mat44::new_identity()));
    }
    let mount = u8::try_from(attachment.mount).ok()?;
    let tag = format!("[@{}]", char::from(mount));
    let (_, anchor) = find_mount(model, &tag)?;
    let matrix = *anchor.world_transform().matrix();
    let origin = Vec3::crossed_mat(&vec3(attachment.offset), &matrix);
    Some((origin, matrix))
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
    start_angle: f32,
    delta_angle: f32,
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
    retail_clock: Option<RetailBurstClock>,
    world_origin: Option<Vec3>,
    use_live_index_prefix: bool,
}

impl SpriteEmitter {
    #[cfg(feature = "agent")]
    fn capture_cull_sample(
        &self,
        frustum: &radiance::scene::Frustum,
    ) -> Option<agent_server::protocol::ShushanParticleCullSample> {
        let component = self.entity.get_rendering_component()?;
        let [object] = component.render_objects() else {
            return None;
        };
        let (min, max) = object.as_dyn().local_aabb()?;
        let world = self.entity.world_transform();
        let (min, max) = radiance::math::transform_aabb(min, max, world.matrix());
        min.into_iter()
            .zip(max)
            .all(|(min, max)| min.is_finite() && max.is_finite() && min <= max)
            .then(|| agent_server::protocol::ShushanParticleCullSample {
                world_bounds: (min, max),
                intersects_main_frustum: radiance::math::aabb_visible(min, max, frustum),
            })
    }

    #[cfg(feature = "agent")]
    fn capture_main_draws(
        &self,
        main: &radiance::scene::MainDrawOwners,
    ) -> Vec<agent_server::protocol::ShushanParticleDraw> {
        [
            ("opaque", &main.opaque),
            ("cutout", &main.cutout),
            ("transparent", &main.transparent),
        ]
        .into_iter()
        .flat_map(|(bucket, draws)| {
            draws
                .iter()
                .enumerate()
                .filter_map(move |(bucket_index, draw)| {
                    (draw.entity.ptr_value() == self.entity.ptr_value()).then(|| {
                        agent_server::protocol::ShushanParticleDraw {
                            bucket: bucket.into(),
                            bucket_index,
                            index_count: draw.index_count,
                            material_blend: format!("{:?}", draw.material.blend),
                            material_depth: format!("{:?}", draw.material.depth),
                            material_cull: format!("{:?}", draw.material.cull),
                        }
                    })
                })
        })
        .collect()
    }

    #[cfg(feature = "agent")]
    pub fn capture_map_sprite(
        &self,
        main: &radiance::scene::MainDrawOwners,
        frustum: &radiance::scene::Frustum,
        eye: [f32; 3],
        appends: Option<bool>,
    ) -> agent_server::protocol::ShushanMapSprite {
        let origin = self.entity.transform().borrow().position();
        let origin = [origin.x, origin.y, origin.z];
        let live_particles = self.particles.len();
        let distance = (appends == Some(false) && live_particles != 0)
            .then(|| super::alpha_queue::SortKey::from_point(0, origin, eye).distance());
        let main_draws = self.capture_main_draws(main);
        agent_server::protocol::ShushanMapSprite {
            origin,
            live_particles,
            visible: self.entity.visible(),
            distance,
            main_transparent_draws: main_draws
                .iter()
                .filter_map(|draw| (draw.bucket == "transparent").then_some(draw.bucket_index))
                .collect(),
            main_draws,
            cull_sample: self.capture_cull_sample(frustum),
        }
    }

    pub fn update(&mut self, dt: f32, right: Vec3, up: Vec3) {
        self.update_emission(dt, right, up, true);
    }

    fn update_emission(&mut self, dt: f32, right: Vec3, up: Vec3, emitting: bool) {
        let dt = dt.clamp(0.0, 0.1);
        for particle in &mut self.particles {
            particle.age += dt;
        }
        self.particles.retain(|p| p.age < p.life);
        if let Some(mut clock) = self.retail_clock {
            if clock.advance(dt) && emitting {
                self.emit(0.0);
                let e = &self.template.emission;
                clock.reschedule(e.interval, e.interval_bias, random_signed(&mut self.seed));
            }
            self.retail_clock = Some(clock);
        } else {
            self.until_burst -= dt;
            while emitting && self.until_burst <= 0.0 {
                self.emit(-self.until_burst);
                let e = &self.template.emission;
                self.until_burst +=
                    (e.interval + random_signed(&mut self.seed) * e.interval_bias).max(0.001);
            }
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
                let position = self
                    .world_origin
                    .map_or(position, |origin| Vec3::sub(&position, &origin));
                let [width, height] = p.size_at(&template.size_keys, t);
                let (rotated_right, rotated_up) = rotate_billboard_axes(right, up, p.angle_at(t));
                let right = Vec3::scalar_mul(0.5 * width, &rotated_right);
                let up = Vec3::scalar_mul(0.5 * height, &rotated_up);
                let [u0, u1, v0, v1] = template.frames[p.frame];
                for (j, (x, y)) in BILLBOARD_CORNERS.into_iter().enumerate() {
                    let index = i * 4 + j;
                    let u = if x { u1 } else { u0 };
                    let v = if y { v0 } else { v1 };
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
        if self.use_live_index_prefix
            && !render
                .as_dyn()
                .set_active_index_count((self.particles.len() * 6) as u32)
        {
            log::warn!("PAL5 PTank probe rejected its live index count");
            self.use_live_index_prefix = false;
        }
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
            let (position, velocity) = match &self.template.shape {
                SpawnShape::Billboard(shape) => sample_spawn(e, *shape, &mut self.seed),
                SpawnShape::Spline(samples) => sample_spline_spawn(e, samples, &mut self.seed),
            };
            let position = transform_vector(&self.mount, position);
            let (start_angle, delta_angle) =
                sample_rotation(self.template.rotation, life, &mut self.seed);
            self.particles.push(Particle {
                position: self
                    .world_origin
                    .map_or(position, |origin| Vec3::add(&origin, &position)),
                velocity: transform_vector(&self.mount, velocity),
                age,
                life,
                frame: random_index(&mut self.seed, self.template.frames.len()),
                start_angle,
                delta_angle,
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
    fn angle_at(&self, t: f32) -> f32 {
        self.start_angle + t.clamp(0.0, 1.0) * self.delta_angle
    }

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

fn sample_spawn(
    emission: &SpriteEmission,
    shape: SpriteEmitterShape,
    seed: &mut u32,
) -> (Vec3, Vec3) {
    let standard_velocity = |seed: &mut u32| {
        let dir = Vec3::normalized(&vec3(biased(
            seed,
            emission.direction,
            emission.direction_bias,
        )));
        let speed = emission.speed + random_signed(seed) * emission.speed_bias;
        Vec3::scalar_mul(speed, &dir)
    };
    match shape {
        SpriteEmitterShape::Standard => {
            let velocity = standard_velocity(seed);
            let position = vec3(biased(seed, [0.0; 3], emission.spawn_half_extents));
            (position, velocity)
        }
        SpriteEmitterShape::Sphere {
            radius,
            radius_gap,
            use_sphere_emission,
        } => {
            // Matches RenderWare RpPrtAdvEmtSphereEmitCB (`Pal5`/`Pal5Q 0x49bb90`):
            // uniform point on unit sphere scaled by `radius + u[0,1] * radius_gap`.
            let theta = random_signed(seed) * std::f32::consts::PI;
            let (sin_theta, cos_theta) = theta.sin_cos();
            let z = random_signed(seed);
            let r_xy = (1.0 - z * z).max(0.0).sqrt();
            let gap_rand = ((random_word(seed) as i32) as f64 / 4_294_967_296.0 + 0.5) as f32;
            let r = radius + gap_rand * radius_gap;
            let position = Vec3::new(r * r_xy * cos_theta, r * r_xy * sin_theta, r * z);
            let velocity = if use_sphere_emission {
                let len_sq =
                    position.x * position.x + position.y * position.y + position.z * position.z;
                let radial = if len_sq > 0.0 {
                    Vec3::normalized(&position)
                } else {
                    Vec3::new_zeros()
                };
                let speed = emission.speed + random_signed(seed) * emission.speed_bias;
                Vec3::scalar_mul(speed, &radial)
            } else {
                standard_velocity(seed)
            };
            (position, velocity)
        }
    }
}

fn sample_spline_spawn(
    emission: &SpriteEmission,
    samples: &[ParticleSplineSample],
    seed: &mut u32,
) -> (Vec3, Vec3) {
    let fraction = ((random_word(seed) as i32) as f64 / 4_294_967_296.0 + 0.5) as f32;
    let sample = samples[((fraction * samples.len() as f32) as usize).min(samples.len() - 1)];
    let position = vec3(biased(seed, sample.position, emission.spawn_half_extents));
    let direction = vec3(biased(seed, sample.direction, emission.direction_bias));
    let squared = Vec3::dot(&direction, &direction);
    let speed = emission.speed + random_signed(seed) * emission.speed_bias;
    let velocity = if squared > 0.0 {
        Vec3::scalar_mul(speed / squared.sqrt(), &direction)
    } else {
        Vec3::new_zeros()
    };
    (position, velocity)
}

fn sample_rotation(rotation: SpriteRotation, life: f32, seed: &mut u32) -> (f32, f32) {
    if !rotation.is_dynamic() {
        return (rotation.start, 0.0);
    }
    let sample_bias = |bias: f32, seed: &mut u32| {
        // Retail truncates `bias * 100.0f` to i32 and computes `rand() % steps`;
        // with non-negative `rand()`, x86 `idiv` yields a remainder in `0..|steps|`.
        let steps = (bias * 100.0) as i32;
        if steps != 0 {
            random_index(seed, steps.unsigned_abs() as usize) as f32 * 0.01
        } else {
            0.0
        }
    };
    let r_start = sample_bias(rotation.start_bias, seed);
    let r_end = sample_bias(rotation.end_bias, seed);
    let start_angle = rotation.start + r_start;
    // Retail post-emit callback (`Pal5Q 0x65ece0`, `Pal5 0x65e09d`) writes
    // `delta2dRotate = ((end + r_end) - start) / endTime` (subtracting prop.start,
    // not start_angle), then RW UpdateCB evaluates `start2dRotate + t * delta2dRotate`.
    let delta_angle = ((rotation.end + r_end) - rotation.start) / life;
    (start_angle, delta_angle)
}

fn rotate_billboard_axes(right: Vec3, up: Vec3, angle: f32) -> (Vec3, Vec3) {
    // Matches RenderWare RpPTank (`Pal5Q 0x427eb6..0x427f3f`, `0x429dd5..0x429e4e`):
    // `rotated_right = cos * screen_right - sin * screen_up`,
    // `rotated_up    = sin * screen_right + cos * screen_up`.
    let (sin, cos) = angle.sin_cos();
    let rotated_right = Vec3::sub(&Vec3::scalar_mul(cos, &right), &Vec3::scalar_mul(sin, &up));
    let rotated_up = Vec3::add(&Vec3::scalar_mul(sin, &right), &Vec3::scalar_mul(cos, &up));
    (rotated_right, rotated_up)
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
    fn retail_burst_clock_restarts_from_the_current_tick_after_overdue_or_negative_delay() {
        let mut clock = RetailBurstClock::default();
        assert!(clock.advance(0.25));
        clock.reschedule(0.0625, 0.125, -1.0);
        assert_eq!(clock.deadline, 0.1875);
        assert!(clock.advance(0.125));
        clock.reschedule(0.0625, 0.125, 0.5);
        assert_eq!(clock.deadline, 0.5);
        assert!(!clock.advance(0.0625));
        assert!(clock.advance(0.0625));
    }

    #[cfg(vulkan)]
    #[test]
    #[ignore = "requires Vulkan"]
    fn recovery_billboard_back_cull_keeps_the_rasterized_quad() {
        use radiance::{rendering::HeadlessSceneRenderer, scene::CoreScene};

        let mut renderer = HeadlessSceneRenderer::try_new(64, 64).unwrap();
        let factory = renderer.factory();
        let scene = CoreScene::create();
        scene.camera_mut().set_aspect(1.);
        scene.camera_mut().set_orthographic(2.);
        scene.camera_mut().set_clip_planes(0.1, 10.);
        let texture = TextureStore::get_or_update_straight("pal5 recovery winding test", || {
            Some(image::RgbaImage::from_pixel(1, 1, image::Rgba([255; 4])))
        });
        let material = MaterialDef::builder(&crate::programs::PAL4_EFFECT_PROGRAM)
            .textures(vec![texture])
            .blend(BlendMode::Additive)
            .cull(CullMode::None)
            .build();
        let (right, up) =
            rotate_billboard_axes(Vec3::new(0.5, 0., 0.), Vec3::new(0., 0.3, 0.), 0.37);
        let mut render = |style: SpriteDrawStyle, material: &MaterialDef| {
            let mut vertices =
                VertexBuffer::new(crate::programs::PAL4_EFFECT_PROGRAM.vertex_components, 4);
            for (i, (x, y)) in BILLBOARD_CORNERS.into_iter().enumerate() {
                let position = Vec3::add(
                    &Vec3::scalar_mul(if x { 1. } else { -1. }, &right),
                    &Vec3::scalar_mul(if y { 1. } else { -1. }, &up),
                );
                vertices.set_component(i, VertexComponents::POSITION, |out: &mut Vec3| {
                    *out = Vec3::new(position.x, position.y, -2.)
                });
                vertices.set_component(i, VertexComponents::DIFFUSE_ARGB, |out: &mut u32| {
                    *out = 0xff20_6020;
                });
            }
            let object = factory.create_render_object(
                vertices,
                style.quad_indices().to_vec(),
                material,
                false,
            );
            let entity = CoreEntity::create("particle winding".into(), true);
            entity.set_rendering_component(Some(
                factory.create_rendering_component(vec![object]).into(),
            ));
            scene.add_entity(entity.clone());
            let pixels = renderer.render_scene_rgba(&scene, [0., 0., 0., 1.]);
            scene.remove_entity(&entity);
            pixels
        };
        let stock = render(
            SpriteDrawStyle::Stock(None),
            &material.clone().with_depth(DepthMode::TestOnlyLessEqual),
        );
        let recovery = SpriteDrawStyle::RetailPtank;
        let culled = render(recovery, &recovery.material_override(&material).unwrap());
        assert!(stock[(32 * 64 + 32) * 4 + 1] > 0);
        assert!(culled == stock, "back culling changed the visible quad");
    }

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
            start_angle: 0.0,
            delta_angle: 0.0,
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

    #[test]
    fn negative_mount_particle_uses_root_offset_with_identity_emission_basis() {
        // Mirrors shipped PAL5/PAL5Q negative-mount props such as r13170 / r2705
        // (mount = 0xffffffff, kind = 2) placed with parent rotation, scale, and offset.
        let model = CoreEntity::create("EX_bangding.dff".into(), true);
        model
            .transform()
            .borrow_mut()
            .scale_local(&Vec3::new(2.0, 2.0, 2.0))
            .rotate_axis_angle_local(&Vec3::UP, std::f32::consts::FRAC_PI_2)
            .set_position(&Vec3::new(100.0, 20.0, 300.0));
        model.update_world_transform(&radiance::math::Transform::new());

        let attachment = RoleAttachment {
            mount: u32::MAX,
            resource_id: 3321,
            animation_id: 0,
            kind: 2,
            offset: [10.0, 5.0, 0.0],
        };
        let (origin, basis) = resolve_attachment_transform(&model, &attachment).unwrap();
        let expected_origin =
            Vec3::crossed_mat(&Vec3::new(10.0, 5.0, 0.0), model.world_transform().matrix());
        assert!((origin.x - expected_origin.x).abs() < 1e-4);
        assert!((origin.y - expected_origin.y).abs() < 1e-4);
        assert!((origin.z - expected_origin.z).abs() < 1e-4);

        let identity = Mat44::new_identity();
        for r in 0..4 {
            for c in 0..4 {
                assert!((basis[r][c] - identity[r][c]).abs() < 1e-6);
            }
        }
    }

    #[test]
    fn socket_mount_particle_inherits_socket_matrix_and_rejects_invalid_mounts() {
        let model = CoreEntity::create("carrier.dff".into(), true);
        model
            .transform()
            .borrow_mut()
            .rotate_axis_angle_local(&Vec3::UP, std::f32::consts::FRAC_PI_2)
            .set_position(&Vec3::new(10.0, 0.0, 20.0));
        let socket = CoreEntity::create("[@1]Box01".into(), true);
        socket.add_tag("[@1]Box01");
        socket.add_tag(&format!("{DFF_ATOMIC_TAG}0:0"));
        socket
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(4.0, 3.0, 0.0));
        model.attach(socket.clone());
        model.update_world_transform(&radiance::math::Transform::new());

        let attachment = RoleAttachment {
            mount: u32::from(b'1'),
            resource_id: 3321,
            animation_id: 0,
            kind: 2,
            offset: [1.0, 2.0, 0.0],
        };
        let (origin, basis) = resolve_attachment_transform(&model, &attachment).unwrap();
        let socket_world = *socket.world_transform().matrix();
        let expected_origin = Vec3::crossed_mat(&Vec3::new(1.0, 2.0, 0.0), &socket_world);
        assert!((origin.x - expected_origin.x).abs() < 1e-4);
        assert!((origin.y - expected_origin.y).abs() < 1e-4);
        assert!((origin.z - expected_origin.z).abs() < 1e-4);
        for r in 0..4 {
            for c in 0..4 {
                assert!((basis[r][c] - socket_world[r][c]).abs() < 1e-6);
            }
        }

        let out_of_range = RoleAttachment {
            mount: 300,
            ..attachment
        };
        assert!(resolve_attachment_transform(&model, &out_of_range).is_none());

        let non_particle = RoleAttachment {
            kind: 1,
            mount: u32::MAX,
            ..attachment
        };
        assert!(resolve_attachment_transform(&model, &non_particle).is_none());
    }

    #[test]
    fn sprite_template_maps_retail_rw_blend_modes() {
        let mut png = Vec::new();
        image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
            1,
            1,
            image::Rgba([255, 255, 255, 255]),
        ))
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .unwrap();

        let make_template = |blend: [u32; 2]| {
            SpriteTemplate::new(
                SpriteEmission {
                    spawn_half_extents: [0.0; 3],
                    batch_size: 4,
                    burst_count: 1,
                    burst_count_bias: 0,
                    interval: 0.5,
                    interval_bias: 0.0,
                    lifetime: 1.0,
                    lifetime_bias: 0.0,
                    speed: 0.0,
                    speed_bias: 0.0,
                    direction: [0.0, 1.0, 0.0],
                    direction_bias: [0.0; 3],
                    acceleration: [0.0; 3],
                },
                SpriteEmitterShape::Standard,
                SpriteAppearance {
                    start_size: [10.0, 10.0],
                    end_size: [10.0, 10.0],
                    start_size_bias: [0.0, 0.0],
                    end_size_bias: [0.0, 0.0],
                    colors: vec![
                        (0.0, [255, 255, 255, 0]),
                        (0.5, [255, 255, 255, 255]),
                        (1.0, [255, 255, 255, 0]),
                    ],
                    blend,
                },
                Vec::new(),
                vec![[0.0, 1.0, 0.0, 1.0]],
                SpriteRotation::default(),
                format!("test/sprite_blend_{}_{}", blend[0], blend[1]),
                &png,
                SpriteCadence::CatchUp,
            )
        };

        let additive_tb = make_template([5, 2]).expect("Particle.tb [5, 2] should be supported");
        assert_eq!(
            additive_tb.material.program(),
            &crate::programs::PAL4_EFFECT_PROGRAM
        );
        assert_eq!(additive_tb.material.blend(), BlendMode::Additive);

        let additive_dff = make_template([2, 2]).expect("DFF [2, 2] should remain supported");
        assert_eq!(additive_dff.material.blend(), BlendMode::Additive);

        let alpha = make_template([5, 6]).expect("[5, 6] should remain supported");
        assert_eq!(alpha.material.blend(), BlendMode::AlphaBlend);

        assert!(make_template([2, 6]).is_none());
    }

    #[test]
    fn sprite_rotation_matches_retail_emit_update_and_ptank_sign() {
        // Static gate: equal start/end and equal biases keep constant `start` and ignore bias.
        let mut seed = 12345;
        let static_rot = SpriteRotation {
            start: 1.25,
            start_bias: 0.5,
            end: 1.25,
            end_bias: 0.5,
        };
        assert_eq!(sample_rotation(static_rot, 2.0, &mut seed), (1.25, 0.0));

        // Dynamic path with zero biases: exact `delta_angle = (end - start) / life`,
        // evaluated as `start_angle + t * delta_angle` where `t = (age / life).clamp(0, 1)`.
        let dyn_rot = SpriteRotation {
            start: 0.5,
            start_bias: 0.0,
            end: 2.5,
            end_bias: 0.0,
        };
        let (start_angle, delta_angle) = sample_rotation(dyn_rot, 2.0, &mut seed);
        assert!((start_angle - 0.5).abs() < 1e-6);
        assert!((delta_angle - 1.0).abs() < 1e-6);
        let particle = Particle {
            position: Vec3::new_zeros(),
            velocity: Vec3::new_zeros(),
            age: 0.0,
            life: 2.0,
            frame: 0,
            start_angle,
            delta_angle,
            start_size: [1.0; 2],
            intermediate_sizes: Vec::new(),
            end_size: [1.0; 2],
        };
        assert!((particle.angle_at(0.0) - 0.5).abs() < 1e-6);
        assert!((particle.angle_at(0.5) - 1.0).abs() < 1e-6);
        assert!((particle.angle_at(1.0) - 1.5).abs() < 1e-6);
        assert!((particle.angle_at(1.5) - 1.5).abs() < 1e-6);

        // Negative biases still produce non-negative remainders in `[0, |bias|)`
        // and `delta_angle` subtracts `prop.start`, not `start_angle`.
        let neg_bias_rot = SpriteRotation {
            start: 0.0,
            start_bias: -0.5,
            end: 1.0,
            end_bias: -0.25,
        };
        for s in 1..20u32 {
            let mut st = s;
            let (sa, da) = sample_rotation(neg_bias_rot, 0.5, &mut st);
            assert!((0.0..0.5).contains(&sa), "start_angle={sa}");
            assert!((2.0..2.5).contains(&da), "delta_angle={da}");
        }

        // RenderWare RpPTank billboard sign: +pi/2 rotates screen-right to -screen-up
        // and screen-up to +screen-right.
        let (rr, ru) = rotate_billboard_axes(
            Vec3::new(1.0, 0.0, 0.0),
            Vec3::new(0.0, 1.0, 0.0),
            std::f32::consts::FRAC_PI_2,
        );
        assert!(rr.x.abs() < 1e-6 && (rr.y + 1.0).abs() < 1e-6 && rr.z.abs() < 1e-6);
        assert!((ru.x - 1.0).abs() < 1e-6 && ru.y.abs() < 1e-6 && ru.z.abs() < 1e-6);
    }

    #[test]
    fn spline_spawn_pairs_position_and_direction_using_the_retail_random_index() {
        let emission = SpriteEmission {
            spawn_half_extents: [0.0; 3],
            batch_size: 4,
            burst_count: 1,
            burst_count_bias: 0,
            interval: 0.1,
            interval_bias: 0.0,
            lifetime: 1.0,
            lifetime_bias: 0.0,
            speed: 10.0,
            speed_bias: 0.0,
            direction: [0.0, 0.0, 1.0],
            direction_bias: [0.0; 3],
            acceleration: [0.0; 3],
        };
        let samples = [
            ParticleSplineSample {
                position: [1.0, 2.0, 3.0],
                direction: [1.0, 0.0, 0.0],
            },
            ParticleSplineSample {
                position: [4.0, 5.0, 6.0],
                direction: [0.0, 1.0, 0.0],
            },
        ];
        let (position, velocity) = sample_spline_spawn(&emission, &samples, &mut 0);
        assert_eq!([position.x, position.y, position.z], [4.0, 5.0, 6.0]);
        assert_eq!([velocity.x, velocity.y, velocity.z], [0.0, 10.0, 0.0]);
        let (position, velocity) = sample_spline_spawn(&emission, &samples, &mut 8);
        assert_eq!([position.x, position.y, position.z], [1.0, 2.0, 3.0]);
        assert_eq!([velocity.x, velocity.y, velocity.z], [10.0, 0.0, 0.0]);
    }

    #[test]
    fn sphere_emitter_matches_retail_shell_and_radial_velocity() {
        let emission = SpriteEmission {
            spawn_half_extents: [99.0; 3],
            batch_size: 4,
            burst_count: 1,
            burst_count_bias: 0,
            interval: 0.5,
            interval_bias: 0.0,
            lifetime: 1.0,
            lifetime_bias: 0.0,
            speed: 10.0,
            speed_bias: 2.0,
            direction: [0.0, 1.0, 0.0],
            direction_bias: [0.0; 3],
            acceleration: [0.0; 3],
        };

        // use_sphere_emission = true: spawn on [8.0, 9.0] shell with outward radial velocity.
        let radial_shape = SpriteEmitterShape::Sphere {
            radius: 8.0,
            radius_gap: 1.0,
            use_sphere_emission: true,
        };
        let mut seed = 42;
        for _ in 0..32 {
            let (pos, vel) = sample_spawn(&emission, radial_shape, &mut seed);
            let r = (pos.x * pos.x + pos.y * pos.y + pos.z * pos.z).sqrt();
            let v = (vel.x * vel.x + vel.y * vel.y + vel.z * vel.z).sqrt();
            assert!((8.0 - 1e-4..=9.0 + 1e-4).contains(&r), "radius={r}");
            assert!((8.0 - 1e-4..=12.0 + 1e-4).contains(&v), "speed={v}");
            let dot = (pos.x * vel.x + pos.y * vel.y + pos.z * vel.z) / (r * v);
            assert!((dot - 1.0).abs() < 1e-5, "radial alignment dot={dot}");
        }

        // use_sphere_emission = false: spawn on sphere shell, keep standard direction velocity.
        let dir_shape = SpriteEmitterShape::Sphere {
            radius: 5.0,
            radius_gap: 2.0,
            use_sphere_emission: false,
        };
        let (pos, vel) = sample_spawn(&emission, dir_shape, &mut seed);
        let r = (pos.x * pos.x + pos.y * pos.y + pos.z * pos.z).sqrt();
        assert!((5.0 - 1e-4..=7.0 + 1e-4).contains(&r), "radius={r}");
        assert!(vel.x.abs() < 1e-6 && vel.z.abs() < 1e-6 && vel.y >= 8.0 - 1e-4);

        // Zero radius + zero gap with radial emission must not produce NaN.
        let degenerate = SpriteEmitterShape::Sphere {
            radius: 0.0,
            radius_gap: 0.0,
            use_sphere_emission: true,
        };
        let (pos, vel) = sample_spawn(&emission, degenerate, &mut seed);
        assert!(pos.x == 0.0 && pos.y == 0.0 && pos.z == 0.0);
        assert!(vel.x == 0.0 && vel.y == 0.0 && vel.z == 0.0);
    }
}
