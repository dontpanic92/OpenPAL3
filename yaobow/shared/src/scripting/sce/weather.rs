use common::store_ext::StoreExt2;
use crosscom::ComRc;
#[cfg(not(vita))]
use radiance::rendering::{
    BlendMode, CullMode, DepthMode, MaterialDef, Pal3QuadDraw, ShaderProgram, TextureDef,
    TextureStore, VertexBuffer, VertexComponents,
};
use radiance::{
    math::{Mat44, Vec3},
    radiance::UiManager,
    scene::Camera,
};
use radiance_scripting::{
    UiManagerImmediateExt, comdef::services::ISprite, services::sprite::SpriteUploader,
};
#[cfg(not(vita))]
use std::sync::Arc;

use crate::openpal3::{asset_manager::AssetManager, states::persistent_state::Weather};

const DROPS: usize = 500;

#[derive(Default)]
pub(super) struct WeatherOverlay {
    time: f32,
    rng: Option<u32>,
    groups: [Option<DropGroup>; 2],
    uploader: Option<SpriteUploader>,
    snow_sprite: Option<ComRc<ISprite>>,
    snow_checked: bool,
    #[cfg(not(vita))]
    snow_texture: Option<Arc<TextureDef>>,
}

#[derive(Clone, Copy)]
struct Unit {
    life: f32,
    position: Vec3,
    previous: Vec3,
    velocity: Vec3,
}

impl Default for Unit {
    fn default() -> Self {
        Self {
            life: 0.,
            position: Vec3::new_zeros(),
            previous: Vec3::new_zeros(),
            velocity: Vec3::new_zeros(),
        }
    }
}

struct DropGroup {
    snow: bool,
    units: Vec<Unit>,
    accumulator: f32,
}

impl DropGroup {
    fn new(snow: bool) -> Self {
        Self {
            snow,
            units: vec![Unit::default(); DROPS],
            accumulator: 0.,
        }
    }

    fn advance(&mut self, delta: f32, rng: &mut Option<u32>) {
        let dt = if delta <= 0.2 { 0.2 } else { delta };
        let rate = if self.snow { 200. } else { 500. };
        self.accumulator += dt;
        let count = (self.accumulator * rate) as usize;
        self.accumulator -= count as f32 / rate;
        let mut remaining = count;
        for unit in &mut self.units {
            if remaining == 0 {
                break;
            }
            if unit.life > 0. {
                continue;
            }
            let x = random_range(rng, -50., 50.);
            let z = random_range(rng, -100., 100.);
            let y = random_range(rng, -10., 50.);
            let life = if self.snow {
                random_range(rng, 1., 3.)
            } else {
                random_range(rng, 0.4, 2.)
            };
            let speed = if self.snow {
                random_range(rng, 6., 10.)
            } else {
                random_range(rng, 20., 40.)
            };
            unit.position = Vec3::new(x, y, z);
            unit.previous = unit.position;
            unit.velocity = Vec3::new(0., -speed, 0.);
            unit.life = life;
            remaining -= 1;
        }
        for unit in &mut self.units {
            if unit.life <= 0. {
                continue;
            }
            unit.previous = unit.position;
            unit.position = Vec3::add(&unit.position, &Vec3::scalar_mul(dt, &unit.velocity));
            unit.life -= dt;
            if self.snow && (unit.life * 15.) as i32 & 1 != 0 {
                unit.velocity.x = random_range(rng, -2., 2.);
                unit.velocity.z = random_range(rng, -2., 2.);
            }
        }
    }

    #[cfg(not(vita))]
    fn draw(&self, texture: Arc<TextureDef>, transform: [[f32; 4]; 4]) -> Option<Pal3QuadDraw> {
        let mut bytes = Vec::new();
        let half = if self.snow { 0.25 } else { 0.04 };
        for unit in &self.units {
            if unit.life <= 0. {
                continue;
            }
            let p = unit.position;
            let vertices: [(Vec3, [f32; 2]); 6] = if self.snow {
                [
                    (Vec3::new(p.x - half, p.y + half, p.z), [0., 0.]),
                    (Vec3::new(p.x - half, p.y - half, p.z), [0., 1.]),
                    (Vec3::new(p.x + half, p.y + half, p.z), [1., 0.]),
                    (Vec3::new(p.x + half, p.y + half, p.z), [1., 0.]),
                    (Vec3::new(p.x - half, p.y - half, p.z), [0., 1.]),
                    (Vec3::new(p.x + half, p.y - half, p.z), [1., 1.]),
                ]
            } else {
                let previous = unit.previous;
                [
                    (
                        Vec3::new(previous.x - half, previous.y, previous.z),
                        [0., 0.],
                    ),
                    (Vec3::new(p.x - half, p.y, p.z), [0., 1.]),
                    (
                        Vec3::new(previous.x + half, previous.y, previous.z),
                        [1., 0.],
                    ),
                    (
                        Vec3::new(previous.x + half, previous.y, previous.z),
                        [1., 0.],
                    ),
                    (Vec3::new(p.x - half, p.y, p.z), [0., 1.]),
                    (Vec3::new(p.x + half, p.y, p.z), [1., 1.]),
                ]
            };
            for (index, (position, uv)) in vertices.into_iter().enumerate() {
                for value in [position.x, position.y, position.z] {
                    bytes.extend(value.to_le_bytes());
                }
                let alpha = if self.snow || matches!(index, 0 | 3 | 5) {
                    if self.snow { 0xff } else { 0x80 }
                } else {
                    0x96
                };
                bytes.extend(((alpha << 24) | 0x00ffffffu32).to_le_bytes());
                for value in uv {
                    bytes.extend(value.to_le_bytes());
                }
            }
        }
        if bytes.is_empty() {
            return None;
        }
        let material = MaterialDef::builder(ShaderProgram::Pal3Quad)
            .debug_name(if self.snow { "PAL3 snow" } else { "PAL3 rain" })
            .textures(vec![texture])
            .blend(BlendMode::Additive)
            .depth(DepthMode::TestOnly)
            .cull(CullMode::None)
            .build();
        Pal3QuadDraw::new(
            VertexBuffer::new_with_data_blob(
                VertexComponents::POSITION
                    | VertexComponents::DIFFUSE_ARGB
                    | VertexComponents::TEXCOORD,
                bytes,
            ),
            material,
            transform,
        )
        .ok()
    }
}

fn random_range(seed: &mut Option<u32>, min: f32, max: f32) -> f32 {
    let state = seed.unwrap_or(1).wrapping_mul(214013).wrapping_add(2531011);
    *seed = Some(state);
    let value = ((state >> 16) & 0x7fff) as f32 / 32767.;
    min + (max - min) * value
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

    pub(super) fn advance(&mut self, delta: f32, weather: Weather) {
        if delta.is_finite() && delta > 0. {
            self.time = (self.time + delta) % 60_000.;
        }
        if delta.is_finite() && delta >= 0. {
            for (index, enabled) in [weather.snow, weather.rain].into_iter().enumerate() {
                if enabled {
                    self.groups[index]
                        .get_or_insert_with(|| DropGroup::new(index == 0))
                        .advance(delta, &mut self.rng);
                }
            }
        }
    }

    #[cfg(not(vita))]
    pub(super) fn gpu_draws(
        &mut self,
        assets: &AssetManager,
        camera: &Camera,
        weather: Weather,
    ) -> Vec<Pal3QuadDraw> {
        let projection =
            crate::openpal3::combat::quad_projection::QuadProjection::for_scene(camera);
        let Ok(transform) = projection.clip_transform(*Mat44::new_identity().floats()) else {
            return vec![];
        };
        let mut draws = Vec::new();
        for (index, enabled) in [weather.snow, weather.rain].into_iter().enumerate() {
            if !enabled {
                continue;
            }
            let Some(group) = &self.groups[index] else {
                continue;
            };
            let texture = if index == 0 {
                let key = format!("pal3::weather::snow::{}", assets.game().app_name());
                self.snow_texture
                    .get_or_insert_with(|| {
                        TextureStore::get_or_update_straight(&key, || {
                            load_snow_image(assets.vfs()).or_else(|| {
                                Some(image::RgbaImage::from_pixel(1, 1, image::Rgba([255; 4])))
                            })
                        })
                    })
                    .clone()
            } else {
                TextureStore::get_or_update_straight("pal3::weather::white", || {
                    Some(image::RgbaImage::from_pixel(1, 1, image::Rgba([255; 4])))
                })
            };
            if let Some(draw) = group.draw(texture, transform) {
                draws.push(draw);
            }
        }
        draws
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
                            1.,
                        );
                    } else {
                        host.fill_rect(x, y, x + size, y + size, 1., 1., 1., 1.);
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
                            1.,
                            1.,
                            1.,
                            0.55,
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
        overlay.advance(2., Weather::default());
        overlay.advance(-1., Weather::default());
        assert_eq!(overlay.time, 2.);
        overlay.advance(60_000., Weather::default());
        assert_eq!(overlay.time, 2.);
    }

    #[test]
    fn native_weather_spawns_at_authored_rates_and_uses_native_lifetime_velocity_and_drift() {
        let mut rng = Some(1);
        let mut snow = DropGroup::new(true);
        snow.advance(0.016, &mut rng);
        assert_eq!(snow.units.iter().filter(|unit| unit.life > 0.).count(), 40);
        assert!(snow.units.iter().take(40).all(|unit| {
            (-50. ..=50.).contains(&unit.previous.x)
                && (-100. ..=100.).contains(&unit.previous.z)
                && (-10. ..=50.).contains(&unit.previous.y)
                && (-10. ..=-6.).contains(&unit.velocity.y)
        }));
        let mut rain = DropGroup::new(false);
        rain.advance(0.016, &mut rng);
        assert_eq!(rain.units.iter().filter(|unit| unit.life > 0.).count(), 100);
        assert!(rain.units.iter().take(100).all(|unit| {
            (-40. ..=-20.).contains(&unit.velocity.y)
                && unit.velocity.x == 0.
                && unit.velocity.z == 0.
                && unit.previous.y > unit.position.y
        }));
        assert!((snow.accumulator).abs() < 0.0001);
        assert!((rain.accumulator).abs() < 0.0001);
    }

    #[cfg(not(vita))]
    #[test]
    fn native_weather_gpu_quads_are_additive_depth_tested_and_keep_native_size() {
        let mut rng = Some(1);
        let mut snow = DropGroup::new(true);
        snow.advance(0.2, &mut rng);
        let texture = TextureStore::get_or_update_straight("pal3::weather::test", || {
            Some(image::RgbaImage::from_pixel(1, 1, image::Rgba([255; 4])))
        });
        let draw = snow
            .draw(texture.clone(), *Mat44::new_identity().floats())
            .unwrap();
        assert_eq!(draw.vertices().count(), 40 * 6);
        assert_eq!(draw.material().depth(), DepthMode::TestOnly);
        assert_eq!(draw.material().blend(), BlendMode::Additive);
        assert_eq!(draw.material().cull(), CullMode::None);
        let mut rain = DropGroup::new(false);
        rain.advance(0.2, &mut rng);
        let draw = rain.draw(texture, *Mat44::new_identity().floats()).unwrap();
        assert_eq!(draw.vertices().count(), 100 * 6);
    }
}
