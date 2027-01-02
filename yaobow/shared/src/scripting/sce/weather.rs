use radiance::platform_time::Instant;
use common::store_ext::StoreExt2;
use crosscom::ComRc;
#[cfg(not(vita))]
use radiance::rendering::{
    BlendMode, ClipSpaceQuadDraw, CullMode, DepthMode, MaterialDef, MaterialParams, TextureDef,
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
use std::{cell::RefCell, rc::Rc};

use crate::openpal3::{
    asset_manager::AssetManager,
    combat::particle_shapes::{GraphicsParticleRng, ParticleRng},
    states::persistent_state::Weather,
};

const DROPS: usize = 500;

#[derive(Default)]
pub(super) struct WeatherOverlay {
    uploader: Option<SpriteUploader>,
    snow_sprite: Option<ComRc<ISprite>>,
    snow_checked: bool,
    #[cfg(not(vita))]
    snow_texture: Option<Arc<TextureDef>>,
}

pub(crate) struct WeatherGraphics {
    started: Instant,
    rng: GraphicsParticleRng,
    groups: [DropGroup; 2],
}

impl WeatherGraphics {
    pub(crate) fn new(seed: u32) -> Self {
        Self {
            started: Instant::now(),
            rng: Rc::new(RefCell::new(ParticleRng::new(seed))),
            groups: [DropGroup::new(true), DropGroup::new(false)],
        }
    }

    #[cfg(not(vita))]
    pub(crate) fn rng(&self) -> GraphicsParticleRng {
        self.rng.clone()
    }

    pub(super) fn elapsed_at(&self, frame_time: Instant) -> f64 {
        frame_time.duration_since(self.started).as_secs_f64()
    }

    pub(super) fn advance(&mut self, now: f64, weather: Weather) {
        let mut rng = self.rng.borrow_mut();
        for (group, enabled) in self.groups.iter_mut().zip([weather.snow, weather.rain]) {
            if enabled {
                group.advance(now, &mut rng);
            }
        }
    }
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
    last_render: f64,
}

impl DropGroup {
    fn new(snow: bool) -> Self {
        Self {
            snow,
            units: vec![Unit::default(); DROPS],
            accumulator: 0.,
            last_render: 0.,
        }
    }

    fn advance(&mut self, now: f64, rng: &mut ParticleRng) {
        let dt = (now - self.last_render).min(f64::from(0.2_f32)) as f32;
        self.last_render = now;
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
            let z = random_range(rng, -100., -50.);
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
            if self.snow && (unit.life * 15.) as i32 & 1 == 0 {
                unit.velocity.x = random_range(rng, -2., 2.);
                unit.velocity.z = random_range(rng, -2., 2.);
            }
        }
    }

    #[cfg(not(vita))]
    fn draw(
        &self,
        texture: Arc<TextureDef>,
        transform: [[f32; 4]; 4],
    ) -> Option<ClipSpaceQuadDraw> {
        let mut bytes = Vec::new();
        let half = if self.snow { 0.25 } else { 0.04 };
        for unit in &self.units {
            if unit.life <= 0. {
                continue;
            }
            let (top, bottom, top_alpha, bottom_alpha) = if self.snow {
                let p = unit.position;
                (
                    Vec3::new(p.x, p.y + half, p.z),
                    Vec3::new(p.x, p.y - half, p.z),
                    0xff,
                    0xff,
                )
            } else {
                (unit.previous, unit.position, 0x80, 0x96)
            };
            let corners = [
                (top, -half, [0_f32, 1.], top_alpha),
                (bottom, -half, [0., 0.], bottom_alpha),
                (bottom, half, [1., 0.], bottom_alpha),
                (top, half, [1., 1.], top_alpha),
            ];
            for index in [0, 1, 2, 0, 2, 3] {
                let (p, x, uv, alpha) = corners[index];
                for value in [p.x + x, p.y, p.z] {
                    bytes.extend(value.to_le_bytes());
                }
                bytes.extend(((alpha << 24) | 0x00ffffffu32).to_le_bytes());
                for value in uv {
                    bytes.extend(value.to_le_bytes());
                }
            }
        }
        if bytes.is_empty() {
            return None;
        }
        // Both retail draw routines use p_add.gbf (ONE/ONE, depth test only).
        let material = MaterialDef::builder(&crate::openpal3::presentation::PAL3_PARTICLE_PROGRAM)
            .debug_name(if self.snow { "PAL3 snow" } else { "PAL3 rain" })
            .textures(vec![texture])
            .blend(BlendMode::Additive)
            .depth(DepthMode::TestOnly)
            .cull(CullMode::None)
            .params(MaterialParams {
                alpha_ref: -1.,
                ..MaterialParams::default()
            })
            .build();
        ClipSpaceQuadDraw::new(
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

fn random_range(rng: &mut ParticleRng, min: f32, max: f32) -> f32 {
    let value = rng.next_u15() as f32 / 32767.;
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

    #[cfg(not(vita))]
    pub(super) fn gpu_draws(
        &mut self,
        graphics: &WeatherGraphics,
        assets: &AssetManager,
        camera: &Camera,
        weather: Weather,
    ) -> Vec<ClipSpaceQuadDraw> {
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
            let group = &graphics.groups[index];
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

    pub(super) fn render(
        &mut self,
        ui: &UiManager,
        assets: &AssetManager,
        weather: Weather,
        now: f64,
    ) {
        if weather.snow
            && !self.snow_checked
            && let Some(uploader) = &self.uploader
        {
            self.snow_checked = true;
            self.snow_sprite = load_snow_sprite(assets, uploader);
        }
        let time = (now % 60_000.) as f32;
        ui.with_ui_host(|host| {
            let width = host.display_size_x() as f32;
            let height = host.display_size_y() as f32;
            if width <= 0. || height <= 0. {
                return;
            }
            if weather.snow {
                for i in 0..DROPS {
                    let drop = sample(i, true, time);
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
                    let drop = sample(i, false, time);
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
    }

    #[test]
    fn weather_motion_matches_both_retail_cpu_traces() {
        let close = |actual: f32, expected: f32| {
            assert!(
                (actual - expected).abs() < 0.00002,
                "{actual} != {expected}"
            );
        };
        for (snow, counts, end) in [
            (
                true,
                [3, 6, 46],
                [2.385481, -49.914242, -0.336635, -71.939034],
            ),
            (
                false,
                [8, 16, 116],
                [1.461985, -49.874874, -5.756189, -71.820732],
            ),
        ] {
            let mut rng = ParticleRng::new(1);
            let mut group = DropGroup::new(snow);
            // Both DLLs were run with these game-clock samples and RNG seed 1.
            for (now, count) in [0.016, 0.032, 2.].into_iter().zip(counts) {
                group.advance(now, &mut rng);
                assert_eq!(group.units.iter().filter(|u| u.life > 0.).count(), count);
                assert!(group.units.iter().filter(|u| u.life > 0.).all(|u| {
                    if snow {
                        (-100.4..=-49.6).contains(&u.position.z)
                    } else {
                        (-100. ..=-50.).contains(&u.position.z)
                    }
                }));
            }
            let first = group.units[0];
            for (actual, expected) in [
                first.life,
                first.position.x,
                first.position.y,
                first.position.z,
            ]
            .into_iter()
            .zip(end)
            {
                close(actual, expected);
            }
            if snow {
                close(first.velocity.x, -0.196844);
                close(first.velocity.z, -0.59151);
            } else {
                close(first.previous.y, 0.583848);
            }
        }
    }

    #[test]
    fn weather_disable_preserves_the_pool_and_resume_clamps_its_elapsed_time() {
        let rain = Weather {
            snow: false,
            rain: true,
        };
        let mut graphics = WeatherGraphics::new(1);
        graphics.advance(0.0005, rain);
        assert!(graphics.groups[1].units.iter().all(|u| u.life == 0.));
        graphics.advance(0.016, rain);
        let initial = graphics.groups[1].units[0];
        graphics.advance(5., Weather::default());
        assert_eq!(graphics.groups[1].units[0].life, initial.life);
        assert_eq!(graphics.groups[1].last_render, 0.016);
        graphics.advance(5.032, rain);
        let resumed = graphics.groups[1].units[0];
        assert_eq!(
            [resumed.previous.x, resumed.previous.y, resumed.previous.z],
            [initial.position.x, initial.position.y, initial.position.z],
        );
        assert!((resumed.life - (initial.life - 0.2)).abs() < 0.00001);
        assert_eq!(graphics.groups[0].last_render, 0.);
        graphics.advance(5.048, rain);
        assert!((graphics.groups[1].units[0].life - (resumed.life - 0.016)).abs() < 0.00001);
    }

    #[test]
    fn weather_draw_after_skipped_frames_uses_the_full_elapsed_time() {
        use std::time::Duration;

        let mut graphics = WeatherGraphics::new(1);
        let rain = Weather {
            snow: false,
            rain: true,
        };
        let start = graphics.started;
        let elapsed = |graphics: &WeatherGraphics, millis| {
            graphics.elapsed_at(start + Duration::from_millis(millis))
        };
        graphics.advance(elapsed(&graphics, 16), rain);
        let initial = graphics.groups[1].units[0];
        let skipped = elapsed(&graphics, 196);
        assert_eq!(skipped, 0.196);
        assert_eq!(graphics.groups[1].last_render, 0.016);
        graphics.advance(elapsed(&graphics, 201), rain);
        assert!((graphics.groups[1].units[0].life - (initial.life - 0.185)).abs() < 0.00001);
    }

    #[test]
    fn weather_restore_resumes_warm_groups_but_a_fresh_owner_starts_empty() {
        let flags = Weather {
            snow: true,
            rain: false,
        };
        let mut graphics = WeatherGraphics::new(1);
        graphics.advance(0.016, flags);
        let previous = graphics.groups[0].units[0];
        let saved = serde_json::to_vec(&flags).unwrap();
        graphics.advance(1., Weather::default());
        let restored = serde_json::from_slice(&saved).unwrap();
        graphics.advance(1.016, restored);
        assert_eq!(graphics.groups[0].units[0].previous.x, previous.position.x);
        assert!((graphics.groups[0].units[0].life - (previous.life - 0.2)).abs() < 0.00001);
        assert_eq!(graphics.groups[1].last_render, 0.);

        let mut fresh = WeatherGraphics::new(1);
        assert_eq!(fresh.groups[0].units[0].life, 0.);
        fresh.advance(1.016, restored);
        assert_ne!(
            fresh.groups[0].units[0].life,
            graphics.groups[0].units[0].life
        );
    }

    #[test]
    fn weather_snow_precedes_rain_on_the_shared_graphics_stream() {
        let mut both = WeatherGraphics::new(1);
        both.advance(
            0.016,
            Weather {
                snow: true,
                rain: true,
            },
        );
        let mut rain_only = WeatherGraphics::new(1);
        rain_only.advance(
            0.016,
            Weather {
                snow: false,
                rain: true,
            },
        );
        assert!((both.groups[1].units[0].position.x - -13.555).abs() < 0.001);
        assert!((rain_only.groups[1].units[0].position.x - -49.875).abs() < 0.001);
    }

    #[test]
    fn weather_zero_delta_draw_can_reroll_snow_without_integrating() {
        let mut group = DropGroup::new(true);
        group.units[0].life = 2.;
        let mut rng = ParticleRng::new(1);
        group.advance(0., &mut rng);
        let first = group.units[0];
        group.advance(0., &mut rng);
        assert_eq!(group.units[0].life, first.life);
        assert_eq!(group.units[0].position.x, first.position.x);
        assert_ne!(group.units[0].velocity.x, first.velocity.x);
        assert_eq!(rng.draws(), 4);
    }

    #[cfg(not(vita))]
    #[test]
    fn weather_packets_match_retail_billboards_and_p_add_state() {
        let texture = TextureStore::get_or_update_straight("pal3::weather::test", || {
            Some(image::RgbaImage::from_pixel(1, 1, image::Rgba([255; 4])))
        });
        for snow in [true, false] {
            let mut group = DropGroup::new(snow);
            let transform = *Mat44::new_identity().floats();
            assert!(group.draw(texture.clone(), transform).is_none());
            group.units[0] = Unit {
                life: 1.,
                position: Vec3::new(0., 0., -70.),
                previous: Vec3::new(0., 0.5, -70.),
                velocity: Vec3::new_zeros(),
            };
            let draw = group.draw(texture.clone(), transform).unwrap();
            assert_eq!(draw.vertices().count(), 6);
            assert_eq!(
                draw.material().program(),
                &crate::openpal3::presentation::PAL3_PARTICLE_PROGRAM
            );
            assert_eq!(draw.material().depth(), DepthMode::TestOnly);
            assert_eq!(draw.material().blend(), BlendMode::Additive);
            assert_eq!(draw.material().params().alpha_ref, -1.);
            let (half, top, bottom, top_argb, bottom_argb) = if snow {
                (0.25, 0.25, -0.25, 0xffffffff, 0xffffffff)
            } else {
                (0.04, 0.5, 0., 0x80ffffff, 0x96ffffff)
            };
            let vertices: Vec<_> = draw
                .vertices()
                .data()
                .chunks_exact(24)
                .map(|v| {
                    let f32_at = |i| f32::from_le_bytes(v[i..i + 4].try_into().unwrap());
                    (
                        [f32_at(0), f32_at(4), f32_at(8)],
                        u32::from_le_bytes(v[12..16].try_into().unwrap()),
                        [f32_at(16), f32_at(20)],
                    )
                })
                .collect();
            let tl = ([-half, top, -70.], top_argb, [0., 1.]);
            let bl = ([-half, bottom, -70.], bottom_argb, [0., 0.]);
            let br = ([half, bottom, -70.], bottom_argb, [1., 0.]);
            let tr = ([half, top, -70.], top_argb, [1., 1.]);
            assert_eq!(vertices, [tl, bl, br, tl, br, tr]);
        }
    }
}
