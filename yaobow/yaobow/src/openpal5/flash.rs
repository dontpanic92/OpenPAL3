//! Generic PAL5 / PAL5Q 2D Flash (`/Config/Data/flash.ini` + `/flash/*.fls`)
//! track parser, keyframe sampler, and dissolve runtime.

use common::store_ext::StoreExt2;
use mini_fs::MiniFs;

pub const FRAME_INTERVAL_SEC: f32 = 0.030;
pub const DISSOLVE_LEVELS: usize = 16;

#[derive(Debug, Clone, Copy)]
pub struct FlashFrame {
    pub frame: f32,
    pub alpha: f32,
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
    pub rotation: f32,
}

#[derive(Debug, Clone)]
pub struct FlashTrack {
    pub effect_id: u32,
    pub sprite_id: u32,
    pub mask_id: Option<u32>,
    pub additive: bool,
    pub cutout: bool,
    pub dissolve_rate: f32,
    pub layer: i32,
    pub frames: Vec<FlashFrame>,
}

pub fn masked_alpha(source: u8, mask: u8, level: usize) -> u8 {
    let threshold = level as f32 / (DISSOLVE_LEVELS - 1) as f32;
    ((3.0 * (source as f32 / 255.0 - threshold)).clamp(0.0, 1.0) * mask as f32).round() as u8
}

pub fn flash_file_for_id(ini: &str, requested: u32) -> Option<&str> {
    let section = format!("[{requested}]");
    let mut lines = ini.lines();
    while let Some(line) = lines.next() {
        if line.trim() == section {
            for candidate in lines.by_ref() {
                let candidate = candidate.trim();
                if candidate.starts_with('[') {
                    break;
                }
                if let Some(file) = candidate.strip_prefix("FLA=") {
                    return Some(file);
                }
            }
            return None;
        }
    }
    None
}

pub fn load_tracks(vfs: &MiniFs, ini: &str, effect_id: u32) -> anyhow::Result<Vec<FlashTrack>> {
    let file = flash_file_for_id(ini, effect_id)
        .ok_or_else(|| anyhow::anyhow!("flash {effect_id} is not registered"))?;
    let bytes = vfs.read_to_end(format!("/flash/{file}"))?;
    let tracks = parse_tracks(&String::from_utf8_lossy(&bytes), effect_id)?;
    anyhow::ensure!(!tracks.is_empty(), "flash {effect_id} has no tracks");
    Ok(tracks)
}

pub fn parse_tracks(text: &str, effect_id: u32) -> anyhow::Result<Vec<FlashTrack>> {
    let mut tracks: Vec<FlashTrack> = Vec::new();
    let lines: Vec<_> = text.lines().collect();
    let mut index = 0;
    while index + 4 < lines.len() {
        let header = lines[index].trim();
        if !header.contains('$') {
            index += 1;
            continue;
        }
        let Some((sprite_id, mask_id, additive, cutout, dissolve_rate, layer, frame)) =
            parse_header(header, lines[index + 1..index + 5].try_into()?)
        else {
            index += 1;
            continue;
        };
        if let Some(track) = tracks.iter_mut().find(|track| track.sprite_id == sprite_id) {
            track.frames.push(frame);
        } else {
            tracks.push(FlashTrack {
                effect_id,
                sprite_id,
                mask_id,
                additive,
                cutout,
                dissolve_rate,
                layer,
                frames: vec![frame],
            });
        }
        index += 5;
    }
    for track in &mut tracks {
        track.frames.sort_by(|a, b| a.frame.total_cmp(&b.frame));
    }
    Ok(tracks)
}

fn parse_header(
    header: &str,
    bounds: [&str; 4],
) -> Option<(u32, Option<u32>, bool, bool, f32, i32, FlashFrame)> {
    let (prefix, values) = header.rsplit_once('$')?;
    let semicolon: Vec<_> = values.split(';').collect();
    if semicolon.len() < 10 {
        return None;
    }
    let (sprite_id, mask_id, additive) = match semicolon[0] {
        "0" | "1" | "3" => (
            prefix.rsplit('$').next()?.parse().ok()?,
            None,
            semicolon[0] == "1",
        ),
        mask => {
            let (primary, mode) = prefix.rsplit_once('$')?;
            if mode != "4" {
                return None;
            }
            (
                primary.rsplit('$').next()?.parse().ok()?,
                Some(mask.parse().ok()?),
                false,
            )
        }
    };
    let frame = semicolon[4].parse().ok()?;
    let opacity: f32 = semicolon[5].parse().ok()?;
    let rotation: f32 = semicolon[6].parse().ok()?;
    let y_a: f32 = bounds[0].trim().parse().ok()?;
    let y_b: f32 = bounds[1].trim().parse().ok()?;
    let x_a: f32 = bounds[2].trim().parse().ok()?;
    let x_b: f32 = bounds[3].trim().parse().ok()?;
    let (mut x0, mut x1) = (x_a.min(x_b), x_a.max(x_b));
    let (mut y0, mut y1) = (y_a.min(y_b), y_a.max(y_b));
    if rotation != 0. {
        // Flash exports the rotated AABB; the renderer needs the unrotated quad.
        let half_width =
            semicolon[1].parse::<f32>().ok()? * semicolon[7].parse::<f32>().ok()?.abs() / 200.;
        let half_height =
            semicolon[2].parse::<f32>().ok()? * semicolon[8].parse::<f32>().ok()?.abs() / 200.;
        let (cx, cy) = ((x0 + x1) * 0.5, (y0 + y1) * 0.5);
        (x0, x1) = (cx - half_width, cx + half_width);
        (y0, y1) = (cy - half_height, cy + half_height);
    }
    let dissolve_rate = semicolon[9]
        .split(['(', ',', ')'])
        .find_map(|part| part.trim().strip_prefix("redOffset="))
        .and_then(|offset| offset.parse::<i32>().ok())
        .map_or(0.0, |offset| offset as f32 / 255.0);
    Some((
        sprite_id,
        mask_id,
        additive,
        semicolon[0] == "3",
        dissolve_rate,
        semicolon[3].parse().ok()?,
        FlashFrame {
            frame,
            alpha: (opacity / 100.0).clamp(0.0, 1.0),
            x0,
            y0,
            x1,
            y1,
            rotation: rotation.to_radians(),
        },
    ))
}

pub fn sample_track(track: &FlashTrack, frame: f32) -> Option<FlashFrame> {
    let first = track.frames.first()?;
    if frame <= first.frame {
        return Some(*first);
    }
    for pair in track.frames.windows(2) {
        let left = pair[0];
        let right = pair[1];
        if frame < right.frame {
            if right.frame > 1_000_000.0 {
                return Some(FlashFrame { frame, ..left });
            }
            let t = (frame - left.frame) / (right.frame - left.frame);
            return Some(FlashFrame {
                frame,
                alpha: left.alpha + (right.alpha - left.alpha) * t,
                x0: left.x0 + (right.x0 - left.x0) * t,
                y0: left.y0 + (right.y0 - left.y0) * t,
                x1: left.x1 + (right.x1 - left.x1) * t,
                y1: left.y1 + (right.y1 - left.y1) * t,
                rotation: left.rotation + (right.rotation - left.rotation) * t,
            });
        }
    }
    let last = track.frames.last()?;
    Some(FlashFrame { frame, ..*last })
}

#[derive(Default)]
pub struct FlashDissolves {
    phase: usize,
    cues: Vec<Option<DissolveCue>>,
}

struct DissolveCue {
    age_ms: u32,
    thresholds: Vec<f32>,
    active: bool,
}

pub(super) fn advance_dissolve_age(age_ms: &mut u32, delta_sec: f32) {
    *age_ms = (*age_ms as f32 + delta_sec.max(0.) * 1000.) as u32;
}

pub(super) fn advance_dissolve_threshold(threshold: f32, age_ms: u32, rate: f32) -> f32 {
    (threshold - (age_ms as f32 * 0.0001) * rate).max(0.)
}

impl FlashDissolves {
    pub fn advance_cues(
        &mut self,
        phase: usize,
        events: &[(f32, u32)],
        tracks: &[FlashTrack],
        time: f32,
        delta_sec: f32,
    ) {
        if self.phase != phase {
            self.cues.clear();
            self.phase = phase;
        }
        self.cues.resize_with(events.len(), || None);
        for (&(start, id), cue) in events.iter().zip(&mut self.cues) {
            if time < start {
                continue;
            }
            if let Some(cue) = cue {
                if !cue.active {
                    continue;
                }
                // Retail advances the integer clip age before subtracting it
                // from each live threshold, even if the frame delta is zero.
                advance_dissolve_age(&mut cue.age_ms, delta_sec);
                cue.active = false;
                for (threshold, track) in cue.thresholds.iter_mut().zip(effect_tracks(tracks, id)) {
                    if (track.cutout || track.mask_id.is_some()) && track.dissolve_rate > 0. {
                        *threshold =
                            advance_dissolve_threshold(*threshold, cue.age_ms, track.dissolve_rate);
                        cue.active |= *threshold > 0.;
                    }
                }
            } else {
                *cue = Some(DissolveCue {
                    age_ms: 0,
                    thresholds: effect_tracks(tracks, id).map(|_| 1.).collect(),
                    active: effect_tracks(tracks, id).any(|track| {
                        (track.cutout || track.mask_id.is_some()) && track.dissolve_rate > 0.
                    }),
                });
            }
        }
    }

    pub fn sample_cues<'a>(
        &self,
        phase: usize,
        events: &[(f32, u32)],
        tracks: &'a [FlashTrack],
        time: f32,
    ) -> Vec<(&'a FlashTrack, FlashFrame, f32)> {
        let mut layers = Vec::new();
        for (index, &(start, id)) in events.iter().enumerate() {
            if time < start {
                continue;
            }
            let age = time - start;
            let frame = (age / FRAME_INTERVAL_SEC).round() + 1.0;
            let first = layers.len();
            for (track_index, track) in effect_tracks(tracks, id).enumerate() {
                if track.frames.last().is_some_and(|last| frame <= last.frame)
                    && let Some(sample) = sample_track(track, frame)
                    && sample.alpha > 0.0
                {
                    layers.push((
                        track,
                        sample,
                        self.cues
                            .get(index)
                            .filter(|_| self.phase == phase)
                            .and_then(Option::as_ref)
                            .map_or(1., |cue| cue.thresholds[track_index]),
                    ));
                }
            }
            // Layer numbers are local to a flash, not comparable across cues.
            layers[first..].sort_by_key(|(track, _, _)| track.layer);
        }
        layers
    }
}

fn effect_tracks(tracks: &[FlashTrack], id: u32) -> impl Iterator<Item = &FlashTrack> {
    tracks
        .iter()
        .rev()
        .filter(move |track| track.effect_id == id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_interpolates_flash_track() {
        let text = "test$10$0;64;64;-1;1;0;0;100;100;(redMultiplier=1, greenMultiplier=1, blueMultiplier=1, alphaMultiplier=0)\n0\n-64\n0\n64\n\
test$10$0;64;64;-1;31;100;90;100;100;(redMultiplier=1, greenMultiplier=1, blueMultiplier=1, alphaMultiplier=1)\n30\n-30\n32\n-32\n";
        let tracks = parse_tracks(text, 31).unwrap();
        let sample = sample_track(&tracks[0], 16.0).unwrap();
        assert_eq!(tracks[0].sprite_id, 10);
        assert_eq!(sample.alpha, 0.5);
        assert_eq!(sample.rotation.to_degrees().round(), 45.0);
        assert_eq!(sample.x0, -16.0);
    }

    #[test]
    fn prequel_shine_uses_the_quad_before_rotation() {
        let text = "shine$10783$0;1024;256;-16381;2;100;-26.30287;114.03807;156.00845;(redOffset=0)\n445.25\n-430.25\n640.7\n-583.1\n";
        let tracks = parse_tracks(text, 279).unwrap();
        let frame = tracks[0].frames[0];
        assert!(((frame.x1 - frame.x0) * 0.8 - 934.2).abs() < 0.1);
        assert!(((frame.y1 - frame.y0) * 0.8 - 319.5).abs() < 0.1);
        assert!(((frame.x0 + frame.x1) * 0.5 - 28.8).abs() < 0.001);
        assert!(((frame.y0 + frame.y1) * 0.5 - 7.5).abs() < 0.001);
    }

    #[test]
    fn dissolve_preserves_secondary_alpha_and_removes_pixels_below_threshold() {
        assert_eq!(masked_alpha(255, 96, 0), 96);
        assert_eq!(masked_alpha(80, 255, 8), 0);
        assert_eq!(masked_alpha(85, 180, 0), 180);
        assert_eq!(masked_alpha(255, 255, DISSOLVE_LEVELS - 1), 0);
    }

    #[test]
    fn parses_nested_sprite_references_without_squaring_opacity() {
        let text = "logo$10441$4$10442;1024;512;-16383;11;30;0;100;100;(alphaMultiplier=0.3, redOffset=7)\n130\n-382\n503.95\n-520.05\n";
        let tracks = parse_tracks(text, 20).unwrap();
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].sprite_id, 10441);
        assert_eq!(tracks[0].mask_id, Some(10442));
        assert_eq!(tracks[0].dissolve_rate, 7.0 / 255.0);
        assert!((tracks[0].frames[0].alpha - 0.3).abs() < 1e-6);
    }

    #[test]
    fn parses_unmasked_scene_name_sprite_mode() {
        let text =
            "name$35$3;64;32;-1;1;80;0;100;100;(redOffset=30, greenOffset=0)\n28\n-4\n31\n-33\n";
        let tracks = parse_tracks(text, 100).unwrap();
        let track = &tracks[0];
        assert_eq!(
            (track.sprite_id, track.mask_id, track.additive),
            (35, None, false)
        );
        assert!(track.cutout);
        assert_eq!(track.dissolve_rate, 30.0 / 255.0);
        assert_eq!(sample_track(track, 1.0).unwrap().alpha, 0.8);
    }
}
