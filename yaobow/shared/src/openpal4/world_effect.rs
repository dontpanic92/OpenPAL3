use std::{
    cell::{Cell, RefCell, RefMut},
    rc::{Rc, Weak},
    sync::Arc,
};

use anyhow::{Context, bail};
use common::store_ext::StoreExt2;
use crosscom::ComRc;
use fileformats::{
    pal4::gob::{
        GobEffectProperty as Effect, GobEntry, GobFixedProperty as Fixed, GobObjectType,
        GobProperty,
    },
    utils::Pal4Node,
};
use radiance::{
    comdef::{IEntity, IEntityExt, IScene},
    math::{Mat44, Transform, Vec3},
    rendering::{
        BlendMode, ComponentFactory, CullMode, DepthMode, MaterialDef, MaterialParams, TextureDef,
        TextureStore, VertexBuffer, VertexComponents,
    },
    scene::CoreEntity,
};

use super::{
    asset_loader::AssetLoader,
    combat::eft_player::{
        CYLINDER_PASS, FINAL_PASS, PARTICLE_PASS, effect_within_clip, fade_eft_alpha_byte,
        register_eft_draws,
    },
    effect_cache::{ReleasedEffectObject, ReleasedEffectRoot, ReleasedEffectRoots},
    effect_cylinder::CylinderDefinition,
    effect_dust_tasks::{DustTaskObjects, DustTaskPlan, DustTaskRuntime},
    effect_particles::{ParticleDefinition, ParticleRuntime},
    effect_tasks::{
        EffectTaskObjects, EffectTaskPlan, EffectTaskRuntime, child, integer, number, property,
        text,
    },
    object_component::Pal4ObjectComponent,
    scene::{FieldEffects, object_component},
    vm_context::Pal4VmContext,
};

const FADE_TIME: f32 = 0.8;

pub(super) const GOB_EFFECT_LOCAL_OFFSET: Vec3 = Vec3 {
    x: 0.0,
    y: 1.0,
    z: 1.0,
};

pub(super) fn gob_effect_frame(owner: &ComRc<IEntity>) -> Mat44 {
    *owner
        .transform()
        .borrow()
        .clone()
        .translate_local(&GOB_EFFECT_LOCAL_OFFSET)
        .matrix()
}

fn drain_frame(remaining: &mut f32, delta: f32) -> bool {
    // The manager polls the stored countdown before subtracting this frame.
    if *remaining <= 0. {
        return false;
    }
    *remaining -= delta;
    true
}

struct Strip {
    position: Vec3,
    scale: Vec3,
    rotation: f32,
    vertices: VertexBuffer,
    material: MaterialDef,
    color: [u8; 4],
}

struct Definition {
    plan: EffectTaskPlan,
    strips: [Strip; 2],
    trail_count: usize,
}

fn material(texture: Arc<TextureDef>) -> Option<MaterialDef> {
    #[cfg(vita)]
    {
        let _ = texture;
        None
    }
    #[cfg(not(vita))]
    {
        Some(
            MaterialDef::builder(&crate::programs::PAL4_EFFECT_PROGRAM)
                .debug_name("PAL4 H_168")
                .textures_with_samplers(
                    vec![texture],
                    vec![super::effect_particles::EFT_TEXTURE_SAMPLER],
                )
                .params(MaterialParams {
                    alpha_ref: -1.,
                    fog_exempt: true,
                    render_last: true,
                    ..Default::default()
                })
                .blend(BlendMode::Additive)
                .depth(DepthMode::TestOnly)
                .cull(CullMode::None)
                .build(),
        )
    }
}

fn strip_shape(node: &Pal4Node) -> Option<(Vec3, Vec3, f32, f32, f32)> {
    const KEYS: &[&str] = &[
        "Attr_Auto_AlphaBlend",
        "Attr_Center",
        "Attr_Class_Name",
        "Attr_Label",
        "Attr_Render_Last",
        "Attr_Strip_Cullmode",
        "Attr_Strip_Cylinder_BRadius",
        "Attr_Strip_Cylinder_Border_Numb",
        "Attr_Strip_Cylinder_Creator",
        "Attr_Strip_Cylinder_Loop_Numb",
        "Attr_Strip_Cylinder_TRadius",
        "Attr_Strip_FlipUV",
        "Attr_Strip_Height",
        "Attr_Strip_Position_x",
        "Attr_Strip_Position_y",
        "Attr_Strip_Position_z",
        "Attr_Strip_RS",
        "Attr_Strip_Rotate_x",
        "Attr_Strip_Rotate_y",
        "Attr_Strip_Rotate_z",
        "Attr_Strip_Scale_x",
        "Attr_Strip_Scale_y",
        "Attr_Strip_Scale_z",
        "Attr_Strip_Straight_Creator",
        "Attr_Strip_Straight_Face_Numb",
        "Attr_Strip_Straight_Seq_Fps",
        "Attr_Strip_Straight_Seq_Height",
        "Attr_Strip_Straight_Seq_Width",
        "Attr_Strip_Straight_Sequence",
        "Attr_Strip_Texture",
        "Attr_Strip_Vertex_Col_Alpha",
        "Attr_Strip_Vertex_Col_Blue",
        "Attr_Strip_Vertex_Col_Green",
        "Attr_Strip_Vertex_Col_Red",
        "Attr_Strip_Wdith",
    ];
    if !node.children.is_empty()
        || node.properties.len() != KEYS.len()
        || KEYS.iter().any(|key| property(node, key).is_none())
    {
        return None;
    }
    for (name, value) in [
        ("Attr_Auto_AlphaBlend", 1),
        ("Attr_Center", 1),
        ("Attr_Render_Last", 1),
        ("Attr_Strip_Cullmode", 0),
        ("Attr_Strip_Cylinder_Creator", 0),
        ("Attr_Strip_FlipUV", 0),
        ("Attr_Strip_RS", 1),
        ("Attr_Strip_Straight_Creator", 1),
        ("Attr_Strip_Straight_Face_Numb", 1),
        ("Attr_Strip_Straight_Sequence", 0),
    ] {
        if integer(node, name)? != value {
            return None;
        }
    }
    for key in [
        "Attr_Strip_Cylinder_BRadius",
        "Attr_Strip_Cylinder_TRadius",
        "Attr_Strip_Straight_Seq_Fps",
        "Attr_Strip_Straight_Seq_Height",
        "Attr_Strip_Straight_Seq_Width",
    ] {
        number(node, key)?;
    }
    for key in [
        "Attr_Strip_Cylinder_Border_Numb",
        "Attr_Strip_Cylinder_Loop_Numb",
    ] {
        integer(node, key)?;
    }
    if number(node, "Attr_Strip_Rotate_x")? != 0. || number(node, "Attr_Strip_Rotate_y")? != 0. {
        return None;
    }
    let position = Vec3::new(
        number(node, "Attr_Strip_Position_x")?,
        number(node, "Attr_Strip_Position_y")?,
        number(node, "Attr_Strip_Position_z")?,
    );
    let scale = Vec3::new(
        number(node, "Attr_Strip_Scale_x")?,
        number(node, "Attr_Strip_Scale_y")?,
        number(node, "Attr_Strip_Scale_z")?,
    );
    let rotation = number(node, "Attr_Strip_Rotate_z")?;
    let width = number(node, "Attr_Strip_Wdith")?;
    let height = number(node, "Attr_Strip_Height")?;
    if scale.x <= 0. || scale.x != scale.y || scale.z <= 0. || width <= 0. || height <= 0. {
        return None;
    }
    Some((position, scale, rotation, width, height))
}

fn vertices(width: f32, height: f32, color: [u8; 4]) -> VertexBuffer {
    let mut buffer = VertexBuffer::new(
        VertexComponents::POSITION | VertexComponents::DIFFUSE_ARGB | VertexComponents::TEXCOORD,
        4,
    );
    for (index, (x, y, u, v)) in [
        (-width * 0.5, height * 0.5, 0., 0.),
        (-width * 0.5, -height * 0.5, 0., 1.),
        (width * 0.5, height * 0.5, 1., 0.),
        (width * 0.5, -height * 0.5, 1., 1.),
    ]
    .into_iter()
    .enumerate()
    {
        buffer.set_component(index, VertexComponents::POSITION, |value: &mut Vec3| {
            *value = Vec3::new(x, y, 0.)
        });
        buffer.set_component(
            index,
            VertexComponents::TEXCOORD,
            |value: &mut radiance::math::Vec2| *value = radiance::math::Vec2::new(u, v),
        );
    }
    set_vertex_color(&mut buffer, color);
    buffer
}

fn set_vertex_color(vertices: &mut VertexBuffer, [r, g, b, a]: [u8; 4]) {
    let argb = u32::from_be_bytes([a, r, g, b]);
    for index in 0..vertices.count() {
        vertices.set_component(index, VertexComponents::DIFFUSE_ARGB, |value: &mut u32| {
            *value = argb
        });
    }
}

fn metadata(entry: &GobEntry, kind: u32) -> bool {
    let int = |key| {
        entry
            .get_property(key)
            .or_else(|| entry.get_parameter(key))
            .and_then(GobProperty::value_i32)
    };
    kind == GobObjectType::EFFECT
        && entry.flags == [0, 0, 0]
        && entry
            .position
            .iter()
            .chain(&entry.rotation)
            .all(|value| value.is_finite())
        && entry
            .get_parameter(Effect::NAME)
            .and_then(GobProperty::value_string)
            == Some("H_168")
        && int(Effect::TIMES) == Some(-1)
        && int(Effect::SAVER) == Some(0)
        && int(Effect::DISTANCE_CLIP) == Some(0)
        && int(Fixed::STORE) == Some(1)
        && int(Fixed::HIDE) == Some(0)
        && int(Fixed::CLIP) == Some(0)
        && int(Fixed::CAMERA_COLLIDE) == Some(0)
}

impl Definition {
    fn load(loader: &AssetLoader) -> anyhow::Result<Self> {
        let file = loader.acquire_field_effect_script("H_168")?;
        Self::from_root(&file.root, |path| {
            let image = image::load_from_memory(&loader.vfs().read_to_end(path)?)
                .with_context(|| format!("decode effect texture {}", path.display()))?
                .to_rgba8();
            Ok(TextureStore::get_or_update_straight(
                &path.to_string_lossy(),
                || Some(image),
            ))
        })
    }

    fn from_root(
        root: &Pal4Node,
        mut texture: impl FnMut(&std::path::Path) -> anyhow::Result<Arc<TextureDef>>,
    ) -> anyhow::Result<Self> {
        let plan = EffectTaskPlan::from_root(root).context("unsupported H_168 task graph")?;
        if root.properties.len() != 1 || integer(root, "DistanceClip") != Some(0) {
            bail!("unsupported H_168 effect properties");
        }
        let trail_count = plan
            .planar_trail_count()
            .context("nonplanar strip rotation")?;
        let definitions = child(root, "OxnList").unwrap();
        let mut strips = Vec::new();
        for binding in &plan.objects {
            let node = &definitions.children[binding.definition_index];
            let (position, scale, rotation, width, height) =
                strip_shape(node).context("unsupported effect strip")?;
            let filename = text(node, "Attr_Strip_Texture").context("missing strip texture")?;
            let relative = filename.replace('\\', "/");
            if relative
                .split('/')
                .any(|part| part.is_empty() || part == "." || part == ".." || part.contains(':'))
            {
                bail!("invalid strip texture path");
            }
            let path = std::path::Path::new("/gamedata/effect/tex")
                .join(relative)
                .with_extension("dds");
            let material = material(texture(&path)?).context("unsupported effect renderer")?;
            strips.push(Strip {
                position,
                scale,
                rotation,
                vertices: vertices(width, height, binding.initial_color),
                material,
                color: binding.initial_color,
            });
        }
        Ok(Self {
            plan,
            strips: strips.try_into().ok().unwrap(),
            trail_count,
        })
    }
}

struct Primitive {
    entity: ComRc<IEntity>,
    color: [u8; 4],
}

fn register_draw(entity: &ComRc<IEntity>, pass: u8, sequence: &Cell<u64>) {
    if let Some(rendering) = entity.get_rendering_component() {
        register_eft_draws(&rendering, pass, 0..1, sequence);
    }
}

impl Primitive {
    fn new(
        name: String,
        strip: &Strip,
        factory: &Rc<dyn ComponentFactory>,
    ) -> anyhow::Result<Self> {
        let object = factory
            .try_create_render_object(
                strip.vertices.clone(),
                vec![0, 1, 2, 1, 3, 2],
                &strip.material,
                true,
            )
            .map_err(|error| anyhow::anyhow!("create {name} mesh: {error}"))?;
        let entity = CoreEntity::create(name, false);
        let rendering = factory.create_rendering_component(vec![object]);
        entity.set_rendering_component(Some(Rc::new(rendering)));
        Ok(Self {
            entity,
            color: strip.color,
        })
    }

    fn color(&mut self, color: [u8; 4]) {
        if self.color != color {
            self.entity
                .get_rendering_component()
                .unwrap()
                .render_objects()[0]
                .as_dyn()
                .update_vertices(&|mut vertices| set_vertex_color(&mut vertices, color));
            self.color = color;
        }
    }

    fn pose(&self, frame: Mat44) {
        self.entity.transform().borrow_mut().set_matrix(frame);
    }

    fn show(&self, visible: bool) {
        self.entity.set_visible(visible);
        self.entity.set_enabled(visible);
    }
}

struct StripObjects {
    definition: Rc<Definition>,
    sources: [Primitive; 2],
    rotation: [f32; 2],
    owner: Mat44,
}

impl StripObjects {
    fn frame(&self, index: usize) -> Mat44 {
        let strip = &self.definition.strips[index];
        let mut local = Transform::new();
        local
            .scale_local(&strip.scale)
            .rotate_axis_angle_local(&Vec3::BACK, self.rotation[index].to_radians())
            .set_position(&strip.position);
        Mat44::multiplied(&self.owner, local.matrix())
    }

    fn attach(&mut self, owner: Mat44) {
        self.owner = owner;
        for (index, source) in self.sources.iter().enumerate() {
            source.pose(self.frame(index));
        }
    }
}

impl EffectTaskObjects for StripObjects {
    fn show(&mut self, object: usize) {
        self.sources[object].show(true);
    }
    fn rotate(&mut self, object: usize, delta: [f32; 3]) {
        self.rotation[object] += delta[2];
        self.sources[object].pose(self.frame(object));
    }
    fn color(&self, object: usize) -> [u8; 4] {
        self.sources[object].color
    }
    fn set_color(&mut self, object: usize, mut color: [u8; 4]) {
        color[3] = color[3].min(254);
        self.sources[object].color(color);
    }
    fn world_frame(&self, object: usize) -> Mat44 {
        self.frame(object)
    }
}

struct Instance {
    objects: StripObjects,
    tasks: EffectTaskRuntime,
    ghosts: Vec<Primitive>,
    fade: Option<([f32; 2], f32)>,
}

impl Instance {
    fn new(
        definition: Rc<Definition>,
        factory: &Rc<dyn ComponentFactory>,
        scene: &ComRc<IScene>,
        name: &str,
    ) -> anyhow::Result<Self> {
        let source = |index: usize| {
            Primitive::new(
                format!("{name}:source{index}"),
                &definition.strips[index],
                factory,
            )
        };
        let sources = [source(0)?, source(1)?];
        let ghosts = (0..definition.trail_count)
            .map(|index| {
                Primitive::new(
                    format!("{name}:trail{index}"),
                    &definition.strips[0],
                    factory,
                )
            })
            .collect::<anyhow::Result<Vec<_>>>()?;
        for primitive in sources.iter().chain(&ghosts) {
            scene.add_entity(primitive.entity.clone());
        }
        Ok(Self {
            tasks: EffectTaskRuntime::new(definition.plan.clone()),
            objects: StripObjects {
                rotation: std::array::from_fn(|index| definition.strips[index].rotation),
                definition,
                sources,
                owner: Mat44::new_identity(),
            },
            ghosts,
            fade: None,
        })
    }

    fn restart(&mut self, owner: Mat44) {
        self.hide();
        self.fade = None;
        self.tasks = EffectTaskRuntime::new(self.objects.definition.plan.clone());
        for index in 0..2 {
            self.objects.rotation[index] = self.objects.definition.strips[index].rotation;
            self.objects.sources[index].color(self.objects.definition.strips[index].color);
        }
        self.objects.attach(owner);
    }

    fn hide(&self) {
        for primitive in self.objects.sources.iter().chain(&self.ghosts) {
            primitive.show(false);
        }
    }

    fn advance(&mut self, delta: f32, owner: Mat44, sequence: Option<&Cell<u64>>, seed: &mut u32) {
        self.objects.attach(owner);
        let started = self.tasks.started();
        self.tasks.advance(delta, &mut self.objects, seed);
        if !started
            && self.tasks.started()
            && let Some(sequence) = sequence
        {
            for ghost in &self.ghosts {
                register_draw(&ghost.entity, FINAL_PASS, sequence);
            }
        }
        let samples = self.tasks.trails();
        for ghost in &self.ghosts[..self.ghosts.len() - samples.len()] {
            ghost.show(false);
        }
        for sample in samples {
            let ghost = &mut self.ghosts[sample.slot];
            ghost.pose(sample.frame);
            ghost.color(sample.color);
            ghost.show(sample.color[3] != 0);
        }
    }

    fn detach(&mut self, owner: Mat44) {
        self.objects.attach(owner);
        self.tasks.stop();
        for ghost in &self.ghosts {
            ghost.show(false);
        }
        self.fade = Some((
            std::array::from_fn(|index| {
                f32::from(self.objects.sources[index].color[3]) / FADE_TIME
            }),
            FADE_TIME,
        ));
    }

    fn advance_fade(&mut self, delta: f32) {
        let (rates, _) = self.fade.as_ref().unwrap();
        for (source, rate) in self.objects.sources.iter_mut().zip(rates.iter()) {
            let mut color = source.color;
            color[3] = fade_eft_alpha_byte(color[3], *rate, delta);
            source.color(color);
        }
    }
}

fn metadata_h077(entry: &GobEntry, kind: u32) -> bool {
    let int = |key| {
        entry
            .get_property(key)
            .or_else(|| entry.get_parameter(key))
            .and_then(GobProperty::value_i32)
    };
    kind == GobObjectType::EFFECT
        && entry.flags == [0, 0, 0]
        && entry
            .position
            .iter()
            .chain(&entry.rotation)
            .all(|value| value.is_finite())
        && entry
            .get_parameter(Effect::NAME)
            .and_then(GobProperty::value_string)
            == Some("H_077")
        && int(Effect::TIMES) == Some(1)
        && int(Effect::SAVER) == Some(0)
        && int(Effect::DISTANCE_CLIP) == Some(0)
        && int(Fixed::STORE) == Some(0)
        && int(Fixed::HIDE) == Some(0)
        && int(Fixed::CLIP) == Some(0)
        && int(Fixed::CAMERA_COLLIDE) == Some(0)
}

struct DustDefinition {
    plan: DustTaskPlan,
    particles: [ParticleDefinition; 2],
    particle_materials: [MaterialDef; 2],
    cylinder: CylinderDefinition,
    cylinder_material: MaterialDef,
}

impl DustDefinition {
    fn load(loader: &AssetLoader) -> anyhow::Result<Self> {
        let file = loader.acquire_field_effect_script("H_077")?;
        Self::from_root(&file.root, |path| {
            let image = image::load_from_memory(&loader.vfs().read_to_end(path)?)
                .with_context(|| format!("decode effect texture {}", path.display()))?
                .to_rgba8();
            let size = [image.width(), image.height()];
            let texture =
                TextureStore::get_or_update_straight(&path.to_string_lossy(), || Some(image));
            Ok((texture, size))
        })
    }

    fn from_root(
        root: &Pal4Node,
        mut texture: impl FnMut(&std::path::Path) -> anyhow::Result<(Arc<TextureDef>, [u32; 2])>,
    ) -> anyhow::Result<Self> {
        let plan = DustTaskPlan::from_root(root).context("unsupported H_077 task graph")?;
        if !root.properties.is_empty()
            && !(root.properties.len() == 1 && integer(root, "DistanceClip") == Some(0))
        {
            bail!("unsupported H_077 effect properties");
        }
        let definitions = child(root, "OxnList").context("missing H_077 OxnList")?;
        let mut particles = Vec::with_capacity(2);
        let mut particle_materials = Vec::with_capacity(2);
        for binding in &plan.objects[..2] {
            let node = definitions
                .children
                .get(binding.definition_index)
                .context("invalid H_077 particle index")?;
            let definition =
                ParticleDefinition::from_node(node).context("unsupported H_077 particle")?;
            let (tex, _) = texture(&definition.texture_path)?;
            let mat = definition
                .material(tex)
                .context("unsupported effect renderer")?;
            particles.push(definition);
            particle_materials.push(mat);
        }
        let cyl_node = definitions
            .children
            .get(plan.objects[2].definition_index)
            .context("invalid H_077 cylinder index")?;
        let raw_tex =
            text(cyl_node, "Attr_Cylinder_Texture").context("missing cylinder texture")?;
        let relative = raw_tex.replace('\\', "/");
        if relative
            .split('/')
            .any(|part| part.is_empty() || part == "." || part == ".." || part.contains(':'))
        {
            bail!("invalid cylinder texture path");
        }
        let cyl_path = std::path::Path::new("/gamedata/effect/tex")
            .join(relative)
            .with_extension("dds");
        let (cyl_tex, cyl_size) = texture(&cyl_path)?;
        let cylinder = CylinderDefinition::from_node(cyl_node, cyl_size)
            .context("unsupported H_077 cylinder")?;
        let cylinder_material =
            CylinderDefinition::material(cyl_tex).context("unsupported effect renderer")?;
        Ok(Self {
            plan,
            particles: particles.try_into().ok().unwrap(),
            particle_materials: particle_materials.try_into().ok().unwrap(),
            cylinder,
            cylinder_material,
        })
    }
}

struct ParticleSlot {
    entity: ComRc<IEntity>,
    runtime: ParticleRuntime,
}

fn release_particles(roots: &mut ReleasedEffectRoots, key: &str, slots: &mut [ParticleSlot]) {
    let objects = slots
        .iter_mut()
        .map(|slot| ReleasedEffectObject::Particle(slot.runtime.take_released_emission()))
        .collect();
    roots.release_root(key.into(), ReleasedEffectRoot { objects });
}

fn restore_particles(key: &str, root: Option<ReleasedEffectRoot>, slots: &mut [ParticleSlot]) {
    let Some(root) = root else { return };
    if root.objects.len() != slots.len()
        || !root
            .objects
            .iter()
            .all(|obj| matches!(obj, ReleasedEffectObject::Particle(_)))
    {
        log::warn!("EFT {key}: cached objects do not match the field particle slots");
        return;
    }
    for (slot, object) in slots.iter_mut().zip(root.objects) {
        if let ReleasedEffectObject::Particle(emission) = object {
            slot.runtime.restore_released_emission(emission);
        }
    }
}

impl ParticleSlot {
    fn register_draws(slots: &[Self], sequence: &Cell<u64>) {
        for slot in slots {
            register_draw(&slot.entity, PARTICLE_PASS, sequence);
        }
    }

    fn create_entity(
        name: String,
        definition: &ParticleDefinition,
        material: &MaterialDef,
        factory: &Rc<dyn ComponentFactory>,
    ) -> anyhow::Result<ComRc<IEntity>> {
        let max_quads = definition.max_prt.max(1) as usize;
        let vertices = VertexBuffer::new(
            VertexComponents::POSITION
                | VertexComponents::DIFFUSE_ARGB
                | VertexComponents::TEXCOORD,
            max_quads * 4,
        );
        let mut indices = Vec::with_capacity(max_quads * 6);
        for i in 0..max_quads {
            let base = (i * 4) as u32;
            indices.extend([0, 1, 2, 1, 3, 2].map(|offset| base + offset));
        }
        let object = factory
            .try_create_render_object(vertices, indices, material, true)
            .map_err(|error| anyhow::anyhow!("create {name} mesh: {error}"))?;
        let entity = CoreEntity::create(name, false);
        let rendering = factory.create_rendering_component(vec![object]);
        entity.set_rendering_component(Some(Rc::new(rendering)));
        entity.set_visible(false);
        entity.set_enabled(false);
        Ok(entity)
    }

    fn hide_entity(&self) {
        self.entity.set_visible(false);
        self.entity.set_enabled(false);
    }

    fn sync_mesh(&self, camera_right: Vec3, camera_up: Vec3) {
        if !self.runtime.is_visible() || self.runtime.particles().is_empty() {
            self.hide_entity();
            return;
        }
        self.entity
            .transform()
            .borrow_mut()
            .set_matrix(Mat44::new_identity());
        self.entity
            .get_rendering_component()
            .unwrap()
            .render_objects()[0]
            .as_dyn()
            .update_vertices(&|mut vertices| {
                self.runtime
                    .write_billboard_vertices(camera_right, camera_up, &mut vertices);
            });
        self.entity.set_visible(true);
        self.entity.set_enabled(true);
    }
}

struct CylinderSlot {
    entity: ComRc<IEntity>,
    position: Vec3,
    scale: [f32; 3],
    color: [u8; 4],
    visible: bool,
}

impl CylinderSlot {
    fn new(
        name: String,
        definition: &CylinderDefinition,
        material: &MaterialDef,
        factory: &Rc<dyn ComponentFactory>,
    ) -> anyhow::Result<Self> {
        let object = factory
            .try_create_render_object(
                definition.vertices.clone(),
                definition.indices.clone(),
                material,
                true,
            )
            .map_err(|error| anyhow::anyhow!("create {name} mesh: {error}"))?;
        let entity = CoreEntity::create(name, false);
        let rendering = factory.create_rendering_component(vec![object]);
        entity.set_rendering_component(Some(Rc::new(rendering)));
        entity.set_visible(false);
        entity.set_enabled(false);
        Ok(Self {
            entity,
            position: definition.position,
            scale: definition.scale,
            color: definition.color(),
            visible: false,
        })
    }

    fn reset(&mut self, definition: &CylinderDefinition) {
        self.scale = definition.scale;
        self.set_color(definition.color());
        self.show(false);
    }

    fn pose(&self, owner: &Mat44) {
        let mut local = Transform::new();
        local
            .scale_local(&Vec3::new(self.scale[0], self.scale[1], self.scale[2]))
            .set_position(&self.position);
        self.entity
            .transform()
            .borrow_mut()
            .set_matrix(Mat44::multiplied(owner, local.matrix()));
    }

    fn set_color(&mut self, mut color: [u8; 4]) {
        color[3] = color[3].min(254);
        if self.color != color {
            self.entity
                .get_rendering_component()
                .unwrap()
                .render_objects()[0]
                .as_dyn()
                .update_vertices(&|mut vertices| set_vertex_color(&mut vertices, color));
            self.color = color;
        }
    }

    fn show(&mut self, visible: bool) {
        self.visible = visible;
        self.entity.set_visible(visible);
        self.entity.set_enabled(visible);
    }
}

struct DustObjects {
    particles: [ParticleSlot; 2],
    cylinder: CylinderSlot,
    owner: Mat44,
}

impl DustObjects {
    fn attach(&mut self, owner: Mat44) {
        self.owner = owner;
        self.cylinder.pose(&self.owner);
    }
}

impl DustTaskObjects for DustObjects {
    fn show(&mut self, object: usize) {
        match object {
            0 | 1 => self.particles[object].runtime.show(),
            2 => self.cylinder.show(true),
            _ => {}
        }
    }

    fn hide(&mut self, object: usize) {
        match object {
            0 | 1 => {
                self.particles[object].runtime.hide();
                self.particles[object].hide_entity();
            }
            2 => self.cylinder.show(false),
            _ => {}
        }
    }

    fn decrease(&mut self, object: usize, time: f32) {
        if let Some(slot) = self.particles.get_mut(object) {
            slot.runtime.decrease(time);
        }
    }

    fn scale(&self, object: usize) -> [f32; 3] {
        if object == 2 {
            self.cylinder.scale
        } else {
            [1., 1., 1.]
        }
    }

    fn set_scale(&mut self, object: usize, scale: [f32; 3]) {
        if object == 2 {
            self.cylinder.scale = scale;
            self.cylinder.pose(&self.owner);
        }
    }

    fn color(&self, object: usize) -> [u8; 4] {
        if object == 2 {
            self.cylinder.color
        } else {
            [255, 255, 255, 255]
        }
    }

    fn set_color(&mut self, object: usize, color: [u8; 4]) {
        if object == 2 {
            self.cylinder.set_color(color);
        }
    }
}

struct DustInstance {
    definition: Rc<DustDefinition>,
    objects: DustObjects,
    tasks: DustTaskRuntime,
}

impl DustInstance {
    fn new(
        definition: Rc<DustDefinition>,
        factory: &Rc<dyn ComponentFactory>,
        scene: &ComRc<IScene>,
        name: &str,
        random: Rc<super::random::Pal4CrtRandom>,
        reuse_emitters: bool,
    ) -> anyhow::Result<Self> {
        let entities = create_particle_entities(
            name,
            &definition.particles,
            &definition.particle_materials,
            factory,
        )?;
        let cylinder = CylinderSlot::new(
            format!("{name}:cylinder"),
            &definition.cylinder,
            &definition.cylinder_material,
            factory,
        )?;
        let particles = install_particle_slots(
            scene,
            entities,
            &definition.particles,
            &random,
            reuse_emitters,
        );
        scene.add_entity(cylinder.entity.clone());
        Ok(Self {
            tasks: DustTaskRuntime::new(definition.plan.clone()),
            definition,
            objects: DustObjects {
                particles,
                cylinder,
                owner: Mat44::new_identity(),
            },
        })
    }

    fn restart(&mut self, owner: Mat44) {
        self.hide();
        self.tasks = DustTaskRuntime::new(self.definition.plan.clone());
        for slot in &mut self.objects.particles {
            slot.runtime.hide();
            slot.runtime.reset();
        }
        self.objects.cylinder.reset(&self.definition.cylinder);
        self.objects.attach(owner);
    }

    fn hide(&mut self) {
        for slot in &self.objects.particles {
            slot.hide_entity();
        }
        self.objects.cylinder.show(false);
    }

    fn advance_tasks(&mut self, delta: f32, owner: Mat44) {
        self.objects.attach(owner);
        self.tasks.advance(delta, &mut self.objects);
    }

    fn advance_particles(&mut self, delta: f32) {
        for slot in &mut self.objects.particles {
            slot.runtime.update(delta, &self.objects.owner);
        }
    }
}

struct DrainingDust {
    instance: DustInstance,
    remaining: f32,
    alpha_rate: f32,
}

struct DustHost {
    random: Rc<super::random::Pal4CrtRandom>,
    definition: Rc<DustDefinition>,
    factory: Rc<dyn ComponentFactory>,
    active: Option<DustInstance>,
    draining: Vec<DrainingDust>,
    idle: Vec<DustInstance>,
    serial: usize,
}

impl Drop for DustHost {
    fn drop(&mut self) {
        for instance in self.active.iter_mut().chain(&mut self.idle) {
            instance.hide();
        }
        for drain in &mut self.draining {
            drain.instance.hide();
        }
    }
}

impl DustHost {
    fn release(&mut self, mut instance: DustInstance, roots: &RefCell<ReleasedEffectRoots>) {
        release_particles(
            &mut roots.borrow_mut(),
            "H_077",
            &mut instance.objects.particles,
        );
        self.idle.push(instance);
    }

    fn set_active(
        &mut self,
        scene: &ComRc<IScene>,
        owner: &ComRc<IEntity>,
        active: bool,
        roots: &RefCell<ReleasedEffectRoots>,
    ) {
        let frame = gob_effect_frame(owner);
        if let Some(mut instance) = self.active.take() {
            instance.tasks.stop();
            if active {
                instance.hide();
                self.release(instance, roots);
            } else {
                instance.objects.attach(frame);
                for slot in &mut instance.objects.particles {
                    slot.runtime.stop_emitting();
                }
                let remaining = if instance.tasks.finished() {
                    0.
                } else {
                    self.definition
                        .particles
                        .iter()
                        .map(|p| p.prt_life + p.prt_life_bias)
                        .fold(FADE_TIME, f32::max)
                };
                self.draining.push(DrainingDust {
                    remaining,
                    alpha_rate: instance.objects.cylinder.color[3] as f32 / FADE_TIME,
                    instance,
                });
            }
        }
        if active {
            let reuse_emitters = roots.borrow().available("H_077") != 0;
            if !reuse_emitters && !self.idle.is_empty() {
                // A local draw can survive eviction or reuse by another owner.
                for _ in &self.definition.particles {
                    self.random.construct_emitter();
                }
            }
            let mut instance = if let Some(instance) = self.idle.pop() {
                instance
            } else {
                self.serial += 1;
                let result = DustInstance::new(
                    self.definition.clone(),
                    &self.factory,
                    scene,
                    &format!("effect:{}:{}", owner.name(), self.serial),
                    self.random.clone(),
                    reuse_emitters,
                );
                let Ok(instance) = result.map_err(|error| log::warn!("PAL4 H_077: {error}")) else {
                    return;
                };
                instance
            };
            let released = roots.borrow_mut().take_root("H_077");
            instance.restart(frame);
            restore_particles("H_077", released, &mut instance.objects.particles);
            self.active = Some(instance);
        }
    }

    fn advance_tasks(
        &mut self,
        delta: f32,
        owner: &ComRc<IEntity>,
        roots: &RefCell<ReleasedEffectRoots>,
    ) {
        let Some(instance) = &mut self.active else {
            return;
        };
        // The last group update detaches its children; the next root poll releases the root.
        if instance.tasks.finished() {
            let instance = self.active.take().unwrap();
            self.release(instance, roots);
            return;
        }
        instance.advance_tasks(delta, gob_effect_frame(owner));
        if instance.tasks.finished() {
            instance.hide();
        }
    }

    fn poll_detached(&mut self, delta: f32, roots: &RefCell<ReleasedEffectRoots>) {
        let mut i = 0;
        while i < self.draining.len() {
            let drain = &mut self.draining[i];
            if !drain_frame(&mut drain.remaining, delta) {
                let mut instance = self.draining.remove(i).instance;
                instance.hide();
                self.release(instance, roots);
            } else {
                i += 1;
            }
        }
    }

    fn advance_particles(&mut self, delta: f32) {
        for drain in &mut self.draining {
            let cylinder = &mut drain.instance.objects.cylinder;
            if cylinder.visible {
                let mut color = cylinder.color;
                color[3] = fade_eft_alpha_byte(color[3], drain.alpha_rate, delta);
                cylinder.set_color(color);
            }
            drain.instance.advance_particles(delta);
        }
        if let Some(instance) = self.active.as_mut().filter(|i| !i.tasks.finished()) {
            instance.advance_particles(delta);
        }
    }
}

fn metadata_h187(entry: &GobEntry, kind: u32) -> bool {
    let int = |key| {
        entry
            .get_property(key)
            .or_else(|| entry.get_parameter(key))
            .and_then(GobProperty::value_i32)
    };
    kind == GobObjectType::EFFECT
        && (entry.flags == [1, 1, 0] || entry.flags == [1, 0, 0])
        && entry
            .position
            .iter()
            .chain(&entry.rotation)
            .all(|value| value.is_finite())
        && entry
            .get_parameter(Effect::NAME)
            .and_then(GobProperty::value_string)
            == Some("H_187")
        && int(Effect::TIMES) == Some(-1)
        && int(Effect::SAVER) == Some(0)
        && int(Effect::DISTANCE_CLIP) == Some(1)
        && int(Fixed::STORE) == Some(1)
        && int(Fixed::HIDE) == Some(0)
        && int(Fixed::CLIP) == Some(1)
        && int(Fixed::CAMERA_COLLIDE) == Some(0)
}

struct WallDefinition {
    particles: [ParticleDefinition; 3],
    particle_materials: [MaterialDef; 3],
}

impl WallDefinition {
    fn load(loader: &AssetLoader) -> anyhow::Result<Self> {
        let file = loader.acquire_field_effect_script("H_187")?;
        Self::from_root(&file.root, |path| {
            let image = image::load_from_memory(&loader.vfs().read_to_end(path)?)
                .with_context(|| format!("decode effect texture {}", path.display()))?
                .to_rgba8();
            Ok(TextureStore::get_or_update_straight(
                &path.to_string_lossy(),
                || Some(image),
            ))
        })
    }

    fn from_root(
        root: &Pal4Node,
        mut texture: impl FnMut(&std::path::Path) -> anyhow::Result<Arc<TextureDef>>,
    ) -> anyhow::Result<Self> {
        if root.name != "Effect"
            || root.children.len() != 5
            || root.properties.len() != 2
            || number(root, "CameraStart") != Some(1.)
            || integer(root, "DistanceClip") != Some(0)
        {
            bail!("unsupported H_187 root properties");
        }
        let object_list = child(root, "ObjectList").context("missing H_187 ObjectList")?;
        let task_list = child(root, "TaskList").context("missing H_187 TaskList")?;
        let task_params = child(root, "TaskParamList").context("missing H_187 TaskParamList")?;
        let definitions = child(root, "OxnList").context("missing H_187 OxnList")?;
        let targets = child(root, "TargetList").context("missing H_187 TargetList")?;
        if [object_list, task_list, task_params, definitions, targets]
            .iter()
            .any(|node| !node.properties.is_empty())
            || object_list.children.len() != 3
            || task_list.children.len() != 3
            || task_params.children.len() != 3
        {
            bail!("unsupported H_187 list structure");
        }

        let mut labels = Vec::with_capacity(3);
        for reference in &object_list.children {
            if reference.name != "Object"
                || !reference.children.is_empty()
                || reference.properties.len() != 1
            {
                bail!("unsupported H_187 ObjectList entry");
            }
            let label = text(reference, "ObjectId").context("missing H_187 ObjectId")?;
            if label.is_empty() || labels.contains(&label) {
                bail!("invalid H_187 ObjectId '{label}'");
            }
            labels.push(label);
        }

        let mut seen = [false; 3];
        for (index, (binding, param)) in task_list
            .children
            .iter()
            .zip(&task_params.children)
            .enumerate()
        {
            if binding.name != "TASK"
                || !binding.children.is_empty()
                || binding.properties.len() != 1
            {
                bail!("unsupported H_187 TASK binding at {index}");
            }
            let target = integer(binding, "TaskId").context("missing H_187 TaskId")?;
            let slot = usize::try_from(target).ok().filter(|&id| id < 3);
            let Some(slot) = slot else {
                bail!("out-of-range H_187 TaskId {target}");
            };
            if seen[slot] {
                bail!("duplicate H_187 ShowobjTask for slot {slot}");
            }
            seen[slot] = true;
            if param.name != "ShowobjTask"
                || !param.children.is_empty()
                || param.properties.len() != 4
                || text(param, "Attr_Class_Name") != Some("ShowobjTask")
                || number(param, "Attr_Task_Expect_Time") != Some(-1.)
                || integer(param, "Attr_Task_Wait_Mode") != Some(2)
                || number(param, "Attr_Task_Wait_Time") != Some(0.)
            {
                bail!("unsupported H_187 ShowobjTask params at {index}");
            }
        }

        let mut particles = Vec::with_capacity(3);
        let mut particle_materials = Vec::with_capacity(3);
        for label in &labels {
            let mut matching = definitions
                .children
                .iter()
                .filter(|candidate| text(candidate, "Attr_Label") == Some(*label));
            let node = matching
                .next()
                .with_context(|| format!("missing H_187 definition '{label}'"))?;
            if matching.next().is_some() {
                bail!("duplicate H_187 definition '{label}'");
            }
            let definition =
                ParticleDefinition::from_node(node).context("unsupported H_187 particle")?;
            let tex = texture(&definition.texture_path)?;
            let mat = definition
                .material(tex)
                .context("unsupported effect renderer")?;
            particles.push(definition);
            particle_materials.push(mat);
        }

        Ok(Self {
            particles: particles.try_into().ok().unwrap(),
            particle_materials: particle_materials.try_into().ok().unwrap(),
        })
    }
}

struct WallInstance {
    particles: [ParticleSlot; 3],
}

fn create_particle_entities<const N: usize>(
    name: &str,
    definitions: &[ParticleDefinition; N],
    materials: &[MaterialDef; N],
    factory: &Rc<dyn ComponentFactory>,
) -> anyhow::Result<[ComRc<IEntity>; N]> {
    let entities = definitions
        .iter()
        .zip(materials)
        .enumerate()
        .map(|(index, (definition, material))| {
            ParticleSlot::create_entity(
                format!("{name}:particle{index}"),
                definition,
                material,
                factory,
            )
        })
        .collect::<anyhow::Result<Vec<_>>>()?;
    Ok(entities.try_into().ok().unwrap())
}

fn install_particle_slots<const N: usize>(
    scene: &ComRc<IScene>,
    entities: [ComRc<IEntity>; N],
    definitions: &[ParticleDefinition; N],
    random: &Rc<super::random::Pal4CrtRandom>,
    reuse_emitters: bool,
) -> [ParticleSlot; N] {
    let mut definitions = definitions.iter();
    entities.map(|entity| {
        let definition = definitions.next().unwrap();
        let runtime =
            ParticleRuntime::new_shared(definition.clone(), random.clone(), reuse_emitters);
        scene.add_entity(entity.clone());
        ParticleSlot { entity, runtime }
    })
}

impl WallInstance {
    fn new(
        definition: &WallDefinition,
        factory: &Rc<dyn ComponentFactory>,
        scene: &ComRc<IScene>,
        name: &str,
        random: Rc<super::random::Pal4CrtRandom>,
        reuse_emitters: bool,
    ) -> anyhow::Result<Self> {
        let entities = create_particle_entities(
            name,
            &definition.particles,
            &definition.particle_materials,
            factory,
        )?;
        let particles = install_particle_slots(
            scene,
            entities,
            &definition.particles,
            &random,
            reuse_emitters,
        );
        Ok(Self { particles })
    }

    fn restart(&mut self) {
        for slot in &mut self.particles {
            slot.runtime.reset();
            slot.runtime.hide();
            slot.hide_entity();
        }
    }

    fn show(&mut self) {
        for slot in &mut self.particles {
            slot.runtime.show();
        }
    }

    fn hide(&mut self) {
        for slot in &mut self.particles {
            slot.runtime.hide();
            slot.hide_entity();
        }
    }

    fn advance(&mut self, delta: f32, owner: Mat44) {
        for slot in &mut self.particles {
            slot.runtime.update(delta, &owner);
        }
    }
}

struct WallHost {
    random: Rc<super::random::Pal4CrtRandom>,
    definition: Rc<WallDefinition>,
    factory: Rc<dyn ComponentFactory>,
    active: Option<WallInstance>,
    draining: Vec<(WallInstance, Mat44, f32)>,
    idle: Vec<WallInstance>,
    serial: usize,
}

impl Drop for WallHost {
    fn drop(&mut self) {
        for instance in self.active.iter_mut().chain(&mut self.idle) {
            instance.hide();
        }
        for (instance, _, _) in &mut self.draining {
            instance.hide();
        }
    }
}

impl WallHost {
    fn release(&mut self, mut instance: WallInstance, roots: &RefCell<ReleasedEffectRoots>) {
        release_particles(&mut roots.borrow_mut(), "H_187", &mut instance.particles);
        self.idle.push(instance);
    }

    fn set_active(
        &mut self,
        scene: &ComRc<IScene>,
        owner: &ComRc<IEntity>,
        active: bool,
        roots: &RefCell<ReleasedEffectRoots>,
    ) {
        if let Some(mut instance) = self.active.take() {
            if active {
                instance.hide();
                self.release(instance, roots);
            } else {
                let duration = self
                    .definition
                    .particles
                    .iter()
                    .map(|p| p.prt_life + p.prt_life_bias)
                    .fold(0., f32::max);
                for slot in &mut instance.particles {
                    slot.runtime.stop_emitting();
                }
                self.draining
                    .push((instance, gob_effect_frame(owner), duration));
            }
        }
        if active {
            let reuse_emitters = roots.borrow().available("H_187") != 0;
            if !reuse_emitters && !self.idle.is_empty() {
                for _ in &self.definition.particles {
                    self.random.construct_emitter();
                }
            }
            let mut instance = if let Some(instance) = self.idle.pop() {
                instance
            } else {
                self.serial += 1;
                let result = WallInstance::new(
                    &self.definition,
                    &self.factory,
                    scene,
                    &format!("effect:{}:{}", owner.name(), self.serial),
                    self.random.clone(),
                    reuse_emitters,
                );
                let Ok(instance) = result.map_err(|error| log::warn!("PAL4 H_187: {error}")) else {
                    return;
                };
                instance
            };
            let released = roots.borrow_mut().take_root("H_187");
            instance.restart();
            restore_particles("H_187", released, &mut instance.particles);
            self.active = Some(instance);
        }
    }

    fn poll_detached(&mut self, delta: f32, roots: &RefCell<ReleasedEffectRoots>) {
        let mut i = 0;
        while i < self.draining.len() {
            let (_, _, remaining) = &mut self.draining[i];
            if !drain_frame(remaining, delta) {
                let (mut instance, _, _) = self.draining.remove(i);
                instance.hide();
                self.release(instance, roots);
            } else {
                i += 1;
            }
        }
    }

    fn advance(&mut self, delta: f32, owner: &ComRc<IEntity>) {
        for (instance, frame, _) in &mut self.draining {
            instance.advance(delta, *frame);
        }
        if let Some(instance) = &mut self.active {
            instance.advance(delta, gob_effect_frame(owner));
        }
    }
}

struct StripHost {
    definition: Rc<Definition>,
    factory: Rc<dyn ComponentFactory>,
    random: Rc<super::random::Pal4CrtRandom>,
    active: Option<Instance>,
    retiring: Vec<Instance>,
    idle: Vec<Instance>,
    serial: usize,
}

impl Drop for StripHost {
    fn drop(&mut self) {
        for instance in self.active.iter().chain(&self.retiring).chain(&self.idle) {
            instance.hide();
        }
    }
}

enum EffectKind {
    Strip(Box<StripHost>),
    Dust(Box<DustHost>),
    Wall(Box<WallHost>),
    Generic(GobEffect),
}

struct GobEffect {
    tag: String,
    name: String,
    repeats: i32,
    distance_clip: bool,
    stored: bool,
    group: Weak<FieldEffects>,
}

pub(crate) struct ObjectEffect {
    kind: EffectKind,
    playback_order: u64,
    released_roots: Rc<RefCell<ReleasedEffectRoots>>,
}

pub(super) enum FieldEffectPass {
    RootTasksBefore(u64),
    PollDetached,
    ObjectsBefore(u64),
}

#[derive(Clone, Copy)]
pub(super) struct FieldEffectView {
    pub(super) right: Vec3,
    pub(super) up: Vec3,
    pub(super) eye: Vec3,
    pub(super) clip_distance: f32,
}

impl FieldEffectView {
    pub(super) fn from_camera(camera: &Transform, clip_distance: f32) -> Self {
        let frame = camera.matrix();
        Self {
            right: Vec3::new(frame[0][0], frame[1][0], frame[2][0]),
            up: Vec3::new(frame[0][1], frame[1][1], frame[2][1]),
            eye: camera.position(),
            clip_distance,
        }
    }

    #[cfg(test)]
    fn unclipped(right: Vec3, up: Vec3) -> Self {
        Self {
            right,
            up,
            eye: Vec3::new_zeros(),
            clip_distance: f32::INFINITY,
        }
    }
}

pub(super) fn advance_scene_effects<'a>(
    effects: impl Iterator<Item = (&'a ComRc<IEntity>, RefMut<'a, ObjectEffect>)>,
    delta: f32,
    sequence: &Cell<u64>,
    tick_shared: impl FnOnce(&mut dyn FnMut(FieldEffectPass)) -> FieldEffectView,
) {
    let mut effects: Vec<_> = effects
        .filter(|(_, effect)| !matches!(effect.kind, EffectKind::Generic(_)))
        .collect();
    effects.sort_unstable_by_key(|(_, effect)| effect.playback_order);
    let mut next_root = 0;
    let mut next_object = 0;
    let view = tick_shared(&mut |pass| match pass {
        FieldEffectPass::RootTasksBefore(before) => {
            while let Some((entity, effect)) = effects.get_mut(next_root)
                && effect.playback_order < before
            {
                effect.advance_tasks(delta, entity, Some(sequence));
                next_root += 1;
            }
        }
        FieldEffectPass::PollDetached => {
            for (_, effect) in &mut effects {
                effect.poll_detached(delta);
            }
        }
        FieldEffectPass::ObjectsBefore(before) => {
            while let Some((entity, effect)) = effects.get_mut(next_object)
                && effect.playback_order < before
            {
                effect.advance_objects(delta, entity);
                next_object += 1;
            }
        }
    });
    if delta.is_finite() && delta >= 0. {
        for (owner, effect) in effects {
            effect.publish_particle_meshes(owner, &view);
        }
    }
}

impl ObjectEffect {
    pub(super) fn is_bounded(&self) -> bool {
        !matches!(self.kind, EffectKind::Generic(_))
    }

    pub(super) fn release_group(mut self) {
        match &mut self.kind {
            EffectKind::Strip(host) => {
                let mut roots = self.released_roots.borrow_mut();
                for _ in 0..(usize::from(host.active.is_some()) + host.retiring.len()) {
                    roots.release("H_168".into());
                }
            }
            EffectKind::Dust(host) => {
                let mut roots = self.released_roots.borrow_mut();
                for instance in host
                    .active
                    .iter_mut()
                    .chain(host.draining.iter_mut().map(|d| &mut d.instance))
                {
                    release_particles(&mut roots, "H_077", &mut instance.objects.particles);
                }
            }
            EffectKind::Wall(host) => {
                let mut roots = self.released_roots.borrow_mut();
                for instance in host
                    .active
                    .iter_mut()
                    .chain(host.draining.iter_mut().map(|(instance, _, _)| instance))
                {
                    release_particles(&mut roots, "H_187", &mut instance.particles);
                }
            }
            EffectKind::Generic(effect) => {
                if let Some(group) = effect.group.upgrade() {
                    group.player.borrow_mut().stop_tag(&effect.tag);
                }
            }
        }
    }

    pub(crate) fn is_stored(&self) -> bool {
        match &self.kind {
            EffectKind::Strip(_) | EffectKind::Wall(_) => true,
            EffectKind::Generic(effect) => effect.stored,
            EffectKind::Dust(_) => false,
        }
    }

    pub(super) fn load_generic(
        entry: &GobEntry,
        index: usize,
        loader: &AssetLoader,
        group: impl FnOnce() -> Rc<FieldEffects>,
    ) -> Option<Self> {
        let name = entry
            .get_parameter(Effect::NAME)
            .and_then(GobProperty::value_string)
            .filter(|name| !name.is_empty())?;
        let parameter = |key| entry.get_parameter(key).and_then(GobProperty::value_i32);
        Some(Self {
            kind: EffectKind::Generic(GobEffect {
                tag: format!("gob:{index}"),
                name: name.into(),
                repeats: parameter(Effect::TIMES).unwrap_or(0),
                distance_clip: parameter(Effect::DISTANCE_CLIP).unwrap_or(1) != 0,
                stored: entry
                    .get_property(Fixed::STORE)
                    .and_then(GobProperty::value_i32)
                    .is_some_and(|store| store != 0),
                group: Rc::downgrade(&group()),
            }),
            playback_order: 0,
            released_roots: loader.released_effect_roots.clone(),
        })
    }

    pub(super) fn load(
        entry: &GobEntry,
        index: usize,
        loader: &AssetLoader,
        group: impl FnOnce() -> Rc<FieldEffects>,
    ) -> Option<Self> {
        if !loader
            .component_factory()
            .supports_program(&crate::programs::PAL4_EFFECT_PROGRAM)
        {
            return None;
        }
        let kind = GobObjectType::EFFECT;
        if metadata(entry, kind) {
            let definition = match Definition::load(loader) {
                Ok(definition) => definition,
                Err(error) => {
                    log::warn!("PAL4 H_168 rejected: {error:#}");
                    return None;
                }
            };
            return Some(Self {
                playback_order: 0,
                released_roots: loader.released_effect_roots.clone(),
                kind: EffectKind::Strip(Box::new(StripHost {
                    definition: Rc::new(definition),
                    factory: loader.component_factory(),
                    random: loader.crt_random(),
                    active: None,
                    retiring: Vec::new(),
                    idle: Vec::new(),
                    serial: 0,
                })),
            });
        }
        if metadata_h077(entry, kind) {
            let definition = match DustDefinition::load(loader) {
                Ok(definition) => definition,
                Err(error) => {
                    log::warn!("PAL4 H_077 rejected: {error:#}");
                    return None;
                }
            };
            return Some(Self {
                playback_order: 0,
                released_roots: loader.released_effect_roots.clone(),
                kind: EffectKind::Dust(Box::new(DustHost {
                    random: loader.crt_random(),
                    definition: Rc::new(definition),
                    factory: loader.component_factory(),
                    active: None,
                    draining: Vec::new(),
                    idle: Vec::new(),
                    serial: 0,
                })),
            });
        }
        if metadata_h187(entry, kind) {
            let definition = match WallDefinition::load(loader) {
                Ok(definition) => definition,
                Err(error) => {
                    log::warn!("PAL4 H_187 rejected: {error:#}");
                    return None;
                }
            };
            return Some(Self {
                playback_order: 0,
                released_roots: loader.released_effect_roots.clone(),
                kind: EffectKind::Wall(Box::new(WallHost {
                    random: loader.crt_random(),
                    definition: Rc::new(definition),
                    factory: loader.component_factory(),
                    active: None,
                    draining: Vec::new(),
                    idle: Vec::new(),
                    serial: 0,
                })),
            });
        }
        Self::load_generic(entry, index, loader, group)
    }

    pub(crate) fn set_scene_active(
        &mut self,
        scene: &ComRc<IScene>,
        owner: &ComRc<IEntity>,
        active: bool,
        sequence: &Cell<u64>,
    ) {
        if active && self.is_bounded() {
            self.playback_order = sequence.get();
            sequence.set(self.playback_order + 1);
        }
        self.set_active(scene, owner, active);
        if active {
            match &self.kind {
                EffectKind::Dust(host) => {
                    if let Some(instance) = &host.active {
                        ParticleSlot::register_draws(&instance.objects.particles, sequence);
                        register_draw(&instance.objects.cylinder.entity, CYLINDER_PASS, sequence);
                    }
                }
                EffectKind::Wall(host) => {
                    if let Some(instance) = &host.active {
                        ParticleSlot::register_draws(&instance.particles, sequence);
                    }
                }
                EffectKind::Strip(host) => {
                    if let Some(instance) = &host.active {
                        for source in &instance.objects.sources {
                            register_draw(&source.entity, FINAL_PASS, sequence);
                        }
                    }
                }
                EffectKind::Generic(_) => {}
            }
        }
    }

    fn set_active(&mut self, scene: &ComRc<IScene>, owner: &ComRc<IEntity>, active: bool) {
        match &mut self.kind {
            EffectKind::Strip(host) => {
                let frame = gob_effect_frame(owner);
                if let Some(mut instance) = host.active.take() {
                    if active {
                        instance.hide();
                        self.released_roots.borrow_mut().release("H_168".into());
                        host.idle.push(instance);
                    } else {
                        instance.detach(frame);
                        host.retiring.push(instance);
                    }
                }
                if active {
                    let mut instance = if let Some(instance) = host.idle.pop() {
                        instance
                    } else {
                        host.serial += 1;
                        let result = Instance::new(
                            host.definition.clone(),
                            &host.factory,
                            scene,
                            &format!("effect:{}:{}", owner.name(), host.serial),
                        );
                        let Ok(instance) =
                            result.map_err(|error| log::warn!("PAL4 H_168: {error}"))
                        else {
                            return;
                        };
                        instance
                    };
                    self.released_roots.borrow_mut().take("H_168");
                    instance.restart(frame);
                    host.active = Some(instance);
                }
            }
            EffectKind::Dust(host) => host.set_active(scene, owner, active, &self.released_roots),
            EffectKind::Wall(host) => host.set_active(scene, owner, active, &self.released_roots),
            EffectKind::Generic(effect) => {
                let Some(group) = effect.group.upgrade() else {
                    return;
                };
                let mut player = group.player.borrow_mut();
                if active {
                    player.stop_tag(&effect.tag);
                    if !player.play_gob_effect(
                        &effect.tag,
                        &effect.name,
                        effect.repeats,
                        effect.distance_clip,
                        owner,
                        scene,
                        &group.loader,
                    ) {
                        log::warn!(
                            "Could not play PAL4 GOB EFT {:?} on {}",
                            effect.name,
                            owner.name()
                        );
                    }
                } else {
                    player.drain_tag(&effect.tag);
                }
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn advance(&mut self, delta: f32, owner: &ComRc<IEntity>) {
        self.advance_with_camera(delta, owner, Vec3::EAST, Vec3::UP);
    }

    #[cfg(test)]
    fn advance_with_camera(
        &mut self,
        delta: f32,
        owner: &ComRc<IEntity>,
        camera_right: Vec3,
        camera_up: Vec3,
    ) {
        self.advance_tasks(delta, owner, None);
        self.poll_detached(delta);
        self.advance_objects(delta, owner);
        if delta.is_finite() && delta >= 0. {
            self.publish_particle_meshes(
                owner,
                &FieldEffectView::unclipped(camera_right, camera_up),
            );
        }
    }

    fn advance_tasks(&mut self, delta: f32, owner: &ComRc<IEntity>, sequence: Option<&Cell<u64>>) {
        if !delta.is_finite() || delta < 0. {
            return;
        }
        match &mut self.kind {
            EffectKind::Strip(host) => {
                if let Some(instance) = &mut host.active {
                    instance.advance(
                        delta,
                        gob_effect_frame(owner),
                        sequence,
                        &mut host.random.state(),
                    );
                }
            }
            EffectKind::Dust(host) => host.advance_tasks(delta, owner, &self.released_roots),
            EffectKind::Wall(host) => {
                if let Some(instance) = &mut host.active {
                    // This adapter only admits zero-wait, indefinite ShowobjTasks.
                    instance.show();
                }
            }
            EffectKind::Generic(_) => {}
        }
    }

    fn poll_detached(&mut self, delta: f32) {
        if !delta.is_finite() || delta < 0. {
            return;
        }
        match &mut self.kind {
            EffectKind::Strip(host) => {
                let mut index = 0;
                while index < host.retiring.len() {
                    if !drain_frame(&mut host.retiring[index].fade.as_mut().unwrap().1, delta) {
                        let instance = host.retiring.remove(index);
                        instance.hide();
                        // Reuse hidden draws: queued frames retain the same backend resources.
                        self.released_roots.borrow_mut().release("H_168".into());
                        host.idle.push(instance);
                    } else {
                        index += 1;
                    }
                }
            }
            EffectKind::Dust(host) => host.poll_detached(delta, &self.released_roots),
            EffectKind::Wall(host) => host.poll_detached(delta, &self.released_roots),
            EffectKind::Generic(_) => {}
        }
    }

    fn advance_objects(&mut self, delta: f32, owner: &ComRc<IEntity>) {
        if !delta.is_finite() || delta < 0. {
            return;
        }
        match &mut self.kind {
            EffectKind::Strip(host) => {
                for instance in &mut host.retiring {
                    instance.advance_fade(delta);
                }
            }
            EffectKind::Dust(host) => host.advance_particles(delta),
            EffectKind::Wall(host) => host.advance(delta, owner),
            EffectKind::Generic(_) => {}
        }
    }

    fn publish_particle_meshes(&self, owner: &ComRc<IEntity>, view: &FieldEffectView) {
        let publish = |slot: &ParticleSlot| slot.sync_mesh(view.right, view.up);
        match &self.kind {
            EffectKind::Strip(_) | EffectKind::Generic(_) => {}
            EffectKind::Dust(host) => {
                for instance in host
                    .draining
                    .iter()
                    .map(|drain| &drain.instance)
                    .chain(host.active.iter().filter(|i| !i.tasks.finished()))
                {
                    instance.objects.particles.iter().for_each(publish);
                }
            }
            EffectKind::Wall(host) => {
                let publish_wall = |instance: &WallInstance, frame: &Mat44| {
                    for slot in &instance.particles {
                        let emitter =
                            Mat44::multiplied(frame, &slot.runtime.definition().local_matrix());
                        let origin = Transform::from_matrix(emitter).position();
                        if effect_within_clip(true, origin, view.eye, view.clip_distance) {
                            publish(slot);
                        } else {
                            slot.hide_entity();
                        }
                    }
                };
                for (instance, frame, _) in &host.draining {
                    publish_wall(instance, frame);
                }
                if let Some(instance) = &host.active {
                    publish_wall(instance, &gob_effect_frame(owner));
                }
            }
        }
    }
}

impl Pal4VmContext {
    pub(crate) fn persist_effect_activation(&self, entity: &ComRc<IEntity>) {
        let Some(component) = object_component(entity) else {
            return;
        };
        let component = component.inner::<Pal4ObjectComponent>();
        if component
            .effect
            .borrow()
            .as_ref()
            .is_some_and(ObjectEffect::is_stored)
        {
            let key = self.reward_key(entity);
            self.session_mut()
                .state_mut()
                .set_effect_activation(key, component.active.get());
        }
    }

    pub(crate) fn restore_effect_activations(&self) {
        let scene = self.scene.borrow();
        for entity in scene.object_entities() {
            let Some(component) = object_component(&entity) else {
                continue;
            };
            if !component
                .inner::<Pal4ObjectComponent>()
                .effect
                .borrow()
                .as_ref()
                .is_some_and(ObjectEffect::is_stored)
            {
                continue;
            }
            if let Some(active) = self
                .persistent_state()
                .effect_activation(&self.reward_key(&entity))
            {
                scene.enable_object(&entity.name(), active);
            }
        }
    }
}

#[cfg(all(test, not(vita)))]
pub(super) mod tests {
    use super::*;
    use fileformats::pal4::eft::EftFile;
    use radiance::{
        rendering::{
            RenderObject, RenderObjectHandle, RenderTarget, RenderingComponent, Texture,
            VideoPlayer,
        },
        scene::CoreScene,
    };
    use std::cell::{RefCell, RefMut};

    struct MemoryObject(RefCell<VertexBuffer>);
    impl RenderObject for MemoryObject {
        fn update_vertices(&self, updater: &dyn Fn(RefMut<VertexBuffer>)) {
            updater(self.0.borrow_mut());
        }
    }

    struct MemoryTexture(u32, u32);
    impl Texture for MemoryTexture {
        fn width(&self) -> u32 {
            self.0
        }
        fn height(&self) -> u32 {
            self.1
        }
    }

    #[derive(Default)]
    pub(in crate::openpal4) struct Factory(RefCell<Vec<Rc<MemoryObject>>>, Cell<Option<usize>>);
    impl ComponentFactory for Factory {
        fn create_texture(&self, _: &TextureDef) -> Box<dyn Texture> {
            unreachable!()
        }
        fn create_imgui_texture(
            &self,
            _: &[u8],
            _: u32,
            width: u32,
            height: u32,
            _: Option<imgui::TextureId>,
        ) -> (Box<dyn Texture>, imgui::TextureId) {
            (
                Box::new(MemoryTexture(width, height)),
                imgui::TextureId::new(0),
            )
        }
        fn remove_imgui_texture(&self, _: Option<imgui::TextureId>) {}
        fn create_video_player(&self) -> Box<VideoPlayer> {
            Box::new(VideoPlayer::new())
        }
        fn create_render_target(&self, _: u32, _: u32) -> Box<dyn RenderTarget> {
            unreachable!()
        }
        fn create_render_object(
            &self,
            vertices: VertexBuffer,
            indices: Vec<u32>,
            _: &MaterialDef,
            host_dynamic: bool,
        ) -> RenderObjectHandle {
            assert!(host_dynamic);
            assert!(!indices.is_empty() && indices.len().is_multiple_of(3));
            let object = Rc::new(MemoryObject(RefCell::new(vertices)));
            self.0.borrow_mut().push(object.clone());
            RenderObjectHandle::from_dyn(object)
        }
        fn create_rendering_component(
            &self,
            objects: Vec<RenderObjectHandle>,
        ) -> RenderingComponent {
            let mut rendering = RenderingComponent::new();
            for object in objects {
                rendering.push_render_object(object);
            }
            rendering
        }

        fn try_create_render_object(
            &self,
            vertices: VertexBuffer,
            indices: Vec<u32>,
            material: &MaterialDef,
            host_dynamic: bool,
        ) -> Result<RenderObjectHandle, Box<dyn std::error::Error>> {
            if self.1.get() == Some(self.0.borrow().len()) {
                self.1.set(None);
                return Err(std::io::Error::other("injected mesh allocation failure").into());
            }
            Ok(self.create_render_object(vertices, indices, material, host_dynamic))
        }
    }

    impl ObjectEffect {
        fn strip(&self) -> &StripHost {
            match &self.kind {
                EffectKind::Strip(host) => host,
                _ => panic!("expected StripHost"),
            }
        }

        fn strip_mut(&mut self) -> &mut StripHost {
            match &mut self.kind {
                EffectKind::Strip(host) => host,
                _ => panic!("expected StripHost"),
            }
        }

        fn dust(&self) -> &DustHost {
            match &self.kind {
                EffectKind::Dust(host) => host,
                _ => panic!("expected DustHost"),
            }
        }

        fn wall(&self) -> &WallHost {
            match &self.kind {
                EffectKind::Wall(host) => host,
                _ => panic!("expected WallHost"),
            }
        }
    }

    fn texture() -> Arc<TextureDef> {
        TextureStore::get_or_update_straight("pal4-world-effect-test", || {
            Some(image::RgbaImage::from_pixel(1, 1, image::Rgba([255; 4])))
        })
    }

    fn fixture() -> (ObjectEffect, ComRc<IScene>, ComRc<IEntity>, Rc<Factory>) {
        let plan =
            EffectTaskPlan::from_root(&super::super::effect_tasks::tests::fixture()).unwrap();
        let strips = std::array::from_fn(|index| Strip {
            position: Vec3::new(0., 0., -2. * index as f32),
            scale: Vec3::new(1.6, 1.6, 0.6),
            rotation: 0.,
            vertices: vertices(64., 64., plan.objects[index].initial_color),
            material: material(texture()).unwrap(),
            color: plan.objects[index].initial_color,
        });
        let factory = Rc::new(Factory::default());
        let effect = ObjectEffect {
            playback_order: 0,
            released_roots: Default::default(),
            kind: EffectKind::Strip(Box::new(StripHost {
                definition: Rc::new(Definition {
                    plan,
                    strips,
                    trail_count: 4,
                }),
                factory: factory.clone(),
                random: Rc::new(super::super::random::Pal4CrtRandom::new()),
                active: None,
                retiring: vec![],
                idle: vec![],
                serial: 0,
            })),
        };
        (
            effect,
            CoreScene::create(),
            CoreEntity::create("mark".into(), true),
            factory,
        )
    }

    #[test]
    fn strip_creation_failure_leaves_scene_and_released_root_intact_for_retry() {
        use radiance::scene::ISceneExt;

        let (mut effect, scene, owner, factory) = fixture();
        effect.released_roots.borrow_mut().release("H_168".into());
        factory.1.set(Some(2));

        effect.set_active(&scene, &owner, true);
        assert!(effect.strip().active.is_none());
        assert!(scene.root_entities().is_empty());
        assert_eq!(effect.released_roots.borrow().available("H_168"), 1);

        effect.set_active(&scene, &owner, true);
        assert!(effect.strip().active.is_some());
        assert_eq!(scene.root_entities().len(), 6);
        assert_eq!(effect.released_roots.borrow().available("H_168"), 0);
    }

    fn same_frame(left: &Mat44, right: &Mat44) {
        for row in 0..4 {
            for column in 0..4 {
                assert!((left[row][column] - right[row][column]).abs() < 0.0001);
            }
        }
    }

    #[test]
    fn strip_color_rollbacks_share_crt_draws_at_start_and_return_only() {
        let (mut effect, scene, owner, _) = fixture();
        let random = effect.strip().random.clone();
        random.set_seed_override(Some(1));
        let state = || *random.state();
        effect.set_active(&scene, &owner, true);
        assert_eq!(state(), 1);
        effect.advance(0., &owner);
        assert_eq!(state(), 0xc823_f683); // Two ChangeColor task starts.
        effect.advance(1.25, &owner);
        assert_eq!(state(), 0xc823_f683); // Outbound completion reuses duration.
        effect.advance(0.75, &owner);
        assert_eq!(state(), 0xc823_f683); // Outbound overshoot was discarded.
        effect.advance(0.25, &owner);
        assert_eq!(state(), 0xe784_7115); // Both pulses have completed their return.
        effect.set_active(&scene, &owner, false);
        effect.advance(1., &owner);
        assert_eq!(state(), 0xe784_7115);
        effect.set_active(&scene, &owner, true);
        effect.advance(0., &owner);
        assert_eq!(state(), 0x3d6c_1037); // Recycled playback starts two fresh tasks.
    }

    #[test]
    fn source_vertices_use_native_xy_plane_uvs_and_instance_colors() {
        let (mut effect, scene, owner, factory) = fixture();
        effect.set_active(&scene, &owner, true);
        effect.advance(0.1, &owner);
        let active = effect.strip_mut().active.as_mut().unwrap();
        active.objects.sources[0].color([250, 215, 122, 51]);
        let objects = factory.0.borrow();
        let buffer = objects[0].0.borrow();
        for (index, (position, uv)) in [
            ([-32., 32., 0.], [0., 0.]),
            ([-32., -32., 0.], [0., 1.]),
            ([32., 32., 0.], [1., 0.]),
            ([32., -32., 0.], [1., 1.]),
        ]
        .into_iter()
        .enumerate()
        {
            let actual = buffer.position(index).unwrap();
            assert_eq!([actual.x, actual.y, actual.z], position);
            let actual = buffer.tex_coord(index).unwrap();
            assert_eq!([actual.x, actual.y], uv);
            let offset = index * (buffer.data().len() / buffer.count())
                + buffer
                    .layout()
                    .get_offset(VertexComponents::DIFFUSE_ARGB)
                    .unwrap();
            assert_eq!(
                u32::from_ne_bytes(buffer.data()[offset..offset + 4].try_into().unwrap()),
                0x33fad77a
            );
        }
        assert_eq!(active.objects.sources[1].color, [32, 64, 96, 100]);
        assert_ne!(buffer.data(), objects[1].0.borrow().data());
    }

    #[test]
    fn strip_afterimages_register_at_task_start_and_keep_order_when_recycled() {
        let (effect, scene, owner, _) = fixture();
        let (other, _, other_owner, _) = fixture();
        let effect = RefCell::new(effect);
        let other = RefCell::new(other);
        let sequence = Cell::new(0);
        for (root, owner) in [(&effect, &owner), (&other, &other_owner)] {
            root.borrow_mut()
                .set_scene_active(&scene, owner, true, &sequence);
        }
        let order = |primitive: &Primitive| {
            primitive
                .entity
                .get_rendering_component()
                .unwrap()
                .transparent_order(0)
        };
        let check = |source, ghosts: Vec<_>| {
            let effect = effect.borrow();
            let slot = effect.strip().active.as_ref().unwrap();
            assert_eq!(order(&slot.objects.sources[0]), source);
            assert_eq!(slot.ghosts.iter().map(order).collect::<Vec<_>>(), ghosts);
        };
        check(Some((FINAL_PASS, 1)), vec![None; 4]);
        assert_eq!(
            order(
                &other
                    .borrow()
                    .strip()
                    .active
                    .as_ref()
                    .unwrap()
                    .objects
                    .sources[0]
            ),
            Some((FINAL_PASS, 4))
        );
        let tick = || {
            advance_scene_effects(
                [
                    (&owner, effect.borrow_mut()),
                    (&other_owner, other.borrow_mut()),
                ]
                .into_iter(),
                0.1,
                &sequence,
                |run| {
                    run(FieldEffectPass::RootTasksBefore(u64::MAX));
                    run(FieldEffectPass::PollDetached);
                    run(FieldEffectPass::ObjectsBefore(u64::MAX));
                    FieldEffectView::unclipped(Vec3::EAST, Vec3::UP)
                },
            )
        };
        tick();
        let ghost_orders = || (6..10).map(|key| Some((FINAL_PASS, key))).collect();
        check(Some((FINAL_PASS, 1)), ghost_orders());
        for expected in [3, 2, 1, 0, 3] {
            tick();
            let effect = effect.borrow();
            let root = effect.strip().active.as_ref().unwrap();
            assert_eq!(root.tasks.trails()[0].slot, expected);
            assert!(root.ghosts[expected].entity.visible());
        }
        check(Some((FINAL_PASS, 1)), ghost_orders());
    }

    #[test]
    fn stop_removes_trails_and_fades_detached_quantized_sources_while_owner_is_disabled() {
        let (mut effect, scene, owner, factory) = fixture();
        effect.set_active(&scene, &owner, true);
        effect.advance(0.1, &owner);
        let position = effect.strip().active.as_ref().unwrap().objects.sources[0]
            .entity
            .transform()
            .borrow()
            .position();
        assert_eq!([position.x, position.y, position.z], [0.0, 1.0, 1.0]);
        effect.advance(0.1, &owner);
        assert!(
            effect
                .strip()
                .active
                .as_ref()
                .unwrap()
                .ghosts
                .last()
                .unwrap()
                .entity
                .visible()
        );
        let trail_frame = *effect
            .strip()
            .active
            .as_ref()
            .unwrap()
            .ghosts
            .last()
            .unwrap()
            .entity
            .transform()
            .borrow()
            .matrix();
        owner
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(100., 20., 30.));
        effect.advance(0., &owner);
        same_frame(
            effect
                .strip()
                .active
                .as_ref()
                .unwrap()
                .ghosts
                .last()
                .unwrap()
                .entity
                .transform()
                .borrow()
                .matrix(),
            &trail_frame,
        );
        let frozen = *effect.strip().active.as_ref().unwrap().objects.sources[0]
            .entity
            .transform()
            .borrow()
            .matrix();
        effect.set_active(&scene, &owner, false);
        assert!(
            effect.strip().retiring[0]
                .ghosts
                .iter()
                .all(|ghost| !ghost.entity.visible())
        );
        owner.set_visible(false);
        owner.set_enabled(false);
        owner
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(900., 800., 700.));
        effect.advance(0.1, &owner);
        let source = &effect.strip().retiring[0].objects.sources[0];
        assert!(source.entity.visible());
        assert_eq!(source.color[3], 83);
        same_frame(source.entity.transform().borrow().matrix(), &frozen);
        for _ in 0..7 {
            effect.advance(0.1, &owner);
        }
        assert_eq!(effect.strip().retiring.len(), 1);
        assert!(effect.strip().idle.is_empty());
        effect.advance(0., &owner);
        assert!(effect.strip().retiring.is_empty());
        assert_eq!(effect.strip().idle.len(), 1);
        assert!(
            effect.strip().idle[0]
                .objects
                .sources
                .iter()
                .all(|source| !source.entity.visible())
        );
        effect.set_active(&scene, &owner, true);
        assert_eq!(factory.0.borrow().len(), 6);
        assert_eq!(
            effect.strip().active.as_ref().unwrap().objects.sources[0].color[3],
            100
        );
    }

    #[test]
    fn enable_restarts_tasks_and_reuses_gpu_draws_without_stealing_retiring_instances() {
        let (mut effect, scene, owner, factory) = fixture();
        effect.set_active(&scene, &owner, true);
        effect.advance(0.1, &owner);
        effect.advance(0.2, &owner);
        effect.set_active(&scene, &owner, true);
        assert!(
            effect
                .strip()
                .active
                .as_ref()
                .unwrap()
                .tasks
                .trails()
                .is_empty()
        );
        assert_eq!(
            effect.strip().active.as_ref().unwrap().objects.rotation[0],
            0.
        );
        assert_eq!(factory.0.borrow().len(), 6);
        effect.advance(0.1, &owner);
        effect.set_active(&scene, &owner, false);
        effect.set_active(&scene, &owner, true);
        assert_eq!(effect.strip().retiring.len(), 1);
        assert_eq!(factory.0.borrow().len(), 12);
        effect.advance(0.016, &owner);
        assert_eq!(
            effect.strip().active.as_ref().unwrap().objects.sources[0].color[3],
            100
        );
        assert_eq!(effect.strip().retiring[0].objects.sources[0].color[3], 98);
        effect.advance(0.016, &owner);
        assert_eq!(
            effect.strip().retiring[0].objects.sources[0].color[3],
            96,
            "fade truncates the current alpha each tick, not an elapsed-time interpolation"
        );
        effect.set_active(&scene, &owner, false);
        effect.advance(0.8, &owner);
        assert!(effect.strip().active.is_none());
        assert!(!effect.strip().retiring.is_empty());
        effect.advance(0., &owner);
        assert!(effect.strip().active.is_none() && effect.strip().retiring.is_empty());
        assert_eq!(effect.strip().idle.len(), 2);
        effect.set_active(&scene, &owner, true);
        assert_eq!(factory.0.borrow().len(), 12);
    }

    #[test]
    fn dropping_host_hides_active_and_retiring_scene_owned_draws() {
        let (mut effect, scene, owner, _) = fixture();
        effect.set_active(&scene, &owner, true);
        effect.advance(0.1, &owner);
        effect.set_active(&scene, &owner, false);
        effect.set_active(&scene, &owner, true);
        effect.advance(0.1, &owner);
        effect.advance(0.1, &owner);
        assert!(
            effect
                .strip()
                .active
                .as_ref()
                .unwrap()
                .ghosts
                .last()
                .unwrap()
                .entity
                .visible()
        );
        assert!(
            effect.strip().retiring[0].objects.sources[0]
                .entity
                .visible()
        );
        let roots: Vec<_> = effect
            .strip()
            .active
            .iter()
            .chain(&effect.strip().retiring)
            .flat_map(|instance| instance.objects.sources.iter().chain(&instance.ghosts))
            .map(|primitive| primitive.entity.clone())
            .collect();
        drop(effect);
        assert!(
            roots
                .iter()
                .all(|entity| !entity.visible() && !entity.enabled())
        );
    }

    pub(in crate::openpal4) fn original_field_fixture() -> (ComRc<IScene>, Rc<AssetLoader>) {
        use radiance::{
            audio::SoftwareAudioEngine,
            input::{Axis, AxisState, InputEngine, Key, KeyState},
        };

        struct UnusedInput;
        impl InputEngine for UnusedInput {
            fn get_key_state(&self, _: Key) -> KeyState {
                unreachable!()
            }
            fn get_axis_state(&self, _: Axis) -> AxisState {
                unreachable!()
            }
        }

        let root = std::env::var("PAL4_ASSET_ROOT").unwrap();
        let loader = AssetLoader::new(
            Rc::new(Factory::default()),
            Rc::new(SoftwareAudioEngine::new_headless(44100)),
            Rc::new(RefCell::new(UnusedInput)),
            packfs::init_virtual_fs(&root, None),
        );
        (CoreScene::create(), loader)
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn original_transient_field_effects_render_and_release_their_quads() {
        use crate::openpal4::combat::eft_player::EftCombatPlayer;
        use radiance::scene::ISceneExt;

        let (scene, loader) = original_field_fixture();
        let mut player = EftCombatPlayer::new_field(scene.clone());
        let origin = Vec3::new(50., 5., 100.);
        let mut pose = Transform::new();
        pose.rotate_axis_angle_local(&Vec3::UP, std::f32::consts::FRAC_PI_2);
        for name in ["foot_0", "foot_1", "foot_2", "foot_2"] {
            assert!(player.play_field_foot_effect(name, origin, *pose.matrix(), &scene, &loader));
            assert!(player.renders_3d_quads(), "{name}");
            assert!(!player.has_blocking_effect());
            let mut shown = false;
            for _ in 0..180 {
                player.update(1. / 60.);
                shown |= scene.root_entities().iter().any(|quad| quad.visible());
            }
            assert!(shown, "{name}");
            assert_eq!(player.active_count(), 0, "{name}");
            assert!(
                scene.root_entities().is_empty(),
                "{name} leaked scene quads"
            );
        }
        let tag = "obstacle-launch:cookie01_1";
        assert!(player.play_field_obstacle_effect(tag, "H_167", &pose, false, &scene, &loader));
        assert!(!player.has_blocking_effect());
        let mut shown = false;
        for _ in 0..36 {
            assert!(player.update_field_obstacle_effect(tag, &pose));
            player.update(1. / 60.);
            shown |= scene.root_entities().iter().any(|quad| quad.visible());
        }
        assert!(shown, "H_167 did not show any quads");
        assert!(player.has_tag(tag));
        for _ in 0..144 {
            player.update(1. / 60.);
        }
        assert!(!player.update_field_obstacle_effect(tag, &pose));
        assert!(scene.root_entities().is_empty(), "H_167 leaked scene quads");

        let tag = "obstacle-motion:cookie01_2";
        assert!(player.play_field_obstacle_effect(tag, "H_168", &pose, true, &scene, &loader));
        let mut shown = false;
        for step in 1..=120 {
            pose.set_position(&Vec3::new(step as f32 * 2., 0., 0.));
            assert!(player.update_field_obstacle_effect(tag, &pose));
            player.update(1. / 60.);
            shown |= scene.root_entities().iter().any(|quad| quad.visible());
        }
        assert!(shown, "H_168 did not show any quads");
        player.drain_tag(tag);
        assert!(!player.update_field_obstacle_effect(tag, &pose));
        assert!(scene.root_entities().iter().any(|quad| quad.visible()));
        for _ in 0..60 {
            player.update(1. / 60.);
        }
        assert!(scene.root_entities().is_empty(), "H_168 leaked scene quads");
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn original_h168_strips_textures_and_m17_effect_metadata_are_admitted_but_other_shapes_are_not()
    {
        use crate::openpal4::{object_blend::tests::eft_fixture_loader, session::Pal4Session};
        use fileformats::{binrw::BinRead, pal4::gob::GobFile};
        use mini_fs::{LocalFs, MiniFs};

        let asset_root = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap());
        let vfs = packfs::init_virtual_fs(&asset_root, None);
        let archive = asset_root.join("gamedata/Effect.cpk");
        let effect_vfs = if archive.is_file() {
            MiniFs::new(false).mount(
                "/gamedata/Effect",
                packfs::cpk::CpkFs::new(archive).unwrap(),
            )
        } else {
            let effect_path = asset_root.join("gamedata/effect/Effect");
            MiniFs::new(false)
                .mount(
                    "/gamedata/effect/script",
                    LocalFs::new(effect_path.join("script")),
                )
                .mount(
                    "/gamedata/effect/tex",
                    LocalFs::new(effect_path.join("tex")),
                )
        };
        let loader = eft_fixture_loader(effect_vfs);
        let bytes = vfs
            .read_to_end("/gamedata/effect/script/H_168.eft")
            .unwrap();
        let file = EftFile::read(&bytes).unwrap();
        let read_texture = |path: &std::path::Path| {
            let image = image::load_from_memory(&vfs.read_to_end(path)?)
                .unwrap()
                .to_rgba8();
            Ok(TextureStore::get_or_update_straight(
                &path.to_string_lossy(),
                || Some(image),
            ))
        };
        let definition = Definition::from_root(&file.root, read_texture).unwrap();
        assert_eq!(definition.plan.objects[0].label, "tdt");
        assert_eq!(definition.plan.objects[1].label, "tdt2");
        assert_eq!(definition.strips[0].position.z, 0.);
        assert_eq!(definition.strips[1].position.z, -2.);
        assert_eq!(definition.strips[0].scale.x, 1.6);
        assert!((definition.strips[1].scale.x - 4.6).abs() < 0.00001);
        assert_eq!(definition.strips[0].color, [250, 215, 122, 100]);
        for strip in &definition.strips {
            use radiance::rendering::{AddressMode, FilterMode, MipmapMode};
            let [sampler] = strip.material.samplers() else {
                panic!("expected one sampler for a straight strip");
            };
            assert_eq!(sampler.mipmap_mode, MipmapMode::Disabled);
            assert_eq!(
                (sampler.min_filter, sampler.mag_filter),
                (FilterMode::Linear, FilterMode::Linear)
            );
            assert_eq!(
                (sampler.address_u, sampler.address_v),
                (AddressMode::Repeat, AddressMode::Repeat)
            );
            assert!(!sampler.uses_anisotropy());
        }
        let gob = GobFile::read(&mut std::io::Cursor::new(
            vfs.read_to_end("/gamedata/scenedata/M17/5/GameObjs.gob")
                .unwrap(),
        ))
        .unwrap();
        let mut count = 0;
        for (index, (entry, kind)) in gob.entries.iter().zip(&gob.header.object_types).enumerate() {
            if entry.name.to_string().unwrap().starts_with("mark0") {
                assert!(metadata(entry, *kind));
                let entity = CoreEntity::create(entry.name.to_string().unwrap(), true);
                entity.add_tag(super::super::scene::TAG_OBJECT);
                let component =
                    Pal4ObjectComponent::create(entry.clone(), *kind, Mat44::new_identity());
                entity.add_component(
                    super::super::comdef::IPal4ObjectComponent::uuid(),
                    component.query_interface().unwrap(),
                );
                assert!(!super::super::mechanisms::activation_target(&entity));
                let effect = ObjectEffect::load(entry, index, &loader, || {
                    panic!("H_168 should use the bounded field host")
                })
                .expect("stock mark loads its bounded strip effect");
                *component.inner::<Pal4ObjectComponent>().effect.borrow_mut() = Some(effect);
                let scene = super::super::scene::Pal4Scene::new_empty();
                scene.scene.add_entity(entity.clone());
                let random = loader.crt_random();
                random.set_seed_override(Some(1));
                assert!(scene.activate_object(&entity.name(), true).is_some());
                assert!(entity.visible() && entity.enabled());
                scene.advance_field_effects(0., &Pal4Session::new());
                assert_eq!(random.script_integer(0, 32768), 6334);
                assert!(scene.activate_object(&entity.name(), false).is_some());
                assert!(!entity.visible() && !entity.enabled());
                assert_eq!(
                    component
                        .inner::<Pal4ObjectComponent>()
                        .effect
                        .borrow()
                        .as_ref()
                        .unwrap()
                        .strip()
                        .retiring
                        .len(),
                    1
                );
                assert!(scene.activate_object(&entity.name(), true).is_some());
                assert!(
                    component
                        .inner::<Pal4ObjectComponent>()
                        .effect
                        .borrow()
                        .as_ref()
                        .unwrap()
                        .strip()
                        .active
                        .is_some()
                );
                count += 1;
            }
        }
        assert_eq!(count, 3);
        for key in [
            "Attr_Strip_RS",
            "Attr_Strip_Straight_Sequence",
            "Attr_Strip_Cullmode",
            "Attr_Strip_Rotate_x",
            "Attr_Strip_Scale_y",
        ] {
            let mut root = EftFile::read(&bytes).unwrap().root;
            let node = root
                .children
                .iter_mut()
                .find(|node| node.name == "OxnList")
                .unwrap();
            let node = &mut node.children[definition.plan.objects[0].definition_index];
            let value = node
                .properties
                .iter_mut()
                .find(|property| property.name().data() == key.as_bytes())
                .unwrap();
            match value {
                fileformats::utils::Pal4NodeProperty::Int(value) => {
                    value.value = if value.value == 0 { 1 } else { 0 }
                }
                fileformats::utils::Pal4NodeProperty::Float(value) => value.value += 1.,
                _ => unreachable!(),
            }
            assert!(Definition::from_root(&root, read_texture).is_err(), "{key}");
        }
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn original_h077_root_reuse_crosses_field_and_combat() {
        use crate::openpal4::{
            combat::eft_player::{EftCameraPlayback, EftCombatPlayer},
            object_blend::tests::eft_fixture_loader,
        };
        use mini_fs::{LocalFs, MiniFs};

        let path = std::path::PathBuf::from(std::env::var("PAL4_ASSET_ROOT").unwrap())
            .join("gamedata/effect/Effect");
        let loader = eft_fixture_loader(
            MiniFs::new(false)
                .mount("/gamedata/effect/tex", LocalFs::new(path.join("tex")))
                .mount("/gamedata/effect/script", LocalFs::new(path.join("script"))),
        );
        assert!(loader.load_effect_script("H_077").is_none());
        let random = loader.crt_random();
        random.set_seed_override(Some(41));
        let definition = Rc::new(DustDefinition::load(&loader).unwrap());
        let make_field = || ObjectEffect {
            playback_order: 0,
            released_roots: loader.released_effect_roots.clone(),
            kind: EffectKind::Dust(Box::new(DustHost {
                random: random.clone(),
                definition: definition.clone(),
                factory: loader.component_factory(),
                active: None,
                draining: Vec::new(),
                idle: Vec::new(),
                serial: 0,
            })),
        };
        let mut field = make_field();
        let field_scene = CoreScene::create();
        let owner = CoreEntity::create("dust01".into(), true);
        *random.state() = 99;
        field.set_active(&field_scene, &owner, true);
        assert_eq!(*random.state(), 41);
        let index = definition
            .particles
            .iter()
            .position(|p| p.label == "lz")
            .unwrap();
        fn active_emitter(field: &mut ObjectEffect, index: usize) -> &mut ParticleRuntime {
            let EffectKind::Dust(host) = &mut field.kind else {
                unreachable!();
            };
            &mut host.active.as_mut().unwrap().objects.particles[index].runtime
        }
        let runtime = active_emitter(&mut field, index);
        runtime.show();
        runtime.update(0.0, &Mat44::new_identity());
        assert!(!runtime.particles().is_empty());
        field.set_active(&field_scene, &owner, false);
        field.advance(10.0, &owner);
        field.advance(0.0, &owner);
        assert!(field.dust().draining.is_empty());

        let combat_scene = CoreScene::create();
        let mut player = EftCombatPlayer::default();
        *random.state() = 99;
        assert!(player.play_camera(
            "dust",
            "H_077",
            None,
            EftCameraPlayback::NonBlocking,
            &combat_scene,
            &loader
        ));
        assert_eq!(*random.state(), 99, "combat can reuse a drained GOB root");
        field.set_active(&field_scene, &owner, true);
        assert_eq!(*random.state(), 41, "idle draws do not imply a cached root");
        let cold_runtime = active_emitter(&mut field, index);
        let mut cold_history = cold_runtime.take_released_emission();
        assert_eq!(cold_history.next_gap(), 0.0);
        assert!(
            cold_history
                .allocate_slots(0, std::iter::empty())
                .is_empty()
        );
        cold_runtime.restore_released_emission(cold_history);
        player.stop_tag("dust");

        *random.state() = 99;
        let another_owner = CoreEntity::create("dust02".into(), true);
        let mut another_field = make_field();
        another_field.set_active(&field_scene, &another_owner, true);
        assert_eq!(*random.state(), 99, "the GOB can reuse the combat root");
        let runtime = active_emitter(&mut another_field, index);
        assert!(runtime.particles().is_empty());
        let mut history = runtime.take_released_emission();
        assert_eq!(history.next_gap(), definition.particles[index].emit_gap);
        assert_eq!(history.allocate_slots(0, std::iter::empty()), [0]);
        runtime.restore_released_emission(history);

        another_field.set_active(&field_scene, &another_owner, false);
        field.release_group();
        another_field.release_group();
        let origin = Vec3::new(0.0, 0.0, 0.0);
        for expected in [99, 99, 41] {
            *random.state() = 99;
            assert!(player.play("H_077", origin, origin, &combat_scene, &loader));
            assert_eq!(
                *random.state(),
                expected,
                "field teardown returns both roots"
            );
        }

        let combat_first = eft_fixture_loader(
            MiniFs::new(false)
                .mount("/gamedata/effect/tex", LocalFs::new(path.join("tex")))
                .mount(
                    "/gamedata/effect/Effect/script",
                    LocalFs::new(path.join("script")),
                ),
        );
        assert!(DustDefinition::load(&combat_first).is_err());
        let mut player = EftCombatPlayer::new();
        assert!(player.play_camera(
            "dust",
            "H_077",
            None,
            EftCameraPlayback::NonBlocking,
            &CoreScene::create(),
            &combat_first,
        ));
        player.stop_tag("dust");
        assert!(DustDefinition::load(&combat_first).is_ok());
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn original_h187_teardown_preserves_each_emitter_through_combat() {
        use crate::openpal4::{
            combat::eft_player::EftCombatPlayer, object_blend::tests::eft_fixture_loader,
        };
        use mini_fs::{LocalFs, MiniFs};

        let path = std::path::PathBuf::from(std::env::var("PAL4_ASSET_ROOT").unwrap())
            .join("gamedata/effect/Effect");
        let loader = eft_fixture_loader(
            MiniFs::new(false)
                .mount("/gamedata/effect/Effect", LocalFs::new(&path))
                .mount("/gamedata/effect", LocalFs::new(&path)),
        );
        let definition = Rc::new(WallDefinition::load(&loader).unwrap());
        let make_field = || ObjectEffect {
            playback_order: 0,
            released_roots: loader.released_effect_roots.clone(),
            kind: EffectKind::Wall(Box::new(WallHost {
                random: loader.crt_random(),
                definition: definition.clone(),
                factory: loader.component_factory(),
                active: None,
                draining: Vec::new(),
                idle: Vec::new(),
                serial: 0,
            })),
        };
        fn active_particles(effect: &mut ObjectEffect) -> &mut [ParticleSlot] {
            let EffectKind::Wall(host) = &mut effect.kind else {
                unreachable!();
            };
            &mut host.active.as_mut().unwrap().particles
        }

        let scene = CoreScene::create();
        let owner = CoreEntity::create("wallA".into(), true);
        let mut field = make_field();
        field.set_active(&scene, &owner, true);
        // Distinct history makes a reordered slot transfer observable, even though
        // all three shipped emitters use a zero gap.
        let mut seed = 41;
        for (i, slot) in active_particles(&mut field).iter_mut().enumerate() {
            let mut saved = slot.runtime.take_released_emission();
            saved.sample_next_gap((i + 1) as f32, 0.0, &mut seed);
            saved.allocate_slots((i + 2) as i32, std::iter::empty());
            slot.runtime.restore_released_emission(saved);
        }
        field.release_group();

        let combat_scene = CoreScene::create();
        let mut player = EftCombatPlayer::default();
        let origin = Vec3::new_zeros();
        assert!(player.play_looping_tagged(
            "wall",
            "H_187",
            origin,
            origin,
            &combat_scene,
            &loader
        ));
        player.stop_tag("wall");

        let mut field = make_field();
        field.set_active(&scene, &owner, true);
        for (i, slot) in active_particles(&mut field).iter_mut().enumerate() {
            let mut saved = slot.runtime.take_released_emission();
            assert_eq!(saved.next_gap(), (i + 1) as f32);
            assert_eq!(saved.allocate_slots(0, 0..i + 1), [i + 1]);
            assert!(slot.runtime.particles().is_empty());
        }
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn original_h077_m07_dust_host_plays_finitely_retires_reuses_draws_and_is_nonstored() {
        use fileformats::{binrw::BinRead, pal4::gob::GobFile};
        let vfs = packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
        let bytes = vfs
            .read_to_end("/gamedata/effect/script/H_077.eft")
            .unwrap();
        let file = EftFile::read(&bytes).unwrap();
        let definition = DustDefinition::from_root(&file.root, |path| {
            let image = image::load_from_memory(&vfs.read_to_end(path)?)
                .unwrap()
                .to_rgba8();
            let size = [image.width(), image.height()];
            let tex = TextureStore::get_or_update_straight(&path.to_string_lossy(), || Some(image));
            Ok((tex, size))
        })
        .expect("H_077 definition");

        let gob = GobFile::read(&mut std::io::Cursor::new(
            vfs.read_to_end("/gamedata/scenedata/M07/4/GameObjs.gob")
                .unwrap(),
        ))
        .unwrap();
        let mut dust_count = 0;
        for (entry, kind) in gob.entries.iter().zip(&gob.header.object_types) {
            if entry.name.to_string().unwrap().starts_with("dust0") {
                assert!(metadata_h077(entry, *kind));
                assert!(!metadata(entry, *kind));
                dust_count += 1;
            }
        }
        assert_eq!(dust_count, 4);

        let factory = Rc::new(Factory::default());
        let random = Rc::new(super::super::random::Pal4CrtRandom::new());
        random.set_seed_override(Some(1));
        let mut effect = ObjectEffect {
            playback_order: 0,
            released_roots: Default::default(),
            kind: EffectKind::Dust(Box::new(DustHost {
                random: random.clone(),
                definition: Rc::new(definition),
                factory: factory.clone(),
                active: None,
                draining: Vec::new(),
                idle: Vec::new(),
                serial: 0,
            })),
        };
        assert!(!effect.is_stored());

        let scene = CoreScene::create();
        let owner = CoreEntity::create("dust01".into(), true);
        effect.set_active(&scene, &owner, true);
        assert!(effect.dust().active.is_some());
        assert_eq!(factory.0.borrow().len(), 3);

        let EffectKind::Dust(host) = &mut effect.kind else {
            unreachable!();
        };
        let objects = &mut host.active.as_mut().unwrap().objects;
        let original = objects.color(2);
        objects.set_color(2, [20, 40, 80, 255]);
        assert_eq!(objects.color(2), [20, 40, 80, 254]);
        {
            let draws = factory.0.borrow();
            let vertices = draws[2].0.borrow();
            let offset = vertices
                .layout()
                .get_offset(VertexComponents::DIFFUSE_ARGB)
                .unwrap();
            assert_eq!(&vertices.data()[offset..offset + 4], &[80, 40, 20, 254]);
        }
        objects.set_color(2, original);

        let mut saw_particles = false;
        let mut saw_cylinder = false;
        let mut saw_completion = false;
        for _ in 0..80 {
            let before = *random.state();
            effect.advance_tasks(0.05, &owner, None);
            if saw_completion {
                assert!(effect.dust().active.is_none());
                assert_eq!(effect.dust().idle.len(), 1);
            }
            assert_eq!(
                *random.state(),
                before,
                "root tasks must not simulate particles"
            );
            effect.advance_objects(0.05, &owner);
            effect
                .publish_particle_meshes(&owner, &FieldEffectView::unclipped(Vec3::EAST, Vec3::UP));
            if let Some(active) = effect.dust().active.as_ref() {
                if active.tasks.finished() {
                    saw_completion = true;
                    assert!(effect.dust().idle.is_empty());
                    assert_eq!(*random.state(), before);
                    assert!(active.objects.particles.iter().all(|p| !p.entity.visible()));
                    assert!(!active.objects.cylinder.entity.visible());
                }
                if active.objects.particles.iter().any(|p| p.entity.visible()) {
                    if !saw_particles {
                        assert_ne!(*random.state(), before, "first emission consumes CRT draws");
                    }
                    saw_particles = true;
                }
                if active.objects.cylinder.entity.visible() {
                    saw_cylinder = true;
                }
            } else {
                break;
            }
        }
        assert!(saw_particles && saw_cylinder && saw_completion);
        assert!(effect.dust().active.is_none(), "H_077 must retire finitely");
        assert_eq!(effect.dust().idle.len(), 1);
        assert!(
            effect.dust().idle[0]
                .objects
                .particles
                .iter()
                .all(|p| !p.entity.visible())
                && !effect.dust().idle[0].objects.cylinder.entity.visible()
        );

        // Second activation reuses the retired GPU draws without allocating new ones.
        effect.set_active(&scene, &owner, true);
        assert_eq!(factory.0.borrow().len(), 3);
        assert!(effect.dust().active.is_some());

        let other_owner = CoreEntity::create("dust02".into(), true);
        let other_effect = ObjectEffect {
            playback_order: 0,
            released_roots: effect.released_roots.clone(),
            kind: EffectKind::Dust(Box::new(DustHost {
                random: random.clone(),
                definition: effect.dust().definition.clone(),
                factory: factory.clone(),
                active: None,
                draining: Vec::new(),
                idle: Vec::new(),
                serial: 0,
            })),
        };
        let a = RefCell::new(effect);
        let b = RefCell::new(other_effect);
        let sequence = Cell::new(0);
        let activate = |effect: &RefCell<ObjectEffect>, owner, active| {
            effect
                .borrow_mut()
                .set_scene_active(&scene, owner, active, &sequence);
        };
        let snapshot = |effect: &RefCell<ObjectEffect>| {
            effect
                .borrow()
                .dust()
                .active
                .as_ref()
                .unwrap()
                .objects
                .particles
                .iter()
                .flat_map(|slot| slot.runtime.particles())
                .map(|particle| (particle.life, particle.rot2d))
                .collect::<Vec<_>>()
        };
        let run = |between: Option<u64>| {
            *random.state() = 1;
            for _ in 0..10 {
                advance_scene_effects(
                    [(&owner, a.borrow_mut()), (&other_owner, b.borrow_mut())].into_iter(),
                    0.05,
                    &sequence,
                    |advance_objects| {
                        advance_objects(FieldEffectPass::RootTasksBefore(u64::MAX));
                        advance_objects(FieldEffectPass::PollDetached);
                        if let Some(order) = between {
                            advance_objects(FieldEffectPass::ObjectsBefore(order));
                            random.script_integer(0, 32768);
                        }
                        advance_objects(FieldEffectPass::ObjectsBefore(u64::MAX));
                        FieldEffectView::unclipped(Vec3::EAST, Vec3::UP)
                    },
                );
            }
            (snapshot(&a), snapshot(&b), random.script_integer(0, 100))
        };

        activate(&b, &other_owner, true);
        activate(&a, &owner, true);
        let (second, first, next_script) = run(None);
        assert!(!first.is_empty() && first != second);

        activate(&a, &owner, true);
        activate(&b, &other_owner, true);
        let cylinder_key = |effect: &RefCell<ObjectEffect>| {
            effect
                .borrow()
                .dust()
                .active
                .as_ref()
                .unwrap()
                .objects
                .cylinder
                .entity
                .get_rendering_component()
                .unwrap()
                .transparent_order(0)
                .unwrap()
        };
        assert_eq!(cylinder_key(&a).0, CYLINDER_PASS);
        assert_eq!(cylinder_key(&b).0, CYLINDER_PASS);
        assert!(cylinder_key(&a) < cylinder_key(&b));
        let (a_samples, b_samples, script) = run(None);
        assert!(a_samples == first && b_samples == second);
        assert_eq!(script, next_script);

        activate(&a, &owner, true);
        let cutoff = sequence.get();
        activate(&b, &other_owner, true);
        let (a_samples, b_samples, script) = run(Some(cutoff));
        activate(&b, &other_owner, true);
        let cutoff = sequence.get();
        activate(&a, &owner, true);
        let (reversed_a, reversed_b, reversed_script) = run(Some(cutoff));
        assert!(a_samples == reversed_b && b_samples == reversed_a);
        assert_eq!(script, reversed_script);
        assert_ne!((&a_samples, &b_samples), (&first, &second));

        activate(&a, &owner, true);
        for _ in 0..80 {
            if a.borrow().dust().active.as_ref().is_some_and(|instance| {
                instance.objects.cylinder.visible && instance.objects.cylinder.color[3] > 0
            }) {
                break;
            }
            a.borrow_mut().advance(0.05, &owner);
        }
        activate(&b, &other_owner, true);
        activate(&a, &owner, false);
        let before = *random.state();
        let (color, scale, particle_count) = {
            let a = a.borrow();
            let objects = &a.dust().draining[0].instance.objects;
            assert!(objects.cylinder.visible);
            assert_eq!(objects.cylinder.color, [251, 238, 0, 254]);
            (
                objects.cylinder.color,
                objects.cylinder.scale,
                objects
                    .particles
                    .each_ref()
                    .map(|slot| slot.runtime.particles().len()),
            )
        };
        assert!(particle_count.iter().any(|&count| count > 0));
        a.borrow_mut().advance(f32::from_bits(0x3c4e_69a1), &owner);
        {
            let a = a.borrow();
            let objects = &a.dust().draining[0].instance.objects;
            assert_eq!(objects.cylinder.scale, scale);
            assert_eq!(objects.cylinder.color, [color[0], color[1], color[2], 250]);
            assert_eq!(
                objects
                    .particles
                    .each_ref()
                    .map(|slot| slot.runtime.particles().len()),
                particle_count
            );
            assert_eq!(*random.state(), before);
        }
        activate(&a, &owner, true);
        let (a_samples, b_samples, script) = run(None);
        assert!(a_samples == second && b_samples == first);
        assert_eq!(script, next_script);
        assert_eq!(
            factory.0.borrow().len(),
            9,
            "a live drain needs its own draws"
        );

        let remaining = a.borrow().dust().draining[0].remaining;
        a.borrow_mut().advance(remaining, &owner);
        assert_eq!(a.borrow().dust().draining.len(), 1);
        a.borrow_mut().advance(0., &owner);
        assert!(a.borrow().dust().draining.is_empty());
        assert!(!a.borrow().dust().idle[0].objects.cylinder.entity.visible());
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn original_h187_m14_wall_host_is_stored_reuses_draws_and_fails_closed() {
        use super::super::effect_particles::EmitterShape;
        use fileformats::{binrw::BinRead, pal4::gob::GobFile};
        let vfs = packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
        let bytes = vfs
            .read_to_end("/gamedata/effect/script/H_187.eft")
            .unwrap();
        let file = EftFile::read(&bytes).unwrap();
        let read_texture = |path: &std::path::Path| {
            let image = image::load_from_memory(&vfs.read_to_end(path)?)
                .unwrap()
                .to_rgba8();
            Ok(TextureStore::get_or_update_straight(
                &path.to_string_lossy(),
                || Some(image),
            ))
        };
        let definition = WallDefinition::from_root(&file.root, read_texture).expect("H_187 def");
        assert_eq!(definition.particles[0].label, "lz2");
        assert_eq!(definition.particles[1].label, "lz2.1");
        assert_eq!(definition.particles[2].label, "lz");
        assert!(definition.particles.iter().all(|p| {
            p.emitter_shape == EmitterShape::Cylinder && p.additive && p.emit_gap == 0.
        }));
        assert_eq!(definition.particles[0].gravity, -60.);
        assert_eq!(definition.particles[1].gravity, -60.);
        assert_eq!(definition.particles[2].gravity, -250.);

        use radiance::rendering::{AddressMode, FilterMode, MipmapMode};
        for ((particle, material), texture) in definition
            .particles
            .iter()
            .zip(&definition.particle_materials)
            .zip(["explosion.1.dds", "162.dds", "portal2.dds"])
        {
            assert_eq!(particle.texture_path.file_name().unwrap(), texture);
            let dds = vfs.read_to_end(&particle.texture_path).unwrap();
            assert_eq!(&dds[..4], b"DDS ");
            assert_eq!(u32::from_le_bytes(dds[28..32].try_into().unwrap()), 6);
            let [sampler] = material.samplers() else {
                panic!("expected one sampler for {}", particle.label);
            };
            assert_eq!(
                sampler.mipmap_mode,
                MipmapMode::Disabled,
                "{}",
                particle.label
            );
            assert_eq!(
                (sampler.min_filter, sampler.mag_filter),
                (FilterMode::Linear, FilterMode::Linear)
            );
            assert_eq!(
                (sampler.address_u, sampler.address_v),
                (AddressMode::Repeat, AddressMode::Repeat)
            );
            assert!(!sampler.uses_anisotropy());
        }

        let gob = GobFile::read(&mut std::io::Cursor::new(
            vfs.read_to_end("/gamedata/scenedata/M14/3/GameObjs.gob")
                .unwrap(),
        ))
        .unwrap();
        let mut wall_count = 0;
        for (entry, kind) in gob.entries.iter().zip(&gob.header.object_types) {
            let name = entry.name.to_string().unwrap();
            if name.starts_with("wall") && name.len() == 5 {
                assert!(metadata_h187(entry, *kind), "{name}");
                assert!(!metadata(entry, *kind) && !metadata_h077(entry, *kind));
                wall_count += 1;
            }
        }
        assert_eq!(wall_count, 6);

        let factory = Rc::new(Factory::default());
        let random = Rc::new(super::super::random::Pal4CrtRandom::new());
        random.set_seed_override(Some(12345));
        let mut effect = ObjectEffect {
            playback_order: 0,
            released_roots: Default::default(),
            kind: EffectKind::Wall(Box::new(WallHost {
                random: random.clone(),
                definition: Rc::new(definition),
                factory: factory.clone(),
                active: None,
                draining: Vec::new(),
                idle: Vec::new(),
                serial: 0,
            })),
        };
        assert!(effect.is_stored());

        let scene = CoreScene::create();
        let owner = CoreEntity::create("wallA".into(), true);
        let sequence = Cell::new(0);
        let draw_order = |entity: &ComRc<IEntity>| {
            entity
                .get_rendering_component()
                .unwrap()
                .transparent_order(0)
        };
        effect.set_scene_active(&scene, &owner, true, &sequence);
        assert_eq!(
            effect
                .wall()
                .active
                .as_ref()
                .unwrap()
                .particles
                .each_ref()
                .map(|slot| draw_order(&slot.entity)),
            [1, 2, 3].map(|order| Some((PARTICLE_PASS, order)))
        );
        assert!(
            effect
                .wall()
                .active
                .as_ref()
                .unwrap()
                .particles
                .iter()
                .all(|slot| !slot.runtime.is_visible())
        );
        assert_eq!(factory.0.borrow().len(), 3);

        let rng_before_birth = *random.state();
        let effect_cell = RefCell::new(effect);
        let rng_after_birth = Cell::new(rng_before_birth);
        let cut_right = Vec3::new(0., 0., 1.);
        let far_view = FieldEffectView {
            eye: Vec3::new(0.0, 0.0, 10_000.0),
            clip_distance: 20.0,
            ..FieldEffectView::unclipped(cut_right, Vec3::UP)
        };
        advance_scene_effects(
            std::iter::once((&owner, effect_cell.borrow_mut())),
            0.05,
            &sequence,
            |advance_objects| {
                advance_objects(FieldEffectPass::RootTasksBefore(u64::MAX));
                advance_objects(FieldEffectPass::PollDetached);
                advance_objects(FieldEffectPass::ObjectsBefore(u64::MAX));
                rng_after_birth.set(*random.state());
                assert_ne!(rng_after_birth.get(), rng_before_birth);
                assert!(
                    factory.0.borrow()[2]
                        .0
                        .borrow()
                        .data()
                        .iter()
                        .all(|&b| b == 0)
                );
                far_view
            },
        );
        assert_eq!(
            rng_after_birth.get(),
            0xc8d0f32f,
            "retail first H_187 update"
        );
        assert_eq!(*random.state(), rng_after_birth.get());
        let mut effect = effect_cell.into_inner();
        assert!(
            effect
                .wall()
                .active
                .as_ref()
                .unwrap()
                .particles
                .iter()
                .all(|slot| {
                    !slot.entity.visible()
                        && slot.runtime.is_visible()
                        && !slot.runtime.particles().is_empty()
                })
        );
        let pitched_up = Vec3::new(0., 0.6, 0.8);
        effect.publish_particle_meshes(&owner, &FieldEffectView::unclipped(Vec3::EAST, pitched_up));
        // lz2 and lz2.1 author Axis_XZ, but both still use the PTank camera plane.
        for mesh in &factory.0.borrow()[..2] {
            let vertices = mesh.0.borrow();
            let corner = vertices.position(0).unwrap();
            let a = Vec3::sub(&vertices.position(1).unwrap(), &corner);
            let b = Vec3::sub(&vertices.position(2).unwrap(), &corner);
            assert!(a.z.abs().max(b.z.abs()) > 1e-3);
            for edge in [a, b] {
                assert!((edge.y * pitched_up.z - edge.z * pitched_up.y).abs() < 1e-4);
            }
        }
        effect.publish_particle_meshes(&owner, &FieldEffectView::unclipped(cut_right, Vec3::UP));
        let captured = factory.0.borrow()[2].0.borrow().clone();
        let mut expected = captured.clone();
        let slot = &effect.wall().active.as_ref().unwrap().particles[2];
        slot.runtime
            .write_billboard_vertices(cut_right, Vec3::UP, &mut expected);
        assert_eq!(captured.data(), expected.data());
        slot.runtime
            .write_billboard_vertices(Vec3::EAST, Vec3::UP, &mut expected);
        assert_ne!(
            captured.data(),
            expected.data(),
            "vertices used the pre-cut camera"
        );
        assert!(
            effect
                .wall()
                .active
                .as_ref()
                .unwrap()
                .particles
                .iter()
                .all(|slot| slot.entity.visible() && !slot.runtime.particles().is_empty())
        );
        let emitter = Mat44::multiplied(
            &Transform::new()
                .set_position(&Vec3::new(0., 1., 1.))
                .matrix(),
            &slot.runtime.definition().local_matrix(),
        );
        effect.publish_particle_meshes(
            &owner,
            &FieldEffectView {
                eye: Transform::from_matrix(emitter).position(),
                clip_distance: 0.0,
                ..far_view
            },
        );
        assert!(slot.entity.visible(), "the emitter boundary is inclusive");
        effect.publish_particle_meshes(&owner, &FieldEffectView::unclipped(cut_right, Vec3::UP));

        let before = *random.state();
        let expected_frame = {
            let transform = owner.transform();
            let mut transform = transform.borrow_mut();
            transform
                .set_position(&Vec3::new(14., 20., 38.))
                .rotate_axis_angle_local(&Vec3::UP, 0.6)
                .scale_local(&Vec3::new(2., 3., 4.));
            *transform
                .clone()
                .translate_local(&Vec3::new(0., 1., 1.))
                .matrix()
        };
        effect.set_active(&scene, &owner, false);
        assert!(effect.wall().active.is_none());
        assert!(effect.wall().idle.is_empty());
        same_frame(&effect.wall().draining[0].1, &expected_frame);
        owner
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new_zeros());
        let draining = &effect.wall().draining[0].0.particles;
        let entities: Vec<_> = draining.iter().map(|slot| slot.entity.clone()).collect();
        let counts = draining
            .each_ref()
            .map(|slot| slot.runtime.particles().len());
        assert!(entities.iter().all(|e| e.visible()));
        let local = draining[2].runtime.definition().local_matrix();
        let emitter_origin =
            |parent: &Mat44| Transform::from_matrix(Mat44::multiplied(parent, &local)).position();
        let moved_eye = emitter_origin(&gob_effect_frame(&owner));
        let frozen_eye = emitter_origin(&expected_frame);
        assert!(!effect_within_clip(true, frozen_eye, moved_eye, 0.0));

        let effect_cell = RefCell::new(effect);
        advance_scene_effects(
            std::iter::once((&owner, effect_cell.borrow_mut())),
            0.05,
            &sequence,
            |run| {
                run(FieldEffectPass::RootTasksBefore(u64::MAX));
                run(FieldEffectPass::PollDetached);
                run(FieldEffectPass::ObjectsBefore(u64::MAX));
                FieldEffectView {
                    eye: moved_eye,
                    clip_distance: 0.0,
                    ..far_view
                }
            },
        );
        let mut effect = effect_cell.into_inner();
        same_frame(&effect.wall().draining[0].1, &expected_frame);
        for (slot, count) in effect.wall().draining[0].0.particles.iter().zip(counts) {
            assert!(!slot.entity.visible());
            assert_eq!(slot.runtime.particles().len(), count);
            assert!(slot.runtime.particles().iter().all(|p| p.age == 0.1));
        }
        effect.publish_particle_meshes(
            &owner,
            &FieldEffectView {
                eye: frozen_eye,
                clip_distance: 0.0,
                ..far_view
            },
        );
        assert!(entities[2].visible());
        let remaining = effect.wall().draining[0].2;
        effect.advance_with_camera(remaining, &owner, Vec3::EAST, Vec3::UP);
        assert_eq!(*random.state(), before);
        assert_eq!(
            effect.wall().draining.len(),
            1,
            "poll expiry on the next tick"
        );

        // A replay cannot recycle a root that has not passed the retirement poll yet.
        effect.set_scene_active(&scene, &owner, true, &sequence);
        assert_eq!(factory.0.borrow().len(), 6);
        assert_eq!(draw_order(&entities[0]), Some((PARTICLE_PASS, 1)));
        assert_eq!(
            draw_order(&effect.wall().active.as_ref().unwrap().particles[0].entity),
            Some((PARTICLE_PASS, 5))
        );
        let cache = effect.released_roots.clone();
        let effect_cell = RefCell::new(effect);
        let before_poll = *random.state();
        advance_scene_effects(
            std::iter::once((&owner, effect_cell.borrow_mut())),
            0.05,
            &sequence,
            |run| {
                run(FieldEffectPass::RootTasksBefore(u64::MAX));
                assert_eq!(cache.borrow().available("H_187"), 0);
                run(FieldEffectPass::PollDetached);
                assert_eq!(cache.borrow().available("H_187"), 1);
                assert!(entities.iter().all(|e| !e.visible() && !e.enabled()));
                assert_eq!(*random.state(), before_poll);
                run(FieldEffectPass::ObjectsBefore(u64::MAX));
                assert_ne!(*random.state(), before_poll);
                FieldEffectView::unclipped(Vec3::EAST, Vec3::UP)
            },
        );
        let mut effect = effect_cell.into_inner();
        assert!(effect.wall().draining.is_empty());
        assert_eq!(effect.wall().idle.len(), 1);
        assert!(entities.iter().all(|e| !e.visible() && !e.enabled()));

        effect.set_active(&scene, &owner, false);
        effect.set_scene_active(&scene, &owner, true, &sequence);
        assert_eq!(factory.0.borrow().len(), 6);
        assert_eq!(
            effect.wall().active.as_ref().unwrap().particles[0]
                .entity
                .name(),
            entities[0].name()
        );
        assert_eq!(draw_order(&entities[0]), Some((PARTICLE_PASS, 9)));
        let still_draining = effect.wall().draining[0].0.particles[0].entity.clone();
        drop(effect);
        assert!(!still_draining.visible() && !still_draining.enabled());

        // Mutating a ShowobjTask parameter fails closed.
        let mut mutated = EftFile::read(&bytes).unwrap().root;
        let params = mutated
            .children
            .iter_mut()
            .find(|node| node.name == "TaskParamList")
            .unwrap();
        if let fileformats::utils::Pal4NodeProperty::Float(prop) = params.children[0]
            .properties
            .iter_mut()
            .find(|p| p.name().data() == b"Attr_Task_Expect_Time")
            .unwrap()
        {
            prop.value = 1.0;
        }
        assert!(WallDefinition::from_root(&mutated, read_texture).is_err());
    }
}
