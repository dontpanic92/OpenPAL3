//! PAL3 fullscreen bump/heat-distortion effect (`pal3_screen.frag`).

use std::sync::OnceLock;

use radiance::rendering::{CustomFullscreenEffect, FullscreenSource, RenderingEngine};

#[cfg(vulkan)]
static PAL3_SCREEN_FRAG: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/pal3_screen.frag.spv"));
#[cfg(not(vulkan))]
static PAL3_SCREEN_FRAG: &[u8] = &[];

/// Both originals seed the bump map once with WinMM `timeGetTime` at graphics init.
fn bump_seed() -> u32 {
    static SEED: OnceLock<u32> = OnceLock::new();
    *SEED.get_or_init(|| {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_else(|error| error.duration())
            .as_millis() as u32
    })
}

pub struct Pal3ScreenBump;

impl Pal3ScreenBump {
    pub fn effect() -> CustomFullscreenEffect {
        CustomFullscreenEffect {
            id: "openpal3.screen_bump",
            source: FullscreenSource::StaticShader(PAL3_SCREEN_FRAG),
            push_constants: [bump_seed(), 0, 0, 0],
            push_constant_bytes: 4,
            capture_ui: false,
        }
    }

    pub fn set_enabled(engine: &mut dyn RenderingEngine, enabled: bool) {
        engine.set_custom_fullscreen_effect(enabled.then(Self::effect));
    }
}
