use std::{
    collections::{HashMap, HashSet},
    ffi::c_void,
    rc::Rc,
};

use agent_server::protocol::{
    ActorPose, ActorPoseStructure, ActorPoseWork, ActorSkinAtomic, ActorSkinClump,
    CapturedBucketDraw, CapturedPlanarDraw, PoseNode, RigidAtomicSource, RigidSortSphere,
    ShushanMapRigidMesh, ShushanMapRigidSource, ShushanRecoveryArrival, ShushanRecoveryReplay,
    ShushanSkinPacket, SkinClumpPlacementInputs, SkinClumpRootInputs, SkinDrawSource,
};
use crosscom::ComRc;
use radiance::{
    comdef::{IArmatureComponent, IEntity, IEntityExt, IStaticMeshComponent},
    components::mesh::{skinned_mesh::ArmatureComponent, static_mesh::StaticMeshComponent},
    math::Mat44,
};
use shared::loaders::dff::{Pal5RigidAtomicSource, Pal5SkinAtomicSource, Pal5SkinClumpSource};
use shared::openpal5::alpha_queue::{
    AlphaQueue, ClumpOrder, LiveSortKey, ModelAtomic, ModelListMode, PacketAtomicRouting,
    SkinDrawPhase, SkinPacketLead, SkinPacketLists, SkinPacketPoint, SortKey, rigid_sort_point,
};

use super::super::model_effects::MountedModelEffect;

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

fn rigid_sort_sphere(entity: &ComRc<IEntity>, world: &Mat44) -> Option<RigidSortSphere> {
    let mesh = entity.get_component(IStaticMeshComponent::uuid())?;
    let local_center = mesh.inner::<StaticMeshComponent>().model_sphere()?.center;
    let columns = std::array::from_fn(|i| [world[0][i], world[1][i], world[2][i]]);
    let world_center = rigid_sort_point(local_center, columns);
    if local_center
        .iter()
        .chain(&world_center)
        .all(|v| v.is_finite())
    {
        Some(RigidSortSphere {
            local_center,
            world_center,
            source: entity
                .inner::<radiance::scene::CoreEntity>()
                .user_data::<Pal5RigidAtomicSource>()
                .map(|source| RigidAtomicSource {
                    clump_index: source.clump_index,
                    atomic_index: source.atomic_index,
                    frame_index: source.frame_index,
                    geometry_index: source.geometry_index,
                    authored_flags: source.authored_flags,
                    authored_secondary_flags: Some(source.authored_secondary_flags),
                }),
        })
    } else {
        None
    }
}

pub(super) fn shushan_skin_packets(
    actors: &[ActorPose],
    eye: [f32; 3],
) -> anyhow::Result<Vec<ShushanSkinPacket>> {
    anyhow::ensure!(eye.into_iter().all(f32::is_finite), "nonfinite camera");
    [
        ("npc", 201, 592, "/Model/NpcP5/shushan/092.dff", 5),
        ("player", 2, 2, "/Model/NpcP5/tangyoyo/tangyurou.dff", 27),
    ]
    .into_iter()
    .map(|(kind, id, role, path, count)| {
        let mut matches = actors
            .iter()
            .filter(|actor| actor.kind == kind && actor.id == id);
        let actor = matches
            .next()
            .filter(|actor| {
                actor.root.visible
                    && actor.root.enabled
                    && actor.root.name.eq_ignore_ascii_case(path)
                    && (kind != "npc" || actor.model_id == Some(role))
            })
            .ok_or_else(|| anyhow::anyhow!("unknown or inactive {kind} {id}"))?;
        anyhow::ensure!(matches.next().is_none(), "ambiguous {kind} {id}");
        let mut clumps = actor.skin_clumps.iter().filter(|clump| {
            clump.dff_clump_index == 0
                && clump
                    .placement_inputs
                    .as_ref()
                    .is_some_and(|p| p.container_is_actor == Some(true))
        });
        let clump = clumps
            .next()
            .filter(|clump| clump.atomics.len() == count)
            .ok_or_else(|| anyhow::anyhow!("unsupported clump for {kind} {id}"))?;
        anyhow::ensure!(clumps.next().is_none(), "ambiguous clump for {kind} {id}");
        let Some(placement) = &clump.placement_inputs else {
            anyhow::bail!("missing placement for {kind} {id}");
        };
        let (Some(container), Some(root)) = (placement.container_local, &placement.modelling_root)
        else {
            anyhow::bail!("missing modelling transforms for {kind} {id}");
        };
        let identity = *Mat44::new_identity().floats();
        anyhow::ensure!(
            root.frame_index == 0
                && root.authored_local == identity
                && root.current_local == Some(identity)
                && actor.root.world == container
                && container.into_iter().flatten().all(f32::is_finite),
            "unsupported placement for {kind} {id}"
        );
        let point = SkinPacketPoint::from_translation(std::array::from_fn(|i| container[i][3]));
        // The captured ordinary, fully opaque stock clones use these binding and routing inputs.
        let atomics = clump
            .atomics
            .iter()
            .map(|atomic| ModelAtomic {
                has_skin_binding: atomic.has_skin_geometry,
                skinned: atomic.has_skin_geometry,
                flags: atomic.authored_flags,
                opacity: 1.0,
            })
            .collect::<Vec<_>>();
        let order = ClumpOrder::CloneOfStreamRead;
        let mode = ModelListMode::Ordinary;
        let lead = SkinPacketLead::from_clump_atomics(&atomics, order, mode)
            .ok_or_else(|| anyhow::anyhow!("missing replay lead for {kind} {id}"))?;
        let distance = lead
            .replay_key(1.0, point, eye)
            .map(|key| key.distance())
            .filter(|distance| distance.is_finite())
            .ok_or_else(|| anyhow::anyhow!("unsupported replay key for {kind} {id}"))?;
        let lists =
            SkinPacketLists::from_clump_atomics(&atomics, order, mode, |i| PacketAtomicRouting {
                first_material_matfx: clump.atomics[i].first_material_matfx,
                has_particle_binding: false,
                ready: true,
            });
        Ok(ShushanSkinPacket {
            actor_id: id,
            role_id: role,
            lead_atomic: lead.atomic_index,
            flags: lead.flags(),
            point: point.translation(),
            distance,
            immediate_atomics: lists
                .draw_candidates(false, SkinDrawPhase::Immediate)
                .collect(),
            replay_atomics: lists
                .draw_candidates(false, SkinDrawPhase::Replay)
                .collect(),
        })
    })
    .collect()
}

pub(super) fn shushan_map_rigids(
    roots: &[shared::openpal5::scene::ShushanRigidRoot],
    eye: [f32; 3],
    buckets: &PoseBuckets,
) -> Vec<ShushanMapRigidSource> {
    roots
        .iter()
        .map(|root| {
            let mut meshes = Vec::new();
            let mut pending = root.entity.iter().cloned().collect::<Vec<_>>();
            while let Some(node) = pending.pop() {
                pending.extend(node.children().into_iter().rev());
                if node.get_component(IStaticMeshComponent::uuid()).is_none() {
                    continue;
                }
                let world = node.world_transform();
                let position = world.position();
                let sphere = rigid_sort_sphere(&node, world.matrix());
                let distance = sphere
                    .as_ref()
                    .map(|sphere| SortKey::from_point(0, sphere.world_center, eye).distance())
                    .filter(|value| value.is_finite());
                meshes.push(ShushanMapRigidMesh {
                    frame_origin: [position.x, position.y, position.z],
                    sphere,
                    distance,
                    main_transparent_draws: buckets
                        .transparent
                        .get(&node.ptr_value())
                        .cloned()
                        .unwrap_or_default(),
                });
            }
            ShushanMapRigidSource {
                record_index: root.record_index,
                node_id: root.node_id,
                role_id: root.role_id,
                loaded: root.entity.is_some(),
                meshes,
            }
        })
        .collect()
}

pub(super) fn shushan_recovery_replay(
    effects: &[MountedModelEffect],
    eye: [f32; 3],
    buckets: &PoseBuckets,
) -> anyhow::Result<ShushanRecoveryReplay> {
    anyhow::ensure!(
        eye.into_iter().all(f32::is_finite),
        "invalid Shushan main eye"
    );
    let mut effects = effects
        .iter()
        .filter_map(MountedModelEffect::shushan_recovery_children);
    let children = effects
        .next()
        .ok_or_else(|| anyhow::anyhow!("missing SE 2259"))??;
    anyhow::ensure!(
        effects.next().is_none(),
        "multiple mounted SE 2259 instances"
    );
    let expected = [(11757, 3), (11756, 1), (11758, 1), (11758, 1), (11759, 1)];
    anyhow::ensure!(
        children.len() == expected.len(),
        "unexpected SE 2259 model roster"
    );

    let mut queue = AlphaQueue::default();
    let mut arrivals = Vec::new();
    for ((model_id, additive, root), (expected_model, count)) in children.into_iter().zip(expected)
    {
        anyhow::ensure!(model_id == expected_model, "unexpected SE 2259 model order");
        let mut atomics = Vec::new();
        let mut pending = vec![root.clone()];
        while let Some(node) = pending.pop() {
            pending.extend(node.children());
            if node.get_component(IStaticMeshComponent::uuid()).is_none() {
                continue;
            }
            let sphere =
                rigid_sort_sphere(&node, node.world_transform().matrix()).ok_or_else(|| {
                    anyhow::anyhow!("missing rigid sphere for SE 2259 model {model_id}")
                })?;
            let source = sphere.source.ok_or_else(|| {
                anyhow::anyhow!("missing rigid atomic for SE 2259 model {model_id}")
            })?;
            atomics.push((source, sphere.world_center, node));
        }
        atomics.sort_unstable_by_key(|(source, ..)| source.atomic_index);
        anyhow::ensure!(
            atomics.len() == count
                && atomics
                    .iter()
                    .enumerate()
                    .all(|(ordinal, (source, ..))| source.clump_index == 0
                        && source.atomic_index == ordinal
                        && source.authored_flags == 0x24000000),
            "unexpected SE 2259 atomic roster for model {model_id}"
        );
        for (source, world_center, entity) in atomics {
            let flags = source.authored_flags | if additive { 0x01000000 } else { 0 };
            let key = SortKey::from_point(flags, world_center, eye);
            anyhow::ensure!(key.distance().is_finite(), "invalid SE 2259 comparison key");
            queue.submit_sorted(&LiveSortKey::new(SortKey::new(0, 0.)), key, arrivals.len());
            arrivals.push(ShushanRecoveryArrival {
                model_id,
                atomic_index: source.atomic_index,
                world_center,
                distance: key.distance(),
                flags,
                main_transparent_draws: buckets
                    .transparent
                    .get(&entity.ptr_value())
                    .into_iter()
                    .flatten()
                    .map(|draw| draw.bucket_index)
                    .collect(),
            });
        }
    }
    let replay: Vec<_> = queue.drain().collect();
    let main_transparent_survivors = replay
        .iter()
        .copied()
        .filter(|&i| !arrivals[i].main_transparent_draws.is_empty())
        .collect();
    Ok(ShushanRecoveryReplay {
        eye,
        arrivals,
        replay,
        main_transparent_survivors,
    })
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
        rigid_sort_sphere: rigid_sort_sphere(entity, transform.matrix()),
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
                    skin_in_modelling_space: true,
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
                index_count: 0,
                material: radiance::rendering::MaterialDef::builder(
                    &shared::programs::PAL4_EFFECT_PROGRAM,
                )
                .build()
                .key(),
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
