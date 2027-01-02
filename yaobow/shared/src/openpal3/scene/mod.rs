mod actor_tags;
pub(crate) mod adventure_camera;
mod adventure_jump;
mod bee;
mod collision;
pub(super) mod cvd_entity;
mod effect;
mod error;
mod mechanism;
#[cfg(test)]
pub(crate) mod mechanism_tests;
mod msh_actor;
mod path;
mod role_controller;
mod scene;
#[cfg(not(vita))]
mod scene_emitters;
mod script_action;
mod script_footprint;
mod script_movement;
mod script_object_queue;
mod script_path;
mod script_route;
mod script_switch;
mod shadow;
mod sky_effect;
mod treasure_mouse;

pub(crate) use adventure_camera::{AdventureCameraPose, CameraTweenTarget};
pub(super) use cvd_entity::create_cvd_entity_from_open_file;
pub use cvd_entity::{
    create_entity_from_cvd_file, create_entity_from_cvd_model,
    embedded_animation_duration as cvd_embedded_animation_duration,
    script_model_box as cvd_script_model_box, set_animation_time as sample_cvd_animation,
    try_create_entity_from_cvd_model,
};
pub use effect::build_effect;
pub use mechanism::MechanismState;
pub(crate) use msh_actor::create_animation_from_msh;
pub(super) use msh_actor::mesh_bounds;
#[cfg(test)]
pub(crate) use role_controller::actor_animation_tests::{
    alpha_test_factory, blink_melee_fixture, fixture as role_action_fixture,
    fixture_for_game as role_action_fixture_for_game,
};
pub(crate) use role_controller::create_mv3_animation_from_open_file;
pub(super) use role_controller::mv3_model_bounds;
pub use role_controller::{
    EncounterRoleOwner, MonsterAiConfig, MonsterAiState, RoleAnimationRepeatMode, RoleController,
    RoleState, SavedSceneRole, create_animated_mesh_from_mv3, create_animated_mesh_from_mv3_file,
    create_mv3_entity,
};
#[cfg(test)]
pub(crate) use scene::encounter_owner_tests::fixture as encounter_owner_fixture;
pub(crate) use scene::{
    FieldPointerCursor, FieldPointerTarget, NpcApproach, NpcInteraction, WorldEncounterTrigger,
    WorldInteraction,
};
pub use scene::{LadderTestResult, ScnScene};
pub use script_footprint::{
    ScriptMeshBounds, ScriptPathBox, ScriptPathFootprint, ScriptPathFootprintShape,
};
pub use script_movement::{
    ScriptFollowPath, ScriptFollowPlanner, ScriptMotionMode, ScriptMotionPose, ScriptStraight,
    ScriptStraightMotion, ScriptVelocity,
};
pub use script_object_queue::{ScriptObjectEvent, ScriptObjectQueue, ScriptObjectTask};
pub use script_path::{
    ScriptInitialNavigation, ScriptInitialObject, ScriptMutableNavigation, ScriptMutableObject,
    ScriptPathCell, ScriptPathLayerRestoration, ScriptPathLayerTransfer, ScriptPathObject,
    ScriptPathOccupancy, ScriptPathPositionRestoration, ScriptPathRegistration,
    ScriptPathRestoration, ScriptPathRestorePose, ScriptSavedRecord, find_script_path,
    script_line_visible,
};
pub use script_route::{
    ScriptFollowPlan, ScriptFollowState, ScriptFollowSteering, ScriptRoute, ScriptRouteProjection,
    ScriptRouteSteering,
};
pub use script_switch::{
    ScriptSwitchLinked, ScriptSwitchNavigation, ScriptSwitchObject, ScriptSwitchRaster,
};
#[cfg(any(vulkan, vitagl, wgpu_web))]
pub use shadow::Pal3aShadowFrames;
pub use shadow::build_role_shadow;
pub(crate) use shadow::{
    ROLE_SHADOW_ENTITY_NAME, fit_battle_role_shadow, place_battle_role_shadow,
};
pub(crate) use sky_effect::SkyEffectSpec;
