use std::{cell::RefCell, rc::Rc};

use radiance::{input::Key, math::Vec3, utils::interp_value::InterpValue, video::VideoStreamState};

use crate::{
    as_params,
    scripting::angelscript::{
        ContinuationState, GlobalFunctionState, ScriptGlobalContext, ScriptGlobalFunction,
        ScriptModule, ScriptVm, not_implemented,
    },
    utils,
};

use super::{
    native_dialog::{DialogKind, NativeDialogPresenter},
    vm_context::Pal4VmContext,
};

type Pal4FunctionState = GlobalFunctionState<Pal4VmContext>;

pub fn create_script_vm(vm_context: Pal4VmContext) -> ScriptVm<Pal4VmContext> {
    // Start in the idle state. `OpenPAL4Director::activate` decides
    // whether to kick the new-game opening (function index 0) or stay
    // idle (boot-from-save, where the snapshot has already populated
    // the session scene).
    ScriptVm::new_idle(Rc::new(RefCell::new(create_context())), vm_context)
}

pub fn create_context() -> ScriptGlobalContext<Pal4VmContext> {
    let mut context = ScriptGlobalContext::new();

    context.register_function(ScriptGlobalFunction::new("giIMMBegin", Box::new(imm_begin)));
    context.register_function(ScriptGlobalFunction::new("giIMMEnd", Box::new(imm_end)));
    context.register_function(ScriptGlobalFunction::new("giNewGame", Box::new(new_game)));
    context.register_function(ScriptGlobalFunction::new(
        "giCameraCtrlYPR",
        Box::new(camera_ctrl_ypr),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giCameraCtrlDist",
        Box::new(camera_ctrl_dist),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giCameraCtrlYPRD",
        Box::new(camera_ctrl_yprd),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giCameraGetDist",
        Box::new(camera_get_dist),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giCameraGetYaw",
        Box::new(camera_get_yaw),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giCameraGetPitch",
        Box::new(camera_get_pitch),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giCameraGetRoll",
        Box::new(camera_get_roll),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giArenaLoad",
        Box::new(arena_load),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giArenaReady",
        Box::new(arena_ready),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giArenaReadyRestore",
        Box::new(arena_ready_restore),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giArenaHint",
        Box::new(arena_hint),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giArenaComeFromHere",
        Box::new(arena_come_from_here),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giPlayerSetLeader",
        Box::new(player_set_leader),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giPlayerSetVisible",
        Box::new(player_set_visible),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giPlayerAttachCollision",
        Box::new(player_attach_collision),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giPlayerDetachCollision",
        Box::new(player_detach_collision),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giPlayerLock",
        Box::new(player_lock),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giPlayerUnLock",
        Box::new(player_unlock),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giSetNpcVisible",
        Box::new(set_npc_visible),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giNpcCreate",
        Box::new(npc_create),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giNpcDelete",
        Box::new(npc_delete),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giSystemExchange",
        Box::new(system_exchange),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giMonsterStopPursuit",
        Box::new(monster_stop_pursuit),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giCameraSetMode",
        Box::new(camera_set_mode),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giGetGoodsOpenCondition",
        Box::new(get_goods_open_condition),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giNpcPauseBeh",
        Box::new(npc_pause_beh),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giNpcResumeBeh",
        Box::new(npc_resume_beh),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giOpenWeather",
        Box::new(open_weather),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giCloseWeather",
        Box::new(close_weather),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giSetMinimapExpmode",
        Box::new(set_minimap_expmode),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giGetRandnum",
        Box::new(get_randnum),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giSetTempGameState",
        Box::new(set_temp_game_state),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giFlushTailYAngle",
        Box::new(flush_tail_y_angle),
    ));

    context.register_function(ScriptGlobalFunction::new("giUnknown", Box::new(unknown)));

    context.register_function(ScriptGlobalFunction::new(
        "giAddCombatMonster",
        Box::new(add_combat_monster),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giConfigCombatParam",
        Box::new(config_combat_param),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giConfigCombatBgm",
        Box::new(config_combat_bgm),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giConfigCombatCamera",
        Box::new(config_combat_camera),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giStartCombat",
        Box::new(start_combat),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giSetObjectVisible",
        Box::new(set_object_visible),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giAddProperty",
        Box::new(add_property),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giDelProperty",
        Box::new(del_property),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giPlayerInTeam",
        Box::new(player_in_team),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giPlayerOutTeam",
        Box::new(player_out_team),
    ));
    context.register_function(ScriptGlobalFunction::new("giGOMTouch", Box::new(gom_touch)));
    context.register_function(ScriptGlobalFunction::new(
        "giCameraSetCollide",
        Box::new(camera_set_collide),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giCameraSeekToPlayer",
        Box::new(camera_seek_to_player),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giCameraAutoSeek",
        Box::new(camera_auto_seek),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giPlayerSetAttr",
        Box::new(player_set_attr),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giPlayerGetLeader",
        Box::new(player_get_leader),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giSetPlayerLevel",
        Box::new(set_player_level),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giAddPlayerEquip",
        Box::new(add_player_equip),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giOpenMovieFlag",
        Box::new(open_movie_flag),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giAddQuestComplatePercentage",
        Box::new(add_quest_complete_percentage),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giAddEquipment",
        Box::new(add_equipment),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giPlayerCurrentSetVisible",
        Box::new(player_current_set_visible),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giSetFullHP",
        Box::new(set_full_hp),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giSetFullMP",
        Box::new(set_full_mp),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giGetPlayerLevel",
        Box::new(get_player_level),
    ));
    context.register_function(ScriptGlobalFunction::new("giGotoLogo", Box::new(goto_logo)));
    context.register_function(ScriptGlobalFunction::new(
        "giPlayerUnHoldAct",
        Box::new(player_unhold_act),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giNpcUnHoldAct",
        Box::new(npc_unhold_act),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giCameraSetDistOptEnable",
        Box::new(camera_set_dist_opt_enable),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giMonsterSetHide",
        Box::new(monster_set_hide),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giGameObjectSetResearch",
        Box::new(game_object_set_research),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giSetPortrait",
        Box::new(set_portrait),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giBGMConfigSetMusic",
        Box::new(bgm_config_set_music),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giBGMConfigIsInArea",
        Box::new(bgm_config_is_in_area),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giScriptMusicMute",
        Box::new(script_music_mute),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giScriptMusicPlay",
        Box::new(script_music_play),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giScriptMusicStop",
        Box::new(script_music_stop),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giArenaMusicStop",
        Box::new(arena_music_stop),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giWorldMapSetState",
        Box::new(world_map_set_state),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giGetPuzzleGameResult",
        Box::new(get_puzzle_game_result),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giAlwaysJump",
        Box::new(always_jump),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "gi2DSoundPlay",
        Box::new(sound_2d_play),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "gi2DSoundStop",
        Box::new(sound_2d_stop),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "gi2DSoundStopID",
        Box::new(sound_2d_stop_id),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giCGEffPlay",
        Box::new(cg_eff_play),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giCGEffStop",
        Box::new(cg_eff_stop),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giEffectPlay",
        Box::new(effect_play),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giEffectPlayWithPlayer",
        Box::new(effect_play_with_player),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giEffectPlayWithCurrentPlayer",
        Box::new(effect_play_with_current_player),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giEffectPlayWithNPC",
        Box::new(effect_play_with_npc),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giEffectPlayWithOBJ",
        Box::new(effect_play_with_obj),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giEffectStopWithOBJ",
        Box::new(effect_stop_with_obj),
    ));
    context.register_function(ScriptGlobalFunction::new("giShowHint", Box::new(show_hint)));
    context.register_function(ScriptGlobalFunction::new(
        "giPlayerAddSkill",
        Box::new(player_add_skill),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giMonsterSetVisible",
        Box::new(monster_set_visible),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giPlayerRandomPosition",
        Box::new(player_random_position),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giPlayerCurrentRandomPosition",
        Box::new(player_current_random_position),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giEventVolumeVisible",
        Box::new(event_volume_visible),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giAllPlayerGarb2",
        Box::new(all_player_garb2),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giPlayerGarb2",
        Box::new(player_garb2),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giAllPlayerGarb1",
        Box::new(all_player_garb1),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giPlayerGarb1",
        Box::new(player_garb1),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giGetVisibleObject",
        Box::new(get_visible_object),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giGetVisibleMonster",
        Box::new(get_visible_monster),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giCheckPackProperty",
        Box::new(check_pack_property),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giGrantSystemUi",
        Box::new(grant_system_ui),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giOpenSystemUi",
        Box::new(open_system_ui),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giGrantSmithSystem",
        Box::new(grant_smith_system),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giGrantMagicSystem",
        Box::new(grant_magic_system),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giCheckMagicMastered",
        Box::new(check_magic_mastered),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giSelectDialogAddItem",
        Box::new(select_dialog_add_item),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giSelectDialogGetLastSelect",
        Box::new(select_dialog_get_last_select),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giGOBAttachToPlayer",
        Box::new(gob_attach_to_player),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giGOBAttachToCurrentPlayer",
        Box::new(gob_attach_to_current_player),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giGOBDetachFromPlayer",
        Box::new(gob_detach_from_player),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giGOBDetachFromCurrentPlayer",
        Box::new(gob_detach_from_current_player),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giEffectAttachToPlayer",
        Box::new(effect_attach_to_player),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giEffectAttachToCurrentPlayer",
        Box::new(effect_attach_to_current_player),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giEffectDetachFromPlayer",
        Box::new(effect_detach_from_player),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giEffectDetachFromCurrentPlayer",
        Box::new(effect_detach_from_current_player),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giEffectAttachToNpc",
        Box::new(effect_attach_to_npc),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giEffectDetachFromNpc",
        Box::new(effect_detach_from_npc),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giGOBAttachToNpc",
        Box::new(gob_attach_to_npc),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giGOBDetachFromNPC",
        Box::new(gob_detach_from_npc),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giGOBSetPosition",
        Box::new(gob_set_position),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giScriptClearCTXButCurrent",
        Box::new(script_clear_ctx_but_current),
    ));
    context.register_function(ScriptGlobalFunction::new("giAddMoney", Box::new(add_money)));
    context.register_function(ScriptGlobalFunction::new("giPayMoney", Box::new(pay_money)));
    context.register_function(ScriptGlobalFunction::new(
        "giHideGASkillObject",
        Box::new(hide_ga_skill_object),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giShowSignpost",
        Box::new(show_signpost),
    ));

    context.register_function(ScriptGlobalFunction::new(
        "giPlayerSetEmotion",
        Box::new(player_set_emotion),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giPlayerResetEmotion",
        Box::new(player_reset_emotion),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giPlayerCurrentSetEmotion",
        Box::new(player_current_set_emotion),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giPlayerCurrentResetEmotion",
        Box::new(player_current_reset_emotion),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giLINGSHALegsInjured",
        Box::new(lingsha_legs_injured),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giLINGSHALegsHealing",
        Box::new(lingsha_legs_healing),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giNpcSetEmotion",
        Box::new(npc_set_emotion),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giNpcResetEmotion",
        Box::new(npc_reset_emotion),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giGetPropertyNumb",
        Box::new(get_property_numb),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giPlayerCurrentGetPosX",
        Box::new(player_current_get_pos_x),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giPlayerCurrentGetPosY",
        Box::new(player_current_get_pos_y),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giPlayerCurrentGetPosZ",
        Box::new(player_current_get_pos_z),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giArenaGetName",
        Box::new(not_implemented),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giArenaGetArea",
        Box::new(not_implemented),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giArenaSkillEnable",
        Box::new(arena_skill_enable),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giShowInnDialog",
        Box::new(show_inn_dialog),
    ));

    context.register_function(ScriptGlobalFunction::new(
        "giGetInnDialogResult",
        Box::new(get_inn_dialog_result),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giPlayerTakeARest",
        Box::new(player_take_a_rest),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giIsNightTime",
        Box::new(is_night_time),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giPlayerSetPosRot1",
        Box::new(player_set_pos_rot),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giPlayerSetPosRot2",
        Box::new(player_set_pos_rot_npc),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giStartUiTimer",
        Box::new(start_ui_timer),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giPlayerForbidenSkill",
        Box::new(player_forbiden_skill),
    ));
    context.register_function(ScriptGlobalFunction::new("giGetMoney", Box::new(get_money)));
    context.register_function(ScriptGlobalFunction::new(
        "giSelectDialogSetDefaultSelect",
        Box::new(select_dialog_set_default_select),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giShowQuestDialog",
        Box::new(show_quest_dialog),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giGetQuestDialogResult",
        Box::new(get_quest_dialog_result),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giResetPlayerToJumpStart",
        Box::new(reset_player_to_jump_start),
    ));
    context.register_function(ScriptGlobalFunction::new("giGOBReset", Box::new(gob_reset)));
    context.register_function(ScriptGlobalFunction::new(
        "giCheckEquipInInventory",
        Box::new(check_equip_in_inventory),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giRemoveEquipment",
        Box::new(remove_equipment),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giAddPrescription",
        Box::new(add_prescription),
    ));

    context.register_function(ScriptGlobalFunction::new(
        "giEnableShadow",
        Box::new(enable_shadow),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giAddRoundTimes",
        Box::new(add_round_times),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giTimeScript",
        Box::new(time_script),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giTimeScriptTerminate",
        Box::new(time_script_terminate),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giConfigCombatGroundCamera",
        Box::new(config_combat_ground_camera),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giAddPlayerFavor",
        Box::new(add_player_favor),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giGetPalTestResult",
        Box::new(get_pal_test_result),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giSetMinimapLevel",
        Box::new(set_minimap_level),
    ));
    context.register_function(ScriptGlobalFunction::new("giPetShow", Box::new(pet_show)));
    context.register_function(ScriptGlobalFunction::new(
        "giNpcAttachEffect",
        Box::new(npc_attach_effect),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giNpcDetachEffect",
        Box::new(npc_detach_effect),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giMstAttachEffect",
        Box::new(mst_attach_effect),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giMstDetachEffect",
        Box::new(mst_detach_effect),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giPlayerHookEffect",
        Box::new(player_hook_effect),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giPlayerDetachEffect",
        Box::new(player_detach_effect),
    ));

    context.register_function(ScriptGlobalFunction::new(
        "giCommonDialogGetLastSelect",
        Box::new(common_dialog_get_last_select),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giConfigCombatVipMonster",
        Box::new(config_combat_vip_monster),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giEnableSTS",
        Box::new(enable_sts),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giClearUiTimer",
        Box::new(clear_ui_timer),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giPauseUiTimer",
        Box::new(pause_ui_timer),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giResumeUiTimer",
        Box::new(resume_ui_timer),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giSetFullRage",
        Box::new(set_full_rage),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giUiTimerGetSaveData",
        Box::new(ui_timer_get_save_data),
    ));

    context.register_function(ScriptGlobalFunction::new(
        "giScriptMusicPause",
        Box::new(script_music_pause),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giScriptMusicResume",
        Box::new(script_music_resume),
    ));
    context.register_function(ScriptGlobalFunction::new("giWait", Box::new(wait)));
    context.register_function(ScriptGlobalFunction::new("giTalk", Box::new(talk)));

    context.register_function(ScriptGlobalFunction::new(
        "giRandTalkPush",
        Box::new(rand_talk_push),
    ));
    context.register_function(ScriptGlobalFunction::new("giRandTalk", Box::new(rand_talk)));
    context.register_function(ScriptGlobalFunction::new(
        "giRandTalkRelease",
        Box::new(rand_talk_release),
    ));
    context.register_function(ScriptGlobalFunction::new("giTalkWait", Box::new(talk_wait)));
    context.register_function(ScriptGlobalFunction::new(
        "giPlayerDoAction",
        Box::new(player_do_action),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giPlayerEndAction",
        Box::new(player_end_action),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giPlayerCurrentDoAction",
        Box::new(player_current_do_action),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giPlayerCurrentEndAction",
        Box::new(player_current_end_action),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giPlayerSetPos",
        Box::new(player_set_pos),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giPlayerCurrentSetPos",
        Box::new(player_current_set_pos),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giPlayerSetRot",
        Box::new(player_set_rot),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giPlayerSetAng",
        Box::new(player_set_ang),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giPlayerCurrentSetAng",
        Box::new(player_current_set_ang),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giPlayerFaceToPlayer",
        Box::new(player_face_to_player),
    ));

    context.register_function(ScriptGlobalFunction::new(
        "giPlayerSetDir",
        Box::new(player_set_dir),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giPlayerFaceToNpc",
        Box::new(player_face_to_npc),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giPlayerWalkTo",
        Box::new(player_walk_to),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giPlayerRunTo",
        Box::new(player_run_to),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giPlayerCurrentWalkTo",
        Box::new(player_current_walk_to),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giPlayerBackTo",
        Box::new(player_back_to),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giPlayerBlendOut",
        Box::new(player_blend_out),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giPlayerBlendIn",
        Box::new(player_blend_in),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giPlayerFaceToCurrentPlayer",
        Box::new(player_face_to_current_player),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giCurrentPlayerFaceToNpc",
        Box::new(current_player_face_to_npc),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giPlayerDoActionRepeat",
        Box::new(player_do_action_repeat),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giPlayerEndActionRepeat",
        Box::new(player_end_action_repeat),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giPlayerEndMove",
        Box::new(player_end_move),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giCurrentPlayerEndMove",
        Box::new(current_player_end_move),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giNpcWalkTo",
        Box::new(npc_walk_to),
    ));

    context.register_function(ScriptGlobalFunction::new(
        "giNpcRunTo",
        Box::new(npc_run_to),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giNpcBackTo",
        Box::new(npc_back_to),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giNpcDoAction",
        Box::new(npc_do_action),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giNpcEndAction",
        Box::new(npc_end_action),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giNpcSetPos",
        Box::new(npc_set_pos),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giNpcSetRot",
        Box::new(npc_set_rot),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giNpcSetDir",
        Box::new(npc_set_dir),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giNpcFaceToNpc",
        Box::new(npc_face_to_npc),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giNpcFaceToPlayer",
        Box::new(npc_face_to_player),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giNpcBlendOut",
        Box::new(npc_blend_out),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giNpcBlendIn",
        Box::new(npc_blend_in),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giNpcFaceToCurrentPlayer",
        Box::new(npc_face_to_current_player),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giNpcResetDir",
        Box::new(npc_reset_dir),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giNpcDoActionRepeat",
        Box::new(npc_do_action_repeat),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giNpcEndActionRepeat",
        Box::new(npc_end_action_repeat),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giNpcEndMove",
        Box::new(npc_end_move),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giNpcSetAng",
        Box::new(npc_set_ang),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giCameraPrepare",
        Box::new(camera_prepare),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giCameraRunSingle",
        Box::new(camera_run_single),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giCameraRunCircle",
        Box::new(camera_run_circle),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giCameraWait",
        Box::new(camera_wait),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giFlashOutBlack",
        Box::new(flash_out_black),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giFlashInBlack",
        Box::new(flash_in_black),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giFlashOutWhite",
        Box::new(flash_out_white),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giFlashInWhite",
        Box::new(flash_in_white),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giFlashOutRed",
        Box::new(flash_out_red),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giFlashInRed",
        Box::new(flash_in_red),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giPlayMovie",
        Box::new(play_movie),
    ));

    context.register_function(ScriptGlobalFunction::new(
        "giObjectDoAction",
        Box::new(object_do_action),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giStartTradeSystem",
        Box::new(start_trade_system),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giStartPuzzleGame",
        Box::new(start_puzzle_game),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giStartJigsawGame",
        Box::new(start_jigsaw_game),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giOBJBlendOut",
        Box::new(obj_blend_out),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giOBJBlendIn",
        Box::new(obj_blend_in),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giMSTBlendOut",
        Box::new(mst_blend_out),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giMSTBlendIn",
        Box::new(mst_blend_in),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giShowCommonDialog",
        Box::new(show_common_dialog),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giShowSelectDialog",
        Box::new(show_select_dialog),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giGOBMovment",
        Box::new(gob_movment),
    ));

    context.register_function(ScriptGlobalFunction::new(
        "giShowTutorial",
        Box::new(show_tutorial),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giShowWorldMap",
        Box::new(show_world_map),
    ));
    context.register_function(ScriptGlobalFunction::new("giGOBScale", Box::new(gob_scale)));
    context.register_function(ScriptGlobalFunction::new(
        "giPlayerCurrentFaceToGOB",
        Box::new(player_current_face_to_gob),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giPlayerCurrentMovement",
        Box::new(player_current_movement),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giShowPoetry",
        Box::new(show_poetry),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giNPCFlyTo",
        Box::new(npc_fly_to),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giGotoLogoWait",
        Box::new(goto_logo_wait),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giShowCommonDialogInSelectMode",
        Box::new(show_common_dialog_in_select_mode),
    ));
    context.register_function(ScriptGlobalFunction::new(
        "giPlayMovieFinal",
        Box::new(play_movie_final),
    ));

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
fn map_player_slot(vm: &ScriptVm<Pal4VmContext>, player_id: i32) -> usize {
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
        .session_mut()
        .new_game()
        .expect("Cannot initialize PAL4 new game");
    Pal4FunctionState::Completed
}

fn camera_ctrl_ypr(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, _yaw: f32, _pitch: f32, _roll: f32, _is_instant: i32);
    Pal4FunctionState::Completed
}

fn camera_ctrl_dist(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, delta: f32, keep_target: i32);
    vm.vm_context
        .adjust_camera_distance(delta, keep_target & 0xff != 0);
    Pal4FunctionState::Completed
}

fn camera_ctrl_yprd(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, _yaw: f32, _pitch: f32, _roll: f32, _dist: f32, _is_instant: i32);
    Pal4FunctionState::Completed
}

fn camera_get_dist(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    let dist = vm.vm_context.camera_distance();
    vm.set_ret_value(dist);
    Pal4FunctionState::Completed
}

fn camera_get_yaw(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    let e = vm.vm_context.camera_euler_deg();
    vm.set_ret_value(e.y);
    Pal4FunctionState::Completed
}

fn camera_get_pitch(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    let e = vm.vm_context.camera_euler_deg();
    vm.set_ret_value(e.x);
    Pal4FunctionState::Completed
}

fn camera_get_roll(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    let e = vm.vm_context.camera_euler_deg();
    vm.set_ret_value(e.z);
    Pal4FunctionState::Completed
}

fn arena_load(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(
        vm,
        scn_str: i32,
        block_str: i32,
        _data_str: i32,
        show_loading: i32
    );

    let scn = get_str(vm, scn_str as usize).unwrap();
    let block = get_str(vm, block_str as usize).unwrap();

    // The outgoing block's periodic script (`giTimeScript`) dies with
    // its block; the incoming block's init registers its own.
    vm.vm_context.clear_time_script();

    // All scene swaps route through the deferred path so the
    // engine maintains a single invariant: pending_scene_load is
    // armed → director observes it in `update()` → spawns a
    // `Pal4TransitionDirector` that performs the swap during its
    // Loading phase → bumps `deferred_load_generation` → this
    // continuation resumes and wires up the `<scene>_<block>_init`
    // entry function. `show_loading == 0` only changes whether the
    // transition director paints overlay frames (silent → no
    // PAINTING / HOLDING; just an inline scene swap inside the
    // transition's Loading phase).
    let silent = show_loading == 0;
    let baseline = vm.vm_context.session().deferred_load_generation();
    let sub_block = get_str(vm, _data_str as usize).unwrap_or_default();
    log::info!(
        "giArenaLoad: scene='{}' block='{}' sub_block='{}' silent={}",
        scn,
        block,
        sub_block,
        silent
    );
    vm.vm_context
        .session()
        .request_scene_load(&scn, &block, &sub_block, silent);
    let scn_owned = scn.clone();
    let block_owned = block.clone();
    let sub_owned = sub_block.clone();
    Pal4FunctionState::Yield(Box::new(move |vm, _delta_sec| {
        if vm.vm_context.session().deferred_load_generation() == baseline {
            return ContinuationState::Loop;
        }
        // The director performed the load (success or failure) —
        // on failure, abort the surrounding script so follow-up
        // `giPlayer*` ops don't run against a half-loaded scene.
        if !vm.vm_context.session().last_deferred_load_succeeded() {
            log::error!(
                "giArenaLoad: deferred load_scene failed for scene='{}' \
                 block='{}'; aborting current script to prevent cascading \
                 panics.",
                scn_owned,
                block_owned
            );
            vm.abort_script();
            return ContinuationState::Completed;
        }
        let module = vm.vm_context.scene.borrow().module.clone().unwrap();
        set_block_init_function(vm, module, &scn_owned, &block_owned, &sub_owned);
        ContinuationState::Completed
    }))
}

/// Wire the VM to a freshly loaded block's `<scene>_<block>_init`
/// entry function.
///
/// When `giArenaLoad` named a gameplay-data sub-block (e.g. `M06/1`
/// with data `1a`), the init function belongs to the *sub-block*
/// (`M06_1A_init`) — the geometry block itself often has none. The
/// script spells sub-blocks in lower case while the compiled function
/// names keep the original case, so the lookup is case-insensitive.
fn set_block_init_function(
    vm: &mut ScriptVm<Pal4VmContext>,
    module: Rc<RefCell<ScriptModule>>,
    scene: &str,
    block: &str,
    sub_block: &str,
) {
    let mut candidates: Vec<String> = vec![];
    if !sub_block.is_empty() {
        candidates.push(format!("{}_{}_init", scene, sub_block));
    }
    candidates.push(format!("{}_{}_init", scene, block));

    for candidate in &candidates {
        let resolved = module
            .borrow()
            .functions
            .iter()
            .find(|f| f.name.eq_ignore_ascii_case(candidate))
            .map(|f| f.name.clone());
        if let Some(name) = resolved {
            vm.set_function_by_name2(module, &name);
            return;
        }
    }

    log::warn!(
        "No block init function found for scene='{}' block='{}' sub_block='{}' \
         (tried {:?})",
        scene,
        block,
        sub_block,
        candidates
    );
}

fn arena_ready(_: &str, _vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    Pal4FunctionState::Completed
}

fn arena_ready_restore(_: &str, _vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    Pal4FunctionState::Completed
}

fn arena_hint(_: &str, _vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    Pal4FunctionState::Completed
}

fn arena_come_from_here(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, _arena_name: i32, _come_from_here_name: i32);
    vm.set_ret_value(1);
    Pal4FunctionState::Completed
}

fn player_set_leader(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, leader_id: i32);

    vm.vm_context.set_leader(leader_id);

    Pal4FunctionState::Completed
}

fn player_set_visible(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, player_id: i32, is_visible: i32);
    vm.vm_context
        .enable_player(player_id as usize, is_visible != 0);
    Pal4FunctionState::Completed
}

fn player_attach_collision(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, _player_id: i32);
    Pal4FunctionState::Completed
}

fn player_detach_collision(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, _player_id: i32);
    Pal4FunctionState::Completed
}

fn player_lock(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    vm.vm_context.lock_player(true);

    Pal4FunctionState::Completed
}

fn player_unlock(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    vm.vm_context.lock_player(false);

    Pal4FunctionState::Completed
}

fn set_npc_visible(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, npc_name: i32, is_visible: i32);

    let npc_name = get_str(vm, npc_name as usize).unwrap();
    vm.vm_context.enable_npc(&npc_name, is_visible != 0);

    Pal4FunctionState::Completed
}

fn npc_create(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, _npc_name: i32, _behaviour_name: i32, _x_pos:f32,_y_pos:f32,_z_pos:f32);
    Pal4FunctionState::Completed
}

fn npc_delete(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm,_npc_name:i32);
    Pal4FunctionState::Completed
}

fn system_exchange(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm,_exchange_type:i32);
    Pal4FunctionState::Completed
}

fn monster_stop_pursuit(_: &str, _vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    Pal4FunctionState::Completed
}

fn camera_set_mode(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, camera_mode: i32, auto_seek: i32);
    vm.vm_context
        .set_camera_mode(camera_mode, auto_seek & 0xff != 0);
    Pal4FunctionState::Completed
}

fn get_goods_open_condition(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm,_goods_id:i32);
    vm.set_ret_value(1);
    Pal4FunctionState::Completed
}

fn npc_pause_beh(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm,_npc_name:i32);
    Pal4FunctionState::Completed
}

fn npc_resume_beh(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm,_npc_name:i32);
    Pal4FunctionState::Completed
}

fn open_weather(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm,_weather_type:i32);
    Pal4FunctionState::Completed
}

fn close_weather(_: &str, _vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    Pal4FunctionState::Completed
}

fn set_minimap_expmode(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm,_exp_mode:i32);
    Pal4FunctionState::Completed
}

fn get_randnum(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, min: i32, max: i32);
    use rand::Rng;
    let (lo, hi) = if min <= max { (min, max) } else { (max, min) };
    let v = if lo == hi {
        lo
    } else {
        rand::thread_rng().gen_range(lo..=hi)
    };
    vm.set_ret_value(v);
    Pal4FunctionState::Completed
}

fn set_temp_game_state(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm,_state:i32);
    Pal4FunctionState::Completed
}

fn flush_tail_y_angle(_: &str, _vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    Pal4FunctionState::Completed
}

fn add_combat_monster(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm,_monster_id:i32,_monster_type:i32);
    Pal4FunctionState::Completed
}

fn config_combat_param(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm,_is_auto_fight:i32,_auto_fight_skill_id:i32,_auto_fight_skill_percent:i32,_auto_fight_skill_target_count:i32);
    Pal4FunctionState::Completed
}

fn config_combat_bgm(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm,_bgm_name:i32);
    Pal4FunctionState::Completed
}

fn config_combat_camera(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm,_camera_name:i32);
    Pal4FunctionState::Completed
}

fn start_combat(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm,_combat_id:i32);
    Pal4FunctionState::Completed
}

fn set_object_visible(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, object_name: i32, is_visible: i32);

    let object_name = get_str(vm, object_name as usize).unwrap_or_default();
    vm.vm_context.enable_object(&object_name, is_visible != 0);

    Pal4FunctionState::Completed
}

fn add_property(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, property_id: i32, property_value: i32, show_notice: i32);
    vm.vm_context.change_reward(
        super::rewards::Reward::Property(property_id, property_value, false),
        show_notice != 0,
    );
    Pal4FunctionState::Completed
}

fn del_property(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, property_id: i32, property_value: i32, show_notice: i32);
    vm.vm_context.change_reward(
        super::rewards::Reward::Property(property_id, property_value, true),
        show_notice != 0,
    );
    Pal4FunctionState::Completed
}

fn player_in_team(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, player_id: i32, _is_in_team: i32);
    let slot = map_player_slot(vm, player_id);
    if slot >= super::states::persistent_state::PLAYER_COUNT {
        return Pal4FunctionState::Completed;
    }
    vm.vm_context.persistent_state_mut().set_in_team(slot, true);
    vm.vm_context.enable_player(slot, true);
    Pal4FunctionState::Completed
}

fn player_out_team(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, player_id: i32, _is_in_team: i32);
    let slot = map_player_slot(vm, player_id);
    if slot >= super::states::persistent_state::PLAYER_COUNT {
        return Pal4FunctionState::Completed;
    }
    vm.vm_context
        .persistent_state_mut()
        .set_in_team(slot, false);
    vm.vm_context.enable_player(slot, false);
    Pal4FunctionState::Completed
}

fn gom_touch(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, file_str: i32);
    let name = get_str(vm, file_str as usize).unwrap_or_default();
    if !vm.vm_context.touch_object_motion(&name) {
        log::debug!("giGOMTouch: '{}' unavailable or unsupported", name);
    }
    Pal4FunctionState::Completed
}

fn camera_set_collide(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, _collide: i32);
    Pal4FunctionState::Completed
}

fn camera_seek_to_player(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    vm.vm_context.seek_camera_to_leader();
    Pal4FunctionState::Completed
}

fn camera_auto_seek(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, auto_seek: i32);
    vm.vm_context
        .persistent_state_mut()
        .set_camera_auto_seek(auto_seek & 0xff != 0);
    Pal4FunctionState::Completed
}

fn player_set_attr(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, player_id: i32, attribute: i32, percent: i32);
    vm.vm_context
        .persistent_state_mut()
        .set_player_resource_percent(player_id, attribute, percent);
    Pal4FunctionState::Completed
}

fn player_get_leader(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    vm.set_ret_value(vm.vm_context.leader() as i32);
    Pal4FunctionState::Completed
}

fn set_player_level(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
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

fn add_player_equip(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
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

fn open_movie_flag(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, _flag_id: i32);
    Pal4FunctionState::Completed
}

fn add_quest_complete_percentage(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, percentage: i32);
    vm.vm_context
        .persistent_state_mut()
        .add_quest_percentage(percentage);
    Pal4FunctionState::Completed
}

fn add_equipment(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, equipment_id: i32, show_notice: i32);
    vm.vm_context.change_reward(
        super::rewards::Reward::Equipment(equipment_id, None, false),
        show_notice != 0,
    );
    Pal4FunctionState::Completed
}

fn player_current_set_visible(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, is_visible: i32);
    let leader = vm.vm_context.leader();
    vm.vm_context.enable_player(leader, is_visible != 0);
    Pal4FunctionState::Completed
}

fn set_full_hp(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    vm.vm_context
        .persistent_state_mut()
        .restore_party_resources(true);
    Pal4FunctionState::Completed
}

fn set_full_mp(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    vm.vm_context
        .persistent_state_mut()
        .restore_party_resources(false);
    Pal4FunctionState::Completed
}

fn get_player_level(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, player_id: i32);
    let slot = map_player_slot(vm, player_id);
    let level = vm.vm_context.persistent_state().player_level(slot);
    vm.set_ret_value(level);
    Pal4FunctionState::Completed
}

fn goto_logo(_: &str, _vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    Pal4FunctionState::Completed
}

fn player_unhold_act(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, player_id: i32);
    vm.vm_context.player_unhold_act(player_id);
    Pal4FunctionState::Completed
}

fn npc_unhold_act(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, file_str: i32);
    let name = get_str(vm, file_str as usize).unwrap_or_default();
    vm.vm_context.npc_unhold_act(&name);
    Pal4FunctionState::Completed
}

fn camera_set_dist_opt_enable(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm,_enable_dist_opt :i32);
    Pal4FunctionState::Completed
}

fn monster_set_hide(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm,_file_str:i32,_hide_monster :i32);
    Pal4FunctionState::Completed
}

fn game_object_set_research(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm,_file_str:i32,_research :i32);
    Pal4FunctionState::Completed
}

fn set_portrait(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, file_str: i32, left: i32);
    let file_name = get_str(vm, file_str as usize).unwrap();
    vm.vm_context.set_portrait(&file_name, left != 0);

    Pal4FunctionState::Completed
}

fn bgm_config_set_music(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, file_str: i32);
    if let Some(name) = get_str(vm, file_str as usize) {
        vm.vm_context.set_default_bgm(&name);
    }
    Pal4FunctionState::Completed
}

fn bgm_config_is_in_area(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, area_str: i32);
    let in_area = get_str(vm, area_str as usize)
        .map(|area| vm.vm_context.bgm_is_in_area(&area))
        .unwrap_or(false);
    vm.set_ret_value(in_area as i32);
    Pal4FunctionState::Completed
}

fn script_music_mute(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, _mute: i32);
    Pal4FunctionState::Completed
}

fn script_music_play(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, str: i32, _mode: i32, _fade_in: f32, _fade_out: f32);

    let name = get_str(vm, str as usize).unwrap();
    if let Err(e) = vm.vm_context.play_script_bgm(&name) {
        log::error!("Failed to play bgm: {}", e);
    }

    Pal4FunctionState::Completed
}

fn script_music_stop(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, _flag: i32, _fade_in: f32);
    vm.vm_context.stop_script_bgm();
    Pal4FunctionState::Completed
}

fn arena_music_stop(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    // No separate "arena music" channel yet; arena BGM rides the regular
    // BGM source, so stopping the BGM gives the correct audible result.
    // _fade_out ignored (audio backend lacks per-source fade).
    as_params!(vm, _fade_out: f32);
    vm.vm_context.stop_script_bgm();
    Pal4FunctionState::Completed
}

fn world_map_set_state(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, file_str: i32, state_id: i32);
    if let Some(name) = get_str(vm, file_str as usize) {
        vm.vm_context.session().set_world_map_state(&name, state_id);
    }
    Pal4FunctionState::Completed
}

fn get_puzzle_game_result(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    vm.set_ret_value(1);
    Pal4FunctionState::Completed
}

fn always_jump(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, _jump: i32);
    Pal4FunctionState::Completed
}

fn sound_2d_play(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, name_str: i32, _times: i32);

    let name = get_str(vm, name_str as usize).unwrap();
    match vm.vm_context.play_sound(&name) {
        Ok(id) => vm.set_ret_value(id),
        Err(e) => log::error!("Failed to play sound: {}", e),
    }

    Pal4FunctionState::Completed
}

fn sound_2d_stop(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    vm.vm_context.stop_all_sounds();
    Pal4FunctionState::Completed
}

fn sound_2d_stop_id(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, sound_id: i32);
    vm.vm_context.stop_sound(sound_id);

    Pal4FunctionState::Completed
}

fn cg_eff_play(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, _eff_id: i32);
    Pal4FunctionState::Completed
}

fn cg_eff_stop(_: &str, _vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    Pal4FunctionState::Completed
}

fn effect_play(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, _file_str:i32,_effect_id:i32,_x:f32,_y:f32,_z:f32);
    Pal4FunctionState::Completed
}

fn effect_play_with_player(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm,_file_str:i32,_effect_id:i32,_player_id:i32);
    Pal4FunctionState::Completed
}

fn effect_play_with_current_player(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm,_file_str:i32,_effect_id:i32);
    Pal4FunctionState::Completed
}

fn effect_play_with_npc(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm,_file_str:i32,_effect_id:i32,_npc_file_str:i32);
    Pal4FunctionState::Completed
}

fn effect_play_with_obj(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm,_file_str:i32,_effect_id:i32,_obj_file_str:i32);
    Pal4FunctionState::Completed
}

fn effect_stop_with_obj(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm,_obj_file_str:i32);
    Pal4FunctionState::Completed
}

fn show_hint(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm,_hint_file_str:i32,_x:f32,_y:f32);
    Pal4FunctionState::Completed
}

fn player_add_skill(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, player_id: i32, skill_id: i32, _add_skill: i32);
    let slot = map_player_slot(vm, player_id);
    vm.vm_context
        .persistent_state_mut()
        .add_skill(slot, skill_id);
    Pal4FunctionState::Completed
}

fn monster_set_visible(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm,_monster_file_str:i32,_visible_monster:i32);
    Pal4FunctionState::Completed
}

fn player_random_position(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm,_player_id:i32,_x:f32,_y:f32);
    Pal4FunctionState::Completed
}

fn player_current_random_position(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm,_x:f32,_y:f32);
    Pal4FunctionState::Completed
}

fn event_volume_visible(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm,_event_file_str:i32,_visible_event:i32);
    Pal4FunctionState::Completed
}

fn all_player_garb2(_: &str, _vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    Pal4FunctionState::Completed
}

fn player_garb2(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm,_player_id:i32);
    Pal4FunctionState::Completed
}

fn all_player_garb1(_: &str, _vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    Pal4FunctionState::Completed
}

fn player_garb1(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm,_player_id:i32);
    Pal4FunctionState::Completed
}

fn get_visible_object(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, obj_file_str: i32);
    let name = get_str(vm, obj_file_str as usize).unwrap_or_default();
    let visible = vm.vm_context.scene.borrow().object_active(&name);
    vm.set_ret_value(if visible { 1 } else { 0 });
    log::debug!("giGetVisibleObject '{}' -> {}", name, visible);
    Pal4FunctionState::Completed
}

fn get_visible_monster(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, monster_file_str: i32);
    let name = get_str(vm, monster_file_str as usize).unwrap_or_default();
    // Monsters are tracked alongside NPCs in the PAL4 scene.
    let visible = vm
        .vm_context
        .scene
        .borrow()
        .get_npc(&name)
        .map(|e| e.visible())
        .unwrap_or(false);
    vm.set_ret_value(if visible { 1 } else { 0 });
    Pal4FunctionState::Completed
}

fn check_pack_property(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, property_id: i32, property_value: i32);
    let count = vm
        .vm_context
        .persistent_state()
        .equipment_count(property_id);
    vm.set_ret_value(if count >= property_value { 1 } else { 0 });
    Pal4FunctionState::Completed
}

fn grant_system_ui(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, ui_id: i32, enabled: i32);
    vm.vm_context
        .persistent_state_mut()
        .grant_menu(ui_id, enabled != 0);
    Pal4FunctionState::Completed
}

fn open_system_ui(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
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

fn grant_smith_system(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, smith1: i32, smith2: i32, smith3: i32, smith4: i32);
    vm.vm_context.session_mut().state_mut().grant_smith_system(
        smith1 != 0,
        smith2 != 0,
        smith3 != 0,
        smith4 != 0,
    );
    Pal4FunctionState::Completed
}

fn grant_magic_system(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, magic1: i32, magic2: i32);
    vm.vm_context
        .session_mut()
        .state_mut()
        .grant_magic_system(magic1 != 0, magic2 != 0);
    Pal4FunctionState::Completed
}

fn check_magic_mastered(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    // PAL4's `giCheckMagicMastered` (`0x005d61b0` -> `0x0042faf0`) takes no
    // stack arguments and returns via AngelScript `r1` (`Rret4`): 1 iff any
    // in-team party member has learned at least one spell in any element.
    let mastered = vm.vm_context.session().state().any_party_magic_mastered();
    vm.set_ret_value(i32::from(mastered));
    Pal4FunctionState::Completed
}

fn select_dialog_add_item(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, item_file_str: i32);
    if let Some(item) = get_str(vm, item_file_str as usize) {
        vm.vm_context.session().push_dialog_choice(item);
    }
    Pal4FunctionState::Completed
}

fn select_dialog_get_last_select(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    let choice = vm.vm_context.session().take_select_dialog_choice();
    vm.set_ret_value(choice);
    Pal4FunctionState::Completed
}

fn gob_attach_to_player(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm,_gob_file_str:i32,_attach_file_str:i32,_player_id:i32,_attach_gob:i32);
    Pal4FunctionState::Completed
}

fn gob_attach_to_current_player(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm,_gob_file_str:i32,_attach_file_str:i32,_attach_gob:i32);
    Pal4FunctionState::Completed
}

fn gob_detach_from_player(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm,_player_id:i32);
    Pal4FunctionState::Completed
}

fn gob_detach_from_current_player(_: &str, _vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    Pal4FunctionState::Completed
}

fn effect_attach_to_player(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm,_player_id:i32,_effect_file_str:i32,_attach_effect:i32);
    Pal4FunctionState::Completed
}

fn effect_attach_to_current_player(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm,_effect_file_str:i32,_attach_effect:i32);
    Pal4FunctionState::Completed
}

fn effect_detach_from_player(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm,_player_id:i32);
    Pal4FunctionState::Completed
}

fn effect_detach_from_current_player(
    _: &str,
    _vm: &mut ScriptVm<Pal4VmContext>,
) -> Pal4FunctionState {
    Pal4FunctionState::Completed
}

fn effect_attach_to_npc(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, _npc_file_str: i32, _effect_file_str: i32, _attach_effect: i32);
    Pal4FunctionState::Completed
}

fn effect_detach_from_npc(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, _npc_file_str: i32);
    Pal4FunctionState::Completed
}

fn gob_attach_to_npc(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, _gob_file_str: i32, _attach_file_str: i32, _npc_file_str: i32, _attach_gob: i32);
    Pal4FunctionState::Completed
}

fn gob_detach_from_npc(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, _npc_file_str: i32);
    Pal4FunctionState::Completed
}

fn gob_set_position(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, name_str: i32, x: f32, y: f32, z: f32);

    let name = get_str(vm, name_str as usize).unwrap_or_default();
    if !vm
        .vm_context
        .scene
        .borrow_mut()
        .set_object_position(&name, x, y, z)
    {
        log::warn!("giGOBSetPosition: unknown object '{}'", name);
    }
    let entity = vm.vm_context.scene.borrow().get_object(&name);
    if let Some(entity) = entity {
        vm.vm_context.persist_fixed_platform(&entity);
    }
    Pal4FunctionState::Completed
}

fn script_clear_ctx_but_current(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    vm.clear_contexts_but_current();
    Pal4FunctionState::Completed
}

fn add_money(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, money_amount: i32, show_notice: i32);
    vm.vm_context.change_reward(
        super::rewards::Reward::Money(money_amount, false),
        show_notice != 0,
    );
    Pal4FunctionState::Completed
}

fn pay_money(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, money_amount: i32, show_notice: i32);
    vm.vm_context.change_reward(
        super::rewards::Reward::Money(money_amount, true),
        show_notice != 0,
    );
    Pal4FunctionState::Completed
}

fn hide_ga_skill_object(_: &str, _vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    Pal4FunctionState::Completed
}

fn show_signpost(_: &str, _vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    Pal4FunctionState::Completed
}

fn player_set_emotion(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, _player_id: i32, _emotion_file_str: i32);
    Pal4FunctionState::Completed
}

fn player_reset_emotion(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, _player_id: i32);
    Pal4FunctionState::Completed
}

fn player_current_set_emotion(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, _emotion_file_str: i32);
    Pal4FunctionState::Completed
}

fn player_current_reset_emotion(_: &str, _vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    Pal4FunctionState::Completed
}

fn lingsha_legs_injured(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, _injured_file_str: i32);
    Pal4FunctionState::Completed
}

fn lingsha_legs_healing(_: &str, _vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    Pal4FunctionState::Completed
}

fn npc_set_emotion(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, _npc_file_str:i32,_emotion_file_str:i32);
    Pal4FunctionState::Completed
}

fn npc_reset_emotion(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm,_npc_file_str:i32);
    Pal4FunctionState::Completed
}

fn get_property_numb(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, property_id: i32);
    let count = vm
        .vm_context
        .persistent_state()
        .equipment_count(property_id);
    vm.set_ret_value(count);
    Pal4FunctionState::Completed
}

fn player_current_get_pos_x(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    let p = vm.vm_context.get_player_pos(-1);
    vm.set_ret_value(p.x);
    Pal4FunctionState::Completed
}

fn player_current_get_pos_y(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    let p = vm.vm_context.get_player_pos(-1);
    vm.set_ret_value(p.y);
    Pal4FunctionState::Completed
}

fn player_current_get_pos_z(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    let p = vm.vm_context.get_player_pos(-1);
    vm.set_ret_value(p.z);
    Pal4FunctionState::Completed
}

fn arena_skill_enable(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, _enable: i32);
    Pal4FunctionState::Completed
}

fn show_inn_dialog(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, _show: i32);
    Pal4FunctionState::Completed
}

fn get_inn_dialog_result(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    vm.set_ret_value(1);
    Pal4FunctionState::Completed
}

fn player_take_a_rest(_: &str, _vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    Pal4FunctionState::Completed
}

fn is_night_time(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    vm.set_ret_value(1);
    Pal4FunctionState::Completed
}

fn player_set_pos_rot(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, player_id: i32, x: f32, y: f32, z: f32, rot: f32);
    vm.vm_context.set_player_pos(player_id, &Vec3::new(x, y, z));
    vm.vm_context.set_player_ang(player_id, rot);
    Pal4FunctionState::Completed
}

fn player_set_pos_rot_npc(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, npc_str: i32, x: f32, y: f32, z: f32, rot: f32);
    let name = get_str(vm, npc_str as usize).unwrap_or_default();
    vm.vm_context.npc_set_pos(&name, &Vec3::new(x, y, z));
    vm.vm_context.npc_set_ang(&name, rot);
    Pal4FunctionState::Completed
}

fn start_ui_timer(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, _timer_id: i32, _timer_file_str: i32);
    Pal4FunctionState::Completed
}

fn player_forbiden_skill(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, _player_id: i32, _skill_id: i32, _forbiden_skill: i32);
    Pal4FunctionState::Completed
}

fn get_money(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    let money = vm.vm_context.persistent_state().money();
    vm.set_ret_value(money);
    Pal4FunctionState::Completed
}

fn select_dialog_set_default_select(
    _: &str,
    vm: &mut ScriptVm<Pal4VmContext>,
) -> Pal4FunctionState {
    as_params!(vm, select_id: i32);
    vm.vm_context.session().set_default_dialog_choice(select_id);
    Pal4FunctionState::Completed
}

fn show_quest_dialog(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, quest_file_str: i32);
    let text = get_str(vm, quest_file_str as usize).unwrap_or_default();
    if text.is_empty() {
        return Pal4FunctionState::Completed;
    }
    begin_dialog(vm, &text, DialogKind::Confirmation, [0.5, 0.5])
}

fn get_quest_dialog_result(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    let choice = vm.vm_context.session().take_common_dialog_choice();
    vm.set_ret_value(i32::from(choice == 1));
    Pal4FunctionState::Completed
}

fn reset_player_to_jump_start(_: &str, _vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    Pal4FunctionState::Completed
}

fn gob_reset(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, name_str: i32);

    let name = get_str(vm, name_str as usize).unwrap_or_default();
    if !vm.vm_context.scene.borrow_mut().reset_object(&name) {
        log::warn!("giGOBReset: unknown object '{}'", name);
    }
    let entity = vm.vm_context.scene.borrow().get_object(&name);
    if let Some(entity) = entity {
        vm.vm_context.persist_object_motion(&entity);
        vm.vm_context.persist_fixed_platform(&entity);
    }
    Pal4FunctionState::Completed
}

fn check_equip_in_inventory(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, equip_id: i32);
    let has = vm.vm_context.persistent_state().has_equipment(equip_id);
    vm.set_ret_value(if has { 1 } else { 0 });
    Pal4FunctionState::Completed
}

fn remove_equipment(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, equip_id: i32, show_notice: i32);
    vm.vm_context.change_reward(
        super::rewards::Reward::Equipment(equip_id, None, true),
        show_notice != 0,
    );
    Pal4FunctionState::Completed
}

fn add_prescription(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, prescription_id: i32, _notify: i32);
    vm.vm_context
        .session_mut()
        .state_mut()
        .add_prescription(prescription_id);
    Pal4FunctionState::Completed
}

fn enable_shadow(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm,_enable_shadow :i32);
    Pal4FunctionState::Completed
}

fn add_round_times(_: &str, _vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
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

fn config_combat_ground_camera(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm,_camera_file_str:i32);
    Pal4FunctionState::Completed
}

fn add_player_favor(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm,_player_id:i32,_favor_id:i32,_favor_value:i32);
    Pal4FunctionState::Completed
}

fn get_pal_test_result(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm,_test_id:i32);
    vm.set_ret_value(1);
    Pal4FunctionState::Completed
}

fn set_minimap_level(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm,_level_id:i32);
    Pal4FunctionState::Completed
}

fn pet_show(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm,_show_pet:i32);
    Pal4FunctionState::Completed
}

fn npc_attach_effect(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm,_npc_file_str:i32,_effect_file_str:i32,_effect_id:i32);
    Pal4FunctionState::Completed
}

fn npc_detach_effect(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm,_npc_file_str:i32);
    Pal4FunctionState::Completed
}

fn mst_attach_effect(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm,_mst_file_str:i32,_effect_file_str:i32,_effect_id:i32);
    Pal4FunctionState::Completed
}

fn mst_detach_effect(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm,_mst_file_str:i32);
    Pal4FunctionState::Completed
}

fn player_hook_effect(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm,_player_id:i32,_effect_file_str:i32,_effect_id:i32);
    Pal4FunctionState::Completed
}

fn player_detach_effect(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm,_player_id:i32);
    Pal4FunctionState::Completed
}

fn common_dialog_get_last_select(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    let choice = vm.vm_context.session().take_common_dialog_choice();
    vm.set_ret_value(choice);
    Pal4FunctionState::Completed
}

fn config_combat_vip_monster(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, _monster_id: i32);
    Pal4FunctionState::Completed
}

fn enable_sts(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, _sts_id: i32);
    Pal4FunctionState::Completed
}

fn clear_ui_timer(_: &str, _vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    Pal4FunctionState::Completed
}

fn pause_ui_timer(_: &str, _vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    Pal4FunctionState::Completed
}

fn resume_ui_timer(_: &str, _vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    Pal4FunctionState::Completed
}

fn set_full_rage(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    vm.vm_context.persistent_state_mut().restore_party_rage();
    Pal4FunctionState::Completed
}

fn ui_timer_get_save_data(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    vm.set_ret_value(1);
    Pal4FunctionState::Completed
}

fn script_music_pause(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    vm.vm_context.pause_bgm();
    Pal4FunctionState::Completed
}

fn script_music_resume(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    vm.vm_context.resume_bgm();
    Pal4FunctionState::Completed
}

fn wait(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, time: f64);

    let mut time = time as f32;
    Pal4FunctionState::Yield(Box::new(move |vm, delta_sec| {
        if time <= 0.0 || vm.vm_context().fast_forward() {
            ContinuationState::Completed
        } else {
            time = time - delta_sec;
            ContinuationState::Loop
        }
    }))
}

fn talk(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, str: i32);

    // Voice support is distribution-dependent: voiced PAL4 builds push an extra
    // string-handle argument (the voice file name) after the dialog text, while
    // voice-less builds push only the text. The VM keeps no per-call parameter
    // frame (`fp` is a fixed constant, only `sp` moves), so the two layouts
    // cannot be told apart structurally. We detect the voice argument
    // heuristically: peek the next value and only consume it when it is a live
    // string handle on the heap. This keeps the stack balanced on voiced builds
    // (no leak) without over-popping the caller's data on voice-less builds.
    if let Some(voice) = vm.stack_peek::<i32>() {
        let voice_name = vm.heap.get(voice as usize).cloned().flatten();
        if let Some(voice_name) = voice_name {
            if voice_name.len() == 5 && voice_name.starts_with("4") {
                vm.stack_pop::<i32>();
                if let Err(e) = vm.vm_context.play_voice(&voice_name) {
                    log::debug!("Play voice failed: {}", e);
                }
            }
        }
    }

    let text = get_str(vm, str as usize).unwrap();
    begin_dialog(vm, &text, DialogKind::Talk, [0.5, 0.5])
}

fn begin_dialog(
    vm: &mut ScriptVm<Pal4VmContext>,
    text: &str,
    kind: DialogKind,
    position: [f32; 2],
) -> Pal4FunctionState {
    let session = vm.vm_context.session_handle();
    let choices = match kind {
        DialogKind::Selection => {
            let choices = session.borrow().dialog_choices();
            if choices.is_empty() {
                vec!["确定".into()]
            } else {
                choices
            }
        }
        DialogKind::Confirmation => vec!["是".into(), "否".into()],
        _ => Vec::new(),
    };
    session.borrow().show_dialog_choices(choices.clone());
    session.borrow().set_dialog_open(true);
    let default_selection = if kind == DialogKind::Selection {
        session.borrow().default_dialog_choice()
    } else {
        0
    };
    let mut presenter = NativeDialogPresenter::new(
        &vm.vm_context.loader,
        kind,
        choices,
        position,
        default_selection,
    );
    vm.vm_context.dialog_box.set_text_with_color(
        text,
        presenter.text_color(),
        kind == DialogKind::Talk,
    );
    presenter.prime_input(vm.vm_context.ui.ui(), &*vm.vm_context.input.borrow());
    Pal4FunctionState::Yield(Box::new(move |vm, delta_sec| {
        let choice = if presenter.choice_count() > 0 {
            session
                .borrow()
                .poll_dialog_choice(presenter.choice_count())
        } else {
            None
        };
        let fast = vm.vm_context.fast_forward();
        // Fast-forward skips narration, never a decision that changes the plot.
        let answer = choice.or_else(|| {
            if fast && presenter.choice_count() == 0 {
                Some(1)
            } else {
                presenter.update(
                    &vm.vm_context.dialog_box,
                    vm.vm_context.ui.ui(),
                    &*vm.vm_context.input.borrow(),
                    delta_sec,
                )
            }
        });
        if let Some(answer) = answer {
            if presenter.choice_count() > 0 {
                session.borrow().complete_dialog_choice(answer);
            }
            if fast {
                vm.vm_context.stop_voice();
            }
            vm.vm_context.dialog_box.close();
            session.borrow().set_dialog_open(false);
            ContinuationState::Completed
        } else {
            ContinuationState::Loop
        }
    }))
}

fn rand_talk_push(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, _talk_file_str: i32);
    Pal4FunctionState::Completed
}

fn rand_talk(_: &str, _vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    Pal4FunctionState::Completed
}

fn rand_talk_release(_: &str, _vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    Pal4FunctionState::Completed
}

fn talk_wait(_: &str, _vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    Pal4FunctionState::Completed
}

fn player_do_action(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, player: i32, action_str: i32, flag: i32, _sync: i32);

    let action = get_str(vm, action_str as usize).unwrap();
    vm.vm_context.player_do_action(player, &action, flag);

    Pal4FunctionState::Completed
}

/// Upper bound on how long `giPlayerEndAction` /
/// `giPlayerCurrentEndAction` will wait for an action to play out
/// before giving up and letting the script continue. PAL4 actions are
/// only a few seconds long, so anything beyond this is an engine-side
/// stall — and stalling here freezes the entire game.
const END_ACTION_TIMEOUT_SEC: f32 = 10.0;

fn player_end_action(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, player_id: i32);

    // PAL4 cutscenes pair `giPlayerDoAction(_, _, -1)` (which
    // starts an animation in `PauseOnHold` mode — playback
    // pauses at the "hold" event marker) with a later
    // `giPlayerEndAction(_)` that semantically means "release
    // any pending hold and wait for the animation to finish
    // playing out". The retail engine implicitly unholds; if we
    // don't, scripts wedge at the first unbalanced
    // PauseOnHold/EndAction pair (very common in M01 / Q01
    // dialog scenes — see `progress notes #M01-wedge`). Issue
    // the unhold up front so the continuation can observe a
    // natural Stopped state.
    vm.vm_context.player_unhold_act(player_id);

    let mut waited = 0.0f32;
    Pal4FunctionState::Yield(Box::new(move |vm, delta_sec| {
        if vm.vm_context.player_act_completed(player_id) {
            ContinuationState::Completed
        } else {
            // Safety net: never let a stuck armature wedge the whole
            // script (and with it the game). Actions in PAL4 are at
            // most a few seconds long.
            waited += delta_sec;
            if waited > END_ACTION_TIMEOUT_SEC {
                log::warn!(
                    "giPlayerEndAction({}): action did not complete within {}s; continuing",
                    player_id,
                    END_ACTION_TIMEOUT_SEC
                );
                return ContinuationState::Completed;
            }
            ContinuationState::Loop
        }
    }))
}

fn player_current_do_action(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, action_str: i32, flag: i32, _sync: i32);

    let action = get_str(vm, action_str as usize).unwrap();
    vm.vm_context.player_do_action(-1, &action, flag);

    Pal4FunctionState::Completed
}

fn player_current_end_action(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    // Mirror `player_end_action`'s implicit unhold for the current
    // leader — **once**, before yielding. Re-issuing it from inside
    // the continuation re-`play()`s the armature every frame, so the
    // moment playback reaches `Stopped` it is flipped straight back
    // to `Playing` and `player_act_completed` never observes the end:
    // the script wedges forever (M06's `func7002` lamp puzzle).
    vm.vm_context.player_unhold_act(-1);

    let mut waited = 0.0f32;
    Pal4FunctionState::Yield(Box::new(move |vm, delta_sec| {
        if vm.vm_context.player_act_completed(-1) {
            ContinuationState::Completed
        } else {
            waited += delta_sec;
            if waited > END_ACTION_TIMEOUT_SEC {
                log::warn!(
                    "giPlayerCurrentEndAction: action did not complete within {}s; continuing",
                    END_ACTION_TIMEOUT_SEC
                );
                return ContinuationState::Completed;
            }
            ContinuationState::Loop
        }
    }))
}

fn player_set_pos(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, player_id: i32, x: f32, y: f32, z: f32);
    vm.vm_context.set_player_pos(player_id, &Vec3::new(x, y, z));
    Pal4FunctionState::Completed
}

fn player_current_set_pos(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, x:f32, y:f32, z:f32);
    vm.vm_context.set_player_pos(-1, &Vec3::new(x, y, z));
    Pal4FunctionState::Completed
}

fn player_set_rot(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, _player_id: i32, rot_file_str: i32);
    let rot_file = get_str(vm, rot_file_str as usize).unwrap();
    println!("rot_file {}", rot_file);

    Pal4FunctionState::Completed
}

fn player_set_ang(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, player_id: i32, ang: f32);
    vm.vm_context.set_player_ang(player_id, ang);
    Pal4FunctionState::Completed
}

fn player_current_set_ang(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, ang: f32);

    vm.vm_context.set_player_ang(-1, ang);

    Pal4FunctionState::Completed
}

fn player_face_to_player(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, player1_id: i32, player2_id: i32, _sync: i32);
    let target = vm.vm_context.get_player_pos(player2_id);
    vm.vm_context.face_player_to_pos(player1_id, &target);
    Pal4FunctionState::Completed
}

fn player_set_dir(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, player_id: i32, direction: f32, sync: i32);

    vm.vm_context.player_rotate_to(player_id, direction);

    if sync == 1 && vm.vm_context.player_rotating(player_id) {
        Pal4FunctionState::Yield(Box::new(move |vm, _| {
            if vm.vm_context.player_rotating(player_id) {
                ContinuationState::Loop
            } else {
                ContinuationState::Completed
            }
        }))
    } else {
        Pal4FunctionState::Completed
    }
}

fn player_face_to_npc(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, player_id: i32, npc_str: i32, _sync: i32);
    let name = get_str(vm, npc_str as usize).unwrap_or_default();
    if let Some(target) = vm.vm_context.npc_pos(&name) {
        vm.vm_context.face_player_to_pos(player_id, &target);
    }
    Pal4FunctionState::Completed
}

fn wait_player_move(
    vm: &mut ScriptVm<Pal4VmContext>,
    player_id: i32,
    sync: i32,
) -> Pal4FunctionState {
    if sync == 1 && vm.vm_context.player_moving(player_id) {
        Pal4FunctionState::Yield(Box::new(move |vm, _| {
            if vm.vm_context.player_moving(player_id) {
                ContinuationState::Loop
            } else {
                ContinuationState::Completed
            }
        }))
    } else {
        Pal4FunctionState::Completed
    }
}

fn wait_npc_move(
    vm: &mut ScriptVm<Pal4VmContext>,
    npc_name: String,
    sync: i32,
) -> Pal4FunctionState {
    if sync == 1 && vm.vm_context.npc_moving(&npc_name) {
        Pal4FunctionState::Yield(Box::new(move |vm, _| {
            if vm.vm_context.npc_moving(&npc_name) {
                ContinuationState::Loop
            } else {
                ContinuationState::Completed
            }
        }))
    } else {
        Pal4FunctionState::Completed
    }
}

fn player_walk_to(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, player_id:i32, x:f32, y:f32, z:f32, sync:i32);

    vm.vm_context
        .player_to(player_id, &Vec3::new(x, y, z), false);
    wait_player_move(vm, player_id, sync)
}

fn player_run_to(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, player_id:i32, x:f32, y:f32, z:f32, sync:i32);

    vm.vm_context
        .player_to(player_id, &Vec3::new(x, y, z), true);
    wait_player_move(vm, player_id, sync)
}

fn player_current_walk_to(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, x: f32, y: f32, z: f32, sync: i32);
    vm.vm_context.player_to(-1, &Vec3::new(x, y, z), false);
    wait_player_move(vm, -1, sync)
}

fn player_back_to(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, player_id:i32, x:f32, y:f32, z:f32, sync:i32);

    vm.vm_context
        .player_to(player_id, &Vec3::new(x, y, z), false);
    wait_player_move(vm, player_id, sync)
}

fn player_blend_out(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm,player:i32,duration:f32,sync:i32);
    player_blend(vm, player, duration, sync, false)
}

fn player_blend_in(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm,player:i32,duration:f32,sync:i32);
    player_blend(vm, player, duration, sync, true)
}

fn player_blend(
    vm: &mut ScriptVm<Pal4VmContext>,
    player: i32,
    duration: f32,
    sync: i32,
    visible: bool,
) -> Pal4FunctionState {
    let completed = vm.vm_context.blend_player(player, duration, visible);
    if sync == 1 && !completed.get() {
        Pal4FunctionState::Yield(Box::new(move |_, _| {
            if completed.get() {
                ContinuationState::Completed
            } else {
                ContinuationState::Loop
            }
        }))
    } else {
        Pal4FunctionState::Completed
    }
}

fn player_face_to_current_player(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, player_id: i32, _sync: i32);
    let target = vm.vm_context.get_player_pos(-1);
    vm.vm_context.face_player_to_pos(player_id, &target);
    Pal4FunctionState::Completed
}

fn current_player_face_to_npc(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, npc_str: i32, _sync: i32);
    let name = get_str(vm, npc_str as usize).unwrap_or_default();
    if let Some(target) = vm.vm_context.npc_pos(&name) {
        vm.vm_context.face_player_to_pos(-1, &target);
    }
    Pal4FunctionState::Completed
}

fn player_do_action_repeat(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, player: i32, action_str: i32);
    let action = get_str(vm, action_str as usize).unwrap();
    vm.vm_context.player_do_action(player, &action, 0);

    Pal4FunctionState::Completed
}

fn player_end_action_repeat(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, player_id: i32);
    vm.vm_context.player_unhold_act(player_id);
    Pal4FunctionState::Completed
}

fn player_end_move(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, player_id:i32);

    Pal4FunctionState::Yield(Box::new(move |vm, _delta_sec| {
        if vm.vm_context.player_moving(player_id) {
            ContinuationState::Loop
        } else {
            ContinuationState::Completed
        }
    }))
}

fn current_player_end_move(_: &str, _vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    Pal4FunctionState::Yield(Box::new(move |vm, _delta_sec| {
        if vm.vm_context.player_moving(-1) {
            ContinuationState::Loop
        } else {
            ContinuationState::Completed
        }
    }))
}

fn npc_walk_to(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, npc_file_str: i32, x: f32, y: f32, z: f32, sync: i32);

    let npc_name = get_str(vm, npc_file_str as usize).unwrap();
    vm.vm_context.npc_to(&npc_name, &Vec3::new(x, y, z), false);
    wait_npc_move(vm, npc_name, sync)
}

fn npc_run_to(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, npc_file_str: i32, x: f32, y: f32, z: f32, sync: i32);

    let npc_name = get_str(vm, npc_file_str as usize).unwrap();
    vm.vm_context.npc_to(&npc_name, &Vec3::new(x, y, z), true);
    wait_npc_move(vm, npc_name, sync)
}

fn npc_back_to(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, npc_file_str: i32, x: f32, y: f32, z: f32, sync: i32);

    let npc_name = get_str(vm, npc_file_str as usize).unwrap();
    vm.vm_context.npc_to(&npc_name, &Vec3::new(x, y, z), false);
    wait_npc_move(vm, npc_name, sync)
}

fn npc_do_action(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, npc_file_str: i32, action_file_str: i32, flag: i32, _sync: i32);
    let name = get_str(vm, npc_file_str as usize).unwrap_or_default();
    let action = get_str(vm, action_file_str as usize).unwrap_or_default();
    vm.vm_context.npc_do_action(&name, &action, flag);
    Pal4FunctionState::Completed
}

fn npc_end_action(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, npc_file_str: i32, _end_action: i32);
    let name = get_str(vm, npc_file_str as usize).unwrap_or_default();
    vm.vm_context.npc_unhold_act(&name);
    Pal4FunctionState::Completed
}

fn npc_set_pos(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, npc_str: i32, x: f32, y: f32, z: f32);
    let name = get_str(vm, npc_str as usize).unwrap_or_default();
    vm.vm_context.npc_set_pos(&name, &Vec3::new(x, y, z));
    Pal4FunctionState::Completed
}

fn npc_set_rot(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, npc_str: i32, rot_str: i32);
    // PAL4 passes a string token resolved via lookup tables we don't
    // model yet. Forward numeric literals; otherwise leave the
    // rotation untouched.
    if let Some(s) = get_str(vm, rot_str as usize) {
        if let Ok(ang) = s.trim().parse::<f32>() {
            let name = get_str(vm, npc_str as usize).unwrap_or_default();
            vm.vm_context.npc_set_ang(&name, ang);
        }
    }
    Pal4FunctionState::Completed
}

fn npc_set_dir(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, npc_str: i32, direction: f32, sync: i32);
    let name = get_str(vm, npc_str as usize).unwrap_or_default();
    vm.vm_context.npc_rotate_to(&name, direction);

    if sync == 1 && vm.vm_context.npc_rotating(&name) {
        Pal4FunctionState::Yield(Box::new(move |vm, _| {
            if vm.vm_context.npc_rotating(&name) {
                ContinuationState::Loop
            } else {
                ContinuationState::Completed
            }
        }))
    } else {
        Pal4FunctionState::Completed
    }
}

fn npc_face_to_npc(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, npc1_str: i32, npc2_str: i32, _sync: i32);
    let name1 = get_str(vm, npc1_str as usize).unwrap_or_default();
    let name2 = get_str(vm, npc2_str as usize).unwrap_or_default();
    if let Some(target) = vm.vm_context.npc_pos(&name2) {
        vm.vm_context.face_npc_to_pos(&name1, &target);
    }
    Pal4FunctionState::Completed
}

fn npc_face_to_player(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, npc_str: i32, player_id: i32, _sync: i32);
    let name = get_str(vm, npc_str as usize).unwrap_or_default();
    let target = vm.vm_context.get_player_pos(player_id);
    vm.vm_context.face_npc_to_pos(&name, &target);
    Pal4FunctionState::Completed
}

fn npc_blend_out(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, npc_file_str: i32, blend_out_time: f32, sync: i32);
    let name = get_str(vm, npc_file_str as usize).unwrap_or_default();

    // The engine has no per-entity alpha, so a true visual fade isn't
    // possible. Approximate the blend by keeping the NPC visible for the
    // requested duration and then hiding it — the end-state (hidden)
    // matches the original behaviour, which is what scripts rely on.
    // `sync == 1` blocks the script until the blend finishes (mirrors the
    // `flash_*` sync flag); otherwise hide immediately and continue.
    if sync == 1 {
        let mut time = blend_out_time;
        Pal4FunctionState::Yield(Box::new(move |vm, delta_sec| {
            if time <= 0.0 || vm.vm_context().fast_forward() {
                vm.vm_context.enable_npc(&name, false);
                ContinuationState::Completed
            } else {
                time -= delta_sec;
                ContinuationState::Loop
            }
        }))
    } else {
        vm.vm_context.enable_npc(&name, false);
        Pal4FunctionState::Completed
    }
}

fn npc_blend_in(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, npc_file_str: i32, blend_in_time: f32, sync: i32);
    let name = get_str(vm, npc_file_str as usize).unwrap_or_default();

    // No per-entity alpha: show the NPC up front so it's present for the
    // whole "fade in", then optionally hold the script for the duration.
    vm.vm_context.enable_npc(&name, true);

    if sync == 1 {
        let mut time = blend_in_time;
        Pal4FunctionState::Yield(Box::new(move |vm, delta_sec| {
            if time <= 0.0 || vm.vm_context().fast_forward() {
                ContinuationState::Completed
            } else {
                time -= delta_sec;
                ContinuationState::Loop
            }
        }))
    } else {
        Pal4FunctionState::Completed
    }
}

fn npc_face_to_current_player(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, npc_str: i32, _sync: i32);
    let name = get_str(vm, npc_str as usize).unwrap_or_default();
    let target = vm.vm_context.get_player_pos(-1);
    vm.vm_context.face_npc_to_pos(&name, &target);
    Pal4FunctionState::Completed
}

fn npc_reset_dir(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, npc_file_str: i32);
    let name = get_str(vm, npc_file_str as usize).unwrap_or_default();
    vm.vm_context.npc_set_ang(&name, 0.0);
    Pal4FunctionState::Completed
}

fn npc_do_action_repeat(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, npc_file_str: i32, action_file_str: i32);
    let name = get_str(vm, npc_file_str as usize).unwrap_or_default();
    let action = get_str(vm, action_file_str as usize).unwrap_or_default();
    vm.vm_context.npc_do_action(&name, &action, 0);
    Pal4FunctionState::Completed
}

fn npc_end_action_repeat(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, npc_file_str: i32);
    let name = get_str(vm, npc_file_str as usize).unwrap_or_default();
    vm.vm_context.npc_unhold_act(&name);
    Pal4FunctionState::Completed
}

fn npc_end_move(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, npc_file_str:i32);

    let npc_name = get_str(vm, npc_file_str as usize).unwrap();

    Pal4FunctionState::Yield(Box::new(move |vm, _delta_sec| {
        if vm.vm_context.npc_moving(&npc_name) {
            ContinuationState::Loop
        } else {
            ContinuationState::Completed
        }
    }))
}

fn npc_set_ang(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, npc_str: i32, ang: f32);
    let name = get_str(vm, npc_str as usize).unwrap_or_default();
    vm.vm_context.npc_set_ang(&name, ang);
    Pal4FunctionState::Completed
}

fn camera_prepare(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, file_str: i32);
    let file_name = get_str(vm, file_str as usize).unwrap();

    match vm.vm_context.prepare_camera(&file_name) {
        Err(e) => {
            log::error!("camera prepare failed: {}", e);
            vm.set_ret_value(0);
        }
        _ => {
            vm.set_ret_value(1);
        }
    }

    Pal4FunctionState::Completed
}

fn camera_run_single(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, camera_data: i32, sync: i32);
    let name = get_str(vm, camera_data as usize).unwrap();

    let running = vm.vm_context.start_camera_run(&name);

    vm.set_ret_value(1);

    if sync == 1 && running {
        let generation = vm.vm_context.camera_run_generation();
        Pal4FunctionState::Yield(Box::new(move |vm, _| {
            if vm.vm_context.camera_generation_running(generation)
                && !vm.vm_context().fast_forward()
            {
                ContinuationState::Loop
            } else {
                ContinuationState::Completed
            }
        }))
    } else {
        Pal4FunctionState::Completed
    }
}

fn camera_run_circle(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm,_run_circle :i32);
    log::warn!("giCameraRunCircle: not implemented");
    vm.set_ret_value(1);
    Pal4FunctionState::Completed
}

fn camera_wait(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    if vm.vm_context.camera_running() {
        let generation = vm.vm_context.camera_run_generation();
        Pal4FunctionState::Yield(Box::new(move |vm, _| {
            if vm.vm_context.camera_generation_running(generation)
                && !vm.vm_context().fast_forward()
            {
                ContinuationState::Loop
            } else {
                ContinuationState::Completed
            }
        }))
    } else {
        Pal4FunctionState::Completed
    }
}

fn flash_out_black(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, duration: f32, _keep: i32, sync: i32);

    vm.vm_context
        .set_actdrop(InterpValue::new(0., 1., duration));

    if sync == 1 {
        Pal4FunctionState::Yield(Box::new(move |vm, _| {
            if vm.vm_context().fast_forward() {
                vm.vm_context.set_actdrop(InterpValue::new(1., 1., 0.));
                return ContinuationState::Completed;
            }
            if vm.vm_context.get_actdrop().current() == 1. {
                ContinuationState::Completed
            } else {
                ContinuationState::Loop
            }
        }))
    } else {
        Pal4FunctionState::Completed
    }
}

fn flash_in_black(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, duration: f32, sync: i32);

    vm.vm_context
        .set_actdrop(InterpValue::new(1., 0., duration));

    if sync == 1 {
        Pal4FunctionState::Yield(Box::new(move |vm, _| {
            if vm.vm_context().fast_forward() {
                vm.vm_context.set_actdrop(InterpValue::new(0., 0., 0.));
                return ContinuationState::Completed;
            }
            if vm.vm_context.get_actdrop().current() == 0. {
                ContinuationState::Completed
            } else {
                ContinuationState::Loop
            }
        }))
    } else {
        Pal4FunctionState::Completed
    }
}

fn flash_out_white(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, duration:f32,_keep:i32,sync:i32);
    flash_white(vm, duration, sync, 1.)
}

fn flash_in_white(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, duration:f32,sync:i32);
    flash_white(vm, duration, sync, 0.)
}

fn flash_white(
    vm: &mut ScriptVm<Pal4VmContext>,
    duration: f32,
    sync: i32,
    target: f32,
) -> Pal4FunctionState {
    vm.vm_context
        .set_white_actdrop(InterpValue::new(1. - target, target, duration));
    if sync == 1 {
        Pal4FunctionState::Yield(Box::new(move |vm, _| {
            if vm.vm_context().fast_forward() {
                vm.vm_context
                    .set_white_actdrop(InterpValue::new(target, target, 0.));
                ContinuationState::Completed
            } else if vm.vm_context.get_actdrop().current() == target {
                ContinuationState::Completed
            } else {
                ContinuationState::Loop
            }
        }))
    } else {
        Pal4FunctionState::Completed
    }
}

fn flash_out_red(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, _flash_time:f32,_flash_out_red1 :i32,_flash_out_red2 :i32);
    Pal4FunctionState::Completed
}

fn flash_in_red(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, _flash_time:f32,_flash_in_red1 :i32,_flash_in_red2 :i32);
    Pal4FunctionState::Completed
}

const MOVIES_CONTAIN_BLACK_BARS: &[&str; 1] = &["pal4a.bik"];

fn play_movie(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, movie_file_str:i32);

    let movie_name = get_str(vm, movie_file_str as usize).unwrap();
    let source_size = match vm.vm_context.start_play_movie(&movie_name) {
        Some(size) => size,
        None => {
            log::warn!("Skip movie '{}'", movie_name);
            return Pal4FunctionState::Completed;
        }
    };
    let mut texture_id = None;
    let remove_black_bars = MOVIES_CONTAIN_BLACK_BARS
        .iter()
        .any(|&name| movie_name.to_lowercase().as_str() == name);

    Pal4FunctionState::Yield(Box::new(move |vm, _| {
        let ui = vm.vm_context.ui.clone();

        let fast = vm.vm_context().fast_forward();
        let movie_skipped = {
            let input = vm.vm_context().input.borrow();
            input.get_key_state(Key::Escape).pressed()
                || input.get_key_state(Key::GamePadSouth).pressed()
        };

        let video_player = vm.vm_context.video_player();
        if movie_skipped || fast {
            video_player.stop();
            return ContinuationState::Completed;
        }
        if video_player.get_state() == VideoStreamState::Stopped {
            return ContinuationState::Completed;
        }

        texture_id = utils::play_movie(
            ui.ui(),
            video_player,
            texture_id,
            source_size,
            remove_black_bars,
        );

        ContinuationState::Loop
    }))
}

fn object_do_action(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, object_file_str: i32, action_file_str: i32, _action_id: i32, do_action: i32);
    let object = get_str(vm, object_file_str as usize).unwrap_or_default();
    let action = get_str(vm, action_file_str as usize).unwrap_or_default();
    vm.vm_context
        .object_do_action(&object, &action, do_action != 0);
    Pal4FunctionState::Completed
}

fn start_trade_system(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm,_trade_file_str1:i32,_trade_file_str2:i32);
    Pal4FunctionState::Completed
}

fn start_puzzle_game(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm,_puzzle_id:i32);
    Pal4FunctionState::Completed
}

fn start_jigsaw_game(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm,_jigsaw_id:i32);
    Pal4FunctionState::Completed
}

fn obj_blend_out(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    obj_blend(vm, true)
}

fn obj_blend_in(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    obj_blend(vm, false)
}

fn obj_blend(vm: &mut ScriptVm<Pal4VmContext>, out: bool) -> Pal4FunctionState {
    as_params!(vm, obj_file_str: i32, duration: f32, wait: i32);
    let name = get_str(vm, obj_file_str as usize).unwrap_or_default();
    let completed = vm.vm_context.blend_object(&name, duration, out);
    if wait != 0
        && let Some(completed) = completed
    {
        Pal4FunctionState::Yield(Box::new(move |_, _| {
            if completed.get() {
                ContinuationState::Completed
            } else {
                ContinuationState::Loop
            }
        }))
    } else {
        Pal4FunctionState::Completed
    }
}

fn mst_blend_out(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm,_mst_file_str:i32,_blend_out_time:f32,_blend_out :i32);
    Pal4FunctionState::Completed
}

fn mst_blend_in(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm,_mst_file_str:i32,_blend_in_time:f32,_blend_in :i32);
    Pal4FunctionState::Completed
}

fn show_common_dialog(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, text:i32, x:f32, y:f32);
    let text = get_str(vm, text as usize).unwrap_or_default();
    begin_dialog(vm, &text, DialogKind::Message, [x, y])
}

fn show_select_dialog(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, text:i32);
    let text = get_str(vm, text as usize).unwrap_or_default();
    begin_dialog(vm, &text, DialogKind::Selection, [0.5, 0.5])
}
fn gob_movment(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, name_str: i32, duration: f32, x: f32, y: f32, z: f32, wait: i32);

    let name = get_str(vm, name_str as usize).unwrap_or_default();
    let Some(completed) = vm
        .vm_context
        .move_script_object(&name, duration, Vec3::new(x, y, z))
    else {
        log::debug!("giGOBMovment: inactive/missing object or invalid motion '{name}'");
        return Pal4FunctionState::Completed;
    };
    if wait == 0 {
        Pal4FunctionState::Completed
    } else {
        Pal4FunctionState::Yield(Box::new(move |_, _| {
            if completed.get() {
                ContinuationState::Completed
            } else {
                ContinuationState::Loop
            }
        }))
    }
}

fn show_tutorial(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, key_id: i32);
    let text = vm
        .vm_context
        .session()
        .catalog()
        .tutorials
        .get(&key_id)
        .cloned();
    match text {
        Some(text) if !text.is_empty() => begin_dialog(vm, &text, DialogKind::Tutorial, [0.0, 0.0]),
        _ => Pal4FunctionState::Completed,
    }
}

/// Executes a function inside PAL4's `worldMap.csb` (`"init"` or a destination
/// callback like `"Q02"`) against a snapshot of the live `script_globals` array,
/// capturing `giWorldMapSetState` visibility calls and any `giArenaLoad` target.
pub fn eval_world_map_script(
    module: Rc<RefCell<crate::scripting::angelscript::ScriptModule>>,
    fn_name: &str,
    globals: &[u32],
) -> (Vec<(String, i32)>, Option<(String, String)>) {
    use crate::scripting::angelscript::{
        GlobalFunctionState, ScriptGlobalContext, ScriptGlobalFunction, ScriptVm,
    };
    struct WorldMapEvalCtx {
        states: Vec<(String, i32)>,
        destination: Option<(String, String)>,
    }
    fn eval_get_str(vm: &mut ScriptVm<WorldMapEvalCtx>, idx: usize) -> Option<String> {
        let resolved = vm.resolve_object_index(idx as u32)?;
        vm.get_object(resolved).cloned()
    }
    let template = create_context();
    let mut ctx = ScriptGlobalContext::new();
    let base_len = ctx.functions().len();
    for f in template.functions().iter().skip(base_len) {
        let name = f.name.as_str();
        if name == "giWorldMapSetState" {
            ctx.register_function(ScriptGlobalFunction::new(
                "giWorldMapSetState",
                Box::new(|_, vm: &mut ScriptVm<WorldMapEvalCtx>| {
                    as_params!(vm, name_str: i32, state_id: i32);
                    if let Some(name) = eval_get_str(vm, name_str as usize) {
                        vm.vm_context.states.push((name, state_id));
                    }
                    GlobalFunctionState::Completed
                }),
            ));
        } else if name == "giArenaLoad" {
            ctx.register_function(ScriptGlobalFunction::new(
                "giArenaLoad",
                Box::new(|_, vm: &mut ScriptVm<WorldMapEvalCtx>| {
                    as_params!(vm, scene_str: i32, block_str: i32, _param: i32);
                    let scene = eval_get_str(vm, scene_str as usize).unwrap_or_default();
                    let block = eval_get_str(vm, block_str as usize).unwrap_or_default();
                    if !scene.is_empty() {
                        vm.vm_context.destination = Some((scene, block));
                    }
                    GlobalFunctionState::Completed
                }),
            ));
        } else {
            ctx.register_function(ScriptGlobalFunction::new(
                name,
                Box::new(|_, _| GlobalFunctionState::Completed),
            ));
        }
    }
    ctx.restore_globals(globals);
    let g = Rc::new(RefCell::new(ctx));
    let mut sub_vm = ScriptVm::new_idle(
        g,
        WorldMapEvalCtx {
            states: Vec::new(),
            destination: None,
        },
    );
    if !module
        .borrow()
        .functions
        .iter()
        .any(|f| f.name.as_str() == fn_name)
    {
        return (Vec::new(), None);
    }
    sub_vm.set_function_by_name2(module, fn_name);
    for _ in 0..512 {
        if sub_vm.is_idle() {
            break;
        }
        sub_vm.execute(0.0);
    }
    (sub_vm.vm_context.states, sub_vm.vm_context.destination)
}

fn show_world_map(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    // The world map is a destination picker: native `WorldMapWindow`
    // runs `worldMap.csb::init()` (`0x00483fe3`) to enable unlocked
    // buttons via `giWorldMapSetState`, then blocks until the player
    // clicks an unlocked icon (running `worldMap.csb::<scene>()` to
    // resolve `(scene, block)` via `giArenaLoad`) or an agent buffers
    // a choice via `POST /v1/world_map/choose`.
    vm.vm_context.session().open_world_map();
    let world_map_module = vm.vm_context.loader.load_script_module("worldMap").ok();
    if let Some(module) = world_map_module.clone() {
        let globals = vm.g.borrow().globals_snapshot();
        let (states, _) = eval_world_map_script(module, "init", &globals);
        let session = vm.vm_context.session();
        for (name, state) in states {
            session.set_world_map_state(&name, state);
        }
    }

    // Two-phase continuation: first wait for the agent / player to
    // pick a destination, then arm the loading overlay and wait for
    // the deferred load to land. Kept in the same closure so we
    // share captures without re-yielding.
    enum WorldMapPhase {
        WaitChoice,
        WaitLoad {
            baseline: u64,
            scene: String,
            block: String,
        },
    }

    let mut phase = WorldMapPhase::WaitChoice;
    Pal4FunctionState::Yield(Box::new(move |vm, _delta_sec| {
        loop {
            match &phase {
                WorldMapPhase::WaitChoice => {
                    let choice = vm.vm_context.session().take_world_map_choice().or_else(|| {
                        let cb = vm.vm_context.session().take_world_map_callback()?;
                        let module = world_map_module.clone()?;
                        let globals = vm.g.borrow().globals_snapshot();
                        let (_, dest) = eval_world_map_script(module, &cb, &globals);
                        if dest.is_none() {
                            // Callback produced no destination; keep map open.
                            vm.vm_context.session().open_world_map();
                        }
                        dest
                    });
                    let Some((scene, block)) = choice else {
                        return ContinuationState::Loop;
                    };
                    // Same error-handling story as `arena_load`:
                    // route the world-map hop through the overlay
                    // (always a long-distance load) and on
                    // load-failure abort the surrounding script.
                    let baseline = vm.vm_context.session().deferred_load_generation();
                    vm.vm_context
                        .session()
                        .request_scene_load(&scene, &block, "", false);
                    phase = WorldMapPhase::WaitLoad {
                        baseline,
                        scene,
                        block,
                    };
                    // Fall through to the next match iteration so we
                    // observe the deferred-load generation right
                    // away (cheap; just one Cell read).
                    continue;
                }
                WorldMapPhase::WaitLoad {
                    baseline,
                    scene,
                    block,
                } => {
                    if vm.vm_context.session().deferred_load_generation() == *baseline {
                        return ContinuationState::Loop;
                    }
                    if !vm.vm_context.session().last_deferred_load_succeeded() {
                        log::error!(
                            "giShowWorldMap: deferred load_scene failed for \
                             scene='{}' block='{}'; aborting current script.",
                            scene,
                            block
                        );
                        vm.abort_script();
                        return ContinuationState::Completed;
                    }
                    let module = vm.vm_context.scene.borrow().module.clone().unwrap();
                    set_block_init_function(vm, module, scene, block, "");
                    return ContinuationState::Completed;
                }
            }
        }
    }))
}

fn gob_scale(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    // V1: snap (xy scale). Original script API exposes only two
    // axes; Z is set to the same factor as X because PAL4 props
    // are y-up so the depth dimension correlates with width far
    // more than height. Rebuilds the matrix from identity so the
    // scale is absolute rather than multiplied onto a prior call.
    as_params!(vm, name_str: i32, x_scale: f32, y_scale: f32, _scale_gob: i32);

    let name = get_str(vm, name_str as usize).unwrap_or_default();
    if !vm
        .vm_context
        .scene
        .borrow_mut()
        .set_object_scale_xy(&name, x_scale, y_scale)
    {
        log::warn!("giGOBScale: unknown object '{}'", name);
    }
    Pal4FunctionState::Completed
}

fn player_current_face_to_gob(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm,_gob_file_str:i32,_face_to_gob :i32);
    Pal4FunctionState::Completed
}

fn player_current_movement(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm,_x:f32,_y:f32,_z:f32,_rot:f32,_movment :i32);
    Pal4FunctionState::Completed
}

fn show_poetry(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm,_poetry_id:i32,_show_poetry :i32);
    Pal4FunctionState::Completed
}

fn npc_fly_to(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm,_npc_file_str:i32,_x:f32,_y:f32,_z:f32,_fly_to :i32);
    Pal4FunctionState::Completed
}

fn goto_logo_wait(_: &str, _vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    Pal4FunctionState::Completed
}

fn show_common_dialog_in_select_mode(
    _: &str,
    vm: &mut ScriptVm<Pal4VmContext>,
) -> Pal4FunctionState {
    as_params!(vm, text:i32, x:f32, y:f32);
    let text = get_str(vm, text as usize).unwrap_or_default();
    begin_dialog(vm, &text, DialogKind::Confirmation, [x, y])
}

fn play_movie_final(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, _movie_file_str:i32);
    Pal4FunctionState::Completed
}

fn unknown(_: &str, _vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    Pal4FunctionState::Completed
}

/// Resolves a script string argument.
///
/// PAL4 passes strings either as a bare heap index or as the address
/// of a stack slot holding that index (the latter shows up whenever
/// the value came from a `string` variable that a member operator
/// left a reference to). [`ScriptVm::resolve_object_index`] accepts
/// both forms; anything else yields `None` instead of panicking.
fn get_str(vm: &mut ScriptVm<Pal4VmContext>, index: usize) -> Option<String> {
    let index = vm.resolve_object_index(index as u32)?;
    vm.get_object(index).cloned()
}
