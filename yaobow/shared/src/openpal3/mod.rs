#[cfg(feature = "agent")]
pub mod agent;
mod appraisal_art;
#[cfg(vulkan)]
mod appraisal_preview;
pub mod asset_manager;
pub mod audio_mix;
#[macro_use]
pub mod comdef {
    include!(concat!(env!("OUT_DIR"), "/shared_openpal3_comdef.rs"));
}
pub mod combat;
pub(crate) mod composition;
pub mod dialog;
pub mod directors;
pub(crate) mod encampment;
pub(crate) mod row;
pub mod ghost_hunt;
pub(crate) mod hockshop_buy;
pub(crate) mod hockshop_sale;
pub mod loaders;
mod menu_effects;
pub(crate) mod menu_preview;
pub mod menu_state;
pub mod minigames;
mod skiing;
pub mod movie_gallery;
pub mod save_slots;
pub mod scene;
pub mod states;
pub mod completion;
pub(crate) mod compose_donate;
pub(crate) mod smelting;
mod sword_visuals;
pub(crate) mod task_journal;
pub mod ui;
pub mod ui_atlas;

pub(crate) const G_STORY: i16 = i16::MIN;
