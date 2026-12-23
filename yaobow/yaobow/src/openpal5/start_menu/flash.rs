use std::cell::Cell;

use common::store_ext::StoreExt2;
use fileformats::pal5::special_effect::{
    TitleComposite, indexed_startup_composite, indexed_title_composite,
};
use mini_fs::MiniFs;
use shared::GameType;

pub use crate::openpal5::flash::{
    DISSOLVE_LEVELS, FRAME_INTERVAL_SEC, FlashFrame, FlashTrack, flash_file_for_id, masked_alpha,
    parse_tracks, parse_tracks_with_bounds, sample_track,
};

const STARTUP_COMPOSITE: u32 = 976;
pub(super) const TITLE_OPENING: u32 = 943;
pub(super) const TITLE_MAIN: u32 = 944;

pub(super) fn title_composite(table: &[u8], id: u32) -> anyhow::Result<TitleComposite> {
    indexed_title_composite(table, id)
        .ok_or_else(|| anyhow::anyhow!("invalid title composite {id}"))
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
pub(super) struct RootButtonFade(u8);

impl RootButtonFade {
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
    flash_delay: f32,
    frame_interval: f32,
    skippable: bool,
}

impl StartupSplash {
    pub fn load(vfs: &MiniFs, game: GameType) -> anyhow::Result<Self> {
        let table = vfs.read_to_end("/Config/SETable.tb")?;
        let startup = indexed_startup_composite(&table, STARTUP_COMPOSITE)
            .ok_or_else(|| anyhow::anyhow!("invalid startup composite {STARTUP_COMPOSITE}"))?;
        let id = startup.flash_id;
        let ini = vfs.read_to_end("/Config/Data/flash.ini")?;
        let text = String::from_utf8_lossy(&ini);
        let file = flash_file_for_id(&text, id)
            .ok_or_else(|| anyhow::anyhow!("startup flash {id} is not registered"))?;
        let bytes = vfs.read_to_end(format!("/flash/{file}"))?;
        let tracks = parse_tracks(&String::from_utf8_lossy(&bytes), id)?;
        anyhow::ensure!(
            !tracks.is_empty(),
            "startup flash {id} has no drawable tracks"
        );
        let prequel = game == GameType::PAL5Q;
        Ok(Self {
            tracks,
            elapsed: Cell::new(None),
            handoff_sec: startup.duration,
            flash_delay: startup.flash_delay,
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
        let age = elapsed - self.flash_delay;
        let frame = (age / self.frame_interval).round() + 1.0;
        self.tracks.iter().rev().filter_map(move |track| {
            if age < 0.0 {
                return None;
            }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_clock_ignores_loading_time_and_allows_skip() {
        let splash = StartupSplash {
            tracks: Vec::new(),
            elapsed: Cell::new(None),
            handoff_sec: 21.0,
            flash_delay: 0.0,
            frame_interval: FRAME_INTERVAL_SEC,
            skippable: true,
        };
        assert_eq!(splash.advance(60.0, false), Some(0.0));
        assert_eq!(splash.advance(0.5, false), Some(0.5));
        assert_eq!(splash.advance(0.1, true), None);
        assert_eq!(splash.advance(21.0, false), None);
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
    fn root_button_fade_truncates_each_update_and_caps_packed_alpha() {
        let mut fade = RootButtonFade::default();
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
