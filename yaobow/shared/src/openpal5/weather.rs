//! PAL5 atmospheric weather particles (`Shader/snow.vsh`) and sun/moon sky
//! models (`envinfo.env` `EnvSun`).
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
use radiance::math::{Mat44, Vec2, Vec3};
use radiance::rendering::{
    BlendMode, CullMode, MaterialParams, SimpleMaterialDef, VertexBuffer, VertexComponents,
};
use radiance::scene::CoreEntity;

use super::asset_loader::AssetLoader;

const SNOW_TEXTURE_PATH: &str = "/Texture/Effect/xuehua.dds";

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

pub(super) struct Pal5Sun {
    entity: ComRc<IEntity>,
    placement: SunPlacement,
    scale: f32,
}

enum SunPlacement {
    Fixed(Vec3),
    CameraRelative(Vec3),
}

impl SunPlacement {
    fn new(position: Option<[f32; 3]>, direction: Vec3, height: f32) -> Option<Self> {
        if let Some([x, y, z]) = position {
            return Some(Self::Fixed(Vec3::new(x, y, z)));
        }
        // The serialized distance is the height above the eye, not the length of the ray.
        let offset = Vec3::scalar_mul(height / direction.y, &direction);
        (offset.norm2().is_finite() && offset.norm2() > 0.0).then_some(Self::CameraRelative(offset))
    }

    fn center(&self, eye: Vec3) -> Vec3 {
        match *self {
            Self::Fixed(center) => center,
            Self::CameraRelative(offset) => Vec3::add(&eye, &offset),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sun_distance_is_signed_height_above_the_camera() {
        let direction = Vec3::new(0.6, 0.4, 0.7);
        let placement = SunPlacement::new(None, direction, 1000.0).unwrap();
        let center = placement.center(Vec3::new(100., 500., 200.));
        assert_eq!([center.x, center.y, center.z], [1600., 1500., 1950.]);
        let below = SunPlacement::new(None, Vec3::new(0., -0.5, 1.), -500.).unwrap();
        let center = below.center(Vec3::new(0., 600., 0.));
        assert_eq!([center.x, center.y, center.z], [0., 100., 1000.]);
        assert!(SunPlacement::new(None, Vec3::new(1., 0., 0.), 1000.).is_none());
    }

    #[test]
    fn fixed_sun_position_ignores_camera_motion_and_light_direction() {
        let placement =
            SunPlacement::new(Some([1200., 1600., 2400.]), Vec3::new(1., 0., 0.), 0.).unwrap();
        for eye in [Vec3::new(400., 600., 800.), Vec3::new(900., 1000., 1100.)] {
            let center = placement.center(eye);
            assert_eq!([center.x, center.y, center.z], [1200., 1600., 2400.]);
        }
    }
}

impl Pal5Sun {
    pub fn spawn(
        loader: &AssetLoader,
        authored: &EnvSun,
        direction: Vec3,
        position: Option<[f32; 3]>,
    ) -> Option<Self> {
        let placement = SunPlacement::new(position, direction, authored.distance as f32)?;
        let entity = loader.load_sun_model(authored.asset_id)?;
        entity.set_visible(false);
        Some(Self {
            entity,
            placement,
            scale: authored.scale,
        })
    }

    pub fn entity(&self) -> ComRc<IEntity> {
        self.entity.clone()
    }

    pub fn update(&self, eye: Vec3) -> Vec3 {
        let center = self.placement.center(eye);
        let offset = Vec3::sub(&center, &eye);
        let mut at = offset;
        if at.norm2() <= f32::EPSILON {
            self.entity.set_visible(false);
            return offset;
        }
        at.normalize();
        let mut right = Vec3::cross(&Vec3::UP, &at);
        if right.norm2() < 1e-6 {
            right = Vec3::new(1.0, 0.0, 0.0);
        } else {
            right.normalize();
        }
        // Retail's sun frame uses right × at, so local Y points down.
        let up = Vec3::cross(&right, &at);
        let mut matrix = Mat44::new_identity();
        for (i, v) in [right, up, at, center].into_iter().enumerate() {
            let scale = if i == 3 { 1.0 } else { self.scale };
            matrix[0][i] = v.x * scale;
            matrix[1][i] = v.y * scale;
            matrix[2][i] = v.z * scale;
        }
        self.entity.transform().borrow_mut().set_matrix(matrix);
        self.entity.set_visible(true);
        offset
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
