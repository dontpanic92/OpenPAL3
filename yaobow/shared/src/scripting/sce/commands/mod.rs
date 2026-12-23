mod _let;
mod between;
mod call;
mod camera_control;
mod camera_default;
mod camera_set;
mod camera_tween;
mod caption;
mod climb;
mod cmp;
mod combat;
mod composition;
mod deal;
mod dist;
mod dlg;
mod dlg_face;
mod dlg_sel;
mod dlg_time;
mod entry_row;
mod hockshop;
mod pal3a_task;
mod portrait_choice;
pub(crate) use pal3a_task::SceCommandPal3aTask;
mod fade_in;
mod fade_in_white;
mod fade_out;
mod fade_out_white;
mod fop;
mod gameplay;
mod get_appr;
mod get_combat;
mod get_dlg_sel;
mod get_money;
mod get_nimbus_casts;
mod get_time_sel;
mod ghost_hunt_entry;
mod goto;
mod guide_bee;
mod have_item;
mod hy_fly;
mod hy_mode;
mod idle;
mod if_in_team;
mod init_flower;
mod lk_ghost;
mod load_act;
mod load_scene;
mod mechanism;
mod menu_feature;
mod movie;
mod music;
mod nop;
mod note;
mod object_active;
mod object_move;
mod object_not_load;
mod open_door;
mod pal3_fog;
mod play_sound;
mod rnd;
mod role_act_auto_stand;
mod role_active;
mod role_ctrl;
mod role_end_action;
mod role_face_role;
mod role_fade;
mod role_input;
mod role_move_back;
mod role_move_to;
mod role_path_out;
mod role_path_to;
mod role_scale;
mod role_script;
mod role_set_face;
mod role_set_layer;
mod role_set_pos;
mod role_show_action;
mod role_stop;
mod role_texture;
mod role_turn_face;
mod scene_effect;
mod screen_effect;
mod script_run_mode;
mod set_bigmap_element;
mod show_chat_rest;
mod skee_entry;
mod start_hidefight;
mod stop_music;
mod switch_menu;
mod switch_rs;
mod sword_skill;
mod team;
mod testgoto;
mod water_magic;
mod weather;
mod world_rotation;
mod xj_pic;

pub(crate) use _let::SceCommandAdd;
pub use _let::SceCommandLet;
pub use between::SceCommandBetween;
pub use call::SceCommandCall;
pub use camera_control::SceCommandCameraControl;
pub(crate) use camera_control::SceCommandCameraDirection;
pub use camera_default::SceCommandCameraDefault;
pub use camera_set::SceCommandCameraSet;
pub(crate) use camera_tween::{SceCommandCameraTween, SceCommandCameraWagAndZoom};
pub(crate) use caption::{SceCommandCaption, SceCommandCaptionContinuation};
pub(crate) use climb::SceCommandClimb;
pub(crate) use object_move::SceCommandObjectMove;
pub(crate) use screen_effect::SceCommandScreenEffect;
pub(crate) use water_magic::SceCommandWaterMagic;
pub(crate) use weather::SceCommandWeather;
pub(crate) use world_rotation::SceCommandWorldRotation;
pub(crate) use xj_pic::SceCommandXjPic;
#[derive(Clone, Copy, Debug)]
pub(crate) enum ScalarOperand {
    Literal(i32),
    Variable(i16),
}

pub(crate) use cmp::SceCommandNativeCmp;
pub(crate) use combat::{
    SceCommandArmM19Carryover, SceCommandBattleRequestFlag, SceCommandCombatStartPeachBeastForm,
    SceCommandCombatStartWolfForm,
};
pub use combat::{SceCommandCombatBoss, SceCommandCombatSetting};
pub(crate) use composition::{
    SceCommandEncampEntry, SceCommandSpecifyCompos, composition_notice, composition_result,
    select_composition,
};
pub(crate) use deal::{
    BargainOutcome, DealCart, DealConfig, DealOfferAfter, DealOfferDialogue, DealOfferResult,
    DealRng,
};
pub(crate) use dist::SceCommandDist;
pub use dlg::SceCommandDlg;
pub use dlg_face::SceCommandDlgFace;
pub use dlg_sel::SceCommandDlgSel;
pub use dlg_time::SceCommandDlgTime;
pub use entry_row::SceCommandEntryRow;
pub use fade_in::SceCommandFadeIn;
pub use fade_in_white::SceCommandFadeInWhite;
pub use fade_out::SceCommandFadeOut;
pub use fade_out_white::SceCommandFadeOutWhite;
pub use fop::SceCommandFop;
pub use gameplay::{
    SceCommandAddItem, SceCommandAddMoney, SceCommandAddSkill, SceCommandAverageLv,
    SceCommandFavorAdd, SceCommandFullRoleAtt, SceCommandFullTeamAtt, SceCommandGetFavor,
    SceCommandGetFavorite, SceCommandGiveCloth, SceCommandInTeam, SceCommandRemoveItem,
};
pub(crate) use gameplay::{
    SceCommandGetLeastFavorite, SceCommandInTeamSilent, SceCommandSetRoleResource,
};
pub use get_appr::{SceCommandApprEntry, SceCommandGetAppr};
pub use get_combat::SceCommandGetCombat;
pub use get_dlg_sel::SceCommandGetDlgSel;
pub use get_money::SceCommandGetMoney;
pub(crate) use get_nimbus_casts::SceCommandGetNimbusCasts;
pub use get_time_sel::SceCommandGetTimeSel;
pub(crate) use ghost_hunt_entry::SceCommandGhostHuntEntry;
pub use goto::SceCommandGoto;
pub use guide_bee::SceCommandGuideBee;
pub use have_item::SceCommandHaveItem;
pub(crate) use hockshop::{
    HockShopLevels, HockShopSetting, InvestmentEntry, SceCommandGetHockShopGrade,
    SceCommandGetHockShopSetting,
};
pub use hy_fly::SceCommandHyFly;
pub(crate) use hy_mode::SceCommandHyMode;
pub use idle::SceCommandIdle;
pub use if_in_team::SceCommandIfInTeam;
pub(crate) use init_flower::SceCommandInitFlower;
pub use lk_ghost::SceCommandLkGhost;
pub(crate) use load_act::SceCommandLoadAct;
pub use load_scene::SceCommandLoadScene;
pub(crate) use mechanism::SceCommandGetSavedObjectStatus;
pub use mechanism::{SceCommandGetSwitch, SceCommandTrigger};
pub(crate) use menu_feature::SceCommandMenuFeature;
pub use movie::SceCommandMovie;
pub use music::SceCommandMusic;
pub use nop::SceCommandNop;
pub(crate) use note::{SceCommandFieldNotice, SceCommandNote};
pub use object_active::SceCommandObjectActive;
pub(crate) use object_not_load::SceCommandObjNotLoad;
pub(crate) use open_door::{SceCommandOpenDoor, SceCommandResetAnimatedDoor};
pub use pal3_fog::SceCommandPal3Fog;
pub use play_sound::SceCommandPlaySound;
pub(crate) use portrait_choice::{SceCommandGetPortraitChoice, SceCommandPortraitChoice};
pub use rnd::SceCommandRnd;
pub use role_act_auto_stand::SceCommandRoleActAutoStand;
pub use role_active::SceCommandRoleActive;
pub use role_ctrl::SceCommandRoleCtrl;
pub use role_end_action::SceCommandRoleEndAction;
pub use role_face_role::SceCommandRoleFaceRole;
pub(crate) use role_face_role::SceCommandRoleInteractionFacing;
pub(crate) use role_fade::SceCommandNpcOpacity;
pub use role_fade::SceCommandRoleFade;
pub use role_input::SceCommandRoleInput;
pub use role_move_back::SceCommandRoleMoveBack;
pub use role_move_to::SceCommandRoleMoveTo;
pub use role_path_out::SceCommandRolePathOut;
pub use role_path_to::SceCommandRolePathTo;
pub(crate) use role_path_to::SceCommandRolePathWithClip;
pub use role_scale::{SceCommandRoleOverlap, SceCommandRoleScale};
pub use role_script::SceCommandRoleScript;
pub use role_set_face::SceCommandRoleSetFace;
pub use role_set_layer::SceCommandRoleSetLayer;
pub(crate) use role_set_pos::SceCommandRoleSetHeight;
pub use role_set_pos::SceCommandRoleSetPos;
pub use role_show_action::SceCommandRoleShowAction;
pub(crate) use role_show_action::SceCommandRoleWeaponAction;
pub use role_stop::SceCommandRoleStop;
pub use role_texture::SceCommandSetRoleTexture;
pub use role_turn_face::SceCommandRoleTurnFace;
pub use scene_effect::SceCommandSceneEffect;
pub(crate) use scene_effect::{
    SceCommandPaperSpirit, SceCommandProtagonistSmoke, SceCommandSkyEffect,
};
pub use script_run_mode::SceCommandScriptRunMode;
pub use set_bigmap_element::SceCommandSetBigMapElement;
pub use show_chat_rest::SceCommandShowChatRest;
pub(crate) use show_chat_rest::{ChatRestEvent, ChatRestState};
pub use skee_entry::SceCommandSkeeEntry;
pub use start_hidefight::{SceCommandEntryHideAndSeek, SceCommandStartHideFight};
pub use stop_music::SceCommandStopMusic;
pub(crate) use switch_menu::{SceCommandCompletionSave, SceCommandSwitch2Menu};
pub(crate) use switch_rs::{SceCommandAssistantEntry, SceCommandKillFlyer, SceCommandSwitchRs};
pub(crate) use sword_skill::SceCommandSwordSkill;
pub use team::SceCommandTeam;
pub use testgoto::SceCommandTestGoto;

use radiance::math::Vec3;

struct Direction;
impl Direction {
    const NORTH: Vec3 = Vec3 {
        x: 0.,
        y: 0.,
        z: -1.,
    };
    const NORTHEAST: Vec3 = Vec3 {
        x: 1.,
        y: 0.,
        z: -1.,
    };
    const EAST: Vec3 = Vec3 {
        x: 1.,
        y: 0.,
        z: 0.,
    };
    const SOUTHEAST: Vec3 = Vec3 {
        x: 1.,
        y: 0.,
        z: 1.,
    };
    const SOUTH: Vec3 = Vec3 {
        x: 0.,
        y: 0.,
        z: 1.,
    };
    const SOUTHWEST: Vec3 = Vec3 {
        x: -1.,
        y: 0.,
        z: 1.,
    };
    const WEST: Vec3 = Vec3 {
        x: -1.,
        y: 0.,
        z: 0.,
    };
    const NORTHWEST: Vec3 = Vec3 {
        x: -1.,
        y: 0.,
        z: -1.,
    };
}
