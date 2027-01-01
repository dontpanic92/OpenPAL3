//! Reversible POL node blend override for PAL3 combat models.
//!
//! Uses `StaticMeshComponent::set_draw_override` so all PAL3-specific subset
//! filtering and `[AlphaTest(245/255), AlphaBlend]` two-pass construction lives
//! in `openpal3` rather than in `radiance`.

use std::rc::Rc;

use crosscom::ComRc;
use radiance::{
    comdef::{IEntity, IEntityExt},
    components::mesh::StaticMeshComponent,
    rendering::{BlendMode, MaterialParams, RenderingComponent, UploadBatchGuard},
};

use super::programs::{PAL3_GEOM_PROGRAM, PAL3_LIGHTMAP_PROGRAM};

const PAL3_NODE_BLEND_TAG: &str = "pal3_node_blend_target";

/// Per-entity PAL3 POL node blend state and cached override draws.
#[derive(Default)]
pub struct Pal3NodeBlend {
    opacity: Option<f32>,
    overridden: Option<Rc<RenderingComponent>>,
}

impl Pal3NodeBlend {
    /// Mark a single-mesh POL root entity as eligible for PAL3 node blending.
    pub fn mark_target(entity: &ComRc<IEntity>) {
        entity.add_tag(PAL3_NODE_BLEND_TAG);
    }

    pub fn is_target(entity: &ComRc<IEntity>) -> bool {
        entity.has_tag(PAL3_NODE_BLEND_TAG)
    }

    /// Apply or clear a PAL3 node blend opacity on `mesh`.
    pub fn set_opacity(
        &mut self,
        entity: &ComRc<IEntity>,
        mesh: &StaticMeshComponent,
        opacity: Option<f32>,
    ) -> bool {
        if self.opacity == opacity {
            return true;
        }
        let factory = mesh.component_factory();
        if opacity.is_some_and(|value| {
            !value.is_finite()
                || !Self::is_target(entity)
                || !factory.supports_custom_material_params()
                || !mesh.get_geometries().iter().all(|geometry| {
                    let key = geometry.material.program_spec().key();
                    key == PAL3_GEOM_PROGRAM.key() || key == PAL3_LIGHTMAP_PROGRAM.key()
                })
        }) {
            return false;
        }
        let Some(opacity) = opacity.map(|value| value.clamp(0., 1.)) else {
            self.opacity = None;
            mesh.set_draw_override(None);
            return true;
        };
        if self.overridden.is_none() {
            let batch = match UploadBatchGuard::try_new(factory) {
                Ok(batch) => batch,
                Err(error) => {
                    log::warn!("prepare PAL3 node blend: {error}");
                    return false;
                }
            };
            let mut objects = vec![];
            for geometry in mesh.get_geometries().iter() {
                // In authored POL geometry AlphaBlend is already the second
                // draw of the preceding subset, not a separate subset.
                if geometry.indices.is_empty() || geometry.material.blend() == BlendMode::AlphaBlend
                {
                    continue;
                }
                for blend in [BlendMode::AlphaTest, BlendMode::AlphaBlend] {
                    let mut material = geometry.material.clone().with_blend(blend);
                    if blend == BlendMode::AlphaTest {
                        let params = MaterialParams {
                            alpha_ref: 245. / 255.,
                            ..*material.params()
                        };
                        material = material.with_params(params);
                    }
                    let object = match factory.try_create_render_object(
                        geometry.vertices.clone(),
                        geometry.indices.clone(),
                        &material,
                        false,
                    ) {
                        Ok(object) => object,
                        Err(error) => {
                            log::warn!("prepare PAL3 node blend: {error}");
                            return false;
                        }
                    };
                    objects.push(object);
                }
            }
            if let Err(error) = batch.finish() {
                log::warn!("prepare PAL3 node blend: {error}");
                return false;
            }
            self.overridden = Some(Rc::new(factory.create_rendering_component(objects)));
        }
        let overridden = self.overridden.as_ref().unwrap();
        for object in overridden.render_objects() {
            object.as_dyn().set_custom_material_flag_y(opacity);
        }
        mesh.set_draw_override(Some(overridden.clone()));
        self.opacity = Some(opacity);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use radiance::{
        components::mesh::Geometry,
        rendering::{
            ComponentFactory, MaterialDef, RenderObject, RenderObjectHandle, RenderTarget, Texture,
            TextureDef, VertexBuffer, VertexComponents, VideoPlayer,
        },
        scene::CoreEntity,
    };
    use std::cell::RefCell;

    type BlendCalls = Rc<RefCell<Vec<(BlendMode, f32)>>>;

    struct TestFactory {
        blend_calls: BlendCalls,
    }

    struct TestObject {
        blend: BlendMode,
        blend_calls: BlendCalls,
    }

    impl RenderObject for TestObject {
        fn update_vertices(&self, _: &dyn Fn(std::cell::RefMut<VertexBuffer>)) {}
        fn set_custom_material_flag_y(&self, value: f32) {
            self.blend_calls.borrow_mut().push((self.blend, value));
        }
    }

    impl ComponentFactory for TestFactory {
        fn supports_custom_material_params(&self) -> bool {
            true
        }
        fn create_render_object(
            &self,
            _: VertexBuffer,
            _: Vec<u32>,
            material: &MaterialDef,
            _: bool,
        ) -> RenderObjectHandle {
            RenderObjectHandle::from_dyn(Rc::new(TestObject {
                blend: material.blend(),
                blend_calls: self.blend_calls.clone(),
            }))
        }
        fn create_rendering_component(
            &self,
            objects: Vec<RenderObjectHandle>,
        ) -> RenderingComponent {
            let mut component = RenderingComponent::new();
            for object in objects {
                component.push_render_object(object);
            }
            component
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
        fn remove_imgui_texture(&self, _: Option<imgui::TextureId>) {}
        fn create_video_player(&self) -> Box<VideoPlayer> {
            unreachable!()
        }
        fn create_render_target(&self, _: u32, _: u32) -> Box<dyn RenderTarget> {
            unreachable!()
        }
    }

    #[test]
    fn pal3_node_blend_replaces_each_subset_once_and_restores_authored_draws() {
        use radiance::comdef::IComponentImpl;
        let entity = CoreEntity::create("POL node".into(), true);
        Pal3NodeBlend::mark_target(&entity);
        let calls = Rc::new(RefCell::new(Vec::new()));
        let make_geometry = |blend| Geometry {
            vertices: VertexBuffer::new(VertexComponents::POSITION, 1),
            indices: vec![0],
            material: MaterialDef::builder(&PAL3_LIGHTMAP_PROGRAM)
                .blend(blend)
                .build(),
        };
        let mesh = StaticMeshComponent::new(
            entity.clone(),
            [
                BlendMode::Screen,
                BlendMode::Additive,
                BlendMode::AlphaTest,
                BlendMode::AlphaBlend,
            ]
            .map(make_geometry)
            .into(),
            Rc::new(TestFactory {
                blend_calls: calls.clone(),
            }),
        );
        mesh.on_loading();
        let authored = entity.get_rendering_component().unwrap();
        assert!(calls.borrow().is_empty());

        let mut blend = Pal3NodeBlend::default();
        assert!(blend.set_opacity(&entity, &mesh, Some(1.)));
        let overridden = entity.get_rendering_component().unwrap();
        assert!(!Rc::ptr_eq(&authored, &overridden));
        assert_eq!(
            *calls.borrow(),
            [(BlendMode::AlphaTest, 1.), (BlendMode::AlphaBlend, 1.)].repeat(3)
        );
        assert!(blend.set_opacity(&entity, &mesh, Some(0.25)));
        assert_eq!(calls.borrow().last(), Some(&(BlendMode::AlphaBlend, 0.25)));
        assert!(Rc::ptr_eq(
            &overridden,
            &entity.get_rendering_component().unwrap()
        ));
        assert!(!blend.set_opacity(&entity, &mesh, Some(f32::NAN)));
        assert!(blend.set_opacity(&entity, &mesh, None));
        assert!(Rc::ptr_eq(
            &authored,
            &entity.get_rendering_component().unwrap()
        ));
        assert!(blend.set_opacity(&entity, &mesh, Some(0.)));
        assert!(Rc::ptr_eq(
            &overridden,
            &entity.get_rendering_component().unwrap()
        ));
    }
}
