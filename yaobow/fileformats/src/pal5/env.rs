//! PAL5 `envinfo.env` per-map atmosphere decoder.
//!
//! Each map ships `Map/<map>/envinfo.env`: a GameBox container
//! (`magic = 0x0001e240`, typically version 20 in PAL5, 21 in PAL5Q)
//! like `.mp`/`.nod`, but its body is
//! stored **uncompressed** (the file's packed and unpacked sizes are
//! always equal). The 12-byte GameBox header is followed by a fixed
//! lighting/atmosphere header and — on some maps — a variable trailing
//! region of per-map light/material records.
//!
//! ## Body layout (after the 12-byte GameBox header, little-endian)
//!
//! All offsets are relative to the body (file offset `12 +`).
//!
//! | offset | type      | field |
//! |--------|-----------|-------|
//! | 0x00   | f32 × 3   | ambient light color (RGB, 0..1) |
//! | 0x0c   | f32 × 3   | sun/diffuse light color (RGB, 0..1) |
//! | 0x18   | f32       | sun azimuth (degrees, around the +Y up axis) |
//! | 0x1c   | f32       | sun elevation (degrees above the horizon) |
//! | 0x20   | f32 × 4   | reserved (zero on every sampled map) |
//! | 0x30   | u8 × 4    | fog color RGBA (alpha is always `0xff`) |
//! | 0x34   | u32       | `0xcccccccc` padding (MSVC uninit-memory fill) |
//! | 0x38   | f32       | fog parameter A (0..1; density?) |
//! | 0x3c   | f32       | fog parameter B (0..1; far/end ratio?) |
//! | 0x40   | u32       | skybox id (role-index asset id, `0xffffffff` = none) |
//! | 0x44…  | variable  | per-map light/material records (undecoded) |
//!
//! These offsets are verified clean-room across all 139 shipped
//! `envinfo.env` files: the `0xcccccccc` sentinel sits at body `0x34` on
//! every file, the fog alpha byte is `0xff` on every file, and ambient,
//! sun, and both fog parameters fall in `[0, 1]` everywhere. The
//! `0xcccccccc` fill is the MSVC debug uninitialized-stack pattern, which
//! confirms `0x30` (fog color) and `0x38` (fog params) are distinct
//! serialized fields separated by uninitialized padding.
//!
//! The "dim ambient + bright sun" split is unambiguous across maps — e.g.
//! `shushan` = ambient (0.39, 0.38, 0.44) + sun (0.95, 0.90, 0.74),
//! `kuangfengzhai` = ambient (0.80, 0.78, 0.75) + sun (1, 1, 1). Sun
//! azimuth/elevation are genuinely per-map on real scenes (`dianchi`
//! az=266/el=76, `jiujiaomigong` az=180/el=90 overhead, `kaifeng`
//! az=50/el=45); the `battlemap_*` set legitimately shares a fixed
//! az=0 / el=43.
//!
//! The trailing region (body `0x44+`) holds per-map light/material
//! records — recurring `RGB 0xcc` color brackets plus interleaved
//! world-space positions that read as point lights — but its exact record
//! stride/count was not pinned down confidently and it is left undecoded.
//! The base atmosphere consumed by the renderer (ambient + directional
//! sun + fog color/params) lives entirely in the fixed header.
//!
//! ## Skybox id (body `0x40`)
//!
//! Body `0x40` is the scene's **skybox id**: a `u32` equal to the
//! `role_*.bin` asset id of a `\BuildingP5\yingdi\_skybox*.dff` model
//! (the shipped range is `2001..=2026`); `0xffffffff` means "no skybox".
//! This was verified clean-room against the unpacked `Pal5.exe` (its XML
//! env loader parses an `{Range, SkyBoxID, FogStart, FogEnd, FogColor_*,
//! AmbientColor_*}` record into the same serialized struct) and validated
//! across all 139 shipped files: 130 resolve to a skybox-named asset and
//! every named map matches its skybox exactly (`kuangfengzhai` → 2003
//! `_skybox_B`, `dianchi` → 2020 `_skybox_dianchi`, `shushan` → 2014
//! `_skybox_shushan`, `mojiedidong` → 2009 `_skybox_mojie`, …). The values
//! `2001..=2026` merely *look* like calendar years, which is why an
//! earlier "build year" reading of this field appeared plausible.

use serde::Serialize;

/// Header magic shared by PAL5 GameBox containers (`.mp`/`.nod`/`.env`).
const GAMEBOX_MAGIC: u32 = 0x0001_e240;
/// Size of the GameBox container header preceding the body.
const GAMEBOX_HEADER: usize = 12;
/// Smallest body that still contains the full fixed header (through the
/// skybox id at body `0x40`). The smallest shipped file is 123 bytes
/// (body 111), so every real file clears this; the guard only protects
/// against truncated/garbage input.
const FIXED_HEADER_LEN: usize = 0x44;

/// Sentinel skybox id meaning "this map has no skybox".
const SKYBOX_ID_NONE: u32 = 0xffff_ffff;
/// Inclusive range of valid skybox asset ids shipped in `role_*.bin`
/// (`\BuildingP5\yingdi\_skybox*.dff`).
const SKYBOX_ID_RANGE: std::ops::RangeInclusive<u32> = 2001..=2026;
const PREQUEL_SKYBOX_ID_RANGE: std::ops::RangeInclusive<u32> = 28001..=28010;

/// Per-map bloom ("Glow") parameters decoded from `envinfo.env` body `0x44..0x59`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct EnvBloom {
    /// Number of symmetric ping-pong blur iterations at 512×512 (each
    /// iteration runs two 2×2 bilinear box-blur passes: +0.5 texel then -0.5
    /// texel). Shipped maps use `1..=6`.
    pub blur_iterations: u32,
    /// Additive composite strength (RGB, 0..1) applied when adding the blurred
    /// glow target back onto the main scene (`D3DRS_BLENDFACTOR`).
    pub blend_color: [f32; 3],
    /// Bright-pass threshold `c0` (RGB, 0..1) subtracted before multiplying by
    /// `c1 = 1 / (1 - c0)` in `glow.psh`.
    pub threshold: [f32; 3],
}

/// Per-map sun or moon model decoded from `envinfo.env`'s 12-byte
/// `b0 == 1` block (`asset_id == 3663` for daytime sun, `3664` for night moon).
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct EnvSun {
    pub asset_id: u32,
    /// Signed vertical offset from the camera eye when there is no fixed map position.
    pub distance: i32,
    pub scale: f32,
}

/// One lens-flare ghost along the sun-to-screen-center axis decoded from
/// `envinfo.env`'s 28-byte `b1 == 1` record array.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct EnvLensFlare {
    pub texture_id: u32,
    /// Full edge length as a fraction of the viewport width.
    pub scale: f32,
    /// Position along the center-to-sun line: 0 is center, 1 is the sun.
    pub ray_pos: f32,
    pub color: [f32; 4],
}

/// Per-map animated water plane (`Shader/waterX2.vsh` + `waterX2.psh`)
/// decoded from the `envinfo.env` water record array.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct EnvWater {
    pub id: u32,
    pub water_color: [f32; 3],
    pub refr_bump: f32,
    pub refl_bump: f32,
    pub trans_scale: f32,
    pub wave_speed: f32,
    pub wave_uv_scale: f32,
    pub wave_color: [f32; 3],
    pub position: [f32; 3],
    pub rotation_deg: [f32; 3],
    pub scale: [f32; 3],
    pub aabb_max: [f32; 3],
    pub aabb_min: [f32; 3],
    pub fresnel_bias: f32,
    pub prequel: Option<EnvWaterPrequel>,
}

/// Water material extension in PAL5Q's version-21 records.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct EnvWaterPrequel {
    pub mesh_id: u32,
    pub wave_texture: u32,
    pub coverage_mask: u32,
    pub specular_color: [f32; 3],
}

#[derive(Debug, Clone, Serialize)]
pub struct EnvFile {
    /// Ambient light color (RGB, linear 0..1).
    pub ambient: [f32; 3],
    /// Sun/diffuse light color (RGB, linear 0..1).
    pub sun_color: [f32; 3],
    /// Body `0x18` — sun azimuth in degrees.
    pub sun_azimuth_deg: f32,
    /// Body `0x1c` — sun elevation in degrees above the horizon.
    pub sun_elevation_deg: f32,
    /// From v13, the second signed word after the water records.
    pub shadow_elevation_deg: Option<i32>,
    /// Fog color (RGBA, 0..1). The shipped alpha byte is always `0xff`,
    /// so `fog_color[3]` is `1.0` on every map.
    pub fog_color: [f32; 4],
    /// Fog parameter A (0..1). Likely a density/strength factor; stored
    /// for later use but not yet consumed by the renderer.
    pub fog_param_a: f32,
    /// Fog parameter B (0..1). Likely a far/end ratio; stored but unused.
    pub fog_param_b: f32,
    /// Raw skybox id stored at body `0x40`: the `role_*.bin` asset id of
    /// the scene's `_skybox*.dff` model, or `0xffffffff` for no skybox.
    /// Use [`EnvFile::skybox_asset_id`] to get a validated `Option`.
    pub skybox_id: u32,
    /// Camera-relative sky clump height, replacing its authored root translation.
    pub skybox_height: Option<i32>,
    /// Per-map bloom ("Glow") parameters when enabled (`body[0x44] == 1`).
    pub bloom: Option<EnvBloom>,
    /// Per-map sun/moon sky model (`b0 == 1`).
    pub sun: Option<EnvSun>,
    /// Per-map sun lens-flare ghosts (`b1 == 1`).
    pub lens_flares: Vec<EnvLensFlare>,
    /// Per-map `waterX2` water planes.
    pub waters: Vec<EnvWater>,
    /// Map-authored grass RGB, before any `map.SetGrassColor` replacement.
    pub grass_color: [f32; 3],
}

impl EnvFile {
    /// Unit vector toward the sun in the LH Y-up world. Azimuth zero
    /// points toward -Z; the retail shader constant points the opposite way.
    pub fn sun_direction(&self) -> Option<[f32; 3]> {
        self.direction_at_elevation(self.sun_elevation_deg)
    }

    /// Unit vector toward the directional shadow camera, using the authored sun azimuth.
    pub fn shadow_direction(&self) -> Option<[f32; 3]> {
        self.direction_at_elevation(
            self.shadow_elevation_deg
                .map_or(self.sun_elevation_deg, |degrees| degrees as f32),
        )
    }

    fn direction_at_elevation(&self, elevation_deg: f32) -> Option<[f32; 3]> {
        if !self.sun_azimuth_deg.is_finite() || !elevation_deg.is_finite() {
            return None;
        }
        let (sin_azimuth, cos_azimuth) = self.sun_azimuth_deg.to_radians().sin_cos();
        let (sin_elevation, cos_elevation) = elevation_deg.to_radians().sin_cos();
        Some([
            -sin_azimuth * cos_elevation,
            sin_elevation,
            -cos_azimuth * cos_elevation,
        ])
    }

    pub fn read(data: &[u8]) -> anyhow::Result<Self> {
        if data.len() < GAMEBOX_HEADER + FIXED_HEADER_LEN {
            anyhow::bail!("envinfo.env too small: {} bytes", data.len());
        }
        let magic = u32::from_le_bytes([data[0], data[1], data[2], data[3]]);
        if magic != GAMEBOX_MAGIC {
            anyhow::bail!("envinfo.env bad magic: 0x{magic:08x}");
        }

        let body = &data[GAMEBOX_HEADER..];
        let f = |off: usize| -> f32 {
            f32::from_le_bytes([body[off], body[off + 1], body[off + 2], body[off + 3]])
        };
        let u = |off: usize| -> u32 {
            u32::from_le_bytes([body[off], body[off + 1], body[off + 2], body[off + 3]])
        };
        let byte = |off: usize| -> u8 { body[off] };
        let version = u32::from_le_bytes(data[4..8].try_into().unwrap());

        // D3DCOLOR (`0xAARRGGBB`) stored little-endian: `[B, G, R, A]`.
        let fog_color = [
            byte(0x32) as f32 / 255.0,
            byte(0x31) as f32 / 255.0,
            byte(0x30) as f32 / 255.0,
            byte(0x33) as f32 / 255.0,
        ];

        // Optional glow/bloom block immediately following the skybox id:
        //   0x44: u8 has_bloom (0 or 1; when 0, the 20-byte block is absent)
        //   0x45..0x4d: header (0x00, 0x00, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00)
        //   0x4d: u32 blur_iterations (1..=6 across all shipped maps)
        //   0x51: u8[4] blend_color (RGB + pad)
        //   0x55: u8[4] threshold (RGB + pad)
        let mut off = 0x44usize;
        let bloom = if body.len() >= 0x59 && byte(0x44) == 1 {
            off = 0x59;
            let blur_iterations = u(0x4d).clamp(1, 8);
            let blend_color = [
                byte(0x51) as f32 / 255.0,
                byte(0x52) as f32 / 255.0,
                byte(0x53) as f32 / 255.0,
            ];
            let threshold = [
                byte(0x55) as f32 / 255.0,
                byte(0x56) as f32 / 255.0,
                byte(0x57) as f32 / 255.0,
            ];
            Some(EnvBloom {
                blur_iterations,
                blend_color,
                threshold,
            })
        } else {
            if off < body.len() {
                off += 1;
            }
            None
        };

        // Optional sun/moon billboard and lens-flare blocks precede the
        // water-plane array:
        //   u8 has_sun (if 1, 12 bytes: u32 asset_id, u32 distance, f32 scale)
        //   u8 has_flares (if 1, u32 count + count * 28 bytes)
        //   u32 water_count + water_count * versioned EnvWater records
        let mut sun = None;
        let mut lens_flares = Vec::new();
        let mut waters = Vec::new();
        let mut grass_color = [1.0; 3];
        let mut skybox_height = None;
        let mut shadow_elevation_deg = None;
        let parse_tail = |body: &[u8],
                          mut off: usize|
         -> Option<(
            Option<EnvSun>,
            Vec<EnvLensFlare>,
            Vec<EnvWater>,
            Option<usize>,
        )> {
            let b0 = *body.get(off)?;
            off += 1;
            let parsed_sun = if b0 == 1 {
                if off + 12 > body.len() {
                    return None;
                }
                let asset_id = u32::from_le_bytes(body[off..off + 4].try_into().ok()?);
                let distance = i32::from_le_bytes(body[off + 4..off + 8].try_into().ok()?);
                let scale = f32::from_le_bytes(body[off + 8..off + 12].try_into().ok()?);
                off += 12;
                Some(EnvSun {
                    asset_id,
                    distance,
                    scale,
                })
            } else if b0 == 0 {
                None
            } else {
                return None;
            };

            let b1 = *body.get(off)?;
            off += 1;
            let mut parsed_flares = Vec::new();
            if b1 == 1 {
                if off + 4 > body.len() {
                    return None;
                }
                let cnt = u32::from_le_bytes(body[off..off + 4].try_into().ok()?) as usize;
                off += 4;
                let bytes_needed = cnt.checked_mul(28)?;
                if off.checked_add(bytes_needed)? > body.len() {
                    return None;
                }
                parsed_flares.reserve(cnt);
                for i in 0..cnt {
                    let base = off + i * 28;
                    let texture_id = u32::from_le_bytes(body[base..base + 4].try_into().ok()?);
                    let ff = |idx: usize| -> f32 {
                        let o = base + 4 + idx * 4;
                        f32::from_le_bytes([body[o], body[o + 1], body[o + 2], body[o + 3]])
                    };
                    parsed_flares.push(EnvLensFlare {
                        texture_id,
                        scale: ff(0),
                        ray_pos: ff(1),
                        color: [ff(2), ff(3), ff(4), ff(5)],
                    });
                }
                off += bytes_needed;
            } else if b1 != 0 {
                return None;
            }

            if off + 4 > body.len() {
                return Some((parsed_sun, parsed_flares, Vec::new(), None));
            }
            let water_count = u32::from_le_bytes(body[off..off + 4].try_into().ok()?) as usize;
            off += 4;
            let water_stride = if version == 21 { 140 } else { 116 };
            let bytes_needed = water_count.checked_mul(water_stride)?;
            if off.checked_add(bytes_needed)? > body.len() {
                return Some((parsed_sun, parsed_flares, Vec::new(), None));
            }
            let mut out = Vec::with_capacity(water_count);
            for i in 0..water_count {
                let base = off + i * water_stride;
                let word = |offset: usize| {
                    let o = base + offset;
                    u32::from_le_bytes([body[o], body[o + 1], body[o + 2], body[o + 3]])
                };
                let wid = word(0);
                // Guard against the two 4-byte-shifted editor records in `kaifeng`
                // where a float sits in the `id` slot.
                if wid > 10_000 {
                    continue;
                }
                let wf = |idx: usize| f32::from_bits(word(4 + idx * 4));
                out.push(EnvWater {
                    id: wid,
                    water_color: [wf(0), wf(1), wf(2)],
                    refr_bump: wf(3),
                    refl_bump: wf(4),
                    trans_scale: wf(5),
                    wave_speed: wf(6),
                    wave_uv_scale: wf(7),
                    wave_color: [wf(8), wf(9), wf(10)],
                    position: [wf(11), wf(12), wf(13)],
                    rotation_deg: [wf(14), wf(15), wf(16)],
                    scale: [wf(17), wf(18), wf(19)],
                    aabb_max: [wf(20), wf(21), wf(22)],
                    aabb_min: [wf(23), wf(24), wf(25)],
                    fresnel_bias: if version == 21 { wf(27) } else { wf(26) },
                    prequel: (version == 21).then(|| EnvWaterPrequel {
                        mesh_id: word(108),
                        wave_texture: word(116),
                        coverage_mask: word(120),
                        specular_color: [wf(30), wf(31), wf(32)],
                    }),
                });
            }
            Some((parsed_sun, parsed_flares, out, Some(off + bytes_needed)))
        };
        if let Some((parsed_sun, parsed_flares, parsed_waters, water_end)) = parse_tail(body, off) {
            sun = parsed_sun;
            lens_flares = parsed_flares;
            waters = parsed_waters;
            if let Some(end) = water_end.filter(|&end| version >= 13 && body.len() - end >= 8) {
                shadow_elevation_deg = Some(u(end + 4) as i32);
            }
            if let Some(end) =
                water_end.filter(|&end| matches!(version, 20 | 21) && body.len() == end + 36)
            {
                skybox_height = Some(u(end + 32) as i32);
            }
            // After the water and two preceding words, v14 adds grass RGBA
            // (alpha is often uninitialized), v15 two floats, and v16 a word.
            if let Some(c) = water_end.map(|end| end + 8).filter(|&c| {
                let footer = 16 + 8 * usize::from(version >= 15) + 4 * usize::from(version >= 16);
                (14..=20).contains(&version) && body.len() == c + footer
            }) {
                let rgb = [f(c), f(c + 4), f(c + 8)];
                if rgb.iter().all(|value| (0.0..=1.0).contains(value)) {
                    grass_color = rgb;
                }
            }
        }

        Ok(Self {
            ambient: [f(0x00), f(0x04), f(0x08)],
            sun_color: [f(0x0c), f(0x10), f(0x14)],
            sun_azimuth_deg: f(0x18),
            sun_elevation_deg: f(0x1c),
            shadow_elevation_deg,
            fog_color,
            fog_param_a: f(0x38),
            fog_param_b: f(0x3c),
            skybox_id: u(0x40),
            skybox_height,
            bloom,
            sun,
            lens_flares,
            waters,
            grass_color,
        })
    }

    /// The scene's skybox asset id (a `role_*.bin` id for a
    /// `_skybox*.dff` model), or `None` when the map ships no skybox
    /// (`0xffffffff`) or stores a value outside the known skybox id range.
    pub fn skybox_asset_id(&self) -> Option<u32> {
        (self.skybox_id != SKYBOX_ID_NONE
            && (SKYBOX_ID_RANGE.contains(&self.skybox_id)
                || PREQUEL_SKYBOX_ID_RANGE.contains(&self.skybox_id)))
        .then_some(self.skybox_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a minimal valid `.env` body from header field values.
    fn make_env(
        ambient: [f32; 3],
        sun: [f32; 3],
        az: f32,
        el: f32,
        fog_rgba: [u8; 4],
        fog_a: f32,
        fog_b: f32,
        skybox_id: u32,
    ) -> Vec<u8> {
        let mut v = Vec::new();
        v.extend_from_slice(&GAMEBOX_MAGIC.to_le_bytes()); // magic
        v.extend_from_slice(&20u32.to_le_bytes()); // version
        v.extend_from_slice(&0u32.to_le_bytes()); // uncompressed size
        // body starts here (offset 12)
        for c in ambient.iter().chain(sun.iter()) {
            v.extend_from_slice(&c.to_le_bytes()); // 0x00..0x18
        }
        v.extend_from_slice(&az.to_le_bytes()); // 0x18
        v.extend_from_slice(&el.to_le_bytes()); // 0x1c
        v.resize(GAMEBOX_HEADER + 0x30, 0); // 0x20..0x30 reserved zeros
        v.extend_from_slice(&fog_rgba); // 0x30 fog color
        v.extend_from_slice(&0xccccccccu32.to_le_bytes()); // 0x34 sentinel
        v.extend_from_slice(&fog_a.to_le_bytes()); // 0x38
        v.extend_from_slice(&fog_b.to_le_bytes()); // 0x3c
        v.extend_from_slice(&skybox_id.to_le_bytes()); // 0x40
        v
    }

    #[test]
    fn decodes_header_fields() {
        let raw = make_env(
            [0.39, 0.38, 0.44],
            [0.95, 0.90, 0.74],
            168.0,
            40.0,
            [0x26, 0x2c, 0x00, 0xff],
            0.01,
            0.45,
            2020,
        );
        let env = EnvFile::read(&raw).unwrap();
        assert!((env.ambient[0] - 0.39).abs() < 1e-6);
        assert!((env.sun_color[2] - 0.74).abs() < 1e-6);
        assert!((env.sun_azimuth_deg - 168.0).abs() < 1e-6);
        assert!((env.sun_elevation_deg - 40.0).abs() < 1e-6);
        assert!((env.fog_color[0] - 0x00 as f32 / 255.0).abs() < 1e-6);
        assert!((env.fog_color[1] - 0x2c as f32 / 255.0).abs() < 1e-6);
        assert!((env.fog_color[2] - 0x26 as f32 / 255.0).abs() < 1e-6);
        assert!((env.fog_color[3] - 1.0).abs() < 1e-6, "alpha 0xff -> 1.0");
        assert!((env.fog_param_a - 0.01).abs() < 1e-6);
        assert!((env.fog_param_b - 0.45).abs() < 1e-6);
        assert_eq!(env.skybox_id, 2020);
        assert_eq!(env.skybox_asset_id(), Some(2020));
    }

    #[test]
    fn reads_shadow_elevation_after_versioned_water_records() {
        for (version, water_stride, shadow_elevation) in [(20u32, 116, 76i32), (21, 140, -45)] {
            let mut raw = make_env([0.2; 3], [1.0; 3], 90., 30., [0; 4], 0., 0., 2003);
            raw[4..8].copy_from_slice(&version.to_le_bytes());
            raw.extend([0, 0, 1]); // No bloom or sun model; one lens flare.
            raw.extend(1u32.to_le_bytes());
            raw.extend([0; 28]);
            raw.extend(2u32.to_le_bytes());
            raw.resize(raw.len() + 2 * water_stride, 0);
            raw.extend(45i32.to_le_bytes()); // Not the shadow elevation.
            raw.extend(shadow_elevation.to_le_bytes());
            let env = EnvFile::read(&raw).unwrap();
            assert_eq!(env.shadow_elevation_deg, Some(shadow_elevation));
            let [x, y, z] = env.shadow_direction().unwrap();
            let (sin, cos) = (shadow_elevation as f32).to_radians().sin_cos();
            assert!((x + cos).abs() < 1e-6 && (y - sin).abs() < 1e-6 && z.abs() < 1e-6);
            assert!((env.sun_direction().unwrap()[1] - 0.5).abs() < 1e-6);
        }
    }

    #[test]
    fn shadow_direction_uses_sun_angles_before_v13() {
        let mut raw = make_env([0.2; 3], [1.0; 3], 33., 30., [0; 4], 0., 0., 2003);
        raw[4..8].copy_from_slice(&12u32.to_le_bytes());
        raw.extend([0; 7]);
        raw.extend(45i32.to_le_bytes());
        raw.extend(76i32.to_le_bytes());
        let env = EnvFile::read(&raw).unwrap();
        assert_eq!(env.shadow_elevation_deg, None);
        assert_eq!(env.shadow_direction(), env.sun_direction());
    }

    #[test]
    fn reads_title_sky_height_after_versioned_water_records() {
        for (version, water_size, height) in [(20u32, 116, -1600i32), (21, 140, -500)] {
            let mut raw = make_env([0.2; 3], [1.0; 3], 0., 0., [0; 4], 0., 0., 2016);
            raw[4..8].copy_from_slice(&version.to_le_bytes());
            raw.extend([0, 0, 0]); // No bloom, sun, or flares.
            raw.extend(1u32.to_le_bytes());
            raw.resize(raw.len() + water_size + 32, 0);
            raw.extend(height.to_le_bytes());
            let env = EnvFile::read(&raw).unwrap();
            assert_eq!(env.waters.len(), 1);
            assert_eq!(env.skybox_height, Some(height));
            raw.pop();
            assert_eq!(EnvFile::read(&raw).unwrap().skybox_height, None);
        }
    }

    #[test]
    fn reads_grass_rgb_after_the_versioned_environment_fields() {
        let mut raw = make_env([0.2; 3], [1.0; 3], 0., 0., [0; 4], 0., 0., 2003);
        raw.extend([0; 7 + 8]); // no bloom, sun, flares, or water; two following words
        let rgb = [0.25f32, 0.5, 0.75];
        raw.extend(rgb.into_iter().flat_map(f32::to_le_bytes));
        raw.extend([0xcd; 4]);
        let v14_len = raw.len();
        raw.extend([0; 12]);
        assert_eq!(EnvFile::read(&raw).unwrap().grass_color, rgb);
        assert_eq!(EnvFile::read(&raw[..v14_len]).unwrap().grass_color, [1.; 3]);
        raw[4..8].copy_from_slice(&14u32.to_le_bytes());
        assert_eq!(EnvFile::read(&raw[..v14_len]).unwrap().grass_color, rgb);
        raw[v14_len - 16..v14_len - 12].copy_from_slice(&f32::NAN.to_le_bytes());
        assert_eq!(EnvFile::read(&raw[..v14_len]).unwrap().grass_color, [1.; 3]);
    }

    #[test]
    fn skybox_asset_id_validates_range_and_sentinel() {
        // In-range id is returned as-is.
        let raw = make_env(
            [0.5; 3],
            [1.0; 3],
            0.0,
            45.0,
            [0, 0, 0, 0xff],
            0.0,
            0.0,
            2003,
        );
        assert_eq!(EnvFile::read(&raw).unwrap().skybox_asset_id(), Some(2003));

        let mut raw = raw;
        raw[12 + 0x40..12 + 0x44].copy_from_slice(&28001u32.to_le_bytes());
        assert_eq!(EnvFile::read(&raw).unwrap().skybox_asset_id(), Some(28001));

        // Sentinel 0xffffffff -> no skybox.
        let raw = make_env(
            [0.5; 3],
            [1.0; 3],
            0.0,
            45.0,
            [0, 0, 0, 0xff],
            0.0,
            0.0,
            0xffff_ffff,
        );
        assert_eq!(EnvFile::read(&raw).unwrap().skybox_asset_id(), None);

        // Out-of-range value (e.g. a stray non-skybox asset id) -> None.
        let raw = make_env(
            [0.5; 3],
            [1.0; 3],
            0.0,
            45.0,
            [0, 0, 0, 0xff],
            0.0,
            0.0,
            503,
        );
        assert_eq!(EnvFile::read(&raw).unwrap().skybox_asset_id(), None);
    }

    #[test]
    fn decodes_real_map_sun_angles() {
        // dianchi-like: per-map azimuth/elevation, not the battlemap default.
        let raw = make_env(
            [0.27, 0.39, 0.32],
            [0.42, 0.97, 0.98],
            266.0,
            76.0,
            [0x10, 0x20, 0x30, 0xff],
            0.0,
            0.5,
            2020,
        );
        let env = EnvFile::read(&raw).unwrap();
        assert!((env.sun_azimuth_deg - 266.0).abs() < 1e-6);
        assert!((env.sun_elevation_deg - 76.0).abs() < 1e-6);
    }

    #[test]
    fn opening_sun_angles_match_the_retail_terrain_light_vector() {
        let raw = make_env([0.8; 3], [1.0; 3], 221.0, 22.0, [0; 4], 0.08, 0.82, 2003);
        let mut env = EnvFile::read(&raw).unwrap();
        let direction = env.sun_direction().unwrap();
        for (actual, expected) in direction
            .into_iter()
            .zip([0.6082874, 0.37460658, 0.6997545])
        {
            assert!((actual - expected).abs() < 1e-6);
        }
        env.sun_azimuth_deg = f32::NAN;
        assert_eq!(env.sun_direction(), None);
    }

    #[test]
    fn rejects_bad_magic() {
        let mut raw = make_env([0.5; 3], [1.0; 3], 0.0, 45.0, [0, 0, 0, 0xff], 0.0, 0.0, 0);
        raw[0] = 0xff;
        assert!(EnvFile::read(&raw).is_err());
    }

    #[test]
    fn decodes_bloom_block_when_enabled() {
        // kuangfengzhai: has_bloom=1, blur_iterations=4, blend=49, threshold=60.
        let mut raw = make_env(
            [0.8; 3],
            [1.0; 3],
            0.0,
            45.0,
            [0, 0, 0, 0xff],
            0.08,
            0.82,
            2003,
        );
        raw.extend_from_slice(&1u32.to_le_bytes()); // 0x44 has_bloom
        raw.extend_from_slice(&0x0002_0000u32.to_le_bytes()); // 0x48
        raw.push(0); // 0x4c
        raw.extend_from_slice(&4u32.to_le_bytes()); // 0x4d blur_iterations
        raw.extend_from_slice(&[49, 49, 49, 0xcc]); // 0x51 blend_color
        raw.extend_from_slice(&[60, 60, 60, 0xcc]); // 0x55 threshold

        let env = EnvFile::read(&raw).unwrap();
        let bloom = env.bloom.expect("bloom should decode when 0x44 == 1");
        assert_eq!(bloom.blur_iterations, 4);
        assert!((bloom.blend_color[0] - 49.0 / 255.0).abs() < 1e-6);
        assert!((bloom.threshold[0] - 60.0 / 255.0).abs() < 1e-6);

        // When 0x44 == 0, bloom is disabled even if trailing bytes exist.
        raw[GAMEBOX_HEADER + 0x44] = 0;
        assert!(EnvFile::read(&raw).unwrap().bloom.is_none());
    }

    #[test]
    fn decodes_water_planes_after_bloom_and_weather() {
        let mut raw = make_env(
            [0.8; 3],
            [1.0; 3],
            0.0,
            45.0,
            [0, 0, 0, 0xff],
            0.08,
            0.82,
            2003,
        );
        // has_bloom = 1 + 20-byte bloom block
        raw.push(1);
        raw.extend_from_slice(&[0u8; 8]);
        raw.extend_from_slice(&4u32.to_le_bytes());
        raw.extend_from_slice(&[49, 49, 49, 0xcc]);
        raw.extend_from_slice(&[60, 60, 60, 0xcc]);
        // has_sun = 1 (3663, 1000, 0.1), has_flares = 1 (1 ghost)
        raw.push(1);
        raw.extend_from_slice(&3663u32.to_le_bytes());
        raw.extend_from_slice(&(-1000i32).to_le_bytes());
        raw.extend_from_slice(&0.1f32.to_le_bytes());
        raw.push(1);
        raw.extend_from_slice(&1u32.to_le_bytes());
        raw.extend_from_slice(&10304u32.to_le_bytes());
        for v in [0.1f32, -1.3, 0.7, 0.5, 0.25, 0.8] {
            raw.extend_from_slice(&v.to_le_bytes());
        }
        // 2 water records: 1 valid + 1 malformed (id > 10_000)
        raw.extend_from_slice(&2u32.to_le_bytes());
        // Record 0 (valid)
        raw.extend_from_slice(&0u32.to_le_bytes());
        let floats: [f32; 27] = [
            0.0, 0.27, 0.20, // water_color
            0.03, 0.03, 0.7, 0.02, 5.0, // refr, refl, trans, speed, uv_scale
            0.39, 0.43, 0.47, // wave_color
            2186.4, 576.61, 4536.77, // position
            0.0, 15.0, 0.0, // rotation_deg
            5.0, 1.0, 6.0, // scale
            2500.0, 576.61, 4900.0, // aabb_max
            1800.0, 576.61, 4100.0, // aabb_min
            0.2,    // fresnel_bias
        ];
        for v in floats {
            raw.extend_from_slice(&v.to_le_bytes());
        }
        raw.extend_from_slice(&0u32.to_le_bytes()); // flags
        // Record 1 (malformed id = float bits 0x3f800000)
        raw.extend_from_slice(&0x3f80_0000u32.to_le_bytes());
        raw.extend_from_slice(&[0u8; 112]);
        // 36-byte trailer
        raw.extend_from_slice(&[0u8; 36]);

        let env = EnvFile::read(&raw).unwrap();
        assert!(env.bloom.is_some());
        let sun = env.sun.expect("sun decoded");
        assert_eq!(sun.asset_id, 3663);
        assert_eq!(sun.distance, -1000);
        assert!((sun.scale - 0.1).abs() < 1e-6);
        assert_eq!(env.lens_flares.len(), 1);
        assert_eq!(
            env.lens_flares[0],
            EnvLensFlare {
                texture_id: 10304,
                scale: 0.1,
                ray_pos: -1.3,
                color: [0.7, 0.5, 0.25, 0.8],
            }
        );
        assert_eq!(env.waters.len(), 1);
        let w = env.waters[0];
        assert_eq!(w.id, 0);
        assert!((w.position[0] - 2186.4).abs() < 1e-3);
        assert!((w.position[1] - 576.61).abs() < 1e-3);
        assert!((w.wave_uv_scale - 5.0).abs() < 1e-6);
        assert!((w.fresnel_bias - 0.2).abs() < 1e-6);
        assert!(w.prequel.is_none());
    }

    #[test]
    fn decodes_multiple_prequel_water_materials() {
        let mut raw = make_env([0.8; 3], [1.0; 3], 0.0, 45.0, [0; 4], 0.08, 0.82, 28001);
        raw[4..8].copy_from_slice(&21u32.to_le_bytes());
        raw.extend_from_slice(&[0, 0, 0]);
        raw.extend_from_slice(&2u32.to_le_bytes());
        for (id, wave, mask) in [(132u32, 0u32, 9u32), (133, 3, 4)] {
            raw.extend_from_slice(&id.to_le_bytes());
            raw.extend_from_slice(&[0; 104]);
            raw.extend_from_slice(&29_003u32.to_le_bytes());
            raw.extend_from_slice(&0.2f32.to_le_bytes());
            raw.extend_from_slice(&wave.to_le_bytes());
            raw.extend_from_slice(&mask.to_le_bytes());
            for value in [3.8f32, 1.6, 1.6] {
                raw.extend_from_slice(&value.to_le_bytes());
            }
            raw.extend_from_slice(&[0; 4]);
        }

        let env = EnvFile::read(&raw).unwrap();
        assert_eq!(env.waters.len(), 2);
        assert_eq!(env.waters[0].fresnel_bias, 0.2);
        assert_eq!(
            env.waters[0].prequel,
            Some(EnvWaterPrequel {
                mesh_id: 29_003,
                wave_texture: 0,
                coverage_mask: 9,
                specular_color: [3.8, 1.6, 1.6],
            })
        );
        assert_eq!(env.waters[1].id, 133);
        let second = env.waters[1].prequel.unwrap();
        assert_eq!((second.wave_texture, second.coverage_mask), (3, 4));
    }

    #[test]
    fn rejects_truncated() {
        assert!(EnvFile::read(&[0u8; 8]).is_err());
        // Long enough for the old (0x20) header but short of the fog/tag
        // fields: must still be rejected rather than read out of bounds.
        assert!(EnvFile::read(&[0u8; GAMEBOX_HEADER + 0x20]).is_err());
    }
}
