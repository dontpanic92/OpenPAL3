//! PAL3 fullscreen bump/heat-distortion effect (`pal3_screen.frag`).

use std::sync::OnceLock;

use radiance::rendering::{CustomFullscreenEffect, FullscreenSource, RenderingEngine};

#[cfg(any(vulkan,wgpu_web))]
static PAL3_SCREEN_FRAG: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/pal3_screen.frag.spv"));
#[cfg(not(any(vulkan, vitagl, wgpu_web)))]
static PAL3_SCREEN_FRAG: &[u8] = &[];

#[cfg(any(test, vitagl))]
fn bump_map(seed: u32) -> image::RgbaImage {
    let mut state = seed;
    let mut next = || {
        state = state.wrapping_mul(214013).wrapping_add(2531011);
        ((state >> 16) & 15) as f32
    };
    image::RgbaImage::from_fn(256, 256, |x, y| {
        let angle = (x as f32 / 256. - 1. + y as f32 / 256. - 1.) * (2. * std::f32::consts::TAU);
        let a = next() + angle.cos() * 48.;
        let b = next() + angle.sin() * 48.;
        image::Rgba([
            (128 + ((a + b) * 0.5) as i32) as u8,
            (128 + (a - b) as i32) as u8,
            0,
            255,
        ])
    })
}

/// Both originals seed the bump map once with WinMM `timeGetTime` at graphics init.
fn bump_seed() -> u32 {
    static SEED: OnceLock<u32> = OnceLock::new();
    *SEED.get_or_init(|| {
        radiance::platform_time::SystemTime::now()
            .duration_since(radiance::platform_time::UNIX_EPOCH)
            .unwrap_or_else(|error| error.duration())
            .as_millis() as u32
    })
}

pub struct Pal3ScreenBump;

impl Pal3ScreenBump {
    #[cfg(not(vitagl))]
    pub fn effect() -> CustomFullscreenEffect {
        CustomFullscreenEffect {
            id: "openpal3.screen_bump",
            source: FullscreenSource::StaticShader(PAL3_SCREEN_FRAG),
            #[cfg(not(wgpu_web))]
            push_constants: [bump_seed(), 0, 0, 0],
            #[cfg(wgpu_web)]
            push_constants: [1, bump_seed(), 0, 0],
            #[cfg(not(wgpu_web))]
            push_constant_bytes: 4,
            #[cfg(wgpu_web)]
            push_constant_bytes: 8,
            capture_ui: false,
        }
    }

    #[cfg(vitagl)]
    pub fn effect() -> CustomFullscreenEffect {
        use radiance::rendering::{AddressMode, FilterMode, SamplerDef};
        use std::{rc::Rc, sync::Arc};

        static BUMP_MAP: OnceLock<Arc<image::RgbaImage>> = OnceLock::new();
        CustomFullscreenEffect {
            id: "openpal3.screen_bump",
            source: FullscreenSource::VitaCg {
                fragment: Rc::from(
                    include_bytes!("../../../shaders/openpal3/screen_bump.vita.frag").as_slice(),
                ),
                auxiliary: Some((
                    BUMP_MAP
                        .get_or_init(|| Arc::new(bump_map(bump_seed())))
                        .clone(),
                    SamplerDef::new(FilterMode::Nearest, AddressMode::Clamp),
                )),
            },
            push_constants: [0; 4],
            push_constant_bytes: 0,
            capture_ui: false,
        }
    }

    pub fn set_enabled(engine: &mut dyn RenderingEngine, enabled: bool) {
        engine.set_custom_fullscreen_effect(enabled.then(Self::effect));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vita_bump_map_keeps_signed_uv_channels_and_row_major_random_sequence() {
        let image = bump_map(1234);
        for (x, y, expected) in [
            (0, 0, [156, 175]),
            (255, 0, [159, 181]),
            (0, 1, [159, 172]),
            (255, 255, [157, 192]),
        ] {
            assert_eq!(image.get_pixel(x, y).0[..2], expected);
        }
    }
}
