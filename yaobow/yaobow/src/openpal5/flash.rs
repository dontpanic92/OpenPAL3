//! Generic PAL5 / PAL5Q 2D Flash (`/Config/Data/flash.ini` + `/flash/*.fls`)
//! track parser, keyframe sampler, and dissolve-mask helper.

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

pub fn parse_tracks(text: &str, effect_id: u32) -> anyhow::Result<Vec<FlashTrack>> {
    parse_tracks_with_bounds(text, effect_id, false)
}

pub fn parse_tracks_with_bounds(
    text: &str,
    effect_id: u32,
    rotated_bounds: bool,
) -> anyhow::Result<Vec<FlashTrack>> {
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
            parse_header(
                header,
                lines[index + 1..index + 5].try_into()?,
                rotated_bounds,
            )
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
    rotated_bounds: bool,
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
    if rotated_bounds && rotation != 0. {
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
        let tracks = parse_tracks_with_bounds(text, 279, true).unwrap();
        let frame = tracks[0].frames[0];
        assert!(((frame.x1 - frame.x0) * 0.8 - 934.2).abs() < 0.1);
        assert!(((frame.y1 - frame.y0) * 0.8 - 319.5).abs() < 0.1);
        assert!(((frame.x0 + frame.x1) * 0.5 - 28.8).abs() < 0.001);
        assert!(((frame.y0 + frame.y1) * 0.5 - 7.5).abs() < 0.001);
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
