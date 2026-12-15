use super::native_integer;

#[derive(Debug, Default, Clone, PartialEq)]
pub struct PoisonState {
    /// Native order: wind, thunder, water, fire, earth.
    pub active: [bool; 5],
    pub delay: [i16; 5],
    pub remaining: [i16; 5],
    pub earth_damage: f32,
}

/// Native conditions 6..=13 (`conditions[5..13]`): Attack/Defense/Luck/Speed
/// Up (+25%) and Down (-25%), 5-turn duration, paired mutual cancellation
/// (`0x4f4078..0x4f4165`), and `0x4f37a0`/`0x4f3820`/`0x4f38a0`/`0x4f3920`.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct StatModifiers {
    /// Order: atk_up, atk_down, def_up, def_down, luck_up, luck_down, spd_up, spd_down.
    pub active: [bool; 8],
    pub remaining: [i16; 8],
}

impl StatModifiers {
    pub fn set(&mut self, index: usize, enabled: bool, invulnerable: bool) -> bool {
        if index >= 8 || invulnerable {
            return false;
        }
        let before = (self.active, self.remaining);
        if enabled {
            let pair = index & !1;
            self.active[pair] = false;
            self.active[pair + 1] = false;
            self.remaining[pair] = 0;
            self.remaining[pair + 1] = 0;
            self.active[index] = true;
            self.remaining[index] = 5;
        } else {
            self.active[index] = false;
            self.remaining[index] = 0;
        }
        before != (self.active, self.remaining)
    }

    /// Decrements active turn counters at end of turn; returns true if either
    /// speed modifier (indices 6..=7) expired so the timeline rate refreshes.
    pub fn finish_turn(&mut self, invulnerable: bool) -> bool {
        let mut speed_changed = false;
        for index in 0..8 {
            if !self.active[index] {
                continue;
            }
            self.remaining[index] = self.remaining[index].saturating_sub(1);
            if self.remaining[index] <= 0 && !invulnerable {
                self.active[index] = false;
                self.remaining[index] = 0;
                if index >= 6 {
                    speed_changed = true;
                }
            }
        }
        speed_changed
    }

    /// Native `0x4f37a0`/`0x4f3820`/`0x4f38a0`/`0x4f3920`: `base + fistp(base * ±0.25)`.
    pub fn adjust(base: i32, up: bool, down: bool) -> i32 {
        if up {
            base.wrapping_add(((base as f32) * 0.25_f32).round_ties_even() as i32)
        } else if down {
            base.wrapping_add(((base as f32) * -0.25_f32).round_ties_even() as i32)
        } else {
            base
        }
    }
}

impl PoisonState {
    /// Native 0x4f3e20: invulnerability blocks set AND clear. An existing
    /// poison blocks new poison, without replacing or refreshing its timers.
    pub fn set(&mut self, index: usize, enabled: bool, invulnerable: bool, immune: bool) -> bool {
        if index >= 5 {
            return false;
        }
        if invulnerable || (enabled && self.active.contains(&true)) {
            return false;
        }
        let before = (self.active, self.delay, self.remaining);
        if enabled {
            self.active.fill(false);
            if immune {
                return before != (self.active, self.delay, self.remaining);
            }
        }
        self.active[index] = enabled;
        self.delay[index] = 0;
        self.remaining[index] = 0;
        if enabled {
            (self.delay[index], self.remaining[index]) = match index {
                0 => (3, 5),
                1 => (3, 2),
                2 => (0, 5),
                _ => (0, i16::MAX),
            };
        }
        before != (self.active, self.delay, self.remaining)
    }

    pub fn clear_on_death(&mut self) {
        self.active.fill(false);
        self.delay.fill(0);
        self.remaining.fill(0);
    }

    /// Damage is computed before guard/shield/invulnerability resource gates.
    pub(super) fn damage(&mut self, index: usize, current_hp: i32, maximum_hp: i32) -> i32 {
        match index {
            0 => maximum_hp.wrapping_mul(3).wrapping_div(4).wrapping_neg(),
            1 => maximum_hp.wrapping_div(2).wrapping_neg(),
            2 => current_hp.wrapping_div(2).wrapping_neg(),
            3 => maximum_hp.wrapping_mul(5).wrapping_div(100).wrapping_neg(),
            _ => {
                if self.remaining[index] == i16::MAX {
                    self.earth_damage = (f64::from(maximum_hp) * f64::from(-0.02f32)) as f32;
                }
                native_integer(self.earth_damage)
            }
        }
    }

    pub(super) fn finish_turn(&mut self, index: usize, invulnerable: bool) {
        self.remaining[index] = self.remaining[index].wrapping_sub(1);
        if self.remaining[index] <= 0 {
            self.set(index, false, invulnerable, false);
            // Native timer zeroing is unconditional even if clear was blocked.
            self.remaining[index] = 0;
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PoisonTick {
    pub index: usize,
    pub requested_hp_change: i32,
    pub hp_change: i32,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::openpal3::{
        combat::{
            battle::{BattleState, PhysicalActor},
            timeline::Opening,
        },
        states::stats::{Attributes, Resources},
    };

    fn actor(maximum: i32, hp: i32) -> PhysicalActor {
        PhysicalActor::new(
            20,
            Attributes {
                hp: maximum,
                qi: 100,
                mp: 100,
                ..Default::default()
            },
            Resources { hp, qi: 0, mp: 100 },
        )
    }

    #[test]
    fn existing_poison_cannot_be_replaced_or_refreshed() {
        let mut poison = PoisonState::default();
        assert!(poison.set(0, true, false, false));
        poison.delay[0] = 1;
        let before = poison.clone();
        assert!(!poison.set(3, true, false, false));
        assert!(!poison.set(0, true, false, false));
        assert_eq!(poison, before);
        assert!(poison.set(0, false, false, false));
        assert!(poison.set(3, true, false, false));
    }

    #[test]
    fn wind_waits_three_accepted_turns_then_applies_maximum_hp_damage() {
        let mut roles = std::array::from_fn(|_| None);
        let mut role = actor(100, 100);
        role.poison.set(0, true, false, false);
        roles[0] = Some(role);
        let mut battle = BattleState::new(roles, Opening::PartyReady, 6, 0);
        let rng = *battle.rng();
        for _ in 0..3 {
            assert_eq!(battle.process_poison_turn(0).unwrap()[0].hp_change, 0);
            assert_eq!(battle.actor(0).unwrap().vitals.current.hp, 100);
        }
        assert_eq!(battle.process_poison_turn(0).unwrap()[0].hp_change, -75);
        assert_eq!(battle.process_poison_turn(0).unwrap()[0].hp_change, -25);
        assert!(!battle.actor(0).unwrap().poison.active.contains(&true));
        assert_eq!(*battle.rng(), rng);
    }

    #[test]
    #[ignore = "requires PAL3_POISON_ORACLE"]
    fn original_poison_installs_timers_damage_and_cures_match() {
        use serde::Deserialize;
        #[derive(Deserialize)]
        struct Snapshot {
            active: [u8; 5],
            delay: [i16; 5],
            remaining: [i16; 5],
            earth_bits: u32,
            hp: i32,
            money: i32,
            defending: bool,
            ready: i32,
        }
        #[derive(Deserialize)]
        struct Case {
            slot: usize,
            poison: usize,
            previous: usize,
            enabled: bool,
            invulnerable: bool,
            immune: bool,
            maximum: i32,
            hp: i32,
            defense: bool,
            shield: bool,
            actor_enabled: bool,
            before: Snapshot,
            installed: Snapshot,
            ticks: Vec<Snapshot>,
        }
        #[derive(Deserialize)]
        struct Oracle {
            cases: Vec<Case>,
        }
        let oracle: Oracle = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_POISON_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        assert!(!oracle.cases.is_empty());
        for (index, case) in oracle.cases.iter().enumerate() {
            let mut role = actor(case.maximum, case.hp);
            role.vitals.enabled = case.actor_enabled;
            role.vitals.defending = case.defense;
            role.vitals.money_shield = case.shield;
            if case.previous > 0 {
                role.poison.set(case.previous - 1, true, false, false);
            }
            role.vitals.invulnerable = case.invulnerable;
            role.poison_immune = case.immune;
            let mut roles = std::array::from_fn(|_| None);
            roles[case.slot] = Some(role);
            let mut battle = BattleState::new(roles, Opening::PartyReady, 6, 200);
            battle
                .timeline_mut()
                .set_progress(case.slot, 1000, 0, false);
            let compare = |battle: &BattleState, expected: &Snapshot| {
                let role = battle.actor(case.slot).unwrap();
                assert_eq!(
                    role.poison.active.map(u8::from),
                    expected.active,
                    "flags {index}"
                );
                assert_eq!(role.poison.delay, expected.delay, "delay {index}");
                assert_eq!(
                    role.poison.remaining, expected.remaining,
                    "duration {index}"
                );
                assert_eq!(
                    role.poison.earth_damage.to_bits(),
                    expected.earth_bits,
                    "earth {index}"
                );
                assert_eq!(
                    (
                        role.vitals.current.hp,
                        battle.money(),
                        role.vitals.defending,
                        battle.timeline().meter(case.slot).unwrap().ready
                    ),
                    (
                        expected.hp,
                        expected.money,
                        expected.defending,
                        expected.ready
                    ),
                    "HP {index}"
                );
            };
            compare(&battle, &case.before);
            battle
                .set_poison(case.slot, case.poison - 1, case.enabled)
                .unwrap();
            compare(&battle, &case.installed);
            for expected in &case.ticks {
                battle.process_poison_turn(case.slot).unwrap();
                compare(&battle, expected);
            }
        }
        eprintln!(
            "Compared {} native poison lifecycle traces",
            oracle.cases.len()
        );
    }
}
