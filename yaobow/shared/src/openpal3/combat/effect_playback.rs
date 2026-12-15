use fileformats::pal3::effect::{
    EffectCatalog, EffectKind, EffectObject, EffectTemplate, EffectTrack,
};
use fileformats::pal3::{effect_link::EffectStage, gdb::MagicDefinition};

use super::{native_integer, timeline::ACTOR_SLOTS};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaybackError {
    InvalidClock,
    InvalidParameters,
    UnknownTemplate,
    UnsupportedKind,
    QueueFull,
    AllocationFailed,
    Finished,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NestedEffectRequest {
    pub effect_id: i32,
    pub position: [f32; 3],
    pub group_id: u32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PositionedEffect {
    pub effect_id: i32,
    /// Original game coordinates; renderers reflect X/Z at their boundary.
    pub position: [f32; 3],
}

/// Native 0x508930 inputs, not averages of the currently living actors.
pub struct SpellVisualAnchors {
    /// Original controller+0x14's captured [FiveLineup] XYZ (+0x384).
    pub party_lineup: [f32; 3],
    /// Original actor10's captured rest XYZ (+0x19c4).
    pub enemy_reference: [f32; 3],
    pub actor_rest: [Option<[f32; 3]>; ACTOR_SLOTS],
}

impl SpellVisualAnchors {
    pub fn position_stage(
        &self,
        stage: EffectStage,
        source: usize,
        target: Option<usize>,
        spell: &MagicDefinition,
    ) -> Result<Option<PositionedEffect>, PlaybackError> {
        // 0x4f6a20 tests magic kind==2, not its target-mode byte.
        self.position_action_stage(stage, source, target, spell.kind == 2)
    }

    pub fn position_action_stage(
        &self,
        stage: EffectStage,
        source: usize,
        target: Option<usize>,
        targets_enemies: bool,
    ) -> Result<Option<PositionedEffect>, PlaybackError> {
        if stage.effect_id == -1 {
            return Ok(None);
        }
        if stage.effect_id < 0
            || source >= ACTOR_SLOTS
            || target.is_some_and(|target| target >= ACTOR_SLOTS)
        {
            return Err(PlaybackError::InvalidParameters);
        }
        let source_party = source < 5;
        let target_party = target.map_or(source_party != targets_enemies, |slot| slot < 5);
        let side = |party| {
            if party {
                self.party_lineup
            } else {
                self.enemy_reference
            }
        };
        let mut position = stage.position;
        // Flags are assignments in this order; authored XYZ is used only
        // when all four are clear, never added to a selected anchor.
        if stage.position_flags[0] != 0 {
            position = side(source_party);
        }
        if stage.position_flags[1] != 0 {
            position = side(target_party);
        }
        if stage.position_flags[2] != 0 {
            position = self.actor_rest[source].ok_or(PlaybackError::InvalidParameters)?;
        }
        if stage.position_flags[3] != 0 {
            position = match target {
                Some(target) => self.actor_rest[target].ok_or(PlaybackError::InvalidParameters)?,
                None => side(target_party),
            };
        }
        if position.iter().any(|value| !value.is_finite()) {
            return Err(PlaybackError::InvalidParameters);
        }
        Ok(Some(PositionedEffect {
            effect_id: stage.effect_id,
            position,
        }))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Phase {
    Waiting = 2,
    Playing = 3,
    Finished = 4,
}

pub(super) struct CallbackTrack {
    active: bool,
    aborted: bool,
    phases: [Phase; 3],
    pub(super) starts: [f32; 3],
    pub(super) consumed: [bool; 4],
    pub(super) track: EffectTrack,
}

/// Native callback-object playback (0x4c2d00/0x4c29a0), not a visual renderer.
/// Child requests retain their visual-effect group and authored position.
/// That group is independent of the actor's central presentation group.
pub struct CallbackPlayback {
    tracks: [Option<CallbackTrack>; 8],
    origin: [f32; 3],
    group_id: u32,
    time: f32,
    finished: bool,
}

impl CallbackPlayback {
    pub fn new(origin: [f32; 3], group_id: u32, now: f32) -> Result<Self, PlaybackError> {
        if !now.is_finite() || now < 0.0 {
            return Err(PlaybackError::InvalidClock);
        }
        if origin.iter().any(|value| !value.is_finite()) {
            return Err(PlaybackError::InvalidParameters);
        }
        Ok(Self {
            tracks: std::array::from_fn(|_| None),
            origin,
            group_id,
            time: now,
            finished: false,
        })
    }

    pub fn from_object(
        catalog: &EffectCatalog,
        object: &EffectObject,
        origin: [f32; 3],
        group_id: u32,
        now: f32,
    ) -> Result<Self, PlaybackError> {
        let template = catalog
            .template(object.template_id)
            .ok_or(PlaybackError::UnknownTemplate)?;
        Self::from_template(template, object, origin, group_id, now)
    }

    pub(super) fn from_template(
        template: &EffectTemplate,
        object: &EffectObject,
        origin: [f32; 3],
        group_id: u32,
        now: f32,
    ) -> Result<Self, PlaybackError> {
        if template.kind != EffectKind::Callback {
            return Err(PlaybackError::UnsupportedKind);
        }
        // Callback initialization 0x4c2930 uses template+0xb8/+0xbc/+0xc0.
        let origin = std::array::from_fn(|axis| {
            (f64::from(origin[axis]) + f64::from(f32::from_bits(template.properties[4 + axis])))
                as f32
        });
        let mut playback = Self::new(origin, group_id, now)?;
        for track in &object.tracks {
            playback.queue(track)?;
        }
        Ok(playback)
    }

    pub fn queue(&mut self, track: &EffectTrack) -> Result<usize, PlaybackError> {
        if self.finished {
            return Err(PlaybackError::Finished);
        }
        for index in [
            0, 1, 2, 3, 5, 6, 7, 8, 9, 10, 11, 12, 14, 15, 16, 17, 18, 19,
        ] {
            if !f32::from_bits(track.words[index]).is_finite() {
                return Err(PlaybackError::InvalidParameters);
            }
        }
        let slot = self
            .tracks
            .iter()
            .position(|track| track.as_ref().is_none_or(|track| !track.active))
            .ok_or(PlaybackError::QueueFull)?;
        self.tracks[slot] = Some(CallbackTrack {
            active: true,
            aborted: false,
            phases: [Phase::Playing, Phase::Waiting, Phase::Waiting],
            starts: [self.time, 0.0, 0.0],
            consumed: [false; 4],
            track: track.clone(),
        });
        Ok(slot)
    }

    pub fn finished(&self) -> bool {
        self.finished
    }

    /// Native 0x4c15d0 requests completion, not destruction. Waiting callbacks
    /// still obey their start gate and can dispatch before ending. To invalidate
    /// a presentation completely, the host must drop this playback object.
    pub fn abort(&mut self) {
        for track in self
            .tracks
            .iter_mut()
            .flatten()
            .filter(|track| track.active)
        {
            track.aborted = true;
        }
    }

    /// The host must preserve frame cadence. Combining ticks changes native
    /// preparation/wait boundaries even when the same final time is reached.
    pub fn advance_to(&mut self, now: f32) -> Result<Vec<NestedEffectRequest>, PlaybackError> {
        let origin = self.origin;
        let group_id = self.group_id;
        let mut events = Vec::new();
        self.advance_with(now, |track, _| {
            emit_nested(track, origin, group_id, &mut events)
        })?;
        Ok(events)
    }

    /// Audio and nested-effect objects use the same original 0x4c29a0 scheduler.
    pub(super) fn advance_with(
        &mut self,
        now: f32,
        mut run: impl FnMut(&mut CallbackTrack, f32),
    ) -> Result<(), PlaybackError> {
        if !now.is_finite() || now < self.time {
            return Err(PlaybackError::InvalidClock);
        }
        let delta = now - self.time;
        self.time = now;
        if delta <= 0.0 {
            return Ok(());
        }
        for track in self
            .tracks
            .iter_mut()
            .flatten()
            .filter(|track| track.active)
        {
            let delay = f32::from_bits(track.track.words[18]);
            let duration = f32::from_bits(track.track.words[19]);
            for index in 0..3 {
                if index > 0 && track.phases[index - 1] == Phase::Waiting {
                    break;
                }
                match track.phases[index] {
                    Phase::Finished => {
                        if track.phases.iter().all(|phase| *phase == Phase::Finished) {
                            track.active = false;
                            break;
                        }
                    }
                    Phase::Waiting => {
                        let wait = if index == 2 { delay } else { 0.0 };
                        let ready = if wait < 0.0 {
                            track.phases[index - 1] == Phase::Finished
                        } else {
                            // Native compares the extended difference before an
                            // f32 store, and starts only strictly after the delay.
                            f64::from(now) - f64::from(track.starts[index - 1]) > f64::from(wait)
                        };
                        if !ready {
                            continue;
                        }
                        track.phases[index] = Phase::Playing;
                        track.starts[index] = now;
                        if index == 2 {
                            run(track, now);
                        }
                        finish_phase(track, index, now, duration);
                    }
                    Phase::Playing => {
                        if index == 2 {
                            run(track, now);
                        }
                        finish_phase(track, index, now, duration);
                    }
                }
            }
        }
        self.finished = self.tracks.iter().flatten().all(|track| !track.active);
        Ok(())
    }
}

fn emit_nested(
    track: &mut CallbackTrack,
    origin: [f32; 3],
    group_id: u32,
    events: &mut Vec<NestedEffectRequest>,
) {
    if !track.consumed[0] {
        track.consumed = [true; 4];
        events.extend(nested_effects(&track.track, origin, group_id));
    }
}

pub(super) fn nested_effects(
    track: &EffectTrack,
    origin: [f32; 3],
    group_id: u32,
) -> Vec<NestedEffectRequest> {
    let mut events = Vec::new();
    // Native 0x4c2f30 visits these four child channels in this order.
    for (id, position) in [
        (0, [1, 2, 3]),
        (8, [10, 11, 12]),
        (5, [6, 7, 9]),
        (14, [15, 16, 17]),
    ] {
        let value = f32::from_bits(track.words[id]);
        if value != 0.0 {
            events.push(NestedEffectRequest {
                effect_id: native_integer(value),
                position: std::array::from_fn(|axis| {
                    (f64::from(origin[axis])
                        + f64::from(f32::from_bits(track.words[position[axis]])))
                        as f32
                }),
                group_id,
            });
        }
    }
    events
}

fn finish_phase(track: &mut CallbackTrack, index: usize, now: f32, duration: f32) {
    let duration = if index == 2 { duration } else { 0.0 };
    if track.aborted || f64::from(now) - f64::from(track.starts[index]) >= f64::from(duration) {
        track.phases[index] = Phase::Finished;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spell_placement_rejects_missing_rest_and_nonfinite_final_positions() {
        let mut anchors = SpellVisualAnchors {
            party_lineup: [1., 2., 3.],
            enemy_reference: [4., 5., 6.],
            actor_rest: [None; ACTOR_SLOTS],
        };
        let mut stage = EffectStage {
            effect_id: 338,
            position_flags: [0; 4],
            position: [f32::NAN; 3],
            start_time: 0.,
        };
        let spell = MagicDefinition {
            kind: 2,
            ..Default::default()
        };
        assert_eq!(
            anchors.position_stage(stage, 5, Some(0), &spell),
            Err(PlaybackError::InvalidParameters),
        );
        stage.position_flags[3] = 2;
        assert_eq!(
            anchors.position_stage(stage, 5, Some(0), &spell),
            Err(PlaybackError::InvalidParameters),
        );
        anchors.actor_rest[0] = Some([7., 8., 9.]);
        assert_eq!(
            anchors
                .position_stage(stage, 5, Some(0), &spell)
                .unwrap()
                .unwrap()
                .position,
            [7., 8., 9.],
        );
        assert!(anchors.position_stage(stage, 11, Some(0), &spell).is_err());
        assert!(anchors.position_stage(stage, 5, Some(11), &spell).is_err());
        stage.effect_id = -1;
        assert_eq!(anchors.position_stage(stage, 11, None, &spell), Ok(None));
    }

    #[test]
    #[ignore = "requires PAL3_SPELL_PLACEMENT_ORACLE"]
    fn original_spell_visual_stages_match_native_anchor_precedence_and_group_sides() {
        let native: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_SPELL_PLACEMENT_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        let point = |value: &serde_json::Value| {
            std::array::from_fn(|axis| value[axis].as_f64().unwrap() as f32)
        };
        let anchors = SpellVisualAnchors {
            party_lineup: point(&native["anchors"][0]),
            enemy_reference: point(&native["anchors"][1]),
            actor_rest: std::array::from_fn(|slot| Some(point(&native["rest"][slot]))),
        };
        for case in native["cases"].as_array().unwrap() {
            let stage = EffectStage {
                effect_id: case["effect_id"].as_i64().unwrap() as i32,
                position_flags: std::array::from_fn(|index| {
                    case["flags"][index].as_u64().unwrap() as u8
                }),
                position: point(&case["position"]),
                start_time: 0.,
            };
            let spell = MagicDefinition {
                kind: case["kind"].as_u64().unwrap_or(0) as u8,
                ..Default::default()
            };
            let target = case["target"].as_i64().unwrap();
            let result = anchors
                .position_stage(
                    stage,
                    case["source"].as_u64().unwrap() as usize,
                    (target >= 0).then_some(target as usize),
                    &spell,
                )
                .unwrap();
            if case["spawns"].as_array().unwrap().is_empty() {
                assert_eq!(result, None, "{case}");
                assert_eq!(case["returned"], 0);
            } else {
                let result = result.unwrap();
                let expected = &case["spawns"][0];
                assert_eq!(
                    serde_json::json!(result.effect_id),
                    expected["effect_id"],
                    "{case}"
                );
                assert_eq!(result.position, point(&expected["position"]), "{case}");
                // Root visuals request a fresh effect handle, not the actor
                // group. CallbackPlayback forwards that handle to children.
                assert_eq!(expected["group_id"], 0);
                assert_eq!(case["returned"], 91);
            }
        }
    }

    fn track(delay: f32, duration: f32) -> EffectTrack {
        let mut words = [0; 31];
        words[0] = 175.0f32.to_bits();
        words[18] = delay.to_bits();
        words[19] = duration.to_bits();
        words[22] = 1;
        EffectTrack { words }
    }

    #[test]
    fn zero_delay_requires_preparation_frame_and_dispatches_once() {
        let mut playback = CallbackPlayback::new([0.0; 3], 7, 0.0).unwrap();
        playback.queue(&track(0.0, 1.0)).unwrap();
        assert!(playback.advance_to(0.0).unwrap().is_empty());
        assert!(playback.advance_to(0.125).unwrap().is_empty());
        assert_eq!(playback.advance_to(0.25).unwrap().len(), 1);
        assert!(playback.advance_to(0.25).unwrap().is_empty());
        assert!(playback.advance_to(2.0).unwrap().is_empty());
        assert!(!playback.finished());
        playback.advance_to(3.0).unwrap();
        assert!(playback.finished());
    }

    #[test]
    fn native_abort_finishes_after_queued_callback_while_invalid_clock_is_atomic() {
        let mut playback = CallbackPlayback::new([0.0; 3], 7, 0.0).unwrap();
        playback.queue(&track(0.0, 1.0)).unwrap();
        playback.abort();
        playback.advance_to(0.125).unwrap();
        assert_eq!(playback.advance_to(0.0), Err(PlaybackError::InvalidClock));
        assert_eq!(playback.advance_to(0.25).unwrap().len(), 1);
        assert!(!playback.finished());
        playback.advance_to(0.5).unwrap();
        assert!(playback.finished());
    }

    #[test]
    fn eight_track_slots_reject_overflow_without_replacing_prior_tracks() {
        let mut playback = CallbackPlayback::new([0.0; 3], 7, 0.0).unwrap();
        for slot in 0..8 {
            assert_eq!(playback.queue(&track(-1.0, 0.0)).unwrap(), slot);
        }
        assert_eq!(
            playback.queue(&track(-1.0, 0.0)),
            Err(PlaybackError::QueueFull)
        );
        assert_eq!(playback.advance_to(1.0).unwrap().len(), 8);
    }

    #[test]
    #[ignore = "requires original assets via PAL3_ASSET_PATH"]
    fn original_poison_visual_objects_emit_their_authored_children() {
        use common::store_ext::StoreExt2;
        let vfs = packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").expect("PAL3_ASSET_PATH"),
            None,
        );
        let bytes = vfs
            .read_to_end("/basedata/basedata/cbdata/flexeff.data")
            .unwrap();
        let catalog = EffectCatalog::read(&bytes).unwrap();
        for (id, child) in [(338, 175), (379, 177)] {
            let effect = catalog.effect(id).unwrap();
            let mut playback = CallbackPlayback::from_object(
                &catalog,
                &effect.objects[0],
                [10.0, 20.0, -30.0],
                77,
                0.0,
            )
            .unwrap();
            assert!(playback.advance_to(0.125).unwrap().is_empty());
            assert_eq!(
                playback.advance_to(0.25).unwrap(),
                vec![NestedEffectRequest {
                    effect_id: child,
                    position: [10.0, 20.0, -30.0],
                    group_id: 77,
                }]
            );
            assert!(matches!(
                CallbackPlayback::from_object(&catalog, &effect.objects[1], [0.0; 3], 77, 0.0,),
                Err(PlaybackError::UnsupportedKind)
            ));
        }
    }

    #[test]
    #[ignore = "requires PAL3_CALLBACK_PLAYBACK_ORACLE"]
    fn original_callback_admission_timing_abort_and_dispatch_match() {
        let path =
            std::env::var("PAL3_CALLBACK_PLAYBACK_ORACLE").expect("PAL3_CALLBACK_PLAYBACK_ORACLE");
        let fixtures: serde_json::Value =
            serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        for case in fixtures["cases"].as_array().unwrap() {
            let origin = std::array::from_fn(|axis| case["origin"][axis].as_f64().unwrap() as f32);
            let mut playback =
                CallbackPlayback::new(origin, 7, case["admission_time"].as_f64().unwrap() as f32)
                    .unwrap();
            for (index, input) in case["tracks"].as_array().unwrap().iter().enumerate() {
                let track = EffectTrack {
                    words: std::array::from_fn(|word| input[word].as_u64().unwrap() as u32),
                };
                let result = playback.queue(&track);
                let expected = case["slots"][index].as_i64().unwrap();
                if expected == -1 {
                    assert_eq!(result, Err(PlaybackError::QueueFull));
                } else {
                    assert_eq!(result.unwrap(), expected as usize);
                }
            }
            for (tick, (time, expected)) in case["times"]
                .as_array()
                .unwrap()
                .iter()
                .zip(case["snapshots"].as_array().unwrap())
                .enumerate()
            {
                if case["abort_at"].as_i64().unwrap() == tick as i64 {
                    playback.abort();
                }
                let events = playback.advance_to(time.as_f64().unwrap() as f32).unwrap();
                assert_eq!(
                    events.len(),
                    expected["events"].as_array().unwrap().len(),
                    "tick {tick}: {case}"
                );
                for (event, expected) in events.iter().zip(expected["events"].as_array().unwrap()) {
                    assert_eq!(
                        i64::from(event.effect_id),
                        expected["effect_id"].as_i64().unwrap()
                    );
                    assert_eq!(
                        u64::from(event.group_id),
                        expected["group_id"].as_u64().unwrap()
                    );
                    for axis in 0..3 {
                        assert_eq!(
                            event.position[axis].to_bits(),
                            (expected["position"][axis].as_f64().unwrap() as f32).to_bits()
                        );
                    }
                }
                assert_eq!(
                    playback.finished(),
                    expected["ended"].as_bool().unwrap(),
                    "tick {tick}: {case}"
                );
                for (actual, expected) in playback
                    .tracks
                    .iter()
                    .flatten()
                    .zip(expected["groups"].as_array().unwrap())
                {
                    assert_eq!(
                        actual.active,
                        expected["active"].as_bool().unwrap(),
                        "tick {tick}: {case}"
                    );
                    for index in 0..3 {
                        assert_eq!(
                            actual.phases[index] as u64,
                            expected["phases"][index].as_u64().unwrap(),
                            "tick {tick}: {case}"
                        );
                        assert_eq!(
                            actual.starts[index].to_bits(),
                            (expected["starts"][index].as_f64().unwrap() as f32).to_bits()
                        );
                    }
                }
            }
        }
    }
}
