use std::{cell::Cell, rc::Rc};

use crosscom::ComRc;
use fileformats::pal4::gob::{GobFixedProperty as Fixed, GobObjectType, GobProperty};
use radiance::{
    comdef::{
        IAnimatedMeshComponent, IEntity, IEntityExt, ISkinnedMeshComponent, IStaticMeshComponent,
    },
    components::mesh::{StaticMeshComponent, skinned_mesh::SkinnedMeshComponent},
};

use super::{
    object_component::Pal4ObjectComponent, scene::object_component, vm_context::Pal4VmContext,
};

pub(super) struct Model {
    meshes: Vec<Mesh>,
}

pub(super) struct GenericResearchFade {
    entity: ComRc<IEntity>,
    model: Option<Model>,
    elapsed: f32,
}

impl GenericResearchFade {
    fn advance(&mut self, delta_sec: f32) -> bool {
        // Retirement compares the wider sum; modulation uses the stored f32.
        let elapsed = f64::from(self.elapsed) + f64::from(delta_sec);
        self.elapsed = (elapsed as f32).min(1.);
        let channel = ((1. - f64::from(self.elapsed)) * 255.).round() as u8;
        if self
            .model
            .as_ref()
            .is_some_and(|model| !model.set_color(Some([channel; 4])))
        {
            log::warn!(
                "PAL4 generic GOB '{}': opacity update failed",
                self.entity.name()
            );
            self.model = None;
        }
        elapsed > 1.
    }
}

enum Mesh {
    Static(ComRc<IStaticMeshComponent>),
    Skinned(ComRc<ISkinnedMeshComponent>),
}

impl Mesh {
    fn color_override(&self) -> Option<[u8; 4]> {
        match self {
            Self::Static(mesh) => mesh.inner::<StaticMeshComponent>().color_override(),
            Self::Skinned(mesh) => mesh.inner::<SkinnedMeshComponent>().color_override(),
        }
    }

    fn set_color_override(&self, color: Option<[u8; 4]>) -> bool {
        match self {
            Self::Static(mesh) => mesh
                .inner::<StaticMeshComponent>()
                .set_color_override(color),
            Self::Skinned(mesh) => mesh
                .inner::<SkinnedMeshComponent>()
                .set_color_override(color),
        }
    }
}

pub(crate) fn supported(entity: &ComRc<IEntity>) -> bool {
    Model::new(entity).is_some()
}

impl Model {
    fn new(entity: &ComRc<IEntity>) -> Option<Self> {
        Self::collect(entity, false)
    }

    pub(super) fn new_clump(entity: &ComRc<IEntity>) -> Option<Self> {
        Self::collect(entity, true)
    }

    fn collect(entity: &ComRc<IEntity>, allow_skinned: bool) -> Option<Self> {
        fn collect(
            entity: &ComRc<IEntity>,
            meshes: &mut Vec<Mesh>,
            allow_skinned: bool,
        ) -> Option<()> {
            if entity
                .get_component(IAnimatedMeshComponent::uuid())
                .is_some()
            {
                return None;
            }
            if let Some(mesh) = entity.get_component(ISkinnedMeshComponent::uuid()) {
                if !allow_skinned {
                    return None;
                }
                let mesh = mesh.query_interface::<ISkinnedMeshComponent>()?;
                if !mesh
                    .inner::<SkinnedMeshComponent>()
                    .supports_color_override()
                {
                    return None;
                }
                meshes.push(Mesh::Skinned(mesh));
            }
            if let Some(mesh) = entity.get_component(IStaticMeshComponent::uuid()) {
                let mesh = mesh.query_interface::<IStaticMeshComponent>()?;
                let inner = mesh.inner::<StaticMeshComponent>();
                if !inner.supports_color_override() {
                    return None;
                }
                if inner
                    .get_geometries()
                    .iter()
                    .any(|geometry| !geometry.indices.is_empty())
                {
                    meshes.push(Mesh::Static(mesh));
                }
            }
            for child in entity.children() {
                collect(&child, meshes, allow_skinned)?;
            }
            Some(())
        }
        let mut meshes = vec![];
        collect(entity, &mut meshes, allow_skinned)?;
        (!meshes.is_empty()).then_some(Self { meshes })
    }

    pub(super) fn color(&self, alpha: u8) -> bool {
        self.set_color(Some([255, 255, 255, alpha]))
    }

    pub(super) fn set_color(&self, color: Option<[u8; 4]>) -> bool {
        let previous: Vec<_> = self.meshes.iter().map(Mesh::color_override).collect();
        for (index, mesh) in self.meshes.iter().enumerate() {
            if !mesh.set_color_override(color) {
                for (mesh, color) in self.meshes[..index].iter().zip(previous) {
                    mesh.set_color_override(color);
                }
                return false;
            }
        }
        true
    }

    #[cfg(test)]
    pub(super) fn has_color(&self, color: Option<[u8; 4]>) -> bool {
        self.meshes
            .iter()
            .all(|mesh| mesh.color_override() == color)
    }
}

struct Clock {
    duration: f32,
    elapsed: f32,
    out: bool,
}

struct Sample {
    alpha: Option<u8>,
    finished: bool,
    hide: bool,
}

pub(super) fn linear_blend_alpha(elapsed: f64, duration: f32, out: bool) -> u8 {
    // The native interpolation helper receives the ratio as a stored float.
    let ratio = (elapsed / f64::from(duration)) as f32 as f64;
    if out {
        ((1. - ratio) * 255.) as u8
    } else {
        (ratio * 255.) as u8
    }
}

impl Clock {
    fn advance(&mut self, delta: f32, active: bool) -> Sample {
        if self.out && (self.duration <= 0. || !active) {
            return Sample {
                alpha: None,
                finished: true,
                hide: false,
            };
        }
        // Native stores elapsed as f32 but compares/divides its unrounded x87 sum.
        let elapsed = self.elapsed as f64 + delta as f64;
        self.elapsed = elapsed as f32;
        if elapsed >= self.duration as f64 {
            self.elapsed = self.duration;
            return Sample {
                alpha: Some(255),
                finished: true,
                hide: self.out,
            };
        }
        Sample {
            alpha: Some(linear_blend_alpha(elapsed, self.duration, self.out)),
            finished: false,
            hide: false,
        }
    }
}

pub(super) struct ObjectBlend {
    entity: ComRc<IEntity>,
    model: Option<Model>,
    clock: Clock,
    completed: Rc<Cell<bool>>,
}

impl ObjectBlend {
    fn new(entity: ComRc<IEntity>, duration: f32, out: bool) -> Option<Self> {
        let model = if object_component(&entity).is_some_and(|component| {
            component.inner::<Pal4ObjectComponent>().object_type() == GobObjectType::EFFECT
        }) {
            // EFFECT clumps are not rendered, even when they name a real model.
            None
        } else {
            let model = Model::new(&entity)?;
            if !model.color(if out { 255 } else { 0 }) {
                return None;
            }
            Some(model)
        };
        Some(Self {
            entity,
            model,
            clock: Clock {
                duration,
                elapsed: 0.,
                out,
            },
            completed: Rc::new(Cell::new(false)),
        })
    }

    fn advance(&mut self, delta: f32) -> Sample {
        let active = object_component(&self.entity).map_or_else(
            || self.entity.enabled(),
            |component| component.inner::<Pal4ObjectComponent>().active.get(),
        );
        let mut sample = self.clock.advance(delta, active);
        if let Some((model, alpha)) = self.model.as_ref().zip(sample.alpha)
            && !model.color(alpha)
        {
            log::warn!(
                "Object blend '{}' lost renderer support",
                self.entity.name()
            );
            sample.finished = true;
            sample.hide = false;
        }
        self.completed.set(sample.finished);
        sample
    }
}

impl Drop for ObjectBlend {
    fn drop(&mut self) {
        self.completed.set(true);
    }
}

impl Pal4VmContext {
    pub(crate) fn blend_object(
        &mut self,
        name: &str,
        duration: f32,
        out: bool,
    ) -> Option<Rc<Cell<bool>>> {
        if !duration.is_finite() {
            return None;
        }
        let entity = self.scene.borrow().get_object(name)?;
        let Some(blend) = ObjectBlend::new(entity.clone(), duration, out) else {
            log::warn!("Object blend '{name}' is unsupported; retaining the visibility fallback");
            self.enable_object(name, !out);
            return None;
        };
        if !out {
            if blend.model.is_none() {
                self.scene.borrow().enable_object(name, false);
            }
            self.enable_object(name, true);
        }
        if blend.model.is_some()
            && object_component(&entity).is_some_and(|component| {
                component
                    .inner::<Pal4ObjectComponent>()
                    .entry()
                    .get_property(Fixed::STORE)
                    .and_then(GobProperty::value_i32)
                    == Some(1)
            })
        {
            let key = self.reward_key(&entity);
            let active = self.scene.borrow().object_active(name);
            self.persistent_state_mut()
                .set_model_activation(key, active);
        }
        let completed = blend.completed.clone();
        self.object_blends.push(blend);
        Some(completed)
    }

    pub(crate) fn tick_object_blends(&mut self, delta: f32) {
        if !delta.is_finite() || delta < 0. {
            return;
        }
        // Untagged native blend tasks coexist, writing the same clump in insertion order.
        let mut blends = std::mem::take(&mut self.object_blends);
        blends.retain_mut(|blend| {
            let sample = blend.advance(delta);
            if sample.hide {
                let name = blend.entity.name();
                let current = self.scene.borrow().get_object(&name);
                if current.is_some_and(|object| object.ptr_value() == blend.entity.ptr_value()) {
                    self.enable_object(&name, false);
                } else {
                    // Do not apply scene activation or persistence to a replacement.
                    blend.entity.set_visible(false);
                    blend.entity.set_enabled(false);
                }
            }
            !sample.finished
        });
        self.object_blends = blends;
    }

    pub(crate) fn object_blend_running(&self) -> bool {
        !self.object_blends.is_empty()
    }

    pub(super) fn queue_generic_research_fade(&mut self, entity: &ComRc<IEntity>, active: bool) {
        if active
            && !self
                .generic_research_fades
                .iter()
                .any(|fade| fade.entity.name() == entity.name())
        {
            self.generic_research_fades.push(GenericResearchFade {
                entity: entity.clone(),
                model: Model::new_clump(entity),
                elapsed: 0.,
            });
        }
    }

    pub(super) fn tick_generic_research_fades(&mut self, delta_sec: f32) {
        if !delta_sec.is_finite() || delta_sec < 0. {
            return;
        }
        let mut fades = std::mem::take(&mut self.generic_research_fades);
        fades.retain_mut(|fade| {
            if !object_component(&fade.entity)
                .is_some_and(|component| component.inner::<Pal4ObjectComponent>().active.get())
            {
                return false;
            }
            if !fade.advance(delta_sec) {
                return true;
            }
            self.enable_object(&fade.entity.name(), false);
            false
        });
        self.generic_research_fades = fades;
    }

    fn stored_generic(entity: &ComRc<IEntity>) -> bool {
        if super::mechanisms::stored_flag_activation_target(entity) {
            return false;
        }
        object_component(entity).is_some_and(|component| {
            let component = component.inner::<Pal4ObjectComponent>();
            component.object_type() == GobObjectType::GENERIC
                && component.generic_stores_activation()
        })
    }

    pub(crate) fn persist_model_activation(&self, entity: &ComRc<IEntity>) {
        let key = self.reward_key(entity);
        if Self::stored_generic(entity) || self.persistent_state().model_activation(&key).is_some() {
            let active = object_component(entity).map_or_else(
                || entity.enabled(),
                |component| component.inner::<Pal4ObjectComponent>().active.get(),
            );
            self.persistent_state_mut()
                .set_model_activation(key, active);
        }
    }

    pub(crate) fn restore_model_activations(&self) {
        let scene = self.scene.borrow();
        for entity in scene.object_entities() {
            let Some(active) = self
                .persistent_state()
                .model_activation(&self.reward_key(&entity))
            else {
                continue;
            };
            if Self::stored_generic(&entity)
                || (Model::new(&entity).is_some()
                    && object_component(&entity).is_some_and(|component| {
                        component
                            .inner::<Pal4ObjectComponent>()
                            .entry()
                            .get_property(Fixed::STORE)
                            .and_then(GobProperty::value_i32)
                            == Some(1)
                    }))
            {
                scene.enable_object(&entity.name(), active);
            }
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use radiance::{
        comdef::{IComponent, IComponentImpl},
        components::mesh::Geometry,
        rendering::{
            BlendMode, ComponentFactory, GRADIENT_Y_PROGRAM, MaterialDef, RenderObject,
            RenderObjectHandle, RenderTarget, RenderingComponent, TEXTURED_LIGHTMAP_PROGRAM,
            TEXTURED_NO_LIGHT_PROGRAM, Texture, TextureDef, VertexBuffer, VertexComponents,
            VideoPlayer,
        },
        scene::CoreEntity,
    };
    use std::cell::{RefCell, RefMut};

    #[derive(Default)]
    pub(in crate::openpal4) struct Factory(RefCell<Vec<Rc<Draw>>>, bool, bool);

    struct Draw {
        color: Cell<Option<[u8; 4]>>,
        shared_clip: Cell<Option<radiance::rendering::SharedColorCameraClip>>,
        eft_material: Option<Box<MaterialDef>>,
        #[cfg(target_os = "windows")]
        eft_geometry: Option<Box<(RefCell<VertexBuffer>, Vec<u32>)>>,
        reject: bool,
        updates: Cell<usize>,
    }

    impl Factory {
        pub(in crate::openpal4) fn capturing_eft_geometry() -> Self {
            Self(RefCell::default(), true, false)
        }

        pub(in crate::openpal4) fn recording_camera_clip() -> Self {
            Self(RefCell::default(), false, true)
        }

        pub(in crate::openpal4) fn shared_camera_clip(
            &self,
            handle: &RenderObjectHandle,
        ) -> Option<([f32; 3], f32)> {
            self.find_draw(handle)?
                .shared_clip
                .get()
                .map(|clip| (clip.center, clip.distance))
        }

        fn find_draw(&self, handle: &RenderObjectHandle) -> Option<Rc<Draw>> {
            self.0
                .borrow()
                .iter()
                .find(|draw| std::ptr::addr_eq(draw.as_ref() as &dyn RenderObject, handle.as_dyn()))
                .cloned()
        }

        pub(in crate::openpal4) fn eft_material(
            &self,
            handle: &RenderObjectHandle,
        ) -> Option<MaterialDef> {
            self.find_draw(handle)?.eft_material.as_deref().cloned()
        }

        #[cfg(target_os = "windows")]
        pub(in crate::openpal4) fn eft_geometry(
            &self,
            handle: &RenderObjectHandle,
        ) -> Option<(Vec<radiance::math::Vec3>, Vec<u32>)> {
            let draw = self.find_draw(handle)?;
            let (vertices, indices) = draw.eft_geometry.as_deref()?;
            let vertices = vertices.borrow();
            let points = (0..vertices.count())
                .map(|index| vertices.position(index).cloned())
                .collect::<Option<_>>()?;
            Some((points, indices.clone()))
        }
    }

    impl RenderObject for Draw {
        fn update_vertices(&self, _update: &dyn Fn(RefMut<VertexBuffer>)) {
            #[cfg(target_os = "windows")]
            if let Some((vertices, _)) = self.eft_geometry.as_deref() {
                _update(vertices.borrow_mut());
            }
            self.updates.set(self.updates.get() + 1);
        }
        fn set_color_override(&self, color: Option<[u8; 4]>) -> bool {
            if self.reject && color.is_some() {
                return false;
            }
            self.color.set(color);
            true
        }
        fn set_camera_clip_shared_color(
            &self,
            clip: Option<radiance::rendering::SharedColorCameraClip>,
        ) -> bool {
            match (self.shared_clip.replace(clip), clip) {
                (Some(clip), None) | (None, Some(clip)) => {
                    self.color.set(Some(clip.policy.reset_color));
                }
                _ => {}
            }
            true
        }
    }

    impl ComponentFactory for Factory {
        fn supports_camera_clip(&self) -> bool {
            self.2
        }

        fn supports_program(&self, _desc: &radiance::rendering::ProgramDesc) -> bool {
            true
        }

        fn supports_color_override(&self, material: &MaterialDef) -> bool {
            let supported = material.program() == &TEXTURED_NO_LIGHT_PROGRAM
                || material.program() == &TEXTURED_LIGHTMAP_PROGRAM;
            #[cfg(vulkan)]
            let supported = supported
                || material.program() == &crate::programs::PAL4_ACTOR_LIT_PROGRAM
                || material.program() == &crate::programs::PAL4_PROP_PRELIT_PROGRAM
                || material.program() == &crate::programs::PAL4_ENVIRONMENT_PROGRAM
                || material.program() == &crate::programs::PAL4_BUMP_REFLECTION_PROGRAM;
            supported
                && matches!(
                    material.blend(),
                    BlendMode::Opaque
                        | BlendMode::AlphaTest
                        | BlendMode::AlphaBlend
                        | BlendMode::Additive
                )
                && material.params().tint[3] == 1.
        }
        fn create_render_object(
            &self,
            _vertices: VertexBuffer,
            _indices: Vec<u32>,
            material: &MaterialDef,
            _: bool,
        ) -> RenderObjectHandle {
            let draw = Rc::new(Draw {
                color: Cell::new(None),
                shared_clip: Cell::new(None),
                eft_material: ((cfg!(target_os = "windows") || self.1)
                    && material.program() == &crate::programs::PAL4_EFFECT_PROGRAM)
                    .then(|| Box::new(material.clone())),
                #[cfg(target_os = "windows")]
                eft_geometry: (self.1
                    && material.program() == &crate::programs::PAL4_EFFECT_PROGRAM)
                    .then(|| Box::new((RefCell::new(_vertices), _indices))),
                reject: material.debug_name() == "reject",
                updates: Cell::new(0),
            });
            self.0.borrow_mut().push(draw.clone());
            RenderObjectHandle::from_dyn(draw)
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
        fn create_texture(&self, _: &TextureDef) -> Box<dyn Texture> {
            unreachable!()
        }
        fn create_imgui_texture(
            &self,
            data: &[u8],
            stride: u32,
            width: u32,
            height: u32,
            existing: Option<imgui::TextureId>,
        ) -> (Box<dyn Texture>, imgui::TextureId) {
            crate::openpal4::platforms::tests::UnrenderedFactory(false)
                .create_imgui_texture(data, stride, width, height, existing)
        }
        fn remove_imgui_texture(&self, _: Option<imgui::TextureId>) {}
        fn create_video_player(&self) -> Box<VideoPlayer> {
            Box::new(VideoPlayer::new())
        }
        fn create_render_target(&self, _: u32, _: u32) -> Box<dyn RenderTarget> {
            unreachable!()
        }
    }

    fn mesh(
        root: &ComRc<IEntity>,
        material: MaterialDef,
        factory: &Rc<Factory>,
    ) -> ComRc<IStaticMeshComponent> {
        let entity = CoreEntity::create("blend geometry".into(), true);
        root.attach(entity.clone());
        let mesh: ComRc<IStaticMeshComponent> = ComRc::from_object(StaticMeshComponent::new(
            entity.clone(),
            vec![Geometry {
                vertices: VertexBuffer::new(
                    VertexComponents::POSITION | VertexComponents::TEXCOORD,
                    3,
                ),
                indices: vec![0, 1, 2],
                material,
            }],
            factory.clone(),
        ));
        entity.add_component(
            IStaticMeshComponent::uuid(),
            mesh.query_interface::<IComponent>().unwrap(),
        );
        mesh.inner::<StaticMeshComponent>().on_loading();
        mesh
    }

    fn material() -> MaterialDef {
        MaterialDef::builder(&TEXTURED_NO_LIGHT_PROGRAM).build()
    }

    #[test]
    fn generic_examine_fade_modulates_through_equality_before_removal() {
        let entity = CoreEntity::create("light".into(), true);
        let factory = Rc::new(Factory::default());
        let geometry = mesh(&entity, material(), &factory);
        let mut fade = GenericResearchFade {
            model: Model::new_clump(&entity),
            entity,
            elapsed: 0.,
        };
        for (dt, channel, finished) in [
            (0.25, 191, false),
            (0.25, 128, false),
            (0.50, 0, false),
            (0., 0, false),
            (0.001, 0, true),
        ] {
            assert_eq!(fade.advance(dt), finished);
            assert_eq!(
                geometry.inner::<StaticMeshComponent>().color_override(),
                Some([channel; 4]),
            );
        }

        fade.elapsed = 0.;
        assert!(!fade.advance(0.1));
        assert_eq!(
            geometry.inner::<StaticMeshComponent>().color_override(),
            Some([229; 4]),
        );

        fade.elapsed = f32::from_bits(1_f32.to_bits() - 1);
        assert!(!fade.advance(f32::EPSILON / 4.));
        assert_eq!(fade.elapsed, 1.);
        assert!(!fade.advance(0.));
        assert!(fade.advance(f32::EPSILON / 8.));
        assert_eq!(
            geometry.inner::<StaticMeshComponent>().color_override(),
            Some([0; 4]),
        );
    }

    #[test]
    fn clump_colors_are_instance_local_survive_mesh_recreation_and_wait_per_task() {
        let root = CoreEntity::create("fading".into(), true);
        let sibling = CoreEntity::create("unchanged".into(), true);
        let definition = material();
        let factory = Rc::new(Factory::default());
        let faded = mesh(&root, definition.clone(), &factory);
        let untouched = mesh(&sibling, definition, &factory);
        let mut out = ObjectBlend::new(root.clone(), 1., true).unwrap();
        let wait_out = out.completed.clone();
        assert_eq!(
            faded.inner::<StaticMeshComponent>().color_override(),
            Some([255; 4])
        );
        assert!(!wait_out.get());
        out.advance(0.25);
        assert_eq!(
            faded.inner::<StaticMeshComponent>().color_override(),
            Some([255, 255, 255, 191])
        );
        assert_eq!(
            untouched.inner::<StaticMeshComponent>().color_override(),
            None
        );
        assert_eq!(
            faded.inner::<StaticMeshComponent>().get_geometries()[0]
                .material
                .params()
                .tint,
            [1.; 4]
        );
        let mut fade_in = ObjectBlend::new(root, 2., false).unwrap();
        let wait_in = fade_in.completed.clone();
        assert_eq!(
            faded.inner::<StaticMeshComponent>().color_override(),
            Some([255, 255, 255, 0])
        );
        out.advance(0.25);
        fade_in.advance(0.25);
        assert_eq!(
            faded.inner::<StaticMeshComponent>().color_override(),
            Some([255, 255, 255, 31])
        );
        faded.inner::<StaticMeshComponent>().on_loading();
        assert_eq!(
            factory.0.borrow().last().unwrap().color.get(),
            Some([255, 255, 255, 31])
        );
        assert_eq!(factory.0.borrow()[1].color.get(), None);
        assert!(out.advance(0.5).hide);
        assert!(wait_out.get() && !wait_in.get());
        fade_in.entity.set_enabled(false);
        assert!(!fade_in.advance(0.25).finished);
        drop(fade_in);
        assert!(
            wait_in.get(),
            "scene/task teardown cannot strand a waiting continuation"
        );
    }

    #[test]
    fn unsupported_clump_or_backend_cannot_partially_tint_earlier_meshes() {
        let root = CoreEntity::create("atomic clump".into(), true);
        let factory = Rc::new(Factory::default());
        let first = mesh(&root, material(), &factory);
        first
            .inner::<StaticMeshComponent>()
            .set_color_override(Some([12, 34, 56, 78]));
        let second = mesh(&root, material().with_debug_name("reject"), &factory);
        assert!(ObjectBlend::new(root, 1., true).is_none());
        assert_eq!(
            first.inner::<StaticMeshComponent>().color_override(),
            Some([12, 34, 56, 78])
        );
        assert_eq!(second.inner::<StaticMeshComponent>().color_override(), None);
        let root = CoreEntity::create("unsupported shader".into(), true);
        let first = mesh(&root, material(), &factory);
        mesh(
            &root,
            MaterialDef::builder(&GRADIENT_Y_PROGRAM).build(),
            &factory,
        );
        assert!(ObjectBlend::new(root, 1., false).is_none());
        assert_eq!(first.inner::<StaticMeshComponent>().color_override(), None);
    }

    #[test]
    fn eft_clump_rgba_reaches_nested_meshes_without_mutating_sibling_materials() {
        let root = CoreEntity::create("EFT clump".into(), true);
        let child = CoreEntity::create("nested frame".into(), true);
        let sibling = CoreEntity::create("other EFT instance".into(), true);
        root.attach(child.clone());
        let factory = Rc::new(Factory::default());
        let definition = material();
        let first = mesh(&root, definition.clone(), &factory);
        let second = mesh(&child, definition.clone(), &factory);
        let untouched = mesh(&sibling, definition, &factory);
        let model = Model::new(&root).unwrap();
        let rgba = [51, 102, 153, 127];
        assert!(model.set_color(Some(rgba)));
        assert_eq!(factory.0.borrow()[0].color.get(), Some(rgba));
        assert_eq!(factory.0.borrow()[1].color.get(), Some(rgba));
        assert_eq!(factory.0.borrow()[2].color.get(), None);
        assert_eq!(
            first.inner::<StaticMeshComponent>().get_geometries()[0]
                .material
                .params()
                .tint,
            [1.; 4],
        );
        first.inner::<StaticMeshComponent>().on_loading();
        assert_eq!(factory.0.borrow().last().unwrap().color.get(), Some(rgba));
        assert!(model.set_color(None));
        for mesh in [first, second, untouched] {
            assert_eq!(mesh.inner::<StaticMeshComponent>().color_override(), None);
        }
        assert_eq!(factory.0.borrow().last().unwrap().color.get(), None);
    }

    #[test]
    fn eft_clump_color_supports_skin_recreation_and_mixed_mesh_rollback() {
        use radiance::components::mesh::skinned_mesh::ArmatureComponent;

        fn skin(
            root: &ComRc<IEntity>,
            material: MaterialDef,
            factory: &Rc<Factory>,
        ) -> ComRc<ISkinnedMeshComponent> {
            let entity = CoreEntity::create("EFT skin".into(), true);
            root.attach(entity.clone());
            let armature = ComRc::from_object(ArmatureComponent::new(
                entity.clone(),
                entity.clone(),
                vec![],
            ));
            let mesh: ComRc<ISkinnedMeshComponent> =
                ComRc::from_object(SkinnedMeshComponent::new_atomic(
                    entity.clone(),
                    factory.clone(),
                    [material.clone(), material]
                        .map(|material| Geometry {
                            vertices: VertexBuffer::new(VertexComponents::POSITION, 1),
                            indices: vec![0],
                            material,
                        })
                        .into(),
                    armature,
                    vec![],
                    vec![],
                    vec![],
                ));
            entity.add_component(
                ISkinnedMeshComponent::uuid(),
                mesh.query_interface::<IComponent>().unwrap(),
            );
            mesh.inner::<SkinnedMeshComponent>().on_loading();
            mesh
        }

        let root = CoreEntity::create("mixed EFT clump".into(), true);
        let factory = Rc::new(Factory::default());
        let first = mesh(&root, material(), &factory);
        let skinned = skin(&root, material(), &factory);
        assert!(Model::new(&root).is_none());
        let model = Model::new_clump(&root).unwrap();
        let rgba = [51, 102, 153, 127];
        assert!(model.set_color(Some(rgba)));
        let skinned = skinned.inner::<SkinnedMeshComponent>();
        assert_eq!(skinned.color_override(), Some(rgba));
        skinned.on_loading();
        let draws = factory.0.borrow();
        let [first_subset, second_subset] = &draws[draws.len() - 2..] else {
            unreachable!();
        };
        assert_eq!(first_subset.color.get(), Some(rgba));
        assert_eq!(second_subset.color.get(), Some(rgba));
        skinned.on_updating(0.1);
        assert_eq!(first_subset.updates.get(), 1);
        assert_eq!(second_subset.updates.get(), 1);
        assert_eq!(skinned.color_override(), Some(rgba));
        assert!(model.set_color(None));
        assert_eq!(skinned.color_override(), None);
        assert_eq!(first_subset.color.get(), None);
        assert_eq!(second_subset.color.get(), None);
        drop(draws);
        skin(&root, material().with_debug_name("reject"), &factory);
        let model = Model::new_clump(&root).unwrap();
        assert!(!model.set_color(Some(rgba)));
        assert_eq!(first.inner::<StaticMeshComponent>().color_override(), None);
        assert_eq!(skinned.color_override(), None);
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn original_eft_clump_materials_accept_instance_local_rgba() {
        use fileformats::pal4::eft::{EftEffect, EftFile, EftObjectKind};
        use std::collections::BTreeSet;

        fn collect(effect: &EftEffect, paths: &mut BTreeSet<String>) {
            for object in &effect.objects {
                match &object.kind {
                    EftObjectKind::Clump(clump) if !clump.dummy && !clump.file_name.is_empty() => {
                        paths.insert(clump.file_name.replace('\\', "/"));
                    }
                    EftObjectKind::SubEffect(child) => {
                        if let Some(effect) = child.effect.as_ref() {
                            collect(effect, paths);
                        }
                    }
                    _ => {}
                }
            }
        }

        let (root, loader) = original_eft_test_loader();
        let mut paths = BTreeSet::new();
        for entry in std::fs::read_dir(root.join("script")).unwrap() {
            let path = entry.unwrap().path();
            if !path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("eft"))
            {
                continue;
            }
            let bytes = std::fs::read(path).unwrap();
            collect(&EftFile::read(&bytes).unwrap().decode(), &mut paths);
        }
        let mut unresolved = Vec::new();
        for name in &paths {
            let Some(entity) = loader.load_effect_clump_rel(name) else {
                unresolved.push(name.as_str());
                continue;
            };
            let model = Model::new_clump(&entity)
                .unwrap_or_else(|| panic!("unsupported original EFT clump: {name}"));
            assert!(model.set_color(Some([53, 73, 253, 127])), "{name}");
            for mesh in &model.meshes {
                assert_eq!(mesh.color_override(), Some([53, 73, 253, 127]), "{name}");
                if let Mesh::Static(mesh) = mesh {
                    assert!(
                        mesh.inner::<StaticMeshComponent>()
                            .get_geometries()
                            .iter()
                            .all(|geometry| { geometry.material.params().tint == [1.; 4] }),
                        "{name}"
                    );
                }
            }
            assert!(model.set_color(None), "{name}");
            entity.unload();
            eprintln!("Verified original EFT clump material layout: {name}");
        }
        eprintln!(
            "Verified all {} available original runtime EFT clump layouts from {} references",
            paths.len() - unresolved.len(),
            paths.len()
        );
        assert!(paths.len() > unresolved.len());
        let known_missing = [
            "HY/JL_1/JL_Z01",
            "HY/JL_2/JL_Z02",
            "HY/JL_3/JL_Z03",
            "HY/JL_4/JL_Z04",
        ];
        assert!(
            unresolved.iter().all(|name| known_missing.contains(name)),
            "Unexpected unresolved EFT clumps: {unresolved:?}"
        );
    }

    fn original_eft_test_loader() -> (
        std::path::PathBuf,
        Rc<crate::openpal4::asset_loader::AssetLoader>,
    ) {
        let root = std::path::PathBuf::from(std::env::var("PAL4_ASSET_ROOT").unwrap())
            .join("gamedata/effect/Effect");
        let vfs = mini_fs::MiniFs::new(false)
            .mount("/gamedata/effect/Effect", mini_fs::LocalFs::new(&root));
        (root, eft_fixture_loader(vfs))
    }

    pub(in crate::openpal4) fn eft_fixture_loader(
        vfs: mini_fs::MiniFs,
    ) -> Rc<crate::openpal4::asset_loader::AssetLoader> {
        eft_fixture_loader_with_factory(vfs, Rc::new(Factory::default()))
    }

    pub(in crate::openpal4) fn eft_fixture_loader_with_factory(
        vfs: mini_fs::MiniFs,
        factory: Rc<dyn radiance::rendering::ComponentFactory>,
    ) -> Rc<crate::openpal4::asset_loader::AssetLoader> {
        use crate::openpal4::asset_loader::AssetLoader;
        use radiance::{
            audio::{AudioCustomDecoderSource, AudioEngine, AudioMemorySource},
            input::{Axis, AxisState, InputEngine, Key, KeyState},
        };

        struct UnusedServices;
        impl AudioEngine for UnusedServices {
            fn create_source(&self) -> Box<dyn AudioMemorySource> {
                unreachable!()
            }
            fn create_custom_decoder_source(&self) -> Box<dyn AudioCustomDecoderSource> {
                unreachable!()
            }
        }
        impl InputEngine for UnusedServices {
            fn get_key_state(&self, _: Key) -> KeyState {
                unreachable!()
            }
            fn get_axis_state(&self, _: Axis) -> AxisState {
                unreachable!()
            }
        }

        AssetLoader::new(
            factory,
            Rc::new(UnusedServices),
            Rc::new(RefCell::new(UnusedServices)),
            vfs,
        )
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn original_combat_effect_respects_its_half_probability_camera_gate() {
        use crate::openpal4::combat::eft_player::EftCombatPlayer;
        use radiance::{math::Vec3, scene::CoreScene};

        let (_, loader) = original_eft_test_loader();
        let scene = CoreScene::create();
        let anchor = Vec3::new(0.0, 0.0, 0.0);
        for (seed, allowed) in [(1, true), (0xc000, false)] {
            loader.crt_random().set_seed_override(Some(seed));
            let mut player = EftCombatPlayer::new();
            assert!(player.play("H_TH01.1", anchor, anchor, &scene, &loader));
            player.update(0.0);
            assert!(player.has_blocking_effect());
            assert_eq!(player.active_camera.is_some(), allowed, "seed {seed:#x}");
        }
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn original_final_hit_camera_tracks_the_defeated_actor_without_rotating_the_rig() {
        use crate::openpal4::combat::eft_player::EftCombatPlayer;
        use radiance::{
            math::Vec3,
            scene::{CoreEntity, CoreScene},
        };

        let (_, loader) = original_eft_test_loader();
        let scene = CoreScene::create();
        let monster = CoreEntity::create("defeated monster".into(), false);
        monster
            .transform()
            .borrow_mut()
            .rotate_axis_angle_local(&Vec3::UP, 1.0);

        for (name, eye, aim) in [
            ("CA43", [-182.0, 121.0, 390.0], [52.0, 92.0, -76.0]),
            ("CA44", [129.0, 121.0, 429.0], [52.0, 92.0, -76.0]),
            ("CA45", [-267.0, 22.0, 334.0], [52.0, 150.0, -12.0]),
        ] {
            monster
                .transform()
                .borrow_mut()
                .set_position(&Vec3::new(50.0, 5.0, 80.0));
            let mut player = EftCombatPlayer::new();
            assert!(player.play_final_hit("final_hit", name, &monster, &scene, &loader));
            monster
                .transform()
                .borrow_mut()
                .set_position(&Vec3::new(60.0, 25.0, 85.0));
            player.update(0.0);
            let pose = player
                .active_camera
                .unwrap_or_else(|| panic!("{name} camera did not start"));
            assert_eq!([pose.eye.x, pose.eye.y, pose.eye.z], eye, "{name}");
            assert_eq!(
                [pose.look_at.x, pose.look_at.y, pose.look_at.z],
                aim,
                "{name}"
            );
            if name == "CA45" {
                for _ in 0..3 {
                    player.update(0.25);
                    assert_eq!(player.active_camera.unwrap().eye.x, eye[0]);
                }
                player.update(0.25);
                let cut = player.active_camera.expect("CA45 second camera");
                assert_ne!(cut.eye.x, eye[0]);
                for _ in 0..12 {
                    player.update(0.25);
                    assert_ne!(player.active_camera.unwrap().eye.x, eye[0]);
                }
                player.update(0.25);
                let restored = player.active_camera.expect("CA45 restores its first shot");
                assert_eq!([restored.eye.x, restored.eye.y, restored.eye.z], eye);
            }
        }
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn original_eft_particles_emit_on_the_first_zero_delta_visible_update() {
        use crate::openpal4::combat::eft_player::EftCombatPlayer;
        use fileformats::pal4::eft::{EftFile, EftObjectKind};
        use radiance::{math::Vec3, scene::CoreScene};

        let (root, loader) = original_eft_test_loader();
        let effect = EftFile::read(&std::fs::read(root.join("script/H_077.eft")).unwrap())
            .unwrap()
            .decode();
        let EftObjectKind::Particle(initial_emitter) = &effect
            .objects
            .iter()
            .find(|object| object.label == "lz")
            .unwrap()
            .kind
        else {
            panic!("expected dust particle emitter");
        };
        assert_eq!(initial_emitter.emit_gap, 2.);
        assert!(initial_emitter.color_gradual);
        let scene = CoreScene::create();
        let mut player = EftCombatPlayer::new();
        assert!(player.play_looping_tagged(
            "initial-particle-burst",
            "H_077",
            Vec3::new(0., 0., 0.),
            Vec3::new(0., 0., 1.),
            &scene,
            &loader,
        ));
        scene.load();
        player.update(0.);
        scene.update(0.);
        let sprites = player.collect_sprites();
        assert!(!sprites.is_empty());
        assert!(sprites.iter().all(|sprite| {
            sprite.rgba.map(|v| (v * 255.).round() as u8) == initial_emitter.start_color
        }));
        player.update(0.);
        scene.update(0.);
        assert_eq!(player.collect_sprites().len(), sprites.len());
        player.stop_tag("initial-particle-burst");
        scene.unload();
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn original_eft_zero_gap_particles_emit_on_each_zero_delta_visible_update() {
        use crate::openpal4::combat::eft_player::EftCombatPlayer;
        use radiance::{math::Vec3, scene::CoreScene};

        let (_, loader) = original_eft_test_loader();
        loader.crt_random().set_seed_override(Some(1));
        let scene = CoreScene::create();
        let mut player = EftCombatPlayer::new();
        assert!(player.play_looping_tagged(
            "zero-gap-particles",
            "H_136",
            Vec3::new(0., 0., 0.),
            Vec3::new(0., 0., 1.),
            &scene,
            &loader,
        ));
        scene.load();
        player.update(0.);
        scene.update(0.);
        let initial_count = player.collect_sprites().len();
        assert!(initial_count > 0);
        player.update(0.);
        scene.update(0.);
        assert!(player.collect_sprites().len() > initial_count);
        player.stop_tag("zero-gap-particles");
        scene.unload();
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn original_eft_dummy_clumps_do_not_load_available_preview_models() {
        use crate::openpal4::combat::eft_player::EftCombatPlayer;
        use fileformats::pal4::eft::{EftFile, EftObjectKind};
        use radiance::{
            math::Vec3,
            scene::{CoreScene, ISceneExt},
        };

        let (root, loader) = original_eft_test_loader();
        for (name, model, dummy) in [("H_078", "JQ02", true), ("OM03", "OM03", false)] {
            let effect =
                EftFile::read(&std::fs::read(root.join(format!("script/{name}.eft"))).unwrap())
                    .unwrap()
                    .decode();
            assert!(
                effect.objects.iter().any(|object| matches!(
                    &object.kind, EftObjectKind::Clump(clump)
                    if clump.file_name.replace('\\', "/") == format!("HY/{model}/{model}") && clump.dummy == dummy
                )),
                "{name}"
            );
            let scene = CoreScene::create();
            let mut player = EftCombatPlayer::new();
            assert!(player.play_looping_tagged(
                "dummy-regression",
                name,
                Vec3::new(0., 0., 0.),
                Vec3::new(0., 0., 1.),
                &scene,
                &loader,
            ));
            scene.load();
            for delta in [0., 0.1, 0.5] {
                player.update(delta);
                scene.update(delta);
                assert_eq!(
                    scene
                        .root_entities()
                        .iter()
                        .filter(|entity| entity.name() == format!("eft_{model}"))
                        .count(),
                    usize::from(!dummy),
                    "{name}",
                );
            }
            player.stop_tag("dummy-regression");
            scene.unload();
        }
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn original_om03_cursor_remains_visible_until_its_owner_stops_it() {
        use crate::openpal4::combat::eft_player::EftCombatPlayer;
        use radiance::{
            math::Vec3,
            scene::{CoreScene, ISceneExt},
        };

        let (_, loader) = original_eft_test_loader();
        let scene = CoreScene::create();
        let mut player = EftCombatPlayer::new();
        let position = Vec3::new(0., 20., 0.);
        assert!(
            player
                .play_owner_managed_tagged("cursor", "OM03", position, position, &scene, &loader,)
        );
        scene.load();
        player.update(0.);
        let cursor = scene
            .root_entities()
            .into_iter()
            .find(|entity| entity.name() == "eft_OM03")
            .unwrap();
        assert!(cursor.visible());
        assert!(!player.has_blocking_effect());

        player.update(60.);
        assert!(cursor.visible() && player.has_tag("cursor"));

        player.stop_tag("cursor");
        assert!(!cursor.visible() && !player.has_tag("cursor"));
        scene.unload();
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn original_pick_strips_drain_alongside_a_replacement_marker() {
        use crate::openpal4::combat::eft_player::EftCombatPlayer;
        use radiance::{
            math::Vec3,
            scene::{CoreScene, ISceneExt},
        };

        let (_, loader) = original_eft_test_loader();
        let scene = CoreScene::create();
        let mut player = EftCombatPlayer::new();
        let old_pos = Vec3::new(0., 20., 0.);
        let new_pos = Vec3::new(100., 20., 0.);
        assert!(
            player.play_owner_managed_tagged("pick", "pick", old_pos, old_pos, &scene, &loader)
        );
        scene.load();
        for _ in 0..4 {
            player.update(0.1);
        }
        let old_strips = scene.root_entities();
        assert_eq!(old_strips.len(), 3);
        assert!(old_strips.iter().any(|strip| strip.visible()));

        player.drain_tag("pick");
        assert!(!player.has_tag("pick"));
        assert!(
            player.play_owner_managed_tagged("pick", "pick", new_pos, new_pos, &scene, &loader)
        );
        player.update(0.2);
        assert!(old_strips.iter().any(|strip| strip.visible()));
        assert!(player.has_visible_tag_geometry("pick"));
        assert!(!player.has_blocking_effect());

        player.update(0.6);
        assert_eq!(
            player.active_count(),
            2,
            "expiry is checked before the update"
        );
        player.update(0.0);
        assert_eq!(player.active_count(), 1);
        assert!(old_strips.iter().all(|strip| !strip.visible()));
        assert!(player.has_visible_tag_geometry("pick"));
        scene.unload();
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn original_m17_callback_models_support_native_color_without_changing_shared_materials() {
        use crate::loaders::{
            Pal4TextureResolver,
            dff::{DffLoaderConfig, create_entity_from_dff_model},
        };
        use common::store_ext::StoreExt2;
        use fileformats::{binrw::BinRead, pal4::gob::GobFile};
        let vfs = packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
        let gob = GobFile::read(&mut std::io::Cursor::new(
            vfs.read_to_end("/gamedata/scenedata/M17/5/GameObjs.gob")
                .unwrap(),
        ))
        .unwrap();
        let factory: Rc<dyn ComponentFactory> = Rc::new(Factory::default());
        let mut config = DffLoaderConfig::new(&Pal4TextureResolver);
        config.ignore_root_frame_translation = true;
        for name in [
            "move1", "move2", "move3", "move4", "move5", "move6", "move7", "move8", "JA01", "JA02",
            "mark", "MO002",
        ] {
            let entry = gob
                .entries
                .iter()
                .find(|entry| entry.name.to_string().unwrap() == name)
                .unwrap();
            let path = format!(
                "/{}{}.dff",
                entry.folder.to_string().unwrap(),
                entry.file_name.to_string().unwrap()
            )
            .replace('\\', "/");
            let entity =
                create_entity_from_dff_model(&factory, &vfs, &path, name.into(), true, &config)
                    .unwrap();
            let mut blend = ObjectBlend::new(entity.clone(), 1., true)
                .unwrap_or_else(|| panic!("unsupported original model: {name}"));
            let params: Vec<_> = blend
                .model
                .as_ref()
                .unwrap()
                .meshes
                .iter()
                .flat_map(|mesh| {
                    let Mesh::Static(mesh) = mesh else {
                        panic!("world object blend must remain static-only");
                    };
                    mesh.inner::<StaticMeshComponent>()
                        .get_geometries()
                        .iter()
                        .map(|geometry| *geometry.material.params())
                        .collect::<Vec<_>>()
                })
                .collect();
            assert!(!params.is_empty(), "{name}");
            blend.advance(0.5);
            assert!(
                blend
                    .model
                    .as_ref()
                    .unwrap()
                    .meshes
                    .iter()
                    .all(|mesh| mesh.color_override() == Some([255, 255, 255, 127]))
            );
            let after: Vec<_> = blend
                .model
                .as_ref()
                .unwrap()
                .meshes
                .iter()
                .flat_map(|mesh| {
                    let Mesh::Static(mesh) = mesh else {
                        panic!("world object blend must remain static-only");
                    };
                    mesh.inner::<StaticMeshComponent>()
                        .get_geometries()
                        .iter()
                        .map(|geometry| *geometry.material.params())
                        .collect::<Vec<_>>()
                })
                .collect();
            assert_eq!(params, after, "{name}");
            assert!(blend.advance(0.5).hide);
            entity.unload();
        }
    }

    #[test]
    fn fades_truncate_native_material_alpha_and_restore_white_before_hiding() {
        let mut out = Clock {
            duration: 1.,
            elapsed: 0.,
            out: true,
        };
        let mut fade_in = Clock { out: false, ..out };
        for (delta, out_alpha, in_alpha) in [(0.25, 191, 63), (0.25, 127, 127), (0.25, 63, 191)] {
            let sample = out.advance(delta, true);
            assert_eq!(sample.alpha, Some(out_alpha));
            assert!(!sample.finished && !sample.hide);
            assert_eq!(fade_in.advance(delta, true).alpha, Some(in_alpha));
        }
        let sample = out.advance(0.25, true);
        assert_eq!(sample.alpha, Some(255));
        assert!(sample.finished && sample.hide);
        let sample = fade_in.advance(0.25, true);
        assert_eq!(sample.alpha, Some(255));
        assert!(sample.finished && !sample.hide);
    }

    #[test]
    fn nonpositive_out_finishes_without_hiding_but_in_restores_white() {
        for duration in [0., -1.] {
            let mut out = Clock {
                duration,
                elapsed: 0.,
                out: true,
            };
            let sample = out.advance(0., true);
            assert!(sample.finished && !sample.hide && sample.alpha.is_none());
            let mut fade_in = Clock { out: false, ..out };
            let sample = fade_in.advance(0., false);
            assert_eq!(sample.alpha, Some(255));
            assert!(sample.finished && !sample.hide);
        }
    }

    #[test]
    fn disabled_out_stops_without_another_color_write_but_in_keeps_ticking() {
        let mut out = Clock {
            duration: 1.,
            elapsed: 0.,
            out: true,
        };
        let mut fade_in = Clock { out: false, ..out };
        out.advance(0.25, true);
        let sample = out.advance(0.25, false);
        assert!(sample.finished && !sample.hide && sample.alpha.is_none());
        let sample = fade_in.advance(0.25, false);
        assert_eq!(sample.alpha, Some(63));
        assert!(!sample.finished);
    }

    #[test]
    fn completion_uses_unrounded_sum_not_rounded_elapsed_storage() {
        let mut clock = Clock {
            duration: 1.,
            elapsed: f32::from_bits(1f32.to_bits() - 1),
            out: true,
        };
        let sample = clock.advance(0.00000004, true);
        assert_eq!(clock.elapsed, 1.);
        assert!(!sample.finished && !sample.hide);
        assert!(clock.advance(0., true).finished);
    }
}
