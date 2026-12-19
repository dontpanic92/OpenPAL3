use common::store_ext::StoreExt2;
use crosscom::ComRc;
use radiance::radiance::UiManager;
use radiance_scripting::{
    UiManagerImmediateExt, comdef::services::ISprite, services::sprite::SpriteUploader,
};

use crate::openpal3::{asset_manager::AssetManager, states::persistent_state::Weather};

const DROPS: usize = 500;

#[derive(Default)]
pub(super) struct WeatherOverlay {
    time: f32,
    uploader: Option<SpriteUploader>,
    snow_sprite: Option<ComRc<ISprite>>,
    snow_checked: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Drop {
    x: f32,
    y: f32,
    size: f32,
    alpha: f32,
}

impl WeatherOverlay {
    pub(super) fn set_uploader(&mut self, uploader: SpriteUploader) {
        self.uploader = Some(uploader);
        self.snow_checked = false;
        self.snow_sprite = None;
    }

    pub(super) fn advance(&mut self, delta: f32) {
        if delta.is_finite() && delta > 0. {
            self.time = (self.time + delta) % 60_000.;
        }
    }

    pub(super) fn render(&mut self, ui: &UiManager, assets: &AssetManager, weather: Weather) {
        if !weather.snow && !weather.rain {
            return;
        }
        if weather.snow
            && !self.snow_checked
            && let Some(uploader) = &self.uploader
        {
            self.snow_checked = true;
            self.snow_sprite = load_snow_sprite(assets, uploader);
        }
        ui.with_ui_host(|host| {
            let width = host.display_size_x() as f32;
            let height = host.display_size_y() as f32;
            if width <= 0. || height <= 0. {
                return;
            }
            if weather.snow {
                for i in 0..DROPS {
                    let drop = sample(i, true, self.time);
                    let x = drop.x * width;
                    let y = drop.y * height;
                    let size = drop.size;
                    if let Some(sprite) = &self.snow_sprite {
                        host.image_rect_tinted(
                            sprite.com_id(),
                            x,
                            y,
                            x + size,
                            y + size,
                            sprite.u0(),
                            sprite.v0(),
                            sprite.u1(),
                            sprite.v1(),
                            1.,
                            1.,
                            1.,
                            drop.alpha,
                        );
                    } else {
                        let mid = size * 0.5;
                        host.fill_rect(
                            x + mid - 0.5,
                            y,
                            x + mid + 0.5,
                            y + size,
                            1.,
                            1.,
                            1.,
                            drop.alpha,
                        );
                        host.fill_rect(
                            x,
                            y + mid - 0.5,
                            x + size,
                            y + mid + 0.5,
                            1.,
                            1.,
                            1.,
                            drop.alpha,
                        );
                    }
                }
            }
            if weather.rain {
                for i in 0..DROPS {
                    let drop = sample(i, false, self.time);
                    let x = drop.x * width;
                    let y = drop.y * height;
                    for segment in 0..3 {
                        let offset = segment as f32 * 2.;
                        host.fill_rect(
                            x - offset,
                            y + offset * 2.,
                            x - offset + 1.,
                            y + offset * 2. + 3.,
                            0.78,
                            0.86,
                            1.,
                            drop.alpha,
                        );
                    }
                }
            }
        });
    }
}

fn sample(index: usize, snow: bool, time: f32) -> Drop {
    let unit = |salt| {
        let mut value = (index as u32).wrapping_add(1).wrapping_mul(0x9e37_79b9);
        value = value.wrapping_add(salt).wrapping_mul(0x85eb_ca6b);
        value ^= value >> 13;
        (value & 0xffff) as f32 / 65535.
    };
    let depth = unit(17);
    let velocity = if snow {
        0.045 + depth * 0.06
    } else {
        0.65 + depth * 0.45
    };
    let phase = unit(31) * std::f32::consts::TAU;
    let drift = if snow {
        ((time * 0.7 + phase).sin() - phase.sin()) * 0.015
    } else {
        -time * 0.025
    };
    Drop {
        x: wrap(unit(3) + drift),
        y: wrap(unit(11) + time * velocity),
        size: if snow { 2. + depth * 5. } else { 1. },
        alpha: if snow {
            0.45 + depth * 0.5
        } else {
            0.22 + depth * 0.3
        },
    }
}

fn wrap(value: f32) -> f32 {
    value.rem_euclid(1.)
}

fn load_snow_sprite(assets: &AssetManager, uploader: &SpriteUploader) -> Option<ComRc<ISprite>> {
    let image = load_snow_image(assets.vfs())?;
    let (width, height) = image.dimensions();
    uploader.upload(image.into_raw(), width, height)
}

fn load_snow_image(vfs: &mini_fs::MiniFs) -> Option<image::RgbaImage> {
    for path in [
        "/basedata/basedata/effect/snow.tga",
        "/basedata/basedata/effect/snow.dds",
    ] {
        match vfs.read_to_end(path) {
            Ok(bytes) => match image::load_from_memory(&bytes)
                .or_else(|_| image::load_from_memory_with_format(&bytes, image::ImageFormat::Tga))
            {
                Ok(image) => return Some(image.to_rgba8()),
                Err(error) => log::warn!("Cannot decode PAL3 weather texture {path}: {error}"),
            },
            Err(error) => log::debug!("PAL3 weather texture {path}: {error}"),
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH and PAL3A_ASSET_PATH"]
    fn shipped_snow_texture_loads_when_present_and_allows_the_pal3a_fallback() {
        for (variable, present) in [("PAL3_ASSET_PATH", true), ("PAL3A_ASSET_PATH", false)] {
            let vfs = packfs::init_virtual_fs(std::env::var(variable).unwrap(), None);
            let image = load_snow_image(&vfs);
            assert_eq!(image.is_some(), present);
            if let Some(image) = image {
                assert!(image.width() > 0 && image.height() > 0);
            }
        }
    }

    #[test]
    fn weather_samples_stay_on_screen_and_keep_independent_motion() {
        assert_eq!(DROPS, 500);
        for i in 0..DROPS {
            for snow in [false, true] {
                for time in [0., 0.5, 20., 60_000.] {
                    let drop = sample(i, snow, time);
                    assert!((0. ..1.).contains(&drop.x));
                    assert!((0. ..1.).contains(&drop.y));
                    assert!(drop.size > 0.);
                    assert!((0. ..=1.).contains(&drop.alpha));
                }
                assert_ne!(sample(i, snow, 0.), sample(i, snow, 0.5));
            }
        }
        let snow = sample(0, true, 0.5);
        let rain = sample(0, false, 0.5);
        assert!(
            (snow.y - sample(0, true, 0.).y).rem_euclid(1.)
                < (rain.y - sample(0, false, 0.).y).rem_euclid(1.)
        );
        let mut overlay = WeatherOverlay::default();
        overlay.advance(2.);
        overlay.advance(-1.);
        assert_eq!(overlay.time, 2.);
        overlay.advance(60_000.);
        assert_eq!(overlay.time, 2.);
    }
}
