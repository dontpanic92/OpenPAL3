use super::{CombatRng, native_integer, timeline::ACTOR_SLOTS};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpellTargets {
    Single(usize),
    Group([bool; ACTOR_SLOTS]),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpellError {
    InvalidActor,
    InvalidTarget,
    UnknownSpell,
    UnknownRole,
    NotOwned,
    InsufficientMp,
    UnsupportedKind,
    UnsupportedResources,
    UnsupportedConditions,
    UnsupportedPrerequisite,
    UnsupportedEquipment,
    UnsupportedBoss,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpellTargetReport {
    pub target: usize,
    pub missed: bool,
    pub hp_change: i32,
    pub poison_changed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpellReport {
    pub targets: Vec<SpellTargetReport>,
    pub qi_change: i32,
    pub mp_change: i32,
}

/// Native 0x4f98b0 case 2, enemy caster branch. Enemy damage uses 0.1+0.05*Lv,
/// FTOL truncation before variance, then restores the base effect's sign.
/// The original enemy branch does not initialize its formation-element locals.
pub fn enemy_spell_delta(level: i32, amount: i16, rng: &mut CombatRng) -> i32 {
    let value = f64::from(amount) * (f64::from(0.1f32) + f64::from(level) * f64::from(0.05f32));
    let truncated =
        if value.is_finite() && (-9223372036854775808.0..9223372036854775808.0).contains(&value) {
            value.trunc() as i64 as i32
        } else {
            0
        };
    let mut magnitude = truncated.wrapping_abs();
    let spread = native_integer((f64::from(magnitude) * f64::from(0.1f32)) as f32).unsigned_abs();
    if spread != 0 {
        let offset = (rng.next_u15() % spread) as i32;
        magnitude = if rng.next_u15() % 1024 >= 512 {
            magnitude.wrapping_add(offset)
        } else {
            magnitude.wrapping_sub(offset)
        };
    }
    if amount <= 0 {
        magnitude.wrapping_neg()
    } else {
        magnitude
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::openpal3::{
        combat::{
            ai::EnemyAiProfile,
            battle::{BattleState, PhysicalActor},
            timeline::Opening,
        },
        loaders::stats::{StatsData, test_data_with_magic},
        states::stats::{Attributes, Resources},
    };
    use fileformats::pal3::gdb::MagicDefinition;

    fn actor(level: i32) -> PhysicalActor {
        PhysicalActor::new(
            level,
            Attributes {
                hp: 10000,
                qi: 100,
                mp: 100,
                speed: 3,
                ..Default::default()
            },
            Resources {
                hp: 10000,
                qi: 100,
                mp: 100,
            },
        )
    }

    fn definition(id: u32, mode: u8) -> MagicDefinition {
        let mut spell = MagicDefinition {
            id,
            kind: 2,
            target_mode: mode,
            mp_cost: 20,
            prerequisite: -1,
            base_effect: -25,
            ..Default::default()
        };
        spell.resource_amounts[0] = -25;
        spell
    }

    #[test]
    fn moving_single_target_misses_but_spends_cost_once() {
        let data = test_data_with_magic(&[definition(208, 3)]);
        let profile = EnemyAiProfile {
            role_id: 7307,
            spells: [208, 0, 0, 0],
            uses_items: false,
        };
        let mut actors = std::array::from_fn(|_| None);
        actors[0] = Some(actor(20));
        actors[5] = Some(actor(20));
        let mut state = BattleState::new(actors, Opening::EnemiesReady, 6, 200);
        let before = *state.rng();
        let mut rest = [true; ACTOR_SLOTS];
        rest[0] = false;
        let report = state
            .resolve_enemy_spell(5, &profile, 208, SpellTargets::Single(0), rest, &data)
            .unwrap();
        assert!(report.targets[0].missed);
        assert_eq!(report.targets[0].hp_change, 0);
        assert_eq!(report.mp_change, -20);
        assert_eq!(*state.rng(), before);
        assert_eq!(state.actor(0).unwrap().vitals.current.hp, 10000);
    }

    #[test]
    fn unsupported_status_and_insufficient_raw_mp_reject_atomically() {
        let mut poison = definition(207, 3);
        poison.resource_amounts[0] = 0;
        poison.conditions[5] = 1;
        let data = test_data_with_magic(&[poison, definition(208, 3)]);
        let profile = EnemyAiProfile {
            role_id: 706,
            spells: [207, 208, 0, 0],
            uses_items: false,
        };
        let mut actors = std::array::from_fn(|_| None);
        actors[0] = Some(actor(20));
        let mut caster = actor(20);
        caster.vitals.current.mp = 19;
        caster.vitals.mp_discount_percent = 100.0;
        actors[5] = Some(caster);
        let mut state = BattleState::new(actors, Opening::EnemiesReady, 6, 200);
        let before = *state.rng();
        assert_eq!(
            state.resolve_enemy_spell(
                5,
                &profile,
                207,
                SpellTargets::Single(0),
                [true; ACTOR_SLOTS],
                &data
            ),
            Err(SpellError::UnsupportedConditions)
        );
        assert_eq!(
            state.resolve_enemy_spell(
                5,
                &profile,
                208,
                SpellTargets::Single(0),
                [true; ACTOR_SLOTS],
                &data
            ),
            Err(SpellError::InsufficientMp)
        );
        assert_eq!(*state.rng(), before);
        assert_eq!(state.actor(5).unwrap().vitals.current.mp, 19);
        assert_eq!(state.actor(0).unwrap().vitals.current.hp, 10000);
    }

    #[test]
    fn poison_spell_has_no_immediate_damage_but_real_accepted_turn_damage() {
        let mut spell = definition(207, 3);
        spell.base_effect = 0;
        spell.resource_amounts[0] = 0;
        spell.conditions[0] = 1;
        let data = test_data_with_magic(&[spell]);
        let profile = EnemyAiProfile {
            role_id: 706,
            spells: [207, 215, 0, 0],
            uses_items: false,
        };
        let mut target = actor(20);
        target.vitals.maximum.hp = 100;
        target.vitals.current.hp = 100;
        let mut roles = std::array::from_fn(|_| None);
        roles[0] = Some(target);
        roles[5] = Some(actor(20));
        let mut battle = BattleState::new(roles, Opening::EnemiesReady, 6, 200);
        let report = battle
            .resolve_enemy_spell(
                5,
                &profile,
                207,
                SpellTargets::Single(0),
                [true; ACTOR_SLOTS],
                &data,
            )
            .unwrap();
        assert!(report.targets[0].poison_changed);
        assert_eq!(report.targets[0].hp_change, 0);
        assert_eq!(report.mp_change, -20);
        for _ in 0..3 {
            battle.process_poison_turn(0).unwrap();
        }
        assert_eq!(battle.actor(0).unwrap().vitals.current.hp, 100);
        battle.process_poison_turn(0).unwrap();
        assert_eq!(battle.actor(0).unwrap().vitals.current.hp, 25);
        battle.process_poison_turn(0).unwrap();
        assert_eq!(battle.actor(0).unwrap().vitals.current.hp, 0);
        assert!(!battle.actor(0).unwrap().poison.active.contains(&true));
    }

    #[test]
    #[ignore = "requires PAL3_POISON_ORACLE and original assets"]
    fn native_poison_spell_flags_timers_and_costs_match() {
        use common::store_ext::StoreExt2;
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
            spell_id: u32,
            previous: usize,
            invulnerable: bool,
            immune: bool,
            moving: bool,
            hp: i32,
            result: Snapshot,
            mp: i32,
            seed: u32,
            draws: u32,
        }
        #[derive(Deserialize)]
        struct Oracle {
            spells: Vec<Case>,
        }
        let vfs = packfs::init_virtual_fs(std::env::var("PAL3_ASSET_PATH").unwrap(), None);
        let data = StatsData::load(
            &vfs.read_to_end("/basedata/basedata/cbdata/PAL3_Softstar.gdb")
                .unwrap(),
            &vfs.read_to_end_from_gbk("/basedata/basedata/datascript/combat.ini")
                .unwrap(),
        )
        .unwrap();
        let oracle: Oracle = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_POISON_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        assert!(!oracle.spells.is_empty());
        for (index, case) in oracle.spells.iter().enumerate() {
            let mut target = actor(20);
            target.vitals.maximum.hp = 100;
            target.vitals.current.hp = case.hp;
            target.vitals.enabled = case.hp > 0;
            target.vitals.current.qi = 0;
            if case.previous > 0 {
                target.poison.set(case.previous - 1, true, false, false);
            }
            target.vitals.invulnerable = case.invulnerable;
            target.poison_immune = case.immune;
            let before = target.poison.clone();
            let mut roles = std::array::from_fn(|_| None);
            roles[0] = Some(target);
            roles[5] = Some(actor(20));
            let mut battle = BattleState::new(roles, Opening::EnemiesReady, 6, 200);
            let profile = EnemyAiProfile {
                role_id: 706,
                spells: [207, 215, 0, 0],
                uses_items: false,
            };
            let mut rest = [true; ACTOR_SLOTS];
            rest[0] = !case.moving;
            let report = battle
                .resolve_enemy_spell(
                    5,
                    &profile,
                    case.spell_id,
                    SpellTargets::Single(0),
                    rest,
                    &data,
                )
                .unwrap();
            let target = battle.actor(0).unwrap();
            assert_eq!(
                target.poison.active.map(u8::from),
                case.result.active,
                "spell flags {index}"
            );
            assert_eq!(
                target.poison.delay, case.result.delay,
                "spell delay {index}"
            );
            assert_eq!(
                target.poison.remaining, case.result.remaining,
                "spell duration {index}"
            );
            assert_eq!(target.poison.earth_damage.to_bits(), case.result.earth_bits);
            assert_eq!(
                (
                    target.vitals.current.hp,
                    battle.money(),
                    target.vitals.defending,
                    battle.timeline().meter(0).unwrap().ready
                ),
                (
                    case.result.hp,
                    case.result.money,
                    case.result.defending,
                    case.result.ready
                )
            );
            assert_eq!(report.targets[0].poison_changed, target.poison != before);
            assert_eq!(
                (
                    battle.actor(5).unwrap().vitals.current.mp,
                    battle.rng().state(),
                    battle.rng().draws()
                ),
                (case.mp, case.seed, case.draws),
                "spell cost/RNG {index}"
            );
        }
        eprintln!(
            "Compared {} complete native poison spell actions",
            oracle.spells.len()
        );
    }

    #[test]
    #[ignore = "requires PAL3_SPELL_EFFECT_ORACLE and original assets"]
    fn original_enemy_spell_effects_match_hp_costs_interruptions_and_rng() {
        use common::store_ext::StoreExt2;
        use serde::Deserialize;
        #[derive(Deserialize)]
        struct ActorResult {
            slot: usize,
            hp: i32,
            qi: i32,
            mp: i32,
            defending: bool,
            preparing: bool,
            ready: i32,
            action: i32,
        }
        #[derive(Deserialize)]
        struct ResultState {
            actors: Vec<ActorResult>,
            money: i32,
            seed: u32,
            draws: u32,
            returned: u8,
        }
        #[derive(Deserialize)]
        struct Case {
            spell_id: u32,
            source: usize,
            level: i32,
            seed: u32,
            variant: String,
            discount: f32,
            formation: i32,
            mode: u8,
            result: ResultState,
        }
        #[derive(Deserialize)]
        struct Oracle {
            cases: Vec<Case>,
        }
        let vfs = packfs::init_virtual_fs(std::env::var("PAL3_ASSET_PATH").unwrap(), None);
        let data = StatsData::load(
            &vfs.read_to_end("/basedata/basedata/cbdata/PAL3_Softstar.gdb")
                .unwrap(),
            &vfs.read_to_end_from_gbk("/basedata/basedata/datascript/combat.ini")
                .unwrap(),
        )
        .unwrap();
        let oracle: Oracle = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_SPELL_EFFECT_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        assert!(!oracle.cases.is_empty());
        for (index, case) in oracle.cases.iter().enumerate() {
            let mut actors = std::array::from_fn(|_| None);
            for slot in [0, 4, case.source] {
                actors[slot] = Some(actor(case.level));
            }
            let target = actors[0].as_mut().unwrap();
            match case.variant.as_str() {
                "defending" => target.vitals.defending = true,
                "shield" => target.vitals.money_shield = true,
                "lethal" => target.vitals.current.hp = 1,
                "invulnerable" => target.vitals.invulnerable = true,
                "disabled" => {
                    target.vitals.current.hp = 0;
                    target.vitals.enabled = false;
                }
                "removed" => target.vitals.removed = true,
                _ => {}
            }
            actors[case.source]
                .as_mut()
                .unwrap()
                .vitals
                .mp_discount_percent = case.discount;
            let mut state = BattleState::new(actors, Opening::EnemiesReady, case.seed, 200);
            for slot in [0, 4, case.source] {
                let preparing =
                    slot == 0 && matches!(case.variant.as_str(), "preparing" | "ready_action");
                let action = if preparing {
                    if case.variant == "ready_action" {
                        11500
                    } else {
                        500
                    }
                } else {
                    0
                };
                state
                    .timeline_mut()
                    .set_progress(slot, 1000, action, preparing);
            }
            let profile = EnemyAiProfile {
                role_id: 701,
                spells: [case.spell_id, 0, 0, 0],
                uses_items: false,
            };
            let mut rest = [true; ACTOR_SLOTS];
            rest[0] = case.variant != "moving";
            let targets = if case.mode == 3 {
                SpellTargets::Single(0)
            } else {
                let mut mask = [false; ACTOR_SLOTS];
                mask[0] = true;
                mask[4] = true;
                SpellTargets::Group(mask)
            };
            let report = state
                .resolve_enemy_spell(case.source, &profile, case.spell_id, targets, rest, &data)
                .unwrap();
            assert_eq!(case.result.returned, 1);
            // The original enemy branch ignores formation, including these
            // controlled nonzero slots; only the party-caster branch uses it.
            let _ = case.formation;
            assert_eq!(report.targets.len(), if case.mode == 3 { 1 } else { 2 });
            let caster = case
                .result
                .actors
                .iter()
                .find(|actor| actor.slot == case.source)
                .unwrap();
            assert_eq!(
                (report.qi_change, report.mp_change),
                (caster.qi - 100, caster.mp - 100)
            );
            assert_eq!(
                (state.money(), state.rng().state(), state.rng().draws()),
                (case.result.money, case.result.seed, case.result.draws),
                "spell RNG {index}"
            );
            for expected in &case.result.actors {
                let actor = state.actor(expected.slot).unwrap();
                let meter = state.timeline().meter(expected.slot).unwrap();
                assert_eq!(
                    (
                        actor.vitals.current.hp,
                        actor.vitals.current.qi,
                        actor.vitals.current.mp,
                        actor.vitals.defending,
                        meter.preparing,
                        meter.ready,
                        meter.action
                    ),
                    (
                        expected.hp,
                        expected.qi,
                        expected.mp,
                        expected.defending,
                        expected.preparing,
                        expected.ready,
                        expected.action
                    ),
                    "spell actor {index}:{}",
                    expected.slot
                );
            }
        }
        eprintln!(
            "Compared {} complete native HP-only spell actions",
            oracle.cases.len()
        );
    }
}
