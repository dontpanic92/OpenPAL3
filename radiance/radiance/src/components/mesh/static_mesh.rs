use std::cell::{Cell, RefCell};
use std::rc::Rc;

use crosscom::ComRc;

use crate::{
    comdef::{IComponentImpl, IEntity},
    math::{BoundingSphere, Mat44, Vec3},
    rendering::{
        BlendMode, ComponentFactory, MaterialDef, RenderingComponent, ShaderProgram,
        UploadBatchGuard,
    },
};

use super::Geometry;
use crate::comdef::IEntityExt;

pub struct StaticMeshComponent {
    entity: ComRc<IEntity>,
    geometries: RefCell<Vec<Geometry>>,
    collision_prelight: RefCell<Option<Rc<[u32]>>>,
    model_bounds: Cell<Option<(Vec3, Vec3)>>,
    model_oriented_bounds: Cell<Option<(Mat44, Vec3)>>,
    model_sphere: Cell<Option<BoundingSphere>>,
    camera_clip_distance: Cell<Option<f32>>,
    alpha_override: Cell<Option<f32>>,
    tint_override: Cell<Option<[f32; 3]>>,
    color_override: Cell<Option<[u8; 4]>>,
    pal3_node_blend_target: bool,
    pal3_node_blend: Cell<Option<f32>>,
    pal3_blend_draws: RefCell<Option<(Rc<RenderingComponent>, Rc<RenderingComponent>)>>,
    component_factory: Rc<dyn ComponentFactory>,
}

ComObject_StaticMeshComponent!(super::StaticMeshComponent);

impl StaticMeshComponent {
    pub fn new(
        entity: ComRc<IEntity>,
        geometries: Vec<Geometry>,
        component_factory: Rc<dyn ComponentFactory>,
    ) -> Self {
        Self {
            entity,
            geometries: RefCell::new(geometries),
            collision_prelight: RefCell::new(None),
            model_bounds: Cell::new(None),
            model_oriented_bounds: Cell::new(None),
            model_sphere: Cell::new(None),
            camera_clip_distance: Cell::new(None),
            alpha_override: Cell::new(None),
            tint_override: Cell::new(None),
            color_override: Cell::new(None),
            pal3_node_blend_target: false,
            pal3_node_blend: Cell::new(None),
            pal3_blend_draws: RefCell::new(None),
            component_factory,
        }
    }

    /// Borrow the component's geometry list. Returns a `Ref` so callers
    /// can iterate without copying — but cannot hold it across calls
    /// into [`replace_material`].
    pub fn get_geometries(&self) -> std::cell::Ref<'_, [Geometry]> {
        std::cell::Ref::map(self.geometries.borrow(), |v| v.as_slice())
    }

    pub fn set_collision_prelight(&self, rgba: &[u32]) {
        *self.collision_prelight.borrow_mut() = Some(Rc::from(rgba));
    }

    pub(crate) fn collision_prelight(&self) -> Option<Rc<[u32]>> {
        self.collision_prelight.borrow().clone()
    }

    pub fn model_bounds(&self) -> Option<(Vec3, Vec3)> {
        self.model_bounds.get()
    }

    pub fn supports_alpha_override(&self) -> bool {
        self.geometries.borrow().iter().all(|geometry| {
            self.component_factory
                .supports_alpha_override(&geometry.material)
        })
    }

    pub fn set_alpha_override(&self, alpha: Option<f32>) -> bool {
        if alpha.is_some_and(|value| !value.is_finite() || !self.supports_alpha_override()) {
            return false;
        }
        if let Some(rendering) = self.entity.get_rendering_component() {
            for (index, object) in rendering.render_objects().iter().enumerate() {
                if !object.as_dyn().set_alpha_override(alpha) {
                    for previous in &rendering.render_objects()[..index] {
                        previous
                            .as_dyn()
                            .set_alpha_override(self.alpha_override.get());
                    }
                    return false;
                }
            }
        }
        self.alpha_override.set(alpha);
        true
    }

    pub fn set_tint_override(&self, tint: Option<[f32; 3]>) -> bool {
        if tint.is_some_and(|rgb| {
            !rgb.iter().all(|c| c.is_finite()) || !self.supports_alpha_override()
        }) {
            return false;
        }
        if let Some(rendering) = self.entity.get_rendering_component() {
            for (index, object) in rendering.render_objects().iter().enumerate() {
                if !object.as_dyn().set_tint_override(tint) {
                    for previous in &rendering.render_objects()[..index] {
                        previous
                            .as_dyn()
                            .set_tint_override(self.tint_override.get());
                    }
                    return false;
                }
            }
        }
        self.tint_override.set(tint);
        true
    }

    pub fn supports_color_override(&self) -> bool {
        self.geometries.borrow().iter().all(|geometry| {
            self.component_factory
                .supports_color_override(&geometry.material)
        })
    }

    /// PAL3 POL node blend: `None` restores authored modes, including screen
    /// and additive. An explicit opacity of 1 still selects ordinary blending.
    pub fn set_pal3_node_blend(&self, opacity: Option<f32>) -> bool {
        if self.pal3_node_blend.get() == opacity {
            return true;
        }
        if opacity.is_some_and(|value| {
            !value.is_finite()
                || !self.pal3_node_blend_target
                || !self.component_factory.supports_pal3_node_blend()
                || !self.geometries.borrow().iter().all(|geometry| {
                    matches!(
                        geometry.material.builtin_program(),
                        Some(ShaderProgram::Pal3Geom | ShaderProgram::Pal3Lightmap)
                    )
                })
        }) {
            return false;
        }
        self.pal3_node_blend
            .set(opacity.map(|value| value.clamp(0., 1.)));
        self.apply_pal3_node_blend();
        true
    }

    pub fn with_pal3_node_blend_target(mut self) -> Self {
        self.pal3_node_blend_target = true;
        self
    }

    fn apply_pal3_node_blend(&self) {
        let Some(current) = self.entity.get_rendering_component() else {
            return;
        };
        let mut draws = self.pal3_blend_draws.borrow_mut();
        let Some(opacity) = self.pal3_node_blend.get() else {
            if let Some((authored, _)) = draws.as_ref() {
                self.entity.set_rendering_component(Some(authored.clone()));
            }
            return;
        };
        let (_, overridden) = draws.get_or_insert_with(|| {
            let _batch = UploadBatchGuard::new(&self.component_factory);
            let mut objects = vec![];
            for geometry in self.geometries.borrow().iter() {
                // In authored POL geometry AlphaBlend is already the second
                // draw of the preceding subset, not a separate subset.
                if geometry.indices.is_empty() || geometry.material.blend() == BlendMode::AlphaBlend
                {
                    continue;
                }
                for blend in [BlendMode::AlphaTest, BlendMode::AlphaBlend] {
                    let mut material = geometry.material.clone().with_blend(blend);
                    if blend == BlendMode::AlphaTest {
                        let params = crate::rendering::MaterialParams {
                            alpha_ref: 245. / 255.,
                            ..*material.params()
                        };
                        material = material.with_params(params);
                    }
                    objects.push(self.component_factory.create_render_object(
                        geometry.vertices.clone(),
                        geometry.indices.clone(),
                        &material,
                        false,
                    ));
                }
            }
            (
                current.clone(),
                Rc::new(self.component_factory.create_rendering_component(objects)),
            )
        });
        for object in overridden.render_objects() {
            object.as_dyn().set_pal3_node_opacity(opacity);
        }
        if !Rc::ptr_eq(&current, overridden) {
            self.entity
                .set_rendering_component(Some(overridden.clone()));
        }
    }

    pub fn color_override(&self) -> Option<[u8; 4]> {
        self.color_override.get()
    }

    pub fn set_color_override(&self, color: Option<[u8; 4]>) -> bool {
        if color.is_some() && !self.supports_color_override() {
            return false;
        }
        if let Some(rendering) = self.entity.get_rendering_component() {
            for (index, object) in rendering.render_objects().iter().enumerate() {
                if !object.as_dyn().set_color_override(color) {
                    for previous in &rendering.render_objects()[..index] {
                        previous
                            .as_dyn()
                            .set_color_override(self.color_override.get());
                    }
                    return false;
                }
            }
        }
        self.color_override.set(color);
        true
    }

    pub fn set_model_bounds(&self, bounds: (Vec3, Vec3)) {
        self.model_bounds.set(Some(bounds));
    }

    pub fn model_oriented_bounds(&self) -> Option<(Mat44, Vec3)> {
        self.model_oriented_bounds.get()
    }

    pub fn set_model_oriented_bounds(&self, transform: Mat44, size: Vec3) {
        self.model_oriented_bounds.set(Some((transform, size)));
    }

    pub fn model_sphere(&self) -> Option<BoundingSphere> {
        self.model_sphere.get()
    }

    pub fn set_model_sphere(&self, sphere: BoundingSphere) {
        self.model_sphere.set(Some(sphere));
    }

    pub fn enable_camera_clip(&self, distance: f32) -> bool {
        let Some(sphere) = self.model_sphere() else {
            return false;
        };
        let center = sphere.center;
        if !self.component_factory.supports_camera_clip()
            || !center.iter().all(|v| v.is_finite())
            || !distance.is_finite()
            || distance < 0.
            || self.geometries.borrow().iter().any(|geometry| {
                geometry.material.program() != crate::rendering::ShaderProgram::TexturedNoLight
            })
        {
            return false;
        }
        self.camera_clip_distance.set(Some(distance));
        if let Some(rendering) = self.entity.get_rendering_component() {
            for object in rendering.render_objects() {
                if !object.as_dyn().set_camera_clip(Some((center, distance))) {
                    self.disable_camera_clip();
                    return false;
                }
            }
        }
        true
    }

    pub fn camera_clip_distance(&self) -> Option<f32> {
        self.camera_clip_distance.get()
    }

    pub fn update_camera_clip_distance(&self, distance: f32) -> bool {
        if self.camera_clip_distance.get().is_none() || !distance.is_finite() || distance < 0. {
            return false;
        }
        self.enable_camera_clip(distance)
    }

    pub fn disable_camera_clip(&self) {
        self.camera_clip_distance.set(None);
        if let Some(rendering) = self.entity.get_rendering_component() {
            for object in rendering.render_objects() {
                object.as_dyn().set_camera_clip(None);
            }
        }
    }

    /// Replace the material on geometry `idx`. Must be called before
    /// the owning entity is added to a scene — once
    /// `on_loading` has run, the per-geometry render objects have
    /// already been built from the original `MaterialDef` and a later
    /// mutation here is silently dropped on the floor.
    ///
    /// Used by the PAL4 nav-mesh debug visualization to swap the
    /// floor/wall DFFs' diffuse materials for a `GradientYMaterialDef`
    /// keyed on the scene's world-Y range.
    pub fn replace_material(&self, idx: usize, material: MaterialDef) {
        let mut geometries = self.geometries.borrow_mut();
        if let Some(g) = geometries.get_mut(idx) {
            g.material = material;
        }
    }

    /// Number of geometries in this component. Convenience for
    /// callers that want to iterate `0..len` and call
    /// `replace_material` without holding a borrow.
    pub fn geometry_count(&self) -> usize {
        self.geometries.borrow().len()
    }
}

impl IComponentImpl for StaticMeshComponent {
    fn on_loading(&self) -> crosscom::Void {
        self.pal3_blend_draws.borrow_mut().take();
        let mut objects = vec![];
        let geometries = self.geometries.borrow();
        let mut drawable = geometries
            .iter()
            .filter(|g| !g.indices.is_empty())
            .peekable();
        let batch = drawable
            .peek()
            .is_some()
            .then(|| UploadBatchGuard::new(&self.component_factory));
        for geometry in drawable {
            let ro = self.component_factory.create_render_object(
                geometry.vertices.clone(),
                geometry.indices.clone(),
                &geometry.material,
                false,
            );
            if !ro.as_dyn().set_alpha_override(self.alpha_override.get()) {
                log::warn!("Static mesh backend rejected model alpha");
            }
            if !ro.as_dyn().set_tint_override(self.tint_override.get()) {
                log::warn!("Static mesh backend rejected model tint");
            }
            if !ro.as_dyn().set_color_override(self.color_override.get()) {
                log::warn!("Static mesh backend rejected model color");
            }
            if let Some(distance) = self.camera_clip_distance.get() {
                ro.as_dyn()
                    .set_camera_clip(Some((self.model_sphere().unwrap().center, distance)));
            }

            objects.push(ro);
        }

        drop(geometries);
        // Keep the destination buffers alive through the flush.
        drop(batch);
        let component = self.component_factory.create_rendering_component(objects);
        self.entity
            .set_rendering_component(Some(Rc::new(component)));
        self.apply_pal3_node_blend();
    }

    fn on_unloading(&self) {
        if let Some((authored, _)) = self.pal3_blend_draws.borrow_mut().take() {
            self.entity.set_rendering_component(Some(authored));
        }
    }

    fn on_updating(&self, delta_sec: f32) -> crosscom::Void {}
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rendering::{
        RenderObject, RenderObjectHandle, RenderTarget, RenderingComponent, ShaderProgram, Texture,
        TextureDef, VertexBuffer, VertexComponents, VideoPlayer,
    };

    type BlendCalls = Rc<RefCell<Vec<(BlendMode, f32)>>>;

    #[derive(Default)]
    struct ClipFactory {
        calls: Rc<RefCell<Vec<Option<([f32; 3], f32)>>>>,
        blend_calls: Option<BlendCalls>,
        uploads: RefCell<Vec<&'static str>>,
    }

    struct ClipObject {
        calls: Rc<RefCell<Vec<Option<([f32; 3], f32)>>>>,
        blend: BlendMode,
        blend_calls: Option<BlendCalls>,
    }

    impl RenderObject for ClipObject {
        fn update_vertices(&self, _: &dyn Fn(std::cell::RefMut<VertexBuffer>)) {}
        fn set_camera_clip(&self, clip: Option<([f32; 3], f32)>) -> bool {
            self.calls.borrow_mut().push(clip);
            true
        }
        fn set_pal3_node_opacity(&self, opacity: f32) {
            self.blend_calls
                .as_ref()
                .unwrap()
                .borrow_mut()
                .push((self.blend, opacity));
        }
    }

    impl ComponentFactory for ClipFactory {
        fn begin_upload_batch(&self) {
            self.uploads.borrow_mut().push("begin");
        }
        fn end_upload_batch(&self) {
            self.uploads.borrow_mut().push("flush");
        }
        fn supports_camera_clip(&self) -> bool {
            true
        }
        fn supports_pal3_node_blend(&self) -> bool {
            self.blend_calls.is_some()
        }
        fn create_render_object(
            &self,
            _: VertexBuffer,
            _: Vec<u32>,
            material: &MaterialDef,
            _: bool,
        ) -> RenderObjectHandle {
            self.uploads.borrow_mut().push("upload");
            RenderObjectHandle::from_dyn(Rc::new(ClipObject {
                calls: self.calls.clone(),
                blend: material.blend(),
                blend_calls: self.blend_calls.clone(),
            }))
        }
        fn create_rendering_component(
            &self,
            objects: Vec<RenderObjectHandle>,
        ) -> RenderingComponent {
            self.uploads.borrow_mut().push("install");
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

    #[test]
    fn static_mesh_batches_drawable_geometry_and_flushes_before_install() {
        let entity = crate::scene::CoreEntity::create("static upload".into(), true);
        let factory = Rc::new(ClipFactory::default());
        let geometry = |indices| Geometry {
            vertices: VertexBuffer::new(VertexComponents::POSITION, 1),
            indices,
            material: MaterialDef::builder(ShaderProgram::TexturedNoLight).build(),
        };
        StaticMeshComponent::new(entity.clone(), vec![geometry(vec![])], factory.clone())
            .on_loading();
        assert_eq!(factory.uploads.take(), ["install"]);

        StaticMeshComponent::new(
            entity,
            vec![geometry(vec![0]), geometry(vec![]), geometry(vec![0])],
            factory.clone(),
        )
        .on_loading();
        assert_eq!(
            factory.uploads.take(),
            ["begin", "upload", "upload", "flush", "install"]
        );
    }

    #[test]
    fn bind_pose_skin_clipping_survives_loading_but_is_revoked_when_animation_starts() {
        use super::super::skinned_mesh::{ArmatureComponent, SkinnedMeshComponent};
        let entity = crate::scene::CoreEntity::create("bind pose clip".into(), true);
        let armature: ComRc<crate::comdef::IArmatureComponent> = ComRc::from_object(
            ArmatureComponent::new(entity.clone(), entity.clone(), Vec::new()),
        );
        let calls = Rc::new(RefCell::new(Vec::new()));
        let mesh = SkinnedMeshComponent::new(
            entity,
            Rc::new(ClipFactory {
                calls: calls.clone(),
                ..Default::default()
            }),
            Geometry {
                vertices: VertexBuffer::new(VertexComponents::POSITION, 1),
                indices: vec![0],
                material: MaterialDef::builder(ShaderProgram::TexturedNoLight).build(),
            },
            armature.clone(),
            vec![[0; 4]],
            vec![[0.; 4]],
            vec![],
        );
        assert!(!mesh.enable_bind_pose_camera_clip(1200.));
        mesh.set_model_sphere(BoundingSphere {
            center: [10., 20., 30.],
            radius: 0.,
        });
        assert!(mesh.enable_bind_pose_camera_clip(1200.));
        assert!(calls.borrow().is_empty());
        mesh.on_loading();
        assert_eq!(*calls.borrow(), [Some(([10., 20., 30.], 1200.))]);
        mesh.on_updating(0.1);
        assert_eq!(calls.borrow().len(), 1);
        assert!(mesh.update_camera_clip_distance(1800.));
        assert_eq!(mesh.camera_clip_distance(), Some(1800.));
        assert_eq!(calls.borrow().last(), Some(&Some(([10., 20., 30.], 1800.))));
        assert!(!mesh.update_camera_clip_distance(f32::NAN));
        assert_eq!(mesh.camera_clip_distance(), Some(1800.));
        assert!(!mesh.enable_bind_pose_camera_clip(f32::NAN));
        armature
            .inner::<ArmatureComponent>()
            .set_animation(Vec::new(), Vec::new());
        assert!(!mesh.enable_bind_pose_camera_clip(1200.));
        mesh.on_updating(0.1);
        assert_eq!(calls.borrow().last(), Some(&None));
    }

    #[test]
    fn camera_clip_registration_survives_deferred_mesh_loading_and_can_be_disabled() {
        let entity = crate::scene::CoreEntity::create("deferred clip".into(), true);
        let calls = Rc::new(RefCell::new(Vec::new()));
        let geometry = Geometry {
            vertices: VertexBuffer::new(VertexComponents::POSITION, 1),
            indices: vec![0],
            material: MaterialDef::builder(ShaderProgram::TexturedNoLight).build(),
        };
        let mesh = StaticMeshComponent::new(
            entity.clone(),
            vec![geometry],
            Rc::new(ClipFactory {
                calls: calls.clone(),
                ..Default::default()
            }),
        );
        assert!(!mesh.enable_camera_clip(1200.));
        assert!(!mesh.update_camera_clip_distance(1800.));
        mesh.set_model_sphere(BoundingSphere {
            center: [10., 20., 30.],
            radius: 0.,
        });
        assert!(!mesh.update_camera_clip_distance(1800.));
        assert!(mesh.enable_camera_clip(1200.));
        assert!(mesh.update_camera_clip_distance(1800.));
        assert_eq!(mesh.camera_clip_distance(), Some(1800.));
        assert!(!mesh.update_camera_clip_distance(-1.));
        assert_eq!(mesh.camera_clip_distance(), Some(1800.));
        assert!(calls.borrow().is_empty());
        assert!(entity.get_rendering_component().is_none());
        mesh.on_loading();
        assert_eq!(*calls.borrow(), [Some(([10., 20., 30.], 1800.))]);
        mesh.disable_camera_clip();
        assert_eq!(calls.borrow().last(), Some(&None));
        assert!(!mesh.update_camera_clip_distance(1200.));
        assert!(mesh.enable_camera_clip(1200.));
        assert_eq!(calls.borrow().last(), Some(&Some(([10., 20., 30.], 1200.))));
        let count = calls.borrow().len();
        assert!(!mesh.enable_camera_clip(f32::NAN));
        assert_eq!(calls.borrow().len(), count);
    }

    #[test]
    fn pal3_node_blend_replaces_each_subset_once_and_restores_authored_draws() {
        let entity = crate::scene::CoreEntity::create("POL node".into(), true);
        let calls = Rc::new(RefCell::new(Vec::new()));
        let make_geometry = |blend| Geometry {
            vertices: VertexBuffer::new(VertexComponents::POSITION, 1),
            indices: vec![0],
            material: MaterialDef::builder(ShaderProgram::Pal3Lightmap)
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
            Rc::new(ClipFactory {
                blend_calls: Some(calls.clone()),
                ..Default::default()
            }),
        )
        .with_pal3_node_blend_target();
        mesh.on_loading();
        let authored = entity.get_rendering_component().unwrap();
        assert!(calls.borrow().is_empty());
        assert!(mesh.set_pal3_node_blend(Some(1.)));
        let overridden = entity.get_rendering_component().unwrap();
        assert!(!Rc::ptr_eq(&authored, &overridden));
        assert_eq!(
            *calls.borrow(),
            [(BlendMode::AlphaTest, 1.), (BlendMode::AlphaBlend, 1.)].repeat(3)
        );
        assert!(mesh.set_pal3_node_blend(Some(0.25)));
        assert_eq!(calls.borrow().last(), Some(&(BlendMode::AlphaBlend, 0.25)));
        assert!(Rc::ptr_eq(
            &overridden,
            &entity.get_rendering_component().unwrap()
        ));
        assert!(!mesh.set_pal3_node_blend(Some(f32::NAN)));
        assert!(mesh.set_pal3_node_blend(None));
        assert!(Rc::ptr_eq(
            &authored,
            &entity.get_rendering_component().unwrap()
        ));
        assert!(mesh.set_pal3_node_blend(Some(0.)));
        assert!(Rc::ptr_eq(
            &overridden,
            &entity.get_rendering_component().unwrap()
        ));
    }
}
