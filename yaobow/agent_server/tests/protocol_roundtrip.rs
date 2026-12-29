//! Round-trip tests for the agent_server wire protocol.

use agent_server::protocol::{
    AgentCommand, AgentError, AgentErrorKind, AgentResponse, AxisInputParams, DialogSnapshot,
    FastForwardParams, KeyAction, KeyInputParams, LogRecordPayload, LogTailParams, LogTailResponse,
    NameParams, NpcEntry, ObjectEntry, PartyMember, RigidAtomicSource, SceneObjectsResponse,
    SceneTriggersResponse, ScreenshotResponse, ScriptEvalParams, ScriptEvalResponse,
    ScriptGlobalsParams, ScriptGlobalsResponse, SlotParams, StateSnapshot, StepTimeParams,
    TeleportParams, TriggerEntry,
};

fn roundtrip_command(cmd: &AgentCommand) {
    let json = serde_json::to_string(cmd).expect("serialize");
    let back: AgentCommand = serde_json::from_str(&json).expect("deserialize");
    let json2 = serde_json::to_string(&back).expect("re-serialize");
    assert_eq!(json, json2, "command JSON did not round-trip: {json}");
}

fn roundtrip_response(resp: &AgentResponse) {
    let json = serde_json::to_string(resp).expect("serialize");
    let back: AgentResponse = serde_json::from_str(&json).expect("deserialize");
    let json2 = serde_json::to_string(&back).expect("re-serialize");
    assert_eq!(json, json2, "response JSON did not round-trip: {json}");
}

#[test]
fn rigid_capture_distinguishes_unknown_secondary_flags_from_an_explicit_value() {
    let legacy = serde_json::json!({
        "clump_index": 0, "atomic_index": 0, "frame_index": 2, "geometry_index": 0,
        "authored_flags": 0x0402_0080,
    });
    let mut source: RigidAtomicSource = serde_json::from_value(legacy.clone()).unwrap();
    assert_eq!(source.authored_secondary_flags, None);
    assert_eq!(serde_json::to_value(&source).unwrap(), legacy);

    for flags in [0, 8] {
        source.authored_secondary_flags = Some(flags);
        let json = serde_json::to_value(&source).unwrap();
        assert_eq!(json["authored_secondary_flags"], flags);
        let decoded: RigidAtomicSource = serde_json::from_value(json).unwrap();
        assert_eq!(decoded.authored_secondary_flags, Some(flags));
    }
}

#[test]
fn every_command_roundtrips() {
    let cases = [
        AgentCommand::GetState,
        AgentCommand::KeyInput(KeyInputParams {
            key: "F".into(),
            action: KeyAction::Tap,
        }),
        AgentCommand::AxisInput(AxisInputParams {
            axis: "LeftStickX".into(),
            value: -0.5,
        }),
        AgentCommand::TeleportPlayer(TeleportParams {
            player: 0,
            pos: [1.0, 2.0, 3.0],
        }),
        AgentCommand::AdvanceDialog,
        AgentCommand::PauseTime,
        AgentCommand::ResumeTime,
        AgentCommand::StepTime(StepTimeParams {
            frames: 30,
            dt: Some(0.016),
        }),
        AgentCommand::StepTime(StepTimeParams {
            frames: 1,
            dt: None,
        }),
        AgentCommand::FastForward(FastForwardParams { on: true }),
        AgentCommand::SaveSlot(SlotParams { slot: 1 }),
        AgentCommand::LoadSlot(SlotParams { slot: 2 }),
        AgentCommand::LogTail(LogTailParams {
            after_seq: 42,
            n: Some(100),
        }),
        AgentCommand::Screenshot,
        AgentCommand::ScriptEval(ScriptEvalParams {
            function: "giAddMoney".into(),
            args: vec![serde_json::json!(100)],
        }),
        AgentCommand::GetSceneTriggers,
        AgentCommand::GetSceneObjects,
        AgentCommand::GetActorPoses,
        AgentCommand::SetCaptureProducerIndex(agent_server::protocol::DebugCameraParams {
            enabled: true,
        }),
        AgentCommand::GetScriptGlobals(ScriptGlobalsParams {
            start: 0,
            limit: None,
        }),
        AgentCommand::GetScriptGlobals(ScriptGlobalsParams {
            start: 4,
            limit: Some(16),
        }),
        AgentCommand::FireSceneTrigger(agent_server::protocol::FireTriggerParams {
            name: "ev01".into(),
            wait_until_idle: false,
            collect_trace: false,
            timeout_ms: None,
        }),
        AgentCommand::InteractObject(NameParams {
            name: "npc_lingsha".into(),
        }),
        AgentCommand::ChooseDialog(agent_server::protocol::DialogChooseParams { index: 2 }),
        AgentCommand::ChooseWorldMap(agent_server::protocol::WorldMapChooseParams {
            scene: "M02".into(),
            block: "1".into(),
        }),
        AgentCommand::GetPerfMetrics,
        AgentCommand::SetDebugCamera(agent_server::protocol::DebugCameraParams { enabled: true }),
        AgentCommand::GetCombatState,
        AgentCommand::StartCombat(agent_server::protocol::CombatStartParams {
            scene: Some("m01".into()),
            monsters: vec![401, 401],
            bgm: Some("PI01".into()),
            allow_flee: Some(true),
            auto_fight: Some(false),
            seed: Some(12345),
        }),
        AgentCommand::CombatAction(agent_server::protocol::CombatActionParams {
            action: "attack".into(),
            actor_id: Some(1),
            target_id: Some(4),
            id: None,
        }),
        AgentCommand::SetCamera(agent_server::protocol::CameraPoseParams {
            eye: [10.0, 20.0, 30.0],
            target: [1.0, 2.0, 3.0],
        }),
    ];
    for c in &cases {
        roundtrip_command(c);
    }
}

#[test]
fn mouse_actions_accept_named_buttons_optional_positions_and_defaults() {
    for params in [
        r#"{"action":"move","x":120,"y":240}"#,
        r#"{"action":"click","x":120,"y":240}"#,
        r#"{"action":"down","button":"right"}"#,
        r#"{"action":"up","button":"middle"}"#,
        r#"{"action":"scroll","delta_y":-2,"delta_x":1}"#,
        r#"{"action":"reset"}"#,
    ] {
        let params: agent_server::protocol::MouseInputParams =
            serde_json::from_str(params).unwrap();
        roundtrip_command(&AgentCommand::MouseInput(params));
    }
    let params: agent_server::protocol::MouseInputParams =
        serde_json::from_str(r#"{"action":"click"}"#).unwrap();
    assert_eq!(params.button, agent_server::protocol::MouseButton::Left);
    assert!(
        serde_json::from_str::<agent_server::protocol::MouseInputParams>(
            r#"{"action":"click","button":"unknown"}"#
        )
        .is_err()
    );
}

#[test]
fn every_response_roundtrips() {
    let cases = [
        AgentResponse::Ok,
        AgentResponse::State(StateSnapshot {
            frame: 7,
            scene: "q01".into(),
            block: "q01_01".into(),
            leader: 2,
            leader_pos: [1.0, 2.0, 3.0],
            party: vec![PartyMember {
                slot: 0,
                level: 10,
                hp: 320,
                max_hp: 400,
                mp: 80,
                max_mp: 100,
                in_team: true,
            }],
            money: 1234,
            quest_percentage: 33,
            dialog: DialogSnapshot {
                open: true,
                text: "hi".into(),
                avatar: "left".into(),
                choices: vec!["yes".into(), "no".into()],
            },
            fast_forward: false,
            paused: true,
            pending_steps: Some(0),
            current_script_fn: Some("q01_01_main".into()),
            script_running: true,
            movie_playing: false,
            fps: 60.0,
            dt: 0.0167,
            inventory: vec![agent_server::protocol::InventoryEntry { id: 101, count: 3 }],
            world_map_open: true,
            menu_tab: Some(1),
            debug_camera: true,
            camera_eye: [10.0, 20.0, 30.0],
            camera_target: [1.0, 2.0, 3.0],
            leap_zone_contact: Some(true),
        }),
        AgentResponse::ActorPoses(agent_server::protocol::ActorPosesSnapshot {
            frame: 7,
            scene: "mingzhou".into(),
            actors: Vec::new(),
            shushan_recovery_replay: None,
            shushan_skin_packets: vec![agent_server::protocol::ShushanSkinPacket {
                actor_id: 201,
                role_id: 592,
                lead_atomic: 0,
                flags: 0x1602_0000,
                point: [4531.0, 5.2, 2492.0],
                distance: 221.7,
                immediate_atomics: vec![3, 1],
                replay_atomics: vec![0, 2],
            }],
            shushan_map_rigids: vec![agent_server::protocol::ShushanMapRigidSource {
                record_index: 67,
                node_id: 65,
                role_id: 11809,
                loaded: false,
                meshes: Vec::new(),
            }],
            shushan_map_sprites: vec![agent_server::protocol::ShushanMapSpriteSource {
                record_index: 72,
                attachment_index: 1,
                node_id: 76,
                role_id: 11063,
                particle_id: 1400,
                appends: Some(false),
                emitter: None,
            }],
            shushan_recovery_particles: vec![agent_server::protocol::ShushanRecoveryParticle {
                particle_id: 2175,
                origin: [546.0, 39.05, 2232.0],
                visible: true,
                emitting: true,
                live_particles: 29,
                main_draws: vec![agent_server::protocol::ShushanParticleDraw {
                    bucket: "transparent".into(),
                    bucket_index: 18,
                    index_count: 600,
                    material_blend: "Additive".into(),
                    material_depth: "TestOnlyLessEqual".into(),
                    material_cull: "None".into(),
                }],
                cull_sample: Some(agent_server::protocol::ShushanParticleCullSample {
                    world_bounds: ([540.0, 30.0, 2225.0], [552.0, 48.0, 2240.0]),
                    intersects_main_frustum: true,
                }),
            }],
        }),
        AgentResponse::Log(LogTailResponse {
            next_seq: 7,
            dropped: true,
            records: vec![LogRecordPayload {
                seq: 6,
                ts: None,
                level: "info".into(),
                target: "shared::openpal4".into(),
                msg: "hi".into(),
            }],
        }),
        AgentResponse::Screenshot(ScreenshotResponse {
            width: 640,
            height: 360,
            encoded: false,
            rgba: Vec::new(),
        }),
        AgentResponse::Script(ScriptEvalResponse {
            function: "giAddMoney".into(),
            result: Some(serde_json::json!(null)),
        }),
        AgentResponse::SceneTriggers(SceneTriggersResponse {
            scene: "q01".into(),
            block: "01".into(),
            triggers: vec![TriggerEntry {
                name: "ev01".into(),
                function: "q01_01_to_q01_02".into(),
                center: [1.0, 2.0, 3.0],
                half_size: [5.0, 5.0, 5.0],
                shape: "box".into(),
            }],
        }),
        AgentResponse::SceneObjects(SceneObjectsResponse {
            scene: "q01".into(),
            block: "01".into(),
            npcs: vec![NpcEntry {
                name: "lingsha".into(),
                position: [0.0, 0.0, 0.0],
                visible: true,
                talk_function: "func4001".into(),
            }],
            objects: vec![ObjectEntry {
                name: "chest1".into(),
                kind: "get_item".into(),
                position: [10.0, 0.0, 5.0],
                visible: true,
                active: false,
                research_function: "q01_01_examine_chest".into(),
            }],
        }),
        AgentResponse::ScriptGlobals(ScriptGlobalsResponse {
            len: 256,
            start: 0,
            globals: vec![1, 2, 3, 4],
            named: vec![agent_server::protocol::NamedGlobal {
                name: "g_plot_flag".into(),
                value: serde_json::json!(3.0),
            }],
        }),
        AgentResponse::PerfMetrics(agent_server::protocol::PerfMetricsResponse {
            enabled: true,
            metrics: vec![
                agent_server::protocol::PerfMetric::Timing {
                    name: "engine.scene_render_total_ns".into(),
                    calls: 600,
                    avg_ns: 1_000_000,
                    max_ns: 5_000_000,
                },
                agent_server::protocol::PerfMetric::Counter {
                    name: "engine.scene_update_total_ns".into(),
                    frame: 120,
                    total: 7_200,
                },
                agent_server::protocol::PerfMetric::Gauge {
                    name: "vulkan.dub.allocated_slots".into(),
                    last: 1487,
                    max: 14523,
                },
            ],
        }),
        AgentResponse::Error(AgentError {
            kind: AgentErrorKind::Conflict,
            message: "step while running".into(),
        }),
    ];
    for r in &cases {
        roundtrip_response(r);
    }
}

#[test]
fn unknown_response_variant_via_tag_layout_is_rejected() {
    // Ensures we use the externally-tagged layout (tag = type, content
    // = data) — pickleing an unknown tag must fail closed.
    let bad = r#"{"type":"who_knows","data":{}}"#;
    let err = serde_json::from_str::<AgentResponse>(bad).unwrap_err();
    let s = err.to_string();
    assert!(s.contains("unknown variant"), "got: {s}");
}
