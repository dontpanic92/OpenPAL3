#[test]
#[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
fn automatic_sequence_render_gate_blocks_start_restore_and_preserves_activation_pose() {
    use common::store_ext::StoreExt2;
    use fileformats::{binrw::BinRead, pal4::gob::GobFile};
    let vfs = packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
    let gob = GobFile::read(&mut std::io::Cursor::new(
        vfs.read_to_end("/gamedata/scenedata/Q04/Q04H/GameObjs.gob")
            .unwrap(),
    ))
    .unwrap();
    let index = gob
        .entries
        .iter()
        .position(|entry| entry.name.to_string().unwrap() == "MO001")
        .unwrap();
    let mut motion = ObjectMotion::from_entry(&gob.entries[index], gob.header.object_types[index])
        .unwrap()
        .into_inner();
    let entity = CoreEntity::create("MO001".into(), true);
    let pose = *entity.transform().borrow().matrix();
    let saved = motion.snapshot(&entity);
    assert!(!motion.render_ready);
    assert!(!motion.start(&entity));
    motion.advance(&entity, 100.);
    assert!(!motion.running());
    assert_eq!(motion.progress.remaining, -1);
    assert!(!motion.restore(&entity, saved));
    assert_eq!(entity.transform().borrow().matrix().floats(), pose.floats());
    motion.render_ready = true;
    for _ in 0..5 {
        motion.advance(&entity, 0.1);
    }
    assert!(motion.running());
    let midpoint = *entity.transform().borrow().matrix();
    assert_ne!(midpoint.floats(), motion.initial_transform.floats());
    motion.set_active(&entity, false, true);
    motion.advance(&entity, 100.);
    assert!(!motion.running());
    assert_eq!(
        entity.transform().borrow().matrix().floats(),
        midpoint.floats()
    );
    motion.set_active(&entity, true, true);
    assert_eq!(
        entity.transform().borrow().matrix().floats(),
        midpoint.floats()
    );
    motion.advance(&entity, 0.1);
    for row in 0..4 {
        for column in 0..4 {
            assert!(
                (entity.transform().borrow().matrix()[row][column]
                    - motion.initial_transform[row][column])
                    .abs()
                    < 0.00001
            );
        }
    }
    motion.cancel();
    motion.advance(&entity, 100.);
    assert!(!motion.running());
}

#[test]
#[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
fn original_rotation_doors_capture_yaw_preserve_placement_and_restore_every_tick() {
    use common::store_ext::StoreExt2;
    use fileformats::{binrw::BinRead, pal4::gob::GobFile};
    let vfs = packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
    let gob = GobFile::read(&mut std::io::Cursor::new(
        vfs.read_to_end("/gamedata/scenedata/M08/1/GameObjs.gob")
            .unwrap(),
    ))
    .unwrap();
    for name in ["door01", "door02"] {
        let index = gob
            .entries
            .iter()
            .position(|entry| entry.name.to_string().unwrap() == name)
            .unwrap();
        let entry = &gob.entries[index];
        let fresh = || {
            ObjectMotion::from_entry(entry, gob.header.object_types[index])
                .unwrap()
                .into_inner()
        };
        let mut motion = fresh();
        assert!(motion.stored);
        assert_eq!(motion.duration, 3.);
        assert_eq!(motion.progress.remaining, 1);
        let entity = CoreEntity::create(name.into(), true);
        entity
            .transform()
            .borrow_mut()
            .set_matrix(motion.initial_transform);
        entity
            .transform()
            .borrow_mut()
            .scale_local(&Vec3::new(2., 3., 4.));
        let scales = |matrix: &Mat44| {
            (0..3)
                .map(|column| {
                    (0..3)
                        .map(|row| matrix[row][column].powi(2))
                        .sum::<f32>()
                        .sqrt()
                })
                .collect::<Vec<_>>()
        };
        let expected_scales = scales(entity.transform().borrow().matrix());
        assert!(motion.start(&entity));
        assert!(!motion.start(&entity));
        motion.advance(&entity, 0.25);
        motion.advance(&entity, 0.25);
        let authored = motion
            .linear
            .as_ref()
            .unwrap()
            .yaw
            .as_ref()
            .unwrap()
            .reference;
        let mut scripted = Transform::new();
        scripted
            .rotate_axis_angle_local(&Vec3::BACK, authored.z + 0.2)
            .rotate_axis_angle_local(&Vec3::UP, authored.y)
            .rotate_axis_angle_local(&Vec3::EAST, authored.x - 0.1)
            .scale_local(&Vec3::new(2., 3., 4.))
            .set_position(&Vec3::new(10., 20., 30.));
        entity
            .transform()
            .borrow_mut()
            .set_matrix(*scripted.matrix());
        motion.advance(&entity, 0.25);
        assert!(motion.sound_ready());
        let capture = motion.linear.as_ref().unwrap().yaw.as_ref().unwrap();
        let rotation = capture.start.unwrap();
        let target = capture.target;
        let reference = capture.reference;
        assert!(shortest_yaw_delta(rotation.y, target) < 0.);
        let events = attach_test_sound(&mut motion);
        entity
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(11., 22., 33.));
        let before_pause = motion.snapshot(&entity);
        entity.set_enabled(false);
        motion.advance(&entity, 1.);
        assert_eq!(motion.progress.elapsed, before_pause.elapsed);
        assert_eq!(events.lock().unwrap().last(), Some(&"pause"));
        entity.set_enabled(true);
        let mut ticks = 0;
        while motion.running() {
            let saved = motion.snapshot(&entity);
            let encoded = serde_json::to_string(&saved).unwrap();
            let saved: MotionProgress = serde_json::from_str(&encoded).unwrap();
            if saved.elapsed.is_some_and(|elapsed| elapsed > 0.) {
                for missing in [false, true] {
                    let mut invalid = saved.clone();
                    invalid.linear.as_mut().unwrap().rotation = if missing {
                        None
                    } else {
                        Some(Vec3::new(f32::NAN, 0., 0.))
                    };
                    let untouched = CoreEntity::create("invalid".into(), true);
                    let matrix = *untouched.transform().borrow().matrix();
                    assert!(!fresh().restore(&untouched, invalid));
                    assert_eq!(
                        untouched.transform().borrow().matrix().floats(),
                        matrix.floats()
                    );
                }
            }
            let mut restored = fresh();
            let reloaded = CoreEntity::create("restored".into(), true);
            assert!(restored.restore(&reloaded, saved));
            assert!(!restored.start(&reloaded));
            motion.advance(&entity, 0.25);
            restored.advance(&reloaded, 0.25);
            assert_eq!(
                entity.transform().borrow().matrix().floats(),
                reloaded.transform().borrow().matrix().floats()
            );
            assert_eq!(motion.running(), restored.running());
            let pose = entity.transform();
            let pose = pose.borrow();
            let position = pose.position();
            assert_eq!([position.x, position.y, position.z], [11., 22., 33.]);
            for (actual, expected) in scales(pose.matrix()).iter().zip(&expected_scales) {
                assert!((actual - expected).abs() < 0.0001);
            }
            let actual = captured_rotation(pose.matrix(), &reference);
            let elapsed = motion.progress.elapsed.unwrap();
            let expected = rotation.y + shortest_yaw_delta(rotation.y, target) * elapsed / 3.;
            assert!(shortest_yaw_delta(actual.y, expected).abs() < 0.00001);
            assert!(shortest_yaw_delta(actual.x, rotation.x).abs() < 0.00001);
            assert!(shortest_yaw_delta(actual.z, rotation.z).abs() < 0.00001);
            ticks += 1;
            assert!(ticks < 30);
        }
        assert_eq!(motion.progress.elapsed, Some(3.));
        assert!(!motion.start(&entity), "single-use doors must not recharge");
        assert_eq!(events.lock().unwrap().last(), Some(&"stop"));
        let endpoint = motion.snapshot(&entity);
        let reloaded = CoreEntity::create("completed".into(), true);
        let mut completed = fresh();
        assert!(completed.restore(&reloaded, endpoint));
        assert!(!completed.running());
        assert!(!completed.start(&reloaded));
        motion.cancel();
        assert!(
            motion
                .linear
                .as_ref()
                .unwrap()
                .yaw
                .as_ref()
                .unwrap()
                .start
                .is_none()
        );
        let pose = *entity.transform().borrow().matrix();
        motion.advance(&entity, 100.);
        assert_eq!(entity.transform().borrow().matrix().floats(), pose.floats());
    }
}

#[test]
#[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
fn original_timed_activation_preserves_pose_and_rejects_incomplete_targets() {
    use super::super::{comdef::IPal4ObjectComponent, scene::Pal4Scene};
    use crate::scripting::angelscript::ScriptModule;
    use common::store_ext::StoreExt2;
    use fileformats::{binrw::BinRead, pal4::gob::GobFile};
    use radiance::{comdef::IComponent, rendering::RenderingComponent};
    let vfs = packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
    let gob = GobFile::read(&mut std::io::Cursor::new(
        vfs.read_to_end("/gamedata/scenedata/M03/3/GameObjs.gob")
            .unwrap(),
    ))
    .unwrap();
    let find = |name: &str| {
        gob.entries
            .iter()
            .position(|entry| entry.name.to_string().unwrap() == name)
            .unwrap()
    };
    let source = find("calMst");
    let flag = find("flag");
    let mut timer = ObjectTimer::from_entry(&gob.entries[source], gob.header.object_types[source])
        .unwrap()
        .into_inner();
    let module =
        ScriptModule::read_from_buffer(&vfs.read_to_end("/gamedata/script/M03.csb").unwrap())
            .unwrap();
    let mut scene = Pal4Scene::new_empty();
    assert!(!timer.action_available(&module, &scene.scene));
    timer.render_ready = true;
    assert!(!timer.start(&Pal4CrtRandom::new()));
    assert!(timer.advance(1000.).is_none());
    let entity = CoreEntity::create("flag".into(), false);
    let component = Pal4ObjectComponent::create(
        gob.entries[flag].clone(),
        gob.header.object_types[flag],
        Mat44::new_identity(),
    );
    entity.add_component(
        IPal4ObjectComponent::uuid(),
        component.query_interface::<IComponent>().unwrap(),
    );
    entity.add_tag(TAG_OBJECT);
    entity
        .transform()
        .borrow_mut()
        .scale_local(&Vec3::new(2., 3., 4.))
        .rotate_axis_angle_local(&Vec3::UP, 0.7)
        .set_position(&Vec3::new(5., 6., 7.));
    let pose = *entity.transform().borrow().matrix();
    scene.scene.add_entity(entity.clone());
    assert!(
        scene.object_active("flag"),
        "activation is independent of hidden rendering"
    );
    assert!(!scene.object_active("missing"));
    assert!(timer.action_available(&module, &scene.scene));
    let motion = ScriptObjectMotion::new(&entity, 1., Vec3::new(10., 20., 30.)).unwrap();
    let completed = motion.completed.clone();
    *component
        .inner::<Pal4ObjectComponent>()
        .script_motion
        .borrow_mut() = Some(motion);
    assert!(scene.activate_object_flag("flag", false));
    assert!(
        completed.get(),
        "unregistration cancels pending interpolation"
    );
    assert!(!scene.object_active("flag"));
    timer.action_ready = true;
    timer.tasks[0].kind = TimerTaskKind::Wait {
        duration: 0.5,
        max_duration: 0.5,
    };
    let mut starts = Vec::new();
    for tick in 0..22 {
        if let Some(action) = timer.advance(0.25) {
            assert_eq!(action, TimerAction::Activate("flag".into()));
            assert_eq!(timer.clocks.as_ref().unwrap()[1].phase, TaskPhase::Finished);
            assert!(scene.activate_object_flag("flag", true));
            assert!(scene.object_active("flag"));
            assert!(entity.enabled());
            assert!(
                !entity.visible(),
                "activation must not overwrite render visibility"
            );
            let current = *entity.transform().borrow().matrix();
            for row in 0..4 {
                for column in 0..4 {
                    assert_eq!(current[row][column], pose[row][column]);
                }
            }
            starts.push(tick);
            assert!(scene.activate_object_flag("flag", false));
        }
    }
    assert_eq!(
        starts,
        [5, 12, 19],
        "task15 completes in startup before group/repeat settlement"
    );
    entity.set_rendering_component(Some(Rc::new(RenderingComponent::new())));
    assert!(timer.action_available(&module, &scene.scene));
    assert!(
        scene.activate_object_flag("flag", true),
        "loading an empty placeholder renderer must not invalidate the target"
    );
    assert!(scene.object_active("flag"));
    entity.set_rendering_component(None);
    let unsupported = GobFile::read(&mut std::io::Cursor::new(
        vfs.read_to_end("/gamedata/scenedata/M17/5/GameObjs.gob")
            .unwrap(),
    ))
    .unwrap();
    let index = unsupported
        .entries
        .iter()
        .position(|entry| entry.name.to_string().unwrap() == "blueBall01")
        .unwrap();
    let hazard = CoreEntity::create("hazard".into(), false);
    hazard.add_component(
        IPal4ObjectComponent::uuid(),
        Pal4ObjectComponent::create(
            unsupported.entries[index].clone(),
            unsupported.header.object_types[index],
            Mat44::new_identity(),
        )
        .query_interface::<IComponent>()
        .unwrap(),
    );
    assert!(
        !flag_activation_target(&hazard),
        "obstacle targets are not empty flags"
    );
    timer.cancel();
    assert!(timer.advance(1000.).is_none());
    timer.set_active(true);
    for _ in 0..3 {
        assert!(timer.advance(0.25).is_none());
    }
    timer.set_active(true);
    for _ in 0..5 {
        assert!(timer.advance(0.25).is_none());
    }
    assert_eq!(
        timer.advance(0.25),
        Some(TimerAction::Activate("flag".into())),
        "reactivation resets elapsed time even when already active"
    );
    timer.set_active(false);
    assert!(timer.advance(1000.).is_none());
    let source_entity = CoreEntity::create("calMst".into(), true);
    let source_component = Pal4ObjectComponent::create(
        gob.entries[source].clone(),
        gob.header.object_types[source],
        Mat44::new_identity(),
    );
    source_entity.add_tag(TAG_OBJECT);
    source_entity.add_component(
        IPal4ObjectComponent::uuid(),
        source_component.query_interface::<IComponent>().unwrap(),
    );
    scene.scene.add_entity(source_entity);
    let source_timer = source_component
        .inner::<Pal4ObjectComponent>()
        .timer
        .as_ref()
        .unwrap();
    source_timer.borrow_mut().action_ready = true;
    source_timer.borrow_mut().render_ready = true;
    assert!(source_timer.borrow_mut().start(&Pal4CrtRandom::new()));
    assert!(scene.reset_object("calMst"));
    assert!(source_timer.borrow_mut().advance(1000.).is_none());
}

#[test]
#[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
fn original_rendered_activation_targets_require_complete_registered_motion_programs() {
    use crate::scripting::angelscript::ScriptModule;
    use common::store_ext::StoreExt2;
    use fileformats::{binrw::BinRead, pal4::gob::GobFile};
    let vfs = packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
    let gob = GobFile::read(&mut std::io::Cursor::new(
        vfs.read_to_end("/gamedata/scenedata/M14/3/GameObjs.gob")
            .unwrap(),
    ))
    .unwrap();
    let timers = GobFile::read(&mut std::io::Cursor::new(
        vfs.read_to_end("/gamedata/scenedata/M03/3/GameObjs.gob")
            .unwrap(),
    ))
    .unwrap();
    let timer_entry = timers
        .entries
        .iter()
        .find(|e| e.name.to_string().unwrap() == "calMst")
        .unwrap();
    let module =
        ScriptModule::read_from_buffer(&vfs.read_to_end("/gamedata/script/M03.csb").unwrap())
            .unwrap();
    for controller in ["ctrl_trans02", "ctrl_trans08"] {
        let source = gob
            .entries
            .iter()
            .find(|e| e.name.to_string().unwrap() == controller)
            .unwrap();
        let task = source
            .gom_task_lists()
            .flat_map(|(_, tasks)| tasks.0.iter())
            .find(|t| t.get_property(Task::TYPE).and_then(GobProperty::value_i32) == Some(15))
            .unwrap();
        let target = task
            .get_property(Task::ACTIVE_OBJECT_NAME)
            .unwrap()
            .value_string()
            .unwrap();
        assert_eq!(
            task.get_property(Task::ACTIVE_OBJECT_CTRL)
                .unwrap()
                .value_i32(),
            Some(1)
        );
        let source_component = Pal4ObjectComponent::create(
            source.clone(),
            GobObjectType::FLOAT,
            Mat44::new_identity(),
        );
        let source_component = source_component.inner::<Pal4ObjectComponent>();
        assert!(
            source_component.motion.is_none()
                && source_component.camera.is_none()
                && source_component.timer.is_none()
                && source_component.links.is_none(),
            "the complete mixed source remains gated"
        );
        let mut timer = ObjectTimer::from_entry(timer_entry, GobObjectType::MACHINE)
            .unwrap()
            .into_inner();
        timer.tasks[1].kind = TimerTaskKind::Activate {
            target: target.into(),
        };
        timer.tasks[0].kind = TimerTaskKind::Wait {
            duration: 0.1,
            max_duration: 0.1,
        };
        timer.render_ready = true;
        let scene = Pal4Scene::new_empty();
        assert!(!timer.action_available(&module, &scene.scene));
        assert!(scene.activate_object(target, true).is_none());
        let entry = gob
            .entries
            .iter()
            .find(|e| e.name.to_string().unwrap() == target)
            .unwrap();
        let entity = CoreEntity::create(target.into(), false);
        let component =
            Pal4ObjectComponent::create(entry.clone(), GobObjectType::FLOAT, Mat44::new_identity());
        let object = component.inner::<Pal4ObjectComponent>();
        let motion = object.motion.as_ref().unwrap();
        entity.add_tag(TAG_OBJECT);
        entity.add_component(
            IPal4ObjectComponent::uuid(),
            component.query_interface().unwrap(),
        );
        scene.scene.add_entity(entity.clone());
        let initial = *entity.transform().borrow().matrix();
        assert!(!activation_target(&entity), "unregistered mesh");
        assert!(scene.activate_object(target, true).is_none());
        assert_eq!(
            entity.transform().borrow().matrix().floats(),
            initial.floats()
        );
        object.platform.set(true);
        motion.borrow_mut().render_ready = false;
        assert!(
            !timer.action_available(&module, &scene.scene),
            "unsupported renderer"
        );
        motion.borrow_mut().render_ready = true;
        assert!(timer.action_available(&module, &scene.scene));
        timer.action_ready = true;
        let action = (0..10).find_map(|_| timer.advance(0.1)).unwrap();
        assert_eq!(action, TimerAction::Activate(target.into()));
        assert_eq!(timer.clocks.as_ref().unwrap()[1].phase, TaskPhase::Finished);
        scene.activate_object(target, true).unwrap();
        assert!(entity.enabled() && entity.visible() && scene.object_active(target));
        assert!(motion.borrow().running());
        for _ in 0..8 {
            motion.borrow_mut().advance(&entity, 0.1);
        }
        let pose = *entity.transform().borrow().matrix();
        let sound = attach_test_sound(&mut motion.borrow_mut());
        let scripted = ScriptObjectMotion::new(&entity, 1., Vec3::new(1., 2., 3.)).unwrap();
        let finished = scripted.completed.clone();
        object.script_motion.replace(Some(scripted));
        scene.activate_object(target, false).unwrap();
        assert!(!entity.enabled() && !entity.visible() && !scene.object_active(target));
        assert!(!finished.get());
        object.script_motion.borrow_mut().as_mut().unwrap().advance(
            &entity,
            0.1,
            scene.object_active(target),
        );
        assert!(finished.get());
        assert_eq!(*sound.lock().unwrap(), ["stop"]);
        motion.borrow_mut().advance(&entity, 100.);
        assert!(!motion.borrow().running());
        assert_eq!(entity.transform().borrow().matrix().floats(), pose.floats());
        scene.activate_object(target, true).unwrap();
        assert!(motion.borrow().running());
        assert_eq!(entity.transform().borrow().matrix().floats(), pose.floats());
        let sound = attach_test_sound(&mut motion.borrow_mut());
        scene.activate_object(target, true).unwrap();
        assert!(motion.borrow().running());
        assert_eq!(
            *sound.lock().unwrap(),
            ["stop"],
            "repeated enable still unregisters"
        );
        object.platform.set(false);
        assert!(
            scene.activate_object(target, false).is_none(),
            "eligibility is revalidated"
        );
        assert!(entity.enabled() && scene.object_active(target));
    }
}

#[test]
#[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
fn original_timer_scripts_preserve_strict_duration_repeat_and_reset() {
    use crate::scripting::angelscript::ScriptModule;
    use common::store_ext::StoreExt2;
    use fileformats::{binrw::BinRead, pal4::gob::GobFile};
    let vfs = packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
    let random = Pal4CrtRandom::new();
    random.set_seed_override(Some(u32::MAX));
    for (scene, block, name, supported) in [
        ("M06", "1A", "playerRot", true),
        ("M10", "1", "calCtrl", true),
        ("M13", "1", "calculagraphMst", true),
        ("M11", "1", "auto_weather", true),
        ("M03", "3", "calMst", true),
    ] {
        let gob = GobFile::read(&mut std::io::Cursor::new(
            vfs.read_to_end(&format!("/gamedata/scenedata/{scene}/{block}/GameObjs.gob"))
                .unwrap(),
        ))
        .unwrap();
        let index = gob
            .entries
            .iter()
            .position(|entry| entry.name.to_string().unwrap() == name)
            .unwrap();
        let entry = &gob.entries[index];
        let parsed = ObjectTimer::from_entry(entry, gob.header.object_types[index]);
        assert_eq!(parsed.is_some(), supported);
        let Some(parsed) = parsed else { continue };
        let mut timer = parsed.into_inner();
        let module = ScriptModule::read_from_buffer(
            &vfs.read_to_end(&format!("/gamedata/script/{scene}.csb"))
                .unwrap(),
        )
        .unwrap();
        let target_scene = super::super::scene::Pal4Scene::new_empty();
        timer.action_ready = timer.action_available(&module, &target_scene.scene);
        assert_eq!(
            timer.action_ready,
            matches!(scene, "M10" | "M11"),
            "{scene}/{block}/{name}: unfinished callbacks or missing targets remain gated: {:?}",
            timer.tasks
        );
        if !timer.action_ready {
            timer.render_ready = true;
            assert!(!timer.start(&random));
            assert!(timer.advance(1000.).is_none());
            continue;
        }
        if scene == "M11" {
            // M11/1/auto_weather is AUTO_TOUCH=0 with a 15..40s random wait.
            timer.render_ready = true;
            assert!(!timer.auto_touch);
            assert!(timer.advance(1000.).is_none(), "manual touch required");
            assert!(timer.start(&random));
            assert_eq!(timer.sampled_durations[0].to_bits(), 0x417076c1);
            assert!(!timer.start(&random), "busy timers never reseed");
            assert_eq!(random.script_integer(0, 100), 19);
            continue;
        }
        let mut missing = module.clone();
        missing.functions.clear();
        assert!(!timer.action_available(&missing, &target_scene.scene));
        assert!(timer.advance(1000.).is_none(), "render gate");
        timer.render_ready = true;
        timer.tasks[0].kind = TimerTaskKind::Wait {
            duration: 0.5,
            max_duration: 0.5,
        };
        let mut starts = Vec::new();
        for tick in 0..28 {
            if timer.advance(0.25).is_some() {
                starts.push(tick);
            }
            let before = serde_json::to_value(&timer.clocks).unwrap();
            assert!(timer.advance(0.).is_none());
            assert!(timer.advance(f32::NAN).is_none());
            assert_eq!(before, serde_json::to_value(&timer.clocks).unwrap());
            if tick == 3 {
                assert_eq!(timer.clocks.as_ref().unwrap()[0].elapsed, 0.5);
                assert_eq!(timer.clocks.as_ref().unwrap()[0].phase, TaskPhase::Running);
                assert!(!timer.start(&random));
            }
        }
        assert_eq!(
            starts,
            [5, 13, 21],
            "strict > duration and separate group/machine settlement"
        );
        timer.cancel();
        assert!(timer.advance(1000.).is_none());
        assert!(timer.start(&random));
        let mut invalid = entry.clone();
        for property in &mut invalid.properties {
            if let GobProperty::GobPropertyI32(property) = property {
                if property.name == Fixed::RESEARCH_NUM {
                    property.value = 1;
                }
            }
        }
        assert!(ObjectTimer::from_entry(&invalid, gob.header.object_types[index]).is_none());
        let entity = CoreEntity::create(name.into(), true);
        let component = Pal4ObjectComponent::create(
            entry.clone(),
            gob.header.object_types[index],
            Mat44::new_identity(),
        );
        {
            let mut timer = component
                .inner::<Pal4ObjectComponent>()
                .timer
                .as_ref()
                .unwrap()
                .borrow_mut();
            timer.render_ready = true;
            timer.action_ready = true;
            timer.start(&random);
        }
        use super::super::{comdef::IPal4ObjectComponent, scene::Pal4Scene};
        use radiance::comdef::IComponent;
        entity.add_component(
            IPal4ObjectComponent::uuid(),
            component.query_interface::<IComponent>().unwrap(),
        );
        entity.add_tag(TAG_OBJECT);
        let mut scene = Pal4Scene::new_empty();
        scene.scene.add_entity(entity);
        assert!(scene.reset_object(name));
        let timer = component
            .inner::<Pal4ObjectComponent>()
            .timer
            .as_ref()
            .unwrap()
            .borrow();
        assert!(timer.clocks.is_none() && !timer.automatic_pending && !timer.settling);
    }
}

#[test]
fn multi_stage_timer_repeats_without_waiting_for_qualified_script() {
    let mut timer = ObjectTimer {
        tasks: vec![
            TimerTask {
                kind: TimerTaskKind::Script {
                    func: "stage_a".into(),
                },
                wait: 0.,
            },
            TimerTask {
                kind: TimerTaskKind::Wait {
                    duration: 0.5,
                    max_duration: 0.5,
                },
                wait: 0.,
            },
            TimerTask {
                kind: TimerTaskKind::Script {
                    func: "stage_b".into(),
                },
                wait: 0.,
            },
            TimerTask {
                kind: TimerTaskKind::Wait {
                    duration: 0.25,
                    max_duration: 0.25,
                },
                wait: 0.,
            },
        ],
        sampled_durations: vec![0.; 4],
        stored: true,
        auto_touch: true,
        clocks: None,
        automatic_pending: true,
        settling: false,
        render_ready: true,
        action_ready: true,
    };

    let random = Pal4CrtRandom::new();
    random.set_seed_override(Some(0));
    *random.state() = 1;
    let mut fired = Vec::new();
    for tick in 0..=20 {
        let actions = timer.advance_tasks(0.25, &random);
        match tick {
            0 | 12 => assert_eq!(*random.state(), 0xc823_f683),
            13 => assert_eq!(*random.state(), 0xe784_7115),
            _ => {}
        }
        for action in actions {
            if let TimerAction::Script(name) = action {
                fired.push((tick, name));
            }
        }
    }

    // First cycle:
    // tick 0: automatic_pending -> start
    // tick 1: stage_a starts (Running)
    // tick 2: stage_a finishes
    // tick 3: wait 0.5 starts
    // tick 4..5: elapsed=0.25, 0.50 (<= 0.5)
    // tick 6: elapsed=0.75 (> 0.5) -> wait finishes
    // tick 7: stage_b starts; its task finishes at the next poll.
    // ticks 9..11: trailing wait; ticks 12..13: settle and restart.
    assert_eq!(fired[0], (1, "stage_a".into()));
    assert_eq!(fired[1], (7, "stage_b".into()));
    assert_eq!(fired[2], (14, "stage_a".into()));
    assert_eq!(fired[3], (20, "stage_b".into()));
}

#[test]
#[ignore = "requires local original PAL4 assets via PAL4_ASSET_ROOT"]
fn original_m10_10_multi_stage_timers_admit_all_three_and_schedule_natively() {
    use crate::scripting::angelscript::ScriptModule;
    use common::store_ext::StoreExt2;
    use fileformats::{binrw::BinRead, pal4::gob::GobFile};
    let vfs = packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
    let gob = GobFile::read(&mut std::io::Cursor::new(
        vfs.read_to_end("/gamedata/scenedata/M10/10/GameObjs.gob")
            .unwrap(),
    ))
    .unwrap();
    let module =
        ScriptModule::read_from_buffer(&vfs.read_to_end("/gamedata/script/M10.csb").unwrap())
            .unwrap();
    let target_scene = super::super::scene::Pal4Scene::new_empty();

    for (name, expected_tasks, expected_funcs) in [
        (
            "calCloseDoor",
            6usize,
            vec!["func7010", "func7011", "func7012"],
        ),
        (
            "calOpenDoor",
            6usize,
            vec!["func7007", "func7008", "func7009"],
        ),
        (
            "calTreasure",
            7usize,
            vec!["func7013", "func7014", "func7015"],
        ),
    ] {
        let index = gob
            .entries
            .iter()
            .position(|entry| entry.name.to_string().unwrap() == name)
            .unwrap();
        let entry = &gob.entries[index];
        let mut timer = ObjectTimer::from_entry(entry, gob.header.object_types[index])
            .unwrap_or_else(|| panic!("expected M10/10:{name} to be admitted"))
            .into_inner();
        assert!(timer.stored, "{name} has STORE=1");
        assert!(timer.render_ready, "{name} has CLIP=0");
        assert_eq!(timer.tasks.len(), expected_tasks);
        assert!(
            timer.action_available(&module, &target_scene.scene),
            "all callbacks of M10/10:{name} should be supported"
        );
        timer.action_ready = true;
        // Scale waits down to 0.1s so we can step two full cycles fast.
        for task in &mut timer.tasks {
            if let TimerTaskKind::Wait {
                duration,
                max_duration,
            } = &mut task.kind
            {
                *duration = 0.1;
                *max_duration = 0.1;
            }
        }
        let mut seen = Vec::new();
        for _ in 0..80 {
            for action in timer.advance_tasks(0.1, &Pal4CrtRandom::new()) {
                if let TimerAction::Script(func) = action {
                    seen.push(func);
                }
            }
            if seen.len() >= expected_funcs.len() * 2 {
                break;
            }
        }
        let expected_two_cycles: Vec<String> = expected_funcs
            .iter()
            .chain(expected_funcs.iter())
            .map(|s| (*s).to_string())
            .collect();
        assert_eq!(
            &seen[..expected_two_cycles.len()],
            expected_two_cycles.as_slice(),
            "M10/10:{name} should execute all stages in order and repeat"
        );
    }
}

#[test]
#[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
fn original_link_controllers_dispatch_once_in_order_and_require_complete_targets() {
    use common::store_ext::StoreExt2;
    use fileformats::{binrw::BinRead, pal4::gob::GobFile};
    let vfs = packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
    use super::super::{comdef::IPal4ObjectComponent, scene::Pal4Scene};
    use radiance::comdef::IComponent;
    for (scene, block, name) in [
        ("M14", "1", "autoLava"),
        ("M14", "3", "antoLava"),
        ("M17", "1", "ctrlr"),
        ("M17", "3", "ctrlr"),
        ("M17", "4", "autoexe"),
    ] {
        let gob = GobFile::read(&mut std::io::Cursor::new(
            vfs.read_to_end(&format!("/gamedata/scenedata/{scene}/{block}/GameObjs.gob"))
                .unwrap(),
        ))
        .unwrap();
        let index = gob
            .entries
            .iter()
            .position(|entry| entry.name.to_string().unwrap() == name)
            .unwrap();
        let entry = &gob.entries[index];
        let fresh = || {
            ObjectLinks::from_entry(entry, gob.header.object_types[index])
                .unwrap()
                .into_inner()
        };
        let mut links = fresh();
        assert!(!links.targets.is_empty());
        if name == "antoLava" {
            assert_eq!(
                links
                    .targets
                    .iter()
                    .map(|(name, _)| name.as_str())
                    .collect::<Vec<_>>(),
                ["lava01", "lava02", "lava03", "lava05", "lava06", "lava08"]
            );
        }
        let mut target_scene = Pal4Scene::new_empty();
        assert!(!links.targets_supported(&target_scene.scene));
        let last_index = links.targets.len() - 1;
        for (target_idx, (target, _)) in links.targets.iter().enumerate() {
            let index = gob
                .entries
                .iter()
                .position(|entry| entry.name.to_string().unwrap() == *target)
                .unwrap();
            let entry = &gob.entries[index];
            let entity = CoreEntity::create(target.clone(), true);
            let component = Pal4ObjectComponent::create(
                entry.clone(),
                gob.header.object_types[index],
                Mat44::new_identity(),
            );
            entity.add_component(
                IPal4ObjectComponent::uuid(),
                component.query_interface::<IComponent>().unwrap(),
            );
            entity.add_tag(TAG_OBJECT);
            target_scene.scene.add_entity(entity);
            assert_eq!(
                links.targets_supported(&target_scene.scene),
                matches!(name, "autoexe" | "autoLava" | "ctrlr") && target_idx == last_index,
                "{scene}/{block}/{name}: all dependencies must be present and supported"
            );
        }
        if name == "antoLava" {
            for (child_idx, child) in ["lava04", "lava07"].into_iter().enumerate() {
                let index = gob
                    .entries
                    .iter()
                    .position(|entry| entry.name.to_string().unwrap() == child)
                    .unwrap();
                let entry = &gob.entries[index];
                let entity = CoreEntity::create(child.to_owned(), true);
                let component = Pal4ObjectComponent::create(
                    entry.clone(),
                    gob.header.object_types[index],
                    Mat44::new_identity(),
                );
                entity.add_component(
                    IPal4ObjectComponent::uuid(),
                    component.query_interface::<IComponent>().unwrap(),
                );
                entity.add_tag(TAG_OBJECT);
                target_scene.scene.add_entity(entity);
                assert_eq!(
                    links.targets_supported(&target_scene.scene),
                    child_idx == 1,
                    "M14/3/antoLava requires transitive lava04 and lava07"
                );
            }
        }
        if matches!(name, "autoLava" | "antoLava" | "ctrlr") {
            links.render_ready = true;
            links.prepare_loader_start();
            let mut dispatched = Vec::new();
            for tick in 0..40 {
                for target in links.advance_supported(&target_scene.scene, 0.125) {
                    dispatched.push((tick, target));
                }
            }
            assert_eq!(
                dispatched,
                links
                    .targets
                    .iter()
                    .enumerate()
                    .map(|(i, (target, _))| (1 + i * 2, target.clone()))
                    .collect::<Vec<_>>(),
                "{scene}/{block}/{name}: loader-prepared dispatch order"
            );
            continue;
        }
        assert_eq!(links.targets.len(), 3);
        assert!(links.advance(1.).is_empty(), "rendering gate");
        links.render_ready = true;
        let mut dispatched = Vec::new();
        for tick in 0..20 {
            for target in links.advance_supported(&target_scene.scene, 0.125) {
                dispatched.push((tick, target));
            }
            let before = serde_json::to_value(&links.clocks).unwrap();
            assert!(links.advance(0.).is_empty());
            assert_eq!(before, serde_json::to_value(&links.clocks).unwrap());
            if tick == 1 {
                assert!(!links.start(), "busy controller must not restart");
            }
        }
        assert_eq!(
            dispatched,
            links
                .targets
                .iter()
                .enumerate()
                .map(|(i, (name, _))| (2 + i * 2, name.clone()))
                .collect::<Vec<_>>()
        );
        assert!(!links.automatic_pending);
        assert!(links.clocks.is_none());
        assert!(links.start(), "explicit native touch may restart");
        links.set_active(false);
        assert!(links.advance(100.).is_empty());
        links.set_active(true);
        assert!(links.clocks.is_some());
        links.advance(0.125);
        links.set_active(true);
        let replayed: Vec<_> = (0..20).flat_map(|_| links.advance(0.125)).collect();
        assert_eq!(
            replayed,
            links
                .targets
                .iter()
                .map(|(name, _)| name.clone())
                .collect::<Vec<_>>()
        );

        let mut delayed = fresh();
        delayed.render_ready = true;
        delayed.targets[1].1 = 0.125;
        let mut ticks = Vec::new();
        for tick in 0..12 {
            ticks.extend(delayed.advance(0.125).into_iter().map(|_| tick));
        }
        assert_eq!(ticks, [2, 5, 7], "strict predecessor-relative wait");

        let source = CoreEntity::create(name.into(), true);
        let component = Pal4ObjectComponent::create(
            entry.clone(),
            gob.header.object_types[index],
            Mat44::new_identity(),
        );
        {
            let mut program = component
                .inner::<Pal4ObjectComponent>()
                .links
                .as_ref()
                .unwrap()
                .borrow_mut();
            program.render_ready = true;
            assert!(program.start());
        }
        source.add_component(
            IPal4ObjectComponent::uuid(),
            component.query_interface::<IComponent>().unwrap(),
        );
        source.add_tag(TAG_OBJECT);
        target_scene.scene.add_entity(source);
        assert!(target_scene.reset_object(name));
        let program = component
            .inner::<Pal4ObjectComponent>()
            .links
            .as_ref()
            .unwrap()
            .borrow();
        assert!(program.clocks.is_none());
        assert!(!program.automatic_pending);

        for property_name in [Machine::REPEAT, Fixed::STORE] {
            let mut invalid = entry.clone();
            if let Some(GobProperty::GobPropertyI32(property)) = invalid
                .properties
                .iter_mut()
                .chain(invalid.parameters.iter_mut())
                .find(|property| property.name() == property_name)
            {
                property.value = 1;
                assert!(
                    ObjectLinks::from_entry(&invalid, gob.header.object_types[index]).is_none()
                );
            }
            for property_name in [Task::TYPE, Task::WAIT_MODE, Task::TOUCH_OTHER_WAIT] {
                let mut invalid = entry.clone();
                let task = invalid
                    .parameters
                    .iter_mut()
                    .find_map(|property| {
                        if property.name().starts_with(Machine::TASK_LIST_PREFIX) {
                            if let GobProperty::GobPropertyObjectArray(array) = property {
                                return array.0.first_mut();
                            }
                        }
                        None
                    })
                    .unwrap();
                let property = task
                    .properties
                    .iter_mut()
                    .find(|property| property.name() == property_name)
                    .unwrap();
                if let GobProperty::GobPropertyI32(property) = property {
                    property.value = if property_name == Task::TYPE { 15 } else { 2 };
                }
                assert!(
                    ObjectLinks::from_entry(&invalid, gob.header.object_types[index]).is_none()
                );
            }
        }
    }
}

#[test]
#[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
fn original_forward_sequence_is_manual_reaches_both_waypoints_and_never_rolls_back() {
    use common::store_ext::StoreExt2;
    use fileformats::{binrw::BinRead, pal4::gob::GobFile};
    let vfs = packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
    let gob = GobFile::read(&mut std::io::Cursor::new(
        vfs.read_to_end("/gamedata/scenedata/M15/1/GameObjs.gob")
            .unwrap(),
    ))
    .unwrap();
    let entry = gob
        .entries
        .iter()
        .find(|e| e.name.to_string().unwrap() == "JPuzzleC03")
        .unwrap();
    let fresh = || ObjectMotion::from_entry(entry, GobObjectType::FLOAT).unwrap();
    let parsed = fresh();
    let mut motion = parsed.borrow_mut();
    assert!(!motion.stored);
    let entity = CoreEntity::create("JPuzzleC03".into(), true);
    entity
        .transform()
        .borrow_mut()
        .set_matrix(motion.initial_transform);
    let initial = motion.initial_transform;
    motion.advance(&entity, 1.);
    assert!(!motion.running());
    assert_eq!(
        entity.transform().borrow().matrix().floats(),
        initial.floats()
    );
    assert!(motion.start(&entity));
    assert!(!motion.start(&entity));
    let points = [
        Vec3::new(113.966095, 389.6297, 1469.078),
        Vec3::new(74.14251, 389.6297, 1309.9594),
    ];
    let mut reached = [false; 2];
    for _ in 0..100 {
        let saved: MotionProgress =
            serde_json::from_str(&serde_json::to_string(&motion.snapshot(&entity)).unwrap())
                .unwrap();
        let restored = fresh();
        let mut restored = restored.borrow_mut();
        let reloaded = CoreEntity::create("reloaded".into(), true);
        assert!(restored.restore(&reloaded, saved));
        motion.advance(&entity, 0.1);
        restored.advance(&reloaded, 0.1);
        assert_eq!(
            entity.transform().borrow().matrix().floats(),
            reloaded.transform().borrow().matrix().floats()
        );
        let position = entity.transform().borrow().position();
        for (index, target) in points.iter().enumerate() {
            if Vec3::sub(&position, target).norm() < 0.001 {
                reached[index] = true;
            }
        }
        for row in 0..3 {
            for col in 0..3 {
                assert_eq!(
                    entity.transform().borrow().matrix()[row][col],
                    initial[row][col]
                );
            }
        }
    }
    assert_eq!(reached, [true, true]);
    assert!(!motion.running());
    assert!(Vec3::sub(&entity.transform().borrow().position(), &points[1]).norm() < 0.001);
    assert_eq!(motion.progress.remaining, -1);
    assert!(motion.start(&entity));
    entity.set_enabled(false);
    let paused = serde_json::to_value(motion.snapshot(&entity)).unwrap();
    motion.advance(&entity, 10.);
    assert_eq!(
        serde_json::to_value(motion.snapshot(&entity)).unwrap(),
        paused
    );
    entity.set_enabled(true);
    motion.cancel();
    motion.advance(&entity, 10.);
    assert!(!motion.running());
    assert!(motion.start(&entity));
    let mut invalid = serde_json::to_value(motion.snapshot(&entity)).unwrap();
    invalid["sequential"]["phase"] = "Returning".into();
    let before = *entity.transform().borrow().matrix();
    assert!(!motion.restore(&entity, serde_json::from_value(invalid).unwrap()));
    assert_eq!(
        entity.transform().borrow().matrix().floats(),
        before.floats()
    );
    for name in [
        fileformats::pal4::gob::GobFixedProperty::STORE,
        fileformats::pal4::gob::GobFloatProperty::AUTO_TOUCH,
    ] {
        let mut unsupported = entry.clone();
        let property = unsupported
            .properties
            .iter_mut()
            .chain(&mut unsupported.parameters)
            .find(|p| p.name() == name)
            .unwrap();
        let GobProperty::GobPropertyI32(property) = property else {
            panic!()
        };
        property.value = 1;
        assert!(ObjectMotion::from_entry(&unsupported, GobObjectType::FLOAT).is_none());
    }
}

use super::super::{
    comdef::IPal4ObjectComponent,
    scene::Pal4Scene,
    states::persistent_state::{PAL4_APP_NAME, Pal4PersistentState},
};
use super::*;
use radiance::{
    comdef::{IComponent, IEntityExt},
    scene::CoreEntity,
};

use radiance::audio::AudioSource;
use std::sync::{Arc, Mutex};

#[test]
fn world_gob_pass_interleaves_sound_obstacle_and_timer_draws() {
    use radiance::{
        audio::SoftwareAudioEngine, comdef::IAudioSourceComponent,
        components::audio::AudioNodeConfig,
    };

    let mut scene = Pal4Scene::new_empty();
    let random = Rc::new(Pal4CrtRandom::new());
    random.set_seed_override(Some(0));
    *random.state() = 1;
    let seen = Rc::new(RefCell::new(Vec::new()));
    let sound = |name: &str, active| {
        let entity = CoreEntity::create(name.into(), false);
        entity.set_enabled(active);
        let sound = AudioSourceComponent::create_scheduled(
            entity.clone(),
            Rc::new(SoftwareAudioEngine::new_headless(44100)),
            None,
            Codec::Wav,
            AudioNodeConfig::default(),
            {
                let name = name.to_owned();
                let random = random.clone();
                let seen = seen.clone();
                move |_, _, _| {
                    seen.borrow_mut().push((name.clone(), *random.state()));
                    random.tick_seeded_range(0.0, 0.0);
                    Some(1)
                }
            },
        );
        sound
            .inner::<AudioSourceComponent>()
            .set_manual_schedule(true);
        entity.add_component(
            IAudioSourceComponent::uuid(),
            sound.query_interface::<IComponent>().unwrap(),
        );
        scene.scene.add_entity(entity.clone());
        WorldGob::Sound(entity, sound)
    };
    let objects = [
        ((b"z_sound".to_vec(), 0), sound("z_sound", true)),
        ((b"a_sound".to_vec(), 1), sound("a_sound", true)),
        ((b"M_disabled".to_vec(), 2), sound("M_disabled", false)),
        (
            (b"b_launch".to_vec(), 3),
            WorldGob::Object(CoreEntity::create("b_launch".into(), true)),
        ),
        (
            (b"c_links".to_vec(), 5),
            WorldGob::Object(CoreEntity::create("links".into(), true)),
        ),
        (
            (b"d_timer".to_vec(), 4),
            WorldGob::Object(CoreEntity::create("timer".into(), true)),
        ),
    ];
    scene.world_gobs.extend(objects);

    let mut timer = ObjectTimer {
        tasks: vec![TimerTask {
            kind: TimerTaskKind::Wait {
                duration: 1.,
                max_duration: 1.,
            },
            wait: 0.,
        }],
        sampled_durations: vec![],
        stored: false,
        auto_touch: true,
        clocks: None,
        automatic_pending: true,
        settling: false,
        render_ready: true,
        action_ready: true,
    };
    let mut links = ObjectLinks {
        targets: vec![("linked_obstacle".into(), 0.)],
        clocks: None,
        automatic_pending: true,
        render_ready: true,
    };
    assert!(links.advance(0.25).is_empty()); // Group startup.
    assert!(links.advance(0.25).is_empty()); // Task startup.

    scene.scene.load();
    assert_eq!(random.script_integer(0, 100), 41);
    visit_world_gobs(
        scene.world_gobs.values().cloned().collect(),
        0.25,
        |entity| match entity.name().as_str() {
            "links" => {
                for target in links.advance(0.25) {
                    seen.borrow_mut().push((target, *random.state()));
                    random.tick_seeded_range(1., 1.);
                }
            }
            "timer" => {
                seen.borrow_mut().push((entity.name(), *random.state()));
                assert!(timer.advance_tasks(0.25, &random).is_empty());
                assert!(timer.clocks.is_some());
            }
            _ => {
                seen.borrow_mut().push((entity.name(), *random.state()));
                random.tick_seeded_range(1., 1.);
            }
        },
    );
    scene.scene.update(0.25);
    assert_eq!(
        seen.borrow().as_slice(),
        [
            ("a_sound".into(), 0x0029e2c0),
            ("b_launch".into(), 0xc823f683),
            ("linked_obstacle".into(), 0x18be873a),
            ("timer".into(), 0xe7847115),
            ("z_sound".into(), 0xcae1df84),
        ]
    );
    assert_eq!(random.script_integer(0, 100), 78);
    scene.scene.unload();
}

#[test]
fn scripted_motion_uses_duration_and_xyz_without_changing_rotation_or_scale() {
    let entity = CoreEntity::create("prop".into(), true);
    entity
        .transform()
        .borrow_mut()
        .scale_local(&Vec3::new(2., 3., 4.))
        .rotate_axis_angle_local(&Vec3::UP, 0.7)
        .set_position(&Vec3::new(30., 40., 50.));
    let initial = *entity.transform().borrow().matrix();
    let mut motion = ScriptObjectMotion::new(&entity, 2., Vec3::new(10., 20., -30.)).unwrap();
    let completed = motion.completed.clone();
    assert_eq!(
        entity.transform().borrow().matrix().floats(),
        initial.floats()
    );
    for delta in [0., -1., f32::NAN, f32::INFINITY] {
        motion.advance(&entity, delta, true);
    }
    assert_eq!(motion.elapsed, 0.);
    motion.advance(&entity, 1., true);
    let position = entity.transform().borrow().position();
    assert_eq!([position.x, position.y, position.z], [20., 30., 10.]);
    assert!(!completed.get());
    motion.advance(&entity, 100., true);
    let position = entity.transform().borrow().position();
    assert_eq!([position.x, position.y, position.z], [10., 20., -30.]);
    assert!(completed.get());
    for row in 0..3 {
        for column in 0..3 {
            assert_eq!(
                entity.transform().borrow().matrix()[row][column],
                initial[row][column]
            );
        }
    }
}

#[test]
fn scripted_motion_matches_native_m07_ladder_position_and_clock() {
    let entity = CoreEntity::create("NO006".into(), true);
    entity
        .transform()
        .borrow_mut()
        .set_position(&Vec3::new(-1294.7418, 96.573105, 1749.4895));
    let target = Vec3::new(-1279.7418, 222.5731, 1749.4895);
    let mut motion = ScriptObjectMotion::new(&entity, 3., target).unwrap();
    motion.advance(&entity, 1. / 60., true);
    let position = entity.transform().borrow().position();
    assert_eq!(
        [position.x, position.y, position.z].map(f32::to_bits),
        [0xc4a1_d512, 0x42c2_8bd4, 0x44da_afaa]
    );
    for _ in 1..180 {
        motion.advance(&entity, 1. / 60., true);
    }
    assert!(!motion.completed.get());
    motion.advance(&entity, 1. / 60., true);
    assert!(motion.completed.get());
    assert_eq!(
        Vec3::sub(&entity.transform().borrow().position(), &target).norm(),
        0.
    );

    let mut motion = ScriptObjectMotion::new(&entity, 3., target).unwrap();
    let previous = f32::from_bits(3_f32.to_bits() - 1);
    let half_ulp = (3. - previous) * 0.5;
    motion.elapsed = previous;
    motion.advance(&entity, half_ulp, true);
    assert!(!motion.completed.get());
    motion.advance(&entity, half_ulp, true);
    assert!(motion.completed.get());
}

#[test]
fn scripted_motion_rejects_invalid_duration_and_finishes_if_unregistered() {
    let entity = CoreEntity::create("prop".into(), true);
    for duration in [0., -1., f32::NAN, f32::INFINITY] {
        assert!(ScriptObjectMotion::new(&entity, duration, Vec3::new(1., 2., 3.)).is_none());
    }
    assert!(ScriptObjectMotion::new(&entity, 1., Vec3::new(f32::NAN, 2., 3.)).is_none());
    let mut motion = ScriptObjectMotion::new(&entity, 2., Vec3::new(10., 20., 30.)).unwrap();
    motion.advance(&entity, 1., true);
    let position = entity.transform().borrow().position();
    motion.advance(&entity, 1., false);
    assert!(motion.completed.get());
    motion.advance(&entity, 1., true);
    let actual = entity.transform().borrow().position();
    assert_eq!(
        [actual.x, actual.y, actual.z],
        [position.x, position.y, position.z]
    );
}

struct TestSound {
    events: Arc<Mutex<Vec<&'static str>>>,
    state: AudioSourceState,
}

impl AudioSource for TestSound {
    fn update(&mut self) {}
    fn play(&mut self, _: bool) {
        self.state = AudioSourceState::Playing;
    }
    fn restart(&mut self) {
        self.play(true);
    }
    fn pause(&mut self) {
        self.events.lock().unwrap().push("pause");
        self.state = AudioSourceState::Paused;
    }
    fn resume(&mut self) {
        self.events.lock().unwrap().push("resume");
        self.state = AudioSourceState::Playing;
    }
    fn stop(&mut self) {
        self.events.lock().unwrap().push("stop");
        self.state = AudioSourceState::Stopped;
    }
    fn state(&self) -> AudioSourceState {
        self.state
    }
}

impl AudioMemorySource for TestSound {
    fn set_data(&mut self, _: Vec<u8>, _: Codec) {}
}

fn attach_test_sound(motion: &mut ObjectMotion) -> Arc<Mutex<Vec<&'static str>>> {
    let events = Arc::new(Mutex::new(Vec::new()));
    motion.sound_source = Some(Box::new(TestSound {
        events: events.clone(),
        state: AudioSourceState::Playing,
    }));
    events
}

#[test]
fn owned_motion_sound_pauses_and_stops_on_finish_cancel_and_drop() {
    let entity = CoreEntity::create("door".into(), true);
    let mut motion = motion();
    assert!(motion.start(&entity));
    let events = attach_test_sound(&mut motion);
    assert!(!motion.start(&entity));
    assert!(events.lock().unwrap().is_empty());
    entity.set_enabled(false);
    motion.advance(&entity, 1.);
    motion.advance(&entity, 1.);
    assert_eq!(motion.progress.elapsed, Some(0.));
    entity.set_enabled(true);
    motion.advance(&entity, 2.);
    motion.advance(&entity, 2.);
    assert_eq!(*events.lock().unwrap(), ["pause", "resume", "stop"]);
    let cancelled = attach_test_sound(&mut motion);
    motion.cancel();
    assert_eq!(*cancelled.lock().unwrap(), ["stop"]);
    let unloaded = attach_test_sound(&mut motion);
    drop(motion);
    assert_eq!(*unloaded.lock().unwrap(), ["stop"]);
}

fn switch(wait_target: bool) -> ObjectSwitch {
    ObjectSwitch {
        script: "callback".into(),
        action: "handle".into(),
        target: "door".into(),
        delay: 0.3,
        wait_target,
        remaining: 1,
        phase: SwitchPhase::Idle,
        handle_clip: None,
    }
}

#[test]
fn linked_switch_starts_handle_after_script_retires_and_clock_advances() {
    let mut switch = switch(true);
    assert!(switch.start().is_some());
    assert_eq!(
        switch.advance(0.125, false, false),
        Some(SwitchEvent::RunCallback)
    );
    assert_eq!(switch.advance(0.125, false, false), None);
    assert_eq!(switch.advance(0., false, false), None);
    assert_eq!(
        switch.advance(0.125, false, false),
        Some(SwitchEvent::PlayHandle)
    );
    assert_eq!(switch.advance(0., true, false), None);
}

#[test]
fn linked_switch_orders_animation_delay_and_optional_target_wait() {
    for wait in [false, true] {
        let mut switch = switch(wait);
        switch.delay = 0.25;
        assert!(switch.start().is_some());
        assert!(switch.start().is_none());
        switch.phase = SwitchPhase::Animation(0.);
        assert_eq!(switch.advance(10., true, false), None);
        assert_eq!(switch.advance(0.1, false, false), None);
        assert_eq!(switch.advance(f32::NAN, false, false), None);
        assert_eq!(switch.advance(-1., false, false), None);
        assert_eq!(switch.advance(0.25, false, false), None);
        assert_eq!(switch.advance(0.01, false, false), None);
        assert_eq!(switch.phase, SwitchPhase::LinkReady);
        assert_eq!(
            switch.advance(0., false, false),
            Some(SwitchEvent::TouchTarget)
        );
        assert_eq!(switch.advance(1., false, true), None);
        assert_eq!(
            switch.phase,
            if wait {
                SwitchPhase::Target
            } else {
                SwitchPhase::Idle
            }
        );
        assert_eq!(switch.advance(0.1, false, false), None);
        assert_eq!(switch.phase, SwitchPhase::Idle);
        assert!(switch.start().is_none());
    }
}

#[test]
fn linked_switch_measures_authored_delay_from_group_clock() {
    let mut switch = switch(false);
    switch.phase = SwitchPhase::Animation(0.);
    assert_eq!(switch.advance(3.75, true, false), None);
    assert_eq!(switch.advance(0.25, false, false), None);
    // At group time 4.3, the stored clock minus 4.0 exceeds the authored float.
    assert_eq!(switch.advance(0.3, false, false), None);
    assert_eq!(
        switch.advance(0., false, false),
        Some(SwitchEvent::TouchTarget)
    );
    assert_eq!(switch.advance(0.3, false, false), None);
}

#[test]
fn resetting_linked_switch_cancels_pending_activation_without_recharging_it() {
    let mut switch = switch(true);
    switch.remaining = 0;
    switch.phase = SwitchPhase::Animation(0.);
    switch.advance(0.1, false, false);
    assert_eq!(switch.advance(1., false, false), None);
    assert_eq!(switch.phase, SwitchPhase::LinkReady);
    switch.cancel();
    assert_eq!(switch.advance(1., false, false), None);
    assert!(!switch.available());
}

#[test]
#[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
fn original_m07_switches_resolve_complete_motion_targets_and_physical_interaction() {
    use common::store_ext::StoreExt2;
    use fileformats::{binrw::BinRead, pal4::gob::GobFile};
    use radiance::input::{Axis, AxisState, InputEngine, Key, KeyState, SyntheticInputBridge};
    struct Input;
    impl InputEngine for Input {
        fn get_key_state(&self, _: Key) -> KeyState {
            KeyState::default()
        }
        fn get_axis_state(&self, _: Axis) -> AxisState {
            AxisState::default()
        }
    }
    let input = || {
        let bridge = SyntheticInputBridge::new(std::rc::Rc::new(RefCell::new(Input)));
        bridge.tap(Key::F);
        std::rc::Rc::new(RefCell::new(bridge)) as std::rc::Rc<RefCell<dyn InputEngine>>
    };
    let root = std::env::var("PAL4_ASSET_ROOT").unwrap();
    let vfs = packfs::init_virtual_fs(&root, None);
    let mut found = 0;
    let mut height_limited = 0;
    for block in ["2", "3", "4", "5", "8", "10a", "10b", "10c", "11a", "11b"] {
        let bytes = vfs
            .read_to_end(&format!("/gamedata/scenedata/M07/{block}/GameObjs.gob"))
            .unwrap();
        let gob = GobFile::read(&mut std::io::Cursor::new(bytes)).unwrap();
        for (entry, kind) in gob.entries.iter().zip(&gob.header.object_types) {
            let Some(switch) = ObjectSwitch::from_entry(entry, *kind) else {
                continue;
            };
            found += 1;
            let target = gob
                .entries
                .iter()
                .position(|entry| entry.name.to_string().unwrap() == switch.borrow().target)
                .unwrap();
            assert!(
                ObjectMotion::from_entry(&gob.entries[target], gob.header.object_types[target])
                    .is_some()
            );
            let animation = format!(
                "/{}{}.anm",
                entry.folder.to_string().unwrap(),
                switch.borrow().action
            )
            .replace("\\", "/");
            assert!(!vfs.read_to_end(&animation).unwrap().is_empty());
            let mut unsupported = entry.clone();
            for property in &mut unsupported.properties {
                if let GobProperty::GobPropertyI32(property) = property {
                    if property.name == Fixed::STORE {
                        property.value = 1;
                    }
                }
            }
            assert!(ObjectSwitch::from_entry(&unsupported, *kind).is_none());

            let mut cursor = switch.borrow_mut();
            assert!(cursor.start().is_some());
            assert_eq!(
                cursor.advance(0., false, false),
                Some(SwitchEvent::RunCallback)
            );
            assert_eq!(cursor.advance(0., false, false), None);
            assert_eq!(
                cursor.advance(1., false, false),
                Some(SwitchEvent::PlayHandle)
            );
            assert_eq!(cursor.advance(3., false, false), None);
            let authored_delay = cursor.delay;
            assert_eq!(cursor.advance(authored_delay, false, false), None);
            assert_eq!(
                cursor.advance(0., false, false),
                Some(SwitchEvent::TouchTarget)
            );
            assert_eq!(cursor.advance(0., false, true), None);

            let entity = CoreEntity::create(entry.name.to_string().unwrap(), true);
            let component =
                Pal4ObjectComponent::create(entry.clone(), *kind, Mat44::new_identity());
            entity.add_component(
                IPal4ObjectComponent::uuid(),
                component.query_interface::<IComponent>().unwrap(),
            );
            entity.add_tag(TAG_OBJECT);
            let mut scene = Pal4Scene::new_empty();
            scene.player_interaction_diameters[0] = 80.;
            scene.scene.add_entity(entity.clone());
            assert!(matches!(
                scene.test_interaction(input(), 0),
                Some(super::super::scene::SceneInteraction::Switch(_))
            ));
            entity.set_enabled(false);
            assert!(scene.test_interaction(input(), 0).is_none());
            entity.set_enabled(true);
            if entry
                .get_property(Fixed::HEIGHT_LIMIT)
                .and_then(GobProperty::value_i32)
                == Some(1)
            {
                height_limited += 1;
                entity
                    .transform()
                    .borrow_mut()
                    .set_position(&Vec3::new(0., 100., 0.));
                entity.update_world_transform(&Transform::new());
                assert!(scene.test_interaction(input(), 0).is_none());
                let switch = component
                    .inner::<Pal4ObjectComponent>()
                    .switch
                    .as_ref()
                    .unwrap()
                    .borrow();
                assert!(!switch.can_touch(entry, &entity, Some((0., 80.))));
                assert!(switch.can_touch(entry, &entity, None));
                entity
                    .transform()
                    .borrow_mut()
                    .set_position(&Vec3::new(0., 2127., 0.));
                entity.update_world_transform(&Transform::new());
                assert!(!switch.can_touch(entry, &entity, Some((2048., 79.))));
                let tolerance = f32::from_bits(79_f32.to_bits() + 4);
                assert!(switch.can_touch(entry, &entity, Some((2048., tolerance))));
                entity
                    .transform()
                    .borrow_mut()
                    .set_position(&Vec3::new(0., 0., 0.));
                entity.update_world_transform(&Transform::new());
            }
            entity.set_visible(false);
            assert!(scene.test_interaction(input(), 0).is_none());
            entity.set_visible(true);
            let component = component.inner::<Pal4ObjectComponent>();
            component.switch.as_ref().unwrap().borrow_mut().start();
            assert!(scene.test_interaction(input(), 0).is_none());
            assert!(
                !component
                    .switch
                    .as_ref()
                    .unwrap()
                    .borrow()
                    .can_touch(entry, &entity, None)
            );
            assert!(scene.reset_object(&entity.name()));
            for _ in 0..2 {
                assert!(
                    component
                        .switch
                        .as_ref()
                        .unwrap()
                        .borrow_mut()
                        .advance(1., false, false)
                        .is_none()
                );
            }
        }
    }
    assert_eq!(found, 14);
    assert!(height_limited > 0);
}

#[test]
fn resetting_linked_switch_before_startup_suppresses_callback() {
    let mut switch = switch(true);
    assert!(switch.start().is_some());
    switch.cancel();
    assert_eq!(switch.advance(1., false, false), None);
    assert!(!switch.available());
}

#[test]
#[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
fn original_m17_complete_quake_lift_preserves_every_saved_task_boundary() {
    use common::store_ext::StoreExt2;
    use fileformats::{binrw::BinRead, pal4::gob::GobFile};
    let vfs = packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
    let gob = GobFile::read(&mut std::io::Cursor::new(
        vfs.read_to_end("/gamedata/scenedata/M17/5/GameObjs.gob")
            .unwrap(),
    ))
    .unwrap();
    let entry = gob
        .entries
        .iter()
        .find(|entry| entry.name.to_string().unwrap() == "MO002")
        .unwrap();
    let fresh = || {
        ObjectMotion::from_entry(entry, GobObjectType::MACHINE)
            .unwrap()
            .into_inner()
    };
    let mut motion = fresh();
    assert!(motion.is_quake_motion() && motion.stored && motion.render_ready);
    assert_eq!(motion.duration, 15.);
    assert_eq!(motion.sound.as_deref(), Some("wc001"));
    let entity = CoreEntity::create("MO002".into(), true);
    entity
        .transform()
        .borrow_mut()
        .set_matrix(motion.initial_transform);
    assert!(motion.start(&entity));
    assert!(!motion.start(&entity));
    let action_key = |action| match action {
        None => serde_json::Value::Null,
        Some(super::super::camera_quake::Action::Start(parameters)) => {
            serde_json::to_value(parameters).unwrap()
        }
        Some(super::super::camera_quake::Action::Stop) => serde_json::json!("stop"),
    };
    let mut actions = Vec::new();
    for tick in 0..80 {
        let saved = serde_json::from_value(serde_json::to_value(motion.snapshot(&entity)).unwrap())
            .unwrap();
        let mut resumed = fresh();
        let restored = CoreEntity::create("restored".into(), true);
        assert!(resumed.restore(&restored, saved));
        motion.advance(&entity, 0.25);
        resumed.advance(&restored, 0.25);
        let action = action_key(motion.quake.as_mut().unwrap().take_action());
        assert_eq!(
            action,
            action_key(resumed.quake.as_mut().unwrap().take_action())
        );
        if !action.is_null() {
            actions.push(action);
        }
        assert_eq!(
            serde_json::to_value(motion.snapshot(&entity)).unwrap(),
            serde_json::to_value(resumed.snapshot(&restored)).unwrap(),
            "tick {tick}"
        );
        assert_eq!(motion.sound_ready(), resumed.sound_ready());
        if tick == 10 {
            entity.set_visible(false);
        }
        if tick == 15 {
            entity
                .transform()
                .borrow_mut()
                .rotate_axis_angle_local(&Vec3::UP, 0.1);
        }
    }
    assert_eq!(
        actions,
        [
            serde_json::json!({"duration":22.,"amplitude":15.,"frequency":55.}),
            serde_json::json!("stop")
        ]
    );
    assert!(!motion.running() && !motion.sound_ready());
    assert!(!entity.visible() && entity.enabled());
    assert!((entity.transform().borrow().position().y - 448.4).abs() < 0.001);
    assert_eq!(motion.progress.remaining, -1);
    motion.cancel();
    assert!(motion.start(&entity));
    motion.cancel();
    motion.advance(&entity, 100.);
    assert!(motion.quake.as_mut().unwrap().take_action().is_none());
    for (name, value) in [
        (Fixed::STORE, 0),
        (Fixed::CLIP, 1),
        (Machine::AUTO_TOUCH, 1),
        (Machine::REPEAT, 1),
        (Fixed::RESEARCH_NUM, 1),
    ] {
        let mut unsupported = entry.clone();
        for property in unsupported
            .properties
            .iter_mut()
            .chain(unsupported.parameters.iter_mut())
        {
            if let GobProperty::GobPropertyI32(property) = property {
                if property.name == name {
                    property.value = value;
                }
            }
        }
        assert!(QuakeMotion::from_entry(&unsupported, GobObjectType::MACHINE).is_none());
    }
}

fn motion() -> ObjectMotion {
    let mut transform = Transform::new();
    transform
        .scale_local(&Vec3::new(2., 2., 2.))
        .rotate_axis_angle_local(&Vec3::UP, 0.4)
        .set_position(&Vec3::new(30., 40., 50.));
    ObjectMotion {
        initial_transform: *transform.matrix(),
        render_ready: true,
        target: Vec3::new(10., 20., -30.),
        duration: 2.,
        stored: true,
        sound: None,
        sound_source: None,
        rollback: None,
        linear: None,
        sequential: None,
        quake: None,
        flat: None,
        progress: MotionProgress {
            active: true,
            visible: true,
            remaining: 1,
            elapsed: None,
            stopped_pose: None,
            linear: None,
            rollback: None,
            sequential: None,
            quake: None,
            flat: None,
        },
    }
}

#[test]
fn compound_task_clock_uses_native_delays_and_separate_start_update_finish_ticks() {
    let mut group = MotionTaskGroup::new([0.5, 0., 0.5], 1);
    assert!(!group.advance(0.375, 1.).1);
    assert_eq!(group.tasks[0].phase, TaskPhase::Waiting);
    group.advance(0.125, 1.);
    assert_eq!(group.tasks[0].phase, TaskPhase::Running);
    group.advance(0.125, 1.);
    assert_eq!(group.tasks[0].phase, TaskPhase::Finished);
    assert_eq!(group.tasks[1].phase, TaskPhase::Waiting);
    group.advance(0.125, 1.);
    assert_eq!(group.tasks[1].phase, TaskPhase::Running);
    assert_eq!(group.tasks[1].elapsed, 0.);
    group.advance(0.5, 1.);
    assert_eq!(group.tasks[1].elapsed, 0.5);
    group.advance(0.5, 1.);
    assert_eq!(group.tasks[1].phase, TaskPhase::Finished);
    group.advance(0.5, 1.);
    assert_eq!(group.tasks[2].phase, TaskPhase::Waiting);
    group.advance(0.125, 1.);
    assert_eq!(group.tasks[2].phase, TaskPhase::Running);
    assert!(!group.advance(0.125, 1.).1);
    assert!(group.advance(0.125, 1.).1);
}

#[test]
fn mechanism_wait_mode_one_uses_native_clock_comparison() {
    let mut first = MotionTaskClock::new();
    assert!(matches!(
        first.advance(0, None, 0.5, 0.5, None),
        Some(MotionTaskEvent::Started(0))
    ));

    let mut successor = MotionTaskClock::new();
    let mut predecessor = MotionTaskClock {
        phase: TaskPhase::Running,
        finished_at: 0.5,
        ..MotionTaskClock::new()
    };
    assert!(
        successor
            .advance(1, Some(predecessor), 1., 0.5, None)
            .is_none()
    );
    predecessor.phase = TaskPhase::Finished;
    assert!(
        successor
            .advance(1, Some(predecessor), 0., 0.5, None)
            .is_none()
    );

    // The true difference is greater than the wait, but rounds down to equality.
    predecessor.finished_at = 0.75 * (1. - 1.0_f32.next_down());
    assert!(matches!(
        successor.advance(1, Some(predecessor), 0., 1.0_f32.next_down(), None),
        Some(MotionTaskEvent::Started(1))
    ));
}

#[test]
fn linear_platform_waits_captures_actual_start_and_preserves_scale_and_lifetime() {
    let entity = CoreEntity::create("platform".into(), true);
    entity
        .transform()
        .borrow_mut()
        .scale_local(&Vec3::new(3., 3., 3.));
    let mut motion = motion();
    motion.stored = false;
    motion.progress.remaining = -1;
    motion.linear = Some(LinearProgram {
        waits: [0.5, 0.25],
        group: None,
        start: None,
        automatic_pending: false,
        yaw: None,
    });
    assert!(motion.start(&entity));
    assert!(!motion.start(&entity));
    motion.advance(&entity, 0.375);
    assert_eq!(entity.transform().borrow().position().x, 0.);
    motion.advance(&entity, 0.125);
    assert_eq!(entity.transform().borrow().position().x, 30.);
    motion.advance(&entity, 0.125);
    entity
        .transform()
        .borrow_mut()
        .set_position(&Vec3::new(70., 80., 90.));
    motion.advance(&entity, 0.25);
    assert!(motion.linear.as_ref().unwrap().start.is_none());
    motion.advance(&entity, 0.125);
    assert_eq!(entity.transform().borrow().position().x, 70.);
    entity.set_enabled(false);
    motion.advance(&entity, 10.);
    assert_eq!(entity.transform().borrow().position().x, 70.);
    entity.set_enabled(true);
    motion.advance(&entity, 1.);
    let transform = entity.transform();
    let transform = transform.borrow();
    let position = transform.position();
    assert_eq!([position.x, position.y, position.z], [40., 50., 30.]);
    let scale = (0..3)
        .map(|row| transform.matrix()[row][0].powi(2))
        .sum::<f32>()
        .sqrt();
    assert!((scale - 3.).abs() < 0.0001);
    drop(transform);
    motion.advance(&entity, 1.);
    assert!(motion.running());
    motion.advance(&entity, 0.125);
    assert!(!motion.running());
    assert!(motion.start(&entity));
    motion.cancel();
    motion.advance(&entity, 10.);
    assert_eq!(entity.transform().borrow().position().x, motion.target.x);
    assert!(!motion.running());
}

fn stored_linear_motion() -> ObjectMotion {
    let mut motion = motion();
    motion.progress.remaining = -1;
    motion.linear = Some(LinearProgram {
        waits: [0.5, 0.5],
        group: None,
        start: None,
        automatic_pending: false,
        yaw: None,
    });
    motion
}

#[test]
fn object_reactivation_cancels_instead_of_resuming_and_does_not_refund_research() {
    for automatic in [false, true] {
        let entity = CoreEntity::create("reactivation".into(), true);
        let mut motion = stored_linear_motion();
        motion.progress.remaining = 2;
        assert!(motion.start(&entity));
        for _ in 0..8 {
            motion.advance(&entity, 0.25);
        }
        assert!(motion.running());
        let pose = *entity.transform().borrow().matrix();
        motion.set_active(&entity, false, automatic);
        assert!(!motion.running());
        assert_eq!(motion.progress.remaining, 1);
        motion.advance(&entity, 100.);
        assert_eq!(entity.transform().borrow().matrix().floats(), pose.floats());
        motion.set_active(&entity, true, automatic);
        assert_eq!(motion.running(), automatic);
        assert_eq!(motion.progress.remaining, if automatic { 0 } else { 1 });
        assert_eq!(entity.transform().borrow().matrix().floats(), pose.floats());
        motion.set_active(&entity, true, automatic);
        assert!(!motion.running());
        assert_eq!(motion.progress.remaining, if automatic { 0 } else { 1 });
    }
}

#[test]
fn cancelled_legacy_motion_restores_its_actual_pose_without_restarting() {
    let entity = CoreEntity::create("cancelled".into(), true);
    let mut original = motion();
    assert!(original.start(&entity));
    original.advance(&entity, 1.);
    original.cancel();
    let pose = *entity.transform().borrow().matrix();
    let saved: MotionProgress =
        serde_json::from_str(&serde_json::to_string(&original.snapshot(&entity)).unwrap()).unwrap();
    let restored = CoreEntity::create("restored".into(), true);
    let mut fresh = motion();
    assert!(fresh.restore(&restored, saved.clone()));
    fresh.advance(&restored, 100.);
    assert!(!fresh.running());
    assert_eq!(
        restored.transform().borrow().matrix().floats(),
        pose.floats()
    );
    for invalid in 0..2 {
        let mut saved = saved.clone();
        if invalid == 0 {
            saved.stopped_pose.as_mut().unwrap()[0][0] = f32::NAN;
        } else {
            saved.elapsed = Some(0.);
        }
        assert!(!fresh.restore(&restored, saved));
        assert_eq!(
            restored.transform().borrow().matrix().floats(),
            pose.floats()
        );
    }
}

#[test]
#[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
fn original_object_reactivation_restarts_only_auto_groups_and_keeps_unpolled_script_motion() {
    use super::super::{comdef::IPal4ObjectComponent, scene::Pal4Scene};
    use common::store_ext::StoreExt2;
    use fileformats::{binrw::BinRead, pal4::gob::GobFile};
    let vfs = packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
    for (map, block, name) in [
        ("M14", "3", "trans02"),
        ("M14", "3", "trans01"),
        ("M15", "1", "JPuzzleC03"),
        ("M15", "1", "JPuzzleA01"),
        ("M15", "1", "trans01"),
        ("M15", "2", "trans19"),
        ("M07", "6", "dy"),
        ("M08", "1", "door01"),
        ("Q04", "Q04H", "MO001"),
    ] {
        let gob = GobFile::read(&mut std::io::Cursor::new(
            vfs.read_to_end(&format!("/gamedata/scenedata/{map}/{block}/GameObjs.gob"))
                .unwrap(),
        ))
        .unwrap();
        let index = gob
            .entries
            .iter()
            .position(|e| e.name.to_string().unwrap() == name)
            .unwrap();
        let entry = &gob.entries[index];
        let kind = gob.header.object_types[index];
        let component = Pal4ObjectComponent::create(entry.clone(), kind, Mat44::new_identity());
        let object = component.inner::<Pal4ObjectComponent>();
        object.platform.set(kind == GobObjectType::FLOAT);
        let motion = object.motion.as_ref().unwrap();
        let scene = Pal4Scene::new_empty();
        let entity = CoreEntity::create(name.into(), true);
        entity.add_tag(TAG_OBJECT);
        entity.add_component(
            IPal4ObjectComponent::uuid(),
            component.query_interface().unwrap(),
        );
        scene.scene.add_entity(entity.clone());
        motion.borrow_mut().render_ready = true;
        assert!(motion.borrow_mut().start(&entity));
        let initial = motion.borrow().initial_transform;
        for _ in 0..100 {
            motion.borrow_mut().advance(&entity, 0.1);
            if entity.transform().borrow().matrix().floats() != initial.floats()
                && motion.borrow().running()
            {
                break;
            }
        }
        assert!(motion.borrow().running(), "{name}");
        let pose = *entity.transform().borrow().matrix();
        let remaining = motion.borrow().progress.remaining;
        let sound = attach_test_sound(&mut motion.borrow_mut());
        let scripted = ScriptObjectMotion::new(&entity, 10., Vec3::new(1., 2., 3.)).unwrap();
        let completed = scripted.completed.clone();
        object.script_motion.replace(Some(scripted));
        assert!(scene.enable_object(name, false).is_some());
        assert!(!completed.get(), "{name} script wait before next poll");
        assert_eq!(
            *sound.lock().unwrap(),
            ["stop"],
            "{name} sound cancellation"
        );
        assert!(!motion.borrow().running(), "{name} old group");
        assert_eq!(motion.borrow().progress.remaining, remaining);
        assert!(!entity.enabled() && !entity.visible() && !scene.object_active(name));
        motion.borrow_mut().advance(&entity, 100.);
        assert_eq!(entity.transform().borrow().matrix().floats(), pose.floats());
        let automatic = [
            Machine::AUTO_TOUCH,
            fileformats::pal4::gob::GobFloatProperty::AUTO_TOUCH,
        ]
        .into_iter()
        .any(|property| {
            entry
                .get_property(property)
                .or_else(|| entry.get_parameter(property))
                .and_then(GobProperty::value_i32)
                .is_some_and(|v| v != 0)
        });
        scene.enable_object(name, true).unwrap();
        assert!(!completed.get(), "{name} script wait after re-registration");
        assert!(entity.enabled() && entity.visible() && scene.object_active(name));
        assert_eq!(motion.borrow().running(), automatic, "{name} restart");
        assert_eq!(entity.transform().borrow().matrix().floats(), pose.floats());
        if !automatic {
            motion.borrow_mut().advance(&entity, 100.);
            assert_eq!(entity.transform().borrow().matrix().floats(), pose.floats());
            let available = motion.borrow().progress.remaining != 0;
            assert_eq!(motion.borrow_mut().start(&entity), available, "{name}");
        }
        motion.borrow_mut().advance(&entity, 0.1);
        scene.enable_object(name, true).unwrap();
        assert_eq!(
            motion.borrow().running(),
            automatic,
            "{name} repeated enable"
        );
        scene.enable_object(name, false).unwrap();
        object.script_motion.borrow_mut().as_mut().unwrap().advance(
            &entity,
            0.1,
            scene.object_active(name),
        );
        assert!(completed.get(), "{name} script wait after unregister poll");
        if motion.borrow().stored {
            let key = format!("{map}\\{block}\\{name}").to_lowercase();
            let mut state = Pal4PersistentState::new(PAL4_APP_NAME.into());
            state.set_object_motion(key.clone(), motion.borrow().snapshot(&entity));
            let state: Pal4PersistentState =
                serde_json::from_str(&serde_json::to_string(&state).unwrap()).unwrap();
            let saved = state.object_motion(&key).unwrap();
            assert!(!saved.active && !saved.visible);
            let restored_scene = Pal4Scene::new_empty();
            let restored = CoreEntity::create(name.into(), true);
            let fresh = Pal4ObjectComponent::create(entry.clone(), kind, Mat44::new_identity());
            let object = fresh.inner::<Pal4ObjectComponent>();
            object.platform.set(kind == GobObjectType::FLOAT);
            let fresh_motion = object.motion.as_ref().unwrap();
            fresh_motion.borrow_mut().render_ready = true;
            restored.add_tag(TAG_OBJECT);
            restored.add_component(
                IPal4ObjectComponent::uuid(),
                fresh.query_interface().unwrap(),
            );
            restored_scene.scene.add_entity(restored.clone());
            assert!(fresh_motion.borrow_mut().restore(&restored, saved.clone()));
            assert!(!restored.enabled() && !restored.visible());
            assert!(!restored_scene.object_active(name));
            fresh_motion.borrow_mut().advance(&restored, 100.);
            assert!(
                !fresh_motion.borrow().running(),
                "{name} restored cancellation"
            );
            assert_eq!(
                restored.transform().borrow().matrix().floats(),
                entity.transform().borrow().matrix().floats()
            );
            assert_eq!(
                serde_json::to_value(fresh_motion.borrow().snapshot(&restored)).unwrap(),
                serde_json::to_value(saved).unwrap(),
                "{name} inactive save round-trip"
            );
            let mut invalid = saved.clone();
            invalid.active = true;
            invalid.visible = true;
            let mut invalid_pose = Mat44::new_identity();
            invalid_pose[0][0] = f32::NAN;
            invalid.stopped_pose = Some(invalid_pose);
            assert!(!fresh_motion.borrow_mut().restore(&restored, invalid));
            assert!(
                !restored.enabled() && !restored.visible() && !restored_scene.object_active(name)
            );
            assert_eq!(
                serde_json::to_value(fresh_motion.borrow().snapshot(&restored)).unwrap(),
                serde_json::to_value(saved).unwrap(),
                "{name} invalid record changed activation or cursor"
            );
            let mut hidden_active = saved.clone();
            hidden_active.active = true;
            assert!(fresh_motion.borrow_mut().restore(&restored, hidden_active));
            assert!(restored.enabled() && restored_scene.object_active(name));
            assert!(!restored.visible(), "{name} rendering is independent");
            fresh_motion.borrow_mut().advance(&restored, 100.);
            assert!(
                !fresh_motion.borrow().running(),
                "{name} restore auto-started"
            );
            assert_eq!(fresh_motion.borrow().progress.remaining, saved.remaining);
            restored_scene.enable_object(name, true).unwrap();
            assert!(restored.enabled() && restored.visible() && restored_scene.object_active(name));
            assert_eq!(
                fresh_motion.borrow().running(),
                automatic,
                "{name} explicit activation"
            );
        }
    }
}

#[test]
fn automatic_linear_startup_runs_once_and_saved_or_cancelled_states_do_not_rearm_it() {
    let entity = CoreEntity::create("automatic".into(), true);
    let fresh = || {
        let mut motion = stored_linear_motion();
        motion.linear.as_mut().unwrap().automatic_pending = true;
        motion
    };
    let mut original = fresh();
    entity.set_enabled(false);
    original.advance(&entity, 1.);
    assert!(original.linear.as_ref().unwrap().automatic_pending);
    entity.set_enabled(true);
    original.advance(&entity, 0.);
    assert!(!original.running());
    original.advance(&entity, 0.25);
    assert!(original.running());
    assert!(!original.linear.as_ref().unwrap().automatic_pending);
    assert!(!original.start(&entity));
    for _ in 0..24 {
        let snapshot: MotionProgress =
            serde_json::from_str(&serde_json::to_string(&original.snapshot(&entity)).unwrap())
                .unwrap();
        let reloaded = CoreEntity::create("reloaded".into(), true);
        let mut restored = fresh();
        assert!(restored.restore(&reloaded, snapshot));
        original.advance(&entity, 0.25);
        restored.advance(&reloaded, 0.25);
        assert_eq!(restored.running(), original.running());
        assert_eq!(
            reloaded.transform().borrow().matrix().floats(),
            entity.transform().borrow().matrix().floats()
        );
    }
    assert!(!original.running());
    original.advance(&entity, 10.);
    assert!(!original.running());
    assert!(original.start(&entity));
    original.cancel();
    let mut restored = fresh();
    assert!(restored.restore(&entity, original.snapshot(&entity)));
    restored.advance(&entity, 10.);
    assert!(!restored.running());
    assert!(restored.start(&entity));
}

#[test]
fn stored_linear_platform_round_trips_delays_captured_start_pose_and_settlement() {
    let entity = CoreEntity::create("platform".into(), true);
    entity
        .transform()
        .borrow_mut()
        .scale_local(&Vec3::new(3., 4., 5.))
        .set_position(&Vec3::new(100., 200., 300.));
    let mut original = stored_linear_motion();
    assert!(original.start(&entity));
    for tick in 0..24 {
        if tick == 4 {
            entity
                .transform()
                .borrow_mut()
                .set_position(&Vec3::new(70., 80., 90.));
        }
        let snapshot = original.snapshot(&entity);
        let mut state = Pal4PersistentState::new(PAL4_APP_NAME.into());
        state.set_object_motion("m15\\1\\platform".into(), snapshot);
        let state: Pal4PersistentState =
            serde_json::from_str(&serde_json::to_string(&state).unwrap()).unwrap();
        let saved = state.object_motion("m15\\1\\platform").unwrap().clone();
        let reloaded = CoreEntity::create("reloaded".into(), true);
        let mut restored = stored_linear_motion();
        assert!(restored.restore(&reloaded, saved));
        assert_eq!(
            reloaded.transform().borrow().matrix().floats(),
            entity.transform().borrow().matrix().floats()
        );
        assert_eq!(restored.running(), original.running());
        assert_eq!(restored.sound_ready(), original.sound_ready());
        if original.running() {
            assert!(!restored.start(&reloaded));
        }
        original.advance(&entity, 0.25);
        restored.advance(&reloaded, 0.25);
        assert_eq!(
            restored
                .linear
                .as_ref()
                .unwrap()
                .group
                .as_ref()
                .map(|g| g.tasks),
            original
                .linear
                .as_ref()
                .unwrap()
                .group
                .as_ref()
                .map(|g| g.tasks)
        );
        assert_eq!(
            reloaded.transform().borrow().matrix().floats(),
            entity.transform().borrow().matrix().floats()
        );
        assert_eq!(restored.running(), original.running());
    }
    assert!(!original.running());
    original.cancel();
    entity
        .transform()
        .borrow_mut()
        .set_matrix(original.initial_transform);
    let mut restored = stored_linear_motion();
    let reloaded = CoreEntity::create("reset".into(), true);
    assert!(restored.restore(&reloaded, original.snapshot(&entity)));
    assert!(!restored.running());
    assert_eq!(
        reloaded.transform().borrow().matrix().floats(),
        original.initial_transform.floats()
    );
    assert!(restored.start(&reloaded));
}

#[test]
fn stored_linear_platform_rejects_invalid_clocks_or_missing_capture_without_changing_pose() {
    let entity = CoreEntity::create("platform".into(), true);
    let mut original = stored_linear_motion();
    original.start(&entity);
    for _ in 0..7 {
        original.advance(&entity, 0.25);
    }
    assert!(original.sound_ready());
    let valid = original.snapshot(&entity);
    for invalid in 0..4 {
        let mut saved = valid.clone();
        let linear = saved.linear.as_mut().unwrap();
        match invalid {
            0 => linear.tasks.as_mut().unwrap()[1].clock = f32::NAN,
            1 => linear.tasks.as_mut().unwrap()[1].elapsed = -1.,
            2 => linear.start = None,
            _ => linear.pose[0][3] = f32::INFINITY,
        }
        let reloaded = CoreEntity::create("invalid".into(), true);
        assert!(!stored_linear_motion().restore(&reloaded, saved));
        assert_eq!(reloaded.transform().borrow().position().x, 0.);
    }
}

#[test]
fn linear_platform_sound_begins_at_movement_and_survives_until_group_cleanup() {
    let entity = CoreEntity::create("platform".into(), true);
    let mut motion = stored_linear_motion();
    motion.start(&entity);
    for _ in 0..5 {
        motion.advance(&entity, 0.25);
        assert!(!motion.sound_ready());
    }
    motion.advance(&entity, 0.25);
    assert!(motion.sound_ready());
    let events = attach_test_sound(&mut motion);
    assert!(!motion.start(&entity));
    motion.advance(&entity, 2.);
    assert!(motion.sound_ready());
    assert!(!events.lock().unwrap().contains(&"stop"));
    motion.advance(&entity, 0.25);
    assert!(!motion.sound_ready());
    assert_eq!(events.lock().unwrap().last(), Some(&"stop"));
}

#[test]
#[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
fn original_m20_sound_waits_for_movement_and_stops_only_at_group_cleanup_or_cancel() {
    use common::store_ext::StoreExt2;
    use fileformats::{binrw::BinRead, pal4::gob::GobFile};
    let vfs = packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
    for (block, name, first_tick) in [("1", "MO001", 1), ("1Y", "MO002", 4)] {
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
        let mut motion = ObjectMotion::from_entry(entry, GobObjectType::MACHINE)
            .unwrap()
            .into_inner();
        let entity = CoreEntity::create(name.into(), true);
        assert!(motion.start(&entity));
        assert!(!motion.sound_ready());
        for tick in 1..first_tick {
            motion.advance(&entity, 0.25);
            assert!(!motion.sound_ready(), "{name} tick {tick}");
        }
        motion.advance(&entity, 0.25);
        assert!(motion.sound_ready());
        let events = attach_test_sound(&mut motion);
        assert!(
            !motion.start(&entity),
            "busy touch cannot restart either clock or audio"
        );
        for _ in 0..15 {
            motion.advance(&entity, 0.25);
        }
        assert!(
            motion.sound_ready(),
            "the first movement's loop survives the open hold"
        );
        assert!(events.lock().unwrap().is_empty());
        let before = serde_json::to_value(motion.snapshot(&entity)).unwrap();
        entity.set_enabled(false);
        motion.advance(&entity, 100.);
        assert_eq!(
            serde_json::to_value(motion.snapshot(&entity)).unwrap()["sequential"],
            before["sequential"]
        );
        entity.set_enabled(true);
        for _ in 0..32 {
            motion.advance(&entity, 0.25);
        }
        assert!(!motion.running());
        assert_eq!(*events.lock().unwrap(), ["pause", "resume", "stop"]);
        assert!(
            motion.start(&entity),
            "manual unlimited program can be touched again"
        );
        let events = attach_test_sound(&mut motion);
        motion.cancel();
        motion.advance(&entity, 100.);
        assert!(!motion.running());
        assert_eq!(*events.lock().unwrap(), ["stop"]);
    }
}

#[test]
fn rollback_captures_each_leg_start_and_then_reapplies_the_authored_pose() {
    let entity = CoreEntity::create("bob".into(), true);
    let mut motion = motion();
    entity
        .transform()
        .borrow_mut()
        .set_matrix(motion.initial_transform);
    motion.rollback = Some(RollbackProgram {
        waits: [0., 0., 0.],
        phase: RollbackPhase::Idle,
        repeat: false,
        automatic_pending: false,
        outbound_start: None,
        return_start: None,
        yaw: None,
    });
    assert!(motion.start(&entity));
    motion.advance(&entity, 0.1);
    motion.advance(&entity, 0.1);
    entity
        .transform()
        .borrow_mut()
        .set_position(&Vec3::new(3., 4., 5.));
    motion.advance(&entity, 0.1);
    motion.advance(&entity, 1.);
    let midpoint = entity.transform().borrow().position();
    assert_eq!([midpoint.x, midpoint.y, midpoint.z], [6.5, 12., -12.5]);
    motion.advance(&entity, 1.);
    for _ in 0..10 {
        motion.advance(&entity, 0.1);
        if matches!(
            motion.rollback.as_ref().unwrap().phase,
            RollbackPhase::Returning(_)
        ) {
            break;
        }
    }
    assert!(matches!(
        motion.rollback.as_ref().unwrap().phase,
        RollbackPhase::Returning(_)
    ));
    entity
        .transform()
        .borrow_mut()
        .set_position(&Vec3::new(70., 80., 90.));
    entity
        .transform()
        .borrow_mut()
        .scale_local(&Vec3::new(1.5, 2., 2.5));
    motion.advance(&entity, 0.1);
    motion.advance(&entity, 1.);
    let midpoint = entity.transform().borrow().position();
    assert_eq!([midpoint.x, midpoint.y, midpoint.z], [36.5, 42., 47.5]);
    motion.advance(&entity, 1.);
    let returned = entity.transform().borrow().position();
    assert_eq!([returned.x, returned.y, returned.z], [3., 4., 5.]);
    motion.advance(&entity, 0.1);
    let mut expected = Transform::from_matrix(motion.initial_transform);
    expected.scale_local(&Vec3::new(1.5, 2., 2.5));
    let actual = *entity.transform().borrow().matrix();
    for (actual, expected) in actual
        .floats()
        .iter()
        .flatten()
        .zip(expected.matrix().floats().iter().flatten())
    {
        assert!((actual - expected).abs() < 0.0001);
    }
}

#[test]
fn automatic_rollback_waits_for_the_return_before_repeating_and_reset_cancels_it() {
    for remaining in [-1, 1] {
        let entity = CoreEntity::create("bob".into(), true);
        let mut motion = motion();
        entity
            .transform()
            .borrow_mut()
            .set_matrix(motion.initial_transform);
        motion.progress.remaining = remaining;
        motion.rollback = Some(RollbackProgram {
            waits: [0., 0., 0.],
            phase: RollbackPhase::Idle,
            repeat: true,
            automatic_pending: true,
            outbound_start: None,
            return_start: None,
            yaw: None,
        });
        entity.set_enabled(false);
        motion.advance(&entity, 1.);
        assert!(!motion.running());
        entity.set_enabled(true);
        motion.advance(&entity, 0.1);
        assert!(motion.running());
        let mut returned = false;
        for _ in 0..100 {
            motion.advance(&entity, 0.1);
            if !motion.running() {
                returned = true;
                break;
            }
        }
        assert!(returned);
        let initial = Transform::from_matrix(motion.initial_transform).position();
        let actual = entity.transform().borrow().position();
        assert_eq!(
            [actual.x, actual.y, actual.z],
            [initial.x, initial.y, initial.z]
        );
        motion.advance(&entity, 0.1);
        assert_eq!(motion.running(), remaining == -1);
        let consumed = motion.progress.remaining;
        motion.cancel();
        motion.advance(&entity, 100.);
        assert!(!motion.running());
        assert_eq!(motion.progress.remaining, consumed);
        assert!(!motion.rollback.as_ref().unwrap().automatic_pending);
    }
}

#[test]
fn combined_motion_captures_each_yaw_and_uses_short_arcs_on_both_legs() {
    fn pose(yaw: f32, position: Vec3, pitch: f32, roll: f32) -> Mat44 {
        let mut transform = Transform::new();
        transform
            .rotate_axis_angle_local(&Vec3::BACK, roll.to_radians())
            .rotate_axis_angle_local(&Vec3::UP, yaw.to_radians())
            .rotate_axis_angle_local(&Vec3::EAST, pitch.to_radians())
            .scale_local(&Vec3::new(2., 3., 4.))
            .set_position(&position);
        *transform.matrix()
    }
    fn assert_pose(entity: &ComRc<IEntity>, expected: Mat44) {
        for (actual, expected) in entity
            .transform()
            .borrow()
            .matrix()
            .floats()
            .iter()
            .flatten()
            .zip(expected.floats().iter().flatten())
        {
            assert!((actual - expected).abs() < 0.0001, "{actual} != {expected}");
        }
    }
    for (pitch, roll) in [(0_f32, 0_f32), (25., 30.), (180.004, 359.9997)] {
        for (start, target, midpoint, returning, return_midpoint) in [
            (350_f32, 10_f32, 360_f32, 20_f32, 5_f32),
            (10., 350., 0., 340., 355.),
            (45., 90., 67.5, 80., 62.5),
            (70., 110., 90., 120., 95.),
        ] {
            let entity = CoreEntity::create("yaw".into(), true);
            let mut motion = motion();
            motion.progress.remaining = -1;
            entity
                .transform()
                .borrow_mut()
                .set_matrix(pose(0., Vec3::new(0., 0., 0.), 0., 0.));
            motion.rollback = Some(RollbackProgram {
                waits: [0., 0., 0.],
                phase: RollbackPhase::Idle,
                repeat: false,
                automatic_pending: false,
                outbound_start: None,
                return_start: None,
                yaw: Some(RollbackYaw {
                    target: target.to_radians(),
                    reference: Vec3::new(pitch.to_radians(), 0., roll.to_radians()),
                    outbound_start: None,
                    return_start: None,
                }),
            });
            assert!(motion.start(&entity));
            motion.advance(&entity, 0.1);
            motion.advance(&entity, 0.1);
            entity.transform().borrow_mut().set_matrix(pose(
                start,
                Vec3::new(3., 4., 5.),
                pitch,
                roll,
            ));
            motion.advance(&entity, 0.1);
            motion.advance(&entity, 1.);
            assert_pose(
                &entity,
                pose(midpoint, Vec3::new(6.5, 12., -12.5), pitch, roll),
            );
            let actual_yaw = motion.platform_yaw(&entity).unwrap();
            assert!((actual_yaw.sin() - midpoint.to_radians().sin()).abs() < 0.0001);
            assert!((actual_yaw.cos() - midpoint.to_radians().cos()).abs() < 0.0001);
            let paused = *entity.transform().borrow().matrix();
            entity.set_enabled(false);
            motion.advance(&entity, 1.);
            assert_eq!(
                entity.transform().borrow().matrix().floats(),
                paused.floats()
            );
            entity.set_enabled(true);
            motion.advance(&entity, 1.);
            assert_pose(&entity, pose(target, motion.target, pitch, roll));
            for _ in 0..10 {
                motion.advance(&entity, 0.1);
                if matches!(
                    motion.rollback.as_ref().unwrap().phase,
                    RollbackPhase::Returning(_)
                ) {
                    break;
                }
            }
            assert!(matches!(
                motion.rollback.as_ref().unwrap().phase,
                RollbackPhase::Returning(_)
            ));
            entity.transform().borrow_mut().set_matrix(pose(
                returning,
                Vec3::new(70., 80., 90.),
                pitch + 5.,
                roll - 4.,
            ));
            motion.advance(&entity, 0.1);
            motion.advance(&entity, 1.);
            assert_pose(
                &entity,
                pose(
                    return_midpoint,
                    Vec3::new(36.5, 42., 47.5),
                    pitch + 5.,
                    roll - 4.,
                ),
            );
            motion.advance(&entity, 1.);
            assert_pose(
                &entity,
                pose(start, Vec3::new(3., 4., 5.), pitch + 5., roll - 4.),
            );
            motion.advance(&entity, 0.1);
            assert_pose(
                &entity,
                pose(0.4_f32.to_degrees(), Vec3::new(30., 40., 50.), 0., 0.),
            );
            motion.cancel();
            let cancelled = *entity.transform().borrow().matrix();
            motion.advance(&entity, 100.);
            assert_eq!(
                entity.transform().borrow().matrix().floats(),
                cancelled.floats()
            );
        }
    }
}

#[test]
#[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
fn original_silent_rollback_programs_return_linearly_and_reject_partial_variants() {
    use common::store_ext::StoreExt2;
    use fileformats::{binrw::BinRead, pal4::gob::GobFile};
    let root = std::env::var("PAL4_ASSET_ROOT").unwrap();
    let vfs = packfs::init_virtual_fs(&root, None);
    let mut found = 0;
    for (scene_name, block, names) in [
        ("M13", "1", vec!["SO003"]),
        (
            "M17",
            "5",
            vec![
                "move1", "move2", "move3", "move4", "move5", "move6", "move7", "move8",
            ],
        ),
        ("Q04", "Q04C", vec!["MO003"]),
    ] {
        let bytes = vfs
            .read_to_end(&format!(
                "/gamedata/scenedata/{scene_name}/{block}/GameObjs.gob"
            ))
            .unwrap();
        let gob = GobFile::read(&mut std::io::Cursor::new(bytes)).unwrap();
        for name in names {
            let index = gob
                .entries
                .iter()
                .position(|e| e.name.to_string().unwrap() == name)
                .unwrap();
            let entry = &gob.entries[index];
            let runtime = ObjectMotion::from_entry(entry, gob.header.object_types[index]).unwrap();
            let mut motion = runtime.borrow_mut();
            assert!(motion.rollback.is_some());
            assert!(!motion.stored);
            let entity = CoreEntity::create(name.into(), true);
            entity
                .transform()
                .borrow_mut()
                .set_matrix(motion.initial_transform);
            assert!(motion.start(&entity));
            let mut returning = false;
            for _ in 0..300 {
                motion.advance(&entity, 0.1);
                if matches!(&motion.rollback.as_ref().unwrap().phase, RollbackPhase::Returning(group) if group.tasks[0].phase == TaskPhase::Running)
                {
                    returning = true;
                    break;
                }
            }
            assert!(returning, "{scene_name}/{block}/{name}");
            assert!(motion.running());
            assert!(!motion.start(&entity));
            let duration = motion.duration;
            motion.advance(&entity, duration / 2.);
            let halfway = entity.transform().borrow().position();
            let start = Transform::from_matrix(motion.initial_transform).position();
            let target = motion.target;
            for (actual, expected) in [
                (halfway.x, (start.x + target.x) / 2.),
                (halfway.y, (start.y + target.y) / 2.),
                (halfway.z, (start.z + target.z) / 2.),
            ] {
                assert!((actual - expected).abs() < 0.001);
            }
            entity.set_enabled(false);
            motion.advance(&entity, duration);
            let paused = entity.transform().borrow().position();
            assert_eq!(
                [paused.x, paused.y, paused.z],
                [halfway.x, halfway.y, halfway.z]
            );
            entity.set_enabled(true);
            motion.advance(&entity, duration / 2.);
            for _ in 0..30 {
                motion.advance(&entity, 0.1);
                if !motion.running() {
                    break;
                }
            }
            assert!(!motion.running());
            assert_eq!(
                entity.transform().borrow().matrix().floats(),
                motion.initial_transform.floats()
            );
            motion.cancel();
            motion.advance(&entity, 100.);
            assert!(!motion.running());
            found += 1;
            let mut unsupported = entry.clone();
            for property in &mut unsupported.properties {
                if let GobProperty::GobPropertyI32(p) = property {
                    if p.name == Fixed::AUTO_DISAPPEAR || p.name == Fixed::RESEARCH_NUM {
                        p.value = 1;
                    }
                }
            }
            assert!(
                ObjectMotion::from_entry(&unsupported, gob.header.object_types[index]).is_none()
            );
        }
    }
    assert_eq!(found, 10);
    // Q04/Q04CY/MO003 is the stored, clipped silent non-floating rollback with unlimited research.
    {
        let bytes = vfs
            .read_to_end("/gamedata/scenedata/Q04/Q04CY/GameObjs.gob")
            .unwrap();
        let gob = GobFile::read(&mut std::io::Cursor::new(bytes)).unwrap();
        let index = gob
            .entries
            .iter()
            .position(|e| e.name.to_string().unwrap() == "MO003")
            .unwrap();
        let entry = &gob.entries[index];
        let kind = gob.header.object_types[index];
        let mut motion = ObjectMotion::from_entry(entry, kind).unwrap().into_inner();
        assert!(motion.stored);
        assert!(
            !motion.render_ready,
            "CLIP=1 starts gated until mesh clip succeeds"
        );
        let entity = CoreEntity::create("MO003".into(), true);
        entity
            .transform()
            .borrow_mut()
            .set_matrix(motion.initial_transform);
        assert!(!motion.start(&entity));
        motion.render_ready = true;
        assert!(motion.start(&entity));
        let duration = motion.duration;
        motion.advance(&entity, 0.01);
        motion.advance(&entity, duration / 2.);
        let mid_snap = motion.snapshot(&entity);
        let mut restored = ObjectMotion::from_entry(entry, kind).unwrap().into_inner();
        let restored_entity = CoreEntity::create("MO003".into(), true);
        assert!(!restored.restore(&restored_entity, mid_snap.clone()));
        restored.render_ready = true;
        assert!(restored.restore(&restored_entity, mid_snap));
        assert_eq!(
            restored_entity.transform().borrow().matrix().floats(),
            entity.transform().borrow().matrix().floats()
        );
        restored.advance(&restored_entity, duration / 2.);
        for _ in 0..40 {
            restored.advance(&restored_entity, 0.1);
            if !restored.running() {
                break;
            }
        }
        assert!(!restored.running());
        assert_eq!(
            restored_entity.transform().borrow().matrix().floats(),
            restored.initial_transform.floats()
        );
        let mut finite_disappear = entry.clone();
        for property in &mut finite_disappear.properties {
            if let GobProperty::GobPropertyI32(p) = property {
                if p.name == Fixed::RESEARCH_NUM {
                    p.value = 1;
                }
            }
        }
        assert!(ObjectMotion::from_entry(&finite_disappear, kind).is_none());
    }
    // M14/3/ctrl_flat01 is handled by TraversalController, not ObjectMotion.
    {
        let bytes = vfs
            .read_to_end("/gamedata/scenedata/M14/3/GameObjs.gob")
            .unwrap();
        let gob = GobFile::read(&mut std::io::Cursor::new(bytes)).unwrap();
        let index = gob
            .entries
            .iter()
            .position(|e| e.name.to_string().unwrap() == "ctrl_flat01")
            .unwrap();
        assert!(
            ObjectMotion::from_entry(&gob.entries[index], gob.header.object_types[index]).is_none()
        );
    }
}

#[test]
fn motion_is_linear_does_not_restart_and_preserves_later_script_rotation() {
    let entity = CoreEntity::create("lift".into(), true);
    let mut motion = motion();
    assert!(motion.start(&entity));
    assert_eq!(motion.progress.remaining, 0);
    assert!(!motion.start(&entity));
    entity
        .transform()
        .borrow_mut()
        .rotate_axis_angle_local(&Vec3::UP, 0.3);
    let rotated = *entity.transform().borrow().matrix();
    motion.advance(&entity, 1.);
    let actual = entity.transform().borrow().position();
    assert_eq!([actual.x, actual.y, actual.z], [20., 30., 10.]);
    for row in 0..3 {
        for column in 0..3 {
            assert_eq!(
                entity.transform().borrow().matrix()[row][column],
                rotated[row][column]
            );
        }
    }
    entity.set_enabled(false);
    motion.advance(&entity, 1.);
    assert_eq!(motion.progress.elapsed, Some(1.));
    entity.set_enabled(true);
    for delta in [0., -1., f32::NAN, f32::INFINITY] {
        motion.advance(&entity, delta);
    }
    assert_eq!(motion.progress.elapsed, Some(1.));
    motion.advance(&entity, 100.);
    let actual = entity.transform().borrow().position();
    assert_eq!([actual.x, actual.y, actual.z], [10., 20., -30.]);
    assert_eq!(motion.progress.elapsed, Some(2.));
    assert!(!motion.start(&entity));
}

#[test]
fn stored_motion_resumes_at_saved_time_and_restores_completed_pose() {
    let entity = CoreEntity::create("lift".into(), true);
    let mut original = motion();
    assert!(original.start(&entity));
    original.advance(&entity, 0.5);
    let mut state = Pal4PersistentState::new(PAL4_APP_NAME.into());
    state.set_object_motion("m07\\6\\dy".into(), original.progress.clone());
    let state: Pal4PersistentState =
        serde_json::from_str(&serde_json::to_string(&state).unwrap()).unwrap();
    let mut restored = motion();
    restored.progress = state.object_motion("m07\\6\\dy").unwrap().clone();
    restored.apply_pose(&entity);
    assert_eq!(restored.progress.remaining, 0);
    restored.advance(&entity, 1.5);
    let actual = entity.transform().borrow().position();
    assert_eq!([actual.x, actual.y, actual.z], [10., 20., -30.]);
    let mut completed = motion();
    completed.progress = restored.progress.clone();
    completed.apply_pose(&entity);
    assert_eq!(
        entity.transform().borrow().matrix().floats(),
        Transform::from_matrix(restored.initial_transform)
            .set_position(&restored.target)
            .matrix()
            .floats()
    );
}

#[test]
#[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
fn original_motion_metadata_reset_sound_and_unsupported_platforms() {
    use common::store_ext::StoreExt2;
    use fileformats::{binrw::BinRead, pal4::gob::GobFile};
    let root = std::env::var("PAL4_ASSET_ROOT").unwrap();
    let vfs = packfs::init_virtual_fs(&root, None);
    for (scene_name, block, name, stored, sound) in [
        ("M07", "6", "dy", true, None),
        ("M07", "7", "ladder", false, None),
        ("M07", "1", "huaRongDoor01", true, Some("wc001")),
        ("M08", "2", "door01", true, Some("WJ069")),
    ] {
        let bytes = vfs
            .read_to_end(&format!(
                "/gamedata/scenedata/{scene_name}/{block}/GameObjs.gob"
            ))
            .unwrap();
        let gob = GobFile::read(&mut std::io::Cursor::new(bytes)).unwrap();
        let index = gob
            .entries
            .iter()
            .position(|entry| entry.name.to_string().unwrap() == name)
            .unwrap();
        let entry = &gob.entries[index];
        let parsed = ObjectMotion::from_entry(entry, gob.header.object_types[index]).unwrap();
        assert_eq!(parsed.borrow().stored, stored);
        assert_eq!(parsed.borrow().sound.as_deref(), sound);
        if let Some(sound) = sound {
            assert!(
                vfs.read_to_end(&format!("/gamedata/PALSound/{sound}.wav"))
                    .is_ok()
            );
            let mut unsupported = entry.clone();
            for property in &mut unsupported.parameters {
                if let GobProperty::GobPropertyObjectArray(array) = property {
                    for task in &mut array.0 {
                        for property in &mut task.properties {
                            if let GobProperty::GobPropertyI32(property) = property {
                                if property.name == Task::MOVE_SOUND_TIME {
                                    property.value = 1;
                                }
                            }
                        }
                    }
                }
            }
            assert!(ObjectMotion::from_entry(&unsupported, GobObjectType::MACHINE).is_none());
        }
        let entity = CoreEntity::create(name.into(), true);
        let component = Pal4ObjectComponent::create(
            entry.clone(),
            GobObjectType::MACHINE,
            Mat44::new_identity(),
        );
        entity.add_component(
            IPal4ObjectComponent::uuid(),
            component.query_interface::<IComponent>().unwrap(),
        );
        entity.add_tag(TAG_OBJECT);
        let pending = ScriptObjectMotion::new(&entity, 1., Vec3::new(10., 20., 30.)).unwrap();
        let replaced = pending.completed.clone();
        let component_impl = component.inner::<Pal4ObjectComponent>();
        *component_impl.script_motion.borrow_mut() = Some(pending);
        let replacement = ScriptObjectMotion::new(&entity, 2., Vec3::new(20., 30., 40.)).unwrap();
        let unloaded = replacement.completed.clone();
        *component_impl.script_motion.borrow_mut() = Some(replacement);
        assert!(replaced.get());
        assert!(!unloaded.get());
        component
            .query_interface::<IComponent>()
            .unwrap()
            .on_unloading();
        assert!(unloaded.get());
        let mut scene = Pal4Scene::new_empty();
        scene.scene.add_entity(entity.clone());
        let motion = component
            .inner::<Pal4ObjectComponent>()
            .motion
            .as_ref()
            .unwrap();
        let initial = motion.borrow().initial_transform;
        assert!(motion.borrow_mut().start(&entity));
        let duration = motion.borrow().duration;
        motion.borrow_mut().advance(&entity, duration / 2.);
        let halfway = entity.transform().borrow().position();
        let start = Transform::from_matrix(initial).position();
        let target = motion.borrow().target;
        assert!((halfway.y - (start.y + target.y) / 2.).abs() < 0.0001);
        let exhausted = motion.borrow().progress.remaining == 0;
        if !exhausted {
            assert!(scene.reset_object(name));
            motion.borrow_mut().advance(&entity, duration);
            assert_eq!(
                entity.transform().borrow().matrix().floats(),
                initial.floats()
            );
            assert!(motion.borrow_mut().start(&entity));
        }
        motion.borrow_mut().advance(&entity, duration);
        let actual = entity.transform().borrow().position();
        assert_eq!(
            [actual.x, actual.y, actual.z],
            [target.x, target.y, target.z]
        );
        if exhausted {
            assert!(scene.reset_object(name));
            assert!(!motion.borrow_mut().start(&entity));
            assert_eq!(
                entity.transform().borrow().matrix().floats(),
                initial.floats()
            );
        }
        let events = attach_test_sound(&mut motion.borrow_mut());
        component
            .query_interface::<IComponent>()
            .unwrap()
            .on_unloading();
        assert_eq!(*events.lock().unwrap(), ["stop"]);
    }
    for (scene, block, name) in [
        ("M14", "3", "ctrl_flat01"), // unsupported controller compound
        ("M17", "4", "rotate1"),     // different task program
    ] {
        let bytes = vfs
            .read_to_end(&format!("/gamedata/scenedata/{scene}/{block}/GameObjs.gob"))
            .unwrap();
        let gob = GobFile::read(&mut std::io::Cursor::new(bytes)).unwrap();
        let index = gob
            .entries
            .iter()
            .position(|entry| entry.name.to_string().unwrap() == name)
            .unwrap();
        assert!(
            ObjectMotion::from_entry(&gob.entries[index], gob.header.object_types[index]).is_none()
        );
    }
}

#[test]
#[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
fn original_linear_platforms_restore_tasks_and_tilted_poses_and_reach_their_targets() {
    use common::store_ext::StoreExt2;
    use fileformats::{binrw::BinRead, pal4::gob::GobFile};
    let vfs = packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
    for (block, name, stored, sound) in [
        ("1", "JPuzzleA01", true, Some("WE136")),
        ("1", "JPuzzleA03", true, None),
        ("1", "JPuzzleA05", true, None),
        ("1", "JPuzzleB04", true, Some("WE136")),
        ("1", "JPuzzleB05", true, Some("wc009")),
        ("1", "JPuzzleB06", true, Some("wc009")),
        ("1", "JPuzzleC05", false, None),
        ("1", "JPuzzleD_1", true, Some("WE136")),
        ("1", "JPuzzleD_2", true, None),
        ("1", "JPuzzleD_9", true, None),
        ("1", "JPuzzleE_5", false, Some("wc009")),
        ("1", "JPuzzleE_8", false, None),
        ("2", "JPuzzleF_1", true, None),
        ("2", "JPuzzleF_2", true, None),
        ("2", "JPuzzleF_5", true, Some("WE136")),
        ("2", "JPuzzleF_6", true, None),
        ("2", "JPuzzleG_2", false, None),
        ("2", "JPuzzleG_7", false, None),
        ("2", "JPuzzleH_1", true, None),
        ("2", "JPuzzleH_11", true, None),
        ("2", "JPuzzleH_3", true, None),
        ("2", "JPuzzleH_8", true, Some("WE136")),
        ("2", "JPuzzleI_13", false, None),
        ("2", "JPuzzleI_14", false, None),
        ("2", "JPuzzleI_9", false, None),
    ] {
        let bytes = vfs
            .read_to_end(&format!("/gamedata/scenedata/M15/{block}/GameObjs.gob"))
            .unwrap();
        let gob = GobFile::read(&mut std::io::Cursor::new(bytes)).unwrap();
        let entry = gob
            .entries
            .iter()
            .find(|e| e.name.to_string().unwrap() == name)
            .unwrap();
        let parsed = ObjectMotion::from_entry(entry, GobObjectType::FLOAT).unwrap();
        let mut original = parsed.borrow_mut();
        assert_eq!(original.stored, stored);
        assert_eq!(original.sound.as_deref(), sound);
        assert_eq!(original.progress.remaining, -1);
        if let Some(sound) = sound {
            assert!(
                vfs.read_to_end(&format!("/gamedata/PALSound/{sound}.wav"))
                    .is_ok()
            );
        }
        let entity = CoreEntity::create(name.into(), true);
        entity
            .transform()
            .borrow_mut()
            .set_matrix(original.initial_transform);
        assert!(original.start(&entity));
        let step = 0.125;
        let mut ticks = 0;
        while original.running() {
            let saved: MotionProgress =
                serde_json::from_str(&serde_json::to_string(&original.snapshot(&entity)).unwrap())
                    .unwrap();
            let restored = ObjectMotion::from_entry(entry, GobObjectType::FLOAT).unwrap();
            let mut restored = restored.borrow_mut();
            let reloaded = CoreEntity::create("reloaded".into(), true);
            assert!(restored.restore(&reloaded, saved));
            original.advance(&entity, step);
            restored.advance(&reloaded, step);
            assert_eq!(
                reloaded.transform().borrow().matrix().floats(),
                entity.transform().borrow().matrix().floats(),
                "{name} tick {ticks}"
            );
            assert_eq!(restored.sound_ready(), original.sound_ready());
            ticks += 1;
            assert!(ticks < 500);
        }
        let position = entity.transform().borrow().position();
        assert_eq!(
            [position.x, position.y, position.z],
            [original.target.x, original.target.y, original.target.z]
        );
        assert!(!original.sound_ready());
        assert!(entity.visible());
        assert!(entity.enabled());
        assert!(original.start(&entity));
    }
}

#[test]
#[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
fn original_platform_start_pose_defaults_only_absent_components_not_invalid_values() {
    use common::store_ext::StoreExt2;
    use fileformats::{
        binrw::BinRead,
        pal4::gob::{GobFile, GobPropertyF32, GobPropertyI32},
    };
    let vfs = packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
    let bytes = vfs
        .read_to_end("/gamedata/scenedata/M15/1/GameObjs.gob")
        .unwrap();
    let gob = GobFile::read(&mut std::io::Cursor::new(bytes)).unwrap();
    let mut entry = gob
        .entries
        .into_iter()
        .find(|entry| entry.name.to_string().unwrap() == "trans04")
        .unwrap();
    let fields = [
        Task::START_POS_X,
        Task::START_POS_Y,
        Task::START_POS_Z,
        Task::START_ROT_X,
        Task::START_ROT_Y,
        Task::START_ROT_Z,
    ];
    let list = entry
        .parameters
        .iter()
        .position(|property| property.name().starts_with(Machine::TASK_LIST_PREFIX))
        .unwrap();
    let GobProperty::GobPropertyObjectArray(array) = &mut entry.parameters[list] else {
        unreachable!();
    };
    array.0[0]
        .properties
        .retain(|property| !fields.contains(&property.name()));
    let motion = ObjectMotion::from_entry(&entry, GobObjectType::FLOAT).unwrap();
    assert_eq!(
        motion.borrow().initial_transform.floats(),
        Mat44::new_identity().floats()
    );
    for field in fields {
        for property in [
            GobProperty::GobPropertyF32(GobPropertyF32 {
                ty: 2,
                name: field.into(),
                value: f32::NAN,
            }),
            GobProperty::GobPropertyI32(GobPropertyI32 {
                ty: 1,
                name: field.into(),
                value: 0,
            }),
        ] {
            let mut invalid = entry.clone();
            let GobProperty::GobPropertyObjectArray(array) = &mut invalid.parameters[list] else {
                unreachable!();
            };
            array.0[0].properties.push(property);
            assert!(ObjectMotion::from_entry(&invalid, GobObjectType::FLOAT).is_none());
        }
    }
}

#[test]
#[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
fn original_stored_returns_restore_every_task_phase_and_captured_pose() {
    use common::store_ext::StoreExt2;
    use fileformats::{binrw::BinRead, pal4::gob::GobFile};
    let vfs = packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
    let gob = GobFile::read(&mut std::io::Cursor::new(
        vfs.read_to_end("/gamedata/scenedata/M14/3/GameObjs.gob")
            .unwrap(),
    ))
    .unwrap();
    for name in [
        "trans01", "trans03", "trans04", "trans05", "trans06", "trans07",
    ] {
        let entry = gob
            .entries
            .iter()
            .find(|e| e.name.to_string().unwrap() == name)
            .unwrap();
        let fresh = || {
            ObjectMotion::from_entry(entry, GobObjectType::FLOAT)
                .unwrap()
                .into_inner()
        };
        let mut original = fresh();
        assert!(original.stored);
        let entity = CoreEntity::create(name.into(), true);
        entity
            .transform()
            .borrow_mut()
            .set_matrix(original.initial_transform);
        let mut outbound = false;
        let mut returning = false;
        for _ in 0..180 {
            let mut state = Pal4PersistentState::new(PAL4_APP_NAME.into());
            state.set_object_motion(name.into(), original.snapshot(&entity));
            let saved: Pal4PersistentState =
                serde_json::from_str(&serde_json::to_string(&state).unwrap()).unwrap();
            let reloaded = CoreEntity::create("reloaded".into(), true);
            let mut restored = fresh();
            assert!(restored.restore(&reloaded, saved.object_motion(name).unwrap().clone()));
            assert_eq!(
                entity.transform().borrow().matrix().floats(),
                reloaded.transform().borrow().matrix().floats()
            );
            original.advance(&entity, 0.1);
            restored.advance(&reloaded, 0.1);
            assert_eq!(
                entity.transform().borrow().matrix().floats(),
                reloaded.transform().borrow().matrix().floats(),
                "{name}"
            );
            assert_eq!(
                serde_json::to_value(original.snapshot(&entity)).unwrap(),
                serde_json::to_value(restored.snapshot(&reloaded)).unwrap()
            );
            outbound |= matches!(
                original.rollback.as_ref().unwrap().phase,
                RollbackPhase::Outbound(_)
            ) && original.progress.elapsed == Some(original.duration);
            returning |= matches!(
                original.rollback.as_ref().unwrap().phase,
                RollbackPhase::Returning(_)
            );
        }
        assert!(outbound && returning && !original.running(), "{name}");
        for (actual, expected) in entity
            .transform()
            .borrow()
            .matrix()
            .floats()
            .iter()
            .flatten()
            .zip(original.initial_transform.floats().iter().flatten())
        {
            assert!((actual - expected).abs() < 0.0001);
        }
        original.cancel();
        let mut restored = fresh();
        assert!(restored.restore(&entity, original.snapshot(&entity)));
        restored.advance(&entity, 100.);
        assert!(!restored.running());
    }
}

#[test]
fn stored_return_rejects_invalid_capture_or_task_cursor_without_mutation() {
    let fresh = || {
        let mut motion = motion();
        motion.rollback = Some(RollbackProgram {
            waits: [0., 0., 0.],
            phase: RollbackPhase::Idle,
            repeat: false,
            automatic_pending: true,
            outbound_start: None,
            return_start: None,
            yaw: Some(RollbackYaw {
                target: 1.,
                reference: Vec3::new(0., 0.4, 0.),
                outbound_start: None,
                return_start: None,
            }),
        });
        motion
    };
    let entity = CoreEntity::create("original".into(), true);
    let mut original = fresh();
    for _ in 0..5 {
        original.advance(&entity, 0.1);
    }
    let valid = original.snapshot(&entity);
    for case in 0..5 {
        let mut saved = valid.clone();
        let rollback = saved.rollback.as_mut().unwrap();
        match case {
            0 => rollback.outbound_start = None,
            1 => rollback.outbound_rotation = Some(Vec3::new(f32::NAN, 0., 0.)),
            2 => rollback.automatic_pending = true,
            3 => {
                if let RollbackCursor::Outbound(tasks) = &mut rollback.phase {
                    tasks[0].phase = TaskPhase::Waiting;
                }
            }
            _ => {
                if let RollbackCursor::Outbound(tasks) = &mut rollback.phase {
                    tasks[1].elapsed = 100.;
                }
            }
        }
        let reloaded = CoreEntity::create("reloaded".into(), true);
        let before = *reloaded.transform().borrow().matrix();
        let mut restored = fresh();
        assert!(!restored.restore(&reloaded, saved));
        assert_eq!(
            reloaded.transform().borrow().matrix().floats(),
            before.floats()
        );
        assert!(!restored.running());
    }
}

#[test]
#[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
fn original_combined_platforms_reach_target_yaw_and_complete_repeatable_returns() {
    use common::store_ext::StoreExt2;
    use fileformats::{binrw::BinRead, pal4::gob::GobFile};
    let vfs = packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
    for (block, name) in [
        ("1", "trans06"),
        ("1", "trans10"),
        ("2", "trans01"),
        ("2", "trans02"),
        ("2", "trans03"),
        ("2", "trans04"),
        ("2", "trans07"),
        ("2", "trans11"),
        ("2", "trans12"),
        ("2", "trans17"),
        ("2", "trans18"),
        ("2", "trans21"),
    ] {
        let bytes = vfs
            .read_to_end(&format!("/gamedata/scenedata/M15/{block}/GameObjs.gob"))
            .unwrap();
        let gob = GobFile::read(&mut std::io::Cursor::new(bytes)).unwrap();
        let entry = gob
            .entries
            .iter()
            .find(|entry| entry.name.to_string().unwrap() == name)
            .unwrap();
        let motion = ObjectMotion::from_entry(entry, GobObjectType::FLOAT).unwrap();
        let mut motion = motion.borrow_mut();
        let entity = CoreEntity::create(name.into(), true);
        let component = Pal4ObjectComponent::create(
            entry.clone(),
            GobObjectType::FLOAT,
            motion.initial_transform,
        );
        entity.add_component(
            IPal4ObjectComponent::uuid(),
            component.query_interface::<IComponent>().unwrap(),
        );
        entity
            .transform()
            .borrow_mut()
            .set_matrix(motion.initial_transform);
        assert!(!motion.stored);
        for _ in 0..3 {
            let mut reached_target = false;
            for _ in 0..500 {
                motion.advance(&entity, 0.1);
                if matches!(
                    motion.rollback.as_ref().unwrap().phase,
                    RollbackPhase::Outbound(_)
                ) && motion.progress.elapsed == Some(motion.duration)
                {
                    let position = entity.transform().borrow().position();
                    assert_eq!(
                        [position.x, position.y, position.z],
                        [motion.target.x, motion.target.y, motion.target.z]
                    );
                    let target = motion
                        .rollback
                        .as_ref()
                        .unwrap()
                        .yaw
                        .as_ref()
                        .unwrap()
                        .target;
                    let actual = super::super::platforms::yaw(&entity);
                    assert!((actual.sin() - target.sin()).abs() < 0.0001);
                    assert!((actual.cos() - target.cos()).abs() < 0.0001);
                    let rotation = &motion
                        .rollback
                        .as_ref()
                        .unwrap()
                        .yaw
                        .as_ref()
                        .unwrap()
                        .reference;
                    let mut expected = Transform::new();
                    expected
                        .rotate_axis_angle_local(&Vec3::BACK, rotation.z)
                        .rotate_axis_angle_local(&Vec3::UP, target)
                        .rotate_axis_angle_local(&Vec3::EAST, rotation.x)
                        .set_position(&motion.target);
                    for (actual, expected) in entity
                        .transform()
                        .borrow()
                        .matrix()
                        .floats()
                        .iter()
                        .flatten()
                        .zip(expected.matrix().floats().iter().flatten())
                    {
                        assert!((actual - expected).abs() < 0.0001, "{name} target matrix");
                    }

                    reached_target = true;
                }
                if !motion.running() {
                    break;
                }
            }
            assert!(reached_target, "{name} did not reach its target");
            assert!(!motion.running());
            for (actual, expected) in entity
                .transform()
                .borrow()
                .matrix()
                .floats()
                .iter()
                .flatten()
                .zip(motion.initial_transform.floats().iter().flatten())
            {
                assert!((actual - expected).abs() < 0.0001, "{name}");
            }
            assert!(motion.start(&entity));
            assert!(!motion.start(&entity));
        }
    }
}

#[test]
#[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
fn original_auto_platform_can_restart_after_return_despite_authored_single_use_count() {
    use common::store_ext::StoreExt2;
    use fileformats::{binrw::BinRead, pal4::gob::GobFile};
    let vfs = packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
    for (scene, block, name) in [
        ("M17", "2", "trans01"),
        ("M15", "1", "trans02"),
        ("M15", "1", "trans03"),
        ("M15", "1", "trans04"),
    ] {
        let bytes = vfs
            .read_to_end(&format!("/gamedata/scenedata/{scene}/{block}/GameObjs.gob"))
            .unwrap();
        let gob = GobFile::read(&mut std::io::Cursor::new(bytes)).unwrap();
        let index = gob
            .entries
            .iter()
            .position(|entry| entry.name.to_string().unwrap() == name)
            .unwrap();
        let motion =
            ObjectMotion::from_entry(&gob.entries[index], gob.header.object_types[index]).unwrap();
        let mut motion = motion.borrow_mut();
        let entity = CoreEntity::create(name.into(), true);
        for _ in 0..3 {
            for _ in 0..300 {
                motion.advance(&entity, 0.1);
            }
            assert!(!motion.running());
            assert_eq!(
                entity.transform().borrow().matrix().floats(),
                motion.initial_transform.floats()
            );
            assert!(entity.visible());
            assert!(entity.enabled());
            assert!(motion.start(&entity));
            assert!(!motion.start(&entity));
        }
    }
}

#[test]
#[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
fn original_all_task_list_mechanisms_corpus_census() {
    use fileformats::{binrw::BinRead, pal4::gob::GobFile};
    use std::path::PathBuf;

    let root = PathBuf::from(std::env::var("PAL4_ASSET_ROOT").unwrap())
        .join("gamedata")
        .join("scenedata")
        .join("scenedata");
    let mut gob_files = Vec::new();
    for scene in std::fs::read_dir(&root).unwrap().flatten() {
        if !scene.path().is_dir() {
            continue;
        }
        for block in std::fs::read_dir(scene.path()).unwrap().flatten() {
            let gob_path = block.path().join("GameObjs.gob");
            if gob_path.is_file() {
                gob_files.push((
                    scene.file_name().to_string_lossy().into_owned(),
                    block.file_name().to_string_lossy().into_owned(),
                    gob_path,
                ));
            }
        }
    }
    gob_files.sort();

    let mut total = 0usize;
    let mut unadmitted = Vec::new();
    for (scene, block, path) in gob_files {
        let bytes = std::fs::read(&path).unwrap();
        let gob = GobFile::read(&mut std::io::Cursor::new(bytes)).unwrap();
        for (i, entry) in gob.entries.iter().enumerate() {
            let has_tasks = entry.parameters.iter().any(|p| {
                matches!(p, GobProperty::GobPropertyObjectArray(a) if !a.0.is_empty())
                    && p.name().starts_with(Machine::TASK_LIST_PREFIX)
            });
            if !has_tasks {
                continue;
            }
            total += 1;
            let kind = gob.header.object_types[i];
            let component = Pal4ObjectComponent::create(entry.clone(), kind, Mat44::new_identity());
            let inner = component.inner::<Pal4ObjectComponent>();
            let admitted = inner.rewards.is_some()
                || inner.continuous_rotation.is_some()
                || inner.motion.is_some()
                || inner.switch.is_some()
                || inner.links.is_some()
                || inner.timer.is_some()
                || inner.camera.is_some()
                || inner.quake.is_some()
                || inner.item_activation.is_some()
                || inner.traversal.is_some()
                || inner.platform_script.is_some()
                || inner.obstacle.is_some();
            if !admitted {
                unadmitted.push(format!(
                    "{scene}/{block}/{} (type={kind})",
                    entry.name.to_string().unwrap_or_default()
                ));
            }
        }
    }
    assert!(
        unadmitted.is_empty(),
        "unadmitted task-list GOB mechanisms ({}/{total}): {unadmitted:#?}",
        unadmitted.len()
    );
    assert!(total >= 440, "expected full PAL4 corpus, got {total}");
}
