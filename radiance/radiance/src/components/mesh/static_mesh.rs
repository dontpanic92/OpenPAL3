use std::cell::{Cell, RefCell};
use std::rc::Rc;

use crosscom::ComRc;

use crate::{
    comdef::{IComponentImpl, IEntity},
    math::{BoundingSphere, Mat44, Vec3},
    rendering::{
        ComponentFactory, MaterialDef, RenderingComponent, SharedColorCameraClip,
        SharedColorClipPolicy, UploadBatchGuard,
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
    camera_clip: Cell<Option<(f32, Option<SharedColorClipPolicy>)>>,
    alpha_override: Cell<Option<f32>>,
    tint_override: Cell<Option<[f32; 3]>>,
    color_override: Cell<Option<[u8; 4]>>,
    authored_rendering: RefCell<Option<Rc<RenderingComponent>>>,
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
            camera_clip: Cell::new(None),
            alpha_override: Cell::new(None),
            tint_override: Cell::new(None),
            color_override: Cell::new(None),
            authored_rendering: RefCell::new(None),
            component_factory,
        }
    }

    pub fn component_factory(&self) -> &Rc<dyn ComponentFactory> {
        &self.component_factory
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

    /// Temporarily swap the entity's rendering component for an alternate draw
    /// set (`Some`), or restore the authored rendering component (`None`).
    pub fn set_draw_override(&self, override_component: Option<Rc<RenderingComponent>>) {
        let mut authored = self.authored_rendering.borrow_mut();
        match override_component {
            Some(overridden) => {
                if authored.is_none() {
                    if let Some(current) = self.entity.get_rendering_component() {
                        *authored = Some(current);
                    }
                }
                self.entity.set_rendering_component(Some(overridden));
            }
            None => {
                if let Some(original) = authored.take() {
                    self.entity.set_rendering_component(Some(original));
                }
            }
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
        self.configure_camera_clip(distance, None)
    }

    pub fn enable_camera_clip_shared_color(
        &self,
        distance: f32,
        policy: SharedColorClipPolicy,
    ) -> bool {
        self.configure_camera_clip(distance, Some(policy))
    }

    fn configure_camera_clip(&self, distance: f32, policy: Option<SharedColorClipPolicy>) -> bool {
        let Some(sphere) = self.model_sphere() else {
            return false;
        };
        let center = sphere.center;
        if !self.component_factory.supports_camera_clip()
            || !center.iter().all(|v| v.is_finite())
            || !distance.is_finite()
            || distance < 0.
            || if policy.is_some() {
                !self.supports_color_override()
            } else {
                self.geometries.borrow().iter().any(|geometry| {
                    geometry.material.program() != &crate::rendering::TEXTURED_NO_LIGHT_PROGRAM
                })
            }
        {
            return false;
        }
        let previous = self.camera_clip.replace(Some((distance, policy)));
        if let Some(rendering) = self.entity.get_rendering_component() {
            for object in rendering.render_objects() {
                if !set_camera_clip(object.as_dyn(), Some((center, distance)), policy) {
                    self.disable_camera_clip();
                    return false;
                }
            }
        }
        if let Some(policy) = policy
            && !previous.is_some_and(|(_, policy)| policy.is_some())
        {
            self.color_override.set(Some(policy.reset_color));
        }
        true
    }

    pub fn camera_clip_distance(&self) -> Option<f32> {
        self.camera_clip.get().map(|(distance, _)| distance)
    }

    pub fn update_camera_clip_distance(&self, distance: f32) -> bool {
        let Some((_, policy)) = self.camera_clip.get() else {
            return false;
        };
        self.configure_camera_clip(distance, policy)
    }

    pub fn disable_camera_clip(&self) {
        let Some((_, policy)) = self.camera_clip.take() else {
            return;
        };
        if let Some(rendering) = self.entity.get_rendering_component() {
            for object in rendering.render_objects() {
                set_camera_clip(object.as_dyn(), None, policy);
            }
        }
        if let Some(policy) = policy {
            self.color_override.set(Some(policy.reset_color));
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

    pub fn override_material(&self, index: usize, material: MaterialDef) {
        assert!(index < self.geometry_count());
        self.replace_material(index, material);
        if self.entity.get_rendering_component().is_some() {
            self.on_loading();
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
        self.authored_rendering.borrow_mut().take();
        let mut objects = vec![];
        let geometries = self.geometries.borrow();
        let mut drawable = geometries
            .iter()
            .filter(|g| !g.indices.is_empty())
            .peekable();
        let batch = if drawable.peek().is_some() {
            match UploadBatchGuard::try_new(&self.component_factory) {
                Ok(batch) => Some(batch),
                Err(error) => {
                    log::warn!("load static mesh: {error}");
                    return;
                }
            }
        } else {
            None
        };
        for geometry in drawable {
            let ro = match self.component_factory.try_create_render_object(
                geometry.vertices.clone(),
                geometry.indices.clone(),
                &geometry.material,
                false,
            ) {
                Ok(object) => object,
                Err(error) => {
                    log::warn!(
                        "load static mesh '{}': {error}",
                        geometry.material.debug_name()
                    );
                    return;
                }
            };
            if !ro.as_dyn().set_alpha_override(self.alpha_override.get()) {
                log::warn!("Static mesh backend rejected model alpha");
            }
            if !ro.as_dyn().set_tint_override(self.tint_override.get()) {
                log::warn!("Static mesh backend rejected model tint");
            }
            if let Some((distance, policy)) = self.camera_clip.get()
                && !set_camera_clip(
                    ro.as_dyn(),
                    Some((self.model_sphere().unwrap().center, distance)),
                    policy,
                )
            {
                log::warn!("Static mesh backend rejected registered camera clipping");
            }
            if !ro.as_dyn().set_color_override(self.color_override.get()) {
                log::warn!("Static mesh backend rejected model color");
            }

            objects.push(ro);
        }

        drop(geometries);
        if let Some(batch) = batch
            && let Err(error) = batch.finish()
        {
            log::warn!("load static mesh: {error}");
            return;
        }
        let component = self.component_factory.create_rendering_component(objects);
        self.entity
            .set_rendering_component(Some(Rc::new(component)));
    }

    fn on_unloading(&self) {
        if let Some(authored) = self.authored_rendering.borrow_mut().take() {
            self.entity.set_rendering_component(Some(authored));
        }
    }

    fn on_updating(&self, delta_sec: f32) -> crosscom::Void {}
}

fn set_camera_clip(
    object: &dyn crate::rendering::RenderObject,
    params: Option<([f32; 3], f32)>,
    policy: Option<SharedColorClipPolicy>,
) -> bool {
    if let Some(policy) = policy {
        object.set_camera_clip_shared_color(params.map(|(center, distance)| {
            SharedColorCameraClip {
                center,
                distance,
                policy,
            }
        }))
    } else {
        object.set_camera_clip(params)
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::rendering::{
        BlendMode, RenderObject, RenderObjectHandle, RenderTarget, RenderingComponent,
        TEXTURED_NO_LIGHT_PROGRAM, Texture, TextureDef, UploadBatchError, VertexBuffer,
        VertexComponents, VideoPlayer,
    };

    type BlendCalls = Rc<RefCell<Vec<(BlendMode, f32)>>>;

    #[derive(Default)]
    pub(in crate::components::mesh) struct ClipFactory {
        calls: Rc<RefCell<Vec<Option<([f32; 3], f32)>>>>,
        blend_calls: Option<BlendCalls>,
        uploads: RefCell<Vec<&'static str>>,
        fail_upload: Cell<Option<&'static str>>,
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
        fn set_custom_material_flag_y(&self, opacity: f32) {
            self.blend_calls
                .as_ref()
                .unwrap()
                .borrow_mut()
                .push((self.blend, opacity));
        }
    }

    impl ComponentFactory for ClipFactory {
        fn try_begin_upload_batch(&self) -> Result<(), UploadBatchError> {
            self.uploads.borrow_mut().push("begin");
            if self.fail_upload.get() == Some("begin") {
                return Err(UploadBatchError::Begin("test failure".into()));
            }
            Ok(())
        }
        fn try_end_upload_batch(&self) -> Result<(), UploadBatchError> {
            self.uploads.borrow_mut().push("flush");
            if self.fail_upload.get() == Some("flush") {
                return Err(UploadBatchError::Finish("test failure".into()));
            }
            Ok(())
        }
        fn supports_camera_clip(&self) -> bool {
            true
        }
        fn supports_custom_material_params(&self) -> bool {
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
            material: MaterialDef::builder(&TEXTURED_NO_LIGHT_PROGRAM).build(),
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
    fn static_mesh_does_not_publish_after_batch_failure() {
        for (phase, calls) in [
            ("begin", &["begin"][..]),
            ("flush", &["begin", "upload", "flush"]),
        ] {
            let entity = crate::scene::CoreEntity::create("static upload failure".into(), true);
            let factory = Rc::new(ClipFactory::default());
            factory.fail_upload.set(Some(phase));
            let mesh = StaticMeshComponent::new(
                entity.clone(),
                vec![Geometry {
                    vertices: VertexBuffer::new(VertexComponents::POSITION, 1),
                    indices: vec![0],
                    material: MaterialDef::builder(&TEXTURED_NO_LIGHT_PROGRAM).build(),
                }],
                factory.clone(),
            );
            mesh.on_loading();
            assert_eq!(factory.uploads.take(), calls);
            assert!(entity.get_rendering_component().is_none());
        }
    }

    #[test]
    fn upload_guard_flushes_once_when_dropped_without_finish() {
        let mock = Rc::new(ClipFactory::default());
        let factory: Rc<dyn ComponentFactory> = mock.clone();
        drop(UploadBatchGuard::try_new(&factory).unwrap());
        assert_eq!(mock.uploads.take(), ["begin", "flush"]);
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
                material: MaterialDef::builder(&TEXTURED_NO_LIGHT_PROGRAM).build(),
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
            material: MaterialDef::builder(&TEXTURED_NO_LIGHT_PROGRAM).build(),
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
    fn draw_override_replaces_and_restores_authored_draws() {
        let entity = crate::scene::CoreEntity::create("mesh node".into(), true);
        let mesh = StaticMeshComponent::new(
            entity.clone(),
            vec![Geometry {
                vertices: VertexBuffer::new(VertexComponents::POSITION, 1),
                indices: vec![0],
                material: MaterialDef::builder(&TEXTURED_NO_LIGHT_PROGRAM)
                    .blend(BlendMode::Opaque)
                    .build(),
            }],
            Rc::new(ClipFactory::default()),
        );
        mesh.on_loading();
        let authored = entity.get_rendering_component().unwrap();
        let override_component = Rc::new(RenderingComponent::new());
        mesh.set_draw_override(Some(override_component.clone()));
        assert!(Rc::ptr_eq(
            &override_component,
            &entity.get_rendering_component().unwrap()
        ));
        mesh.set_draw_override(None);
        assert!(Rc::ptr_eq(
            &authored,
            &entity.get_rendering_component().unwrap()
        ));
    }
}
