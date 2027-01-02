#![allow(unused_variables)]
#![allow(dead_code)]

#[macro_use]
pub mod comdef {
    include!(concat!(env!("OUT_DIR"), "/yaobow_comdef.rs"));

    // The title fixture instantiates Radiance's application CCW in this crate.
    #[cfg(all(test, feature = "pal5-runtime"))]
    pub(crate) use radiance::comdef::*;

    pub mod services {
        pub use radiance_scripting::comdef::services::*;
    }

    #[cfg(feature = "pal3-runtime")]
    #[macro_use]
    pub mod pal3 {
        include!(concat!(env!("OUT_DIR"), "/yaobow_pal3_comdef.rs"));
    }

    #[cfg(feature = "pal5-runtime")]
    #[macro_use]
    pub mod pal5 {
        include!(concat!(env!("OUT_DIR"), "/yaobow_pal5_comdef.rs"));
    }
    #[cfg(feature = "pal5-runtime")]
    pub use pal5::*;
}

pub mod application;
#[cfg(feature = "pal3-runtime")]
pub mod openpal3;
#[cfg(feature = "pal5-runtime")]
pub mod openpal5;

pub use application::*;
#[cfg(feature = "pal3-runtime")]
pub use openpal3::*;

#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
fn android_main(app: radiance::application::AndroidApp) {
    radiance::application::initialize_android_app(app);
    android_entry();
}

pub fn android_entry() {
    #[cfg(feature = "pal3")]
    run_app(boot_for(shared::GameType::PAL3));
    #[cfg(not(feature = "pal3"))]
    run_app(BootOptions::default());
}

#[cfg(target_os = "ios")]
#[unsafe(no_mangle)]
pub extern "C" fn yaobow_ios_main() {
    radiance::application::Application::set_panic_hook();
    let _ = simple_logger::SimpleLogger::new()
        .with_level(log::LevelFilter::Info)
        .init();
    shared::video::register_opengb_video_decoders();
    let opts = std::env::var("YAOBOW_IOS_GAME")
        .ok()
        .and_then(|key| shared::GameType::from_config_key(&key.to_ascii_lowercase()))
        .map(boot_for)
        .unwrap_or_else(|| {
            if cfg!(feature = "launcher") {
                BootOptions::title_page()
            } else {
                #[cfg(feature = "pal3")]
                {
                    boot_for(shared::GameType::PAL3)
                }
                #[cfg(not(feature = "pal3"))]
                {
                    BootOptions::default()
                }
            }
        });
    run_app(opts);
}

#[cfg(wgpu_web)]
mod web;
