use std::{
    collections::{HashMap, HashSet},
    ffi::c_void,
    rc::Rc,
};

use agent_server::protocol::{
    ActorPose, ActorPoseStructure, ActorPoseWork, ActorSkinAtomic, ActorSkinClump,
    CapturedBucketDraw, CapturedPlanarDraw, PoseNode, SkinClumpPlacementInputs,
    SkinClumpRootInputs, SkinDrawSource,
};
use crosscom::ComRc;
use radiance::{
    comdef::{IArmatureComponent, IEntity, IEntityExt},
    components::mesh::skinned_mesh::ArmatureComponent,
};
use shared::loaders::dff::{Pal5SkinAtomicSource, Pal5SkinClumpSource};

type Bucket = HashMap<*const c_void, Vec<CapturedBucketDraw>>;
type CaptureBounds = ([f32; 3], [f32; 3]);

fn finite_bounds(bounds: Option<CaptureBounds>) -> Option<CaptureBounds> {
    bounds.filter(|(min, max)| min.iter().chain(max).all(|value| value.is_finite()))
}

#[derive(Default)]
pub(super) struct PoseBuckets {
    opaque: Bucket,
    cutout: Bucket,
    transparent: Bucket,
    mirror: Bucket,
    planar: HashMap<*const c_void, Vec<CapturedPlanarDraw>>,
    other_mirror: HashSet<*const c_void>,
    shadow: HashSet<*const c_void>,
}

impl PoseBuckets {
    pub(super) fn from_scene(scene: &radiance::scene::CoreScene) -> Self {
        let main = scene.capture_main_draws();
        Self {
            opaque: index_main_draws(&main.opaque),
            cutout: index_main_draws(&main.cutout),
            transparent: index_main_draws(&main.transparent),
            mirror: index_mirror_draws(&scene.capture_mirror_skin_draws()),
            planar: index_planar_draws(&scene.capture_planar_draws()),
            other_mirror: scene
                .capture_other_mirror_draws()
                .iter()
                .map(|(entity, _)| entity.ptr_value())
                .collect(),
            shadow: scene
                .capture_shadow_draws()
                .iter()
                .map(|(entity, _)| entity.ptr_value())
                .collect(),
        }
    }
}

fn index_planar_draws(
    draws: &[Option<radiance::scene::PlanarDrawCapture>],
) -> HashMap<*const c_void, Vec<CapturedPlanarDraw>> {
    let mut indexed = HashMap::<_, Vec<_>>::new();
    for (draw_index, draw) in draws.iter().enumerate() {
        if let Some(draw) = draw {
            indexed
                .entry(draw.entity.ptr_value())
                .or_default()
                .push(CapturedPlanarDraw {
                    draw_index,
                    object_index: draw.object_index,
                    list: draw.list.into(),
                    index_count: draw.index_count,
                    material_blend: format!("{:?}", draw.material_blend),
                    material_depth: format!("{:?}", draw.material_depth),
                    split_tail: draw.split_tail,
                });
        }
    }
    indexed
}

fn index_draws<'a>(
    draws: impl Iterator<Item = (&'a ComRc<IEntity>, CapturedBucketDraw)>,
) -> Bucket {
    let mut indexed = Bucket::new();
    for (entity, draw) in draws {
        indexed.entry(entity.ptr_value()).or_default().push(draw);
    }
    indexed
}

fn index_main_draws(draws: &[radiance::scene::MainDrawCapture]) -> Bucket {
    index_draws(draws.iter().enumerate().map(|(bucket_index, draw)| {
        (
            &draw.entity,
            CapturedBucketDraw {
                bucket_index,
                object_index: draw.object_index,
                camera_distance_sq: draw
                    .camera_distance_sq
                    .is_finite()
                    .then_some(draw.camera_distance_sq),
                world_bounds: finite_bounds(draw.world_bounds),
                mirror_only: None,
            },
        )
    }))
}

fn index_mirror_draws(draws: &[Option<radiance::scene::MirrorSkinDrawCapture>]) -> Bucket {
    index_draws(draws.iter().enumerate().filter_map(|(bucket_index, draw)| {
        let draw = draw.as_ref()?;
        Some((
            &draw.entity,
            CapturedBucketDraw {
                bucket_index,
                object_index: draw.object_index,
                camera_distance_sq: None,
                world_bounds: finite_bounds(draw.world_bounds),
                mirror_only: Some(draw.mirror_only),
            },
        ))
    }))
}

struct SkinSources {
    actor_transform: Rc<std::cell::RefCell<radiance::math::Transform>>,
    instances: HashMap<*const Pal5SkinClumpSource, usize>,
    clumps: Vec<ActorSkinClump>,
}

impl SkinSources {
    fn register(&mut self, source: &Pal5SkinAtomicSource) -> SkinDrawSource {
        let clump_instance = *self
            .instances
            .entry(Rc::as_ptr(&source.clump))
            .or_insert_with(|| {
                let index = self.clumps.len();
                self.clumps.push(ActorSkinClump {
                    dff_clump_index: source.clump.clump_index,
                    placement_inputs: source.clump.placement.as_ref().map(|placement| {
                        let container = placement.container.upgrade();
                        SkinClumpPlacementInputs {
                            container_is_actor: container
                                .as_ref()
                                .map(|local| Rc::ptr_eq(local, &self.actor_transform)),
                            container_local: container
                                .map(|local| *local.borrow().matrix().floats()),
                            modelling_root: placement.root.as_ref().map(|root| {
                                SkinClumpRootInputs {
                                    frame_index: root.frame_index,
                                    authored_local: *root.authored_local.floats(),
                                    current_local: root
                                        .current_local
                                        .upgrade()
                                        .map(|local| *local.borrow().matrix().floats()),
                                }
                            }),
                        }
                    }),
                    atomics: source
                        .clump
                        .atomics
                        .iter()
                        .map(|atomic| ActorSkinAtomic {
                            has_skin_geometry: atomic.has_skin_geometry,
                            authored_flags: atomic.authored_flags,
                            authored_secondary_flags: atomic.authored_secondary_flags,
                            first_material_matfx: atomic.first_material_matfx,
                        })
                        .collect(),
                });
                index
            });
        SkinDrawSource {
            clump_instance,
            atomic_index: source.atomic_index,
            frame_index: source.frame_index,
            geometry_index: source.geometry_index,
        }
    }
}

pub(super) fn capture_actor(
    kind: &str,
    id: i32,
    model_id: Option<i32>,
    animation_id: Option<i32>,
    entity: &ComRc<IEntity>,
    buckets: &PoseBuckets,
) -> ActorPose {
    let armature = entity
        .get_component(IArmatureComponent::uuid())
        .and_then(|c| c.query_interface::<IArmatureComponent>());
    let armature = armature.as_ref().map(|a| a.inner::<ArmatureComponent>());
    let bones = armature.map_or_else(Vec::new, ArmatureComponent::bones);
    // Keep palette order and socket children without walking the same bone branches twice.
    let bone_ids = bones.iter().map(ComRc::ptr_value).collect();
    let mut sources = SkinSources {
        actor_transform: entity.transform(),
        instances: HashMap::new(),
        clumps: Vec::new(),
    };
    ActorPose {
        kind: kind.into(),
        id,
        model_id,
        animation_id,
        animation_state: armature.map(|a| format!("{:?}", a.animation_state())),
        animation_tick: armature.map(ArmatureComponent::animation_tick),
        pose_structure: armature.map(|armature| {
            let structure = armature.pose_structure();
            ActorPoseStructure {
                frame_driven: structure.frame_driven,
                compact_ticks: structure.compact_ticks,
                compact_publication: structure.compact_publication,
                mirrored_frames: structure.mirrored_frames,
                mirrored_frames_with_dependents: structure.mirrored_frames_with_dependents,
            }
        }),
        pose_work: armature
            .and_then(ArmatureComponent::pose_work)
            .map(|work| ActorPoseWork {
                capture_id: work.capture_id,
                tick_calls: work.tick.calls,
                tick_ns: work.tick.total_ns,
                publication_calls: work.publication.calls,
                publication_ns: work.publication.total_ns,
                projectile_socket_reads: work.projectile_socket_reads,
                light_anchor_reads: work.light_anchor_reads,
                palette_refresh_calls: work.palette_refresh.calls,
                palette_refresh_ns: work.palette_refresh.total_ns,
                palette_all_hit_calls: work.palette_all_hits.calls,
                palette_all_hit_ns: work.palette_all_hits.total_ns,
                palette_all_hit_joint_visits: work.palette_all_hit_joint_visits,
                palette_joint_visits: work.palette_joint_visits,
                palette_matrices_built: work.palette_matrices_built,
            }),
        root: capture_node(entity, &bone_ids, &mut sources, buckets),
        bones: bones
            .iter()
            .map(|b| capture_node(b, &bone_ids, &mut sources, buckets))
            .collect(),
        skin_clumps: sources.clumps,
    }
}

fn capture_node(
    entity: &ComRc<IEntity>,
    bone_ids: &HashSet<*const c_void>,
    sources: &mut SkinSources,
    buckets: &PoseBuckets,
) -> PoseNode {
    let transform = entity.world_transform();
    let draws = |bucket: &Bucket| bucket.get(&entity.ptr_value()).cloned().unwrap_or_default();
    PoseNode {
        name: entity.name(),
        visible: entity.visible(),
        enabled: entity.enabled(),
        world: std::array::from_fn(|i| transform.matrix()[i]),
        skin_source: entity
            .inner::<radiance::scene::CoreEntity>()
            .user_data::<Pal5SkinAtomicSource>()
            .map(|source| sources.register(&source)),
        main_opaque_draws: draws(&buckets.opaque),
        main_cutout_draws: draws(&buckets.cutout),
        main_transparent_draws: draws(&buckets.transparent),
        mirror_deferred_skin_draws: draws(&buckets.mirror),
        planar_mirror_draws: buckets
            .planar
            .get(&entity.ptr_value())
            .cloned()
            .unwrap_or_default(),
        in_other_mirror_bucket: buckets.other_mirror.contains(&entity.ptr_value()),
        in_shadow_bucket: buckets.shadow.contains(&entity.ptr_value()),
        children: entity
            .children()
            .iter()
            .filter(|child| !bone_ids.contains(&child.ptr_value()))
            .map(|child| capture_node(child, bone_ids, sources, buckets))
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use radiance::{
        comdef::IComponent,
        math::{Transform, Vec3},
        scene::CoreEntity,
    };

    #[test]
    fn actor_capture_joins_split_draws_but_not_separate_clump_instances() {
        use shared::loaders::dff::{
            Pal5ClumpAtomicInput, Pal5ClumpPlacementSource, Pal5ClumpRootSource,
        };

        let actor = CoreEntity::create("actor".into(), true);
        actor
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(10., 20., 30.));
        let modelling_root = CoreEntity::create("modelling root".into(), true);
        modelling_root
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(2., 3., 4.));
        let authored = radiance::math::Mat44::new_identity();
        let attachment = CoreEntity::create("attachment".into(), true);
        *attachment.transform().borrow_mut() = actor.transform().borrow().clone();
        for owner in [&actor, &attachment] {
            let clump = Rc::new(Pal5SkinClumpSource {
                clump_index: 0,
                placement: Some(Pal5ClumpPlacementSource {
                    container: Rc::downgrade(&owner.transform()),
                    root: Some(Pal5ClumpRootSource {
                        frame_index: 0,
                        authored_local: authored,
                        current_local: Rc::downgrade(&modelling_root.transform()),
                    }),
                }),
                atomics: Box::new([
                    Pal5ClumpAtomicInput {
                        has_skin_geometry: false,
                        authored_flags: 4,
                        authored_secondary_flags: 0,
                        first_material_matfx: None,
                    },
                    Pal5ClumpAtomicInput {
                        has_skin_geometry: true,
                        authored_flags: 0x20000,
                        authored_secondary_flags: 4,
                        first_material_matfx: Some(3),
                    },
                ]),
            });
            let source = Rc::new(Pal5SkinAtomicSource {
                clump,
                atomic_index: 1,
                frame_index: 2,
                geometry_index: 3,
            });
            for _ in 0..2 {
                let draw = CoreEntity::create("draw".into(), true);
                draw.inner::<CoreEntity>()
                    .set_user_data(Some(source.clone()));
                actor.attach(draw);
            }
        }
        let children = actor.children();
        let bounds = Some(([1., 2., 3.], [4., 5., 6.]));
        let capture = |entity: &ComRc<IEntity>, object_index, camera_distance_sq, world_bounds| {
            radiance::scene::MainDrawCapture {
                entity: entity.clone(),
                object_index,
                world_bounds,
                camera_distance_sq,
            }
        };
        let main = [
            capture(&children[1], 0, 100., bounds),
            capture(&children[3], 2, 60., None),
            capture(&children[1], 1, 25., None),
        ];
        let mirror_bounds = Some(([-4., -3., -2.], [1., 2., 3.]));
        let mirror = [
            None,
            Some(radiance::scene::MirrorSkinDrawCapture {
                entity: children[3].clone(),
                object_index: 2,
                world_bounds: None,
                mirror_only: false,
            }),
            Some(radiance::scene::MirrorSkinDrawCapture {
                entity: children[3].clone(),
                object_index: 4,
                world_bounds: mirror_bounds,
                mirror_only: true,
            }),
        ];
        let opaque = [
            capture(&actor, 0, 4., None),
            capture(&children[0], 3, 5., None),
        ];
        let cutout = [capture(&children[0], 4, 6., bounds)];
        let planar_draw = |split_tail| radiance::scene::PlanarDrawCapture {
            entity: children[0].clone(),
            object_index: 4,
            list: "cutout",
            index_count: 9,
            material_blend: radiance::rendering::BlendMode::AlphaTest,
            material_depth: radiance::rendering::DepthMode::TestWrite,
            split_tail,
        };
        let planar = [None, Some(planar_draw(false)), Some(planar_draw(true))];
        let bucket = PoseBuckets {
            opaque: index_main_draws(&opaque),
            cutout: index_main_draws(&cutout),
            transparent: index_main_draws(&main),
            mirror: index_mirror_draws(&mirror),
            planar: index_planar_draws(&planar),
            other_mirror: HashSet::from([children[0].ptr_value()]),
            shadow: HashSet::from([children[2].ptr_value()]),
        };
        let pose = capture_actor("npc", 1, Some(2), None, &actor, &bucket);
        assert!(pose.root.children[0].in_other_mirror_bucket);
        assert_eq!(
            pose.root.children[0]
                .planar_mirror_draws
                .iter()
                .map(|draw| (draw.draw_index, draw.object_index, draw.split_tail))
                .collect::<Vec<_>>(),
            [(1, 4, false), (2, 4, true)]
        );
        assert!(!pose.root.children[0].in_shadow_bucket);
        assert!(pose.root.children[2].in_shadow_bucket);
        assert!(!pose.root.children[2].in_other_mirror_bucket);
        assert_eq!(
            pose.root.children[0].main_opaque_draws,
            [CapturedBucketDraw {
                bucket_index: 1,
                object_index: 3,
                camera_distance_sq: Some(5.),
                world_bounds: None,
                mirror_only: None,
            }]
        );
        assert_eq!(
            pose.root.children[0].main_cutout_draws,
            [CapturedBucketDraw {
                bucket_index: 0,
                object_index: 4,
                camera_distance_sq: Some(6.),
                world_bounds: bounds,
                mirror_only: None,
            }]
        );
        assert_eq!(
            pose.root.children[1].main_transparent_draws,
            [
                CapturedBucketDraw {
                    bucket_index: 0,
                    object_index: 0,
                    camera_distance_sq: Some(100.),
                    world_bounds: bounds,
                    mirror_only: None,
                },
                CapturedBucketDraw {
                    bucket_index: 2,
                    object_index: 1,
                    camera_distance_sq: Some(25.),
                    world_bounds: None,
                    mirror_only: None,
                }
            ]
        );
        assert!(pose.root.children[0].main_transparent_draws.is_empty());
        assert_eq!(
            pose.root.children[3].mirror_deferred_skin_draws,
            [
                CapturedBucketDraw {
                    bucket_index: 1,
                    object_index: 2,
                    camera_distance_sq: None,
                    world_bounds: None,
                    mirror_only: Some(false),
                },
                CapturedBucketDraw {
                    bucket_index: 2,
                    object_index: 4,
                    camera_distance_sq: None,
                    world_bounds: mirror_bounds,
                    mirror_only: Some(true),
                }
            ]
        );
        assert_eq!(pose.skin_clumps.len(), 2);
        let placement = pose.skin_clumps[0].placement_inputs.as_ref().unwrap();
        let mounted_placement = pose.skin_clumps[1].placement_inputs.as_ref().unwrap();
        assert_eq!(placement.container_is_actor, Some(true));
        assert_eq!(mounted_placement.container_is_actor, Some(false));
        assert_eq!(placement.container_local, mounted_placement.container_local);
        assert_eq!(placement.container_local.unwrap()[0][3], 10.);
        let root = placement.modelling_root.as_ref().unwrap();
        assert_eq!(root.authored_local, *authored.floats());
        assert_eq!(root.current_local.unwrap()[0][3], 2.);
        assert_eq!(pose.skin_clumps[0].atomics[0].authored_flags, 4);
        assert_eq!(pose.skin_clumps[0].atomics[1].authored_secondary_flags, 4);
        assert_eq!(pose.skin_clumps[0].atomics[1].first_material_matfx, Some(3));
        let sources: Vec<_> = pose
            .root
            .children
            .iter()
            .map(|draw| draw.skin_source.as_ref().unwrap())
            .collect();
        assert_eq!(sources[0], sources[1]);
        assert_eq!(sources[2], sources[3]);
        assert_eq!(
            sources
                .iter()
                .map(|source| source.clump_instance)
                .collect::<Vec<_>>(),
            [0, 0, 1, 1]
        );
        assert_eq!(sources[3].atomic_index, 1);
    }

    #[test]
    fn actor_pose_includes_attachment_under_detached_socket() {
        let actor = CoreEntity::create("actor".into(), true);
        let socket = CoreEntity::create("socket".into(), true);
        let effect = CoreEntity::create("effect".into(), true);
        socket.attach(effect.clone());
        socket
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(3.0, 0.0, 0.0));
        effect
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(2.0, 0.0, 0.0));
        let armature = ArmatureComponent::new(actor.clone(), socket.clone(), vec![socket.clone()]);
        let mirrored_socket = CoreEntity::create("mirrored socket".into(), true);
        mirrored_socket.attach(CoreEntity::create("mounted model".into(), true));
        armature.set_frame_mirrors(vec![(socket.clone(), mirrored_socket.clone())]);
        actor.attach(mirrored_socket);
        actor.add_component(
            IArmatureComponent::uuid(),
            ComRc::<IArmatureComponent>::from_object(armature)
                .query_interface::<IComponent>()
                .unwrap(),
        );
        socket.update_world_transform(&Transform::new());

        let snapshot = capture_actor("npc", 4, Some(20), Some(1), &actor, &PoseBuckets::default());
        assert_eq!((snapshot.id, snapshot.model_id), (4, Some(20)));
        assert_eq!(snapshot.root.children.len(), 1);
        assert_eq!(
            snapshot.pose_structure,
            Some(ActorPoseStructure {
                frame_driven: false,
                compact_ticks: false,
                compact_publication: false,
                mirrored_frames: 1,
                mirrored_frames_with_dependents: 1,
            })
        );
        assert_eq!(snapshot.bones[0].name, "socket");
        let attachment = &snapshot.bones[0].children[0];
        assert_eq!(attachment.name, "effect");
        let mut expected = Transform::new();
        expected.set_position(&Vec3::new(5.0, 0.0, 0.0));
        assert_eq!(
            attachment.world,
            std::array::from_fn(|i| expected.matrix()[i])
        );
        assert_eq!(snapshot.animation_tick, Some(0.0));
    }
}
