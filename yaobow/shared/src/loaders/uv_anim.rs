//! RenderWare material UV-animation decoding for PAL4, PAL5 and SWD.
//!
//! Decodes a `_water.uva` `UvAnimDict` into the engine-generic
//! [`MaterialUvAnim`] specs and attaches a self-ticking
//! [`radiance::components::uv_anim::UvAnimationComponent`] to the paired
//! `_water.dff` entity. Once attached, the engine drives the per-frame
//! UV transform automatically (the component's `on_updating` fires while
//! its scene is active) — there is no driver to hold or tick.
//!
//! Only materials with an authored UV-animation plugin binding to a
//! track in the dictionary are animated. Editor names are diagnostic.
//!
//! PAL4 field layers preserve the authored times of multikey tracks.

use std::collections::HashMap;

use crosscom::ComRc;
use fileformats::rwbs::uva::{UvAnim, UvAnimDict};
use radiance::comdef::{IComponent, IEntity, IUvAnimationComponent};
use radiance::components::uv_anim::{MaterialUvAnim, UvAnimationComponent, UvKey, UvSampler};
#[cfg(feature = "swd5-runtime")]
use radiance::rendering::UvTransform;

/// Decode a `_water.uva` dict and attach a self-ticking UV-animation
/// component to `entity`. Every animation in `dict` is decoded once
/// up-front into the engine-generic [`MaterialUvAnim`] spec, keyed by
/// track name. The engine then ticks the component each frame while
/// the entity's scene is active.
///
/// No-op (with a warning) when the dict carries no animations.
pub fn attach_uv_anim(entity: &ComRc<IEntity>, dict: &UvAnimDict) {
    attach(entity, dict, false, decode_endpoint_track);
}

pub fn attach_pal4_uv_anim(entity: &ComRc<IEntity>, dict: &UvAnimDict) {
    attach(entity, dict, false, decode_pal4_track);
}

#[cfg(feature = "swd5-runtime")]
pub(crate) fn attach_swd_uv_anim(entity: &ComRc<IEntity>, dict: &UvAnimDict) {
    attach(entity, dict, false, decode_swd_primary_track);
}

pub fn attach_draw_gated_uv_anim(entity: &ComRc<IEntity>, dict: &UvAnimDict) {
    attach(entity, dict, true, decode_endpoint_track);
}

fn attach<A: UvSampler + 'static>(
    entity: &ComRc<IEntity>,
    dict: &UvAnimDict,
    draw_gated: bool,
    decode: fn(&UvAnim) -> anyhow::Result<A>,
) {
    if dict.animations.is_empty() {
        log::warn!("[uv-anim] attach_uv_anim: dict has 0 animations; nothing to bind");
        return;
    }

    let mut anims_by_material: HashMap<String, Box<dyn UvSampler>> = HashMap::new();
    for a in &dict.animations {
        let anim = match decode(a) {
            Ok(anim) => anim,
            Err(error) => {
                log::warn!("[uv-anim] Invalid track '{}': {error:#}", a.name);
                continue;
            }
        };
        log::debug!(
            "[uv-anim]   binding material '{}' duration={:.3}s",
            a.name,
            a.duration,
        );
        anims_by_material.insert(a.name.clone(), Box::new(anim));
    }

    if anims_by_material.is_empty() {
        return;
    }
    let component = UvAnimationComponent::create(entity.clone(), anims_by_material, draw_gated);
    entity.add_component(
        IUvAnimationComponent::uuid(),
        component.query_interface::<IComponent>().unwrap(),
    );
}

fn decode_endpoint_track(anim: &UvAnim) -> anyhow::Result<MaterialUvAnim> {
    Ok(MaterialUvAnim {
        keys: decode_keyframes(anim),
        period: if anim.duration > 0.0 {
            anim.duration
        } else {
            2.0
        },
        interior_keys: Vec::new(),
    })
}

#[cfg(feature = "swd5-runtime")]
#[derive(Clone, Copy)]
struct SwdUvKey {
    angle: f32,
    scale: [f32; 2],
    skew: f32,
    offset: [f32; 2],
}

#[cfg(feature = "swd5-runtime")]
struct SwdUvTrack(MaterialUvAnim<SwdUvKey>);

#[cfg(feature = "swd5-runtime")]
impl UvSampler for SwdUvTrack {
    fn sample_transform(&self, time: f32) -> UvTransform {
        use std::f32::consts::{PI, TAU};

        let (from, to, alpha) = self.0.segment_at(time);
        let blend = |a: f32, b: f32| a + (b - a) * alpha;
        let mut delta = f64::from(to.angle) - f64::from(from.angle);
        if delta < -f64::from(PI) {
            delta += f64::from(TAU);
        } else if delta > f64::from(PI) {
            delta -= f64::from(TAU);
        }
        let angle = (f64::from(from.angle) + delta * f64::from(alpha)) as f32;
        let sx = blend(from.scale[0], to.scale[0]);
        let sy = blend(from.scale[1], to.scale[1]);
        let shear = blend(from.skew, to.skew);
        let tx = blend(from.offset[0], to.offset[0]);
        let ty = blend(from.offset[1], to.offset[1]);
        if angle == 0.0 {
            return UvTransform {
                scale: [sx, sy],
                cross: [0.0, shear],
                offset: [tx, ty],
            };
        }

        // RenderWare applies scale, shear and translation before rotating
        // the resulting UV about (0.5, 0.5).
        let (sin, cos) = angle.sin_cos();
        UvTransform {
            scale: [cos * sx - sin * shear, cos * sy],
            cross: [-sin * sy, sin * sx + cos * shear],
            offset: [
                cos * (tx - 0.5) - sin * (ty - 0.5) + 0.5,
                sin * (tx - 0.5) + cos * (ty - 0.5) + 0.5,
            ],
        }
    }
}

#[cfg(feature = "swd5-runtime")]
fn decode_swd_primary_track(anim: &UvAnim) -> anyhow::Result<SwdUvTrack> {
    let records = anim
        .raw_keyframes
        .get(32..)
        .filter(|data| data.len() % 32 == 0 && data.len() / 32 == anim.num_frames as usize)
        .filter(|_| anim.type_id == 0x1c1 && anim.duration.is_finite() && anim.duration > 0.0)
        .ok_or_else(|| anyhow::anyhow!("unsupported SWD UV keyframe layout"))?;

    // The initial zero-time keys are in node order; later keys link to their
    // predecessor by index. Only the base material channel is driven here.
    let mut node = 0;
    let mut primary = Vec::new();
    let mut times = Vec::new();
    for (i, record) in records.chunks_exact(32).enumerate() {
        let time = f32::from_le_bytes(record[..4].try_into().unwrap());
        let on_primary = if time == 0.0 {
            let channel = anim
                .raw_keyframes
                .get(node * 4..node * 4 + 4)
                .filter(|_| node < 8)
                .ok_or_else(|| anyhow::anyhow!("too many SWD UV animation nodes"))?;
            node += 1;
            u32::from_le_bytes(channel.try_into().unwrap()) == 0
        } else {
            let previous = u32::from_le_bytes(record[28..32].try_into().unwrap()) as usize;
            *primary.get(previous).ok_or_else(|| {
                anyhow::anyhow!("invalid SWD UV predecessor {previous} at key {i}")
            })?
        };
        primary.push(on_primary);
        if on_primary {
            anyhow::ensure!(
                time.is_finite() && times.last().is_none_or(|(prev, _)| time > *prev),
                "expected increasing SWD base UV key times"
            );
            let param =
                |offset: usize| f32::from_le_bytes(record[offset..offset + 4].try_into().unwrap());
            let key = SwdUvKey {
                angle: param(4),
                scale: [param(8), param(12)],
                skew: param(16),
                offset: [param(20), param(24)],
            };
            anyhow::ensure!(
                [key.angle, key.skew]
                    .into_iter()
                    .chain(key.scale)
                    .chain(key.offset)
                    .all(f32::is_finite),
                "non-finite SWD UV transform"
            );
            times.push((time, key));
        }
    }
    anyhow::ensure!(
        times.len() >= 2 && times[0].0 == 0.0 && times.last().unwrap().0 == anim.duration,
        "SWD base UV track must span the animation duration"
    );
    let last = times.pop().unwrap().1;
    let first = times.remove(0).1;
    Ok(SwdUvTrack(MaterialUvAnim {
        keys: [first, last],
        period: anim.duration,
        interior_keys: times,
    }))
}

fn decode_pal4_track(anim: &UvAnim) -> anyhow::Result<MaterialUvAnim> {
    if anim.num_frames <= 2 {
        return decode_endpoint_track(anim);
    }

    // The field's single-channel 0x1C1 tracks stream a 32-byte header,
    // followed by 32-byte records starting with the authored time.
    let records = anim
        .raw_keyframes
        .get(32..)
        .filter(|data| data.len() % 32 == 0 && data.len() / 32 == anim.num_frames as usize)
        .filter(|_| anim.type_id == 0x1c1 && anim.duration.is_finite() && anim.duration >= 0.001)
        .ok_or_else(|| anyhow::anyhow!("unsupported PAL4 UV keyframe layout"))?;

    let mut keys = [UvKey::identity(); 2];
    let mut interior_keys = Vec::new();
    let mut previous_time = -1.0;
    for (i, record) in records.chunks_exact(32).enumerate() {
        let time = f32::from_le_bytes(record[..4].try_into().unwrap());
        anyhow::ensure!(
            time > previous_time && time <= anim.duration,
            "expected one strictly increasing UV key sequence"
        );
        previous_time = time;
        let key = parse_uv_frame(&record[4..]);
        anyhow::ensure!(
            key.scale.into_iter().chain(key.offset).all(f32::is_finite),
            "non-finite UV transform"
        );
        if i == 0 {
            anyhow::ensure!(time == 0.0, "first UV key does not start at zero");
            keys[0] = key;
        } else if i + 1 == anim.num_frames as usize {
            anyhow::ensure!(
                time == anim.duration,
                "last UV key does not end at duration"
            );
            keys[1] = key;
        } else {
            interior_keys.push((time, key));
        }
    }
    Ok(MaterialUvAnim {
        keys,
        period: anim.duration,
        interior_keys,
    })
}

/// Decode the two keyframes of a `UvAnim`'s 96-byte `raw_keyframes` blob.
///
/// **Heuristic** (no authoritative spec exists for this PAL4 variant):
///
/// * The keyframe block embeds the animation's `duration` a second time
///   as a 4-byte float that sits *between* keyframe 0 and keyframe 1.
///   Find the first occurrence of that duration value in the blob.
/// * Treat the 28 bytes immediately *after* it as keyframe 1 (7 × f32).
/// * Treat the 28 bytes immediately *before* it as keyframe 0 (7 × f32).
/// * Within each 7-float record, interpret the layout as
///   `[?, sx, sy, ?, tx, ty, ?]`. The three `?` slots are zero in every
///   bundled sample and are ignored.
/// * Clamp degenerate scales (`|s| < 1e-6`, which catches encoded `-0`)
///   to `1.0` so the keyframe doesn't collapse the surface.
///
/// Earlier revisions searched for a fixed `"VU\x05B"` byte pattern
/// (`0x42055556` ≈ 33.333 s) as if it were a magic separator. It is not
/// magic — it is simply the duration the PAL4 water overlays happen to
/// use. Other overlays — notably the ZJM start-menu cloud "trans" layer —
/// use a different duration (100 s), so that fixed pattern was never
/// found and those animations decoded to identity (i.e. stayed static).
/// We now always search by the animation's own `duration`.
///
/// Falls back to identity when the duration can't be located (or is an
/// unusable all-zero value) so non-water materials and unexpected blobs
/// stay benign.
fn decode_keyframes(anim: &UvAnim) -> [UvKey; 2] {
    let raw = &anim.raw_keyframes;
    let mut kf0 = UvKey::identity();
    let mut kf1 = UvKey::identity();

    // The separator is the animation's own duration, re-encoded as a
    // little-endian f32 between the two keyframes. Skip an all-zero
    // duration, which would match the leading zero padding and
    // mis-locate the split.
    let duration_bits = anim.duration.to_bits();
    if duration_bits == 0 {
        return [kf0, kf1];
    }
    let target = duration_bits.to_le_bytes();

    let mut found_at: Option<usize> = None;
    for i in 0..raw.len().saturating_sub(4) {
        if raw[i..i + 4] == target[..] {
            found_at = Some(i);
            break;
        }
    }

    if let Some(i) = found_at {
        if i + 4 + 28 <= raw.len() {
            kf1 = parse_uv_frame(&raw[i + 4..i + 4 + 28]);
        }
        // In RenderWare `RpUVAnimParamKeyFrameData` (0x1C1), a 32-byte
        // `nodeToUVChannel` header precedes `num_frames` 32-byte keyframes.
        // For multi-keyframe animations (`num_frames > 2`, common in PAL5),
        // KF 0 still starts at byte 32 (payload at `[36..64]`), whereas
        // `i - 28` would land on an intermediate keyframe.
        if anim.num_frames > 2 && raw.len() >= 64 {
            kf0 = parse_uv_frame(&raw[36..64]);
        } else if i >= 28 {
            kf0 = parse_uv_frame(&raw[i - 28..i]);
        }
    }

    [kf0, kf1]
}

fn parse_uv_frame(b: &[u8]) -> UvKey {
    debug_assert!(b.len() >= 28);
    let f = |off: usize| f32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]]);
    let mut sx = f(4);
    let mut sy = f(8);
    let tx = f(16);
    let ty = f(20);
    if sx.abs() < 1e-6 {
        sx = 1.0;
    }
    if sy.abs() < 1e-6 {
        sy = 1.0;
    }
    UvKey {
        scale: [sx, sy],
        offset: [tx, ty],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "swd5-runtime")]
    #[test]
    fn swd_uv_track_follows_base_key_links_past_secondary_keys() {
        let mut raw = vec![0u8; 32];
        raw[4] = 1;
        for (time, y, previous) in [
            (0.0f32, 0.0f32, u32::MAX),
            (0.0, 0.75, u32::MAX),
            (1.0, 0.25, 0),
            (2.0, 0.75, 1),
            (2.0, 0.0, 2),
        ] {
            for value in [time, 0.0, 1.0, 1.0, 0.0, 0.0, y] {
                raw.extend(value.to_le_bytes());
            }
            raw.extend(previous.to_le_bytes());
        }
        let mut anim = synth_anim_from_raw_with_duration(raw, 2.);
        anim.num_frames = 5;
        let track = decode_swd_primary_track(&anim).unwrap();
        assert_eq!(track.sample_transform(1.0).offset, [0.0, 0.25]);
        assert_eq!(track.sample_transform(1.5).offset, [0.0, 0.125]);
        assert_eq!(track.sample_transform(2.0).offset, [0.0, 0.0]);

        anim.raw_keyframes[32 + 4 * 32 + 28..][..4].copy_from_slice(&5u32.to_le_bytes());
        assert!(decode_swd_primary_track(&anim).is_err());
    }

    #[cfg(feature = "swd5-runtime")]
    #[test]
    fn swd_uv_track_wraps_angles_and_rotates_the_authored_affine_about_center() {
        use std::f32::consts::PI;

        let mut raw = vec![0u8; 32];
        for (time, angle, prev) in [(0.0f32, 0.75 * PI, u32::MAX), (2.0, -0.75 * PI, 0)] {
            for value in [time, angle, 2.0, 3.0, 0.5, 0.25, -0.25] {
                raw.extend(value.to_le_bytes());
            }
            raw.extend(prev.to_le_bytes());
        }
        let track = decode_swd_primary_track(&synth_anim_from_raw_with_duration(raw, 2.0)).unwrap();
        let sample_uv = |time| {
            let t = track.sample_transform(time);
            [
                0.25 * t.scale[0] + 0.75 * t.cross[0] + t.offset[0],
                0.75 * t.scale[1] + 0.25 * t.cross[1] + t.offset[1],
            ]
        };
        let q = std::f32::consts::FRAC_1_SQRT_2;
        for (time, expected) in [
            (0., [0.5 - 1.875 * q, 0.5 - 1.375 * q]),
            (1., [0.25, -1.125]),
        ] {
            for (actual, expected) in sample_uv(time).into_iter().zip(expected) {
                assert!(
                    (actual - expected).abs() < 1e-6,
                    "time {time}: {actual} vs {expected}"
                );
            }
        }
    }

    // The PAL4 water overlays encode a 33.333 s duration; its little-
    // endian f32 bytes happen to spell "VU\x05B". Earlier code mistook
    // that for a magic separator — it is just the duration.
    const WATER_DURATION_BITS: u32 = 0x4205_5556;

    fn synth_anim_from_raw(raw: Vec<u8>) -> UvAnim {
        synth_anim_from_raw_with_duration(raw, f32::from_bits(WATER_DURATION_BITS))
    }

    fn synth_anim_from_raw_with_duration(raw: Vec<u8>, duration: f32) -> UvAnim {
        UvAnim {
            version: 0x100,
            type_id: 0x1C1,
            num_frames: 2,
            flags: 0,
            duration,
            name: "test".to_string(),
            raw_keyframes: raw,
        }
    }

    #[test]
    fn decode_finds_keyframes_around_duration_separator() {
        // Build a 96-byte raw blob with the BJ_water.uva shape:
        // pad...frame0(7f + sentinel)...duration...frame1(7f + tail).
        let mut raw = vec![0u8; 96];
        // frame 0 at rk[36..63]: 7 floats [_, 0, 1, _, 0, 0, _] plus
        // sentinel at [60..63].
        let kf0_floats = [0.0f32, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0];
        for (i, v) in kf0_floats.iter().enumerate() {
            raw[36 + i * 4..36 + i * 4 + 4].copy_from_slice(&v.to_le_bytes());
        }
        // Duration separator at rk[64..67].
        raw[64..68].copy_from_slice(&WATER_DURATION_BITS.to_le_bytes());
        // frame 1 at rk[68..95]: [_, 1, 1, _, -1, 1, _].
        let kf1_floats = [0.0f32, 1.0, 1.0, 0.0, -1.0, 1.0, 0.0];
        for (i, v) in kf1_floats.iter().enumerate() {
            raw[68 + i * 4..68 + i * 4 + 4].copy_from_slice(&v.to_le_bytes());
        }

        let keys = decode_keyframes(&synth_anim_from_raw(raw));
        // kf0 has sx=0 → clamped to 1; sy=1; offset (0, 0).
        assert_eq!(keys[0].scale, [1.0, 1.0]);
        assert_eq!(keys[0].offset, [0.0, 0.0]);
        // kf1: sx=1, sy=1, tx=-1, ty=1.
        assert_eq!(keys[1].scale, [1.0, 1.0]);
        assert_eq!(keys[1].offset, [-1.0, 1.0]);
    }

    #[test]
    fn decode_returns_identity_when_no_duration() {
        let keys = decode_keyframes(&synth_anim_from_raw_with_duration(vec![0u8; 96], 0.0));
        assert_eq!(keys[0].scale, [1.0, 1.0]);
        assert_eq!(keys[1].scale, [1.0, 1.0]);
        assert_eq!(keys[0].offset, [0.0, 0.0]);
        assert_eq!(keys[1].offset, [0.0, 0.0]);
    }

    #[test]
    fn decode_finds_keyframes_by_nonwater_duration() {
        // ZJM_trans.uva shape: identical to the water layout but the
        // keyframe separator is the animation's actual duration (100 s),
        // not the 33.333 s the water overlays use. Regression test for
        // the ZJM start-menu cloud overlay that previously stayed static
        // because the old code only looked for the water duration bits.
        let duration = 100.0f32;
        let mut raw = vec![0u8; 96];
        // frame 0 at rk[36..63]: [_, 1, 1, _, 0, 0, _].
        let kf0_floats = [0.0f32, 1.0, 1.0, 0.0, 0.0, 0.0, 0.0];
        for (i, v) in kf0_floats.iter().enumerate() {
            raw[36 + i * 4..36 + i * 4 + 4].copy_from_slice(&v.to_le_bytes());
        }
        // Duration separator at rk[64..67].
        raw[64..68].copy_from_slice(&duration.to_le_bytes());
        // frame 1 at rk[68..95]: [_, 1, 1, _, -1, 0, _].
        let kf1_floats = [0.0f32, 1.0, 1.0, 0.0, -1.0, 0.0, 0.0];
        for (i, v) in kf1_floats.iter().enumerate() {
            raw[68 + i * 4..68 + i * 4 + 4].copy_from_slice(&v.to_le_bytes());
        }

        let keys = decode_keyframes(&synth_anim_from_raw_with_duration(raw, duration));
        assert_eq!(keys[0].scale, [1.0, 1.0]);
        assert_eq!(keys[0].offset, [0.0, 0.0]);
        assert_eq!(keys[1].scale, [1.0, 1.0]);
        // The cloud layer scrolls the U offset from 0 → -1 across the
        // period; this is what was missing while it rendered static.
        assert_eq!(keys[1].offset, [-1.0, 0.0]);
    }

    #[test]
    fn pal4_multikey_track_reaches_and_holds_the_authored_offset() {
        let period = 2000.0 / 30.0;
        let hold_start = 500.0 / 30.0;
        let mut raw = vec![0; 32];
        for (t, u) in [(0.0_f32, 0.0_f32), (hold_start, -1.0), (period, -1.0)] {
            for value in [t, 0.0, 1.0, 1.0, 0.0, u, 0.0, 0.0] {
                raw.extend(value.to_le_bytes());
            }
        }
        let mut anim = synth_anim_from_raw_with_duration(raw, period);
        anim.num_frames = 3;
        let track = decode_pal4_track(&anim).unwrap();
        let (scale, offset) = track.sample(hold_start / 2.0);
        assert_eq!(scale, [1.0, 1.0]);
        assert!((offset[0] + 0.5).abs() < 1e-6);
        assert_eq!(track.sample(period / 2.0).1, [-1.0, 0.0]);
        assert_eq!(track.sample(period).1, [0.0, 0.0]);

        anim.raw_keyframes[64..68].fill(0);
        assert!(decode_pal4_track(&anim).is_err());
    }

    #[cfg(feature = "pal4")]
    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn pal4_stock_multikey_tracks_keep_their_end_holds() {
        use std::{fs::File, io::Read, path::PathBuf};

        let world_dir =
            PathBuf::from(std::env::var("PAL4_ASSET_ROOT").unwrap()).join("gamedata/PALWorld");
        for (archive, path) in [
            ("m01", r"2\2_clipNA.uva"),
            ("m02", r"1\1_water.uva"),
            ("m02", r"3\3_sky.uva"),
            ("q03", r"Q03S\Q03S_sky.uva"),
        ] {
            let file = File::open(world_dir.join(format!("{archive}.cpk"))).unwrap();
            let mut archive = packfs::cpk::CpkArchive::load(Box::new(file)).unwrap();
            let mut data = Vec::new();
            archive
                .open_str(path)
                .unwrap()
                .read_to_end(&mut data)
                .unwrap();
            let dict = UvAnimDict::read_from_bytes(&data).unwrap();
            let anim = dict.animations.iter().find(|a| a.num_frames == 3).unwrap();
            let track = decode_pal4_track(anim).unwrap();
            let &[(hold_start, _)] = track.interior_keys.as_slice() else {
                panic!("{path}: expected one interior key");
            };
            assert!((track.sample(hold_start * 0.5).1[0] + 0.5).abs() < 1e-6);
            assert_eq!(
                track.sample((hold_start + anim.duration) * 0.5).1,
                [-1.0, 0.0]
            );
            assert_eq!(track.sample(anim.duration).1, [0.0, 0.0]);
        }
    }

    #[test]
    fn decode_reads_kf0_from_slot_0_for_multi_keyframe_pal5_uva() {
        // PAL5 multi-keyframe (num_frames = 4, 32-byte header + 4 × 32-byte
        // keyframes = 160 bytes), matching e.g. `ArmsP5/longu/FM.uva`:
        //   KF 0 (+32): t=0.0, scale=(1,1), off=(0,0)
        //   KF 1 (+64): t=0.0, scale=(1,-1), off=(0,1)  (second UV channel)
        //   KF 2 (+96): t=10.0, scale=(1,1), off=(4,0)
        //   KF 3 (+128): t=10.0, scale=(1,-1), off=(0,1)
        let duration = 10.0f32;
        let mut raw = vec![0u8; 32 + 4 * 32];
        let write_kf = |buf: &mut [u8], slot: usize, vals: [f32; 8]| {
            let base = 32 + slot * 32;
            for (i, v) in vals.iter().enumerate() {
                buf[base + i * 4..base + i * 4 + 4].copy_from_slice(&v.to_le_bytes());
            }
        };
        write_kf(&mut raw, 0, [0.0, 0.0, 1.0, 1.0, 0.0, 0.0, 0.0, 0.0]);
        write_kf(&mut raw, 1, [0.0, 0.0, 1.0, -1.0, 0.0, 0.0, 1.0, 0.0]);
        write_kf(&mut raw, 2, [duration, 0.0, 1.0, 1.0, 0.0, 4.0, 0.0, 0.0]);
        write_kf(&mut raw, 3, [duration, 0.0, 1.0, -1.0, 0.0, 0.0, 1.0, 0.0]);

        let mut anim = synth_anim_from_raw_with_duration(raw, duration);
        anim.num_frames = 4;
        let keys = decode_keyframes(&anim);
        assert_eq!(keys[0].scale, [1.0, 1.0]);
        assert_eq!(keys[0].offset, [0.0, 0.0]);
        assert_eq!(keys[1].scale, [1.0, 1.0]);
        assert_eq!(keys[1].offset, [4.0, 0.0]);
    }
}
