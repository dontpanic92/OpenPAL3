use std::{rc::Rc, sync::Arc};

use anyhow::{Context, bail};
use common::store_ext::StoreExt2;
use crosscom::ComRc;
use fileformats::{
    pal4::{
        eft::EftFile,
        gob::{
            GobEffectProperty as Effect, GobEntry, GobFixedProperty as Fixed, GobObjectType,
            GobProperty,
        },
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
    effect_tasks::{
        EffectTaskObjects, EffectTaskPlan, EffectTaskRuntime, child, integer, number, property,
        text,
    },
    object_component::Pal4ObjectComponent,
    scene::object_component,
    vm_context::Pal4VmContext,
};

const FADE_TIME: f32 = 0.8;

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
            MaterialDef::builder(radiance::rendering::ShaderProgram::Pal4Effect)
                .debug_name("PAL4 H_168")
                .textures(vec![texture])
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
        let file = EftFile::read(
            &loader
                .vfs()
                .read_to_end("/gamedata/effect/script/H_168.eft")?,
        )?;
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

impl Primitive {
    fn new(
        name: String,
        strip: &Strip,
        factory: &Rc<dyn ComponentFactory>,
        scene: &ComRc<IScene>,
    ) -> Self {
        let entity = CoreEntity::create(name, false);
        let object = factory.create_render_object(
            strip.vertices.clone(),
            vec![0, 1, 2, 1, 3, 2],
            &strip.material,
            true,
        );
        let rendering = factory.create_rendering_component(vec![object]);
        entity.set_rendering_component(Some(Rc::new(rendering)));
        scene.add_entity(entity.clone());
        Self {
            entity,
            color: strip.color,
        }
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
    fn set_color(&mut self, object: usize, color: [u8; 4]) {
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
    fade: Option<([f32; 2], f64)>,
}

impl Instance {
    fn new(
        definition: Rc<Definition>,
        factory: &Rc<dyn ComponentFactory>,
        scene: &ComRc<IScene>,
        name: &str,
    ) -> Self {
        let sources = std::array::from_fn(|index| {
            Primitive::new(
                format!("{name}:source{index}"),
                &definition.strips[index],
                factory,
                scene,
            )
        });
        let ghosts = (0..definition.trail_count)
            .map(|index| {
                Primitive::new(
                    format!("{name}:trail{index}"),
                    &definition.strips[0],
                    factory,
                    scene,
                )
            })
            .collect();
        Self {
            tasks: EffectTaskRuntime::new(definition.plan.clone()),
            objects: StripObjects {
                rotation: std::array::from_fn(|index| definition.strips[index].rotation),
                definition,
                sources,
                owner: Mat44::new_identity(),
            },
            ghosts,
            fade: None,
        }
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

    fn advance(&mut self, delta: f32, owner: Mat44) {
        self.objects.attach(owner);
        self.tasks.advance(delta, &mut self.objects);
        for (index, ghost) in self.ghosts.iter_mut().enumerate() {
            if let Some(sample) = self.tasks.trails().get(index) {
                ghost.pose(sample.frame);
                ghost.color(sample.color);
                ghost.show(sample.color[3] != 0);
            } else {
                ghost.show(false);
            }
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
                (self.objects.sources[index].color[3] as f64 / FADE_TIME as f64) as f32
            }),
            FADE_TIME as f64,
        ));
    }

    fn retire(&mut self, delta: f32) -> bool {
        let (rates, remaining) = self.fade.as_mut().unwrap();
        for (source, rate) in self.objects.sources.iter_mut().zip(rates.iter()) {
            let mut color = source.color;
            color[3] = (color[3] as f64 - *rate as f64 * delta as f64).max(0.) as u8;
            source.color(color);
        }
        *remaining -= delta as f64;
        *remaining <= 0.
    }
}

pub(crate) struct ObjectEffect {
    definition: Rc<Definition>,
    factory: Rc<dyn ComponentFactory>,
    active: Option<Instance>,
    retiring: Vec<Instance>,
    idle: Vec<Instance>,
    serial: usize,
}

impl Drop for ObjectEffect {
    fn drop(&mut self) {
        for instance in self.active.iter().chain(&self.retiring).chain(&self.idle) {
            instance.hide();
        }
    }
}

impl ObjectEffect {
    pub(crate) fn load(entry: &GobEntry, kind: u32, loader: &AssetLoader) -> Option<Self> {
        if !metadata(entry, kind) || !loader.component_factory().supports_pal4_effects() {
            return None;
        }
        let definition = match Definition::load(loader) {
            Ok(definition) => definition,
            Err(error) => {
                log::warn!("PAL4 H_168 rejected: {error:#}");
                return None;
            }
        };
        Some(Self {
            definition: Rc::new(definition),
            factory: loader.component_factory(),
            active: None,
            retiring: Vec::new(),
            idle: Vec::new(),
            serial: 0,
        })
    }

    pub(crate) fn set_active(
        &mut self,
        scene: &ComRc<IScene>,
        owner: &ComRc<IEntity>,
        active: bool,
    ) {
        let frame = *owner.transform().borrow().matrix();
        if let Some(mut instance) = self.active.take() {
            if active {
                instance.hide();
                self.idle.push(instance);
            } else {
                instance.detach(frame);
                self.retiring.push(instance);
            }
        }
        if active {
            let mut instance = self.idle.pop().unwrap_or_else(|| {
                self.serial += 1;
                Instance::new(
                    self.definition.clone(),
                    &self.factory,
                    scene,
                    &format!("effect:{}:{}", owner.name(), self.serial),
                )
            });
            instance.restart(frame);
            self.active = Some(instance);
        }
    }

    pub(crate) fn advance(&mut self, delta: f32, owner: &ComRc<IEntity>) {
        if !delta.is_finite() || delta < 0. {
            return;
        }
        if let Some(instance) = &mut self.active {
            instance.advance(delta, *owner.transform().borrow().matrix());
        }
        let mut index = 0;
        while index < self.retiring.len() {
            if self.retiring[index].retire(delta) {
                let instance = self.retiring.remove(index);
                instance.hide();
                // Reuse hidden draws: queued frames retain the same backend resources.
                self.idle.push(instance);
            } else {
                index += 1;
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
        if component.effect.borrow().is_some() {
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
            if component
                .inner::<Pal4ObjectComponent>()
                .effect
                .borrow()
                .is_none()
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
mod tests {
    use super::*;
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

    #[derive(Default)]
    struct Factory(RefCell<Vec<Rc<MemoryObject>>>);
    impl ComponentFactory for Factory {
        fn create_texture(&self, _: &TextureDef) -> Box<dyn Texture> {
            unreachable!()
        }
        fn create_imgui_texture(
            &self,
            _: &[u8],
            _: u32,
            _: u32,
            _: u32,
            _: Option<imgui::TextureId>,
        ) -> (Box<dyn Texture>, imgui::TextureId) {
            unreachable!()
        }
        fn remove_imgui_texture(&self, _: Option<imgui::TextureId>) {
            unreachable!()
        }
        fn create_video_player(&self) -> Box<VideoPlayer> {
            unreachable!()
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
            assert_eq!(indices, [0, 1, 2, 1, 3, 2]);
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
            definition: Rc::new(Definition {
                plan,
                strips,
                trail_count: 4,
            }),
            factory: factory.clone(),
            active: None,
            retiring: vec![],
            idle: vec![],
            serial: 0,
        };
        (
            effect,
            CoreScene::create(),
            CoreEntity::create("mark".into(), true),
            factory,
        )
    }

    fn same_frame(left: &Mat44, right: &Mat44) {
        for row in 0..4 {
            for column in 0..4 {
                assert!((left[row][column] - right[row][column]).abs() < 0.0001);
            }
        }
    }

    #[test]
    fn source_vertices_use_native_xy_plane_uvs_and_instance_colors() {
        let (mut effect, scene, owner, factory) = fixture();
        effect.set_active(&scene, &owner, true);
        effect.advance(0.1, &owner);
        let active = effect.active.as_mut().unwrap();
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
    fn stop_removes_trails_and_fades_detached_quantized_sources_while_owner_is_disabled() {
        let (mut effect, scene, owner, factory) = fixture();
        effect.set_active(&scene, &owner, true);
        effect.advance(0.1, &owner);
        effect.advance(0.1, &owner);
        assert!(effect.active.as_ref().unwrap().ghosts[0].entity.visible());
        let trail_frame = *effect.active.as_ref().unwrap().ghosts[0]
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
            effect.active.as_ref().unwrap().ghosts[0]
                .entity
                .transform()
                .borrow()
                .matrix(),
            &trail_frame,
        );
        let frozen = *effect.active.as_ref().unwrap().objects.sources[0]
            .entity
            .transform()
            .borrow()
            .matrix();
        effect.set_active(&scene, &owner, false);
        assert!(
            effect.retiring[0]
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
        let source = &effect.retiring[0].objects.sources[0];
        assert!(source.entity.visible());
        assert_eq!(source.color[3], 83);
        same_frame(source.entity.transform().borrow().matrix(), &frozen);
        for _ in 0..7 {
            effect.advance(0.1, &owner);
        }
        assert!(effect.retiring.is_empty());
        assert_eq!(effect.idle.len(), 1);
        assert!(
            effect.idle[0]
                .objects
                .sources
                .iter()
                .all(|source| !source.entity.visible())
        );
        effect.set_active(&scene, &owner, true);
        assert_eq!(factory.0.borrow().len(), 6);
        assert_eq!(
            effect.active.as_ref().unwrap().objects.sources[0].color[3],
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
        assert!(effect.active.as_ref().unwrap().tasks.trails().is_empty());
        assert_eq!(effect.active.as_ref().unwrap().objects.rotation[0], 0.);
        assert_eq!(factory.0.borrow().len(), 6);
        effect.advance(0.1, &owner);
        effect.set_active(&scene, &owner, false);
        effect.set_active(&scene, &owner, true);
        assert_eq!(effect.retiring.len(), 1);
        assert_eq!(factory.0.borrow().len(), 12);
        effect.advance(0.1, &owner);
        assert_eq!(
            effect.active.as_ref().unwrap().objects.sources[0].color[3],
            100
        );
        assert_eq!(effect.retiring[0].objects.sources[0].color[3], 87);
        effect.advance(0.1, &owner);
        assert_eq!(
            effect.retiring[0].objects.sources[0].color[3], 74,
            "fade truncates the current alpha each tick, not an elapsed-time interpolation"
        );
        effect.set_active(&scene, &owner, false);
        effect.advance(0.8, &owner);
        assert!(effect.active.is_none() && effect.retiring.is_empty());
        assert_eq!(effect.idle.len(), 2);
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
        assert!(effect.active.as_ref().unwrap().ghosts[0].entity.visible());
        assert!(effect.retiring[0].objects.sources[0].entity.visible());
        let roots: Vec<_> = effect
            .active
            .iter()
            .chain(&effect.retiring)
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

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn original_h168_strips_textures_and_m17_effect_metadata_are_admitted_but_other_shapes_are_not()
    {
        use fileformats::{binrw::BinRead, pal4::gob::GobFile};
        let vfs = packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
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
        let gob = GobFile::read(&mut std::io::Cursor::new(
            vfs.read_to_end("/gamedata/scenedata/M17/5/GameObjs.gob")
                .unwrap(),
        ))
        .unwrap();
        let mut count = 0;
        for (entry, kind) in gob.entries.iter().zip(&gob.header.object_types) {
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
                *component.inner::<Pal4ObjectComponent>().effect.borrow_mut() = Some(fixture().0);
                let scene = super::super::scene::Pal4Scene::new_empty();
                scene.scene.add_entity(entity.clone());
                assert!(scene.activate_object(&entity.name(), true).is_some());
                assert!(entity.visible() && entity.enabled());
                assert!(scene.activate_object(&entity.name(), false).is_some());
                assert!(!entity.visible() && !entity.enabled());
                assert_eq!(
                    component
                        .inner::<Pal4ObjectComponent>()
                        .effect
                        .borrow()
                        .as_ref()
                        .unwrap()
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
}
