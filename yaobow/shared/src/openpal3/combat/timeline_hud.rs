use super::{
    battle::BattleState,
    native_integer,
    timeline::{ACTOR_SLOTS, InitiativeMeter},
};

pub(super) const BACKGROUND: [i32; 4] = [483, 10, 803, 42];

pub(super) fn marker_rect(meter: &InitiativeMeter) -> [i32; 4] {
    // Native 4dbb20 keeps x87 precision until truncation, including the
    // f32 coefficient's just-below-657 readiness endpoint.
    let x = if meter.preparing {
        f64::from(meter.action) * f64::from(90_f32 / 11500.) + 659.
    } else {
        f64::from(meter.ready) * f64::from(197_f32 / 11500.) + 460.
    } as i32;
    [x, 8, x + 64, 72]
}

fn selection_tint(slot: usize, now: f32) -> u32 {
    let sine = (f64::from(now) * 16.).sin();
    if slot < 5 {
        let pulse = native_integer((f64::from(sine as f32) * 50.) as f32) + 200;
        0xff000000 | pulse as u32 * 0x010101
    } else {
        let pulse = native_integer((sine * 125.) as f32) + 126;
        0xffff0000 | (pulse as u32 * 0x0101)
    }
}

pub(super) struct TimelineMarker {
    pub slot: usize,
    pub rect: [i32; 4],
    pub tint: u32,
}

pub(super) struct TimelineHud {
    order: [usize; ACTOR_SLOTS],
}

impl Default for TimelineHud {
    fn default() -> Self {
        Self {
            order: std::array::from_fn(|slot| slot),
        }
    }
}

impl TimelineHud {
    pub(super) fn markers(
        &mut self,
        battle: &BattleState,
        selected: [bool; ACTOR_SLOTS],
        now: f32,
    ) -> Vec<TimelineMarker> {
        let visible: [bool; ACTOR_SLOTS] = std::array::from_fn(|slot| {
            battle
                .actor(slot)
                .is_some_and(|actor| actor.vitals.enabled && !actor.vitals.removed)
        });
        for slot in 0..ACTOR_SLOTS {
            if visible[slot] && selected[slot] {
                let index = self.order.iter().position(|&old| old == slot).unwrap();
                // Native 446030 raises selected markers; deselection does not
                // restore their old sibling order.
                self.order[index..].rotate_left(1);
            }
        }
        self.order
            .iter()
            .copied()
            .filter(|&slot| visible[slot])
            .filter_map(|slot| {
                Some(TimelineMarker {
                    slot,
                    rect: marker_rect(battle.timeline().meter(slot)?),
                    tint: if selected[slot] {
                        selection_tint(slot, now)
                    } else {
                        u32::MAX
                    },
                })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::openpal3::{
        combat::{battle::PhysicalActor, timeline::Opening},
        states::stats::{Attributes, Resources},
    };

    fn battle(enabled: bool, removed: bool, hp: i32) -> BattleState {
        BattleState::new(
            std::array::from_fn(|_| {
                let mut actor = PhysicalActor::new(
                    1,
                    Attributes {
                        hp: 100,
                        ..Default::default()
                    },
                    Resources { hp, qi: 0, mp: 0 },
                );
                actor.vitals.enabled = enabled;
                actor.vitals.removed = removed;
                Some(actor)
            }),
            Opening::PartyReady,
            1,
            0,
        )
    }

    #[test]
    fn track_phases_visibility_and_selection_order_do_not_change_battle() {
        let mut battle = battle(true, false, 0);
        let mut hud = TimelineHud::default();
        let plain = hud.markers(&battle, [false; ACTOR_SLOTS], 4.);
        assert_eq!(plain.len(), ACTOR_SLOTS);
        assert_eq!(plain[0].rect, [656, 8, 720, 72]);
        assert_eq!(plain[5].rect, [460, 8, 524, 72]);
        battle.timeline_mut().begin_action(0, 100);
        battle.timeline_mut().hold_actor(0, true);
        let mut selected = [false; ACTOR_SLOTS];
        selected[0] = true;
        let markers = hud.markers(&battle, selected, 4.);
        let source = markers.last().unwrap();
        assert_eq!(source.slot, 0);
        assert_eq!(source.rect, [659, 8, 723, 72]);
        assert_ne!(source.tint, u32::MAX);
        assert!(battle.timeline().meter(0).unwrap().held());
        assert_eq!(battle.timeline().meter(0).unwrap().action, 0);
        let paused = hud.markers(&battle, selected, 4.);
        assert_eq!(paused.last().unwrap().tint, source.tint);
        let cleared = hud.markers(&battle, [false; ACTOR_SLOTS], 4.);
        assert_eq!(cleared.last().unwrap().slot, 0);
        assert!(cleared.iter().all(|marker| marker.tint == u32::MAX));
        battle.timeline_mut().set_progress(0, 0, 23000, true);
        assert_eq!(
            hud.markers(&battle, selected, 4.).last().unwrap().rect,
            [839, 8, 903, 72],
        );
        for battle in [
            self::battle(false, false, 100),
            self::battle(true, true, 100),
        ] {
            assert!(hud.markers(&battle, selected, 4.).is_empty());
        }
    }

    #[test]
    #[ignore = "requires PAL3_TIMELINE_HUD_ORACLE from local original executable"]
    fn original_timeline_positions_visibility_pulses_and_persistent_order() {
        let native: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_TIMELINE_HUD_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        let mut hud = TimelineHud::default();
        let mut battle = battle(true, false, 10);
        let background = &native["widgets"][0];
        assert_eq!(background["rect"], serde_json::json!(BACKGROUND));
        for case in native["positions"].as_array().unwrap() {
            let progress = case["progress"].as_i64().unwrap() as i32;
            let preparing = case["preparing"].as_bool().unwrap();
            for slot in 0..ACTOR_SLOTS {
                battle
                    .timeline_mut()
                    .set_progress(slot, progress, progress, preparing);
            }
            for marker in hud.markers(&battle, [false; ACTOR_SLOTS], 0.) {
                assert_eq!(
                    serde_json::json!(marker.rect),
                    case["markers"][marker.slot]["rect"],
                    "slot {} progress {progress} preparing {preparing}",
                    marker.slot,
                );
            }
        }
        for case in native["visibility"].as_array().unwrap() {
            let battle = self::battle(
                case["enabled"].as_bool().unwrap(),
                case["removed"].as_bool().unwrap(),
                case["hp"].as_i64().unwrap() as i32,
            );
            let slot = case["slot"].as_u64().unwrap() as usize;
            assert_eq!(
                hud.markers(&battle, [false; ACTOR_SLOTS], 0.)
                    .iter()
                    .any(|marker| marker.slot == slot),
                case["visible"].as_bool().unwrap(),
            );
        }
        for case in native["pulses"].as_array().unwrap() {
            let now = case["time"].as_f64().unwrap() as f32;
            for marker in hud.markers(&battle, [true; ACTOR_SLOTS], now) {
                assert_eq!(
                    u64::from(marker.tint),
                    case["colors"][marker.slot].as_u64().unwrap(),
                    "slot {} at {now}",
                    marker.slot,
                );
            }
        }
        for case in native["orders"].as_array().unwrap() {
            let mut selected = [false; ACTOR_SLOTS];
            for slot in case["selected"].as_array().unwrap() {
                selected[slot.as_u64().unwrap() as usize] = true;
            }
            let order: Vec<_> = hud
                .markers(&battle, selected, 0.)
                .iter()
                .map(|marker| marker.slot)
                .collect();
            assert_eq!(serde_json::json!(order), case["order"]);
        }
        assert!(
            native["hidden"]
                .as_array()
                .unwrap()
                .iter()
                .all(|marker| marker["visible"] == false)
        );
    }
}
