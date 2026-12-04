use std::{cell::Cell, rc::Rc};

use crosscom::ComRc;
use fileformats::pal4::gob::{GobFixedProperty as Fixed, GobProperty};
use radiance::{
    comdef::{
        IAnimatedMeshComponent, IEntity, IEntityExt, ISkinnedMeshComponent, IStaticMeshComponent,
    },
    components::mesh::StaticMeshComponent,
};

use super::{
    object_component::Pal4ObjectComponent, scene::object_component, vm_context::Pal4VmContext,
};

struct Model {
    meshes: Vec<ComRc<IStaticMeshComponent>>,
}

pub(crate) fn supported(entity: &ComRc<IEntity>) -> bool {
    Model::new(entity).is_some()
}

impl Model {
    fn new(entity: &ComRc<IEntity>) -> Option<Self> {
        fn collect(
            entity: &ComRc<IEntity>,
            meshes: &mut Vec<ComRc<IStaticMeshComponent>>,
        ) -> Option<()> {
            if entity
                .get_component(IAnimatedMeshComponent::uuid())
                .is_some()
                || entity
                    .get_component(ISkinnedMeshComponent::uuid())
                    .is_some()
            {
                return None;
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
                    meshes.push(mesh);
                }
            }
            for child in entity.children() {
                collect(&child, meshes)?;
            }
            Some(())
        }
        let mut meshes = vec![];
        collect(entity, &mut meshes)?;
        (!meshes.is_empty()).then_some(Self { meshes })
    }

    fn color(&self, alpha: u8) -> bool {
        let previous: Vec<_> = self
            .meshes
            .iter()
            .map(|mesh| mesh.inner::<StaticMeshComponent>().color_override())
            .collect();
        for (index, mesh) in self.meshes.iter().enumerate() {
            if !mesh
                .inner::<StaticMeshComponent>()
                .set_color_override(Some([255, 255, 255, alpha]))
            {
                for (mesh, color) in self.meshes[..index].iter().zip(previous) {
                    mesh.inner::<StaticMeshComponent>()
                        .set_color_override(color);
                }
                return false;
            }
        }
        true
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
        let ratio = (elapsed / self.duration as f64) as f32 as f64;
        let alpha = if self.out {
            (1. - ratio) * 255.
        } else {
            ratio * 255.
        };
        Sample {
            alpha: Some(alpha as u8),
            finished: false,
            hide: false,
        }
    }
}

pub(super) struct ObjectBlend {
    entity: ComRc<IEntity>,
    model: Model,
    clock: Clock,
    completed: Rc<Cell<bool>>,
}

impl ObjectBlend {
    fn new(entity: ComRc<IEntity>, duration: f32, out: bool) -> Option<Self> {
        let model = Model::new(&entity)?;
        if !model.color(if out { 255 } else { 0 }) {
            return None;
        }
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
        if let Some(alpha) = sample.alpha {
            if !self.model.color(alpha) {
                log::warn!(
                    "Object blend '{}' lost renderer support",
                    self.entity.name()
                );
                sample.finished = true;
                sample.hide = false;
            }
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
            self.enable_object(name, true);
        }
        if object_component(&entity).is_some_and(|component| {
            component
                .inner::<Pal4ObjectComponent>()
                .entry()
                .get_property(Fixed::STORE)
                .and_then(GobProperty::value_i32)
                == Some(1)
        }) {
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
                self.enable_object(&blend.entity.name(), false);
            }
            !sample.finished
        });
        self.object_blends = blends;
    }

    pub(crate) fn object_blend_running(&self) -> bool {
        !self.object_blends.is_empty()
    }

    pub(crate) fn persist_model_activation(&self, entity: &ComRc<IEntity>) {
        let key = self.reward_key(entity);
        if self.persistent_state().model_activation(&key).is_some() {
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
            if Model::new(&entity).is_some()
                && object_component(&entity).is_some_and(|component| {
                    component
                        .inner::<Pal4ObjectComponent>()
                        .entry()
                        .get_property(Fixed::STORE)
                        .and_then(GobProperty::value_i32)
                        == Some(1)
                })
            {
                scene.enable_object(&entity.name(), active);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use radiance::{
        comdef::{IComponent, IComponentImpl},
        components::mesh::Geometry,
        rendering::{
            BlendMode, ComponentFactory, MaterialDef, RenderObject, RenderObjectHandle,
            RenderTarget, RenderingComponent, ShaderProgram, Texture, TextureDef, VertexBuffer,
            VertexComponents, VideoPlayer,
        },
        scene::CoreEntity,
    };
    use std::cell::{RefCell, RefMut};

    #[derive(Default)]
    struct Factory(RefCell<Vec<Rc<Draw>>>);

    struct Draw {
        color: Cell<Option<[u8; 4]>>,
        reject: bool,
    }

    impl RenderObject for Draw {
        fn update_vertices(&self, _: &dyn Fn(RefMut<VertexBuffer>)) {}
        fn set_color_override(&self, color: Option<[u8; 4]>) -> bool {
            if self.reject && color.is_some() {
                return false;
            }
            self.color.set(color);
            true
        }
    }

    impl ComponentFactory for Factory {
        fn supports_color_override(&self, material: &MaterialDef) -> bool {
            matches!(
                material.program(),
                ShaderProgram::TexturedNoLight | ShaderProgram::TexturedLightmap
            ) && matches!(
                material.blend(),
                BlendMode::Opaque | BlendMode::AlphaTest | BlendMode::AlphaBlend
            ) && material.params().tint[3] == 1.
        }
        fn create_render_object(
            &self,
            _: VertexBuffer,
            _: Vec<u32>,
            material: &MaterialDef,
            _: bool,
        ) -> RenderObjectHandle {
            let draw = Rc::new(Draw {
                color: Cell::new(None),
                reject: material.debug_name() == "reject",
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
        MaterialDef::builder(ShaderProgram::TexturedNoLight).build()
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
            MaterialDef::builder(ShaderProgram::GradientY).build(),
            &factory,
        );
        assert!(ObjectBlend::new(root, 1., false).is_none());
        assert_eq!(first.inner::<StaticMeshComponent>().color_override(), None);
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
                .meshes
                .iter()
                .flat_map(|mesh| {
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
                    .meshes
                    .iter()
                    .all(|mesh| mesh.inner::<StaticMeshComponent>().color_override()
                        == Some([255, 255, 255, 127]))
            );
            let after: Vec<_> = blend
                .model
                .meshes
                .iter()
                .flat_map(|mesh| {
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
