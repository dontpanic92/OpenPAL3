use std::cell::Cell;

use common::store_ext::StoreExt2;
use fileformats::pal5::special_effect::{
    TitleComposite, indexed_startup_composite, indexed_title_composite,
};
use mini_fs::MiniFs;
use shared::GameType;

use crate::openpal5::flash::{
    FRAME_INTERVAL_SEC, FlashDissolves, FlashFrame, FlashTrack, load_tracks, sample_track,
};

const STARTUP_COMPOSITE: u32 = 976;
pub(super) const TITLE_OPENING: u32 = 943;
pub(super) const TITLE_MAIN: u32 = 944;

pub(super) fn title_composite(table: &[u8], id: u32) -> anyhow::Result<TitleComposite> {
    indexed_title_composite(table, id)
        .ok_or_else(|| anyhow::anyhow!("invalid title composite {id}"))
}

pub(super) fn title_entry_composites(
    table: &[u8],
    returning: bool,
) -> anyhow::Result<(Option<TitleComposite>, TitleComposite)> {
    let opening = (!returning)
        .then(|| title_composite(table, TITLE_OPENING))
        .transpose()?;
    Ok((opening, title_composite(table, TITLE_MAIN)?))
}

#[derive(Debug, Clone)]
pub struct FlashTimeline {
    pub tracks: Vec<FlashTrack>,
    effects: TitleEffects,
}

#[derive(Debug, Clone)]
struct TitleEffects {
    reveal: f32,
    opening: Vec<(f32, u32)>,
    main: Vec<(f32, u32)>,
    button_open: f32,
}

pub struct StartupSplash {
    pub tracks: Vec<FlashTrack>,
    elapsed: Cell<Option<f32>>,
    handoff_sec: f32,
    flash_delay: f32,
    frame_interval: f32,
}

impl StartupSplash {
    pub fn load(vfs: &MiniFs, game: GameType) -> anyhow::Result<Self> {
        let table = vfs.read_to_end("/Config/SETable.tb")?;
        let startup = indexed_startup_composite(&table, STARTUP_COMPOSITE)
            .ok_or_else(|| anyhow::anyhow!("invalid startup composite {STARTUP_COMPOSITE}"))?;
        let ini = vfs.read_to_end("/Config/Data/flash.ini")?;
        let tracks = load_tracks(vfs, &String::from_utf8_lossy(&ini), startup.flash_id)?;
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
        })
    }

    pub fn advance(&self, delta_sec: f32, skip: bool) -> Option<f32> {
        let elapsed = self
            .elapsed
            .get()
            .map_or(0.0, |time| time + delta_sec.max(0.0));
        self.elapsed.set(Some(elapsed));
        (!skip && elapsed < self.handoff_sec).then_some(elapsed)
    }

    pub fn sample(&self, elapsed: f32) -> impl Iterator<Item = (&FlashTrack, FlashFrame, f32)> {
        let age = elapsed - self.flash_delay;
        let frame = (age / self.frame_interval).round() + 1.0;
        self.tracks.iter().rev().filter_map(move |track| {
            if age < 0.0 {
                return None;
            }
            let sample = sample_track(track, frame)?;
            (sample.alpha > 0.0).then_some((track, sample, 0.0))
        })
    }
}

impl FlashTimeline {
    pub fn load(vfs: &MiniFs) -> anyhow::Result<Self> {
        Self::load_with_entry(vfs, false)
    }

    pub fn load_title_return(vfs: &MiniFs) -> anyhow::Result<Self> {
        Self::load_with_entry(vfs, true)
    }

    fn load_with_entry(vfs: &MiniFs, returning: bool) -> anyhow::Result<Self> {
        let ini = vfs.read_to_end("/Config/Data/flash.ini")?;
        let text = String::from_utf8_lossy(&ini);
        let mut tracks = Vec::new();
        let table = vfs.read_to_end("/Config/SETable.tb")?;
        let (opening, main) = title_entry_composites(&table, returning)?;
        let (reveal, opening) = opening.map_or_else(
            || (0.0, Vec::new()),
            |effect| (effect.duration, effect.flashes),
        );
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
            tracks.extend(load_tracks(vfs, &text, id)?);
        }
        anyhow::ensure!(!tracks.is_empty(), "title effects have no drawable tracks");
        Ok(Self { tracks, effects })
    }

    pub fn scene_reveal(&self) -> f32 {
        self.effects.reveal
    }

    pub fn menu_ready(&self) -> f32 {
        self.effects.reveal + self.effects.button_open
    }

    pub(super) fn advance(&self, elapsed: f32, delta_sec: f32, skip: bool) -> f32 {
        if skip && elapsed < self.scene_reveal() {
            self.scene_reveal()
        } else {
            elapsed + delta_sec.max(0.0)
        }
    }

    fn cues(&self, elapsed: f32) -> (usize, &[(f32, u32)], f32) {
        if elapsed < self.effects.reveal {
            (0, &self.effects.opening, elapsed)
        } else {
            (1, &self.effects.main, elapsed - self.effects.reveal)
        }
    }

    pub(super) fn advance_dissolves(
        &self,
        state: &mut FlashDissolves,
        elapsed: f32,
        delta_sec: f32,
    ) {
        let (phase, events, time) = self.cues(elapsed);
        state.advance_cues(phase, events, &self.tracks, time, delta_sec);
    }

    pub(super) fn sample(
        &self,
        elapsed: f32,
        state: &FlashDissolves,
    ) -> Vec<(&FlashTrack, FlashFrame, f32)> {
        let (phase, events, time) = self.cues(elapsed);
        state.sample_cues(phase, events, &self.tracks, time)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn title_return_does_not_require_the_opening_composite() {
        let payload = [
            7,
            10.0f32.to_bits(),
            0,
            u32::MAX,
            0,
            1,
            100,
            2,
            3,
            0,
            1,
            2,
            31,
            0,
            0,
            0,
            0,
            1,
            9,
            0,
            0,
            0,
            0,
            2.0f32.to_bits(),
        ];
        let size = (payload.len() * 4) as u32 + 4;
        let mut table = b"SED\0\x01\0\0\0\x31\x31\x34\0".to_vec();
        for value in [size, u32::MAX]
            .into_iter()
            .chain(payload)
            .chain([16, size, 944])
        {
            table.extend_from_slice(&value.to_le_bytes());
        }

        assert!(title_entry_composites(&table, false).is_err());
        let (opening, main) = title_entry_composites(&table, true).unwrap();
        assert!(opening.is_none());
        assert_eq!(main.flashes, [(0.0, 31)]);
        assert_eq!(main.button_open, Some(2.0));
    }

    #[test]
    fn startup_clock_ignores_loading_time_and_allows_skip() {
        let splash = StartupSplash {
            tracks: Vec::new(),
            elapsed: Cell::new(None),
            handoff_sec: 21.0,
            flash_delay: 0.0,
            frame_interval: FRAME_INTERVAL_SEC,
        };
        assert_eq!(splash.advance(60.0, false), Some(0.0));
        assert_eq!(splash.advance(0.5, false), Some(0.5));
        assert_eq!(splash.advance(0.1, true), None);
        assert_eq!(splash.advance(21.0, false), None);
    }

    #[test]
    fn title_skip_starts_the_main_effect_at_zero_and_keeps_its_open_delay() {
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
        };
        let dissolves = FlashDissolves::default();
        let sample = timeline.sample(0.9, &dissolves);
        assert!(!sample.iter().any(|(track, _, _)| track.effect_id == 21));
        assert!(
            (sample
                .iter()
                .find(|(track, _, _)| track.effect_id == 20)
                .unwrap()
                .1
                .x0
                - 30.0)
                .abs()
                < 1e-5
        );
        let reveal = timeline.advance(5.0, 0.1, true);
        assert_eq!(reveal, timeline.scene_reveal());
        assert!(reveal < timeline.menu_ready());
        let at_reveal = timeline.sample(reveal, &dissolves);
        assert_eq!(at_reveal.len(), 1);
        assert_eq!(at_reveal[0].0.sprite_id, 31);
        assert_eq!(at_reveal[0].1.x0, 0.0);

        let after_another_skip = timeline.advance(reveal, 1.0, true);
        assert_eq!(after_another_skip, reveal + 1.0);
        assert!(after_another_skip < timeline.menu_ready());
        assert_eq!(
            timeline.advance(after_another_skip, 2.55, false),
            timeline.menu_ready()
        );
    }
}
