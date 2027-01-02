#[cfg(feature = "agent")]
pub mod agent;
pub mod asset_loader;
#[macro_use]
pub mod comdef {
    include!(concat!(env!("OUT_DIR"), "/shared_openswd5_comdef.rs"));
}
pub mod director;
mod head_watch;
mod navigation;
mod prompt_text;
pub mod save;
pub mod scene;
pub mod scripting;
pub mod service;
pub mod system_ui;
