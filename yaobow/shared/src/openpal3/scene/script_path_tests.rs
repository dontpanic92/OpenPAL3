use super::*;

#[test]
fn pal3a_role_path_uses_inclusive_kind51_height_bounds() {
    let mut blocker = super::super::mechanism_tests::node(0, 51, u16::MAX);
    blocker.position = Vec3::new(54., 100., 54.);
    let model = ScriptLoadedModel {
        kind: 2,
        bounds: Some(ScriptPathBox {
            transform: radiance::math::Mat44::new_identity(),
            size: Vec3::new(12., 20., 12.),
        }),
    };
    for (clearance, pass_state, expected) in [(3, false, false), (2, true, false), (3, true, true)]
    {
        blocker.w24 = if pass_state { 0x100 } else { 0 };
        let mut clearances = vec![3; 64];
        clearances[4 * 8 + 4] = clearance;
        let nav = ScriptInitialNavigation::new_with_global_switch(
            std::slice::from_ref(&blocker),
            &[Some(model.clone())],
            vec![ScriptInitialLayer {
                width: 8,
                height: 8,
                origin: (0., 0.),
                clearances,
            }],
            ("m10", "2"),
            GameType::PAL3A,
            None,
        )
        .unwrap()
        .to_mutable();
        assert_eq!(nav.grid(0).unwrap().object_at((4, 4)), Some(0));
        for (height, admitted) in [(89., true), (90., expected), (110., expected), (111., true)] {
            let path = nav.find_role_path(0, (4, 4), (7, 4), 3, height).unwrap();
            assert_eq!(
                path.is_some(),
                admitted,
                "{clearance}, {pass_state}, {height}"
            );
        }
    }
}

#[test]
fn role_path_requests_match_retail_with_blocked_and_actor_only_goals() {
    let direct = &[(0, 1), (1, 1), (2, 1), (3, 1), (4, 1), (5, 1)];
    let detour = &[(0, 1), (1, 1), (2, 1), (3, 0), (4, 1), (5, 1)];
    for (goal, middle, pal3, pal3a) in [
        (3, 3, &direct[..], &direct[..]),
        (2, 1, &detour[..], &detour[..5]),
        (2, 3, &direct[..], &direct[..2]),
        (1, 3, &direct[..5], &direct[..5]),
    ] {
        for (game, expected) in [(GameType::PAL3, pal3), (GameType::PAL3A, pal3a)] {
            let mut clearances = vec![3; 7 * 3];
            clearances[7 + 3] = middle;
            clearances[7 + 5] = goal;
            let nav = ScriptInitialNavigation::new_with_global_switch(
                &[],
                &[],
                vec![ScriptInitialLayer {
                    width: 7,
                    height: 3,
                    origin: (0., 0.),
                    clearances,
                }],
                ("m01", "1"),
                game,
                None,
            )
            .unwrap()
            .to_mutable();
            assert_eq!(
                nav.find_role_path(0, (0, 1), (5, 1), 3, 0.)
                    .unwrap()
                    .as_deref(),
                Some(expected),
                "{game:?}, goal clearance {goal}, ray clearance {middle}",
            );
        }
    }
}

#[test]
fn pal3a_selector_keeps_footprint_without_blocking_clear_terrain() {
    use crate::{GameType, openpal3::scene::mechanism_tests::node};

    let mut selector = node(1, 8, u16::MAX);
    selector.position = Vec3::new(54., 0., 54.);
    for (game, walkable) in [(GameType::PAL3, false), (GameType::PAL3A, true)] {
        let mut clearances = vec![2; 64];
        clearances[4 * 8 + 5] = 1;
        let nav = ScriptInitialNavigation::new_with_global_switch(
            std::slice::from_ref(&selector),
            &[Some(ScriptLoadedModel {
                kind: 2,
                bounds: Some(ScriptPathBox {
                    transform: radiance::math::Mat44::new_identity(),
                    size: Vec3::new(48., 12., 48.),
                }),
            })],
            vec![ScriptInitialLayer {
                width: 8,
                height: 8,
                origin: (0., 0.),
                clearances,
            }],
            ("m07", "1"),
            game,
            None,
        )
        .unwrap()
        .to_mutable();
        assert_eq!(nav.grid(0).unwrap().object_at((4, 4)), Some(0));
        assert_eq!(nav.grid(0).unwrap().object_at((5, 4)), Some(0));
        assert_eq!(
            nav.cell(0, 4, 4).unwrap().walkable,
            walkable,
            "{}",
            game.app_name()
        );
        assert!(!nav.cell(0, 5, 4).unwrap().walkable, "{}", game.app_name());
    }
}

#[test]
fn script_visibility_checks_endpoints_first_and_same_cell_twice() {
    let mut queries = vec![];
    assert!(!script_line_visible((0, 0), (2, 1), |position| {
        queries.push(position);
        Some(ScriptPathCell::from_object(
            if position == (2, 1) { 0 } else { 2 },
            None,
        ))
    }));
    assert_eq!(queries, [(0, 0), (2, 1)]);
    queries.clear();
    assert!(script_line_visible((0, 0), (0, 0), |position| {
        queries.push(position);
        Some(ScriptPathCell::from_object(2, None))
    }));
    assert_eq!(queries, [(0, 0), (0, 0)]);
}

#[test]
fn script_visibility_ties_are_directional_and_do_not_check_orthogonal_neighbors() {
    let cell = |position| {
        Some(ScriptPathCell::from_object(
            if position == (1, 0) { 0 } else { 2 },
            None,
        ))
    };
    assert!(script_line_visible((0, 0), (2, 1), cell));
    assert!(!script_line_visible((2, 1), (0, 0), cell));
    assert!(script_line_visible((0, 0), (1, 1), |position| {
        Some(ScriptPathCell::from_object(
            if matches!(position, (0, 1) | (1, 0)) {
                0
            } else {
                2
            },
            None,
        ))
    }));
}

#[test]
fn interaction_visibility_exempts_the_target_but_not_its_terrain() {
    let node = crate::openpal3::scene::mechanism_tests::node(91, 0, u16::MAX);
    let initial = ScriptInitialNavigation::new(
        &[node],
        &[Some(ScriptLoadedModel {
            kind: 0,
            bounds: None,
        })],
        vec![ScriptInitialLayer {
            width: 3,
            height: 1,
            origin: (0., 0.),
            clearances: vec![3; 3],
        }],
        ("x", "y"),
    )
    .unwrap();
    let mut nav = initial.to_mutable();
    nav.grids[0].write_rectangle(&mut [1, 0, 1, 0], 0);
    let visible = |nav: &ScriptMutableNavigation, target| {
        nav.interaction_line_visible(0, (0, 0), (2, 0), target)
    };
    let object = &mut nav.object_mut(0).unwrap().predicate;
    object.kind = 26;
    object.active = false;
    object.pass_state = false;
    assert!(visible(&nav, 0));
    assert!(!visible(&nav, 1));
    nav.sync_layer_clearances(0, &[3, 1, 3]);
    assert!(!visible(&nav, 0));
    let object = &mut nav.object_mut(0).unwrap().predicate;
    object.kind = 5;
    object.pass_state = true;
    assert!(visible(&nav, 1));
    assert!(!visible(&nav, 0));
}

#[test]
#[ignore = "requires PAL3_SCRIPT_VISIBILITY_ORACLE from original 4215b0/421020"]
fn script_visibility_matches_original_traces_and_occupancy_predicates() {
    use serde::Deserialize;
    #[derive(Deserialize)]
    struct Object {
        active: bool,
        kind: u8,
        pass_state: bool,
        substate: u32,
    }
    #[derive(Deserialize)]
    struct Case {
        start: [i32; 2],
        end: [i32; 2],
        width: i32,
        height: i32,
        clearances: Vec<u8>,
        occupied: Vec<[i32; 2]>,
        object: Option<Object>,
        visible: bool,
        queries: Vec<[i32; 2]>,
    }
    #[derive(Deserialize)]
    struct Oracle {
        cases: Vec<Case>,
    }
    let oracle: Oracle = serde_json::from_slice(
        &std::fs::read(std::env::var("PAL3_SCRIPT_VISIBILITY_ORACLE").unwrap()).unwrap(),
    )
    .unwrap();
    assert!(!oracle.cases.is_empty());
    for (index, case) in oracle.cases.into_iter().enumerate() {
        let object = case.object.map(|object| ScriptPathObject {
            active: object.active,
            kind: object.kind,
            pass_state: object.pass_state,
            substate: object.substate,
        });
        let mut queries = vec![];
        let visible = script_line_visible(
            (case.start[0], case.start[1]),
            (case.end[0], case.end[1]),
            |(x, z)| {
                queries.push([x, z]);
                if x < 0 || z < 0 || x >= case.width || z >= case.height {
                    return None;
                }
                Some(ScriptPathCell::from_object(
                    case.clearances[(z * case.width + x) as usize],
                    case.occupied.contains(&[x, z]).then_some(object).flatten(),
                ))
            },
        );
        assert_eq!(visible, case.visible, "visibility {index}");
        assert_eq!(queries, case.queries, "visibility query order {index}");
    }
}

fn native_initial_fixture(
    case: &serde_json::Value,
    scene: (&str, &str),
) -> (Vec<ScnNode>, ScriptInitialNavigation) {
    native_initial_fixture_with_global_switch(case, scene, None)
}

fn native_initial_fixture_with_global_switch(
    case: &serde_json::Value,
    scene: (&str, &str),
    global_switch_state: Option<bool>,
) -> (Vec<ScnNode>, ScriptInitialNavigation) {
    let rectangle = |v: &serde_json::Value| std::array::from_fn(|i| v[i].as_i64().unwrap() as i32);
    let mut nodes = vec![];
    let mut models = vec![];
    for input in case["nodes"].as_array().unwrap() {
        let mut node = crate::openpal3::scene::mechanism_tests::node(
            input["id"].as_u64().unwrap() as u16,
            input["kind"].as_u64().unwrap() as u16,
            u16::MAX,
        );
        node.name = input["name"].as_str().unwrap().into();
        node.active = input["active"].as_u64().unwrap() as u8;
        node.switch_state = input["switched"].as_u64().unwrap() as u8;
        node.nav_layer = input["layer"].as_u64().unwrap() as u16;
        node.w24 = input["flags"].as_u64().unwrap() as u16;
        node.ladder_nav_coord1.0 = input["substate"].as_u64().unwrap() as i32;
        node.ladder_nav_coord2.1 = input["parameter"].as_u64().unwrap() as i32;
        let [x1, z1, x2, z2] = rectangle(&input["authored"]);
        node.nav_trigger_coord_min = (x1, z1);
        node.nav_trigger_coord_max = (x2, z2);
        node.position = radiance::math::Vec3::new(
            input["position"][0].as_f64().unwrap() as f32,
            input["position"][1].as_f64().unwrap() as f32,
            input["position"][2].as_f64().unwrap() as f32,
        );
        node.rotation = input["yaw"].as_f64().unwrap() as f32;
        node.dw184 = vec![(input["pitch"].as_f64().unwrap() as f32).to_bits()];
        let kind = input["model_kind"].as_u64().unwrap() as u32;
        let mut transform = radiance::math::Mat44::new_zero();
        for row in 0..4 {
            for column in 0..4 {
                transform[row][column] =
                    f32::from_bits(input["matrix"][column * 4 + row].as_u64().unwrap() as u32);
            }
        }
        let size: [f32; 3] =
            std::array::from_fn(|i| f32::from_bits(input["size"][i].as_u64().unwrap() as u32));
        models.push(Some(ScriptLoadedModel {
            kind,
            bounds: (kind != 4).then_some(ScriptPathBox {
                transform,
                size: radiance::math::Vec3::new(size[0], size[1], size[2]),
            }),
        }));
        nodes.push(node);
    }
    let layers = case["layers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|layer| ScriptInitialLayer {
            width: 8,
            height: 8,
            origin: (
                layer["origin"][0].as_f64().unwrap() as f32,
                layer["origin"][1].as_f64().unwrap() as f32,
            ),
            clearances: layer["clearances"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_u64().unwrap() as u8)
                .collect(),
        })
        .collect();
    let snapshot = ScriptInitialNavigation::new_with_global_switch(
        &nodes,
        &models,
        layers,
        scene,
        crate::GameType::PAL3,
        global_switch_state,
    )
    .unwrap();
    (nodes, snapshot)
}

#[test]
#[ignore = "requires PAL3_SCRIPT_INITIAL_GRID_ORACLE from local original cached-model registration"]
fn initial_navigation_matches_original_cached_model_grids() {
    let native: serde_json::Value = serde_json::from_slice(
        &std::fs::read(std::env::var("PAL3_SCRIPT_INITIAL_GRID_ORACLE").unwrap()).unwrap(),
    )
    .unwrap();
    let rectangle = |v: &serde_json::Value| std::array::from_fn(|i| v[i].as_i64().unwrap() as i32);
    for case in native["cases"].as_array().unwrap() {
        let (nodes, snapshot) = native_initial_fixture(case, ("fixture", "x"));
        for (slot, node) in nodes.iter().enumerate() {
            if node.nav_layer as u8 >= 2 {
                assert!(snapshot.object(slot).is_none());
                assert_eq!(case["final"][slot]["slot"], 255);
                continue;
            }
            let object = snapshot.object(slot).unwrap();
            assert_eq!(
                object.predicate.pass_state,
                case["final"][slot]["pass_state"] == true
            );
            assert_eq!(case["final"][slot]["slot"], slot);
            assert_eq!(
                serde_json::json!(
                    object
                        .trigger_rectangle
                        .unwrap_or_else(|| rectangle(&case["nodes"][slot]["authored"]))
                ),
                case["final"][slot]["authored"]
            );
            assert_eq!(
                serde_json::json!(
                    object
                        .footprint
                        .as_ref()
                        .map(|f| f.bounds)
                        .unwrap_or([0; 4])
                ),
                case["final"][slot]["footprint"]
            );
        }
        for layer in 0..2 {
            for z in 0..8 {
                for x in 0..8 {
                    let index = (z * 8 + x) as usize;
                    assert_eq!(
                        snapshot.grids[layer].object_at((x, z)).unwrap_or(255),
                        case["grids"][layer][index].as_u64().unwrap() as u8
                    );
                    let cell = snapshot.cell(layer, x, z).unwrap();
                    assert_eq!(cell.walkable, case["walkable"][layer][index] == true);
                    assert_eq!(
                        cell.clearance,
                        case["layers"][layer]["clearances"][index].as_u64().unwrap() as u8
                    );
                }
            }
        }
    }
}

#[test]
#[ignore = "requires PAL3_SCRIPT_OBJECT_GRID_ORACLE from local original queued footprint histories"]
fn queued_navigation_matches_original_shaped_grid_histories() {
    use super::super::{ScriptObjectQueue, ScriptObjectTask};
    use radiance::math::Vec3;

    let native: serde_json::Value = serde_json::from_slice(
        &std::fs::read(std::env::var("PAL3_SCRIPT_OBJECT_GRID_ORACLE").unwrap()).unwrap(),
    )
    .unwrap();
    for (case_index, case) in native["cases"].as_array().unwrap().iter().enumerate() {
        let scene = (
            case["scene"][0].as_str().unwrap(),
            case["scene"][1].as_str().unwrap(),
        );
        let (nodes, initial) = native_initial_fixture(&case["initial"], scene);
        let mut mutable = initial.to_mutable();
        let slot = case["slot"].as_u64().unwrap() as usize;
        let node = &nodes[slot];
        let layer = node.nav_layer as u8 as usize;
        if case["overlay"] == true {
            mutable
                .grid_mut(layer)
                .unwrap()
                .write_rectangle(&mut [0, 0, 7, 7], 1);
        }
        let mut queue = ScriptObjectQueue::default();
        let float = |value: &serde_json::Value| f32::from_bits(value.as_u64().unwrap() as u32);
        for input in case["tasks"].as_array().unwrap() {
            let value = input["value"].as_u64().unwrap() as u32;
            queue
                .push(match input["kind"].as_u64().unwrap() {
                    9 => ScriptObjectTask::Footprint(value),
                    10 => ScriptObjectTask::PassState(value),
                    17 => ScriptObjectTask::Activity(value),
                    20 => ScriptObjectTask::Wait {
                        duration: float(&input["duration"]),
                        elapsed: float(&input["elapsed"]),
                    },
                    kind => panic!("Unverified object task {kind}"),
                })
                .unwrap();
        }
        let mut position = node.position;
        let mut yaw = node.rotation;
        let mut roll = 0.;
        for (frame_index, frame) in case["frames"].as_array().unwrap().iter().enumerate() {
            if !frame["pose"].is_null() {
                let pose = &frame["pose"];
                position = Vec3::new(
                    float(&pose["position"][0]),
                    float(&pose["position"][1]),
                    float(&pose["position"][2]),
                );
                yaw = float(&pose["yaw"]);
                roll = float(&pose["roll"]);
            }
            let mut apply =
                |event| mutable.apply_object_event_at_pose(slot, node, position, yaw, roll, event);
            if frame["delta"].is_null() {
                queue.drain(&mut apply).unwrap();
            } else {
                queue
                    .advance_wait(float(&frame["delta"]), &mut apply)
                    .unwrap();
            }
            let object = mutable.object(slot).unwrap();
            assert_eq!(
                frame["active"].as_u64().unwrap() != 0,
                object.predicate.active
            );
            assert_eq!(
                frame["pass_state"].as_u64().unwrap() != 0,
                object.predicate.pass_state
            );
            assert_eq!(
                frame["bounds"],
                serde_json::json!(
                    object
                        .footprint
                        .as_ref()
                        .map(|f| f.bounds)
                        .unwrap_or([0; 4])
                ),
                "case {case_index}, frame {frame_index}, bounds"
            );
            for layer in 0..2 {
                for z in 0..8 {
                    for x in 0..8 {
                        let index = (z * 8 + x) as usize;
                        let owner = mutable.grid(layer).unwrap().object_at((x, z));
                        assert_eq!(
                            frame["grids"][layer][index],
                            owner.unwrap_or(255),
                            "case {case_index}, frame {frame_index}, layer {layer}, ({x},{z})"
                        );
                        let cell = mutable.cell(layer, x, z).unwrap();
                        assert_eq!(
                            frame["walkable"][layer][index], cell.walkable,
                            "case {case_index}, frame {frame_index}, layer {layer}, ({x},{z}) passability"
                        );
                    }
                }
            }
        }
    }
}

#[test]
#[ignore = "requires PAL3_SCRIPT_OBJECT_RESTORE_POSITION_ORACLE from original type33 restoration"]
fn position_only_restoration_preserves_original_grids_and_predicates() {
    let native: serde_json::Value = serde_json::from_slice(
        &std::fs::read(std::env::var("PAL3_SCRIPT_OBJECT_RESTORE_POSITION_ORACLE").unwrap())
            .unwrap(),
    )
    .unwrap();
    for (case_index, case) in native["cases"].as_array().unwrap().iter().enumerate() {
        let (nodes, initial) = native_initial_fixture(&case["initial"], ("fixture", "x"));
        let slot = case["slot"].as_u64().unwrap() as usize;
        let bytes: Vec<u8> = case["source"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_u64().unwrap() as u8)
            .collect();
        let restored = crate::openpal3::loaders::scn_loader::read_script_node_fixture(&bytes);
        let plan = ScriptPathPositionRestoration::new(&nodes[slot], &restored).unwrap();
        assert!(case["footprints"].as_array().unwrap().is_empty());
        assert_eq!(
            case["position"],
            serde_json::json!([
                plan.position.x.to_bits(),
                plan.position.y.to_bits(),
                plan.position.z.to_bits()
            ])
        );
        let mut mutable = initial.to_mutable();
        mutable.apply_position_restoration(slot, &plan).unwrap();
        let pos_bits = |v: Vec3| [v.x.to_bits(), v.y.to_bits(), v.z.to_bits()];
        assert_eq!(
            pos_bits(mutable.object(slot).unwrap().position),
            pos_bits(plan.position)
        );
        for layer in 0..2 {
            for z in 0..8 {
                for x in 0..8 {
                    let index = (z * 8 + x) as usize;
                    let owner = mutable.grid(layer).unwrap().object_at((x, z));
                    assert_eq!(case["grids"][layer][index], owner.unwrap_or(255));
                    let cell = mutable.cell(layer, x, z).unwrap();
                    assert_eq!(
                        case["walkable"][layer][index], cell.walkable,
                        "case {case_index}, layer {layer}, ({x},{z})"
                    );
                }
            }
        }
    }
}

#[test]
#[ignore = "requires PAL3_SCRIPT_OBJECT_RESTORE_ORACLE from local original object restoration"]
fn restored_navigation_matches_original_shaped_grids() {
    let native: serde_json::Value = serde_json::from_slice(
        &std::fs::read(std::env::var("PAL3_SCRIPT_OBJECT_RESTORE_ORACLE").unwrap()).unwrap(),
    )
    .unwrap();
    let position_bits = |v: Vec3| [v.x.to_bits(), v.y.to_bits(), v.z.to_bits()];
    for (case_index, case) in native["cases"].as_array().unwrap().iter().enumerate() {
        let scene = ("fixture", "x");
        let (nodes, initial) = native_initial_fixture(&case["initial"], scene);
        let slot = case["slot"].as_u64().unwrap() as usize;
        let bytes: Vec<u8> = case["source"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_u64().unwrap() as u8)
            .collect();
        let restored = crate::openpal3::loaders::scn_loader::read_script_node_fixture(&bytes);
        let plan = ScriptPathRestoration::new(
            &nodes[slot],
            &restored,
            nodes[slot].position,
            case["state"][0x1c].as_u64().unwrap() as u8,
        )
        .unwrap();
        let mut mutable = initial.to_mutable();
        mutable.apply_restoration(slot, &restored, &plan).unwrap();
        assert_eq!(
            case["position"],
            serde_json::json!(position_bits(mutable.object(slot).unwrap().position))
        );
        assert_eq!(case["yaw"], mutable.object(slot).unwrap().yaw.to_bits());
        let ScriptInitialNavigation {
            mut grids,
            clearances,
            mut objects,
            ..
        } = initial;
        objects[slot].as_mut().unwrap().predicate = plan.object;
        let layer = restored.nav_layer as u8 as usize;
        let origin = &case["initial"]["layers"][layer]["origin"];
        let origin = (
            origin[0].as_f64().unwrap() as f32,
            origin[1].as_f64().unwrap() as f32,
        );
        for (step, pose) in [plan.erase, plan.publish].into_iter().enumerate() {
            let expected = &case["footprints"][step];
            assert_eq!(
                expected["position"],
                serde_json::json!(position_bits(pose.position))
            );
            assert_eq!(expected["yaw"], pose.yaw.to_bits());
            assert_eq!(expected["remove"], u8::from(step == 0));
            let object = objects[slot].as_mut().unwrap();
            let mut footprint = object
                .model_box
                .as_ref()
                .unwrap()
                .at_pose(&restored, pose.position, pose.yaw, 0.)
                .unwrap()
                .footprint(&restored, object.model_kind, origin, 12., scene)
                .unwrap()
                .unwrap();
            footprint
                .publish(&mut grids[layer], if step == 0 { 255 } else { slot as u8 })
                .unwrap();
            assert_eq!(expected["bounds"], serde_json::json!(footprint.bounds));
            for layer in 0..2 {
                for z in 0..8 {
                    for x in 0..8 {
                        assert_eq!(
                            expected["grids"][layer][(z * 8 + x) as usize],
                            grids[layer].object_at((x, z)).unwrap_or(255),
                            "case {case_index}, step {step}, layer {layer}, ({x},{z})"
                        );
                    }
                }
            }
        }
        assert_eq!(
            case["position"],
            serde_json::json!(position_bits(plan.final_position))
        );
        assert_eq!(case["yaw"], plan.publish.yaw.to_bits());
        for layer in 0..2 {
            for z in 0..8 {
                for x in 0..8 {
                    let index = (z * 8 + x) as usize;
                    let owner = grids[layer].object_at((x, z));
                    assert_eq!(case["grids"][layer][index], owner.unwrap_or(255));
                    assert_eq!(
                        mutable.grid(layer).unwrap().object_at((x, z)),
                        owner,
                        "mutable grid mismatch case {case_index}, layer {layer}, ({x},{z})"
                    );
                    let cell = ScriptPathCell::from_object(
                        clearances[layer][index],
                        owner.map(|slot| objects[slot as usize].as_ref().unwrap().predicate),
                    );
                    assert_eq!(
                        case["walkable"][layer][index], cell.walkable,
                        "case {case_index}, layer {layer}, ({x},{z}) passability"
                    );
                    assert_eq!(
                        mutable.cell(layer, x, z).unwrap().walkable,
                        cell.walkable,
                        "mutable walkable mismatch case {case_index}, layer {layer}, ({x},{z})"
                    );
                }
            }
        }
    }
}

#[test]
fn restoration_keeps_single_waypoint_and_post_publication_position_separate() {
    let initial = crate::openpal3::scene::mechanism_tests::node(91, 5, u16::MAX);
    let mut restored = initial.clone();
    restored.active = 0;
    restored.w24 = 0xa5;
    restored.position = Vec3::new(60., 17., -12.);
    restored.d84 = 1;
    restored.b88 = [-24f32, 13., 48.]
        .into_iter()
        .flat_map(f32::to_le_bytes)
        .collect();
    assert!(restored.path_waypoints.is_empty());
    restored.dw184 = vec![0; 6];
    restored.dw184[5] = 1;
    let plan = ScriptPathRestoration::new(&initial, &restored, initial.position, 3).unwrap();
    assert!(!plan.object.active);
    assert!(!plan.object.pass_state);
    assert_eq!(plan.publish.position.x, -24.);
    assert_eq!(plan.final_position.x, 60.);
    restored.ladder_nav_coord1.0 = 1;
    let plan = ScriptPathRestoration::new(&initial, &restored, initial.position, 3).unwrap();
    assert_eq!(plan.publish.position.x, 60.);

    let mut initial = initial;
    initial.node_type = 7;
    initial.rotation = 15.;
    restored.node_type = 7;
    restored.rotation = -31.;
    let current = Vec3::new(12., 3., 24.);
    let plan = ScriptPathRestoration::new(&initial, &restored, current, 0).unwrap();
    assert_eq!(plan.erase.yaw, 15.);
    assert_eq!(plan.publish.yaw, -31.);
    assert_eq!(plan.publish.position.x, 12.);
    assert_eq!(plan.final_position.x, 60.);
}

#[test]
fn restoration_type34_uses_saved_pose_without_path_or_initial_yaw() {
    let mut initial = crate::openpal3::scene::mechanism_tests::node(91, 34, u16::MAX);
    initial.rotation = f32::NAN;
    let mut restored = initial.clone();
    restored.position = Vec3::new(60., 17., -12.);
    restored.rotation = -31.;
    restored.d84 = 0;
    restored.b88.clear();
    restored.active = 0;
    restored.w24 = 0xffa5;
    let current = Vec3::new(12., 3., 24.);
    for work in [0, 3, 255] {
        let plan = ScriptPathRestoration::new(&initial, &restored, current, work).unwrap();
        assert_eq!(plan.erase.position.x, 12.);
        assert_eq!(plan.erase.position.y, 3.);
        assert_eq!(plan.erase.yaw, -31.);
        assert_eq!(plan.publish.position.x, 60.);
        assert_eq!(plan.final_position.y, 17.);
        assert!(!plan.object.active);
        assert!(plan.object.pass_state);
    }
    restored.position.z = f32::NAN;
    assert!(ScriptPathRestoration::new(&initial, &restored, current, 0).is_err());
}

#[test]
fn position_only_restoration_ignores_unused_pose_and_rejects_unverified_identity() {
    let mut initial = crate::openpal3::scene::mechanism_tests::node(91, 33, u16::MAX);
    initial.position.x = f32::NAN;
    initial.rotation = f32::NAN;
    let mut restored = initial.clone();
    restored.position = Vec3::new(60., 17., -12.);
    restored.active = 0;
    restored.w24 = 0xffa5;
    restored.d84 = 0;
    restored.b88.clear();
    let plan = ScriptPathPositionRestoration::new(&initial, &restored).unwrap();
    assert_eq!(plan.position.x, 60.);
    assert!(!plan.object.active);
    assert!(plan.object.pass_state);
    restored.node_type = 34;
    assert!(ScriptPathPositionRestoration::new(&initial, &restored).is_err());
    restored.node_type = 33;
    restored.nav_layer ^= 1;
    assert!(ScriptPathPositionRestoration::new(&initial, &restored).is_ok());
    restored.nav_layer = initial.nav_layer;
    restored.position.z = f32::NAN;
    assert!(ScriptPathPositionRestoration::new(&initial, &restored).is_err());
}

#[test]
fn restoration_rejects_unverified_kinds_layers_and_endpoints() {
    let initial = crate::openpal3::scene::mechanism_tests::node(91, 5, u16::MAX);
    let mut restored = initial.clone();
    for count in [0, 17] {
        restored.d84 = count;
        assert!(ScriptPathRestoration::new(&initial, &restored, initial.position, 3).is_err());
    }
    restored.d84 = 1;
    restored.b88.clear();
    assert!(ScriptPathRestoration::new(&initial, &restored, initial.position, 3).is_err());
    restored.nav_layer = initial.nav_layer ^ 1;
    assert!(ScriptPathRestoration::new(&initial, &restored, initial.position, 0).is_err());
    restored.nav_layer = initial.nav_layer;
    restored.node_type = 37;
    assert!(ScriptPathRestoration::new(&initial, &restored, initial.position, 0).is_err());
    restored.node_type = 5;
    restored.rotation = f32::NAN;
    assert!(ScriptPathRestoration::new(&initial, &restored, initial.position, 0).is_err());
}

#[test]
#[ignore = "requires PAL3_SCRIPT_OBJECT_RESTORE_LAYER_ORACLE from local original type40 restore"]
fn restoration_layer_matches_original_shaped_grids() {
    let native: serde_json::Value = serde_json::from_slice(
        &std::fs::read(std::env::var("PAL3_SCRIPT_OBJECT_RESTORE_LAYER_ORACLE").unwrap()).unwrap(),
    )
    .unwrap();
    let float = |v: &serde_json::Value| f32::from_bits(v.as_u64().unwrap() as u32);
    let position_bits = |v: Vec3| [v.x.to_bits(), v.y.to_bits(), v.z.to_bits()];
    for (case_index, case) in native["cases"].as_array().unwrap().iter().enumerate() {
        let scene = ("fixture", "x");
        let (nodes, mut state) = native_initial_fixture(&case["initial"], scene);
        let slot = case["slot"].as_u64().unwrap() as usize;
        let mut current = nodes[slot].clone();
        current.w24 = current.w24 & 0xff00 | u16::from(current.script_flags());
        let coords: [(i32, i32); 2] = std::array::from_fn(|layer| {
            (
                case["coords"][layer][0].as_i64().unwrap() as i32,
                case["coords"][layer][1].as_i64().unwrap() as i32,
            )
        });
        current.ladder_nav_coord1 = coords[0];
        current.ladder_nav_coord2 = coords[1];
        let bytes: Vec<u8> = case["source"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_u64().unwrap() as u8)
            .collect();
        let restored = crate::openpal3::loaders::scn_loader::read_script_node_fixture(&bytes);
        let destination = restored.nav_layer as u8 as usize;
        let (x, z) = coords[destination];
        let owner = case["sample_owner"].as_u64().unwrap() as u8;
        state.grids[destination].write_rectangle(&mut [x, z, x, z], owner);
        let model = state.objects[slot]
            .as_ref()
            .unwrap()
            .model_box
            .clone()
            .unwrap();
        let model_kind = state.objects[slot].as_ref().unwrap().model_kind;
        let mut samples = 0;
        let plan = ScriptPathLayerRestoration::new(
            &current,
            &restored,
            ScriptPathRestorePose {
                position: current.position,
                yaw: current.rotation,
            },
            model.size.y,
            |layer, coord| {
                samples += 1;
                assert_eq!((layer, coord), (destination, coords[destination]));
                let height = if owner == 5 {
                    nodes[5].position.y
                } else {
                    float(&case["raw_height"])
                };
                assert_eq!(case["sampled_height"], height.to_bits());
                assert_eq!(case["box_height"], model.size.y.to_bits());
                Ok(height)
            },
        )
        .unwrap();
        let mut mutable = state.to_mutable();
        mutable
            .apply_layer_restoration(slot, &current, &plan)
            .unwrap();
        assert_eq!(
            case["position"],
            serde_json::json!(position_bits(mutable.object(slot).unwrap().position))
        );
        let frames = case["footprints"].as_array().unwrap();
        if let Some(transfer) = &plan.transfer {
            assert_eq!(samples, 1);
            assert_eq!(frames.len(), 2);
            assert_eq!(case["source_layer"], transfer.source_layer);
            assert_eq!(case["target_layer"], transfer.destination_layer);
            for (step, (layer, pose, value)) in [
                (transfer.source_layer, transfer.erase, 255),
                (transfer.destination_layer, transfer.publish, slot as u8),
            ]
            .into_iter()
            .enumerate()
            {
                let expected = &frames[step];
                assert_eq!(expected["before_copy"], true);
                assert_eq!(expected["layer"], layer);
                assert_eq!(
                    expected["position"],
                    serde_json::json!(position_bits(pose.position))
                );
                assert_eq!(expected["yaw"], pose.yaw.to_bits());
                assert_eq!(expected["pitch"], current.pitch().to_bits());
                assert_eq!(
                    expected["flags"],
                    serde_json::json!([current.w24 as u8, (current.w24 >> 8) as u8])
                );
                let origin = &case["initial"]["layers"][layer]["origin"];
                let mut footprint = model
                    .at_pose(&current, pose.position, pose.yaw, 0.)
                    .unwrap()
                    .footprint(
                        &current,
                        model_kind,
                        (
                            origin[0].as_f64().unwrap() as f32,
                            origin[1].as_f64().unwrap() as f32,
                        ),
                        12.,
                        scene,
                    )
                    .unwrap()
                    .unwrap();
                footprint.publish(&mut state.grids[layer], value).unwrap();
                assert_eq!(expected["bounds"], serde_json::json!(footprint.bounds));
                state.objects[slot].as_mut().unwrap().footprint = Some(footprint);
                for layer in 0..2 {
                    for z in 0..8 {
                        for x in 0..8 {
                            assert_eq!(
                                expected["grids"][layer][(z * 8 + x) as usize],
                                state.grids[layer].object_at((x, z)).unwrap_or(255),
                                "case {case_index}, step {step}, layer {layer}, ({x},{z})"
                            );
                        }
                    }
                }
            }
        } else {
            assert_eq!(samples, 0);
            assert!(frames.is_empty());
        }
        state.objects[slot].as_mut().unwrap().predicate = plan.object;
        assert_eq!(
            case["position"],
            serde_json::json!(position_bits(plan.final_position))
        );
        assert_eq!(case["yaw"], restored.rotation.to_bits());
        assert_eq!(
            case["bounds"],
            serde_json::json!(
                state.objects[slot]
                    .as_ref()
                    .unwrap()
                    .footprint
                    .as_ref()
                    .unwrap()
                    .bounds
            )
        );
        for layer in 0..2 {
            for z in 0..8 {
                for x in 0..8 {
                    let index = (z * 8 + x) as usize;
                    assert_eq!(
                        case["grids"][layer][index],
                        state.grids[layer].object_at((x, z)).unwrap_or(255)
                    );
                    assert_eq!(
                        case["walkable"][layer][index],
                        state.cell(layer, x, z).unwrap().walkable,
                        "case {case_index}, layer {layer}, ({x},{z}) passability"
                    );
                }
            }
        }
    }
}

#[test]
fn restoration_layer_uses_pre_copy_coords_pose_and_separate_final_position() {
    let mut current = crate::openpal3::scene::mechanism_tests::node(91, 40, u16::MAX);
    current.nav_layer = 0x7f00;
    current.ladder_nav_coord2 = (5, 4);
    let mut restored = current.clone();
    restored.nav_layer = 0x2301;
    restored.ladder_nav_coord2 = (1, 2);
    restored.position = Vec3::new(60., 17., -12.);
    restored.rotation = -31.;
    restored.active = 0;
    restored.w24 = 0xa5;
    restored.dw184 = vec![0; 6];
    let pose = ScriptPathRestorePose {
        position: Vec3::new(12., 10., 24.),
        yaw: 37.,
    };
    let mut samples = 0;
    let plan = ScriptPathLayerRestoration::new(&current, &restored, pose, 30., |layer, coord| {
        samples += 1;
        assert_eq!((layer, coord), (1, (5, 4)));
        Ok(100.125)
    })
    .unwrap();
    assert_eq!(samples, 1);
    let transfer = plan.transfer.unwrap();
    assert_eq!(transfer.publish.position.x, 12.);
    assert_eq!(transfer.publish.position.y, 130.125);
    assert_eq!(transfer.publish.position.z, 24.);
    assert_eq!(transfer.publish.yaw, 37.);
    assert_eq!(plan.final_position.y, 130.125);
    assert!(!plan.object.active);
    assert!(!plan.object.pass_state);
    restored.dw184[5] = 1;
    let plan = ScriptPathLayerRestoration::new(&current, &restored, pose, 30., |_, _| Ok(100.125))
        .unwrap();
    assert_eq!(plan.transfer.unwrap().publish.position.y, 130.125);
    assert_eq!(plan.final_position.y, 17.);
}

#[test]
fn restoration_layer_skips_unchanged_layers_and_rejects_invalid_inputs() {
    let current = crate::openpal3::scene::mechanism_tests::node(91, 40, u16::MAX);
    let mut restored = current.clone();
    restored.dw184 = vec![0; 6];
    restored.nav_layer = (current.nav_layer & 255) | 0x2300;
    restored.position.x = 60.;
    let pose = ScriptPathRestorePose {
        position: current.position,
        yaw: current.rotation,
    };
    let plan = ScriptPathLayerRestoration::new(&current, &restored, pose, f32::NAN, |_, _| {
        panic!("unchanged layer must not sample height")
    })
    .unwrap();
    assert!(plan.transfer.is_none());
    assert_eq!(plan.final_position.x, current.position.x);
    restored.nav_layer = 2;
    assert!(
        ScriptPathLayerRestoration::new(&current, &restored, pose, 30., |_, _| Ok(0.)).is_err()
    );
    restored.nav_layer = current.nav_layer ^ 1;
    assert!(
        ScriptPathLayerRestoration::new(&current, &restored, pose, f32::NAN, |_, _| Ok(0.))
            .is_err()
    );
    assert!(
        ScriptPathLayerRestoration::new(&current, &restored, pose, 30., |_, _| Ok(f32::INFINITY))
            .is_err()
    );
    assert!(
        ScriptPathLayerRestoration::new(&current, &restored, pose, 30., |_, _| bail!(
            "height owner unbound"
        ))
        .is_err()
    );
    restored.dw184[5] = 1;
    restored.position.x = f32::NAN;
    assert!(
        ScriptPathLayerRestoration::new(&current, &restored, pose, 30., |_, _| Ok(0.)).is_err()
    );
    restored.node_type = 37;
    assert!(
        ScriptPathLayerRestoration::new(&current, &restored, pose, 30., |_, _| Ok(0.)).is_err()
    );
}

#[test]
#[ignore = "requires PAL3_SCRIPT_OBJECT_RESTORE_SWITCH_ORACLE and PAL3_SCRIPT_OBJECT_SWITCH_LINKS_ORACLE"]
fn restoration_switch_matches_original_grids_and_saved_link_order() {
    use super::super::{ScriptSwitchNavigation, ScriptSwitchObject};
    let position_bits = |v: Vec3| [v.x.to_bits(), v.y.to_bits(), v.z.to_bits()];
    for variable in [
        "PAL3_SCRIPT_OBJECT_RESTORE_SWITCH_ORACLE",
        "PAL3_SCRIPT_OBJECT_SWITCH_LINKS_ORACLE",
    ] {
        let native: serde_json::Value =
            serde_json::from_slice(&std::fs::read(std::env::var(variable).unwrap()).unwrap())
                .unwrap();
        for (case_index, case) in native["cases"].as_array().unwrap().iter().enumerate() {
            let scene = ("fixture", "x");
            let (mut nodes, mut state) = native_initial_fixture(&case["initial"], scene);
            for node in &mut nodes {
                node.w24 = node.w24 & 0xff00 | u16::from(node.script_flags());
            }
            let bytes: Vec<u8> = case["source"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_u64().unwrap() as u8)
                .collect();
            let restored = crate::openpal3::loaders::scn_loader::read_script_node_fixture(&bytes);
            let standalone = case["action"] == "sync";
            let work = if standalone {
                case["work"].as_u64().unwrap() as u8
            } else {
                case["state"][0x1c].as_u64().unwrap() as u8
            };
            let parent = ScriptSwitchObject {
                node: if standalone { &restored } else { &nodes[22] },
                source_ordinal: 22,
                parent_layer: nodes[22].nav_layer as u8 as usize,
                pose: ScriptPathRestorePose {
                    position: nodes[22].position,
                    yaw: restored.rotation,
                },
            };
            let linked = nodes
                .iter()
                .enumerate()
                .find(|(_, n)| n.index == restored.ladder_nav_coord2.0 as u16)
                .map(|(slot, node)| ScriptSwitchObject {
                    node,
                    source_ordinal: slot as u8,
                    parent_layer: node.nav_layer as u8 as usize,
                    pose: ScriptPathRestorePose {
                        position: node.position,
                        yaw: node.rotation,
                    },
                });
            let rider = case.get("rider").is_some_and(|v| !v.is_null());
            let mut queries = 0;
            let plan = ScriptSwitchNavigation::new(
                parent,
                (!standalone).then_some(&restored),
                work,
                linked,
                rider,
                |name, id| {
                    queries += 1;
                    let catalog = &case["catalog"];
                    if catalog["map"]
                        .as_str()
                        .unwrap()
                        .eq_ignore_ascii_case("fixture")
                        && catalog["scene"]
                            .as_str()
                            .unwrap()
                            .as_bytes()
                            .eq_ignore_ascii_case(name)
                    {
                        return Ok(catalog["records"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .find(|r| r["id"] == id)
                            .is_some_and(|r| r["switched"] != 0));
                    }
                    Ok(false)
                },
            );
            if rider {
                assert!(plan.is_err());
                assert_eq!(queries, 0);
                continue;
            }
            let plan = plan.unwrap();
            let mut mutable = state.to_mutable();
            let linked_arg = linked.map(|obj| (obj.source_ordinal as usize, obj.node));
            mutable
                .apply_switch_navigation(22, &restored, linked_arg, &plan)
                .unwrap();
            assert_eq!(
                case["final"]["22"]["position"],
                serde_json::json!(position_bits(mutable.object(22).unwrap().position))
            );
            assert_eq!(
                case["final"]["22"]["layer"],
                mutable.object(22).unwrap().layer
            );
            if plan.linked.is_some() {
                assert_eq!(
                    case["final"]["7"]["position"],
                    serde_json::json!(position_bits(mutable.object(7).unwrap().position))
                );
                assert_eq!(
                    case["final"]["7"]["layer"],
                    mutable.object(7).unwrap().layer
                );
            }
            assert_eq!(queries, case["lookups"].as_array().map_or(0, |v| v.len()));
            let frames = case["footprints"].as_array().unwrap();
            assert_eq!(plan.rasters.len(), frames.len());
            state.objects[22].as_mut().unwrap().predicate = plan.object;
            for (step, raster) in plan.rasters.iter().enumerate() {
                let expected = &frames[step];
                let slot = raster.source_ordinal as usize;
                let node = if slot == 22 { &restored } else { &nodes[slot] };
                assert_eq!(expected["slot"], slot);
                assert_eq!(expected["source_layer"], raster.coordinate_layer);
                assert_eq!(expected["layer"], raster.grid_layer);
                assert_eq!(expected["remove"], u8::from(raster.remove));
                assert_eq!(
                    expected["position"],
                    serde_json::json!(position_bits(raster.pose.position))
                );
                assert_eq!(expected["yaw"], raster.pose.yaw.to_bits());
                assert_eq!(expected["pitch"], node.pitch().to_bits());
                let origin = &case["initial"]["layers"][raster.coordinate_layer]["origin"];
                let object = state.objects[slot].as_mut().unwrap();
                let mut footprint = object
                    .model_box
                    .as_ref()
                    .unwrap()
                    .at_pose(node, raster.pose.position, raster.pose.yaw, 0.)
                    .unwrap()
                    .footprint(
                        node,
                        object.model_kind,
                        (
                            origin[0].as_f64().unwrap() as f32,
                            origin[1].as_f64().unwrap() as f32,
                        ),
                        12.,
                        scene,
                    )
                    .unwrap()
                    .unwrap();
                footprint
                    .publish(
                        &mut state.grids[raster.grid_layer],
                        if raster.remove {
                            255
                        } else {
                            raster.source_ordinal
                        },
                    )
                    .unwrap();
                assert_eq!(expected["bounds"], serde_json::json!(footprint.bounds));
                object.footprint = Some(footprint);
                for layer in 0..2 {
                    for z in 0..8 {
                        for x in 0..8 {
                            assert_eq!(
                                expected["grids"][layer][(z * 8 + x) as usize],
                                state.grids[layer].object_at((x, z)).unwrap_or(255),
                                "{variable}, case {case_index}, step {step}, layer {layer}, ({x},{z})"
                            );
                        }
                    }
                }
            }
            assert_eq!(
                case["final"]["22"]["position"],
                serde_json::json!(position_bits(plan.position))
            );
            assert_eq!(case["final"]["22"]["layer"], plan.layer);
            assert_eq!(case["final"]["22"]["parent_layer"], plan.parent_layer);
            assert_eq!(case["final"]["22"]["work"], plan.work_state);
            if let Some(child) = plan.linked {
                assert_eq!(
                    case["final"]["7"]["position"],
                    serde_json::json!(position_bits(child.pose.position))
                );
                assert_eq!(case["final"]["7"]["layer"], child.layer);
                assert_eq!(case["final"]["7"]["parent_layer"], child.parent_layer);
            }
            for slot in [22, 7] {
                let object = state.objects[slot].as_ref().unwrap();
                assert_eq!(
                    case["final"][slot.to_string()]["flags"][1]
                        .as_u64()
                        .unwrap()
                        != 0,
                    object.predicate.pass_state
                );
                assert_eq!(
                    case["final"][slot.to_string()]["bounds"],
                    serde_json::json!(object.footprint.as_ref().unwrap().bounds)
                );
            }
            for layer in 0..2 {
                for z in 0..8 {
                    for x in 0..8 {
                        let index = (z * 8 + x) as usize;
                        assert_eq!(
                            case["grids"][layer][index],
                            state.grids[layer].object_at((x, z)).unwrap_or(255)
                        );
                        assert_eq!(
                            case["walkable"][layer][index],
                            state.cell(layer, x, z).unwrap().walkable
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn initial_navigation_rejects_unverified_models_and_slots() {
    let mut node = crate::openpal3::scene::mechanism_tests::node(91, 7, u16::MAX);
    node.name = "fixture.cvd".into();
    let layers = || {
        vec![ScriptInitialLayer {
            width: 1,
            height: 1,
            origin: (0., 0.),
            clearances: vec![3],
        }]
    };
    assert!(ScriptInitialNavigation::new(&[node.clone()], &[None], layers(), ("x", "y")).is_err());
    node.active = 0;
    for kind in [0, 2, 3, 4] {
        assert!(
            ScriptInitialNavigation::new(
                &[node.clone()],
                &[Some(ScriptLoadedModel { kind, bounds: None })],
                layers(),
                ("x", "y")
            )
            .is_err()
        );
    }
    let models = [Some(ScriptLoadedModel {
        kind: 4,
        bounds: None,
    })];
    node.name = "+4".into();
    assert!(ScriptInitialNavigation::new(&[node.clone()], &models, layers(), ("x", "y")).is_ok());
    node.name = "G01.CVD".into();
    assert!(ScriptInitialNavigation::new(&[node.clone()], &models, layers(), ("x", "y")).is_ok());
    node.node_type = 24;
    node.ladder_nav_coord1.1 = 1;
    assert!(ScriptInitialNavigation::new(&[node.clone()], &models, layers(), ("x", "y")).is_err());
    node.ladder_nav_coord1.1 = 0;
    node.node_type = 37;
    assert!(ScriptInitialNavigation::new(&[node.clone()], &models, layers(), ("x", "y")).is_err());
    node.name = "+3".into();
    assert!(ScriptInitialNavigation::new(&[node.clone()], &models, layers(), ("x", "y")).is_ok());
    assert!(
        ScriptInitialNavigation::new(
            &vec![node; 256],
            &vec![models[0].clone(); 256],
            layers(),
            ("x", "y")
        )
        .is_err()
    );
}

#[test]
fn initial_registration_keeps_double_publication_and_zero_trigger_rectangles() {
    let mut node = crate::openpal3::scene::mechanism_tests::node(91, 5, u16::MAX);
    node.active = 0;
    node.w24 = 1;
    let plan = ScriptPathRegistration::initial_for_node(&node).unwrap();
    assert!(!plan.object.active);
    assert!(plan.model_footprint);
    assert_eq!(plan.trigger_rectangle, Some([0; 4]));
    node.node_type = 25;
    node.ladder_nav_coord1.0 = 2;
    let plan = ScriptPathRegistration::initial_for_node(&node).unwrap();
    assert!(!plan.model_footprint);
    assert!(plan.trigger_rectangle.is_none());
    node.node_type = 0;
    let plan = ScriptPathRegistration::initial_for_node(&node).unwrap();
    assert!(!plan.model_footprint);
    assert_eq!(plan.trigger_rectangle, Some([0; 4]));
    node.node_type = 37;
    assert!(ScriptPathRegistration::initial_for_node(&node).is_err());
    node.name = "+3".into();
    let plan = ScriptPathRegistration::initial_for_node(&node).unwrap();
    assert!(!plan.model_footprint);
    assert!(plan.trigger_rectangle.is_none());
}

#[test]
fn initial_registration_uses_loader_flags_instead_of_authored_low_byte() {
    let mut node = crate::openpal3::scene::mechanism_tests::node(91, 5, u16::MAX);
    node.w24 = 0xff00;
    let plan = ScriptPathRegistration::initial_for_node(&node).unwrap();
    assert!(plan.model_footprint);
    assert_eq!(plan.trigger_rectangle, Some([0; 4]));
    node.node_type = 0xab07;
    node.w24 |= 0xff;
    let plan = ScriptPathRegistration::initial_for_node(&node).unwrap();
    assert!(plan.model_footprint);
    assert!(plan.trigger_rectangle.is_none());
    node.node_type = 0;
    node.w24 &= 0xff00;
    let plan = ScriptPathRegistration::initial_for_node(&node).unwrap();
    assert!(!plan.model_footprint);
    assert!(plan.object.pass_state);
    assert_eq!(plan.trigger_rectangle, Some([0; 4]));
    node.node_type = 10;
    node.w24 |= 0xff;
    let plan = ScriptPathRegistration::initial_for_node(&node).unwrap();
    assert!(!plan.model_footprint);
    assert!(plan.object.pass_state);
    assert!(plan.trigger_rectangle.is_none());
}

#[test]
#[ignore = "requires PAL3_SCRIPT_REGISTRATION_ORACLE from local original layer registration"]
fn initial_registration_sequence_matches_original_layers_and_writes() {
    let native: serde_json::Value = serde_json::from_slice(
        &std::fs::read(std::env::var("PAL3_SCRIPT_REGISTRATION_ORACLE").unwrap()).unwrap(),
    )
    .unwrap();
    let rectangle =
        |value: &serde_json::Value| std::array::from_fn(|i| value[i].as_i64().unwrap() as i32);
    for case in native["cases"].as_array().unwrap() {
        let nodes = case["nodes"].as_array().unwrap();
        let mut plans: Vec<_> = nodes
            .iter()
            .map(|input| {
                let mut node = crate::openpal3::scene::mechanism_tests::node(
                    input["id"].as_u64().unwrap() as u16,
                    input["kind"].as_u64().unwrap() as u16,
                    u16::MAX,
                );
                node.name = input["name"].as_str().unwrap().into();
                node.active = input["active"].as_u64().unwrap() as u8;
                node.switch_state = input["switched"].as_u64().unwrap() as u8;
                node.w24 = input["flags"].as_u64().unwrap() as u16;
                node.ladder_nav_coord1.0 = input["substate"].as_u64().unwrap() as i32;
                node.ladder_nav_coord2.1 = input["parameter"].as_u64().unwrap() as i32;
                let [x1, z1, x2, z2] = rectangle(&input["authored"]);
                node.nav_trigger_coord_min = (x1, z1);
                node.nav_trigger_coord_max = (x2, z2);
                if case["source_records"] == true {
                    ScriptPathRegistration::initial_for_node(&node).unwrap()
                } else {
                    ScriptPathRegistration::initial_with_flags(&node, node.w24 as u8, None).unwrap()
                }
            })
            .collect();
        let mut initialized = vec![];
        let mut models = vec![];
        let mut writes = vec![];
        for layer in 0..2 {
            let mut grid = ScriptPathOccupancy::new(8, 8).unwrap();
            for (slot, plan) in plans.iter_mut().enumerate() {
                if nodes[slot]["layer"] != layer {
                    continue;
                }
                initialized.push(slot);
                let mut publish = |bounds: &mut [i32; 4], source: &str| {
                    writes.push(serde_json::json!({
                        "layer": layer, "slot": slot, "bounds": bounds, "source": source,
                    }));
                    grid.write_rectangle(bounds, slot as u8);
                };
                if plan.model_footprint {
                    models.push(slot);
                    publish(&mut rectangle(&nodes[slot]["model"]), "model");
                }
                if let Some(bounds) = &mut plan.trigger_rectangle {
                    publish(bounds, "authored");
                }
            }
            for z in 0..8 {
                for x in 0..8 {
                    assert_eq!(
                        grid.object_at((x, z)).unwrap_or(u8::MAX),
                        case["grids"][layer][(z * 8 + x) as usize].as_u64().unwrap() as u8
                    );
                }
            }
        }
        assert_eq!(serde_json::json!(initialized), case["initialized"]);
        assert_eq!(serde_json::json!(models), case["models"]);
        assert_eq!(serde_json::json!(writes), case["writes"]);
        for (slot, plan) in plans.iter().enumerate() {
            assert_eq!(case["final"][slot]["slot"], slot);
            assert_eq!(case["final"][slot]["pass_state"], plan.object.pass_state);
            assert_eq!(
                serde_json::json!(
                    plan.trigger_rectangle
                        .unwrap_or_else(|| rectangle(&nodes[slot]["authored"]))
                ),
                case["final"][slot]["authored"]
            );
        }
    }
}

#[test]
fn script_path_returns_a_partial_route_instead_of_failing_at_a_wall() {
    let cell = |(x, z)| {
        ((0..5).contains(&x) && (0..5).contains(&z)).then_some(ScriptPathCell {
            walkable: x != 2,
            clearance: 3,
        })
    };
    let path = find_script_path((0, 0), (4, 4), cell).unwrap().unwrap();
    assert_eq!(path.first(), Some(&(0, 0)));
    assert_eq!(path.last(), Some(&(1, 4)));
    assert!(path.iter().all(|&(x, _)| x < 2));
    assert!(find_script_path((0, 0), (0, 0), cell).unwrap().is_none());
    assert!(find_script_path((2, 0), (4, 4), cell).unwrap().is_none());
}

#[test]
fn script_path_can_cross_a_diagonal_without_clear_orthogonal_neighbors() {
    let path = find_script_path((0, 0), (1, 1), |p| {
        [(0, 0), (1, 1)].contains(&p).then_some(ScriptPathCell {
            walkable: true,
            clearance: 2,
        })
    })
    .unwrap()
    .unwrap();
    assert_eq!(path, [(0, 0), (1, 1)]);
}

#[test]
fn script_path_matches_mixed_clearance_native_routes() {
    for (grid, expected) in [
        (
            [[3, 0, 0, 2], [2, 7, 7, 2], [2, 4, 2, 4], [0, 4, 7, 3]],
            [(0, 0), (1, 1), (2, 1), (3, 2), (3, 3)],
        ),
        (
            [[3, 3, 7, 7], [4, 0, 4, 4], [2, 3, 3, 2], [7, 7, 2, 3]],
            [(0, 0), (0, 1), (1, 2), (2, 2), (3, 3)],
        ),
        (
            [[3, 0, 2, 0], [2, 2, 3, 0], [3, 4, 0, 3], [4, 7, 2, 3]],
            [(0, 0), (0, 1), (1, 2), (2, 3), (3, 3)],
        ),
    ] {
        let path = find_script_path((0, 0), (3, 3), |(x, z)| {
            ((0..4).contains(&x) && (0..4).contains(&z)).then(|| {
                let clearance = grid[z as usize][x as usize];
                ScriptPathCell {
                    walkable: clearance > 1,
                    clearance,
                }
            })
        })
        .unwrap()
        .unwrap();
        assert_eq!(path, expected, "{grid:?}");
    }
}

#[test]
fn script_path_caps_the_emitted_prefix_of_a_budget_limited_route() {
    let path = find_script_path((0, 0), (511, 0), |(x, z)| {
        ((0..512).contains(&x) && z == 0).then_some(ScriptPathCell {
            walkable: true,
            clearance: 3,
        })
    })
    .unwrap()
    .unwrap();
    assert_eq!(path, (0..256).map(|x| (x, 0)).collect::<Vec<_>>());
}

#[test]
fn script_path_rejects_unverified_clearance_instead_of_substituting_a_cost() {
    assert!(
        find_script_path((0, 0), (1, 0), |_| Some(ScriptPathCell {
            walkable: true,
            clearance: 8,
        }))
        .is_err()
    );
}

#[test]
fn occupancy_circle_includes_its_boundary_and_erases_without_restoring_owners() {
    let mut occupancy = ScriptPathOccupancy::new(8, 8).unwrap();
    occupancy.write_rectangle(&mut [0, 0, 7, 7], 17);
    occupancy.write_circle((3, 3), 2, 23);
    assert_eq!(occupancy.object_at((1, 3)), Some(23));
    assert_eq!(occupancy.object_at((5, 3)), Some(23));
    assert_eq!(occupancy.object_at((5, 5)), Some(17));
    occupancy.write_circle((3, 3), 2, u8::MAX);
    assert_eq!(occupancy.object_at((3, 3)), None);
    assert_eq!(occupancy.object_at((5, 5)), Some(17));
    occupancy.write_circle((5, 5), -1, 99);
    assert_eq!(occupancy.object_at((5, 5)), Some(17));
    occupancy.write_circle((5, 5), 0, 99);
    assert_eq!(occupancy.object_at((5, 5)), Some(99));
}

#[test]
fn occupancy_polygon_preserves_extended_projection_and_narrow_edge_coverage() {
    let mut occupancy = ScriptPathOccupancy::new(8, 8).unwrap();
    occupancy
        .write_polygon([(0, 5), (7, 5), (1, 6), (-6, 6)], 17)
        .unwrap();
    assert_eq!(occupancy.object_at((4, 2)), None);
    assert_eq!(occupancy.object_at((4, 7)), Some(17));
    let mut narrow = ScriptPathOccupancy::new(8, 8).unwrap();
    narrow
        .write_polygon([(2, 1), (3, 1), (3, 6), (2, 6)], 23)
        .unwrap();
    assert_eq!(narrow.object_at((2, 1)), Some(23));
    assert_eq!(narrow.object_at((3, 1)), Some(23));
    assert_eq!(narrow.object_at((3, 6)), None);
    assert!(narrow.write_polygon([(60001, 0); 4], 17).is_err());
    assert_eq!(narrow.object_at((3, 1)), Some(23));
}

#[test]
fn occupancy_rectangles_are_inclusive_clipped_and_erase_overlapping_owners() {
    let mut occupancy = ScriptPathOccupancy::new(8, 8).unwrap();
    let mut first = [-2, -3, 5, 5];
    occupancy.write_rectangle(&mut first, 17);
    assert_eq!(first, [0, 0, 5, 5]);
    assert_eq!(occupancy.object_at((0, 0)), Some(17));
    assert_eq!(occupancy.object_at((5, 5)), Some(17));
    occupancy.write_rectangle(&mut [3, 3, 6, 6], 23);
    occupancy.write_rectangle(&mut first, u8::MAX);
    assert_eq!(occupancy.object_at((4, 4)), None);
    assert_eq!(occupancy.object_at((6, 6)), Some(23));
    assert_eq!(occupancy.object_at((8, 0)), None);
    occupancy.write_rectangle(&mut [7, 7, 2, 2], 99);
    assert_eq!(occupancy.object_at((6, 6)), Some(23));
}

#[test]
#[ignore = "requires PAL3_SCRIPT_OBJECT_NAVIGATION_ORACLE from local original object navigation"]
fn object_navigation_occupancy_matches_original() {
    let native: serde_json::Value = serde_json::from_slice(
        &std::fs::read(std::env::var("PAL3_SCRIPT_OBJECT_NAVIGATION_ORACLE").unwrap()).unwrap(),
    )
    .unwrap();
    for case in native["initial"]
        .as_array()
        .unwrap()
        .iter()
        .chain(native["specials"].as_array().unwrap())
    {
        let mut node = crate::openpal3::scene::mechanism_tests::node(
            91,
            case["kind"].as_u64().unwrap() as u16,
            u16::MAX,
        );
        node.name = if case["special"] == true {
            "+3"
        } else {
            "fixture.cvd"
        }
        .into();
        node.w24 = (case["authored_pass"].as_u64().unwrap() as u16) << 8 | 1;
        node.switch_state = case["switched"].as_u64().unwrap() as u8;
        node.ladder_nav_coord1.0 = case["substate"].as_u64().unwrap() as i32;
        node.ladder_nav_coord2.1 = case["parameter"].as_u64().unwrap() as i32;
        let plan = ScriptPathRegistration::initial_with_flags(&node, node.w24 as u8, None).unwrap();
        assert_eq!(plan.object.pass_state, case["pass_state"] != 0, "{case}");
        assert_eq!(
            plan.model_footprint,
            !case["footprints"].as_array().unwrap().is_empty(),
            "{case}"
        );
        assert_eq!(
            plan.trigger_rectangle.is_some(),
            case["result"] == 0,
            "{case}"
        );
    }
    let check = |occupancy: &ScriptPathOccupancy, operation: &serde_json::Value| {
        for z in 0..8 {
            for x in 0..8 {
                assert_eq!(
                    occupancy.object_at((x, z)).unwrap_or(u8::MAX),
                    operation["cells"][(z * 8 + x) as usize].as_u64().unwrap() as u8,
                    "cell ({x}, {z}) {operation}"
                );
            }
        }
    };
    for case in native["rectangles"].as_array().unwrap() {
        let mut occupancy = ScriptPathOccupancy::new(8, 8).unwrap();
        for operation in case["operations"].as_array().unwrap() {
            let mut rectangle =
                std::array::from_fn(|i| operation["rectangle"][i].as_i64().unwrap() as i32);
            occupancy.write_rectangle(&mut rectangle, operation["slot"].as_u64().unwrap() as u8);
            for (i, coordinate) in rectangle.iter().enumerate() {
                assert_eq!(
                    *coordinate,
                    operation["clamped"][i].as_i64().unwrap() as i32
                );
            }
            check(&occupancy, operation);
        }
    }
    for case in native["polygons"].as_array().unwrap() {
        let mut occupancy = ScriptPathOccupancy::new(8, 8).unwrap();
        for operation in case["operations"].as_array().unwrap() {
            let vertices = std::array::from_fn(|i| {
                (
                    operation["vertices"][i][0].as_i64().unwrap() as i32,
                    operation["vertices"][i][1].as_i64().unwrap() as i32,
                )
            });
            occupancy
                .write_polygon(vertices, operation["slot"].as_u64().unwrap() as u8)
                .unwrap();
            check(&occupancy, operation);
            if operation["slot"] != u8::MAX {
                for z in 0..8 {
                    for x in 0..8 {
                        assert_eq!(
                            script_polygon_contains(vertices, (x, z)).unwrap(),
                            occupancy.object_at((x, z)).is_some(),
                            "containment ({x}, {z}) {operation}"
                        );
                    }
                }
            }
        }
    }
    for case in native["circles"].as_array().unwrap() {
        let mut occupancy = ScriptPathOccupancy::new(8, 8).unwrap();
        for operation in case["operations"].as_array().unwrap() {
            occupancy.write_circle(
                (
                    operation["center"][0].as_i64().unwrap() as i32,
                    operation["center"][1].as_i64().unwrap() as i32,
                ),
                operation["radius"].as_i64().unwrap() as i32,
                operation["slot"].as_u64().unwrap() as u8,
            );
            check(&occupancy, operation);
        }
    }
}

#[test]
fn path_object_overrides_preserve_raw_cost_and_distinguish_activity_and_substate() {
    let mut object = ScriptPathObject {
        active: true,
        kind: 5,
        pass_state: true,
        substate: 0,
    };
    let cell = ScriptPathCell::from_object(0, Some(object));
    assert!(cell.walkable);
    assert_eq!(cell.clearance, 0);
    object.kind = 11;
    assert!(!ScriptPathCell::from_object(0, Some(object)).walkable);
    object.substate = 1;
    assert!(ScriptPathCell::from_object(0, Some(object)).walkable);
    object.kind = 0;
    object.pass_state = false;
    assert!(!ScriptPathCell::from_object(2, Some(object)).walkable);
    object.active = false;
    assert!(ScriptPathCell::from_object(2, Some(object)).walkable);
    assert!(!ScriptPathCell::from_object(0, None).walkable);
}

#[test]
fn mutable_navigation_position_only_restoration_preserves_grids_and_rejects_atomically() {
    let mut node = crate::openpal3::scene::mechanism_tests::node(33, 33, u16::MAX);
    node.position = Vec3::new(36., 0., 36.);
    node.active = 1;
    node.nav_layer = 0;
    let model = ScriptLoadedModel {
        kind: 2,
        bounds: Some(ScriptPathBox {
            transform: radiance::math::Mat44::new_identity(),
            size: Vec3::new(12., 12., 12.),
        }),
    };
    let layers = vec![
        ScriptInitialLayer {
            width: 8,
            height: 8,
            origin: (0., 0.),
            clearances: vec![2; 64],
        },
        ScriptInitialLayer {
            width: 8,
            height: 8,
            origin: (0., 0.),
            clearances: vec![2; 64],
        },
    ];
    let initial =
        ScriptInitialNavigation::new(&[node.clone()], &[Some(model)], layers, ("m01", "1"))
            .unwrap();
    let snapshot_grid = |nav: &ScriptMutableNavigation, layer: usize| -> Vec<Option<u8>> {
        let grid = nav.grid(layer).unwrap();
        (0..8)
            .flat_map(|z| (0..8).map(move |x| grid.object_at((x, z))))
            .collect()
    };
    let mut mutable = initial.to_mutable();
    let before_layer0 = snapshot_grid(&mutable, 0);
    assert!(before_layer0.iter().any(|owner| *owner == Some(0)));
    let before_footprint = mutable.object(0).unwrap().footprint.clone();

    let mut restored = node.clone();
    restored.position = Vec3::new(72., 14., 84.);
    restored.active = 1;
    restored.w24 = 0; // pass_state = false
    restored.nav_layer = 1; // changed low-layer still does not re-rasterize
    let plan = ScriptPathPositionRestoration::new(&node, &restored).unwrap();
    mutable.apply_position_restoration(0, &plan).unwrap();

    let after_layer0 = snapshot_grid(&mutable, 0);
    let after_layer1 = snapshot_grid(&mutable, 1);
    assert_eq!(before_layer0, after_layer0);
    assert!(after_layer1.iter().all(|owner| owner.is_none()));
    assert_eq!(mutable.object(0).unwrap().footprint, before_footprint);
    assert_eq!(mutable.object(0).unwrap().layer, 0);
    let pos_bits = |v: Vec3| [v.x.to_bits(), v.y.to_bits(), v.z.to_bits()];
    assert_eq!(
        pos_bits(mutable.object(0).unwrap().position),
        pos_bits(restored.position)
    );
    assert!(!mutable.object(0).unwrap().predicate.pass_state);
    // Live cell query reflects updated predicate on the retained footprint cell.
    let occupied = (0..8)
        .flat_map(|z| (0..8).map(move |x| (x, z)))
        .find(|&(x, z)| mutable.grid(0).unwrap().object_at((x, z)) == Some(0))
        .unwrap();
    assert!(!mutable.cell(0, occupied.0, occupied.1).unwrap().walkable);
    // Initial snapshot remains completely frozen.
    assert!(initial.cell(0, occupied.0, occupied.1).unwrap().walkable);

    // Atomic rejection on invalid slot / non-finite position leaves state unchanged.
    assert!(mutable.apply_position_restoration(1, &plan).is_err());
    let mut bad_plan = ScriptPathPositionRestoration::new(&node, &restored).unwrap();
    bad_plan.position.y = f32::NAN;
    assert!(mutable.apply_position_restoration(0, &bad_plan).is_err());
    assert_eq!(
        pos_bits(mutable.object(0).unwrap().position),
        pos_bits(restored.position)
    );
}

#[test]
fn mutable_navigation_two_raster_layer_switch_and_events_apply_atomically() {
    let mut type5 = crate::openpal3::scene::mechanism_tests::node(5, 5, u16::MAX);
    type5.position = Vec3::new(12., 0., 12.);
    type5.active = 1;
    let mut type40 = crate::openpal3::scene::mechanism_tests::node(40, 40, u16::MAX);
    type40.position = Vec3::new(60., 0., 24.);
    type40.active = 1;
    type40.ladder_nav_coord2 = (5, 2);
    let model = ScriptLoadedModel {
        kind: 2,
        bounds: Some(ScriptPathBox {
            transform: radiance::math::Mat44::new_identity(),
            size: Vec3::new(12., 12., 12.),
        }),
    };
    let layers = vec![
        ScriptInitialLayer {
            width: 8,
            height: 8,
            origin: (0., 0.),
            clearances: vec![0; 64],
        },
        ScriptInitialLayer {
            width: 8,
            height: 8,
            origin: (0., 0.),
            clearances: vec![2; 64],
        },
    ];
    let initial = ScriptInitialNavigation::new(
        &[type5.clone(), type40.clone()],
        &[Some(model.clone()), Some(model)],
        layers,
        ("m01", "1"),
    )
    .unwrap();
    let mut mutable = initial.to_mutable();

    // Type5 two-raster move from (12,12) to (12,72).
    let mut restored5 = type5.clone();
    restored5.position = Vec3::new(12., 0., 72.);
    restored5.w24 = 0; // pass_state = false
    let plan5 = ScriptPathRestoration::new(&type5, &restored5, type5.position, 0).unwrap();
    mutable.apply_restoration(0, &restored5, &plan5).unwrap();
    let pos_bits = |v: Vec3| [v.x.to_bits(), v.y.to_bits(), v.z.to_bits()];
    assert_eq!(
        pos_bits(mutable.object(0).unwrap().position),
        pos_bits(restored5.position)
    );
    assert_ne!(mutable.grid(0).unwrap().object_at((1, 1)), Some(0));
    assert_eq!(mutable.grid(0).unwrap().object_at((1, 6)), Some(0));
    assert!(!mutable.cell(0, 1, 6).unwrap().walkable);

    // Type40 cross-layer transfer from layer 0 to layer 1.
    let mut restored40 = type40.clone();
    restored40.nav_layer = 1;
    let plan40 = ScriptPathLayerRestoration::new(
        &type40,
        &restored40,
        ScriptPathRestorePose {
            position: type40.position,
            yaw: type40.rotation,
        },
        0.,
        |layer, _| {
            assert_eq!(layer, 1);
            Ok(10.)
        },
    )
    .unwrap();
    mutable
        .apply_layer_restoration(1, &type40, &plan40)
        .unwrap();
    assert_eq!(mutable.object(1).unwrap().layer, 1);
    assert_ne!(mutable.grid(0).unwrap().object_at((5, 2)), Some(1));
    assert_eq!(mutable.grid(1).unwrap().object_at((5, 2)), Some(1));

    // Queued PassState / Activity events update live walkability; Footprint fails closed.
    mutable
        .apply_object_event(0, ScriptObjectEvent::PassState(1))
        .unwrap();
    assert!(mutable.cell(0, 1, 6).unwrap().walkable);
    mutable
        .apply_object_event(0, ScriptObjectEvent::Activity(0))
        .unwrap();
    assert!(!mutable.object(0).unwrap().predicate.active);
    assert!(
        mutable
            .apply_object_event(0, ScriptObjectEvent::Footprint(1))
            .is_err()
    );
}

#[test]
fn mutable_navigation_restore_saved_records_enforces_matching_exclusions_order_and_kind_gate() {
    let mut node5 = crate::openpal3::scene::mechanism_tests::node(102, 5, u16::MAX);
    node5.position = Vec3::new(12., 0., 12.);
    node5.active = 0; // inactive first duplicate
    let mut node7 = crate::openpal3::scene::mechanism_tests::node(102, 7, u16::MAX);
    node7.position = Vec3::new(48., 0., 12.);
    node7.active = 1;
    let mut node33 = crate::openpal3::scene::mechanism_tests::node(200, 33, u16::MAX);
    node33.position = Vec3::new(24., 0., 48.);
    node33.active = 1;
    let model = ScriptLoadedModel {
        kind: 2,
        bounds: Some(ScriptPathBox {
            transform: radiance::math::Mat44::new_identity(),
            size: Vec3::new(12., 12., 12.),
        }),
    };
    let layers = vec![ScriptInitialLayer {
        width: 8,
        height: 8,
        origin: (0., 0.),
        clearances: vec![2; 64],
    }];
    let nodes = [node5.clone(), node7.clone(), node33.clone()];
    let initial = ScriptInitialNavigation::new(
        &nodes,
        &[Some(model.clone()), Some(model.clone()), Some(model)],
        layers,
        ("Fixture", "X"),
    )
    .unwrap();
    let mut mutable = initial.to_mutable();

    // Non-matching scene returns empty and preserves exclusions.
    let mut saved33 = node33.clone();
    saved33.position = Vec3::new(60., 7., 60.);
    let mut exclusions = vec![358];
    let skipped = mutable
        .restore_saved_records(
            ("other", "x"),
            &nodes,
            &[ScriptSavedRecord {
                node: &saved33,
                work_state: 0,
            }],
            &mut exclusions,
        )
        .unwrap();
    assert!(skipped.is_empty());
    assert_eq!(exclusions, vec![358]);

    // Case-insensitive match; wide exclusion 358 != 102; unknown ID 99 skipped; exclusions cleared.
    let mut unknown = node33.clone();
    unknown.index = 99;
    let mut saved5 = node5.clone();
    saved5.position = Vec3::new(12., 0., 72.);
    saved5.active = 1;
    let applied = mutable
        .restore_saved_records(
            ("fixture", "x"),
            &nodes,
            &[
                ScriptSavedRecord {
                    node: &unknown,
                    work_state: 0,
                },
                ScriptSavedRecord {
                    node: &saved5,
                    work_state: 0,
                },
                ScriptSavedRecord {
                    node: &saved33,
                    work_state: 0,
                },
            ],
            &mut exclusions,
        )
        .unwrap();
    assert_eq!(applied, vec![0, 2]);
    assert!(exclusions.is_empty());

    // Exact exclusion 102 skips slot 0 and clears exclusions on return.
    exclusions.push(102);
    let skipped = mutable
        .restore_saved_records(
            ("fixture", "x"),
            &nodes,
            &[ScriptSavedRecord {
                node: &saved5,
                work_state: 0,
            }],
            &mut exclusions,
        )
        .unwrap();
    assert!(skipped.is_empty());
    assert!(exclusions.is_empty());

    // Duplicate ID resolves FIRST matching source (slot 0, kind 5) and rejects changed kind 7.
    let saved_changed_kind = node7.clone();
    assert!(
        mutable
            .restore_saved_records(
                ("fixture", "x"),
                &nodes,
                &[ScriptSavedRecord {
                    node: &saved_changed_kind,
                    work_state: 0,
                }],
                &mut exclusions,
            )
            .is_err()
    );
}

#[test]
#[ignore = "requires PAL3_SCRIPT_OBJECT_RESTORE_CALLER_ORACLE from original 538d60 restore caller"]
fn caller_restoration_matches_original_scene_matching_exclusions_and_grids() {
    let native: serde_json::Value = serde_json::from_slice(
        &std::fs::read(std::env::var("PAL3_SCRIPT_OBJECT_RESTORE_CALLER_ORACLE").unwrap()).unwrap(),
    )
    .unwrap();
    let pos_bits = |v: Vec3| [v.x.to_bits(), v.y.to_bits(), v.z.to_bits()];
    for (case_index, case) in native["cases"].as_array().unwrap().iter().enumerate() {
        let scenario = case["scenario"].as_str().unwrap();
        let (nodes, initial) = native_initial_fixture(&case["initial"], ("fixture", "x"));
        let mut mutable = initial.to_mutable();
        let decoded: Vec<(ScnNode, u8)> = case["records"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| {
                let bytes: Vec<u8> = r["source"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|v| v.as_u64().unwrap() as u8)
                    .collect();
                let work = r["state"][0x1c].as_u64().unwrap() as u8;
                (
                    crate::openpal3::loaders::scn_loader::read_script_node_fixture(&bytes),
                    work,
                )
            })
            .collect();
        let records: Vec<_> = decoded
            .iter()
            .map(|(node, work_state)| ScriptSavedRecord {
                node,
                work_state: *work_state,
            })
            .collect();
        let mut exclusions: Vec<u32> = case["skips"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_u64().unwrap() as u32)
            .collect();
        let scene_key = if scenario == "case_insensitive_scene" {
            ("FIXTURE", "X")
        } else {
            ("fixture", "x")
        };
        let result = mutable.restore_saved_records(scene_key, &nodes, &records, &mut exclusions);
        if scenario == "first_duplicate_inactive_source_id" {
            assert!(
                result.is_err(),
                "changed-kind duplicate source must be rejected"
            );
            continue;
        }
        let applied = result.unwrap();
        assert!(exclusions.is_empty(), "case {case_index} ({scenario})");
        let expected_calls: Vec<usize> = case["calls"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_u64().unwrap() as usize)
            .collect();
        assert_eq!(applied, expected_calls, "case {case_index} ({scenario})");
        for (slot_key, expected_pos) in case["positions"].as_object().unwrap() {
            let slot: usize = slot_key.parse().unwrap();
            assert_eq!(
                serde_json::json!(pos_bits(mutable.object(slot).unwrap().position)),
                *expected_pos,
                "case {case_index} ({scenario}) slot {slot}"
            );
        }
        for layer in 0..2 {
            for z in 0..8 {
                for x in 0..8 {
                    let index = (z * 8 + x) as usize;
                    let owner = mutable.grid(layer).unwrap().object_at((x, z));
                    assert_eq!(
                        case["grids"][layer][index],
                        owner.unwrap_or(255),
                        "case {case_index} ({scenario}) layer {layer} ({x},{z})"
                    );
                    let cell = mutable.cell(layer, x, z).unwrap();
                    assert_eq!(
                        case["walkable"][layer][index], cell.walkable,
                        "case {case_index} ({scenario}) layer {layer} ({x},{z}) walkable"
                    );
                }
            }
        }
    }
}

#[test]
fn mutable_navigation_type37_model_switch_type23_fanout_and_direct_restore() {
    use super::super::ScriptObjectEvent;

    assert_eq!(
        ScriptMutableNavigation::type37_variant_name("bridge.pol", 1),
        "bridge.pol"
    );
    assert_eq!(
        ScriptMutableNavigation::type37_variant_name("bridge.pol", 0),
        "bridg2.pol"
    );
    assert_eq!(
        ScriptMutableNavigation::type37_variant_name("gate.cvd", 0),
        "gat2.pol"
    );

    let mut active37 = crate::openpal3::scene::mechanism_tests::node(37, 37, u16::MAX);
    active37.name = "bridge.pol".to_string();
    active37.position = Vec3::new(24., 0., 24.);
    active37.active = 1;
    let mut inactive37 = crate::openpal3::scene::mechanism_tests::node(38, 37, u16::MAX);
    inactive37.name = "gate.cvd".to_string();
    inactive37.position = Vec3::new(72., 0., 72.);
    inactive37.active = 0;

    let small_box = ScriptPathBox {
        transform: radiance::math::Mat44::new_identity(),
        size: Vec3::new(12., 12., 12.),
    };
    let wide_box = ScriptPathBox {
        transform: radiance::math::Mat44::new_identity(),
        size: Vec3::new(36., 12., 36.),
    };
    let layers = vec![ScriptInitialLayer {
        width: 8,
        height: 8,
        origin: (0., 0.),
        clearances: vec![0; 64],
    }];
    let nodes = vec![active37.clone(), inactive37.clone()];
    let initial = ScriptInitialNavigation::new_with_global_switch(
        &nodes,
        &[
            Some(ScriptLoadedModel {
                kind: 2,
                bounds: Some(small_box.clone()),
            }),
            Some(ScriptLoadedModel {
                kind: 3,
                bounds: Some(small_box.clone()),
            }),
        ],
        layers,
        ("fixture", "x"),
        crate::GameType::PAL3,
        Some(false),
    )
    .unwrap();
    let mut mutable = initial.to_mutable();

    // Direct type37 restore updates metadata only without touching grids or model.
    let grid_before: Vec<_> = (0..8)
        .flat_map(|z| (0..8).map(move |x| (x, z)))
        .map(|p| mutable.grid(0).unwrap().object_at(p))
        .collect();
    let mut saved37 = active37.clone();
    saved37.w24 = 1 << 8;
    let mut exclusions = Vec::new();
    let applied = mutable
        .restore_saved_records(
            ("fixture", "x"),
            &nodes,
            &[ScriptSavedRecord {
                node: &saved37,
                work_state: 0,
            }],
            &mut exclusions,
        )
        .unwrap();
    assert_eq!(applied, vec![0]);
    assert!(mutable.object(0).unwrap().predicate.pass_state);
    let grid_after: Vec<_> = (0..8)
        .flat_map(|z| (0..8).map(move |x| (x, z)))
        .map(|p| mutable.grid(0).unwrap().object_at(p))
        .collect();
    assert_eq!(grid_before, grid_after);

    // Type23 global switch fans out to BOTH active and inactive type37 slots, preserving `active`.
    let switched = mutable
        .apply_type23_global_switch(&nodes, 0, |_slot, _node, _enabled| {
            Ok((wide_box.clone(), 2))
        })
        .unwrap();
    assert_eq!(switched, vec![0, 1]);
    assert!(mutable.object(0).unwrap().predicate.pass_state);
    assert!(mutable.object(0).unwrap().predicate.active);
    assert!(mutable.object(1).unwrap().predicate.pass_state);
    assert!(!mutable.object(1).unwrap().predicate.active);
    // Active type37 with pass_state=true overrides clearance 0 to walkable.
    assert!(mutable.cell(0, 2, 2).unwrap().walkable);
    // Inactive type37 keeps clearance 0 unwalkable even with pass_state=true.
    assert!(!mutable.cell(0, 6, 6).unwrap().walkable);

    // Pose-aware queued Footprint event erases at live pose; pose-less event still fails closed.
    assert!(
        mutable
            .apply_object_event(0, ScriptObjectEvent::Footprint(1))
            .is_err()
    );
    mutable
        .apply_object_event_at_pose(
            0,
            &nodes[0],
            nodes[0].position,
            nodes[0].rotation,
            0.,
            ScriptObjectEvent::Footprint(1),
        )
        .unwrap();
    assert_eq!(mutable.grid(0).unwrap().object_at((2, 2)), None);
}

#[test]
#[ignore = "requires PAL3_SCRIPT_OBJECT_MODEL_SWITCH_ORACLE from original type37/type23 model switch"]
fn model_switch_and_type23_restore_match_original_grids_and_walkability() {
    let native: serde_json::Value = serde_json::from_slice(
        &std::fs::read(std::env::var("PAL3_SCRIPT_OBJECT_MODEL_SWITCH_ORACLE").unwrap()).unwrap(),
    )
    .unwrap();
    let decode_box = |bytes: &[serde_json::Value]| -> ScriptPathBox {
        let raw: Vec<u8> = bytes.iter().map(|v| v.as_u64().unwrap() as u8).collect();
        let f = |i: usize| f32::from_le_bytes(raw[i * 4..(i + 1) * 4].try_into().unwrap());
        let mut transform = radiance::math::Mat44::new_zero();
        for col in 0..4 {
            for row in 0..4 {
                transform[row][col] = f(col * 4 + row);
            }
        }
        ScriptPathBox {
            transform,
            size: Vec3::new(f(16), f(17), f(18)),
        }
    };

    let cases = native["cases"].as_array().unwrap();
    let mut last_shifted: Option<(Vec<ScnNode>, ScriptMutableNavigation, ScriptPathBox)> = None;
    for (case_index, case) in cases.iter().enumerate() {
        let (nodes, initial) = native_initial_fixture_with_global_switch(
            &case["initial"],
            ("fixture", "x"),
            Some(false),
        );
        let mut mutable = initial.to_mutable();
        let old_kind = case["old_kind"].as_u64().unwrap() as u32;
        let enabled = case["enabled"].as_u64().unwrap() as u8;
        let success = case["success"].as_u64().unwrap() != 0;
        let new_box = decode_box(case["new_box"].as_array().unwrap());
        let new_kind = if success { 2 } else { 0 };
        {
            let obj = mutable.object_mut(42).unwrap();
            obj.model_kind = old_kind;
            obj.predicate.pass_state = true; // native 0x7f
        }
        let expected_name = ScriptMutableNavigation::type37_variant_name(&nodes[42].name, enabled);
        assert_eq!(
            format!("x\\{expected_name}"),
            case["events"]
                .as_array()
                .unwrap()
                .iter()
                .find(|e| e["kind"] == "replace")
                .unwrap()["name"]
                .as_str()
                .unwrap()
        );
        let result =
            mutable.apply_type37_model_switch(42, &nodes[42], enabled, new_box.clone(), new_kind);
        if !success {
            // Native 429db0 leaves the stack OBB uninitialized when model_kind == 0;
            // ScriptMutableNavigation fails closed without mutating grids or model state.
            assert!(result.is_err(), "case {case_index} failed load must reject");
            continue;
        }
        result.unwrap();
        assert_eq!(
            mutable.object(42).unwrap().model_kind,
            case["final_kind"].as_u64().unwrap() as u32,
            "case {case_index} final_kind"
        );
        assert_eq!(
            mutable.object(42).unwrap().predicate.pass_state,
            case["final_pass"].as_u64().unwrap() != 0,
            "case {case_index} final_pass"
        );
        for layer in 0..2 {
            for z in 0..8 {
                for x in 0..8 {
                    let index = (z * 8 + x) as usize;
                    let owner = mutable.grid(layer).unwrap().object_at((x, z));
                    assert_eq!(
                        case["grids"][layer][index],
                        owner.unwrap_or(255),
                        "case {case_index} layer {layer} ({x},{z})"
                    );
                    let cell = mutable.cell(layer, x, z).unwrap();
                    assert_eq!(
                        case["walkable"][layer][index], cell.walkable,
                        "case {case_index} layer {layer} ({x},{z}) walkable"
                    );
                }
            }
        }
        if case["shifted"] == true {
            last_shifted = Some((nodes, mutable, new_box));
        }
    }

    // Six type23 global restore fanouts + four direct type37 restores on the final shifted state.
    let (mut nodes, mut mutable, new_box) = last_shifted.unwrap();
    nodes[45].node_type = 37;
    nodes[45].name = "gate.cvd".to_string();
    nodes[45].active = 0;
    {
        let second = mutable.object_mut(45).unwrap();
        second.predicate.kind = 37;
        second.predicate.active = false;
    }
    for (i, g) in native["global_restores"]
        .as_array()
        .unwrap()
        .iter()
        .enumerate()
    {
        let switched = g["switched"].as_u64().unwrap() as u8;
        let expected = g["global_state"].as_u64().unwrap() as u8;
        let slots = mutable
            .apply_type23_global_switch(&nodes, switched, |_slot, node, enabled| {
                assert_eq!(enabled, expected);
                let name = ScriptMutableNavigation::type37_variant_name(&node.name, enabled);
                let kind = if name.ends_with(".cvd") { 3 } else { 2 };
                Ok((new_box.clone(), kind))
            })
            .unwrap();
        assert_eq!(slots, vec![42, 45], "global_restore {i}");
        assert_eq!(
            mutable.object(42).unwrap().predicate.pass_state,
            expected != 0
        );
        assert_eq!(
            mutable.object(45).unwrap().predicate.pass_state,
            expected != 0
        );
        assert!(!mutable.object(45).unwrap().predicate.active);
        for layer in 0..2 {
            for z in 0..8 {
                for x in 0..8 {
                    let index = (z * 8 + x) as usize;
                    let owner = mutable.grid(layer).unwrap().object_at((x, z));
                    assert_eq!(
                        g["grids"][layer][index],
                        owner.unwrap_or(255),
                        "global_restore {i} layer {layer} ({x},{z})"
                    );
                }
            }
        }
    }

    for (i, r) in native["direct_restores"]
        .as_array()
        .unwrap()
        .iter()
        .enumerate()
    {
        let mut saved = nodes[42].clone();
        saved.w24 = 127 << 8;
        mutable.apply_type37_direct_restoration(42, &saved).unwrap();
        assert!(mutable.object(42).unwrap().predicate.pass_state);
        for layer in 0..2 {
            for z in 0..8 {
                for x in 0..8 {
                    let index = (z * 8 + x) as usize;
                    let owner = mutable.grid(layer).unwrap().object_at((x, z));
                    assert_eq!(
                        r["grids"][layer][index],
                        owner.unwrap_or(255),
                        "direct_restore {i} layer {layer} ({x},{z})"
                    );
                }
            }
        }
    }
}

#[test]
fn mutable_navigation_destructor_and_live_visibility_path_search() {
    use super::super::{ScriptObjectQueue, ScriptObjectTask};

    // Blocking type1 object at the center of an 8x8 clearance-2 room.
    let mut blocker = crate::openpal3::scene::mechanism_tests::node(1, 1, u16::MAX);
    blocker.position = Vec3::new(42., 0., 42.);
    blocker.active = 1;
    let model = ScriptLoadedModel {
        kind: 2,
        bounds: Some(ScriptPathBox {
            transform: radiance::math::Mat44::new_identity(),
            size: Vec3::new(12., 12., 36.),
        }),
    };
    let layers = vec![ScriptInitialLayer {
        width: 8,
        height: 8,
        origin: (0., 0.),
        clearances: vec![2; 64],
    }];
    let initial =
        ScriptInitialNavigation::new(&[blocker], &[Some(model)], layers, ("fixture", "x")).unwrap();
    let mut mutable = initial.to_mutable();

    // Active blocker obstructs direct line of sight across (1,3) -> (6,3), but path routes around it.
    assert!(!mutable.line_visible(0, (1, 3), (6, 3)));
    let routed = mutable.find_path(0, (1, 3), (6, 3)).unwrap().unwrap();
    assert!(routed.iter().any(|&(_, z)| z != 3));

    let grid_before: Vec<_> = (0..8)
        .flat_map(|z| (0..8).map(move |x| (x, z)))
        .map(|p| mutable.grid(0).unwrap().object_at(p))
        .collect();
    let mut queue = ScriptObjectQueue::default();
    queue
        .push(ScriptObjectTask::Wait {
            duration: 1.,
            elapsed: 0.,
        })
        .unwrap();
    queue.push(ScriptObjectTask::PassState(1)).unwrap();
    assert_eq!(queue.len(), 2);

    // Native 423880 destructor clears the queue and resets inline metadata without touching grid bytes.
    mutable.destroy_object(0, Some(&mut queue)).unwrap();
    assert!(queue.is_empty());
    let destroyed = mutable.object(0).unwrap();
    assert_eq!(destroyed.model_kind, 0);
    assert!(!destroyed.predicate.active);
    assert_eq!(destroyed.predicate.kind, 0);
    assert!(destroyed.model_box.is_some());
    let grid_after: Vec<_> = (0..8)
        .flat_map(|z| (0..8).map(move |x| (x, z)))
        .map(|p| mutable.grid(0).unwrap().object_at(p))
        .collect();
    assert_eq!(grid_before, grid_after);

    // Retained grid stamps now resolve through raw terrain, restoring direct line of sight & straight path.
    assert!(mutable.line_visible(0, (1, 3), (6, 3)));
    let direct = mutable.find_path(0, (1, 3), (6, 3)).unwrap().unwrap();
    assert!(direct.iter().all(|&(_, z)| z == 3));
}

#[test]
#[ignore = "requires PAL3_SCRIPT_OBJECT_DESTRUCTOR_ORACLE and PAL3_SCRIPT_INITIAL_GRID_ORACLE from original 423880 destructor"]
fn destructor_preserves_grids_clears_queues_and_recovers_raw_terrain() {
    use super::super::{ScriptObjectQueue, ScriptObjectTask};

    let destr: serde_json::Value = serde_json::from_slice(
        &std::fs::read(std::env::var("PAL3_SCRIPT_OBJECT_DESTRUCTOR_ORACLE").unwrap()).unwrap(),
    )
    .unwrap();
    let init: serde_json::Value = serde_json::from_slice(
        &std::fs::read(std::env::var("PAL3_SCRIPT_INITIAL_GRID_ORACLE").unwrap()).unwrap(),
    )
    .unwrap();
    for (case_index, case) in destr["cases"].as_array().unwrap().iter().enumerate() {
        let (nodes, initial) = native_initial_fixture(&init["cases"][2], ("fixture", "x"));
        let mut mutable = initial.to_mutable();
        let slot = case["slot"].as_u64().unwrap() as usize;
        let count = case["count"].as_u64().unwrap() as usize;
        let layer = nodes[slot].nav_layer as u8 as usize;
        mutable
            .grid_mut(layer)
            .unwrap()
            .write_rectangle(&mut [0, 0, 7, 7], slot as u8);
        let mut queue = ScriptObjectQueue::default();
        if count > 0 {
            queue
                .push(ScriptObjectTask::Wait {
                    duration: 1.,
                    elapsed: 0.,
                })
                .unwrap();
            for index in 1..count {
                queue
                    .push(ScriptObjectTask::PassState((index & 1) as u32))
                    .unwrap();
            }
        }
        assert_eq!(queue.len(), count);
        for l in 0..2 {
            for z in 0..8 {
                for x in 0..8 {
                    let index = (z * 8 + x) as usize;
                    let owner = mutable.grid(l).unwrap().object_at((x, z));
                    assert_eq!(
                        case["before"]["grids"][l][index],
                        owner.unwrap_or(255),
                        "case {case_index} before grid layer {l} ({x},{z})"
                    );
                    assert_eq!(
                        case["before"]["walkable"][l][index],
                        mutable.cell(l, x, z).unwrap().walkable,
                        "case {case_index} before walkable layer {l} ({x},{z})"
                    );
                }
            }
        }
        mutable.destroy_object(slot, Some(&mut queue)).unwrap();
        assert_eq!(queue.len(), 0, "case {case_index} queue cleared");
        let after = mutable.object(slot).unwrap();
        assert_eq!(after.model_kind, 0);
        assert!(!after.predicate.active);
        assert_eq!(after.predicate.kind, 0);
        for l in 0..2 {
            for z in 0..8 {
                for x in 0..8 {
                    let index = (z * 8 + x) as usize;
                    let owner = mutable.grid(l).unwrap().object_at((x, z));
                    assert_eq!(
                        case["after"]["grids"][l][index],
                        owner.unwrap_or(255),
                        "case {case_index} after grid layer {l} ({x},{z})"
                    );
                    assert_eq!(
                        case["after"]["walkable"][l][index],
                        mutable.cell(l, x, z).unwrap().walkable,
                        "case {case_index} after walkable layer {l} ({x},{z})"
                    );
                }
            }
        }
    }
}

#[test]
#[ignore = "requires PAL3_SCRIPT_ROLE_PATH_SEARCH_ORACLE from local original path searches"]
fn script_path_matches_original_search_routes() {
    let native: serde_json::Value = serde_json::from_slice(
        &std::fs::read(std::env::var("PAL3_SCRIPT_ROLE_PATH_SEARCH_ORACLE").unwrap()).unwrap(),
    )
    .unwrap();
    let object = |value: &serde_json::Value| {
        value.is_object().then(|| ScriptPathObject {
            active: value["active"].as_u64().unwrap() != 0,
            kind: value["kind"].as_u64().unwrap() as u8,
            pass_state: value["pass_state"].as_u64().unwrap() != 0,
            substate: value["substate"].as_u64().unwrap() as u32,
        })
    };
    if let Some(predicates) = native["predicate"].as_array() {
        for predicate in predicates {
            let cell = ScriptPathCell::from_object(
                predicate["clearance"].as_u64().unwrap() as u8,
                object(predicate),
            );
            for result in predicate["results"].as_array().unwrap() {
                assert_eq!(cell.walkable, result.as_bool().unwrap(), "{predicate}");
            }
        }
    }
    for case in native["cases"].as_array().unwrap() {
        let coord = |value: &serde_json::Value| {
            (
                value[0].as_i64().unwrap() as i32,
                value[1].as_i64().unwrap() as i32,
            )
        };
        let width = case["width"].as_i64().unwrap() as i32;
        let height = case["height"].as_i64().unwrap() as i32;
        let blocked: Vec<_> = case["blocked"]
            .as_array()
            .unwrap()
            .iter()
            .map(coord)
            .collect();
        let clearance = case["clearance"].as_u64().unwrap() as u8;
        let result = find_script_path(coord(&case["start"]), coord(&case["end"]), |p| {
            (p.0 >= 0 && p.0 < width && p.1 >= 0 && p.1 < height).then(|| {
                let clearance = if blocked.contains(&p) {
                    0
                } else {
                    case["clearances"][p.1 as usize][p.0 as usize]
                        .as_u64()
                        .map_or(clearance, |value| value as u8)
                };
                let cell = if p == coord(&case["end"]) {
                    ScriptPathCell::from_object(clearance, object(&case["object"]))
                } else {
                    ScriptPathCell::from_object(clearance, None)
                };
                if case["object"].is_object() && p == coord(&case["end"]) {
                    assert_eq!(cell.walkable, case["target_walkable"] == true, "{case}");
                }
                cell
            })
        })
        .unwrap();
        assert_eq!(result.is_some(), case["result"] == 1, "{case}");
        if let Some(result) = result {
            let cell = case["cell_size"].as_f64().unwrap();
            let expected: Vec<_> = case["points"]
                .as_array()
                .unwrap()
                .iter()
                .map(|p| {
                    (
                        (p[0].as_f64().unwrap() / cell - 0.5) as i32,
                        (p[2].as_f64().unwrap() / cell - 0.5) as i32,
                    )
                })
                .collect();
            assert_eq!(result, expected, "{case}");
        }
    }
}
