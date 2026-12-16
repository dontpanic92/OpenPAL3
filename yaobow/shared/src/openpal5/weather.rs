//! PAL5 atmospheric weather particles (`Shader/snow.vsh`) and sun/moon sky
//! billboards (`envinfo.env` `EnvSun`).
//!
//! PAL5 drives per-map precipitation from Lua via
//! `map.Weather(kind [, wind_azimuth_deg, wind_pitch_deg])`:
//! - `1`: Clear (off)
//! - `2`: Rain (`yingxiongshanzhuang`, slanted velocity-aligned streaks)
//! - `3`: Snow (`xueshilu`, drifting/swaying flakes using `/Texture/Effect/xuehua.dds`)
//! - `5`: Sandstorm / dust (`luanshigang02`, `luanshigang03`, wind-driven motes)
//!
//! Particles wrap toroidally inside a camera-centered volume and update a single
//! `host_dynamic` billboard `RenderObject` each frame.

use common::store_ext::StoreExt2;
use crosscom::ComRc;
use fileformats::pal5::env::EnvSun;
use image::{ImageBuffer, Rgba, RgbaImage};
use radiance::comdef::{IEntity, IEntityExt};
use radiance::math::{Vec2, Vec3};
use radiance::rendering::{
    BlendMode, CullMode, MaterialParams, SimpleMaterialDef, VertexBuffer, VertexComponents,
};
use radiance::scene::CoreEntity;

use super::asset_loader::AssetLoader;

const SNOW_TEXTURE_PATH: &str = "/Texture/Effect/xuehua.dds";
const SUN_TEXTURE_PATH: &str = "/Texture/sun/flare0.dds";
const MOON_TEXTURE_PATH: &str = "/Texture/sun/Moon.dds";

const PARTICLE_COUNT: usize = 480;
const BOX_HALF_XZ: f32 = 280.0;
const BOX_HEIGHT: f32 = 280.0;
const BOX_MIN_Y_OFFSET: f32 = -40.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WeatherKind {
    Clear,
    Rain,
    Snow,
    Sandstorm,
}

impl WeatherKind {
    pub fn from_lua_id(id: i32) -> Self {
        match id {
            2 => Self::Rain,
            3 => Self::Snow,
            5 => Self::Sandstorm,
            _ => Self::Clear,
        }
    }

    pub fn from_env_str(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "clear" | "off" | "none" | "1" => Some(Self::Clear),
            "rain" | "2" => Some(Self::Rain),
            "snow" | "3" => Some(Self::Snow),
            "sand" | "sandstorm" | "dust" | "5" => Some(Self::Sandstorm),
            _ => None,
        }
    }
}

struct Particle {
    pos: [f32; 3],
    phase: f32,
    speed_mul: f32,
    size: f32,
}

pub struct Pal5WeatherSystem {
    kind: WeatherKind,
    entity: ComRc<IEntity>,
    particles: Vec<Particle>,
    wind_vel: Vec3,
    fall_speed: f32,
    sway_amp: f32,
    time: f32,
}

impl Pal5WeatherSystem {
    pub fn spawn(
        asset_loader: &AssetLoader,
        kind: WeatherKind,
        wind_azimuth_deg: f32,
        wind_pitch_deg: f32,
        initial_focus: Vec3,
    ) -> Option<Self> {
        if kind == WeatherKind::Clear {
            return None;
        }

        let (tex_name, image, blend, tint, atlas_grid) = match kind {
            WeatherKind::Snow => {
                let (img, is_atlas) =
                    load_texture_with_flag(asset_loader, SNOW_TEXTURE_PATH, make_soft_disc_image);
                (
                    "pal5_weather_snow",
                    img,
                    BlendMode::AlphaBlend,
                    [0.96, 0.98, 1.0, 0.85],
                    if is_atlas { 4usize } else { 1usize },
                )
            }
            WeatherKind::Rain => (
                "pal5_weather_rain",
                make_rain_streak_image(),
                BlendMode::AlphaBlend,
                [0.78, 0.86, 0.96, 0.50],
                1usize,
            ),
            WeatherKind::Sandstorm => (
                "pal5_weather_sand",
                make_soft_disc_image(),
                BlendMode::AlphaBlend,
                [0.86, 0.72, 0.50, 0.50],
                1usize,
            ),
            WeatherKind::Clear => return None,
        };

        let mut params = MaterialParams::default();
        params.tint = tint;
        params.fog_exempt = true;
        let material = SimpleMaterialDef::create_with_image(tex_name, Some(image))
            .with_blend(blend)
            .with_cull(CullMode::None)
            .with_params(params);

        let mut vertices = VertexBuffer::new(
            VertexComponents::POSITION | VertexComponents::TEXCOORD,
            PARTICLE_COUNT * 4,
        );
        let mut indices = Vec::with_capacity(PARTICLE_COUNT * 6);
        let tile = 1.0 / atlas_grid as f32;
        let inset = if atlas_grid > 1 { tile * 0.04 } else { 0.0 };
        for i in 0..PARTICLE_COUNT {
            let base = (i * 4) as u32;
            let cell = i % (atlas_grid * atlas_grid);
            let col = cell % atlas_grid;
            let row = cell / atlas_grid;
            let u0 = col as f32 * tile + inset;
            let v0 = row as f32 * tile + inset;
            let u1 = (col + 1) as f32 * tile - inset;
            let v1 = (row + 1) as f32 * tile - inset;
            let quad_uvs = [
                Vec2::new(u0, v0),
                Vec2::new(u1, v0),
                Vec2::new(u1, v1),
                Vec2::new(u0, v1),
            ];
            for (k, uv) in quad_uvs.iter().enumerate() {
                vertices.set_data(
                    base as usize + k,
                    Some(&Vec3::new(0.0, 0.0, 0.0)),
                    None,
                    None,
                    Some(uv),
                    None,
                );
            }
            indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
        }

        let factory = asset_loader.component_factory();
        let render_object = factory.create_render_object(vertices, indices, &material, true);
        let rc = factory.create_rendering_component(vec![render_object]);

        let entity = CoreEntity::create("PAL5_WEATHER".to_string(), true);
        entity.set_rendering_component(Some(rc.into()));

        let az = wind_azimuth_deg.to_radians();
        let pitch_scale = (wind_pitch_deg.abs() / 45.0).clamp(0.25, 1.5);
        let (fall_speed, wind_speed, sway_amp, base_size) = match kind {
            WeatherKind::Snow => (38.0, 26.0 * pitch_scale, 14.0, 2.8),
            WeatherKind::Rain => (340.0, 55.0 * pitch_scale, 0.0, 0.55),
            WeatherKind::Sandstorm => (22.0, 110.0 * pitch_scale.max(0.8), 18.0, 4.0),
            WeatherKind::Clear => unreachable!(),
        };
        let wind_vel = Vec3::new(az.cos() * wind_speed, -fall_speed, az.sin() * wind_speed);

        let mut particles = Vec::with_capacity(PARTICLE_COUNT);
        let mut seed = 0x51a7_2011u32;
        for _ in 0..PARTICLE_COUNT {
            let rx = next_unit(&mut seed) * 2.0 - 1.0;
            let ry = next_unit(&mut seed);
            let rz = next_unit(&mut seed) * 2.0 - 1.0;
            let phase = next_unit(&mut seed) * std::f32::consts::TAU;
            let speed_mul = 0.75 + next_unit(&mut seed) * 0.5;
            let size = base_size * (0.7 + next_unit(&mut seed) * 0.65);
            particles.push(Particle {
                pos: [
                    initial_focus.x + rx * BOX_HALF_XZ,
                    initial_focus.y + BOX_MIN_Y_OFFSET + ry * BOX_HEIGHT,
                    initial_focus.z + rz * BOX_HALF_XZ,
                ],
                phase,
                speed_mul,
                size,
            });
        }

        Some(Self {
            kind,
            entity,
            particles,
            wind_vel,
            fall_speed,
            sway_amp,
            time: 0.0,
        })
    }

    pub fn entity(&self) -> ComRc<IEntity> {
        self.entity.clone()
    }

    pub fn kind(&self) -> WeatherKind {
        self.kind
    }

    pub fn update(&mut self, dt: f32, focus: Vec3, cam_eye: Vec3, cam_target: Vec3) {
        let dt = dt.clamp(0.0, 0.1);
        self.time += dt;

        let forward = {
            let mut f = Vec3::sub(&cam_target, &cam_eye);
            if f.norm2() > 1e-6 {
                f.normalize();
                f
            } else {
                Vec3::new(0.0, 0.0, 1.0)
            }
        };
        let right = {
            let mut r = Vec3::cross(&forward, &Vec3::UP);
            if r.norm2() > 1e-6 {
                r.normalize();
                r
            } else {
                Vec3::new(1.0, 0.0, 0.0)
            }
        };
        let up = {
            let mut u = Vec3::cross(&right, &forward);
            u.normalize();
            u
        };

        let min_x = focus.x - BOX_HALF_XZ;
        let span_xz = BOX_HALF_XZ * 2.0;
        let min_y = focus.y + BOX_MIN_Y_OFFSET;
        let min_z = focus.z - BOX_HALF_XZ;

        let wind = self.wind_vel;
        let sway_amp = self.sway_amp;
        let time = self.time;
        let kind = self.kind;
        let fall_speed = self.fall_speed;

        // Rain streak axis points along negated velocity so drops lean into the wind.
        let rain_axis = if kind == WeatherKind::Rain {
            let mut a = Vec3::new(-wind.x, fall_speed, -wind.z);
            if a.norm2() > 1e-6 {
                a.normalize();
                a
            } else {
                Vec3::UP
            }
        } else {
            up
        };

        for p in &mut self.particles {
            let sway_x = if sway_amp > 0.0 {
                (time * 1.8 + p.phase).sin() * sway_amp
            } else {
                0.0
            };
            let sway_z = if sway_amp > 0.0 {
                (time * 1.4 + p.phase * 1.3).cos() * sway_amp
            } else {
                0.0
            };
            p.pos[0] += (wind.x + sway_x) * p.speed_mul * dt;
            p.pos[1] += wind.y * p.speed_mul * dt;
            p.pos[2] += (wind.z + sway_z) * p.speed_mul * dt;

            p.pos[0] = wrap_coord(p.pos[0], min_x, span_xz);
            p.pos[1] = wrap_coord(p.pos[1], min_y, BOX_HEIGHT);
            p.pos[2] = wrap_coord(p.pos[2], min_z, span_xz);
        }

        let Some(rc) = self.entity.get_rendering_component() else {
            return;
        };
        let Some(ro) = rc.render_objects().first() else {
            return;
        };
        let particles = &self.particles;
        ro.as_dyn().update_vertices(&|mut vb| {
            for (i, p) in particles.iter().enumerate() {
                let half_w = p.size;
                let half_h = if kind == WeatherKind::Rain {
                    p.size * 22.0
                } else {
                    p.size
                };
                let rx = right.x * half_w;
                let ry = right.y * half_w;
                let rz = right.z * half_w;
                let ux = rain_axis.x * half_h;
                let uy = rain_axis.y * half_h;
                let uz = rain_axis.z * half_h;

                let cx = p.pos[0];
                let cy = p.pos[1];
                let cz = p.pos[2];

                let base = i * 4;
                vb.set_component(base, VertexComponents::POSITION, |v: &mut Vec3| {
                    *v = Vec3::new(cx - rx + ux, cy - ry + uy, cz - rz + uz);
                });
                vb.set_component(base + 1, VertexComponents::POSITION, |v: &mut Vec3| {
                    *v = Vec3::new(cx + rx + ux, cy + ry + uy, cz + rz + uz);
                });
                vb.set_component(base + 2, VertexComponents::POSITION, |v: &mut Vec3| {
                    *v = Vec3::new(cx + rx - ux, cy + ry - uy, cz + rz - uz);
                });
                vb.set_component(base + 3, VertexComponents::POSITION, |v: &mut Vec3| {
                    *v = Vec3::new(cx - rx - ux, cy - ry - uy, cz - rz - uz);
                });
            }
        });
    }
}

/// Camera-locked sun/moon sky billboard built from `envinfo.env`'s `EnvSun`.
pub struct Pal5SunBillboard {
    entity: ComRc<IEntity>,
    sun_dir: Vec3,
    distance: f32,
    half_size: f32,
}

impl Pal5SunBillboard {
    pub fn spawn(asset_loader: &AssetLoader, env_sun: &EnvSun, sun_dir: Vec3) -> Option<Self> {
        let is_moon = env_sun.asset_id == 3664;
        let tex_path = if is_moon {
            MOON_TEXTURE_PATH
        } else {
            SUN_TEXTURE_PATH
        };
        let image = load_texture_or(asset_loader, tex_path, make_soft_disc_image);

        let mut params = MaterialParams::default();
        params.tint = if is_moon {
            [0.92, 0.96, 1.0, 0.90]
        } else {
            [1.0, 0.95, 0.82, 0.85]
        };
        params.fog_exempt = true;

        let material = SimpleMaterialDef::create_with_image(
            if is_moon {
                "pal5_sky_moon"
            } else {
                "pal5_sky_sun"
            },
            Some(image),
        )
        .with_blend(BlendMode::Additive)
        .with_cull(CullMode::None)
        .with_params(params);

        let mut vertices =
            VertexBuffer::new(VertexComponents::POSITION | VertexComponents::TEXCOORD, 4);
        let uvs = [
            Vec2::new(0.0, 0.0),
            Vec2::new(1.0, 0.0),
            Vec2::new(1.0, 1.0),
            Vec2::new(0.0, 1.0),
        ];
        for (i, uv) in uvs.iter().enumerate() {
            vertices.set_data(
                i,
                Some(&Vec3::new(0.0, 0.0, 0.0)),
                None,
                None,
                Some(uv),
                None,
            );
        }
        let indices = vec![0, 1, 2, 0, 2, 3];

        let factory = asset_loader.component_factory();
        let render_object = factory.create_render_object(vertices, indices, &material, true);
        let rc = factory.create_rendering_component(vec![render_object]);

        let entity = CoreEntity::create("PAL5_SUN_BILLBOARD".to_string(), true);
        entity.set_rendering_component(Some(rc.into()));

        let mut dir = sun_dir;
        if dir.norm2() > 1e-6 {
            dir.normalize();
        } else {
            dir = Vec3::new(0.3, 0.8, 0.4);
            dir.normalize();
        }
        let distance = (env_sun.distance as f32).clamp(1800.0, 3400.0);
        let half_size = (distance * env_sun.scale.clamp(0.06, 0.35) * 0.65).clamp(140.0, 620.0);

        Some(Self {
            entity,
            sun_dir: dir,
            distance,
            half_size,
        })
    }

    pub fn entity(&self) -> ComRc<IEntity> {
        self.entity.clone()
    }

    pub fn update(&self, cam_eye: Vec3) {
        let center = Vec3::new(
            cam_eye.x + self.sun_dir.x * self.distance,
            cam_eye.y + self.sun_dir.y * self.distance,
            cam_eye.z + self.sun_dir.z * self.distance,
        );
        let mut right = Vec3::cross(&self.sun_dir, &Vec3::UP);
        if right.norm2() < 1e-6 {
            right = Vec3::new(1.0, 0.0, 0.0);
        } else {
            right.normalize();
        }
        let mut up = Vec3::cross(&right, &self.sun_dir);
        up.normalize();

        let h = self.half_size;
        let rx = right.x * h;
        let ry = right.y * h;
        let rz = right.z * h;
        let ux = up.x * h;
        let uy = up.y * h;
        let uz = up.z * h;

        let Some(rc) = self.entity.get_rendering_component() else {
            return;
        };
        let Some(ro) = rc.render_objects().first() else {
            return;
        };
        ro.as_dyn().update_vertices(&|mut vb| {
            vb.set_component(0, VertexComponents::POSITION, |v: &mut Vec3| {
                *v = Vec3::new(center.x - rx + ux, center.y - ry + uy, center.z - rz + uz);
            });
            vb.set_component(1, VertexComponents::POSITION, |v: &mut Vec3| {
                *v = Vec3::new(center.x + rx + ux, center.y + ry + uy, center.z + rz + uz);
            });
            vb.set_component(2, VertexComponents::POSITION, |v: &mut Vec3| {
                *v = Vec3::new(center.x + rx - ux, center.y + ry - uy, center.z + rz - uz);
            });
            vb.set_component(3, VertexComponents::POSITION, |v: &mut Vec3| {
                *v = Vec3::new(center.x - rx - ux, center.y - ry - uy, center.z - rz - uz);
            });
        });
    }
}

fn wrap_coord(val: f32, min: f32, span: f32) -> f32 {
    let mut rel = (val - min) % span;
    if rel < 0.0 {
        rel += span;
    }
    min + rel
}

fn next_unit(seed: &mut u32) -> f32 {
    *seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
    ((*seed >> 8) as f32) / ((1u32 << 24) as f32)
}

fn load_texture_with_flag(
    asset_loader: &AssetLoader,
    vfs_path: &str,
    fallback: fn() -> RgbaImage,
) -> (RgbaImage, bool) {
    match asset_loader
        .vfs()
        .read_to_end(vfs_path)
        .ok()
        .and_then(|bytes| {
            image::load_from_memory(&bytes)
                .or_else(|_| image::load_from_memory_with_format(&bytes, image::ImageFormat::Tga))
                .ok()
        })
        .map(|img| img.to_rgba8())
    {
        Some(img) => (img, true),
        None => (fallback(), false),
    }
}

fn load_texture_or(
    asset_loader: &AssetLoader,
    vfs_path: &str,
    fallback: fn() -> RgbaImage,
) -> RgbaImage {
    load_texture_with_flag(asset_loader, vfs_path, fallback).0
}

fn make_soft_disc_image() -> RgbaImage {
    const N: u32 = 32;
    let mut img: RgbaImage = ImageBuffer::new(N, N);
    let half = (N as f32 - 1.0) * 0.5;
    for y in 0..N {
        for x in 0..N {
            let dx = (x as f32 - half) / half;
            let dy = (y as f32 - half) / half;
            let r = (dx * dx + dy * dy).sqrt().min(1.0);
            let a = ((1.0 - r * r).powf(2.0) * 255.0).round() as u8;
            img.put_pixel(x, y, Rgba([255, 255, 255, a]));
        }
    }
    img
}

fn make_rain_streak_image() -> RgbaImage {
    const W: u32 = 8;
    const H: u32 = 32;
    let mut img: RgbaImage = ImageBuffer::new(W, H);
    let hx = (W as f32 - 1.0) * 0.5;
    let hy = (H as f32 - 1.0) * 0.5;
    for y in 0..H {
        let dy = ((y as f32 - hy) / hy).abs();
        let vy = (1.0 - dy * dy).max(0.0);
        for x in 0..W {
            let dx = ((x as f32 - hx) / hx).abs();
            let vx = (1.0 - dx).max(0.0).powf(1.5);
            let a = (vx * vy * 255.0).round() as u8;
            img.put_pixel(x, y, Rgba([220, 235, 255, a]));
        }
    }
    img
}
