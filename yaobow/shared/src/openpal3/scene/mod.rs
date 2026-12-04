mod actor_tags;
mod bee;
mod collision;
mod cvd_entity;
mod effect;
mod error;
mod mechanism;
#[cfg(test)]
pub(crate) mod mechanism_tests;
mod msh_actor;
mod path;
mod role_controller;
mod scene;
mod script_action;
mod script_footprint;
mod script_movement;
mod script_object_queue;
mod script_path;
mod script_route;
mod shadow;
mod treasure_mouse;

pub use cvd_entity::{create_entity_from_cvd_model, script_model_box as cvd_script_model_box};
pub use effect::build_effect;
pub use mechanism::MechanismState;
pub(crate) use msh_actor::create_animation_from_msh;
#[cfg(test)]
pub(crate) use role_controller::actor_animation_tests::{
    alpha_test_factory, blink_melee_fixture, fixture as role_action_fixture,
};
pub use role_controller::{
    RoleAnimationRepeatMode, RoleController, RoleState, create_animated_mesh_from_mv3,
    create_mv3_entity,
};
pub use scene::{LadderTestResult, ScnScene};
pub use script_footprint::{
    ScriptMeshBounds, ScriptPathBox, ScriptPathFootprint, ScriptPathFootprintShape,
};
pub use script_movement::{ScriptMotionMode, ScriptStraight, ScriptVelocity};
pub use script_object_queue::{ScriptObjectEvent, ScriptObjectQueue, ScriptObjectTask};
pub use script_path::{
    ScriptInitialNavigation, ScriptInitialObject, ScriptPathCell, ScriptPathObject,
    ScriptPathOccupancy, ScriptPathRegistration, find_script_path,
};
pub use script_route::{ScriptRoute, ScriptRouteProjection, ScriptRouteSteering};
pub use shadow::build_role_shadow;
