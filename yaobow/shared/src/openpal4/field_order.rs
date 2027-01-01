use std::{
    cell::{Cell, RefCell},
    cmp::Reverse,
    collections::HashMap,
    rc::{Rc, Weak},
};

use crosscom::ComRc;
use radiance::{
    comdef::{IArmatureComponent, IEntity, IEntityExt, IStaticMeshComponent},
    components::mesh::{StaticMeshComponent, armature::ArmatureComponent},
    math::Mat44,
    rendering::{
        DefaultScenePreparer, DepthMode, PreparedDraw, PreparedView, RenderCandidate,
        ScenePrepareContext, ScenePreparer, ViewPurpose,
    },
    scene::{Camera, CoreEntity, CoreScene, Frustum},
};

use crate::{
    compat::rw::{
        bsp_visibility::{BspView, BspVisibility},
        deferred::{
            DeferredMatrixSnapshots, RwDeferredEntityExt, RwDeferredSceneExt,
            atomic_sphere_visible, deferred_world_sphere,
        },
    },
    loaders::bsp::BspDrawSectorBounds,
};

#[derive(Default)]
pub(crate) struct FieldClump {
    managed: Cell<bool>,
    cold_pending: Cell<bool>,
    mounted: Cell<bool>,
    ordered_held: Cell<bool>,
    // A re-add may still be on the existing dirty queue. Its old ties
    // disappear immediately, but the queue position must not be reset.
    pub(crate) registered_after: Cell<Option<u64>>,
}

impl FieldClump {
    pub(crate) fn attach(self: &Rc<Self>, entity: &CoreEntity, callback_ordinal: u32) {
        entity.set_user_data(Some(self.clone()));
        entity.set_deferred_atomic_ordinal(Some(callback_ordinal));
    }

    pub(crate) fn set_registered(scene: &CoreScene, entity: &ComRc<IEntity>, active: bool) {
        let core = entity.inner::<CoreEntity>();
        let Some(clump) = core.user_data::<Self>() else {
            return;
        };
        if clump.cold_pending.get() {
            return;
        }
        clump.managed.set(true);
        if active && (!clump.mounted.get() || clump.ordered_held.get()) {
            if !clump.ordered_held.get() {
                scene.track_deferred_frame(entity);
            }
            clump
                .registered_after
                .set(Some(core.deferred_frame_sync_serial().unwrap_or(0)));
            core.mark_deferred_frame();
        } else {
            clump.registered_after.set(None);
        }
    }

    pub(super) fn stage_cold(scene: &CoreScene, entity: &ComRc<IEntity>) {
        let core = entity.inner::<CoreEntity>();
        if let Some(clump) = core.user_data::<Self>() {
            clump.managed.set(true);
            clump.cold_pending.set(true);
            // Bind the root before restore can write its pose, without making it dirty.
            scene.track_deferred_frame(entity);
        }
    }

    pub(super) fn cold_pending(entity: &CoreEntity) -> bool {
        entity
            .user_data::<Self>()
            .is_some_and(|clump| clump.cold_pending.get())
    }

    #[cfg(vulkan)]
    pub(super) fn release_order(entity: &CoreEntity) {
        if let Some(clump) = entity.user_data::<Self>() {
            clump.cold_pending.set(false);
            clump.managed.set(false);
            clump.registered_after.set(None);
        }
    }

    pub(super) fn finish_cold(scene: &CoreScene, entity: &ComRc<IEntity>, active: bool) {
        if let Some(clump) = entity.inner::<CoreEntity>().user_data::<Self>()
            && clump.cold_pending.replace(false)
        {
            Self::set_registered(scene, entity, active);
        }
    }

    pub(super) fn mark_transform_write(entity: &CoreEntity) {
        if entity.user_data::<Self>().is_some() {
            entity.mark_deferred_frame();
        }
    }

    pub(super) fn set_mounted(entity: &CoreEntity, mounted: bool) {
        if let Some(clump) = entity.user_data::<Self>() {
            clump.mounted.set(mounted);
            if mounted {
                clump.registered_after.set(None);
            } else if clump.ordered_held.replace(false) {
                clump.registered_after.set(None);
                entity.renew_deferred_frame();
            }
        }
    }
}

struct HolderPoseObserver(Weak<dyn Fn()>);

pub(super) fn mark_holder_write(holder: &ComRc<IEntity>) {
    let core = holder.inner::<CoreEntity>();
    if core
        .user_data::<HolderPoseObserver>()
        .is_some_and(|observer| observer.0.strong_count() != 0)
    {
        core.mark_deferred_frame();
    }
}

pub(super) struct OrderedHeldClump {
    frames: Vec<ComRc<IEntity>>,
    _snapshots: Rc<DeferredMatrixSnapshots>,
    _observer: Rc<dyn Fn()>,
}

impl OrderedHeldClump {
    pub(super) fn bind(
        scene: &CoreScene,
        holder: &ComRc<IEntity>,
        prop: &ComRc<IEntity>,
        other: Option<&ComRc<IEntity>>,
    ) -> Option<Self> {
        scene.bsp_visibility()?;
        let armature = holder
            .get_component(IArmatureComponent::uuid())?
            .query_interface::<IArmatureComponent>()?;
        let armature = armature.inner::<ArmatureComponent>();
        if armature.is_frame_driven() {
            return None;
        }
        let clump = prop.inner::<CoreEntity>().user_data::<FieldClump>()?;
        let mut frames = Vec::new();
        let mut nodes = vec![prop.clone()];
        while let Some(node) = nodes.pop() {
            let core = node.inner::<CoreEntity>();
            nodes.extend(core.children());
            if core
                .user_data::<FieldClump>()
                .is_some_and(|owner| Rc::ptr_eq(&owner, &clump))
                && node.get_component(IStaticMeshComponent::uuid()).is_some()
            {
                frames.push(node);
            }
        }
        if frames.is_empty() {
            return None;
        }

        let branches = [Some(prop), other]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>();
        if !scene.bind_deferred_frame_tree(holder, &branches) {
            log::warn!(
                "Could not bind PAL4 held clump {:?} under its holder",
                prop.name()
            );
            return None;
        }
        let core = holder.inner::<CoreEntity>();
        let observer = if let Some(callback) = core
            .user_data::<HolderPoseObserver>()
            .and_then(|observer| observer.0.upgrade())
        {
            callback
        } else {
            let callback = core.deferred_object_notifier()?;
            let weak = Rc::downgrade(&callback);
            armature.set_detached_pose_observer(Some(weak.clone()));
            core.set_user_data(Some(Rc::new(HolderPoseObserver(weak))));
            callback
        };
        let snapshots = scene.track_deferred_matrices(holder, frames.clone());
        for (index, frame) in frames.iter().enumerate() {
            HeldDrawMatrix::attach(frame.inner::<CoreEntity>(), &snapshots, index);
        }
        clump.ordered_held.set(true);
        FieldClump::set_registered(scene, prop, true);
        Some(Self {
            frames,
            _snapshots: snapshots,
            _observer: observer,
        })
    }
}

impl Drop for OrderedHeldClump {
    fn drop(&mut self) {
        for frame in &self.frames {
            frame
                .inner::<CoreEntity>()
                .set_user_data::<HeldDrawMatrix>(None);
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum SectorDraw {
    Bsp,
    Atomic(Reverse<(u64, u32, u32)>),
}

type SectorOrder = (usize, SectorDraw);

pub(super) struct HeldDrawMatrix {
    snapshots: Weak<DeferredMatrixSnapshots>,
    index: usize,
}

impl HeldDrawMatrix {
    pub(super) fn attach(
        entity: &CoreEntity,
        snapshots: &Rc<DeferredMatrixSnapshots>,
        index: usize,
    ) {
        entity.set_user_data(Some(Rc::new(Self {
            snapshots: Rc::downgrade(snapshots),
            index,
        })));
    }

    fn matrix(&self) -> Option<Mat44> {
        self.snapshots.upgrade()?.matrix(self.index)
    }
}

struct FieldView {
    eye: [f32; 3],
    min: [f32; 3],
    max: [f32; 3],
    ranks: HashMap<usize, usize>,
    entities: HashMap<usize, SectorOrder>,
}

struct FieldOrderPreparer {
    tree: Rc<BspVisibility>,
    view: RefCell<Option<FieldView>>,
}

pub(super) fn install(scene: &CoreScene) {
    if let Some(tree) = scene.bsp_visibility() {
        scene.set_main_draw_preparer(Rc::new(FieldOrderPreparer {
            tree,
            view: RefCell::new(None),
        }));
    }
}

impl ScenePreparer for FieldOrderPreparer {
    fn supports_basic_main_view(&self) -> bool {
        true
    }

    fn begin_view_culling(&self, camera: &Camera, frustum: &Frustum) {
        let (eye, min, max) = BspView::compute_bounds(camera);
        let ranks = BspView::from_bounds(&self.tree, frustum, eye, min, max)
            .visible_leaf_ordinals()
            .into_iter()
            .enumerate()
            .map(|(rank, ordinal)| (ordinal, rank))
            .collect();
        *self.view.borrow_mut() = Some(FieldView {
            eye,
            min,
            max,
            ranks,
            entities: HashMap::new(),
        });
    }

    fn visit_primary_view_entity(
        &self,
        index: usize,
        entity: &ComRc<IEntity>,
        world: &mut Mat44,
        frustum: &Frustum,
    ) -> Option<bool> {
        let mut view = self.view.borrow_mut();
        let view = view.as_mut()?;
        let core = entity.inner::<CoreEntity>();
        let order = if let Some(sector) = core.user_data::<BspDrawSectorBounds>() {
            view.ranks
                .get(&sector.ordinal)
                .copied()
                .map(|rank| (rank, SectorDraw::Bsp))
        } else {
            let clump = core.user_data::<FieldClump>().filter(|clump| {
                clump.managed.get() && (!clump.mounted.get() || clump.ordered_held.get())
            })?;
            if let Some(snapshot) = core.user_data::<HeldDrawMatrix>() {
                let Some(matrix) = snapshot.matrix() else {
                    return Some(false);
                };
                *world = matrix;
            }
            let mesh = entity.get_component(IStaticMeshComponent::uuid())?;
            let sphere = mesh.inner::<StaticMeshComponent>().model_sphere()?;
            let sphere = deferred_world_sphere(world, sphere)?;
            clump.registered_after.get().and_then(|cutoff| {
                let sync = core.deferred_atomic_sync_key()?;
                if sync.0 <= cutoff || !atomic_sphere_visible(sphere, frustum) {
                    return None;
                }
                let bsp = BspView::from_bounds(&self.tree, frustum, view.eye, view.min, view.max);
                let (BspVisibility::Leaf { ordinal, .. }, _) = bsp.first_visible_tie(sphere)?
                else {
                    return None;
                };
                Some((*view.ranks.get(ordinal)?, SectorDraw::Atomic(Reverse(sync))))
            })
        };
        if let Some(order) = order {
            view.entities.insert(index, order);
        }
        Some(order.is_some())
    }

    fn prepare_view(&self, ctx: &ScenePrepareContext<'_>) -> PreparedView {
        let view = self.view.borrow();
        let Some(view) = view.as_ref().filter(|view| {
            !view.entities.is_empty()
                && matches!(ctx.view_purpose, ViewPurpose::Main | ViewPurpose::Capture)
        }) else {
            return DefaultScenePreparer.prepare_view(ctx);
        };
        let mut candidates = ctx.candidates.to_vec();
        let key = |candidate: &RenderCandidate| {
            candidate_sort_key(
                candidate,
                view.entities.get(&candidate.entity_index).copied(),
            )
        };
        candidates.sort_unstable_by_key(key);

        // The ordered field prefix is one draw range, regardless of material blend.
        let ordered_count = candidates
            .iter()
            .take_while(|candidate| key(candidate).0 < 2)
            .count();
        let opaque_count = ordered_count
            + candidates[ordered_count..]
                .iter()
                .take_while(|candidate| candidate.candidate_index < ctx.opaque_count)
                .count();
        let cutout_count = candidates[opaque_count..]
            .iter()
            .take_while(|candidate| candidate.candidate_index < ctx.opaque_count + ctx.cutout_count)
            .count();
        let mut prepared = DefaultScenePreparer.prepare_view(&ScenePrepareContext {
            candidates: &candidates,
            opaque_count,
            cutout_count,
            transparent_count: candidates.len() - opaque_count - cutout_count,
            ..ctx.clone()
        });
        prepared.custom_draws = Some(
            candidates
                .iter()
                .map(|candidate| PreparedDraw {
                    candidate_index: candidate.candidate_index,
                })
                .collect(),
        );
        prepared
    }
}

fn candidate_sort_key(
    candidate: &RenderCandidate,
    order: Option<SectorOrder>,
) -> (u8, SectorOrder, usize, usize) {
    let default = (0, SectorDraw::Bsp);
    if candidate.depth == DepthMode::Skybox {
        (0, default, 0, candidate.candidate_index)
    } else if let Some(order) = order {
        (1, order, candidate.object_index, candidate.candidate_index)
    } else {
        (2, default, 0, candidate.candidate_index)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use radiance::rendering::{
        BackendCapabilities, BlendMode, CullMode, DrawListKind, FrameClocks, FramePass, ProgramKey,
        SurfaceRole,
    };

    #[cfg(vulkan)]
    #[test]
    #[ignore = "requires Vulkan"]
    fn overlapping_gob_pixels_follow_same_pose_resync_without_duplicate_draws() {
        use crate::programs::PAL4_EFFECT_PROGRAM;
        use radiance::{
            comdef::{IComponent, IEntityExt},
            components::mesh::Geometry,
            math::{BoundingSphere, Vec2, Vec3},
            rendering::{
                HeadlessSceneRenderer, MaterialDef, TextureStore, VertexBuffer, VertexComponents,
            },
            scene::ISceneExt,
        };

        let mut renderer = HeadlessSceneRenderer::try_new(32, 32).unwrap();
        let scene = CoreScene::create();
        let core = scene.inner::<CoreScene>();
        scene.camera_mut().set_aspect(1.0);
        scene.camera_mut().set_orthographic(2.0);
        scene.camera_mut().set_clip_planes(0.1, 10.0);
        let leaf = |ordinal, min_x, max_x| {
            Box::new(BspVisibility::Leaf {
                ordinal,
                min: [min_x, -1.0, -3.0],
                max: [max_x, 1.0, -1.0],
            })
        };
        core.set_bsp_visibility(BspVisibility::Split {
            axis: 0,
            split: 0.0,
            left_max: 0.0,
            right_min: 0.0,
            left: leaf(0, -1.0, 0.0),
            right: leaf(1, 0.0, 1.0),
        });
        install(core);
        assert!(core.scene_preparer().supports_basic_main_view());

        let [red, blue] = [
            ("red field tie", [255, 0, 0, 128]),
            ("blue field tie", [0, 0, 255, 128]),
        ]
        .map(|(name, rgba)| {
            let texture = TextureStore::get_or_update(name, || {
                Some(image::RgbaImage::from_pixel(1, 1, image::Rgba(rgba)))
            });
            let material = MaterialDef::builder(&PAL4_EFFECT_PROGRAM)
                .textures_with_samplers(vec![texture], vec![Default::default()])
                .build()
                .with_cull(CullMode::None)
                .with_blend(BlendMode::AlphaBlend);
            let mut vertices = VertexBuffer::new(material.program_desc().vertex_components, 4);
            for (i, (x, y)) in [(-0.5, -0.5), (0.5, -0.5), (0.5, 0.5), (-0.5, 0.5)]
                .into_iter()
                .enumerate()
            {
                vertices.set_component(i, VertexComponents::POSITION, |p| {
                    *p = Vec3::new(x, y, -2.0)
                });
                vertices.set_component(i, VertexComponents::TEXCOORD, |p| *p = Vec2::new(0.5, 0.5));
                vertices.set_component(i, VertexComponents::DIFFUSE_ARGB, |p| *p = u32::MAX);
            }
            let entity = CoreEntity::create(name.into(), true);
            let mesh = StaticMeshComponent::new(
                entity.clone(),
                vec![Geometry {
                    material,
                    vertices,
                    indices: vec![0, 1, 2, 0, 2, 3],
                }],
                renderer.factory(),
            );
            mesh.set_model_sphere(BoundingSphere {
                center: [0.0, 0.0, -2.0],
                radius: 0.75,
            });
            entity.add_component(
                IStaticMeshComponent::uuid(),
                ComRc::<IComponent>::from_object(mesh),
            );
            Rc::new(FieldClump::default()).attach(entity.inner::<CoreEntity>(), 0);
            FieldClump::set_registered(core, &entity, true);
            scene.add_entity(entity.clone());
            entity
        });
        scene.load();
        scene.update(0.0);

        let mut pixel = || {
            let rgba = renderer
                .try_render_scene_rgba(&scene, [0.0, 0.0, 0.0, 1.0])
                .unwrap();
            let offset = (16 * 32 + 16) * 4;
            <[u8; 4]>::try_from(&rgba[offset..offset + 4]).unwrap()
        };
        let blue_last = pixel();
        assert!(
            blue_last[2] > blue_last[0] && blue_last[0] > 0,
            "{blue_last:?}"
        );
        FieldClump::mark_transform_write(blue.inner::<CoreEntity>());
        let red_last = pixel();
        assert!(red_last[0] > red_last[2] && red_last[2] > 0, "{red_last:?}");

        FieldClump::set_registered(core, &blue, false);
        let red_only = pixel();
        assert_eq!((red_only[0], red_only[2]), (red_last[0], 0));
        FieldClump::set_registered(core, &blue, true);
        assert_eq!(pixel(), red_last);
        FieldClump::set_registered(core, &red, false);
        let blue_only = pixel();
        assert_eq!((blue_only[0], blue_only[2]), (0, blue_last[2]));

        FieldClump::set_mounted(red.inner::<CoreEntity>(), true);
        FieldClump::set_registered(core, &red, true);
        let mounted = pixel();
        assert!(mounted[0] > 0 && mounted[2] > 0, "{mounted:?}");
        FieldClump::set_mounted(red.inner::<CoreEntity>(), false);
        assert_eq!(pixel(), blue_only);

        FieldClump::set_registered(core, &red, true);
        let both = pixel();
        let red_core = red.inner::<CoreEntity>();
        let snapshots = core.track_deferred_matrices(&red, vec![red.clone()]);
        HeldDrawMatrix::attach(red_core, &snapshots, 0);
        red_core.mark_deferred_frame();
        assert_eq!(pixel(), both);

        red.transform()
            .borrow_mut()
            .set_position(&Vec3::new(0.75, 0.0, 0.0));
        scene.update(0.0);
        red_core.mark_deferred_objects();
        assert_eq!(pixel(), both);
        red_core.mark_deferred_frame();
        assert_eq!(pixel(), blue_only);

        red.transform()
            .borrow_mut()
            .set_position(&Vec3::new(0.0, 0.0, 0.0));
        scene.update(0.0);
        red_core.set_user_data::<HeldDrawMatrix>(None);
        drop(snapshots);
        red_core.mark_deferred_frame();
        assert_eq!(pixel(), both);

        let mesh = red.get_component(IStaticMeshComponent::uuid()).unwrap();
        let mesh = mesh.inner::<StaticMeshComponent>();
        let serial = red.inner::<CoreEntity>().deferred_frame_sync_serial();
        assert!(
            mesh.enable_camera_clip_shared_color(
                27.0,
                crate::openpal4::field_clip::FIELD_CLIP_POLICY
            )
        );
        let ramp = pixel();
        assert!(ramp[0] > 0 && ramp[0] < both[0], "{ramp:?} vs {both:?}");
        assert!(mesh.update_camera_clip_distance(2.0));
        assert_eq!(pixel(), blue_only);
        assert!(mesh.update_camera_clip_distance(1.0));
        assert_eq!(pixel(), blue_only);
        assert!(mesh.update_camera_clip_distance(52.0));
        assert_eq!(pixel(), both);
        assert_eq!(
            red.inner::<CoreEntity>().deferred_frame_sync_serial(),
            serial
        );
    }

    #[test]
    fn overlapping_field_packets_follow_sector_and_sync_order_across_blend_buckets() {
        let candidate =
            |candidate_index, entity_index, object_index, blend, depth| RenderCandidate {
                candidate_index,
                entity_index,
                object_index,
                program: ProgramKey("test"),
                surface_role: SurfaceRole::Standard,
                blend,
                depth,
                cull: CullMode::None,
                casts_shadow: false,
                world_bounds: None,
                camera_distance_sq: 0.0,
            };
        use BlendMode::{AlphaBlend, AlphaTest, Opaque};
        use DepthMode::{Skybox, TestWriteLessEqual};
        let candidates = [
            candidate(0, 0, 0, Opaque, Skybox),
            candidate(1, 3, 1, Opaque, TestWriteLessEqual),
            candidate(2, 1, 1, Opaque, TestWriteLessEqual),
            candidate(3, 2, 0, Opaque, TestWriteLessEqual),
            candidate(4, 5, 0, Opaque, TestWriteLessEqual),
            candidate(5, 4, 0, AlphaTest, TestWriteLessEqual),
            candidate(6, 1, 0, AlphaBlend, TestWriteLessEqual),
            candidate(7, 3, 0, AlphaBlend, TestWriteLessEqual),
            candidate(8, 6, 0, AlphaBlend, TestWriteLessEqual),
        ];
        let ctx = ScenePrepareContext {
            view_purpose: ViewPurpose::Main,
            camera: None,
            viewport_extent: (640, 480),
            clocks: FrameClocks::default(),
            capabilities: BackendCapabilities::BASIC_OFFSCREEN,
            candidates: &candidates,
            lighting: &Default::default(),
            opaque_count: 5,
            cutout_count: 1,
            transparent_count: 3,
            shadow_cascade_counts: &[],
            reflection_sky_count: 0,
            reflection_opaque_count: 0,
            reflection_cutout_count: 0,
            reflection_sun_count: 0,
            reflection_only_count: 0,
            reflection_deferred_skin_count: 0,
            primary_water: None,
            has_water_refraction: false,
            custom_fullscreen_effect: None,
            color_visibility_probe: None,
            shadow_tile_size: None,
        };
        let preparer = FieldOrderPreparer {
            tree: Rc::new(BspVisibility::Leaf {
                ordinal: 1,
                min: [-1.0; 3],
                max: [1.0; 3],
            }),
            view: RefCell::new(None),
        };
        let ordered = |left, right, sync| {
            *preparer.view.borrow_mut() = Some(FieldView {
                eye: [0.0; 3],
                min: [-1.0; 3],
                max: [1.0; 3],
                ranks: HashMap::new(),
                entities: HashMap::from([
                    (1, (left, SectorDraw::Bsp)),
                    (2, (right, SectorDraw::Bsp)),
                    (3, (0, SectorDraw::Atomic(Reverse((2, 0, 0))))),
                    (4, (0, SectorDraw::Atomic(Reverse((sync, 0, 0))))),
                ]),
            });
            let prepared = preparer.prepare_view(&ctx);
            let draws = prepared.custom_draws.unwrap();
            prepared
                .plan
                .passes()
                .iter()
                .flat_map(|pass| match pass {
                    FramePass::DrawRange {
                        list: DrawListKind::Main,
                        range,
                        ..
                    } => &draws[range.clone()],
                    _ => &[],
                })
                .map(|draw| draw.candidate_index)
                .collect::<Vec<_>>()
        };

        assert_eq!(ordered(0, 1, 1), [0, 6, 2, 7, 1, 5, 3, 4, 8]);
        assert_eq!(ordered(0, 1, 3), [0, 6, 2, 5, 7, 1, 3, 4, 8]);
        assert_eq!(ordered(1, 0, 3), [0, 3, 5, 7, 1, 6, 2, 4, 8]);
        assert!(
            preparer
                .prepare_view(&ScenePrepareContext {
                    view_purpose: ViewPurpose::OffscreenTarget,
                    ..ctx
                })
                .custom_draws
                .is_none()
        );
    }
}
