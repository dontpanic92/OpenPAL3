use common::store_ext::StoreExt2;
use mini_fs::MiniFs;

pub const SCENE_REVEAL_SEC: f32 = 14.1;
const FRAME_INTERVAL_SEC: f32 = 0.030;
const TITLE_EFFECTS: &[u32] = &[20, 21, 22, 23, 27, 28, 29, 30, 31, 32];

// Relative title-event times observed in the original, rounded to its update ticks.
const INTRO_EVENTS: &[(f32, u32)] = &[
    (0.0, 27),
    (0.0, 20),
    (1.9, 21),
    (4.5, 22),
    (8.9, 23),
    (12.3, 30),
    (12.8, 28),
    (SCENE_REVEAL_SEC, 29),
    (SCENE_REVEAL_SEC, 31),
    (SCENE_REVEAL_SEC, 32),
    (14.25, 28),
];

#[derive(Debug, Clone, Copy)]
pub struct FlashFrame {
    pub frame: f32,
    pub alpha: f32,
    pub red: f32,
    pub green: f32,
    pub blue: f32,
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
    pub frames: Vec<FlashFrame>,
}

#[derive(Debug, Clone)]
pub struct FlashTimeline {
    pub tracks: Vec<FlashTrack>,
}

impl FlashTimeline {
    pub fn load(vfs: &MiniFs) -> anyhow::Result<Self> {
        let ini = vfs.read_to_end("/Config/Data/flash.ini")?;
        let text = String::from_utf8_lossy(&ini);
        let mut tracks = Vec::new();
        for &id in TITLE_EFFECTS {
            let Some(file) = flash_file_for_id(&text, id) else {
                continue;
            };
            let bytes = vfs.read_to_end(format!("/flash/{file}"))?;
            tracks.extend(parse_tracks(&String::from_utf8_lossy(&bytes), id)?);
        }
        Ok(Self { tracks })
    }

    pub fn sample(&self, elapsed_sec: f32) -> Vec<(u32, FlashFrame)> {
        INTRO_EVENTS
            .iter()
            .filter(|&&(start, _)| {
                elapsed_sec >= start
                    && (start >= SCENE_REVEAL_SEC || elapsed_sec < SCENE_REVEAL_SEC)
            })
            .flat_map(|&(start, effect_id)| {
                let frame = ((elapsed_sec - start) / FRAME_INTERVAL_SEC).round();
                self.tracks
                    .iter()
                    .filter(move |track| track.effect_id == effect_id)
                    .filter_map(move |track| {
                        sample_track(track, frame).map(|sample| (track.sprite_id, sample))
                    })
            })
            .filter(|(_, frame)| frame.alpha > 0.0)
            .collect()
    }

    pub fn sample_final_logo(&self) -> Vec<(u32, FlashFrame)> {
        self.tracks
            .iter()
            .filter(|track| track.effect_id == 31)
            .filter_map(|track| track.frames.last().map(|frame| (track.sprite_id, *frame)))
            .collect()
    }
}

fn flash_file_for_id(ini: &str, requested: u32) -> Option<&str> {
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

fn parse_tracks(text: &str, effect_id: u32) -> anyhow::Result<Vec<FlashTrack>> {
    let mut tracks: Vec<FlashTrack> = Vec::new();
    let lines: Vec<_> = text.lines().collect();
    let mut index = 0;
    while index + 4 < lines.len() {
        let header = lines[index].trim();
        if !header.contains('$') {
            index += 1;
            continue;
        }
        let Some((sprite_id, frame)) =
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

fn parse_header(header: &str, bounds: [&str; 4]) -> Option<(u32, FlashFrame)> {
    let (prefix, values) = header.rsplit_once('$')?;
    let semicolon: Vec<_> = values.split(';').collect();
    if semicolon.len() < 10 {
        return None;
    }
    let nested_id: u32 = semicolon[0].parse().ok()?;
    let sprite_id = if nested_id == 0 {
        prefix.rsplit('$').next()?.parse().ok()?
    } else {
        nested_id
    };
    let frame = semicolon[4].parse().ok()?;
    let opacity: f32 = semicolon[5].parse().ok()?;
    let rotation: f32 = semicolon[6].parse().ok()?;
    let color = semicolon[9..].join(";");
    let red = find_named_float(&color, "redMultiplier").unwrap_or(1.0);
    let green = find_named_float(&color, "greenMultiplier").unwrap_or(1.0);
    let blue = find_named_float(&color, "blueMultiplier").unwrap_or(1.0);
    let y_a: f32 = bounds[0].trim().parse().ok()?;
    let y_b: f32 = bounds[1].trim().parse().ok()?;
    let x_a: f32 = bounds[2].trim().parse().ok()?;
    let x_b: f32 = bounds[3].trim().parse().ok()?;
    Some((
        sprite_id,
        FlashFrame {
            frame,
            alpha: (opacity / 100.0).clamp(0.0, 1.0),
            red,
            green,
            blue,
            x0: x_a.min(x_b),
            y0: y_a.min(y_b),
            x1: x_a.max(x_b),
            y1: y_a.max(y_b),
            rotation: rotation.to_radians(),
        },
    ))
}

fn find_named_float(text: &str, name: &str) -> Option<f32> {
    text.split_once(name)?
        .1
        .trim_start()
        .strip_prefix('=')?
        .split(|ch: char| !matches!(ch, '-' | '.' | '0'..='9'))
        .next()?
        .parse()
        .ok()
}

fn sample_track(track: &FlashTrack, frame: f32) -> Option<FlashFrame> {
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
                red: left.red + (right.red - left.red) * t,
                green: left.green + (right.green - left.green) * t,
                blue: left.blue + (right.blue - left.blue) * t,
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
    fn parses_nested_sprite_references_without_squaring_opacity() {
        let text = "logo$10441$4$10442;1024;512;-16383;11;30;0;100;100;(alphaMultiplier=0.3)\n130\n-382\n503.95\n-520.05\n";
        let tracks = parse_tracks(text, 20).unwrap();
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].sprite_id, 10442);
        assert!((tracks[0].frames[0].alpha - 0.3).abs() < 1e-6);
    }

    #[test]
    fn title_events_use_native_clock_and_clear_intro_layers_at_reveal() {
        let frames = vec![
            FlashFrame {
                frame: 1.0,
                alpha: 1.0,
                red: 1.0,
                green: 1.0,
                blue: 1.0,
                x0: 0.0,
                y0: 0.0,
                x1: 1.0,
                y1: 1.0,
                rotation: 0.0,
            },
            FlashFrame {
                frame: 101.0,
                alpha: 1.0,
                red: 1.0,
                green: 1.0,
                blue: 1.0,
                x0: 100.0,
                y0: 0.0,
                x1: 101.0,
                y1: 1.0,
                rotation: 0.0,
            },
        ];
        let timeline = FlashTimeline {
            tracks: [20, 21, 27, 31]
                .map(|id| FlashTrack {
                    effect_id: id,
                    sprite_id: id,
                    frames: frames.clone(),
                })
                .to_vec(),
        };
        let sample = timeline.sample(0.9);
        assert!(!sample.iter().any(|(id, _)| *id == 21));
        assert!((sample.iter().find(|(id, _)| *id == 20).unwrap().1.x0 - 29.0).abs() < 1e-5);
        let settled = timeline.sample(SCENE_REVEAL_SEC + 10.0);
        assert_eq!(settled.len(), 1);
        assert_eq!(settled[0].0, 31);
    }

    #[test]
    #[ignore = "requires PAL5_ASSET_PATH to point at a local PAL5 installation"]
    fn parses_installed_title_flash_timeline() {
        let root = std::env::var("PAL5_ASSET_PATH").expect("PAL5_ASSET_PATH");
        let vfs = MiniFs::new(false).mount("/", mini_fs::LocalFs::new(root));
        let timeline = FlashTimeline::load(&vfs).unwrap();
        assert!(
            timeline
                .tracks
                .iter()
                .any(|track| track.effect_id == 20 && track.sprite_id == 10442)
        );
        assert!(
            !timeline
                .tracks
                .iter()
                .any(|track| matches!(track.effect_id, 24..=26))
        );
        assert!(
            timeline
                .tracks
                .iter()
                .any(|track| track.effect_id == 31 && track.sprite_id == 10475)
        );
    }
}
