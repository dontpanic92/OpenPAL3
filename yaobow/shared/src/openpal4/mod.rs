pub mod asset_loader;
pub mod vm_context;
mod world_effect;
#[macro_use]
pub mod comdef {
    include!(concat!(env!("OUT_DIR"), "/shared_openpal4_comdef.rs"));

    // Companion bridge for the protosept-authored debug overlay (toggled
    // by tilde at runtime). Kept in its own submodule so the generated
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
mod camera_quake;
pub mod combat;
pub mod director;
mod effect_cache;
pub mod effect_cylinder;
pub mod effect_dust_tasks;
pub mod effect_particles;
pub mod effect_tasks;
mod flat_motion;
pub mod game_context;
pub mod gameplay;
mod item_activation;
#[cfg(feature = "agent")]
pub mod launch;
mod mechanisms;
mod menu_preview;
pub mod menu_state;
pub mod modes;
mod native_dialog;
mod object_blend;
mod object_camera;
pub mod object_component;
mod obstacle;
pub mod pal4_debug;
mod platform_motion;
mod platforms;
mod quake_motion;
mod random;
mod rewards;
mod save_slots;
pub mod scene;
pub mod scene_editor_access;
pub mod scripting;
pub mod service;
pub mod session;
pub mod states;
pub mod transition;
mod traversal_controller;
pub use crate::loaders::uv_anim;
