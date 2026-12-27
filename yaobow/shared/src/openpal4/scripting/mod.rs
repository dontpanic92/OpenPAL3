mod actor;
mod audio;
mod camera;
mod dialog;
pub(super) use dialog::queue_ui_timer_callback;
mod party;
mod world;

pub use world::eval_world_map_script;

use std::{cell::RefCell, rc::Rc};

use crate::{
    as_params,
    scripting::angelscript::{
        ContinuationState, GlobalFunctionState, ScriptGlobalContext, ScriptGlobalFunction,
        ScriptVm, not_implemented,
    },
};

use super::vm_context::Pal4VmContext;

pub(super) type Pal4FunctionState = GlobalFunctionState<Pal4VmContext>;
type Pal4HostFn = fn(&str, &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState;

pub fn create_script_vm(vm_context: Pal4VmContext) -> ScriptVm<Pal4VmContext> {
    // Start in the idle state. `OpenPAL4Director::activate` decides
    // whether to kick the new-game opening (function index 0) or stay
    // idle (boot-from-save, where the snapshot has already populated
    // the session scene).
    ScriptVm::new_idle(Rc::new(RefCell::new(create_context())), vm_context)
}

pub fn create_context() -> ScriptGlobalContext<Pal4VmContext> {
    let mut context = ScriptGlobalContext::new();

    // IMPORTANT: Registration order is part of the PAL4 AngelScript CALLSYS ABI
    // (`vm.rs::callsys` indexes `context.functions` by `-operand - 1`). Never
    // reorder entries in this table.
    let functions: &[(&str, Pal4HostFn)] = &[
        ("giIMMBegin", imm_begin),
        ("giIMMEnd", imm_end),
        ("giNewGame", new_game),
        ("giCameraCtrlYPR", camera::camera_ctrl_ypr),
        ("giCameraCtrlDist", camera::camera_ctrl_dist),
        ("giCameraCtrlYPRD", camera::camera_ctrl_yprd),
        ("giCameraGetDist", camera::camera_get_dist),
        ("giCameraGetYaw", camera::camera_get_yaw),
        ("giCameraGetPitch", camera::camera_get_pitch),
        ("giCameraGetRoll", camera::camera_get_roll),
        ("giArenaLoad", world::arena_load),
        ("giArenaReady", world::arena_ready),
        ("giArenaReadyRestore", world::arena_ready_restore),
        ("giArenaHint", world::arena_hint),
        ("giArenaComeFromHere", world::arena_come_from_here),
        ("giPlayerSetLeader", actor::player_set_leader),
        ("giPlayerSetVisible", actor::player_set_visible),
        ("giPlayerAttachCollision", actor::player_attach_collision),
        ("giPlayerDetachCollision", actor::player_detach_collision),
        ("giPlayerLock", actor::player_lock),
        ("giPlayerUnLock", actor::player_unlock),
        ("giSetNpcVisible", actor::set_npc_visible),
        ("giNpcCreate", actor::npc_create),
        ("giNpcDelete", actor::npc_delete),
        ("giSystemExchange", world::system_exchange),
        ("giMonsterStopPursuit", world::monster_stop_pursuit),
        ("giCameraSetMode", camera::camera_set_mode),
        ("giGetGoodsOpenCondition", world::get_goods_open_condition),
        ("giSetGoodsOpenCondition", world::set_goods_open_condition),
        ("giNpcPauseBeh", actor::npc_pause_beh),
        ("giNpcResumeBeh", actor::npc_resume_beh),
        ("giOpenWeather", world::open_weather),
        ("giCloseWeather", world::close_weather),
        ("giSetMinimapExpmode", world::set_minimap_expmode),
        ("giGetRandnum", world::get_randnum),
        ("giSetTempGameState", world::set_temp_game_state),
        ("giFlushTailYAngle", world::flush_tail_y_angle),
        ("giAddCombatMonster", party::add_combat_monster),
        ("giConfigCombatParam", party::config_combat_param),
        ("giConfigCombatBgm", party::config_combat_bgm),
        ("giConfigCombatCamera", party::config_combat_camera),
        ("giStartCombat", party::start_combat),
        ("giSetObjectVisible", world::set_object_visible),
        ("giAddProperty", party::add_property),
        ("giDelProperty", party::del_property),
        ("giPlayerInTeam", party::player_in_team),
        ("giPlayerOutTeam", party::player_out_team),
        ("giGOMTouch", world::gom_touch),
        ("giCameraSetCollide", camera::camera_set_collide),
        ("giCameraSeekToPlayer", camera::camera_seek_to_player),
        ("giCameraAutoSeek", camera::camera_auto_seek),
        ("giPlayerSetAttr", party::player_set_attr),
        ("giPlayerGetLeader", actor::player_get_leader),
        ("giSetPlayerLevel", party::set_player_level),
        ("giAddPlayerEquip", party::add_player_equip),
        ("giOpenMovieFlag", world::open_movie_flag),
        (
            "giAddQuestComplatePercentage",
            world::add_quest_complete_percentage,
        ),
        ("giAddEquipment", party::add_equipment),
        (
            "giPlayerCurrentSetVisible",
            actor::player_current_set_visible,
        ),
        ("giSetFullHP", party::set_full_hp),
        ("giSetFullMP", party::set_full_mp),
        ("giGetPlayerLevel", party::get_player_level),
        ("giGotoLogo", goto_logo),
        ("giPlayerUnHoldAct", actor::player_unhold_act),
        ("giNpcUnHoldAct", actor::npc_unhold_act),
        (
            "giCameraSetDistOptEnable",
            camera::camera_set_dist_opt_enable,
        ),
        ("giMonsterSetHide", world::monster_set_hide),
        ("giGameObjectSetResearch", world::game_object_set_research),
        ("giSetPortrait", dialog::set_portrait),
        ("giBGMConfigSetMusic", audio::bgm_config_set_music),
        ("giBGMConfigIsInArea", audio::bgm_config_is_in_area),
        ("giScriptMusicMute", audio::script_music_mute),
        ("giScriptMusicPlay", audio::script_music_play),
        ("giScriptMusicStop", audio::script_music_stop),
        ("giArenaMusicStop", audio::arena_music_stop),
        ("giWorldMapSetState", world::world_map_set_state),
        ("giGetPuzzleGameResult", dialog::get_puzzle_game_result),
        ("giAlwaysJump", world::always_jump),
        ("gi2DSoundPlay", audio::sound_2d_play),
        ("gi2DSoundStop", audio::sound_2d_stop),
        ("gi2DSoundStopID", audio::sound_2d_stop_id),
        ("giCGEffPlay", camera::cg_eff_play),
        ("giCGEffStop", camera::cg_eff_stop),
        ("giEffectPlay", world::effect_play),
        ("giEffectPlayWithPlayer", world::effect_play_with_player),
        (
            "giEffectPlayWithCurrentPlayer",
            world::effect_play_with_current_player,
        ),
        ("giEffectPlayWithNPC", world::effect_play_with_npc),
        ("giEffectPlayWithOBJ", world::effect_play_with_obj),
        ("giEffectStopWithOBJ", world::effect_stop_with_obj),
        ("giShowHint", dialog::show_hint),
        ("giPlayerAddSkill", party::player_add_skill),
        ("giMonsterSetVisible", world::monster_set_visible),
        ("giPlayerRandomPosition", actor::player_random_position),
        (
            "giPlayerCurrentRandomPosition",
            actor::player_current_random_position,
        ),
        ("giEventVolumeVisible", world::event_volume_visible),
        ("giAllPlayerGarb2", actor::all_player_garb2),
        ("giPlayerGarb2", actor::player_garb2),
        ("giAllPlayerGarb1", actor::all_player_garb1),
        ("giPlayerGarb1", actor::player_garb1),
        ("giGetVisibleObject", world::get_visible_object),
        ("giGetVisibleMonster", world::get_visible_monster),
        ("giCheckPackProperty", party::check_pack_property),
        ("giGrantSystemUi", party::grant_system_ui),
        ("giOpenSystemUi", party::open_system_ui),
        ("giGrantSmithSystem", party::grant_smith_system),
        ("giGrantMagicSystem", party::grant_magic_system),
        ("giCheckMagicMastered", party::check_magic_mastered),
        ("giSelectDialogAddItem", dialog::select_dialog_add_item),
        (
            "giSelectDialogGetLastSelect",
            dialog::select_dialog_get_last_select,
        ),
        ("giGOBAttachToPlayer", world::gob_attach_to_player),
        (
            "giGOBAttachToCurrentPlayer",
            world::gob_attach_to_current_player,
        ),
        ("giGOBDetachFromPlayer", world::gob_detach_from_player),
        (
            "giGOBDetachFromCurrentPlayer",
            world::gob_detach_from_current_player,
        ),
        ("giEffectAttachToPlayer", world::effect_attach_to_player),
        (
            "giEffectAttachToCurrentPlayer",
            world::effect_attach_to_current_player,
        ),
        ("giEffectDetachFromPlayer", world::effect_detach_from_player),
        (
            "giEffectDetachFromCurrentPlayer",
            world::effect_detach_from_current_player,
        ),
        ("giEffectAttachToNpc", world::effect_attach_to_npc),
        ("giEffectDetachFromNpc", world::effect_detach_from_npc),
        ("giGOBAttachToNpc", world::gob_attach_to_npc),
        ("giGOBDetachFromNPC", world::gob_detach_from_npc),
        ("giGOBSetPosition", world::gob_set_position),
        ("giScriptClearCTXButCurrent", script_clear_ctx_but_current),
        ("giAddMoney", party::add_money),
        ("giPayMoney", party::pay_money),
        ("giHideGASkillObject", world::hide_ga_skill_object),
        ("giShowSignpost", world::show_signpost),
        ("giPlayerSetEmotion", actor::player_set_emotion),
        ("giPlayerResetEmotion", actor::player_reset_emotion),
        (
            "giPlayerCurrentSetEmotion",
            actor::player_current_set_emotion,
        ),
        (
            "giPlayerCurrentResetEmotion",
            actor::player_current_reset_emotion,
        ),
        ("giLINGSHALegsInjured", actor::lingsha_legs_injured),
        ("giLINGSHALegsHealing", actor::lingsha_legs_healing),
        ("giNpcSetEmotion", actor::npc_set_emotion),
        ("giNpcResetEmotion", actor::npc_reset_emotion),
        ("giGetPropertyNumb", party::get_property_numb),
        ("giPlayerCurrentGetPosX", actor::player_current_get_pos_x),
        ("giPlayerCurrentGetPosY", actor::player_current_get_pos_y),
        ("giPlayerCurrentGetPosZ", actor::player_current_get_pos_z),
        ("giArenaGetName", not_implemented),
        ("giArenaGetArea", not_implemented),
        ("giArenaSkillEnable", world::arena_skill_enable),
        ("giShowInnDialog", dialog::show_inn_dialog),
        ("giGetInnDialogResult", dialog::get_inn_dialog_result),
        ("giPlayerTakeARest", party::player_take_a_rest),
        ("giIsNightTime", world::is_night_time),
        ("giPlayerSetPosRot1", actor::player_set_pos_rot),
        ("giPlayerSetPosRot2", actor::player_set_pos_rot_npc),
        ("giStartUiTimer", dialog::start_ui_timer),
        ("giPlayerForbidenSkill", party::player_forbiden_skill),
        ("giGetMoney", party::get_money),
        (
            "giSelectDialogSetDefaultSelect",
            dialog::select_dialog_set_default_select,
        ),
        ("giShowQuestDialog", dialog::show_quest_dialog),
        ("giGetQuestDialogResult", dialog::get_quest_dialog_result),
        (
            "giResetPlayerToJumpStart",
            actor::reset_player_to_jump_start,
        ),
        ("giGOBReset", world::gob_reset),
        ("giCheckEquipInInventory", party::check_equip_in_inventory),
        ("giRemoveEquipment", party::remove_equipment),
        ("giAddPrescription", party::add_prescription),
        ("giEnableShadow", world::enable_shadow),
        ("giAddRoundTimes", world::add_round_times),
        ("giTimeScript", time_script),
        ("giTimeScriptTerminate", time_script_terminate),
        (
            "giConfigCombatGroundCamera",
            party::config_combat_ground_camera,
        ),
        ("giAddPlayerFavor", party::add_player_favor),
        ("giGetPalTestResult", dialog::get_pal_test_result),
        ("giSetMinimapLevel", world::set_minimap_level),
        ("giPetShow", actor::pet_show),
        ("giNpcAttachEffect", world::npc_attach_effect),
        ("giNpcDetachEffect", world::npc_detach_effect),
        ("giMstAttachEffect", world::mst_attach_effect),
        ("giMstDetachEffect", world::mst_detach_effect),
        ("giPlayerHookEffect", world::player_hook_effect),
        ("giPlayerDetachEffect", world::player_detach_effect),
        (
            "giCommonDialogGetLastSelect",
            dialog::common_dialog_get_last_select,
        ),
        ("giConfigCombatVipMonster", party::config_combat_vip_monster),
        ("giEnableSTS", world::enable_sts),
        ("giClearUiTimer", dialog::clear_ui_timer),
        ("giPauseUiTimer", dialog::pause_ui_timer),
        ("giResumeUiTimer", dialog::resume_ui_timer),
        ("giSetFullRage", party::set_full_rage),
        ("giUiTimerGetSaveData", dialog::ui_timer_get_save_data),
        ("giScriptMusicPause", audio::script_music_pause),
        ("giScriptMusicResume", audio::script_music_resume),
        ("giWait", wait),
        ("giTalk", dialog::talk),
        ("giRandTalkPush", dialog::rand_talk_push),
        ("giRandTalk", dialog::rand_talk),
        ("giRandTalkRelease", dialog::rand_talk_release),
        ("giTalkWait", dialog::talk_wait),
        ("giPlayerDoAction", actor::player_do_action),
        ("giPlayerEndAction", actor::player_end_action),
        ("giPlayerCurrentDoAction", actor::player_current_do_action),
        ("giPlayerCurrentEndAction", actor::player_current_end_action),
        ("giPlayerSetPos", actor::player_set_pos),
        ("giPlayerCurrentSetPos", actor::player_current_set_pos),
        ("giPlayerSetRot", actor::player_set_rot),
        ("giPlayerSetAng", actor::player_set_ang),
        ("giPlayerCurrentSetAng", actor::player_current_set_ang),
        ("giPlayerFaceToPlayer", actor::player_face_to_player),
        ("giPlayerSetDir", actor::player_set_dir),
        ("giPlayerFaceToNpc", actor::player_face_to_npc),
        ("giPlayerWalkTo", actor::player_walk_to),
        ("giPlayerRunTo", actor::player_run_to),
        ("giPlayerCurrentWalkTo", actor::player_current_walk_to),
        ("giPlayerBackTo", actor::player_back_to),
        ("giPlayerBlendOut", actor::player_blend_out),
        ("giPlayerBlendIn", actor::player_blend_in),
        (
            "giPlayerFaceToCurrentPlayer",
            actor::player_face_to_current_player,
        ),
        (
            "giCurrentPlayerFaceToNpc",
            actor::current_player_face_to_npc,
        ),
        ("giPlayerDoActionRepeat", actor::player_do_action_repeat),
        ("giPlayerEndActionRepeat", actor::player_end_action_repeat),
        ("giPlayerEndMove", actor::player_end_move),
        ("giCurrentPlayerEndMove", actor::current_player_end_move),
        ("giNpcWalkTo", actor::npc_walk_to),
        ("giNpcRunTo", actor::npc_run_to),
        ("giNpcBackTo", actor::npc_back_to),
        ("giNpcDoAction", actor::npc_do_action),
        ("giNpcEndAction", actor::npc_end_action),
        ("giNpcSetPos", actor::npc_set_pos),
        ("giNpcSetRot", actor::npc_set_rot),
        ("giNpcSetDir", actor::npc_set_dir),
        ("giNpcFaceToNpc", actor::npc_face_to_npc),
        ("giNpcFaceToPlayer", actor::npc_face_to_player),
        ("giNpcBlendOut", actor::npc_blend_out),
        ("giNpcBlendIn", actor::npc_blend_in),
        (
            "giNpcFaceToCurrentPlayer",
            actor::npc_face_to_current_player,
        ),
        ("giNpcResetDir", actor::npc_reset_dir),
        ("giNpcDoActionRepeat", actor::npc_do_action_repeat),
        ("giNpcEndActionRepeat", actor::npc_end_action_repeat),
        ("giNpcEndMove", actor::npc_end_move),
        ("giNpcSetAng", actor::npc_set_ang),
        ("giCameraPrepare", camera::camera_prepare),
        ("giCameraRunSingle", camera::camera_run_single),
        ("giCameraRunCircle", camera::camera_run_circle),
        ("giCameraWait", camera::camera_wait),
        ("giFlashOutBlack", camera::flash_out_black),
        ("giFlashInBlack", camera::flash_in_black),
        ("giFlashOutWhite", camera::flash_out_white),
        ("giFlashInWhite", camera::flash_in_white),
        ("giFlashOutRed", camera::flash_out_red),
        ("giFlashInRed", camera::flash_in_red),
        ("giPlayMovie", camera::play_movie),
        ("giObjectDoAction", world::object_do_action),
        ("giStartTradeSystem", dialog::start_trade_system),
        ("giStartPuzzleGame", dialog::start_puzzle_game),
        ("giStartJigsawGame", dialog::start_jigsaw_game),
        ("giOBJBlendOut", world::obj_blend_out),
        ("giOBJBlendIn", world::obj_blend_in),
        ("giMSTBlendOut", world::mst_blend_out),
        ("giMSTBlendIn", world::mst_blend_in),
        ("giShowCommonDialog", dialog::show_common_dialog),
        ("giShowSelectDialog", dialog::show_select_dialog),
        ("giGOBMovment", world::gob_movment),
        ("giShowTutorial", dialog::show_tutorial),
        ("giShowWorldMap", world::show_world_map),
        ("giGOBScale", world::gob_scale),
        (
            "giPlayerCurrentFaceToGOB",
            actor::player_current_face_to_gob,
        ),
        ("giPlayerCurrentMovement", actor::player_current_movement),
        ("giShowPoetry", dialog::show_poetry),
        ("giNPCFlyTo", actor::npc_fly_to),
        ("giGotoLogoWait", goto_logo_wait),
        (
            "giShowCommonDialogInSelectMode",
            dialog::show_common_dialog_in_select_mode,
        ),
        ("giPlayMovieFinal", camera::play_movie_final),
    ];

    for &(name, func) in functions {
        context.register_function(ScriptGlobalFunction::new(name, Box::new(func)));
    }

    context
}

fn imm_begin(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    vm.imm = true;
    Pal4FunctionState::Completed
}

fn imm_end(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    vm.imm = false;
    Pal4FunctionState::Completed
}

/// Resolve a script-supplied player id to a persistent-state party
/// slot. `-1` means "current leader", matching `Pal4VmContext`'s own
/// `map_player` convention.
pub(super) fn map_player_slot(vm: &ScriptVm<Pal4VmContext>, player_id: i32) -> usize {
    if player_id < 0 {
        vm.vm_context.leader()
    } else {
        player_id as usize
    }
}

fn new_game(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    // Start from a clean slate so a fresh playthrough doesn't inherit
    // money / inventory / plot flags from a previous session.
    vm.vm_context
        .start_new_game()
        .expect("Cannot initialize PAL4 new game");
    Pal4FunctionState::Completed
}

fn goto_logo(_: &str, _vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    Pal4FunctionState::Completed
}

fn script_clear_ctx_but_current(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    vm.clear_contexts_but_current();
    Pal4FunctionState::Completed
}

fn time_script(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, time: f32, script_file_str: i32);
    let function = get_str(vm, script_file_str as usize);
    match function {
        Some(function) => vm.vm_context.set_time_script(time, &function),
        None => vm.vm_context.clear_time_script(),
    }

    Pal4FunctionState::Completed
}

fn time_script_terminate(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    vm.vm_context.clear_time_script();
    Pal4FunctionState::Completed
}

fn wait(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, time: f64);

    let mut remaining = time;
    Pal4FunctionState::Yield(Box::new(move |vm, delta_sec| {
        remaining -= f64::from(delta_sec);
        if remaining <= 0.0 || vm.vm_context().fast_forward() {
            ContinuationState::Completed
        } else {
            ContinuationState::Loop
        }
    }))
}

fn goto_logo_wait(_: &str, _vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    Pal4FunctionState::Completed
}

/// Resolves a script string argument.
///
/// PAL4 passes strings either as a bare heap index or as the address
/// of a stack slot holding that index (the latter shows up whenever
/// the value came from a `string` variable that a member operator
/// left a reference to). [`ScriptVm::resolve_object_index`] accepts
/// both forms; anything else yields `None` instead of panicking.
pub(super) fn get_str(vm: &mut ScriptVm<Pal4VmContext>, index: usize) -> Option<String> {
    let index = vm.resolve_object_index(index as u32)?;
    vm.get_object(index).cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retail_goods_to_combat_callsys_slots() {
        let context = create_context();
        let names: Vec<_> = context.functions()[81..=91]
            .iter()
            .map(|function| function.name.as_str())
            .collect();
        assert_eq!(
            names,
            [
                "giGetGoodsOpenCondition",
                "giSetGoodsOpenCondition",
                "giNpcPauseBeh",
                "giNpcResumeBeh",
                "giOpenWeather",
                "giCloseWeather",
                "giSetMinimapExpmode",
                "giGetRandnum",
                "giSetTempGameState",
                "giFlushTailYAngle",
                "giAddCombatMonster",
            ]
        );
    }
}
