use crate::{
    as_params,
    scripting::angelscript::{ContinuationState, ScriptVm},
};

use super::{Pal4FunctionState, get_str};
use crate::openpal4::{
    combat::battle::MAX_ENEMIES,
    gameplay::GameplayCatalog,
    rewards,
    session::Pal4Session,
    states::{
        self,
        persistent_state::{PLAYER_COUNT, Pal4PersistentState},
    },
    vm_context::Pal4VmContext,
};

pub(super) fn add_combat_monster(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, monster_id: i32, monster_slot: i32);
    log::info!(
        "giAddCombatMonster: monster_id={} slot={}",
        monster_id,
        monster_slot
    );
    // Retail defers negative slots and slots at or above MAX_ENEMIES.
    let slot = usize::try_from(monster_slot).unwrap_or(MAX_ENEMIES);
    vm.vm_context
        .session()
        .add_staged_combat_monster(monster_id, slot);
    Pal4FunctionState::Completed
}

pub(super) fn config_combat_param(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    // Original `pal4_dump.exe` (`0x005d3410` -> `0x005786d0` -> `0x0057b5e0` & `0x0058a11f`):
    // `void giConfigCombatParam(bool bMustWin, int nRoundLimit, int nMonsterId, int nEndResult)`
    // - `bMustWin == false` allows story continuation on defeat (`allow_defeat_continue`).
    // - When `nRoundLimit > 0`, after enemy `nMonsterId` finishes round `nRoundLimit`,
    //   combat ends immediately with `nEndResult` (`0 = Defeat`, `1 = Victory`, `2 = Fled`).
    as_params!(
        vm,
        must_win: i32,
        round_limit: i32,
        round_limit_monster_id: i32,
        round_limit_outcome: i32
    );
    vm.vm_context.session().config_staged_combat_param(
        must_win & 0xff != 0,
        round_limit,
        round_limit_monster_id,
        round_limit_outcome,
    );
    Pal4FunctionState::Completed
}

pub(super) fn config_combat_bgm(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, bgm_str: i32);
    if let Some(bgm) = get_str(vm, bgm_str as usize) {
        vm.vm_context.session().config_staged_combat_bgm(bgm);
    }
    Pal4FunctionState::Completed
}

pub(super) fn config_combat_camera(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, camera_str: i32);
    if let Some(cam) = get_str(vm, camera_str as usize) {
        vm.vm_context.session().config_staged_combat_camera(cam);
    }
    Pal4FunctionState::Completed
}

pub(super) fn start_combat(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, combat_scene_str: i32);
    let combat_scene = get_str(vm, combat_scene_str as usize).unwrap_or_default();
    let baseline = vm.vm_context.session().combat_generation();
    log::info!("giStartCombat: combat_scene='{combat_scene}' (baseline={baseline})");
    if !vm.vm_context.session().start_staged_combat(combat_scene) {
        log::debug!("giStartCombat: no staged monsters");
        return Pal4FunctionState::Completed;
    }
    Pal4FunctionState::Yield(Box::new(move |vm, _delta_sec| {
        if vm.vm_context.session().combat_generation() == baseline {
            return ContinuationState::Loop;
        }
        ContinuationState::Completed
    }))
}

pub(super) fn add_property(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, property_id: i32, property_value: i32, show_notice: i32);
    vm.vm_context.change_reward(
        rewards::Reward::Property(property_id, property_value, false),
        show_notice as u8 != 0,
    );
    Pal4FunctionState::Completed
}

pub(super) fn del_property(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, property_id: i32, property_value: i32, show_notice: i32);
    vm.vm_context.change_reward(
        rewards::Reward::Property(property_id, property_value, true),
        show_notice as u8 != 0,
    );
    Pal4FunctionState::Completed
}

pub(super) fn player_in_team(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, player_id: i32, feedback: i32);
    change_player_team(&mut vm.vm_context, player_id, true, feedback);
    Pal4FunctionState::Completed
}

pub(super) fn player_out_team(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, player_id: i32, feedback: i32);
    change_player_team(&mut vm.vm_context, player_id, false, feedback);
    Pal4FunctionState::Completed
}

fn change_player_team(context: &mut Pal4VmContext, player_id: i32, joining: bool, feedback: i32) {
    let host = if joining {
        "giPlayerInTeam"
    } else {
        "giPlayerOutTeam"
    };
    let result = update_player_team(
        &mut context.session_mut(),
        player_id,
        joining,
        feedback,
        || context.loader.dialog_artwork().is_some(),
    );
    match result {
        Ok(Some(sound)) => {
            if let Err(error) = context.play_sound(sound) {
                log::warn!("{host} sound: {error:#}");
            }
        }
        Ok(None) => {}
        Err(error) => log::warn!("{host}: {error:#}"),
    }
}

fn update_player_team(
    session: &mut Pal4Session,
    player_id: i32,
    joining: bool,
    feedback: i32,
    hint_ready: impl FnOnce() -> bool,
) -> anyhow::Result<Option<&'static str>> {
    let slot = usize::try_from(player_id)?;
    let catalog = session.catalog();
    if !session
        .state_mut()
        .change_script_team_membership(slot, joining, &catalog)?
        || feedback & 0xff == 0
        || !hint_ready()
    {
        return Ok(None);
    }

    let (message, sound) = if joining {
        (253, "WA41")
    } else {
        (254, "WA42")
    };
    let name = catalog
        .roles
        .get(&slot)
        .map_or("", |role| role.name.as_str());
    if let Some(template) = catalog.game_strings.get(&message) {
        session.show_reward_notice(template.replacen("%s", name, 1));
    } else {
        log::warn!("PAL4 party membership: missing GameString {message}");
    }
    Ok(Some(sound))
}

pub(super) fn player_set_attr(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, player_id: i32, attribute: i32, percent: i32);
    vm.vm_context
        .persistent_state_mut()
        .set_player_resource_percent(player_id, attribute, percent);
    Pal4FunctionState::Completed
}

pub(super) fn set_player_level(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, player_id: i32, level: i32);
    let catalog = vm.vm_context.session().catalog();
    if player_id >= 0 {
        if let Err(error) = vm.vm_context.persistent_state_mut().set_player_level(
            player_id as usize,
            level,
            &catalog,
        ) {
            log::warn!("giSetPlayerLevel: {error:#}");
        }
    }
    Pal4FunctionState::Completed
}

pub(super) fn add_player_equip(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, player_id: i32, equip_id: i32);
    let catalog = vm.vm_context.session().catalog();
    if player_id >= 0 {
        if let Err(error) = vm.vm_context.persistent_state_mut().add_player_equip(
            player_id as usize,
            equip_id,
            &catalog,
        ) {
            log::warn!("giAddPlayerEquip: {error:#}");
        }
    }
    Pal4FunctionState::Completed
}

pub(super) fn add_equipment(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, equipment_id: i32, show_notice: i32);
    vm.vm_context
        .scripted_add_equipment(equipment_id, show_notice);
    Pal4FunctionState::Completed
}

pub(super) fn set_full_hp(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    vm.vm_context
        .persistent_state_mut()
        .restore_party_resources(true);
    Pal4FunctionState::Completed
}

pub(super) fn set_full_mp(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    vm.vm_context
        .persistent_state_mut()
        .restore_party_resources(false);
    Pal4FunctionState::Completed
}

pub(super) fn get_player_level(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, player_id: i32);
    let level = match usize::try_from(player_id) {
        Ok(slot) if slot < PLAYER_COUNT => vm.vm_context.persistent_state().player_level(slot),
        Ok(_) => -1,
        Err(_) => {
            log::debug!("giGetPlayerLevel: invalid player slot {player_id}");
            -1
        }
    };
    vm.set_ret_value(level);
    Pal4FunctionState::Completed
}

pub(super) fn player_add_skill(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, player_id: i32, skill_id: i32, feedback: i32);
    let context = &mut vm.vm_context;
    let result = {
        let mut session = context.session_mut();
        let catalog = session.catalog();
        grant_player_stunt(
            &mut session,
            &catalog,
            player_id,
            skill_id,
            feedback,
            || context.loader.dialog_artwork().is_some(),
        )
    };
    match result {
        Ok(true) => {
            if let Err(error) = context.play_sound("WA17") {
                log::warn!("giPlayerAddSkill sound: {error:#}");
            }
        }
        Ok(false) => {}
        Err(error) => log::warn!("giPlayerAddSkill: {error:#}"),
    }
    Pal4FunctionState::Completed
}

fn grant_player_stunt(
    session: &mut Pal4Session,
    catalog: &GameplayCatalog,
    player_id: i32,
    skill_id: i32,
    feedback: i32,
    hint_ready: impl FnOnce() -> bool,
) -> anyhow::Result<bool> {
    use states::persistent_state::PLAYER_COUNT;

    // Native 0x5d5050 resolves an absolute actor slot and requires a hint window
    // even for a silent grant. Negative IDs are not a leader alias.
    anyhow::ensure!(
        (0..PLAYER_COUNT as i32).contains(&player_id),
        "invalid player {player_id}"
    );
    anyhow::ensure!(hint_ready(), "field hint window unavailable");
    let stunt = catalog
        .stunts
        .get(&skill_id)
        .ok_or_else(|| anyhow::anyhow!("unknown stunt {skill_id}"))?;
    let slot = player_id as usize;
    session.state_mut().add_skill(slot, skill_id);
    if feedback & 0xff == 0 {
        return Ok(false);
    }

    let role_name = catalog
        .roles
        .get(&slot)
        .map_or("", |role| role.name.as_str());
    let mut parts = catalog
        .game_strings
        .get(&280)
        .map_or("", String::as_str)
        .splitn(3, "%s");
    if let (Some(prefix), Some(middle), Some(suffix)) = (parts.next(), parts.next(), parts.next()) {
        session.show_reward_notice(format!("{prefix}{role_name}{middle}{}{suffix}", stunt.name));
    } else {
        log::warn!("giPlayerAddSkill: missing or malformed GameString 280");
    }
    Ok(true)
}

#[cfg(test)]
mod player_stunt_tests {
    use super::*;
    use crate::openpal4::gameplay::{CharacterStats, RoleDefinition, StuntDefinition};

    #[test]
    fn scripted_skill_restrictions_use_absolute_slots_and_low_byte_for_signed_ids() {
        let mut state = Pal4PersistentState::new("PAL4".into());
        state.set_in_team(0, false);
        state.set_in_team(2, true);
        state.set_leader(2);

        for skill in [5501, 0, -7] {
            set_scripted_forbidden_skill(&mut state, 0, skill, 0x101);
            set_scripted_forbidden_skill(&mut state, 0, skill, 2);
            assert!(state.is_skill_forbidden(0, skill));
            assert_eq!(state.forbidden_skills().len(), 1);
            assert!(!state.is_skill_forbidden(2, skill));
            set_scripted_forbidden_skill(&mut state, 0, skill, 0x100);
            assert!(!state.is_skill_forbidden(0, skill));
        }
        assert!(!state.player(0).unwrap().in_team);
        assert!(state.player(2).unwrap().in_team);
        assert_eq!(state.leader(), 2);
    }

    #[test]
    fn scripted_skill_restrictions_reject_invalid_slots_without_retargeting() {
        let mut state = Pal4PersistentState::new("PAL4".into());
        state.set_leader(2);
        set_scripted_forbidden_skill(&mut state, 2, 5501, 1);
        set_scripted_forbidden_skill(&mut state, 3, 5502, 1);

        for invalid in [-1, i32::MIN, 4, i32::MAX] {
            set_scripted_forbidden_skill(&mut state, invalid, 5501, 0);
            set_scripted_forbidden_skill(&mut state, invalid, 5506, 1);
        }
        assert_eq!(state.forbidden_skills(), &[(2, 5501), (3, 5502)].into());
    }

    fn catalog() -> GameplayCatalog {
        let mut catalog = GameplayCatalog::default();
        catalog.roles.insert(
            0,
            RoleDefinition {
                id: 1001,
                name: "Actor".into(),
                model: String::new(),
                physical_atk_target: 0,
                physical_atk_range: 0,
                stats: CharacterStats::default(),
            },
        );
        catalog.stunts.insert(
            5502,
            StuntDefinition {
                id: 5502,
                name: "Stunt".into(),
                description: String::new(),
                prop: String::new(),
                level_limits: [0; 4],
                consumed_rage: 30,
                ai_cmd_type: 0,
                target: 4,
            },
        );
        catalog.game_strings.insert(280, "%s learned %s".into());
        catalog
    }

    #[test]
    fn script_team_feedback_requires_a_transition_a_nonzero_low_byte_and_a_hint_surface() {
        use crate::openpal4::gameplay::LevelDefinition;

        let mut catalog = catalog();
        for slot in 0..states::persistent_state::PLAYER_COUNT {
            catalog.roles.insert(slot, catalog.roles[&0].clone());
            catalog.levels.insert(
                (slot, 1),
                LevelDefinition {
                    experience: 1,
                    stats: CharacterStats::default(),
                },
            );
        }
        catalog.game_strings.insert(253, "%s joined".into());
        catalog.game_strings.insert(254, "%s left".into());
        let catalog = std::rc::Rc::new(catalog);

        for (before, joining, flag, ui, expected) in [
            (true, false, 0x100, None, None),
            (false, true, 1, Some(false), None),
            (true, false, 0x101, Some(true), Some(("Actor left", "WA42"))),
            (false, true, 2, Some(true), Some(("Actor joined", "WA41"))),
            (true, true, 1, None, None),
        ] {
            let mut session = Pal4Session::new();
            session.install_catalog(catalog.clone()).unwrap();
            session.state_mut().set_in_team(0, before);
            let sound = update_player_team(&mut session, 0, joining, flag, || ui.unwrap()).unwrap();
            assert_eq!(session.state().player(0).unwrap().in_team, joining);
            assert_eq!(session.reward_notice(), expected.map(|(notice, _)| notice));
            assert_eq!(sound, expected.map(|(_, sound)| sound));
            for slot in [-1, 4] {
                assert!(
                    update_player_team(&mut session, slot, !joining, 1, || unreachable!()).is_err()
                );
            }
            assert_eq!(session.state().player(0).unwrap().in_team, joining);
        }
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn script_team_uses_stock_join_and_leave_messages() {
        let root = std::env::var("PAL4_ASSET_ROOT").expect("set PAL4_ASSET_ROOT");
        let vfs = packfs::init_virtual_fs(&root, None);
        let catalog = GameplayCatalog::load(&vfs).unwrap();
        let join_name = catalog.roles[&1].name.clone();
        let leave_name = catalog.roles[&2].name.clone();
        let mut session = Pal4Session::new();
        session.install_catalog(catalog.into()).unwrap();
        session.state_mut().set_in_team(2, true);
        for (slot, joining, name, phrase, sound) in [
            (1, true, join_name, "加入队伍", "WA41"),
            (2, false, leave_name, "离开队伍", "WA42"),
        ] {
            assert_eq!(
                update_player_team(&mut session, slot, joining, 1, || true).unwrap(),
                Some(sound)
            );
            let notice = session.reward_notice().unwrap();
            assert!(
                notice.contains(&name) && notice.contains(phrase),
                "{notice}"
            );
        }
    }

    #[test]
    fn story_stunt_grants_silently_and_notifies_on_a_duplicate() {
        let mut session = Pal4Session::new();
        let catalog = catalog();
        session.state_mut().player_mut(0).skills = vec![5500, 5510];
        let grant = |session: &mut Pal4Session, feedback| {
            grant_player_stunt(session, &catalog, 0, 5502, feedback, || true).unwrap()
        };

        assert!(!grant(&mut session, 0x100));
        assert_eq!(
            session.state().player(0).unwrap().skills,
            [5500, 5502, 5510]
        );
        assert!(session.reward_notice().is_none());

        assert!(grant(&mut session, 0x101));
        assert_eq!(session.reward_notice(), Some("Actor learned Stunt"));
        assert_eq!(
            session.state().player(0).unwrap().skills,
            [5500, 5502, 5510]
        );
    }

    #[test]
    fn story_stunt_requires_an_absolute_slot_catalog_entry_and_hint_window() {
        let mut session = Pal4Session::new();
        let catalog = catalog();
        let initial = session.state().player(0).unwrap().skills.clone();
        for (player, skill, feedback, ui) in [
            (-1, 5502, 1, true),
            (4, 5502, 1, true),
            (0, 5503, 1, true),
            (0, 5502, 0, false),
            (0, 5502, 1, false),
        ] {
            assert!(
                grant_player_stunt(&mut session, &catalog, player, skill, feedback, || ui).is_err()
            );
        }
        assert_eq!(session.state().player(0).unwrap().skills, initial);
        assert!(session.reward_notice().is_none());
    }
}

pub(super) fn check_pack_property(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, property_id: i32, property_value: i32);
    let count = vm
        .vm_context
        .persistent_state()
        .equipment_count(property_id);
    vm.set_ret_value(if count >= property_value { 1 } else { 0 });
    Pal4FunctionState::Completed
}

pub(super) fn grant_system_ui(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, ui_id: i32, enabled: i32);
    vm.vm_context
        .persistent_state_mut()
        .grant_menu(ui_id, enabled as u8 != 0);
    Pal4FunctionState::Completed
}

pub(super) fn open_system_ui(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, ui_id: i32);
    if !vm.vm_context.session().request_menu(ui_id, true) {
        log::warn!("giOpenSystemUi: unavailable or unsupported menu {ui_id}");
        return Pal4FunctionState::Completed;
    }
    Pal4FunctionState::Yield(Box::new(|vm, _| {
        if vm.vm_context.session().menu_tab().is_some() {
            ContinuationState::Loop
        } else {
            ContinuationState::Completed
        }
    }))
}

pub(super) fn grant_smith_system(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, smith1: i32, smith2: i32, smith3: i32, smith4: i32);
    vm.vm_context.session_mut().state_mut().grant_smith_system(
        smith1 as u8 != 0,
        smith2 as u8 != 0,
        smith3 as u8 != 0,
        smith4 as u8 != 0,
    );
    Pal4FunctionState::Completed
}

pub(super) fn grant_magic_system(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, magic1: i32, magic2: i32);
    vm.vm_context
        .session_mut()
        .state_mut()
        .grant_magic_system(magic1 as u8 != 0, magic2 as u8 != 0);
    Pal4FunctionState::Completed
}

pub(super) fn check_magic_mastered(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    // PAL4's `giCheckMagicMastered` (`0x005d61b0` -> `0x0042faf0`) takes no
    // stack arguments and returns via AngelScript `r1` (`Rret4`): 1 iff any
    // in-team party member has learned at least one spell in any element.
    let mastered = vm.vm_context.session().state().any_party_magic_mastered();
    vm.set_ret_value(i32::from(mastered));
    Pal4FunctionState::Completed
}

pub(super) fn add_money(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, money_amount: i32, show_notice: i32);
    vm.vm_context
        .scripted_money_grant(money_amount, show_notice);
    Pal4FunctionState::Completed
}

pub(super) fn pay_money(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, money_amount: i32, show_notice: i32);
    vm.vm_context.scripted_payment(money_amount, show_notice);
    Pal4FunctionState::Completed
}

pub(super) fn get_property_numb(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, property_id: i32);
    let count = vm
        .vm_context
        .persistent_state()
        .equipment_count(property_id);
    vm.set_ret_value(count);
    Pal4FunctionState::Completed
}

pub(super) fn player_take_a_rest(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    {
        let mut state = vm.vm_context.persistent_state_mut();
        state.restore_party_resources(true);
        state.restore_party_resources(false);
    }
    if let Err(error) = vm.vm_context.play_sound("WJ063") {
        log::warn!("giPlayerTakeARest: failed to play WJ063: {error:#}");
    }
    Pal4FunctionState::Completed
}

pub(super) fn player_forbiden_skill(
    _: &str,
    vm: &mut ScriptVm<Pal4VmContext>,
) -> Pal4FunctionState {
    as_params!(vm, player_id: i32, skill_id: i32, forbidden: i32);
    set_scripted_forbidden_skill(
        &mut vm.vm_context.persistent_state_mut(),
        player_id,
        skill_id,
        forbidden,
    );
    Pal4FunctionState::Completed
}

fn set_scripted_forbidden_skill(
    state: &mut Pal4PersistentState,
    player_id: i32,
    skill_id: i32,
    flag: i32,
) {
    if !(0..PLAYER_COUNT as i32).contains(&player_id) {
        log::warn!("giPlayerForbidenSkill: invalid party slot {player_id}");
        return;
    }
    state.set_player_forbidden_skill(player_id as usize, skill_id, flag as u8 != 0);
}

pub(super) fn get_money(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    let money = vm.vm_context.persistent_state().money();
    vm.set_ret_value(money);
    Pal4FunctionState::Completed
}

pub(super) fn check_equip_in_inventory(
    _: &str,
    vm: &mut ScriptVm<Pal4VmContext>,
) -> Pal4FunctionState {
    as_params!(vm, equip_id: i32);
    let has = vm.vm_context.persistent_state().has_equipment(equip_id);
    vm.set_ret_value(if has { 1 } else { 0 });
    Pal4FunctionState::Completed
}

pub(super) fn remove_equipment(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, equip_id: i32, show_notice: i32);
    vm.vm_context
        .scripted_remove_equipment(equip_id, show_notice);
    Pal4FunctionState::Completed
}

pub(super) fn add_prescription(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, prescription_id: i32, notify: i32);
    vm.vm_context.change_reward(
        rewards::Reward::Prescription(prescription_id),
        notify as u8 != 0,
    );
    Pal4FunctionState::Completed
}

pub(super) fn config_combat_ground_camera(
    _: &str,
    vm: &mut ScriptVm<Pal4VmContext>,
) -> Pal4FunctionState {
    as_params!(vm, camera_file_str: i32);
    if let Some(cam) = get_str(vm, camera_file_str as usize) {
        vm.vm_context
            .session()
            .config_staged_combat_ground_camera(cam);
    }
    Pal4FunctionState::Completed
}

pub(super) fn add_player_favor(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, player_id: i32, favor_id: i32, favor_value: i32);
    vm.vm_context
        .persistent_state_mut()
        .add_player_favor(player_id, favor_id, favor_value);
    Pal4FunctionState::Completed
}

pub(super) fn config_combat_vip_monster(
    _: &str,
    vm: &mut ScriptVm<Pal4VmContext>,
) -> Pal4FunctionState {
    as_params!(vm, monster_id: i32);
    vm.vm_context
        .session()
        .config_staged_combat_vip_monster(monster_id);
    Pal4FunctionState::Completed
}

pub(super) fn set_full_rage(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    vm.vm_context.persistent_state_mut().restore_party_rage();
    Pal4FunctionState::Completed
}
