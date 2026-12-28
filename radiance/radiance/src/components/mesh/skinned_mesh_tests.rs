use super::super::hanim_bone::sample_frames;
use super::*;
use crate::comdef::IHAnimBoneComponent;
use crate::math::{Quaternion, Vec3};

fn kf(timestamp: f32) -> AnimKeyFrame {
    AnimKeyFrame {
        rotation: Quaternion::new(0., 0., 0., 1.),
        position: Vec3::new(0., 0., 0.),
        timestamp,
    }
}

/// An empty track must not index out of bounds: `clear_animation`
/// installs one on every bone, and it used to abort the process
/// (the panic could not unwind through the COM thunk).
#[test]
fn sample_frames_tolerates_an_empty_track() {
    assert_eq!(sample_frames(&[], 1.5), (0, 0, 0.));
}

#[test]
fn skin_matrix_rotates_normals_without_translation() {
    let mut matrix = Mat44::new_identity();
    matrix[0][0] = 0.0;
    matrix[0][1] = -1.0;
    matrix[1][0] = 1.0;
    matrix[1][1] = 0.0;
    matrix[0][3] = 200.0;
    matrix[1][3] = -50.0;

    let normal = SkinMatrix::new(matrix).direction(&Vec3::new(1.0, 0.0, 0.0));
    assert!((normal.x - 0.0).abs() < 1e-6);
    assert!((normal.y - 1.0).abs() < 1e-6);
    assert!((normal.z - 0.0).abs() < 1e-6);
}

#[test]
fn skin_palette_reuses_republished_pose_and_refreshes_parent_motion() {
    let root = CoreEntity::create("root".into(), true);
    let bone = CoreEntity::create("bone".into(), true);
    root.attach(bone.clone());
    let identity = Transform::new();
    let bind = Mat44::new_identity();
    let mut palette = SkinPalette::new(vec![bind]);
    let mut refresh = || palette.refresh_joint(0, &bone.world_transform());

    root.update_world_transform(&identity);
    assert_eq!(refresh(), Some(true));
    root.update_world_transform(&identity);
    assert_eq!(refresh(), None);
    root.transform()
        .borrow_mut()
        .set_position(&Vec3::new(2., 0., 0.));
    root.update_world_transform(&identity);
    assert_eq!(refresh(), Some(true));
    assert_eq!(refresh(), None);
    assert_eq!(palette.matrices[0].matrix[0][3], 2.);
}

#[test]
fn skin_palettes_share_only_matching_bind_data_on_one_armature() {
    let root = CoreEntity::create("root".into(), true);
    let armature = ArmatureComponent::new(root.clone(), root.clone(), vec![root.clone()]);
    let other = ArmatureComponent::new(root.clone(), root.clone(), vec![root]);
    let bind = Mat44::new_identity();
    let shared = armature.skin_palette(vec![bind]);
    assert!(Rc::ptr_eq(&shared, &armature.skin_palette(vec![bind])));
    assert!(!Rc::ptr_eq(&shared, &other.skin_palette(vec![bind])));
    let mut offset = bind;
    offset[0][3] = 2.;
    assert!(!Rc::ptr_eq(&shared, &armature.skin_palette(vec![offset])));
}

#[cfg(vulkan)]
#[test]
fn authored_skin_box_checks_both_faces_in_local_space() {
    let sphere = BoundingSphere {
        center: [10., -4., 3.],
        radius: 2.,
    };
    assert_eq!(
        authored_skin_bounds_escape(sphere, ([8., -6., 1.], [12., -2., 5.])),
        Some(0.)
    );
    assert_eq!(
        authored_skin_bounds_escape(sphere, ([7., -6., 1.], [12., -2., 8.])),
        Some(3.)
    );
    assert_eq!(
        authored_skin_bounds_escape(sphere, ([8., f32::NAN, 1.], [12., -2., 5.])),
        None
    );
}

#[test]
fn cached_skin_position_preserves_matrix_divisor_and_zero_fallback() {
    let mut matrix = Mat44::new_identity();
    matrix[0] = [2.0, -1.0, 0.5, 10.0];
    matrix[1][3] = 4.0;
    let point = Vec3::new(7.0, 3.0, -8.0);
    for row in [[0.0, 0.0, 0.0, 1.0], [1.0, -2.0, 3.0, 2.0], [0.0; 4]] {
        matrix[3] = row;
        let expected = Vec3::crossed_mat(&point, &matrix);
        let actual = SkinMatrix::new(matrix).position(&point);
        assert_eq!(
            [actual.x, actual.y, actual.z],
            [expected.x, expected.y, expected.z]
        );
    }
}

#[test]
fn caster_pose_follows_the_first_joint_and_keeps_diffuse_uvs() {
    let mut source = VertexBuffer::new(VertexComponents::POSITION | VertexComponents::TEXCOORD, 2);
    for i in 0..2 {
        source.set_component(i, VertexComponents::POSITION, |p: &mut Vec3| p.x = 2.);
        source.set_component(i, VertexComponents::TEXCOORD, |uv: &mut [f32; 2]| {
            *uv = [0.25, 0.75];
        });
    }
    let mut shadow = source.clone();
    let mut second_joint = Mat44::new_identity();
    second_joint[0][3] = 10.;
    update_first_joint_positions(
        &mut shadow,
        &source,
        &[[1, 0, 0, 0], [0, 1, 0, 0]],
        &[
            SkinMatrix::new(Mat44::new_identity()),
            SkinMatrix::new(second_joint),
        ],
    );
    assert_eq!(shadow.position(0).unwrap().x, 12.);
    assert_eq!(shadow.position(1).unwrap().x, 2.);
    assert_eq!(source.position(0).unwrap().x, 2.);
    assert_eq!(&shadow.data()[12..20], &source.data()[12..20]);
}

#[cfg(vulkan)]
#[test]
fn pending_pose_survives_until_each_pass_consumes_its_revision() {
    use crate::components::mesh::static_mesh::tests::ClipFactory;
    use crate::rendering::{
        MaterialDef, RenderObject, RenderObjectHandle, RenderingComponent,
        TEXTURED_NO_LIGHT_PROGRAM,
    };

    struct PoseBuffers {
        color: RefCell<VertexBuffer>,
        shadow: RefCell<VertexBuffer>,
    }

    impl RenderObject for PoseBuffers {
        fn update_vertices(&self, update: &dyn Fn(RefMut<VertexBuffer>)) {
            update(self.color.borrow_mut());
        }

        fn update_shadow_vertices(&self, update: &dyn Fn(RefMut<VertexBuffer>)) {
            update(self.shadow.borrow_mut());
        }
    }

    for (separate_shadow, color_first) in [(true, true), (true, false), (false, false)] {
        let entity = CoreEntity::create("actor".into(), true);
        let armature = ComRc::from_object(ArmatureComponent::new(
            entity.clone(),
            entity.clone(),
            vec![entity.clone(), entity.clone()],
        ));
        let vertices = VertexBuffer::new(VertexComponents::POSITION, 1);
        let mesh = SkinnedMeshComponent::new(
            entity,
            Rc::new(ClipFactory::default()),
            Geometry {
                vertices: vertices.clone(),
                indices: vec![0],
                material: MaterialDef::builder(&TEXTURED_NO_LIGHT_PROGRAM).build(),
            },
            armature,
            vec![[0, 1, 0, 0]],
            vec![[0., 1., 0., 0.]],
            vec![Mat44::new_identity(); 2],
        )
        .with_first_joint_shadows(separate_shadow);
        let buffers = Rc::new(PoseBuffers {
            color: RefCell::new(vertices.clone()),
            shadow: RefCell::new(vertices),
        });
        let mut rendering = RenderingComponent::new();
        rendering.push_render_object(RenderObjectHandle::from_dyn(buffers.clone()));
        let shifted = |x| {
            let mut matrix = Mat44::new_identity();
            matrix[0][3] = x;
            SkinMatrix::new(matrix)
        };
        mesh.pending_pose
            .replace(Some((4, Rc::new(vec![shifted(3.), shifted(8.)]))));
        let positions = || {
            (
                buffers.color.borrow().position(0).unwrap().x,
                buffers.shadow.borrow().position(0).unwrap().x,
            )
        };

        mesh.finish_pending_pose(&rendering, color_first, !color_first, true, None);
        assert_eq!(
            positions(),
            match (separate_shadow, color_first) {
                (true, true) | (false, _) => (8., 0.),
                (true, false) => (0., 3.),
            }
        );
        assert_eq!(mesh.pending_pose.borrow().is_some(), separate_shadow);
        mesh.finish_pending_pose(&rendering, !color_first, color_first, true, None);
        assert_eq!(positions(), (8., if separate_shadow { 3. } else { 0. }));
        assert!(mesh.pending_pose.borrow().is_none());
    }
}

#[test]
fn normalize_or_uses_bind_normal_for_degenerate_blend() {
    let fallback = Vec3::new(0.0, 1.0, 0.0);
    let normal = normalize_or(Vec3::new(0.0, 0.0, 0.0), fallback);
    assert!((normal.y - 1.0).abs() < 1e-6);
}

#[cfg(vulkan)]
#[test]
fn gpu_weighted_vertex_mode_preserves_sparse_and_near_unit_weights() {
    let ids = [0, usize::MAX, 1, usize::MAX];
    assert_eq!(weighted_vertex_mode(&ids, &[1., 0., 0., 0.], 2), Some(1));
    assert_eq!(
        weighted_vertex_mode(&ids, &[0.99995, 0., 0., 0.], 2),
        Some(2)
    );
    assert_eq!(
        weighted_vertex_mode(&ids, &[0.25, 0., 0.75, 0.], 2),
        Some(3)
    );
    for weights in [
        [0.5, 0.5, 0., 0.],
        [1.25, 0., -0.25, 0.],
        [1., 0., f32::NAN, 0.],
        [0.5, 0., 0., 0.],
        [0.; 4],
    ] {
        assert_eq!(weighted_vertex_mode(&ids, &weights, 2), None);
    }
}

#[test]
fn sample_picks_segment_at_or_before_time() {
    let frames = vec![kf(0.), kf(0.1), kf(0.2), kf(0.3)];
    // 0.15 sits in the [0.1, 0.2] segment, half-way through.
    let (from, next, pct) = sample_frames(&frames, 0.15);
    assert_eq!((from, next), (1, 2));
    assert!((pct - 0.5).abs() < 1e-6, "pct = {pct}");
}

#[test]
fn sample_pct_uses_segment_duration_not_abs_timestamp() {
    // Non-uniform spacing: a 0.4-wide segment between 0.6 and 1.0.
    let frames = vec![kf(0.), kf(0.6), kf(1.0)];
    let (from, next, pct) = sample_frames(&frames, 0.8);
    assert_eq!((from, next), (1, 2));
    // (0.8 - 0.6) / (1.0 - 0.6) = 0.5, not 0.8 / 1.0.
    assert!((pct - 0.5).abs() < 1e-6, "pct = {pct}");
}

#[test]
fn sample_clamps_at_and_past_end() {
    let frames = vec![kf(0.), kf(0.1), kf(0.2)];
    let (from, next, pct) = sample_frames(&frames, 0.2);
    assert_eq!((from, next), (2, 2));
    assert_eq!(pct, 0.0);

    // Past the end (would only happen transiently) still clamps, never
    // extrapolates.
    let (from, next, pct) = sample_frames(&frames, 5.0);
    assert_eq!((from, next), (2, 2));
    assert_eq!(pct, 0.0);
}

#[test]
fn sample_before_first_keyframe_holds_first() {
    let frames = vec![kf(0.5), kf(1.0)];
    let (from, next, pct) = sample_frames(&frames, 0.0);
    assert_eq!((from, next), (0, 1));
    assert_eq!(pct, 0.0);
}

#[test]
fn sample_single_keyframe_holds() {
    let frames = vec![kf(0.)];
    let (from, next, pct) = sample_frames(&frames, 1.0);
    assert_eq!((from, next), (0, 0));
    assert_eq!(pct, 0.0);
}

#[test]
fn bones_of_different_length_stay_in_phase() {
    // Two bones, different keyframe durations. At the same shared clock
    // time they must agree on phase: the longer bone keeps interpolating
    // while the shorter one holds its final pose, rather than wrapping and
    // desyncing (the "broken into parts" bug).
    let long = vec![kf(0.), kf(0.2), kf(0.4)];
    let short = vec![kf(0.), kf(0.2)];

    let t = 0.3;
    let (lf, ln, lpct) = sample_frames(&long, t);
    assert_eq!((lf, ln), (1, 2));
    assert!((lpct - 0.5).abs() < 1e-6);

    // Shorter bone is past its last keyframe: holds, never wraps to 0.
    let (sf, sn, spct) = sample_frames(&short, t);
    assert_eq!((sf, sn), (1, 1));
    assert_eq!(spct, 0.0);
}

#[test]
fn armature_initializes_bind_pose_world_transforms_and_mirrors_frames() {
    use crate::comdef::IComponent;
    use crate::scene::CoreEntity;

    let parent = CoreEntity::create("actor".to_string(), true);
    let root_bone = CoreEntity::create("root_bone".to_string(), false);
    let child_bone = CoreEntity::create("child_bone".to_string(), false);
    let mirror_frame = CoreEntity::create("child_frame".to_string(), true);

    let mut bind_mat = Mat44::new_identity();
    bind_mat[1][3] = 24.0;
    child_bone.transform().borrow_mut().set_matrix(bind_mat);
    root_bone.attach(child_bone.clone());

    for (id, bone) in [(1u32, root_bone.clone()), (2u32, child_bone.clone())] {
        let comp = ComRc::<IComponent>::from_object(HAnimBoneComponent::new(bone.clone(), id));
        bone.add_component(IHAnimBoneComponent::uuid(), comp);
    }

    let armature = ComRc::<IArmatureComponent>::from_object(ArmatureComponent::new(
        parent,
        root_bone.clone(),
        vec![root_bone, child_bone.clone()],
    ));

    // Even before any animation plays (`NoAnimation`), `ArmatureComponent::new`
    // must have computed bind-pose world transforms on the bone hierarchy.
    let bind_world_y = child_bone.world_transform().matrix()[1][3];
    assert!(
        (bind_world_y - 24.0).abs() < 1e-5,
        "expected bind world y=24.0, got {bind_world_y}"
    );

    // Mirror animated bone local transform onto the scene-graph frame entity.
    armature.set_frame_mirrors(vec![(child_bone.clone(), mirror_frame.clone())]);
    let root_track = vec![kf(0.0), kf(1.0)];
    let child_track = vec![
        AnimKeyFrame {
            rotation: Quaternion::new(0., 0., 0., 1.),
            position: Vec3::new(0., 24., 0.),
            timestamp: 0.0,
        },
        AnimKeyFrame {
            rotation: Quaternion::new(0., 0., 0., 1.),
            position: Vec3::new(5., 30., -2.),
            timestamp: 1.0,
        },
    ];
    armature.set_animation(vec![root_track, child_track], vec![]);
    armature
        .query_interface::<IComponent>()
        .unwrap()
        .on_updating(0.5);

    let mirrored = mirror_frame.transform().borrow().matrix().clone();
    assert!((mirrored[0][3] - 2.5).abs() < 1e-4, "x={}", mirrored[0][3]);
    assert!((mirrored[1][3] - 27.0).abs() < 1e-4, "y={}", mirrored[1][3]);
    assert!((mirrored[2][3] - -1.0).abs() < 1e-4, "z={}", mirrored[2][3]);
}

#[test]
fn compact_detached_ticks_match_generic_pose_and_fall_back_for_disabled_subtree() {
    use crate::{comdef::IComponent, components::mesh::event::AnimationEvent, scene::CoreEntity};

    let run = |compact, flat_publish| {
        let actor = CoreEntity::create("actor".into(), true);
        let root = CoreEntity::create("root".into(), false);
        let child = CoreEntity::create("child".into(), false);
        let socket = CoreEntity::create("socket".into(), true);
        root.attach(child.clone());
        let mut parent_snapshot = Transform::new();
        parent_snapshot.set_position(&Vec3::new(4., 5., 6.));
        root.inner::<CoreEntity>()
            .set_world_parent_snapshot(parent_snapshot);
        child
            .inner::<CoreEntity>()
            .set_world_translation_offset(Some(Vec3::new(1., 2., 3.)));
        let ticks = [&root, &child].map(|bone| {
            let tick = HAnimBoneComponent::new(bone.clone(), 1).compact_tick();
            bone.add_component(IHAnimBoneComponent::uuid(), tick.component().clone());
            tick
        });
        let armature =
            ArmatureComponent::new(actor, root.clone(), vec![root.clone(), child.clone()]);
        if compact {
            assert!(armature.enable_compact_detached_ticks(&ticks, flat_publish));
        }
        armature.set_frame_mirrors(vec![(child.clone(), socket.clone())]);
        let armature = ComRc::<IArmatureComponent>::from_object(armature);
        let track = |x, y| {
            vec![
                kf(0.),
                AnimKeyFrame {
                    rotation: Quaternion::new(0., 0., 0., 1.),
                    position: Vec3::new(x, y, 0.),
                    timestamp: 1.,
                },
            ]
        };
        let core = armature.inner::<ArmatureComponent>();
        core.test_events().set_capture_events(true);
        armature.set_animation(
            vec![track(8., 0.), track(0., 12.)],
            vec![AnimationEvent::new("step".into(), 0.25)],
        );
        armature.set_looping(true);
        let update = armature.query_interface::<IComponent>().unwrap();
        [
            (true, 0.25, false),
            (true, 0.25, false),
            (true, 0., false),
            (true, 0.60, false),
            (true, 0.25, false),
            (true, 0.10, true),
            (true, 0.10, false),
            (true, 0.10, false),
            (false, 0.10, false),
            (true, 0.10, false),
        ]
        .map(|(enabled, delta, blend)| {
            if blend {
                core.set_animation_with_start_pose_blend(
                    vec![track(-5., 0.), track(0., -4.)],
                    vec![AnimationEvent::new("blend-step".into(), 0.05)],
                    0.15,
                );
            }
            root.set_enabled(enabled);
            update.on_updating(delta);
            let world = child.world_transform();
            (
                world.matrix().floats().map(|row| row.map(f32::to_bits)),
                socket
                    .transform()
                    .borrow()
                    .matrix()
                    .floats()
                    .map(|row| row.map(f32::to_bits)),
                world.version(),
                core.test_events()
                    .take_events()
                    .into_iter()
                    .map(|event| event.name)
                    .collect::<Vec<_>>(),
            )
        })
    };
    let generic = run(false, false);
    assert_eq!(run(true, false), generic);
    assert_eq!(run(true, true), generic);
    assert_ne!(generic[0], generic[1]);
    assert_eq!(generic[1].0, generic[2].0);
    assert_eq!(generic[0].3, ["step"]);
    assert!(generic[4..].iter().any(|sample| sample.3 == ["blend-step"]));
    assert_eq!(generic[7].0, generic[8].0);
    assert_ne!(generic[8].0, generic[9].0);
}

#[test]
fn armature_repeat_count_plays_n_cycles_before_stopping_or_holding() {
    use crate::comdef::IComponent;
    use crate::scene::CoreEntity;

    let parent = CoreEntity::create("actor".to_string(), true);
    let root_bone = CoreEntity::create("root_bone".to_string(), false);
    let comp = ComRc::<IComponent>::from_object(HAnimBoneComponent::new(root_bone.clone(), 1));
    root_bone.add_component(IHAnimBoneComponent::uuid(), comp);

    let armature = ComRc::<IArmatureComponent>::from_object(ArmatureComponent::new(
        parent,
        root_bone.clone(),
        vec![root_bone.clone()],
    ));
    let armature_comp = armature.query_interface::<IComponent>().unwrap();
    let track = vec![
        AnimKeyFrame {
            rotation: Quaternion::new(0., 0., 0., 1.),
            position: Vec3::new(0., 0., 0.),
            timestamp: 0.0,
        },
        AnimKeyFrame {
            rotation: Quaternion::new(0., 0., 0., 1.),
            position: Vec3::new(10., 0., 0.),
            timestamp: 1.0,
        },
    ];

    // 3 finite cycles without hold_end -> stops after 3rd wrap.
    armature.set_animation(vec![track.clone()], vec![]);
    armature.set_looping(false);
    armature.set_hold_end(false);
    armature.set_repeat_count(3);

    armature_comp.on_updating(0.6);
    armature_comp.on_updating(0.6); // wrap 1 -> 2 remaining
    assert_eq!(armature.animation_state(), AnimationState::Playing);
    assert_eq!(
        armature
            .inner::<ArmatureComponent>()
            .animation_repeat_count(),
        2
    );

    armature_comp.on_updating(0.6);
    armature_comp.on_updating(0.6); // wrap 2 -> 1 remaining
    assert_eq!(armature.animation_state(), AnimationState::Playing);
    assert_eq!(
        armature
            .inner::<ArmatureComponent>()
            .animation_repeat_count(),
        1
    );

    armature_comp.on_updating(0.6);
    armature_comp.on_updating(0.6); // wrap 3 -> Stopped
    assert_eq!(armature.animation_state(), AnimationState::Stopped);

    // 2 finite cycles with hold_end -> pauses at final keyframe.
    armature.set_animation(vec![track], vec![]);
    armature.set_looping(false);
    armature.set_hold_end(true);
    armature.set_repeat_count(2);

    armature_comp.on_updating(0.6);
    armature_comp.on_updating(0.6); // wrap 1 -> 1 remaining
    assert_eq!(armature.animation_state(), AnimationState::Playing);
    armature_comp.on_updating(0.6);
    armature_comp.on_updating(0.6); // wrap 2 -> Paused at end
    assert_eq!(armature.animation_state(), AnimationState::Paused);
    assert!((root_bone.transform().borrow().matrix()[0][3] - 10.0).abs() < 1e-4);
}

#[test]
fn frame_driven_armature_repeat_count_and_reset_to_start() {
    use crate::comdef::IComponent;
    use crate::scene::CoreEntity;

    let entity = CoreEntity::create("door".to_string(), true);
    let frame = CoreEntity::create("door_leaf".to_string(), true);
    let bone_comp = ComRc::<IComponent>::from_object(HAnimBoneComponent::new(frame.clone(), 1));
    frame.add_component(IHAnimBoneComponent::uuid(), bone_comp.clone());

    let armature = ComRc::<IArmatureComponent>::from_object(ArmatureComponent::new_frame_driven(
        entity,
        vec![frame.clone()],
    ));
    let armature_comp = armature.query_interface::<IComponent>().unwrap();
    let track = vec![
        AnimKeyFrame {
            rotation: Quaternion::new(0., 0., 0., 1.),
            position: Vec3::new(1., 0., 0.),
            timestamp: 0.0,
        },
        AnimKeyFrame {
            rotation: Quaternion::new(0., 0., 0., 1.),
            position: Vec3::new(9., 0., 0.),
            timestamp: 1.0,
        },
    ];

    armature.set_animation(vec![track], vec![]);
    armature.set_looping(false);
    armature.set_hold_end(false);
    armature.set_repeat_count(2);

    // Cycle 1 wraps and continues playing.
    bone_comp.on_updating(0.6);
    armature_comp.on_updating(0.6);
    bone_comp.on_updating(0.6);
    armature_comp.on_updating(0.6);
    assert_eq!(armature.animation_state(), AnimationState::Playing);

    // Cycle 2 finishes: snaps back to frame 0 (x=1.0), stops, and stays frozen
    // even if the engine keeps ticking the frame bone.
    bone_comp.on_updating(0.6);
    armature_comp.on_updating(0.6);
    bone_comp.on_updating(0.6);
    armature_comp.on_updating(0.6);
    assert_eq!(armature.animation_state(), AnimationState::Stopped);
    assert!((frame.transform().borrow().matrix()[0][3] - 1.0).abs() < 1e-4);

    bone_comp.on_updating(0.5);
    assert!((frame.transform().borrow().matrix()[0][3] - 1.0).abs() < 1e-4);
}
