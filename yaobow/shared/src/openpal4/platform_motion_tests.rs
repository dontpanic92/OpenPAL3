use super::*;
use radiance::scene::CoreEntity;

#[test]
fn sequential_clock_preserves_strict_predecessor_delays_without_extra_leg_ticks() {
    let mut clocks = [MotionTaskClock::new(); 4];
    let durations = [None, Some(0.2), Some(0.3), None];
    let mut starts = Vec::new();
    for tick in 0..15 {
        for index in 0..clocks.len() {
            if clocks[index].phase == TaskPhase::Finished {
                continue;
            }
            let previous = index.checked_sub(1).map(|i| clocks[i]);
            if matches!(
                clocks[index].advance(index, previous, 0.1, 0., durations[index]),
                Some(MotionTaskEvent::Started(_))
            ) {
                starts.push((tick, index));
            }
        }
    }
    assert_eq!(starts, [(0, 0), (2, 1), (5, 2), (9, 3)]);
    assert!(clocks.iter().all(|c| c.phase == TaskPhase::Finished));
}

#[test]
fn group_relative_clock_starts_at_equality_without_waiting_for_other_tasks() {
    let mut first = MotionTaskClock::new();
    let mut second = MotionTaskClock::new();
    assert!(
        first
            .advance_group_relative(0, 0.25, 0., Some(10.))
            .is_some()
    );
    assert!(second.advance_group_relative(1, 0.25, 0.5, None).is_none());
    assert!(matches!(
        second.advance_group_relative(1, 0.25, 0.5, None),
        Some(MotionTaskEvent::Started(1))
    ));
    assert_eq!(first.phase, TaskPhase::Running);
    assert_eq!(second.phase, TaskPhase::Running);
    assert_eq!(second.elapsed, 0., "startup does not interpolate");
    second.advance_group_relative(1, 0.25, 0.5, None);
    assert_eq!(second.phase, TaskPhase::Finished);
}

#[test]
#[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
fn original_m20_manual_motions_use_absolute_delays_and_hold_the_open_pose() {
    use common::store_ext::StoreExt2;
    use fileformats::{binrw::BinRead, pal4::gob::GobFile};
    let vfs = packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
    for (block, name, first_tick, return_tick, sound) in [
        ("1", "MO001", 1, 24, Some("WC001")),
        ("1", "MO003", 1, 24, None),
        ("1Y", "MO002", 4, 28, Some("WC001")),
        ("1Y", "MO004", 4, 28, None),
    ] {
        let gob = GobFile::read(&mut std::io::Cursor::new(
            vfs.read_to_end(&format!("/gamedata/scenedata/M20/{block}/GameObjs.gob"))
                .unwrap(),
        ))
        .unwrap();
        let entry = gob
            .entries
            .iter()
            .find(|e| e.name.to_string().unwrap() == name)
            .unwrap();
        let fresh = || SequentialMotion::from_entry(entry, GobObjectType::MACHINE).unwrap();
        let mut motion = fresh();
        assert!(!motion.stored && !motion.repeat && !motion.progress.automatic_pending);
        assert_eq!(motion.sound.as_deref(), sound);
        let entity = CoreEntity::create(name.into(), true);
        entity
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(1., 2., 3.));
        motion.advance(&entity, 100.);
        assert_eq!(
            entity.transform().borrow().position().x,
            1.,
            "no automatic start"
        );
        motion.start();
        let mut starts = Vec::new();
        for tick in 1..=48 {
            let saved = motion.snapshot(&entity);
            let mut restored = fresh();
            let reloaded = CoreEntity::create("reloaded".into(), true);
            assert!(restored.restore(&reloaded, saved.clone()));
            motion.advance(&entity, 0.25);
            restored.advance(&reloaded, 0.25);
            assert_eq!(
                serde_json::to_value(motion.snapshot(&entity)).unwrap(),
                serde_json::to_value(restored.snapshot(&reloaded)).unwrap(),
                "{name} tick {tick}"
            );
            for (index, clock) in motion.progress.clocks.iter().enumerate() {
                if clock.phase == TaskPhase::Running
                    && saved.clocks[index].phase == TaskPhase::Waiting
                {
                    starts.push((tick, index));
                }
            }
            if tick >= first_tick + 12 && tick <= return_tick {
                assert!(
                    Vec3::sub(
                        &entity.transform().borrow().position(),
                        &motion.legs[0].target
                    )
                    .norm()
                        < 0.001,
                    "{name} remains open until the absolute return delay"
                );
            }
            if tick >= return_tick + 12 {
                assert!(
                    Vec3::sub(
                        &entity.transform().borrow().position(),
                        &motion.legs[1].target
                    )
                    .norm()
                        < 0.001
                );
            }
        }
        assert_eq!(starts, [(first_tick, 0), (first_tick, 1), (return_tick, 2)]);
        assert!(!motion.running());
        for case in 0..5 {
            if case == 2 && sound.is_none() {
                continue;
            }
            let mut unsupported = entry.clone();
            if case == 0 {
                for property in &mut unsupported.properties {
                    if let GobProperty::GobPropertyI32(value) = property {
                        if value.name == Fixed::STORE {
                            value.value = 1;
                        }
                    }
                }
            } else {
                let tasks = unsupported
                    .parameters
                    .iter_mut()
                    .filter_map(|p| match p {
                        GobProperty::GobPropertyObjectArray(a)
                            if a.0.first().is_some_and(|t| {
                                t.name.starts_with(Machine::TASK_LIST_PREFIX)
                            }) =>
                        {
                            Some(&mut a.0)
                        }
                        _ => None,
                    })
                    .flatten()
                    .collect::<Vec<_>>();
                let (index, key) = match case {
                    1 => (1, Task::WAIT_MODE),
                    2 => (1, Task::MOVE_SOUND_TIME),
                    3 => (2, Task::MOVE_SOUND_NAME),
                    _ => (1, Task::MOVE_EFFECT_NAME),
                };
                for property in &mut tasks.into_iter().nth(index).unwrap().properties {
                    if property.name() == key {
                        match property {
                            GobProperty::GobPropertyI32(value) => value.value = 1,
                            GobProperty::GobPropertyString(value) => {
                                value.value = "unsupported".into()
                            }
                            _ => unreachable!(),
                        }
                    }
                }
            }
            assert!(
                SequentialMotion::from_entry(&unsupported, GobObjectType::MACHINE).is_none(),
                "{name} unsupported variant {case}"
            );
        }
    }
}

#[test]
#[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
fn original_automatic_forward_machines_repeat_both_legs_and_restore_each_tick() {
    use common::store_ext::StoreExt2;
    use fileformats::{binrw::BinRead, pal4::gob::GobFile};
    let vfs = packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
    for block in ["Q04H", "Q04HY"] {
        let gob = GobFile::read(&mut std::io::Cursor::new(
            vfs.read_to_end(&format!("/gamedata/scenedata/Q04/{block}/GameObjs.gob"))
                .unwrap(),
        ))
        .unwrap();
        let entry = gob
            .entries
            .iter()
            .find(|entry| entry.name.to_string().unwrap() == "MO001")
            .unwrap();
        let fresh = || SequentialMotion::from_entry(entry, GobObjectType::MACHINE).unwrap();
        let mut original = fresh();
        assert!(original.stored && original.repeat);
        assert!(original.rollback_wait.is_none());
        assert_eq!(original.legs.len(), 2);
        let entity = CoreEntity::create("MO001".into(), true);
        entity
            .transform()
            .borrow_mut()
            .set_matrix(original.initial_transform);
        entity
            .transform()
            .borrow_mut()
            .scale_local(&Vec3::new(2., 3., 4.));
        let axes = *entity.transform().borrow().matrix();
        let mut reached = [0; 2];
        let mut repeat_boundaries = 0;
        for _ in 0..160 {
            let saved: SequentialProgress = serde_json::from_str(
                &serde_json::to_string(&original.snapshot(&entity)).unwrap(),
            )
            .unwrap();
            if saved.phase == Phase::Idle && saved.automatic_pending {
                repeat_boundaries += 1;
            }
            let mut restored = fresh();
            let reloaded = CoreEntity::create("restored".into(), true);
            assert!(restored.restore(&reloaded, saved.clone()));
            original.advance(&entity, 0.1);
            restored.advance(&reloaded, 0.1);
            assert_eq!(
                entity.transform().borrow().matrix().floats(),
                reloaded.transform().borrow().matrix().floats()
            );
            assert_eq!(
                serde_json::to_value(original.snapshot(&entity)).unwrap(),
                serde_json::to_value(restored.snapshot(&reloaded)).unwrap()
            );
            assert_ne!(original.progress.phase, Phase::Returning);
            for (index, count) in reached.iter_mut().enumerate() {
                if original
                    .progress
                    .clocks
                    .get(index + 1)
                    .is_some_and(|clock| clock.phase == TaskPhase::Finished)
                    && saved
                        .clocks
                        .get(index + 1)
                        .is_none_or(|clock| clock.phase != TaskPhase::Finished)
                {
                    let position = entity.transform().borrow().position();
                    let target = original.legs[index].target;
                    assert_eq!(
                        [position.x, position.y, position.z],
                        [target.x, target.y, target.z]
                    );
                    *count += 1;
                }
            }
            for row in 0..3 {
                for column in 0..3 {
                    assert!(
                        (entity.transform().borrow().matrix()[row][column] - axes[row][column])
                            .abs()
                            < 0.00001
                    );
                }
            }
        }
        assert!(reached.iter().all(|count| *count >= 3));
        assert!(repeat_boundaries >= 3);
        for _ in 0..40 {
            if original
                .progress
                .clocks
                .get(1)
                .is_some_and(|clock| clock.phase == TaskPhase::Running)
            {
                break;
            }
            original.advance(&entity, 0.1);
        }
        let valid = original.snapshot(&entity);
        assert!(valid.outbound[0].is_some());
        for invalid in 0..3 {
            let mut saved = valid.clone();
            match invalid {
                0 => saved.outbound[0] = None,
                1 => saved.clocks[1].clock = f32::NAN,
                _ => saved.returning[0] = saved.outbound[0].clone(),
            }
            let untouched = CoreEntity::create("invalid".into(), true);
            let pose = *untouched.transform().borrow().matrix();
            assert!(!fresh().restore(&untouched, saved));
            assert_eq!(
                untouched.transform().borrow().matrix().floats(),
                pose.floats()
            );
        }
        original.cancel();
        let pose = *entity.transform().borrow().matrix();
        original.advance(&entity, 100.);
        assert_eq!(entity.transform().borrow().matrix().floats(), pose.floats());
        original.start();
        original.advance(&entity, 0.1);
        assert!(original.running());
        original.cancel();
        assert!(!original.running());
        assert!(!original.progress.automatic_pending);
        let mut unsupported = entry.clone();
        for property in &mut unsupported.parameters {
            if let GobProperty::GobPropertyObjectArray(array) = property {
                for object in &mut array.0 {
                    for property in &mut object.properties {
                        if let GobProperty::GobPropertyI32(value) = property {
                            if value.name == Task::WAIT_MODE {
                                value.value = 2;
                            }
                        }
                    }
                }
            }
        }
        assert!(SequentialMotion::from_entry(&unsupported, GobObjectType::MACHINE).is_none());
    }
}

#[test]
#[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
fn original_sequential_platforms_reach_every_waypoint_reverse_and_restore_each_cursor() {
    use common::store_ext::StoreExt2;
    use fileformats::{binrw::BinRead, pal4::gob::GobFile};
    let vfs = packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
    for (scene, block, name) in [
        ("M14", "3", "trans02"),
        ("M14", "3", "trans08"),
        ("M15", "1", "trans07"),
        ("M15", "1", "trans12"),
        ("M15", "2", "trans15"),
        ("M15", "2", "trans34"),
        ("M15", "1", "trans01"),
        ("M15", "1", "trans05"),
        ("M15", "1", "trans09"),
        ("M15", "1", "trans11"),
        ("M15", "2", "trans14"),
        ("M15", "2", "trans16"),
        ("M15", "2", "trans20"),
        ("M15", "2", "trans19"),
    ] {
        let gob = GobFile::read(&mut std::io::Cursor::new(
            vfs.read_to_end(&format!("/gamedata/scenedata/{scene}/{block}/GameObjs.gob"))
                .unwrap(),
        ))
        .unwrap();
        let entry = gob
            .entries
            .iter()
            .find(|e| e.name.to_string().unwrap() == name)
            .unwrap();
        let fresh = || SequentialMotion::from_entry(entry, GobObjectType::FLOAT).unwrap();
        let mut original = fresh();
        let entity = CoreEntity::create(name.into(), true);
        entity
            .transform()
            .borrow_mut()
            .set_matrix(original.initial_transform);
        let mut reached = vec![false; original.legs.len()];
        let mut returned = vec![false; original.legs.len()];
        for _ in 0..700 {
            let saved: SequentialProgress = serde_json::from_str(
                &serde_json::to_string(&original.snapshot(&entity)).unwrap(),
            )
            .unwrap();
            let reloaded = CoreEntity::create("reloaded".into(), true);
            let mut restored = fresh();
            assert!(restored.restore(&reloaded, saved));
            original.advance(&entity, 0.1);
            restored.advance(&reloaded, 0.1);
            assert_eq!(
                entity.transform().borrow().matrix().floats(),
                reloaded.transform().borrow().matrix().floats(),
                "{scene}/{name}"
            );
            assert_eq!(
                serde_json::to_value(original.snapshot(&entity)).unwrap(),
                serde_json::to_value(restored.snapshot(&reloaded)).unwrap()
            );
            for (index, clock) in original.progress.clocks.iter().enumerate() {
                if clock.phase != TaskPhase::Finished {
                    continue;
                }
                let Some(i) = original.leg_index(index) else {
                    continue;
                };
                let flags = if original.progress.phase == Phase::Outbound {
                    &mut reached
                } else {
                    &mut returned
                };
                if flags[i] {
                    continue;
                }
                flags[i] = true;
                let target = if original.progress.phase == Phase::Outbound {
                    original.legs[i].target
                } else {
                    original.progress.outbound[i].as_ref().unwrap().position
                };
                let actual = entity.transform().borrow().position();
                assert!(
                    (actual.x - target.x).abs() < 0.001
                        && (actual.y - target.y).abs() < 0.001
                        && (actual.z - target.z).abs() < 0.001
                );
                let previous_yaw = original.legs[..i]
                    .iter()
                    .rev()
                    .find_map(|leg| leg.yaw)
                    .unwrap_or(original.reference.y);
                let expected_yaw = if original.progress.phase == Phase::Outbound {
                    original.legs[i].yaw.unwrap_or(previous_yaw)
                } else {
                    previous_yaw
                };
                assert!(
                    shortest_yaw_delta(original.yaw(&entity), expected_yaw).abs() < 0.0001,
                    "{scene}/{name} leg {i} {:?} yaw",
                    original.progress.phase
                );
            }
        }
        assert!(
            reached.iter().chain(&returned).all(|v| *v),
            "{name} waypoints"
        );
        assert!(!original.running());
        for (a, b) in entity
            .transform()
            .borrow()
            .matrix()
            .floats()
            .iter()
            .flatten()
            .zip(original.initial_transform.floats().iter().flatten())
        {
            assert!((a - b).abs() < 0.0001);
        }
        original.cancel();
        let mut restored = fresh();
        assert!(restored.restore(&entity, original.snapshot(&entity)));
        restored.advance(&entity, 100.);
        assert!(!restored.running());

        let mut original = fresh();
        original.start();
        for _ in 0..20 {
            original.advance(&entity, 0.1);
        }
        let valid = original.snapshot(&entity);
        for case in 0..4 {
            let mut saved = valid.clone();
            match case {
                0 => {
                    saved.outbound.pop();
                }
                1 => saved.clocks[1].elapsed = f32::NAN,
                2 => {
                    saved.outbound[0] = None;
                    saved.clocks[1].phase = TaskPhase::Running;
                }
                _ => saved.automatic_pending = true,
            }
            let reloaded = CoreEntity::create("invalid".into(), true);
            let before = *reloaded.transform().borrow().matrix();
            let mut restored = fresh();
            assert!(!restored.restore(&reloaded, saved), "{name} invalid {case}");
            assert_eq!(
                reloaded.transform().borrow().matrix().floats(),
                before.floats()
            );
            assert!(!restored.running());
        }
        for case in 0..3 {
            let mut unsupported = entry.clone();
            let task = unsupported
                .parameters
                .iter_mut()
                .find_map(|property| {
                    if !property.name().starts_with(Machine::TASK_LIST_PREFIX) {
                        return None;
                    }
                    let GobProperty::GobPropertyObjectArray(array) = property else {
                        return None;
                    };
                    array.0.iter_mut().find(|task| {
                        matches!(
                            task.get_property(Task::TYPE)
                                .and_then(GobProperty::value_i32),
                            Some(0 | 10)
                        )
                    })
                })
                .unwrap();
            let combined = task
                .get_property(Task::TYPE)
                .and_then(GobProperty::value_i32)
                == Some(10);
            let property = task
                .properties
                .iter_mut()
                .find(|p| {
                    p.name()
                        == match case {
                            0 => Task::WAIT_MODE,
                            1 => Task::TYPE,
                            _ if combined => Task::MOVMENT_SOUND_NAME,
                            _ => Task::MOVE_SOUND_NAME,
                        }
                })
                .unwrap();
            match property {
                GobProperty::GobPropertyI32(value) => value.value = 2,
                GobProperty::GobPropertyString(value) => value.value = "unsupported.wav".into(),
                _ => unreachable!(),
            }
            assert!(
                SequentialMotion::from_entry(&unsupported, GobObjectType::FLOAT).is_none(),
                "{name} unsupported leg {case}"
            );
        }
    }
}
