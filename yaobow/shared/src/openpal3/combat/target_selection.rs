use super::{battle::BattleState, timeline::ACTOR_SLOTS};

/// Original 503680, ordinary Attack mode 0x11. Eligibility is rechecked by
/// the caller; native fallback can pick a target that the final mask rejects.
pub(super) fn attack_default(battle: &BattleState, eligible: [bool; ACTOR_SLOTS]) -> Option<usize> {
    opponent_default(battle, eligible, true)
}

pub(super) fn opponent_default(
    battle: &BattleState,
    eligible: [bool; ACTOR_SLOTS],
    priority: bool,
) -> Option<usize> {
    if priority {
        let priority = battle.timeline().soonest_actor(std::array::from_fn(|slot| {
            slot >= 5
                && battle
                    .actor(slot)
                    .is_some_and(|actor| !actor.vitals.removed && actor.vitals.current.hp > 0)
        }));
        if let Some(slot) = priority.filter(|&slot| eligible[slot]) {
            return Some(slot);
        }
    }
    let mut selected = None;
    let mut best = 1_f32;
    for slot in 5..ACTOR_SLOTS {
        let Some(actor) = battle.actor(slot) else {
            continue;
        };
        if !actor.vitals.enabled || actor.vitals.removed {
            continue;
        }
        let ratio = f64::from(actor.vitals.current.hp as f32) / f64::from(actor.vitals.maximum.hp);
        // Current HP and the stored best are f32; the comparison precedes the
        // best-value store. Equal rational HP fractions need not replace a tie.
        if ratio.is_nan() || best.is_nan() || ratio <= f64::from(best) {
            best = ratio as f32;
            selected = Some(slot);
        }
    }
    selected.filter(|&slot| eligible[slot])
}

/// Original 5038b1..503ab2: ally default selection for `target_mode == 1 | 2`.
/// Prefers the first party slot carrying a curable poison condition, otherwise
/// falls back to the alive party slot with the lowest HP ratio (`<=` tie-break).
pub(super) fn ally_default(
    battle: &BattleState,
    eligible: [bool; ACTOR_SLOTS],
    cures_poison: [bool; 5],
) -> Option<usize> {
    ally_default_with_revive(battle, eligible, cures_poison, false)
}

/// Native PAL3A `0x4f691c..0x4f6949`, `0x4f69df..0x4f6a0a`, `0x4f6aac..0x4f6ad7`:
/// transformed `slot 0` (Wolf) and `slot 2` (Peach-Beast) are skipped by all ally default passes.
fn pal3a_transformed_ally(battle: &BattleState, slot: usize) -> bool {
    battle.game() == crate::GameType::PAL3A
        && matches!(slot, 0 | 2)
        && battle.actor(slot).is_some_and(|actor| actor.transformed)
}

pub(super) fn ally_default_with_revive(
    battle: &BattleState,
    eligible: [bool; ACTOR_SLOTS],
    cures_poison: [bool; 5],
    can_revive: bool,
) -> Option<usize> {
    if can_revive {
        for slot in 0..5 {
            if !eligible[slot] || pal3a_transformed_ally(battle, slot) {
                continue;
            }
            if let Some(actor) = battle.actor(slot)
                && !actor.vitals.removed
                && (!actor.vitals.enabled || actor.vitals.current.hp <= 0)
            {
                return Some(slot);
            }
        }
    }
    if cures_poison.iter().any(|&cures| cures) {
        for slot in 0..5 {
            let Some(actor) = battle.actor(slot) else {
                continue;
            };
            if !actor.vitals.enabled || actor.vitals.removed || pal3a_transformed_ally(battle, slot)
            {
                continue;
            }
            if (0..5).any(|index| cures_poison[index] && actor.poison.active[index]) {
                return Some(slot).filter(|&s| eligible[s]);
            }
        }
    }
    let mut selected = None;
    let mut best = 1_f32;
    for slot in 0..5 {
        let Some(actor) = battle.actor(slot) else {
            continue;
        };
        if !actor.vitals.enabled
            || actor.vitals.removed
            || actor.vitals.current.hp <= 0
            || pal3a_transformed_ally(battle, slot)
        {
            continue;
        }
        let ratio = f64::from(actor.vitals.current.hp as f32) / f64::from(actor.vitals.maximum.hp);
        if ratio.is_nan() || best.is_nan() || ratio <= f64::from(best) {
            best = ratio as f32;
            selected = Some(slot);
        }
    }
    selected.filter(|&slot| eligible[slot])
}

/// Original `0x5038b1..0x503a14`: item ally default selection.
/// 1) First party slot with a curable poison; 2) if the item restores MP
/// without restoring HP (`0x4f6b20 && !0x4f6ad0`), alive party slot with the
/// strictly lowest MP ratio (`<`); 3) otherwise `ally_default` (lowest HP).
#[cfg(test)]
pub(super) fn item_ally_default(
    battle: &BattleState,
    eligible: [bool; ACTOR_SLOTS],
    cures_poison: [bool; 5],
    restores_mp_only: bool,
) -> Option<usize> {
    item_ally_default_with_revive(battle, eligible, cures_poison, restores_mp_only, false)
}

pub(super) fn item_ally_default_with_revive(
    battle: &BattleState,
    eligible: [bool; ACTOR_SLOTS],
    cures_poison: [bool; 5],
    restores_mp_only: bool,
    can_revive: bool,
) -> Option<usize> {
    if can_revive {
        for slot in 0..5 {
            if !eligible[slot] || pal3a_transformed_ally(battle, slot) {
                continue;
            }
            if let Some(actor) = battle.actor(slot)
                && !actor.vitals.removed
                && (!actor.vitals.enabled || actor.vitals.current.hp <= 0)
            {
                return Some(slot);
            }
        }
    }
    if cures_poison.iter().any(|&cures| cures) {
        for slot in 0..5 {
            let Some(actor) = battle.actor(slot) else {
                continue;
            };
            if !actor.vitals.enabled || actor.vitals.removed || pal3a_transformed_ally(battle, slot)
            {
                continue;
            }
            if (0..5).any(|index| cures_poison[index] && actor.poison.active[index]) {
                return Some(slot).filter(|&s| eligible[s]);
            }
        }
    }
    if restores_mp_only {
        let mut selected = None;
        let mut best = 1_f32;
        for slot in 0..5 {
            let Some(actor) = battle.actor(slot) else {
                continue;
            };
            if !actor.vitals.enabled
                || actor.vitals.removed
                || actor.vitals.current.hp <= 0
                || actor.vitals.maximum.mp <= 0
                || pal3a_transformed_ally(battle, slot)
            {
                continue;
            }
            let ratio =
                f64::from(actor.vitals.current.mp as f32) / f64::from(actor.vitals.maximum.mp);
            if ratio < f64::from(best) {
                best = ratio as f32;
                selected = Some(slot);
            }
        }
        if let Some(slot) = selected.filter(|&s| eligible[s]) {
            return Some(slot);
        }
    }
    ally_default(battle, eligible, [false; 5])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::openpal3::{
        combat::{battle::PhysicalActor, timeline::Opening},
        states::stats::{Attributes, Resources},
    };

    #[test]
    fn fallback_compares_before_rounding_and_does_not_skip_rejected_winner() {
        for (hp, maximum, expected) in [(100, 100, 8), (7, 10, 5), (1, 3, 8)] {
            let mut actors = std::array::from_fn(|_| None);
            for slot in [5, 8, 9] {
                let mut actor = PhysicalActor::new(
                    1,
                    Attributes {
                        hp: maximum,
                        speed: 3,
                        ..Default::default()
                    },
                    Resources { hp, qi: 0, mp: 0 },
                );
                actor.vitals.enabled = slot != 9;
                actors[slot] = Some(actor);
            }
            let mut battle = BattleState::new(actors, Opening::Normal, 1, 0);
            battle.timeline_mut().set_progress(9, 0, 11000, true);
            let eligible = std::array::from_fn(|slot| [5, 8].contains(&slot));
            assert_eq!(attack_default(&battle, eligible), Some(expected));
            let mut rejected = eligible;
            rejected[expected] = false;
            assert_eq!(attack_default(&battle, rejected), None);
        }
        let empty = BattleState::new(std::array::from_fn(|_| None), Opening::Normal, 1, 0);
        assert_eq!(attack_default(&empty, [false; ACTOR_SLOTS]), None);
    }

    #[test]
    #[ignore = "requires PAL3_ATTACK_SELECTION_ORACLE from local original executable"]
    fn ordinary_attack_defaults_match_original_priority_and_fallback() {
        let native: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_ATTACK_SELECTION_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        for case in native["cases"].as_array().unwrap() {
            let actors = std::array::from_fn(|slot| {
                let input = &case["actors"][slot];
                if input.is_null() {
                    return None;
                }
                let mut actor = PhysicalActor::new(
                    1,
                    Attributes {
                        hp: input["maximum"].as_i64().unwrap() as i32,
                        speed: input["speed"].as_i64().unwrap() as i32,
                        ..Default::default()
                    },
                    Resources {
                        hp: input["hp"].as_i64().unwrap() as i32,
                        qi: 0,
                        mp: 0,
                    },
                );
                actor.vitals.enabled = input["enabled"].as_bool().unwrap();
                actor.vitals.removed = input["removed"].as_bool().unwrap();
                actor.vitals.invulnerable = input["invulnerable"].as_bool().unwrap();
                Some(actor)
            });
            let mut battle = BattleState::new(actors, Opening::Normal, 1, 0);
            for slot in 0..ACTOR_SLOTS {
                let input = &case["actors"][slot];
                if input.is_null() {
                    continue;
                }
                battle.timeline_mut().set_progress(
                    slot,
                    input["ready"].as_i64().unwrap() as i32,
                    input["action"].as_i64().unwrap() as i32,
                    input["preparing"].as_bool().unwrap(),
                );
                battle
                    .timeline_mut()
                    .hold_actor(slot, input["held"].as_bool().unwrap());
            }
            let eligible = std::array::from_fn(|slot| case["eligible"][slot].as_bool().unwrap());
            let actual = attack_default(&battle, eligible);
            assert_eq!(serde_json::json!(actual), case["effective"], "{case}");
        }
    }

    #[test]
    fn pal3a_transformed_ally_is_excluded_from_eligibility_and_defaults() {
        let mut actors = std::array::from_fn(|_| None);
        for (slot, hp, max_hp, mp, max_mp, transformed) in [
            (0, 10, 100, 5, 100, true),   // Nangong Huang (Wolf)
            (1, 80, 100, 90, 100, false), // Wen Hui
            (2, 15, 100, 10, 100, true),  // Wang Pengxu (Peach-Beast)
            (3, 60, 100, 50, 100, false), // Xing Xuan
        ] {
            let mut actor = PhysicalActor::new(
                1,
                Attributes {
                    hp: max_hp,
                    mp: max_mp,
                    speed: 3,
                    ..Default::default()
                },
                Resources { hp, qi: 0, mp },
            );
            actor.vitals.enabled = true;
            actor.transformed = transformed;
            if slot == 0 {
                actor.poison.active[0] = true;
            }
            actors[slot] = Some(actor);
        }
        let mut battle = BattleState::new(actors, Opening::Normal, 1, 0);
        battle.set_game(crate::GameType::PAL3A);

        let elig_single =
            super::super::spell_selection::eligible_for_mode_with_revive(&battle, 1, false);
        let elig_all =
            super::super::spell_selection::eligible_for_mode_with_revive(&battle, 2, false);
        for elig in [elig_single, elig_all] {
            assert!(!elig[0], "transformed slot 0 must not be ally-targetable");
            assert!(elig[1], "human slot 1 must be ally-targetable");
            assert!(!elig[2], "transformed slot 2 must not be ally-targetable");
            assert!(elig[3], "human slot 3 must be ally-targetable");
        }

        // Poisoned transformed slot 0 is skipped; lowest-HP non-transformed ally (slot 3) wins.
        assert_eq!(
            ally_default_with_revive(
                &battle,
                elig_single,
                [true, false, false, false, false],
                false,
            ),
            Some(3)
        );
        // MP-restore item skips transformed slots 0 & 2 despite lower MP ratio; picks slot 3.
        assert_eq!(
            item_ally_default_with_revive(&battle, elig_single, [false; 5], true, false),
            Some(3)
        );
        // Lowest-HP fallback skips transformed slots 0 & 2; picks slot 3.
        assert_eq!(
            ally_default_with_revive(&battle, elig_single, [false; 5], false),
            Some(3)
        );
    }
}
