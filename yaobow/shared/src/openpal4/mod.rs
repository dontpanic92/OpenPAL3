pub(crate) mod action_reducer;
pub mod asset_loader;
pub(crate) mod field_picker;
pub mod vm_context;
mod world_effect;
#[macro_use]
pub mod comdef {
    include!(concat!(env!("OUT_DIR"), "/shared_openpal4_comdef.rs"));

    // Companion bridge for the debug overlay (toggled by tilde at runtime).
    // Kept in its own submodule so the generated
    // `ComObject_*!` macros live in `shared::openpal4::comdef::pal4_debug`,
    // matching the IDL's `module(rust)` declaration.
    #[macro_use]
    pub mod pal4_debug {
        include!(concat!(env!("OUT_DIR"), "/shared_pal4_debug_comdef.rs"));
    }
}
pub mod actor;
#[cfg(feature = "agent")]
pub mod agent;
#[cfg(feature = "agent")]
mod agent_ui_inspection;
mod camera_collision;
mod camera_quake;
mod cg_effect;
pub mod combat;
mod common_dialog;
pub mod director;
mod effect_cache;
pub mod effect_cylinder;
pub mod effect_dust_tasks;
pub mod effect_particles;
pub mod effect_tasks;
mod field_clip;
#[cfg(vulkan)]
pub(crate) mod field_order;
mod field_pet;
mod final_movie;
mod flat_motion;
mod forging_menu;
pub mod game_context;
mod game_hud;
mod game_menu;
mod inventory_layout;
mod inventory_list;
pub mod gameplay;
pub(crate) mod hef_geometry;
mod help_window;
mod item_actions;
mod item_activation;
#[cfg(feature = "agent")]
pub mod launch;
mod leap;
mod leap_hud;
mod loading_overlay;
mod magic_menu;
mod mechanisms;
mod menu_preview;
mod menu_shell;
pub mod menu_state;
mod mission_menu;
pub mod modes;
mod native_dialog;
mod native_math;
mod native_ui;
mod npc_behavior;
mod npc_navigation;
mod object_blend;
mod object_camera;
pub mod object_component;
mod obstacle;
pub mod pal4_debug;
mod party_controller;
mod platform_motion;
mod platforms;
mod poetry;
mod quake_motion;
mod random;
mod puzzle;
mod ui_timer;
mod repeat_touch;
mod rewards;
mod save_slots;
pub mod scene;
pub mod scene_editor_access;
pub mod scripting;
pub mod service;
pub mod session;
// Used by the pending actor shadow draw path.
#[cfg_attr(not(test), allow(dead_code))]
mod shadow_projector;
mod start_menu;
pub mod states;
mod system_menu;
pub mod trade;
pub mod transition;
mod traversal_controller;
mod ui_action;
pub use crate::loaders::uv_anim;
#[doc(hidden)]
pub use field_clip::FIELD_CLIP_POLICY;
mod floor_audio;
