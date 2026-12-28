pub mod asset_loader;
#[macro_use]
pub mod comdef {
    include!(concat!(env!("OUT_DIR"), "/shared_openpal5_comdef.rs"));
}
pub mod alpha_queue;
pub mod grass;
pub mod ground;
mod lens_flare;
mod particles;
pub mod presentation;
pub mod scene;
pub mod script;
pub mod terrain;
pub mod water;
pub mod weather;
