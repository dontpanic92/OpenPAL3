#[cfg(feature = "agent")]
pub mod agent;
mod appraisal_art;
#[cfg(any(vulkan, wgpu_web))]
mod appraisal_preview;
pub mod asset_manager;
mod coin_throw;
#[macro_use]
pub mod comdef {
    include!(concat!(env!("OUT_DIR"), "/shared_openpal3_comdef.rs"));
}
pub mod combat;
pub mod completion;
pub(crate) mod compose_donate;
pub(crate) mod compose_donate_carousel;
pub(crate) mod composition;
pub mod dialog;
pub mod directors;
pub(crate) mod encampment;
pub mod ghost_hunt;
pub(crate) mod hockshop_buy;
pub(crate) mod hockshop_sale;
pub mod loaders;
mod menu_effects;
pub(crate) mod menu_preview;
pub mod menu_state;
pub mod minigames;
pub mod movie_gallery;
pub mod presentation;
pub(crate) mod row;
pub mod save_slots;
pub mod scene;
mod skiing;
pub(crate) mod smelting;
pub mod states;
mod sword_visuals;
pub(crate) mod task_journal;
pub mod ui;
pub(crate) mod ui_art;
pub mod ui_atlas;

pub(crate) const G_STORY: i16 = i16::MIN;

fn set_gameplay_camera_fov(camera: &mut radiance::scene::Camera, horizontal_degrees: f32) {
    camera.set_perspective_fit_horizontal((horizontal_degrees.to_radians() * 0.5).tan(), 4. / 3.);
}
