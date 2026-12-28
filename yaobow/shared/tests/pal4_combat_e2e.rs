#![cfg(feature = "pal4")]

use std::path::PathBuf;
use std::rc::Rc;

use binrw::BinRead;
use common::store_ext::StoreExt2;
use fileformats::npc::MonsterInfoFile;
use mini_fs::StoreExt;
use packfs::init_virtual_fs;
use shared::openpal4::{
    combat::{
        BattleConfig, BattleOutcome, BattlePhase, BattleSettlement, BattleSimulation,
        CombatCommand, CombatGrade, CombatSide, catalog::CombatCatalog,
    },
    gameplay::GameplayCatalog,
    session::Pal4Session,
    states::persistent_state::Pal4PersistentState,
};

fn pal4_asset_root() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("PAL4_ASSET_ROOT") {
        let pb = PathBuf::from(p);
        if pb.join("gamedata").exists() {
            return Some(pb);
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        let pb = PathBuf::from(home).join("data/PAL4");
        if pb.join("gamedata").exists() {
            return Some(pb);
        }
    }
    None
}

#[test]
fn pal4_scripted_vip_replaces_and_clears_by_exact_signed_id() {
    let session = Pal4Session::new();
    for (updates, expected) in [
        ([2597, 2599], Some(2599)),
        ([2597, i32::MIN], Some(i32::MIN)),
        ([2597, 0], None),
    ] {
        session.add_staged_combat_monster(2599, 0);
        session.add_staged_combat_monster(2597, 1);
        for id in updates {
            session.config_staged_combat_vip_monster(id);
        }
        session.config_staged_combat_param(true, 3, 2599, 0);
        session.start_staged_combat("m19".into());

        let request = session.take_pending_battle().unwrap();
        assert_eq!(request.config.vip_monster_id, expected);
        assert_eq!(request.config.round_limit_monster_id, 2599);
        assert_eq!(request.monsters.len(), 2);
    }
}

#[test]
fn pal4_scripted_combat_empty_overrides_clear_independently() {
    let session = Pal4Session::new();
    for (clear, expected) in [
        (
            Pal4Session::config_staged_combat_bgm as fn(&Pal4Session, String),
            [None, Some("CA49"), Some("CA50")],
        ),
        (
            Pal4Session::config_staged_combat_camera,
            [Some("PI01"), None, Some("CA50")],
        ),
        (
            Pal4Session::config_staged_combat_ground_camera,
            [Some("PI01"), Some("CA49"), None],
        ),
    ] {
        session.add_staged_combat_monster(401, 0);
        session.config_staged_combat_bgm("PI01".into());
        session.config_staged_combat_camera("CA49".into());
        session.config_staged_combat_ground_camera("CA50".into());
        clear(&session, String::new());
        assert!(session.start_staged_combat("m01".into()));
        let config = session.take_pending_battle().unwrap().config;
        assert_eq!(
            [
                config.bgm.as_deref(),
                config.camera.as_deref(),
                config.ground_camera.as_deref(),
            ],
            expected
        );
    }
}

#[test]
fn pal4_session_combat_staging_and_generation_lifecycle() {
    let session = Pal4Session::new();
    assert_eq!(session.combat_generation(), 0);
    assert!(!session.has_pending_battle());

    session.add_staged_combat_monster(401, 0);
    session.add_staged_combat_monster(402, 1);
    session.config_staged_combat_param(false, 3, 401, 2);
    session.config_staged_combat_bgm("PI01".to_string());
    session.config_staged_combat_camera("cam01".to_string());
    session.config_staged_combat_vip_monster(401);

    session.start_staged_combat("m01".to_string());
    assert!(session.has_pending_battle());

    let req = session.take_pending_battle().expect("pending battle");
    assert_eq!(req.config.combat_scene, "m01");
    assert_eq!(req.config.bgm.as_deref(), Some("PI01"));
    assert_eq!(req.config.camera.as_deref(), Some("cam01"));
    assert_eq!(req.config.vip_monster_id, Some(401));
    assert!(req.config.allow_defeat_continue);
    assert_eq!(req.config.round_limit, 3);
    assert_eq!(req.config.round_limit_monster_id, 401);
    assert_eq!(req.config.round_limit_outcome, 2);
    assert_eq!(
        req.monsters,
        vec![
            shared::openpal4::combat::EncounterMonster::new(401, 0),
            shared::openpal4::combat::EncounterMonster::new(402, 1),
        ]
    );

    let dummy_settlement = BattleSettlement {
        outcome: BattleOutcome::Victory,
        score: 240,
        grade: CombatGrade::Special,
        total_base_exp: 500,
        exp_per_role: [(0, 500)].into_iter().collect(),
        pre_exp_per_role: [(0, 0)].into_iter().collect(),
        level_ups: vec![(0, 1, 2)],
        learned_skills: vec![],
        money_gained: 80,
        items_gained: vec![],
        grade_bonus_items: vec![],
        grade_bonus_item: None,
        defeated_monster_ids: vec![401, 402],
    };
    session.finish_battle(
        BattleOutcome::Victory,
        dummy_settlement,
        vec!["mst_01".to_string()],
    );

    assert_eq!(session.combat_generation(), 1);
    assert_eq!(session.last_battle_outcome(), Some(BattleOutcome::Victory));
    assert_eq!(
        session.take_completed_encounter_monsters(),
        Some((vec!["mst_01".to_string()], BattleOutcome::Victory))
    );
    assert!(session.take_completed_encounter_monsters().is_none());
}

#[test]
fn pal4_real_assets_mst_encounter_through_settlement() {
    let Some(root) = pal4_asset_root() else {
        return;
    };
    let vfs = init_virtual_fs(&root, None);
    let gameplay = Rc::new(GameplayCatalog::load(&vfs).expect("load GameplayCatalog"));
    let combat = Rc::new(CombatCatalog::load(&vfs).expect("load CombatCatalog"));

    // Parse real m01/1/mstInfo.mst field monster placement file.
    let mut reader = std::io::BufReader::new(
        vfs.open("/gamedata/scenedata/m01/1/mstInfo.mst")
            .expect("open m01/1/mstInfo.mst"),
    );
    let mst_file = MonsterInfoFile::read(&mut reader).expect("parse mstInfo.mst");
    let first_mst = mst_file
        .data
        .iter()
        .find(|m| !m.monster_ids.is_empty())
        .expect("at least one monster group in m01/1");

    // Verify CombatWorld/m01.cpk BSP is mounted in VFS (`/m01/M01/M01.bsp`).
    assert!(
        vfs.exists(&"/gamedata/PALWorld/CombatWorld/m01/M01/M01.bsp")
            || vfs.exists(&"/gamedata/PALWorld/CombatWorld/m01/m01/m01.bsp")
            || vfs.exists(&"/gamedata/PALWorld/CombatWorld/m01/M01.bsp"),
        "expected CombatWorld m01/M01/M01.bsp in VFS"
    );

    let mut state = Pal4PersistentState::new("OpenPAL4".to_string());
    state.set_in_team(0, true);
    state.set_in_team(1, true);
    {
        let p0 = state.player_mut(0);
        p0.level = 15;
        p0.hp = 999;
        p0.mp = 200;
    }
    {
        let p1 = state.player_mut(1);
        p1.level = 15;
        p1.hp = 999;
        p1.mp = 200;
    }

    let monster_ids: Vec<i32> = first_mst.monster_ids.iter().copied().take(3).collect();
    let config = BattleConfig {
        combat_scene: "m01".to_string(),
        rng_seed: 0x4242_1337,
        ..BattleConfig::default()
    };

    let mut sim = BattleSimulation::from_party_and_monsters(
        gameplay.clone(),
        combat.clone(),
        &state,
        &monster_ids,
        config,
    )
    .expect("build BattleSimulation from real mstInfo monsters");

    let mut steps = 0;
    while sim.outcome() == BattleOutcome::Ongoing && steps < 400 {
        steps += 1;
        let _ = sim.tick(250.0);
        if let BattlePhase::AwaitingPlayerCommand(actor_id) = sim.phase {
            if let Some(target) = sim.alive_ids(CombatSide::Enemy).into_iter().next() {
                let _ = sim.submit_command(actor_id, CombatCommand::Attack { target });
            }
        }
    }

    assert_eq!(
        sim.outcome(),
        BattleOutcome::Victory,
        "Lv15 party should defeat m01 field monsters"
    );

    let mut settlement = BattleSettlement::compute(&mut sim);
    assert!(settlement.total_base_exp > 0);
    let money_before = state.money();
    let exp_before = state.player(0).unwrap().experience;
    settlement.apply_to_persistent_state(&sim, &mut state, &gameplay);
    assert!(state.money() >= money_before);
    let p0_after = state.player(0).unwrap();
    assert!(p0_after.experience > exp_before || p0_after.level > 15);
    assert!(!settlement.defeated_monster_ids.is_empty());
}

#[test]
fn pal4_sneak_attack_and_chain_wave_lifecycle() {
    let Some(root) = pal4_asset_root() else {
        return;
    };
    let vfs = init_virtual_fs(&root, None);
    let gameplay = Rc::new(GameplayCatalog::load(&vfs).expect("load GameplayCatalog"));
    let combat = Rc::new(CombatCatalog::load(&vfs).expect("load CombatCatalog"));

    let mut state = Pal4PersistentState::new("OpenPAL4".to_string());
    state.set_in_team(0, true);
    {
        let p0 = state.player_mut(0);
        p0.level = 20;
        p0.hp = 1200;
        p0.mp = 200;
    }

    // Pick a real low-level monster ID from CombatCatalog.
    let mid = *combat
        .monsters
        .iter()
        .find(|(_, m)| !m.is_boss && m.level > 0 && m.level <= 5)
        .expect("low-level monster")
        .0;

    let config = BattleConfig {
        combat_scene: "m01".to_string(),
        advantage: shared::openpal4::combat::EncounterAdvantage::PlayerSneak,
        chain_waves: vec![vec![mid]],
        rng_seed: 0x1122_3344,
        ..BattleConfig::default()
    };

    let mut sim = BattleSimulation::from_party_and_monsters(
        gameplay.clone(),
        combat.clone(),
        &state,
        &[mid],
        config,
    )
    .expect("build chain battle");

    // PlayerSneak (`cbActionSequence::initATB` `0x5280b6..0x528101`):
    // party starts at full ATB (`1.0` = `64.0f`), enemies keep their normal initial ATB (not zeroed).
    let p_atb = sim
        .combatants
        .iter()
        .find(|c| c.side == CombatSide::Player)
        .unwrap()
        .atb_progress;
    let e_atb = sim
        .combatants
        .iter()
        .find(|c| c.side == CombatSide::Enemy)
        .unwrap()
        .atb_progress;
    assert_eq!(p_atb, 1.0, "expected sneak player ATB == 1.0");
    assert!(
        e_atb > 0.0 && e_atb < 1.0,
        "expected sneak enemy ATB to keep normal initial ATB in (0, 1), got {e_atb}"
    );
    assert_eq!(sim.total_waves, 2);
    assert_eq!(sim.current_wave, 1);

    let mut saw_wave2 = false;
    let mut steps = 0;
    while sim.outcome() == BattleOutcome::Ongoing && steps < 400 {
        steps += 1;
        let evs = sim.tick(100.0);
        if evs.iter().any(|e| {
            matches!(
                e,
                shared::openpal4::combat::CombatEvent::WaveStarted { wave_index: 2, .. }
            )
        }) {
            saw_wave2 = true;
        }
        if let BattlePhase::AwaitingPlayerCommand(actor_id) = sim.phase {
            if let Some(target) = sim.alive_ids(CombatSide::Enemy).into_iter().next() {
                if let Ok(cmd_evs) = sim.submit_command(actor_id, CombatCommand::Attack { target })
                {
                    if cmd_evs.iter().any(|e| {
                        matches!(
                            e,
                            shared::openpal4::combat::CombatEvent::WaveStarted {
                                wave_index: 2,
                                ..
                            }
                        )
                    }) {
                        saw_wave2 = true;
                    }
                }
            }
        }
    }

    assert!(
        saw_wave2,
        "expected chain battle to emit WaveStarted for wave 2"
    );
    assert_eq!(sim.current_wave, 2);
    assert_eq!(sim.outcome(), BattleOutcome::Victory);
    let settlement = BattleSettlement::compute(&mut sim);
    assert_eq!(
        settlement.defeated_monster_ids.len(),
        2,
        "settlement should include defeated monsters from both waves"
    );
}

#[test]
fn pal4_vip_monster_and_reserve_swap_lifecycle() {
    let Some(root) = pal4_asset_root() else {
        return;
    };
    let vfs = init_virtual_fs(&root, None);
    let gameplay = Rc::new(GameplayCatalog::load(&vfs).expect("load GameplayCatalog"));
    let combat = Rc::new(CombatCatalog::load(&vfs).expect("load CombatCatalog"));

    let mut state = Pal4PersistentState::new("OpenPAL4".to_string());
    // Put 4 party members in team so slot 3 becomes reserve.
    for slot in 0..4 {
        state.set_in_team(slot, true);
        let p = state.player_mut(slot);
        p.level = 12;
        p.hp = 800;
        p.mp = 150;
    }

    // Pick two distinct monsters: one VIP, one add.
    let mut ids: Vec<i32> = combat
        .monsters
        .iter()
        .filter(|(_, m)| !m.is_boss && m.level > 0 && m.level <= 8)
        .map(|(&id, _)| id)
        .collect();
    ids.sort_unstable();
    assert!(ids.len() >= 2, "expected at least 2 monsters in Pal4db.db");
    let vip_id = ids[0];
    let add_id = ids[1];

    let config = BattleConfig {
        combat_scene: "m01".to_string(),
        vip_monster_id: Some(vip_id),
        rng_seed: 0x5566_7788,
        ..BattleConfig::default()
    };

    let mut sim = BattleSimulation::from_party_and_monsters(
        gameplay,
        combat,
        &state,
        &[vip_id, add_id],
        config,
    )
    .expect("build VIP battle");

    assert_eq!(
        sim.reserve.len(),
        1,
        "4th party member should start in reserve"
    );

    // Advance until first player turn and test mid-battle reserve swap.
    let mut swapped = false;
    for _ in 0..200 {
        let _ = sim.tick(100.0);
        if let BattlePhase::AwaitingPlayerCommand(actor_id) = sim.phase {
            let reserve_slot = sim.reserve[0].role_slot;
            let evs = sim
                .submit_command(
                    actor_id,
                    CombatCommand::Swap {
                        reserve_role_slot: reserve_slot,
                        out_actor: None,
                    },
                )
                .expect("swap command");
            assert!(
                evs.iter().any(|e| matches!(
                    e,
                    shared::openpal4::combat::CombatEvent::MemberSwapped { .. }
                )),
                "expected MemberSwapped event"
            );
            swapped = true;
            break;
        }
    }
    assert!(swapped, "expected to execute reserve swap");

    // Defeat only the VIP monster while leaving the add alive: battle must end in Victory.
    let vip_cid = sim
        .combatants
        .iter()
        .find(|c| c.side == CombatSide::Enemy && c.monster_id == Some(vip_id))
        .expect("VIP combatant")
        .id;
    let add_cid = sim
        .combatants
        .iter()
        .find(|c| c.side == CombatSide::Enemy && c.monster_id == Some(add_id))
        .expect("add combatant")
        .id;
    sim.combatant_mut(vip_cid).unwrap().hp = 0;
    assert!(sim.combatant(add_cid).unwrap().alive());
    assert_eq!(
        sim.outcome(),
        BattleOutcome::Victory,
        "defeating VIP monster must immediately win even with adds alive"
    );
}

#[test]
fn pal4_forbidden_skill_and_midbattle_dialogue_hooks() {
    use shared::openpal4::combat::{
        CombatEvent, CombatTarget, MidBattleCondition, MidBattleTrigger,
    };

    let Some(root) = pal4_asset_root() else {
        return;
    };
    let vfs = init_virtual_fs(&root, None);
    let gameplay = Rc::new(GameplayCatalog::load(&vfs).expect("load GameplayCatalog"));
    let combat = Rc::new(CombatCatalog::load(&vfs).expect("load CombatCatalog"));

    let mut state = Pal4PersistentState::new("OpenPAL4".to_string());
    state.set_in_team(0, true);
    let magic_id = *gameplay
        .magics
        .keys()
        .next()
        .expect("at least one magic in Pal4db.db");
    {
        let p = state.player_mut(0);
        p.level = 10;
        p.hp = 600;
        p.mp = 200;
    }
    // Simulate `giPlayerForbidenSkill(0, magic_id, true)`.
    state.set_player_forbidden_skill(0, magic_id, true);
    assert!(state.is_skill_forbidden(0, magic_id));

    let monster_id = *combat
        .monsters
        .keys()
        .next()
        .expect("at least one monster in Pal4db.db");

    let config = BattleConfig {
        combat_scene: "m01".to_string(),
        forbidden_skills: state.forbidden_skills().clone(),
        mid_battle_triggers: vec![MidBattleTrigger {
            condition: MidBattleCondition::BattleStart,
            speaker: "云天河".to_string(),
            text: "小心，这妖怪不简单！".to_string(),
            fired: false,
        }],
        rng_seed: 0x1122_3344,
        ..BattleConfig::default()
    };

    let mut sim =
        BattleSimulation::from_party_and_monsters(gameplay, combat, &state, &[monster_id], config)
            .expect("build battle with mid-battle hook");
    sim.combatants[0].magics.push(magic_id);

    // First tick fires BattleStart dialogue and pauses ATB.
    let evs = sim.tick(100.0);
    assert!(
        evs.iter().any(|e| matches!(
            e,
            CombatEvent::MidBattleDialogue { speaker, .. } if speaker == "云天河"
        )),
        "expected MidBattleDialogue on BattleStart"
    );
    assert!(sim.active_dialogue.is_some());
    let atb_before = sim.combatants[0].atb_progress;
    let _ = sim.tick(500.0);
    assert_eq!(
        sim.combatants[0].atb_progress, atb_before,
        "ATB must stay paused while mid-battle dialogue is active"
    );

    // Dismissing dialogue resumes ATB until player turn.
    sim.dismiss_dialogue();
    assert!(sim.active_dialogue.is_none());

    let mut tested_forbidden = false;
    for _ in 0..200 {
        let _ = sim.tick(100.0);
        if let BattlePhase::AwaitingPlayerCommand(actor_id) = sim.phase {
            let res = sim.submit_command(
                actor_id,
                CombatCommand::Magic {
                    magic_id,
                    target: CombatTarget::AllEnemies,
                },
            );
            assert!(
                res.is_err(),
                "forbidden magic must be rejected by submit_command"
            );
            tested_forbidden = true;
            break;
        }
    }
    assert!(
        tested_forbidden,
        "expected to test forbidden skill on player turn"
    );
}
