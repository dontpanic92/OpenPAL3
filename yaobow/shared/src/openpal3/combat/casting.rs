use super::{
    actor_animation::{ActorAnimation, ActorAnimationError},
    actor_tasks::ActorTaskCallback,
    magic::SpellError,
    timeline::{InitiativeTimeline, READY_THRESHOLD},
};
use crate::openpal3::{comdef::IRoleController, loaders::stats::StatsData, scene::RoleController};
use crosscom::ComRc;
use fileformats::pal3::effect_link::EffectStage;

pub struct CastingAnimationStep {
    pub callback: ActorTaskCallback,
    pub started: bool,
    pub footstep_volume: Option<f32>,
}

/// Native 0x50ef60 actor callback only. Its caller owns the group, queue and
/// timed spell/effect callbacks; animation completion never applies a spell.
pub struct CastingAnimation {
    controller: ComRc<IRoleController>,
    name: Option<&'static str>,
    animation: Option<ActorAnimation>,
}

impl CastingAnimation {
    pub fn new(
        controller: ComRc<IRoleController>,
        name: &'static str,
    ) -> Result<Self, ActorAnimationError> {
        Self::new_for_source(controller, name, false)
    }

    pub(super) fn new_for_source(
        controller: ComRc<IRoleController>,
        name: &'static str,
        enemy: bool,
    ) -> Result<Self, ActorAnimationError> {
        let role = controller.inner::<RoleController>();
        if !role.is_active() {
            return Err(ActorAnimationError::Inactive);
        }
        if role.auto_play_idle() {
            return Err(ActorAnimationError::AutomaticIdle);
        }
        if !matches!(name, "z06" | "z08" | "x1" | "x2" | "x3") {
            return Err(ActorAnimationError::MissingAnimation);
        }
        let name = if role.prepare_anim(name) {
            Some(name)
        } else if enemy && matches!(name, "x1" | "x2" | "x3") {
            // PAL3 0x50ef60 keeps the cast task when 0x5371b0 cannot select an enemy clip.
            None
        } else {
            return Err(ActorAnimationError::MissingAnimation);
        };
        Ok(Self {
            controller,
            name,
            animation: None,
        })
    }

    pub fn advance(
        &mut self,
        initialized: &mut bool,
        actor_enabled: bool,
    ) -> Result<CastingAnimationStep, ActorAnimationError> {
        if !*initialized {
            self.animation = self
                .name
                .map(|name| ActorAnimation::start(self.controller.clone(), name))
                .transpose()?;
            *initialized = true;
            return Ok(CastingAnimationStep {
                callback: ActorTaskCallback {
                    // Unlike a physical attack's marker, 0x50f01e changes the
                    // dispatched entry, not necessarily the queue's front.
                    promote_dispatched: true,
                    ..Default::default()
                },
                started: self.animation.is_some(),
                footstep_volume: Some(0.01),
            });
        }
        let finished = match &mut self.animation {
            Some(animation) => animation.poll()?.finished,
            None => true,
        } || !actor_enabled;
        Ok(CastingAnimationStep {
            callback: ActorTaskCallback {
                finished,
                ..Default::default()
            },
            started: false,
            footstep_volume: finished.then_some(0.01),
        })
    }
}

pub(super) fn enemy_spell_rank(
    data: &StatsData,
    role_id: u32,
    spell_id: u32,
) -> Result<u8, SpellError> {
    let role = data.combat_role(role_id).ok_or(SpellError::UnknownRole)?;
    if let Some(index) = role.spells[..3].iter().position(|&id| id == spell_id) {
        // Unlike party proficiency, enemy bytes are already one-based.
        return Ok(role.spell_levels[index].max(1));
    }
    if role.spells[3] == spell_id {
        return Ok(4);
    }
    Ok(1)
}

pub(super) fn begin_preparation(
    timeline: &mut InitiativeTimeline,
    source: usize,
    speed: i32,
    rank: u8,
) {
    timeline.hold_actor(source, false);
    if rank > 3 {
        timeline.set_progress(source, 0, READY_THRESHOLD, true);
    } else {
        // 0x514870 recomputes the full speed rate; it does not multiply the
        // wrapped readiness byte. Existing action progress is preserved.
        let rate = speed
            .wrapping_add(4)
            .wrapping_mul(5)
            .wrapping_mul(i32::from(rank.max(1)))
            .wrapping_mul(2)
            .min(255) as u8;
        timeline.begin_action(source, rate);
    }
}

pub(super) fn enemy_cast_animation(
    data: &StatsData,
    role_id: u32,
    spell_id: u32,
) -> Result<&'static str, SpellError> {
    let role = data.combat_role(role_id).ok_or(SpellError::UnknownRole)?;
    // 0x500220 passes 1/2 for the second/third authored spell; all others
    // pass zero. 0x50ef60 maps those values to native x2/x3/x1 actions.
    Ok(if role.spells[1] == spell_id {
        "x2"
    } else if role.spells[2] == spell_id {
        "x3"
    } else {
        "x1"
    })
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpellPresentationPlan {
    pub animation: &'static str,
    pub stages: [Option<EffectStage>; 2],
}

/// Explicit native effect-cache timestamps (+0x18, +0x34, +0x1c).
/// These are independent of actor animation duration and attack frame markers.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpellTiming {
    pub first_visual: f32,
    pub second_visual: f32,
    pub effect: f32,
}

impl SpellTiming {
    pub(super) fn valid(self) -> bool {
        [self.first_visual, self.second_visual, self.effect]
            .into_iter()
            .all(|time| time.is_finite() && time >= 0.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct SpellPresentationSignals {
    pub group_valid: bool,
    pub actor_idle: bool,
    pub actor_enabled: bool,
    pub affordable: bool,
    pub aborted: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpellAnimationSignals {
    pub group_valid: bool,
    pub actor_idle: bool,
    pub aborted: bool,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct SpellPresentationStep {
    pub start_animation: bool,
    pub first_visual: bool,
    pub second_visual: bool,
    pub apply_effect: bool,
    pub ended: bool,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct SpellPresentation {
    timing: SpellTiming,
    started: bool,
    consumed: [bool; 3],
    ended: bool,
    elapsed: f32,
}

impl SpellPresentation {
    pub fn new(timing: SpellTiming) -> Self {
        Self {
            timing,
            started: false,
            consumed: [false; 3],
            ended: false,
            elapsed: 0.0,
        }
    }

    /// Native 0x500220. Visuals run in fixed phase order, then the effect;
    /// the callback ends only after the effect and idle, or invalidation/abort.
    pub fn advance(
        &mut self,
        elapsed: f32,
        signals: SpellPresentationSignals,
    ) -> Option<SpellPresentationStep> {
        if !elapsed.is_finite() || elapsed < self.elapsed || self.ended {
            return None;
        }
        self.elapsed = elapsed;
        let mut step = SpellPresentationStep::default();
        if !signals.group_valid {
            self.ended = true;
        } else {
            if !self.started {
                if !signals.affordable || !signals.actor_enabled {
                    self.started = true;
                    self.ended = true;
                    return Some(SpellPresentationStep {
                        ended: true,
                        ..step
                    });
                }
                if !signals.actor_idle {
                    return Some(step);
                }
                self.started = true;
                step.start_animation = true;
            }
            for (index, time) in [
                self.timing.first_visual,
                self.timing.second_visual,
                self.timing.effect,
            ]
            .into_iter()
            .enumerate()
            {
                if !self.consumed[index] && elapsed >= time {
                    self.consumed[index] = true;
                    match index {
                        0 => step.first_visual = true,
                        1 => step.second_visual = true,
                        _ => step.apply_effect = signals.actor_enabled,
                    }
                }
            }
            self.ended = (signals.actor_idle && self.consumed[2]) || signals.aborted;
        }
        step.ended = self.ended;
        Some(step)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::openpal3::combat::{CombatRng, timeline::Opening};

    #[test]
    #[ignore = "requires original assets and PAL3_VISUAL_CATALOG_ORACLE"]
    fn original_visual_catalog_templates_and_track_instantiation_match() {
        use common::store_ext::StoreExt2;
        use fileformats::pal3::effect::{EffectCatalog, EffectKind};
        let vfs = packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").expect("PAL3_ASSET_PATH"),
            None,
        );
        let bytes = vfs
            .read_to_end("/basedata/basedata/cbdata/flexeff.data")
            .unwrap();
        let catalog = EffectCatalog::read(&bytes).unwrap();
        let fixtures: serde_json::Value = serde_json::from_slice(
            &std::fs::read(
                std::env::var("PAL3_VISUAL_CATALOG_ORACLE").expect("PAL3_VISUAL_CATALOG_ORACLE"),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(
            catalog.templates().count(),
            fixtures["templates"].as_array().unwrap().len()
        );
        for expected in fixtures["templates"].as_array().unwrap() {
            if expected["index"] != expected["native_index"] {
                continue;
            }
            let template = catalog
                .template(expected["template_id"].as_u64().unwrap() as u32)
                .unwrap();
            assert_eq!(template.name, expected["name"].as_str().unwrap());
            assert_eq!(
                format!("{:?}", template.kind),
                expected["kind_name"].as_str().unwrap()
            );
            for (index, &word) in template.properties.iter().enumerate() {
                assert_eq!(
                    u64::from(word),
                    expected["properties"][index].as_u64().unwrap()
                );
            }
        }
        for expected in fixtures["effects"].as_array().unwrap() {
            let id = expected["effect_id"].as_i64().unwrap() as i32;
            let effect = catalog.effect(id).unwrap();
            let objects = expected["objects"].as_array().unwrap();
            assert_eq!(effect.objects.len(), objects.len(), "effect {id}");
            for (object, expected) in effect.objects.iter().zip(objects) {
                assert_eq!(
                    u64::from(object.template_id),
                    expected["template_id"].as_u64().unwrap()
                );
                let tracks = expected["tracks"].as_array().unwrap();
                assert_eq!(object.tracks.len(), tracks.len(), "effect {id}");
                for (track, expected) in object.tracks.iter().zip(tracks) {
                    for (index, &word) in track.words.iter().enumerate() {
                        assert_eq!(
                            u64::from(word),
                            expected[index].as_u64().unwrap(),
                            "effect {id}"
                        );
                    }
                }
            }
        }
        // Poison effects retain their callback graph and audio object; neither
        // is replaced by a single guessed texture or silently dropped.
        for (id, child) in [(338, 175), (379, 177)] {
            let effect = catalog.effect(id).unwrap();
            let callback = &effect.objects[0];
            assert_eq!(
                catalog.template(callback.template_id).unwrap().kind,
                EffectKind::Callback
            );
            assert_eq!(f32::from_bits(callback.tracks[0].words[0]) as i32, child);
            assert!(!catalog.effect(child).unwrap().objects.is_empty());
            assert_eq!(
                catalog
                    .template(effect.objects[1].template_id)
                    .unwrap()
                    .kind,
                EffectKind::Audio
            );
        }
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH and PAL3_CAST_POSE_ORACLE"]
    fn original_casting_effects_survive_actor_task_interruption_with_authored_timing() {
        use common::store_ext::StoreExt2;
        use fileformats::pal3::effect_link::EffectLinks;
        let vfs = packfs::init_virtual_fs(std::env::var("PAL3_ASSET_PATH").unwrap(), None);
        let links = EffectLinks::read(
            &vfs.read_to_end("/basedata/basedata/cbdata/efflinker.dat")
                .unwrap(),
        )
        .unwrap();
        let native: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_CAST_POSE_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        for case in native["timed"].as_array().unwrap() {
            let link = links
                .get(case["spell_id"].as_u64().unwrap() as u32)
                .unwrap();
            let mut presentation = SpellPresentation::new(SpellTiming {
                first_visual: link.stages[0].start_time,
                second_visual: link.stages[1].start_time,
                effect: link.effect_time,
            });
            for frame in case["frames"].as_array().unwrap() {
                let step = presentation
                    .advance(
                        frame["now"].as_f64().unwrap() as f32,
                        SpellPresentationSignals {
                            group_valid: true,
                            actor_idle: frame["idle"].as_bool().unwrap(),
                            actor_enabled: frame["enabled"].as_bool().unwrap(),
                            affordable: true,
                            aborted: false,
                        },
                    )
                    .unwrap();
                let visuals: Vec<_> = [(1, step.first_visual), (2, step.second_visual)]
                    .into_iter()
                    .filter_map(|(stage, emitted)| emitted.then_some(stage))
                    .collect();
                assert_eq!(serde_json::json!(visuals), frame["visuals"], "{case}");
                assert_eq!(step.start_animation, frame["start"], "{case}");
                assert_eq!(step.apply_effect, frame["effect"], "{case}");
                assert_eq!(step.ended, frame["ended"], "{case}");
            }
        }
    }

    #[test]
    fn effects_are_once_only_and_independent_of_actor_animation_completion() {
        let mut presentation = SpellPresentation::new(SpellTiming {
            first_visual: 0.25,
            second_visual: 0.75,
            effect: 1.0,
        });
        let mut signals = SpellPresentationSignals {
            group_valid: true,
            actor_idle: true,
            actor_enabled: true,
            affordable: true,
            aborted: false,
        };
        assert!(presentation.advance(0.0, signals).unwrap().start_animation);
        // Idle animation alone must not end the spell before its effect time.
        assert!(!presentation.advance(0.5, signals).unwrap().ended);
        signals.actor_idle = false;
        signals.affordable = false;
        let step = presentation.advance(1.0, signals).unwrap();
        assert!(step.second_visual && step.apply_effect && !step.ended);
        assert!(!presentation.advance(1.0, signals).unwrap().apply_effect);
        signals.actor_idle = true;
        assert!(presentation.advance(1.5, signals).unwrap().ended);
        assert!(presentation.advance(2.0, signals).is_none());
    }

    #[test]
    fn invalidation_cannot_dispatch_late_effects_and_waiting_does_not_restart_clock() {
        let timing = SpellTiming {
            first_visual: 0.0,
            second_visual: 0.0,
            effect: 1.0,
        };
        let mut presentation = SpellPresentation::new(timing);
        let mut signals = SpellPresentationSignals {
            group_valid: true,
            actor_idle: false,
            actor_enabled: true,
            affordable: true,
            aborted: false,
        };
        assert_eq!(
            presentation.advance(0.5, signals).unwrap(),
            SpellPresentationStep::default()
        );
        signals.actor_idle = true;
        let step = presentation.advance(1.0, signals).unwrap();
        assert!(step.start_animation && step.apply_effect && step.ended);
        let mut presentation = SpellPresentation::new(timing);
        signals.group_valid = false;
        assert_eq!(
            presentation.advance(2.0, signals).unwrap(),
            SpellPresentationStep {
                ended: true,
                ..Default::default()
            }
        );
    }

    #[test]
    #[ignore = "requires original instruction fixtures via PAL3_CASTING_TURN_ORACLE"]
    fn original_casting_preparation_and_effect_callbacks_match() {
        let path = std::env::var("PAL3_CASTING_TURN_ORACLE").expect("PAL3_CASTING_TURN_ORACLE");
        let fixtures: serde_json::Value =
            serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        for case in fixtures["ranks"].as_array().unwrap() {
            let mut role = fileformats::pal3::gdb::RoleDefinition {
                id: case["role_id"].as_u64().unwrap() as u32,
                ..Default::default()
            };
            for index in 0..4 {
                role.spells[index] = case["spells"][index].as_u64().unwrap() as u32;
                role.spell_levels[index] = case["levels"][index].as_u64().unwrap() as u8;
            }
            let id = role.id;
            let data = crate::openpal3::loaders::stats::test_data_with_combat(&[role], &[]);
            assert_eq!(
                u64::from(
                    enemy_spell_rank(&data, id, case["spell_id"].as_u64().unwrap() as u32).unwrap()
                ),
                case["rank"].as_u64().unwrap(),
                "{case}"
            );
        }
        for case in fixtures["preparations"].as_array().unwrap() {
            let speed = case["speed"].as_i64().unwrap() as i32;
            let rank = case["rank"].as_u64().unwrap() as u8;
            let mut speeds = [None; 11];
            speeds[5] = Some(speed);
            let mut timeline =
                InitiativeTimeline::new(speeds, Opening::EnemiesReady, &mut CombatRng::new(1));
            timeline.set_progress(
                5,
                READY_THRESHOLD,
                case["action"].as_i64().unwrap() as i32,
                false,
            );
            timeline.hold_actor(5, true);
            begin_preparation(&mut timeline, 5, speed, rank);
            let meter = timeline.meter(5).unwrap();
            let expected = &case["started"];
            assert_eq!(
                meter.ready,
                expected["ready"].as_i64().unwrap() as i32,
                "{case}"
            );
            assert_eq!(
                meter.action,
                expected["action"].as_i64().unwrap() as i32,
                "{case}"
            );
            // The fixture deliberately starts with action-rate35.
            if rank <= 3 {
                assert_eq!(
                    u64::from(meter.action_rate),
                    expected["rate"].as_u64().unwrap(),
                    "{case}"
                );
            }
            assert_eq!(
                meter.preparing,
                expected["preparing"].as_bool().unwrap(),
                "{case}"
            );
            assert_eq!(meter.held(), expected["held"].as_bool().unwrap(), "{case}");
        }
        for case in fixtures["effects"].as_array().unwrap() {
            let mut presentation = SpellPresentation::new(SpellTiming {
                first_visual: 0.25,
                second_visual: 0.75,
                effect: 1.0,
            });
            let signals = SpellPresentationSignals {
                group_valid: case["valid_group"].as_bool().unwrap(),
                actor_idle: case["idle"].as_bool().unwrap(),
                actor_enabled: case["enabled"].as_bool().unwrap(),
                affordable: case["affordable"].as_bool().unwrap(),
                aborted: case["aborted"].as_bool().unwrap(),
            };
            let step = presentation
                .advance(case["elapsed"].as_f64().unwrap() as f32, signals)
                .unwrap();
            assert_eq!(
                u64::from(step.apply_effect),
                case["dispatches"].as_u64().unwrap(),
                "{case}"
            );
            assert_eq!(
                presentation.started,
                case["started"].as_bool().unwrap(),
                "{case}"
            );
            assert_eq!(step.ended, case["ended"].as_bool().unwrap(), "{case}");
            let visuals: Vec<_> = [step.first_visual, step.second_visual]
                .into_iter()
                .enumerate()
                .filter_map(|(index, shown)| shown.then_some(index as u64 + 1))
                .collect();
            let expected: Vec<_> = case["visuals"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_u64().unwrap())
                .collect();
            assert_eq!(visuals, expected, "{case}");
            for (index, &consumed) in presentation.consumed.iter().enumerate() {
                assert_eq!(
                    u64::from(consumed),
                    case["consumed"][index].as_u64().unwrap(),
                    "{case}"
                );
            }
        }
    }
}
