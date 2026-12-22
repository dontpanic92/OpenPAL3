use std::cell::Cell;

use common::store_ext::StoreExt2;
use fileformats::pal5::special_effect::{TitleComposite, indexed_title_composite};
use mini_fs::MiniFs;
use shared::GameType;

pub const FRAME_INTERVAL_SEC: f32 = 0.030;
const STARTUP_EFFECT: u32 = 37;
// Includes the black hold after the final card fades at frame 616.
const STARTUP_HANDOFF_SEC: f32 = 20.6;
const PREQUEL_STARTUP_COMPOSITE: u32 = 976;
pub(super) const TITLE_OPENING: u32 = 943;
pub(super) const TITLE_MAIN: u32 = 944;
const PAL5_BUTTON_FLASH: u32 = 25;
pub const DISSOLVE_LEVELS: usize = 16;

pub(super) fn title_composite(table: &[u8], id: u32) -> anyhow::Result<TitleComposite> {
    indexed_title_composite(table, id)
        .ok_or_else(|| anyhow::anyhow!("invalid title composite {id}"))
}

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
    dissolve_rate: f32,
    pub layer: i32,
    pub frames: Vec<FlashFrame>,
}

#[derive(Debug, Clone)]
pub struct FlashTimeline {
    pub tracks: Vec<FlashTrack>,
    effects: TitleEffects,
    prequel: bool,
}

#[derive(Debug, Clone)]
struct TitleEffects {
    reveal: f32,
    opening: Vec<(f32, u32)>,
    main: Vec<(f32, u32)>,
    button_open: f32,
}

#[derive(Default)]
pub(super) struct PrequelDissolves {
    harbor: bool,
    cues: Vec<Option<DissolveCue>>,
}

struct DissolveCue {
    age_ms: u32,
    thresholds: Vec<f32>,
    active: bool,
}

#[derive(Clone, Copy, Default)]
pub(super) struct PrequelButtonFade(u8);

impl PrequelButtonFade {
    const LIMIT: u8 = 254;

    pub(super) fn advance(self, delta_sec: f32) -> Self {
        let increment = (delta_sec * f32::from(Self::LIMIT)).max(1.0) as u8;
        Self(self.0.saturating_add(increment).min(Self::LIMIT))
    }

    pub(super) fn alpha(self) -> f32 {
        f32::from(self.0) / 255.0
    }
}

pub struct StartupSplash {
    pub tracks: Vec<FlashTrack>,
    elapsed: Cell<Option<f32>>,
    handoff_sec: f32,
    frame_interval: f32,
    skippable: bool,
}

impl StartupSplash {
    pub fn load(vfs: &MiniFs, game: GameType) -> anyhow::Result<Self> {
        let ini = vfs.read_to_end("/Config/Data/flash.ini")?;
        let file = flash_file_for_id(&String::from_utf8_lossy(&ini), STARTUP_EFFECT)
            .map(str::to_owned)
            .ok_or_else(|| anyhow::anyhow!("startup effect {STARTUP_EFFECT} missing"))?;
        let bytes = vfs.read_to_end(format!("/flash/{file}"))?;
        let tracks = parse_tracks(&String::from_utf8_lossy(&bytes), STARTUP_EFFECT)?;
        anyhow::ensure!(!tracks.is_empty(), "startup effect has no drawable tracks");
        let prequel = game == GameType::PAL5Q;
        let handoff_sec = if prequel {
            let table = vfs.read_to_end("/Config/SETable.tb")?;
            // v114's native reader skips a four-byte word before effect payloads.
            fileformats::pal5::special_effect::indexed_record(&table, PREQUEL_STARTUP_COMPOSITE)
                .filter(|record| record.get(4..8) == Some(&7u32.to_le_bytes()))
                .and_then(|record| Some(f32::from_le_bytes(record.get(8..12)?.try_into().ok()?)))
                .filter(|duration| duration.is_finite() && *duration > 0.0)
                .ok_or_else(|| anyhow::anyhow!("invalid Prequel startup composite duration"))?
        } else {
            STARTUP_HANDOFF_SEC
        };
        Ok(Self {
            tracks,
            elapsed: Cell::new(None),
            handoff_sec,
            frame_interval: if prequel {
                1.0 / 30.0
            } else {
                FRAME_INTERVAL_SEC
            },
            skippable: !prequel,
        })
    }

    pub fn advance(&self, delta_sec: f32, skip: bool) -> Option<f32> {
        let elapsed = self
            .elapsed
            .get()
            .map_or(0.0, |time| time + delta_sec.max(0.0));
        self.elapsed.set(Some(elapsed));
        (!(self.skippable && skip) && elapsed < self.handoff_sec).then_some(elapsed)
    }

    pub fn sample(&self, elapsed: f32) -> impl Iterator<Item = (&FlashTrack, FlashFrame, usize)> {
        let frame = (elapsed / self.frame_interval).round() + 1.0;
        self.tracks.iter().rev().filter_map(move |track| {
            let sample = sample_track(track, frame)?;
            (sample.alpha > 0.0).then_some((track, sample, 0))
        })
    }
}

impl FlashTimeline {
    pub fn load(vfs: &MiniFs, game: GameType) -> anyhow::Result<Self> {
        Self::load_with_entry(vfs, game, false)
    }

    pub fn load_harbor_return(vfs: &MiniFs) -> anyhow::Result<Self> {
        Self::load_with_entry(vfs, GameType::PAL5Q, true)
    }

    fn load_with_entry(vfs: &MiniFs, game: GameType, harbor_return: bool) -> anyhow::Result<Self> {
        let ini = vfs.read_to_end("/Config/Data/flash.ini")?;
        let text = String::from_utf8_lossy(&ini);
        let mut tracks = Vec::new();
        let prequel = game == GameType::PAL5Q;
        let table = vfs.read_to_end("/Config/SETable.tb")?;
        let (reveal, opening) = if harbor_return {
            (0.0, Vec::new())
        } else {
            let effect = title_composite(&table, TITLE_OPENING)?;
            (effect.duration, effect.flashes)
        };
        let main = title_composite(&table, TITLE_MAIN)?;
        let effects = TitleEffects {
            reveal,
            opening,
            main: main.flashes,
            button_open: main.button_open.ok_or_else(|| {
                anyhow::anyhow!("title composite {TITLE_MAIN} has no title-open cue")
            })?,
        };
        let mut ids: Vec<_> = effects
            .opening
            .iter()
            .chain(&effects.main)
            .map(|&(_, id)| id)
            .collect();
        if !prequel {
            ids.push(PAL5_BUTTON_FLASH);
        }
        ids.sort_unstable();
        ids.dedup();
        for id in ids {
            let file = flash_file_for_id(&text, id)
                .ok_or_else(|| anyhow::anyhow!("title flash {id} is not registered"))?;
            let bytes = vfs.read_to_end(format!("/flash/{file}"))?;
            let effect = parse_tracks_with_bounds(&String::from_utf8_lossy(&bytes), id, prequel)?;
            anyhow::ensure!(!effect.is_empty(), "title flash {id} has no tracks");
            tracks.extend(effect);
        }
        anyhow::ensure!(!tracks.is_empty(), "title effects have no drawable tracks");
        Ok(Self {
            tracks,
            effects,
            prequel,
        })
    }

    pub fn scene_reveal(&self) -> f32 {
        self.effects.reveal
    }

    pub fn is_prequel(&self) -> bool {
        self.prequel
    }

    pub fn menu_ready(&self) -> f32 {
        self.effects.reveal + self.effects.button_open
    }

    fn prequel_cues(&self, elapsed: f32) -> Option<(bool, &[(f32, u32)], f32)> {
        self.prequel.then(|| self.cues(elapsed))
    }

    fn cues(&self, elapsed: f32) -> (bool, &[(f32, u32)], f32) {
        if elapsed < self.effects.reveal {
            (false, &self.effects.opening, elapsed)
        } else {
            (true, &self.effects.main, elapsed - self.effects.reveal)
        }
    }

    fn effect_tracks(&self, id: u32) -> impl Iterator<Item = &FlashTrack> {
        self.tracks
            .iter()
            .rev()
            .filter(move |track| track.effect_id == id)
    }

    pub(super) fn advance_prequel_dissolves(
        &self,
        state: &mut PrequelDissolves,
        elapsed: f32,
        delta_sec: f32,
    ) {
        let Some((harbor, events, time)) = self.prequel_cues(elapsed) else {
            return;
        };
        if state.harbor != harbor {
            state.cues.clear();
            state.harbor = harbor;
        }
        state.cues.resize_with(events.len(), || None);
        for (&(start, id), cue) in events.iter().zip(&mut state.cues) {
            if time < start {
                continue;
            }
            if let Some(cue) = cue {
                if !cue.active {
                    continue;
                }
                // Retail advances the integer clip age before subtracting it
                // from each live threshold, even if the frame delta is zero.
                cue.age_ms = (cue.age_ms as f32 + delta_sec.max(0.) * 1000.) as u32;
                let step = cue.age_ms as f32 * 0.0001;
                cue.active = false;
                for (threshold, track) in cue.thresholds.iter_mut().zip(self.effect_tracks(id)) {
                    if (track.cutout || track.mask_id.is_some()) && track.dissolve_rate > 0. {
                        *threshold = (*threshold - step * track.dissolve_rate).max(0.);
                        cue.active |= *threshold > 0.;
                    }
                }
            } else {
                *cue = Some(DissolveCue {
                    age_ms: 0,
                    thresholds: self.effect_tracks(id).map(|_| 1.).collect(),
                    active: self.effect_tracks(id).any(|track| {
                        (track.cutout || track.mask_id.is_some()) && track.dissolve_rate > 0.
                    }),
                });
            }
        }
    }

    pub(super) fn sample_prequel(
        &self,
        elapsed: f32,
        state: &PrequelDissolves,
    ) -> Vec<(&FlashTrack, FlashFrame, f32)> {
        let Some((harbor, events, time)) = self.prequel_cues(elapsed) else {
            return Vec::new();
        };
        let mut layers = Vec::new();
        for (index, &(start, id)) in events.iter().enumerate() {
            if time < start {
                continue;
            }
            let age = time - start;
            let frame = (age / FRAME_INTERVAL_SEC).round() + 1.0;
            let first = layers.len();
            for (track_index, track) in self.effect_tracks(id).enumerate() {
                if track.frames.last().is_some_and(|last| frame <= last.frame)
                    && let Some(sample) = sample_track(track, frame)
                    && sample.alpha > 0.0
                {
                    layers.push((
                        track,
                        sample,
                        state
                            .cues
                            .get(index)
                            .filter(|_| state.harbor == harbor)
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

    pub fn sample(
        &self,
        elapsed_sec: f32,
    ) -> impl Iterator<Item = (&FlashTrack, FlashFrame, usize)> {
        let (_, cues, phase_elapsed) = self.cues(elapsed_sec);
        cues.iter()
            .filter(move |&&(start, _)| phase_elapsed >= start)
            .flat_map(move |&(start, effect_id)| {
                let age = phase_elapsed - start;
                let frame = (age / FRAME_INTERVAL_SEC).round();
                self.effect_tracks(effect_id).filter_map(move |track| {
                    sample_track(track, frame)
                        .map(|sample| (track, sample, dissolve_level(effect_id, age)))
                })
            })
            .filter(|(_, frame, _)| frame.alpha > 0.0)
    }

    pub fn button_reveal(&self, index: usize, has_dlc: bool, elapsed: f32) -> (f32, f32) {
        // The shipped six-button reveal has separate plate and glyph tracks.
        // Use the glyph timing with the live button artwork, including DLC.
        const GLYPHS: [u32; 6] = [10449, 10450, 10451, 10452, 10453, 10454];
        let stock_index = index.saturating_sub(usize::from(has_dlc));
        let Some(&sprite) = GLYPHS.get(stock_index) else {
            return (1.0, 1.0);
        };
        let offset = if has_dlc && index == 0 { 3.0 } else { 0.0 };
        let frame = 85.0 + offset + ((elapsed - self.scene_reveal()) / FRAME_INTERVAL_SEC).round();
        self.tracks
            .iter()
            .find(|track| track.effect_id == PAL5_BUTTON_FLASH && track.sprite_id == sprite)
            .and_then(|track| {
                let sample = sample_track(track, frame)?;
                let last = track.frames.last()?;
                let scale = (sample.x1 - sample.x0) / (last.x1 - last.x0);
                Some((sample.alpha, scale))
            })
            .unwrap_or((1.0, 1.0))
    }
}

fn dissolve_level(effect: u32, age: f32) -> usize {
    // The original threshold accumulates per update. Sample the live title's
    // curve in clip time instead of making the dissolve depend on Yaobow's FPS.
    let curve: &[(f32, f32)] = match effect {
        20 => &[
            (0., 1.),
            (0.136, 0.992),
            (0.214, 0.707),
            (0.266, 0.421),
            (0.344, 0.103),
            (0.370, 0.),
        ],
        21 => &[
            (0., 1.),
            (0.104, 0.897),
            (0.208, 0.733),
            (0.286, 0.462),
            (0.364, 0.220),
            (0.416, 0.),
        ],
        22 => &[
            (0., 1.),
            (0.104, 0.958),
            (0.208, 0.866),
            (0.312, 0.728),
            (0.416, 0.446),
            (0.520, 0.180),
            (0.572, 0.),
        ],
        _ => return 0,
    };
    let threshold = curve
        .windows(2)
        .find_map(|pair| {
            let [(t0, a0), (t1, a1)] = [pair[0], pair[1]];
            (age < t1).then(|| a0 + (a1 - a0) * (age - t0) / (t1 - t0))
        })
        .unwrap_or(0.0);
    (threshold * (DISSOLVE_LEVELS - 1) as f32).round() as usize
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

fn parse_tracks_with_bounds(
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
    fn startup_clock_ignores_loading_time_and_allows_skip() {
        let splash = StartupSplash {
            tracks: Vec::new(),
            elapsed: Cell::new(None),
            handoff_sec: STARTUP_HANDOFF_SEC,
            frame_interval: FRAME_INTERVAL_SEC,
            skippable: true,
        };
        assert_eq!(splash.advance(60.0, false), Some(0.0));
        assert_eq!(splash.advance(0.5, false), Some(0.5));
        assert_eq!(splash.advance(0.1, true), None);
        assert_eq!(splash.advance(21.0, false), None);
    }

    #[test]
    #[ignore = "requires PAL5_ASSET_PATH to point at a local PAL5 installation"]
    fn installed_startup_plays_the_four_cards_before_the_black_handoff() {
        let root = std::env::var("PAL5_ASSET_PATH").expect("PAL5_ASSET_PATH");
        let vfs = super::super::create_menu_vfs(&root, shared::GameType::PAL5);
        let splash = StartupSplash::load(&vfs, GameType::PAL5).unwrap();
        assert!(splash.sample(0.0).next().is_none());
        for (elapsed, sprite_id) in [(2.0, 10525), (7.0, 10526), (12.0, 10644), (16.0, 10527)] {
            let mut cards = splash.sample(elapsed);
            let (track, frame, _) = cards.next().unwrap();
            assert_eq!(track.sprite_id, sprite_id);
            assert_eq!(frame.alpha, 1.0);
            assert!(cards.next().is_none());
        }
        let (_, frame, _) = splash.sample(0.72).next().unwrap();
        assert!((frame.alpha - 0.5).abs() < 0.01);
        assert_eq!(splash.advance(0.0, false), Some(0.0));
        assert_eq!(splash.advance(19.0, false), Some(19.0));
        assert!(splash.sample(19.0).next().is_none());
        assert_eq!(splash.advance(2.0, false), None);
    }

    #[test]
    #[ignore = "requires PAL5Q_ASSET_PATH to point at a local PAL5Q installation"]
    fn installed_prequel_startup_plays_all_five_cards_and_ignores_skip() {
        let root = std::env::var("PAL5Q_ASSET_PATH").expect("PAL5Q_ASSET_PATH");
        let vfs = super::super::create_menu_vfs(&root, GameType::PAL5Q);
        let splash = StartupSplash::load(&vfs, GameType::PAL5Q).unwrap();
        for (elapsed, sprite_id) in [
            (2.0, 10525),
            (8.0, 10526),
            (13.0, 10644),
            (18.0, 11214),
            (23.0, 10527),
        ] {
            let mut cards = splash.sample(elapsed);
            let (track, frame, _) = cards.next().unwrap();
            assert_eq!(track.sprite_id, sprite_id);
            assert_eq!(frame.alpha, 1.0);
            assert!(cards.next().is_none());
        }
        assert_eq!(splash.advance(0.0, false), Some(0.0));
        assert_eq!(splash.advance(7.0, true), Some(7.0));
        assert_eq!(splash.advance(18.75, true), Some(25.75));
        assert!(splash.sample(25.75).next().is_none());
        assert_eq!(splash.advance(0.25, false), None);
    }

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

    #[test]
    fn title_events_use_native_clock_and_clear_intro_layers_at_reveal() {
        let frames = vec![
            FlashFrame {
                frame: 1.0,
                alpha: 1.0,
                x0: 0.0,
                y0: 0.0,
                x1: 1.0,
                y1: 1.0,
                rotation: 0.0,
            },
            FlashFrame {
                frame: 101.0,
                alpha: 1.0,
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
                    cutout: false,
                    dissolve_rate: 0.0,
                    effect_id: id,
                    sprite_id: id,
                    mask_id: None,
                    additive: false,
                    layer: 0,
                    frames: frames.clone(),
                })
                .to_vec(),
            effects: TitleEffects {
                reveal: 14.3,
                opening: vec![(0., 27), (0.010752, 20), (2.1, 21)],
                main: vec![(0., 31)],
                button_open: 3.55,
            },
            prequel: false,
        };
        let sample = timeline.sample(0.9);
        let sample: Vec<_> = sample.collect();
        assert!(!sample.iter().any(|(track, _, _)| track.effect_id == 21));
        assert!(
            (sample
                .iter()
                .find(|(track, _, _)| track.effect_id == 20)
                .unwrap()
                .1
                .x0
                - 29.0)
                .abs()
                < 1e-5
        );
        let settled: Vec<_> = timeline.sample(timeline.scene_reveal() + 10.0).collect();
        assert_eq!(settled.len(), 1);
        assert_eq!(settled[0].0.sprite_id, 31);
    }

    #[test]
    #[ignore = "requires PAL5_ASSET_PATH to point at a local PAL5 installation"]
    fn parses_installed_title_flash_timeline() {
        let root = std::env::var("PAL5_ASSET_PATH").expect("PAL5_ASSET_PATH");
        let vfs = MiniFs::new(false).mount("/", mini_fs::LocalFs::new(root));
        let timeline = FlashTimeline::load(&vfs, GameType::PAL5).unwrap();
        assert_eq!(timeline.scene_reveal(), 14.3);
        assert!((timeline.menu_ready() - 17.85).abs() < 0.00001);
        assert!(timeline.tracks.iter().any(|track| track.effect_id == 20
            && track.sprite_id == 10441
            && track.mask_id == Some(10442)));
        assert!(
            !timeline
                .tracks
                .iter()
                .any(|track| matches!(track.effect_id, 24 | 26))
        );
        assert!(
            timeline
                .tracks
                .iter()
                .any(|track| track.effect_id == 31 && track.sprite_id == 10475)
        );
        let name = |age| {
            timeline
                .sample(age)
                .find(|(track, _, _)| track.effect_id == 22)
                .unwrap()
        };
        let (track, _, initial) = name(4.7);
        assert_eq!((track.sprite_id, track.mask_id), (10443, Some(10444)));
        assert_eq!(initial, DISSOLVE_LEVELS - 1);
        assert_eq!(name(5.012).2, 11);
        assert_eq!(name(5.3).2, 0);

        let five = |age| {
            timeline
                .sample(age)
                .filter(|(track, _, _)| track.effect_id == 23)
                .collect::<Vec<_>>()
        };
        let stamp = five(9.4);
        assert_eq!(
            stamp
                .iter()
                .map(|(track, _, _)| track.sprite_id)
                .collect::<Vec<_>>(),
            [10447, 10455]
        );
        assert!(!stamp[0].0.additive && stamp[1].0.additive);
        assert!(stamp[0].1.x1 - stamp[0].1.x0 > 128.);
        let settled_stamp = five(11.7);
        assert_eq!(settled_stamp.len(), 1);
        assert!((settled_stamp[0].1.x1 - settled_stamp[0].1.x0 - 128.).abs() < 0.001);

        let time = timeline.scene_reveal() + 0.45;
        assert!(timeline.button_reveal(0, true, time).0 > timeline.button_reveal(1, true, time).0);
        assert!(timeline.button_reveal(1, true, time).0 > timeline.button_reveal(6, true, time).0);
        assert!(timeline.button_reveal(1, true, time).1 < 1.0);
        assert_eq!(
            timeline.button_reveal(6, true, timeline.menu_ready()),
            (1.0, 1.0)
        );
    }

    #[test]
    fn prequel_button_fade_truncates_each_update_and_caps_packed_alpha() {
        let mut fade = PrequelButtonFade::default();
        fade = fade
            .advance(1.0 / 60.0)
            .advance(1.0 / 60.0)
            .advance(1.0 / 60.0);
        assert_eq!(fade.alpha(), 12.0 / 255.0);
        fade = fade.advance(1.0 / 300.0);
        assert_eq!(fade.alpha(), 13.0 / 255.0);
        fade = fade.advance(2.0);
        assert_eq!(fade.advance(1.0 / 60.0).alpha(), 254.0 / 255.0);
    }

    #[test]
    fn dissolve_preserves_secondary_alpha_and_removes_pixels_below_threshold() {
        assert_eq!(masked_alpha(255, 96, 0), 96);
        assert_eq!(masked_alpha(80, 255, 8), 0);
        assert_eq!(masked_alpha(85, 180, 0), 180);
        assert_eq!(masked_alpha(255, 255, DISSOLVE_LEVELS - 1), 0);
    }
}
