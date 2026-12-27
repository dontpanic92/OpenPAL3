use super::{
    CombatRng,
    ai::EnemyAiProfile,
    battle::{AttackPattern, BattleState, PhysicalActor},
    encounters::EncounterApproach,
    loot::StealPool,
    sword::MagicSwordCharge,
    timeline::{ACTOR_SLOTS, Opening},
};
use crate::openpal3::{
    loaders::stats::StatsData,
    states::{
        magic::MagicState,
        party::PartyState,
        stats::{Attributes, Resources, StatsState},
    },
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SetupError {
    UnknownRole(u32),
    UnknownEquipment(u32),
    UnsupportedBoss,
}

/// Scalar combat-entry state, before arena/presentation and death-animation setup.
/// `new` accepts runtime slot order and an already resolved opening. `ordinary`
/// accepts a generated formation and approach, then shuffles and rolls the opening.
/// Unsupported equipment remains marked and cannot enter physical execution.
pub struct BattleSetup {
    pub battle: BattleState,
    pub enemy_profiles: [Option<EnemyAiProfile>; 6],
    pub formation_slots: [Option<u8>; ACTOR_SLOTS],
}

enum SetupOpening {
    Fixed(Opening),
    Ordinary(EncounterApproach),
}

impl BattleSetup {
    pub fn new(
        party: &PartyState,
        stats: &StatsState,
        magic: &MagicState,
        data: &StatsData,
        enemies: [Option<u32>; 6],
        opening: Opening,
        rng: CombatRng,
        money: i32,
    ) -> Result<Self, SetupError> {
        Self::build(
            party,
            stats,
            magic,
            data,
            enemies,
            SetupOpening::Fixed(opening),
            rng,
            money,
        )
    }

    /// Native ordinary entry: shuffle first, then weapon draws, opening roll,
    /// and timeline initialization. The EXE CRT formation stream is separate.
    pub fn ordinary(
        party: &PartyState,
        stats: &StatsState,
        magic: &MagicState,
        data: &StatsData,
        mut enemies: [Option<u32>; 6],
        approach: EncounterApproach,
        mut rng: CombatRng,
        money: i32,
    ) -> Result<Self, SetupError> {
        shuffle_enemy_slots(&mut enemies, &mut rng);
        Self::build(
            party,
            stats,
            magic,
            data,
            enemies,
            SetupOpening::Ordinary(approach),
            rng,
            money,
        )
    }

    fn build(
        party: &PartyState,
        stats: &StatsState,
        magic: &MagicState,
        data: &StatsData,
        enemies: [Option<u32>; 6],
        opening: SetupOpening,
        mut rng: CombatRng,
        money: i32,
    ) -> Result<Self, SetupError> {
        let mut actors = std::array::from_fn(|_| None);
        let mut formation_slots = [None; ACTOR_SLOTS];
        let mut enemy_profiles = std::array::from_fn(|_| None);
        let mut enemy_initial_conditions = [[false; 23]; 6];
        let mut party_stealth_ornament = [false; 5];
        for (index, id) in enemies.into_iter().enumerate() {
            let Some(id) = id else { continue };
            let definition = data.combat_role(id).ok_or(SetupError::UnknownRole(id))?;
            enemy_initial_conditions[index] = definition.initial_conditions;
            let actor = build_enemy_actor(definition, id, data.game());
            actors[5 + index] = Some(actor);
            formation_slots[5 + index] = Some(index as u8 + 1);
            enemy_profiles[index] = Some(EnemyAiProfile::from_role(definition));
        }
        // Native PAL3 `0x4ed8c0` falls back to `6603` for all 5 roles;
        // native PAL3A `0x4df935..0x4df9a3` falls back to per-role weapons
        // `[82110, 82209, 82310, 82402, 82508]`.
        for role in 0..5 {
            let character = stats.character(role as i32).unwrap();
            let weapon_id =
                character.equipment()[5].unwrap_or_else(|| fallback_weapon_id(data.game(), role));
            let weapon = data
                .item(weapon_id)
                .ok_or(SetupError::UnknownEquipment(weapon_id))?;
            let mut pattern = if data.game() == crate::GameType::PAL3A {
                // Native PAL3A `0x4df9de..0x4dfa42` (`0x4dfade` jump table):
                // subtype 0 rolls 30% (`+0x289` row vs `+0x28a` column/reach-back);
                // subtypes 2, 10 set `+0x289` only; subtypes 4, 9 set `+0x28a` (`can_reach_back`);
                // subtypes 1, 3, 5, 6, 7, 8 clear all flags.
                match weapon.subtype {
                    0 => {
                        if rng.next_u15() % 1024 < 307 {
                            AttackPattern::Row
                        } else {
                            rng.next_u15();
                            AttackPattern::Column
                        }
                    }
                    2 | 10 => AttackPattern::Row,
                    4 | 9 => AttackPattern::Column,
                    _ => AttackPattern::Single,
                }
            } else {
                // Native PAL3 `0x4eda07..0x4edac3` (`0x4edc1c` jump table):
                // subtype 0 rolls 30% (`+0x289` vs `+0x28a`);
                // subtypes 1, 3 set `+0x28a` (`can_reach_back`); subtypes 4, 7 set `+0x289` only.
                match weapon.subtype {
                    0 => {
                        if rng.next_u15() % 1024 < 307 {
                            AttackPattern::Row
                        } else {
                            rng.next_u15();
                            AttackPattern::Column
                        }
                    }
                    1 | 3 => AttackPattern::Column,
                    4 | 7 => AttackPattern::Row,
                    _ => AttackPattern::Single,
                }
            };
            if data.game() != crate::GameType::PAL3A && role == 0 {
                // Native PAL3 `0x4edacc..0x4edb13`: Jingtian always sets `+0x28a = 1, +0x289 = 0`.
                pattern = AttackPattern::Column;
            }
            if !party.contains(role as i32) {
                continue;
            }
            let mut actor = PhysicalActor::new(
                character.level(),
                stats.attributes(role as i32, data).unwrap(),
                character.current(),
            );
            if data.game() == crate::GameType::PAL3A {
                actor.vitals.track_party_losses();
            }
            actor.experience = character.experience();
            // Native 0x4ed3d8..0x4ed40e: copy persistent party poisons directly into battle flags.
            for (index, &value) in character.poisons().iter().enumerate() {
                actor.poison.active[index] = value != 0;
            }
            actor.attack_pattern = pattern;
            actor.reduced_pattern = pattern != AttackPattern::Single;
            actor.can_reach_back = pattern == AttackPattern::Column;
            actor.hit_divisor = weapon.hit_divisor.max(1);
            actor.weapon_subtype = weapon.subtype;
            actor.magic_sword =
                data.game() != crate::GameType::PAL3A && role == 0 && weapon.id == 6603;
            if actor.magic_sword {
                let (spell_id, gain) = stats.magic_sword_charge_config();
                actor.magic_sword_charge = Some(MagicSwordCharge::new(spell_id, gain));
            }
            for (slot, id) in character.equipment().iter().enumerate() {
                let item = if slot == 5 {
                    Some(weapon)
                } else {
                    id.map(|id| data.item(id).ok_or(SetupError::UnknownEquipment(id)))
                        .transpose()?
                };
                let Some(item) = item else { continue };
                for (element, &flag) in item.elements.iter().enumerate() {
                    if slot == 5 {
                        actor.element_table[element] |= u32::from(flag) << 16;
                    } else {
                        actor.element_table[element] += u32::from(flag);
                    }
                }
                // 0x4edf10 + 0x4ee430 apply passive percentages, regen, poison
                // immunity (`conditions[25]`), and `use_kind` 20..=24 to
                // non-weapon slots only.
                if slot != 5 {
                    actor.vitals.qi_discount_percent += f32::from(item.combat_percentages[0]);
                    actor.vitals.mp_discount_percent += f32::from(item.combat_percentages[1]);
                    actor.critical_bonus_percent += f32::from(item.combat_percentages[2]);
                    actor.throw_hit_bonus_percent += f32::from(item.combat_percentages[3]);
                    actor.hp_regen_percent += f32::from(item.amounts[0]);
                    actor.qi_regen_percent += f32::from(item.amounts[1]);
                    actor.mp_regen_percent += f32::from(item.amounts[2]);
                    if item.conditions[25] != 0 {
                        actor.poison_immune = true;
                    }
                    match item.use_kind {
                        20 => actor.experience_bonus_percent += 5.0,
                        // Native PAL3 `0x4ee476..0x4ee4d0` / PAL3A `0x4e01e3..0x4e022a`:
                        // `case 21` has no `break` and falls through into `case 22` (+10% item heal).
                        21 => {
                            actor.experience_bonus_percent += 15.0;
                            actor.money_bonus_percent += 5.0;
                            actor.item_heal_bonus_percent += 10.0;
                        }
                        22 => actor.item_heal_bonus_percent += 10.0,
                        23 => actor.steal_chance_percent += 5,
                        24 => actor.experience_bonus_percent += 20.0,
                        _ => {}
                    }
                } else {
                    for (index, (&flag, &amount)) in item
                        .weapon_condition_flags
                        .iter()
                        .zip(&item.conditions)
                        .take(actor.weapon_on_hit_chances.len())
                        .enumerate()
                    {
                        if flag && amount > 0 {
                            actor.weapon_on_hit_chances[index] = amount;
                        }
                    }
                }
            }
            // Native PAL3 `0x4ee390..0x4ee405`: 5-piece money-shield set (`+0x2bc`),
            // counter ornament `8110` (`+0x2bd`), and stealth ornament `8114`.
            // Native PAL3A `0x4e014c..0x4e015e`: counter ornament `8108` (`0x1fac`, `+0x2c1`).
            let equip = character.equipment();
            if data.game() != crate::GameType::PAL3A {
                if equip[0] == Some(80015)
                    && equip[1] == Some(84018)
                    && equip[2] == Some(83012)
                    && ((equip[3] == Some(8153) && equip[4] == Some(8154))
                        || (equip[3] == Some(8154) && equip[4] == Some(8153)))
                {
                    actor.money_shield_set = true;
                }
                if equip[3] == Some(8110) || equip[4] == Some(8110) {
                    actor.counter = true;
                }
                if equip[3] == Some(8114) || equip[4] == Some(8114) {
                    party_stealth_ornament[role] = true;
                }
            } else if equip[3] == Some(8108) || equip[4] == Some(8108) {
                actor.counter = true;
            }
            formation_slots[role] = party.formation_slot(role as i32);
            actor.formation = i32::from(formation_slots[role].unwrap());
            actor.ai = party.strategies[role];
            actors[role] = Some(actor);
        }
        let opening = match opening {
            SetupOpening::Fixed(opening) => opening,
            SetupOpening::Ordinary(approach) => approach.roll(&mut rng),
        };
        let mut battle = BattleState::with_rng(actors, opening, rng, money)
            .with_party_magic(magic.clone())
            .with_combined_actions(data);
        battle.set_game(data.game());
        // Native 0x4ed5fa..0x4ed61f: apply enemy initial conditions `1..=23` via `0x4f3e20`.
        for (index, flags) in enemy_initial_conditions.iter().enumerate() {
            for (cond_idx, &enabled) in flags.iter().enumerate() {
                if enabled {
                    battle.apply_native_state(5 + index, (cond_idx + 1) as u8);
                }
            }
        }
        // Native 0x512fa2..0x513042 (`CBSystem::Begin`): ornament `8114` (`0x1fb2`)
        // rolls a 10% (`102 / 1024`) chance at battle start to apply Hidden (`state 23`).
        for (role, has_ornament) in party_stealth_ornament.into_iter().enumerate() {
            if has_ornament && battle.rng_mut().next_u15() % 1024 < 102 {
                battle.apply_native_state(role, 23);
            }
        }
        Ok(Self {
            battle,
            enemy_profiles,
            formation_slots,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FormationError {
    TooManyEnemies,
    EmptyPalette,
}

/// Native 0x4118d0/0x569020 ordinary formation, before combat slot shuffling.
/// The caller supplies the EXE CRT stream, not the separate combat RNG.
pub fn generate_ordinary_enemy_slots(
    count: u8,
    palette: [u32; 3],
    crt_seed: &mut u32,
) -> Result<[Option<u32>; 6], FormationError> {
    if count > 6 {
        return Err(FormationError::TooManyEnemies);
    }
    let mut choices = [0; 3];
    let mut choice_count = 0;
    for id in palette.into_iter().filter(|&id| id != 0) {
        choices[choice_count] = id;
        choice_count += 1;
    }
    if count != 0 && choice_count == 0 {
        return Err(FormationError::EmptyPalette);
    }
    let mut rng = CombatRng::new(*crt_seed);
    let mut enemies = [None; 6];
    for slot in &mut enemies[..usize::from(count)] {
        *slot = Some(choices[rng.next_u15() as usize % choice_count]);
    }
    *crt_seed = rng.state();
    Ok(enemies)
}

/// Native 0x4ed170 ordinary-encounter permutation: 100 pairs of slot draws,
/// including empty slots and self-swaps. Scripted/fixed formations skip it.
pub fn shuffle_enemy_slots(enemies: &mut [Option<u32>; 6], rng: &mut CombatRng) {
    for _ in 0..100 {
        let left = (rng.next_u15() % 6) as usize;
        let right = (rng.next_u15() % 6) as usize;
        enemies.swap(left, right);
    }
}

/// Native PAL3 `0x4ed9a3` (`6603`) and PAL3A `0x4df94f..0x4df989` per-role
/// fallback weapons when a character enters combat with no weapon equipped.
pub(crate) fn fallback_weapon_id(game: crate::GameType, role: usize) -> u32 {
    if game == crate::GameType::PAL3A {
        const PAL3A_FALLBACK_WEAPONS: [u32; 5] = [82110, 82209, 82310, 82402, 82508];
        PAL3A_FALLBACK_WEAPONS[role]
    } else {
        6603
    }
}

pub(crate) fn build_enemy_actor(
    definition: &fileformats::pal3::gdb::RoleDefinition,
    id: u32,
    game: crate::GameType,
) -> PhysicalActor {
    let [
        hp,
        qi,
        mp,
        attack,
        defense,
        speed,
        luck,
        water,
        fire,
        wind,
        thunder,
        earth,
    ] = definition.attributes;
    let mut actor = PhysicalActor::new(
        definition.level,
        Attributes {
            hp,
            qi,
            mp,
            attack,
            defense,
            speed,
            luck,
            elements: [water, fire, wind, thunder, earth],
        },
        Resources { hp, qi, mp },
    );
    actor.normal_attack = definition.normal_attack;
    actor.experience = definition.experience;
    actor.role_id = Some(id);
    actor.is_boss = definition.model.starts_with(['B', 'b']);
    actor.qi_gain = definition.qi_gain;
    actor.poison_immune = definition.status_immune || definition.model.starts_with(['B', 'b']);
    actor.turn_escape_chance = definition.turn_escape_chance as i32;
    actor.steal_pool = StealPool {
        money: i32::from(definition.stealable_money),
        item_id: definition.stealable_item,
        item_count: i32::from(definition.stealable_item_count),
    };
    // Native PAL3 `0x4ed8db..0x4ed988`: `916..=923 | 926..=928` (`+0x28a`: `918..=920 | 923 | 928`).
    // Native PAL3A `0x4df897..0x4df917`: also includes `930..=933` (`+0x28a`: adds `930..=932`).
    actor.reduced_pattern = if game == crate::GameType::PAL3A {
        matches!(actor.normal_attack, 916..=923 | 926..=928 | 930..=933)
    } else {
        matches!(actor.normal_attack, 916..=923 | 926..=928)
    };
    actor.can_reach_back = if game == crate::GameType::PAL3A {
        matches!(actor.normal_attack, 918..=920 | 923 | 928 | 930..=932)
    } else {
        matches!(actor.normal_attack, 918..=920 | 923 | 928)
    };
    actor.attack_pattern = if actor.can_reach_back {
        AttackPattern::Column
    } else if actor.reduced_pattern {
        AttackPattern::Row
    } else {
        AttackPattern::Single
    };
    actor.element_table = definition.attack_elements.map(|value| {
        let value = value as u32;
        (value << 16) | value
    });
    actor
}

#[cfg(test)]
mod tests {
    use super::*;
    use common::store_ext::StoreExt2;
    use serde::Deserialize;

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH and PAL3A_ASSET_PATH"]
    fn shipped_weapons_select_retail_normal_attack_patterns() {
        use AttackPattern::{Column, Row, Single};

        for (game, asset_path, database, weapons, alternate) in [
            (
                crate::GameType::PAL3,
                "PAL3_ASSET_PATH",
                "PAL3_Softstar.gdb",
                [
                    (6603, Column),
                    (82201, Single),
                    (82111, Row),
                    (82301, Column),
                    (82007, Column),
                ],
                (6601, Column),
            ),
            (
                crate::GameType::PAL3A,
                "PAL3A_ASSET_PATH",
                "PAL3A_Softstar.gdb",
                [
                    (82110, Row),
                    (82209, Column),
                    (82301, Single),
                    (82409, Row),
                    (82508, Column),
                ],
                (82101, Single),
            ),
        ] {
            let vfs = packfs::init_virtual_fs(std::env::var(asset_path).unwrap(), None);
            let bytes = vfs
                .read_to_end(format!("/basedata/basedata/cbdata/{database}"))
                .unwrap();
            let combat = vfs
                .read_to_end_from_gbk("/basedata/basedata/datascript/combat.ini")
                .unwrap();
            let data = StatsData::load_for_game(&bytes, &combat, game).unwrap();
            let mut party = PartyState::default();
            let mut stats = StatsState::default();
            for (role, (id, _)) in weapons.into_iter().enumerate() {
                party.set_in_team(role as i32, true);
                for slot in 0..5 {
                    stats.set_equipment(role as i32, slot, None, &data);
                }
                stats.set_equipment(role as i32, 5, Some(id), &data);
            }
            for (role_zero_weapon, role_zero_pattern) in [weapons[0], alternate] {
                stats.set_equipment(0, 5, Some(role_zero_weapon), &data);
                let battle = BattleSetup::new(
                    &party,
                    &stats,
                    &MagicState::default(),
                    &data,
                    [None; 6],
                    Opening::PartyReady,
                    CombatRng::new(1),
                    0,
                )
                .unwrap()
                .battle;
                for (role, (_, expected)) in weapons.into_iter().enumerate() {
                    let actor = battle.actor(role).unwrap();
                    let expected = if role == 0 {
                        role_zero_pattern
                    } else {
                        expected
                    };
                    assert_eq!(actor.attack_pattern, expected, "{game:?} slot {role}");
                    assert_eq!(actor.magic_sword, role == 0 && role_zero_weapon == 6603);
                }
            }
        }
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH"]
    fn shipped_pal3_sword_purification_changes_saved_stats_and_battle_release() {
        use crate::openpal3::{
            menu_state::Pal3MenuState, states::persistent_state::PersistentState,
        };
        use std::{cell::RefCell, rc::Rc};

        let vfs = packfs::init_virtual_fs(std::env::var("PAL3_ASSET_PATH").unwrap(), None);
        let database = vfs
            .read_to_end("/basedata/basedata/cbdata/PAL3_Softstar.gdb")
            .unwrap();
        let combat_ini = vfs
            .read_to_end_from_gbk("/basedata/basedata/datascript/combat.ini")
            .unwrap();
        let data = Rc::new(StatsData::load(&database, &combat_ini).unwrap());
        let mut state = PersistentState::new("OpenPAL3".into());
        state.stats_mut().set_jingtian_weapon(6603, &data);
        state.add_item(6408, 3, &data);
        state.add_item(82007, 2, &data);
        state.add_item(84001, 1, &data);
        state.add_item(84002, 5, &data);
        state.add_item(8107, 1, &data);
        let base = state.stats().attributes(0, &data).unwrap();
        assert_eq!(state.stats().magic_sword_charge_config(), (2224, 10));
        let battle = |state: &PersistentState| {
            let mut setup = BattleSetup::new(
                state.party(),
                state.stats(),
                state.magic(),
                &data,
                [Some(701), None, None, None, None, None],
                Opening::PartyReady,
                CombatRng::new(6),
                0,
            )
            .unwrap();
            setup
                .battle
                .set_magic_sword_cultivation(state.sword_cultivation_count());
            let enemy = setup.battle.actor_mut_for_test(5).unwrap();
            enemy.vitals.maximum.hp = 1000;
            enemy.vitals.current.hp = 1000;
            setup.battle
        };

        let state = Rc::new(RefCell::new(state));
        let menu = Pal3MenuState::create(state.clone(), Some(data.clone()));
        assert!(menu.sword_purify_start(2, true));
        assert!(menu.sword_stock_add(82007));
        assert!(menu.sword_stock_add(82007));
        assert!(menu.sword_stock_add(84001));
        // GDB category 10 is the ornament tab, not a smelting record.
        assert_eq!(menu.sword_stock_item(3, 0), 8107);
        assert!(menu.sword_stock_add(8107));
        assert!(menu.sword_purify_confirm());
        let host = menu.inner::<Pal3MenuState>();
        assert_eq!(
            host.sword_purification_preview().as_deref(),
            Some("      属性   雷\n同步率 9\n      攻     88\n      武器技 残影剑")
        );
        assert_eq!(
            state.borrow().stats().magic_sword_charge_config(),
            (2224, 10)
        );
        assert_eq!(menu.sword_purify_result(2, true, 0), 0);
        {
            let state = state.borrow();
            let stats = state.stats();
            let first = stats.attributes(0, &data).unwrap();
            assert_eq!(first.attack - base.attack, 88 - 35);
            assert_eq!(
                first.elements,
                [
                    base.elements[0],
                    base.elements[1],
                    base.elements[2] - 1,
                    base.elements[3] + 1,
                    base.elements[4],
                ]
            );
            assert_eq!(stats.magic_sword_charge_config(), (2224, 9));
            let mut battle = battle(&state);
            for _ in 0..23 {
                battle.advance_magic_sword_charge(0);
            }
            assert_eq!(battle.resolve_magic_sword(0, &data).unwrap().skill_id, 2224);
            assert!((836..=864).contains(&battle.actor(5).unwrap().vitals.current.hp));
        }

        assert!(menu.sword_purify_start(2, false));
        for _ in 0..5 {
            assert!(menu.sword_stock_add(84002));
        }
        assert!(menu.sword_purify_confirm());
        let preview = format!(
            "      属性   雷\n同步率 10\n      攻     70\n      武器技 {}",
            data.magic(2202).unwrap().name
        );
        assert_eq!(
            host.sword_purification_preview().as_deref(),
            Some(preview.as_str())
        );
        assert_eq!(menu.sword_purify_result(2, false, 1), 1);
        assert_eq!(
            state.borrow().stats().magic_sword_charge_config(),
            (2224, 9)
        );
        assert!(menu.sword_purify_confirm());
        assert_eq!(
            host.sword_purification_preview().as_deref(),
            Some(preview.as_str())
        );
        assert_eq!(menu.sword_purify_result(2, false, 0), 0);
        assert!(state.borrow().sword_cultivation(2, 0));
        assert_eq!(state.borrow().inventory().quantity(6408), 1);

        let save = serde_json::to_string(&*state.borrow()).unwrap();
        let restored: PersistentState = serde_json::from_str(&save).unwrap();
        let mut battle = battle(&restored);
        let actor = battle.actor(0).unwrap();
        assert_eq!(actor.effective_attack() - base.attack, 70 - 35);
        assert_eq!(
            actor.attributes.elements[2..4],
            [base.elements[2] - 1, base.elements[3] + 1]
        );
        assert_eq!(
            actor.magic_sword_charge,
            Some(MagicSwordCharge::new(2202, 10))
        );
        for _ in 0..19 {
            battle.advance_magic_sword_charge(0);
        }
        assert!(battle.validate_magic_sword(0, &data).is_err());
        battle.advance_magic_sword_charge(0);
        let report = battle.resolve_magic_sword(0, &data).unwrap();
        assert_eq!(report.skill_id, 2202);
        assert_eq!(report.targets.len(), 1);
        assert!((869..=891).contains(&battle.actor(5).unwrap().vitals.current.hp));
        assert_eq!(
            battle.actor(0).unwrap().magic_sword_charge.unwrap().charge,
            0.
        );
    }

    #[test]
    fn setup_binds_the_combined_attack_catalog_to_live_commands() {
        use crate::openpal3::{
            combat::commands::{BattleCommands, CommandError},
            states::persistent_state::PersistentState,
        };
        use fileformats::pal3::gdb::CombinedActionDefinition;
        let data = crate::openpal3::loaders::stats::test_data_with_combined_actions(
            crate::openpal3::loaders::stats::test_data(),
            vec![CombinedActionDefinition {
                id: 508,
                action: 0,
                roles: [101, 0, 0, 0],
                formations: [0; 4],
                weapons: [0; 4],
                conditions: [-1; 4],
                ..Default::default()
            }],
        );
        let mut state = PersistentState::new("OpenPAL3".into());
        assert!(state.stats_mut().add_experience(0, 17));
        for role in 0..5 {
            for slot in 0..6 {
                state.stats_mut().set_equipment(role, slot, None, &data);
            }
        }
        let setup = BattleSetup::new(
            state.party(),
            state.stats(),
            state.magic(),
            &data,
            [None; 6],
            Opening::PartyReady,
            CombatRng::new(0),
            0,
        )
        .unwrap();
        assert_eq!(setup.battle.actor(0).unwrap().experience, 17);
        let mut commands = BattleCommands::new(setup.battle);
        assert_eq!(commands.battle().unsupported_attack_redirect(0), Some(508));
        // No opponent is admitted by this setup; the catalog must not bypass
        // the independent target validity gate.
        assert!(matches!(
            commands.queue_attack(0, 5),
            Err(CommandError::Attack(_))
        ));
    }

    #[test]
    fn ordinary_formations_compact_holes_without_deduplicating_palette_weights() {
        for (palette, expected) in [
            ([0, 7302, 7303], [7302, 7303, 7303, 7303, 7302, 7303]),
            ([7301, 7301, 7303], [7301, 7301, 7303, 7301, 7301, 7301]),
        ] {
            let mut seed = 6;
            assert_eq!(
                generate_ordinary_enemy_slots(6, palette, &mut seed),
                Ok(expected.map(Some))
            );
            assert_eq!(seed, 2317203060);
        }
    }

    #[test]
    fn ordinary_formations_draw_for_single_choices_but_not_empty_formations() {
        let mut seed = 6;
        assert_eq!(
            generate_ordinary_enemy_slots(3, [7301, 0, 0], &mut seed),
            Ok([Some(7301), Some(7301), Some(7301), None, None, None])
        );
        assert_eq!(seed, 1973904051);
        assert_eq!(
            generate_ordinary_enemy_slots(0, [0; 3], &mut seed),
            Ok([None; 6])
        );
        assert_eq!(seed, 1973904051);
        for (count, palette, error) in [
            (7, [7301, 0, 0], FormationError::TooManyEnemies),
            (1, [0; 3], FormationError::EmptyPalette),
        ] {
            assert_eq!(
                generate_ordinary_enemy_slots(count, palette, &mut seed),
                Err(error)
            );
            assert_eq!(seed, 1973904051);
        }
    }

    #[test]
    #[ignore = "requires PAL3_ENCOUNTER_FORMATION_ORACLE from local original executable"]
    fn original_ordinary_formations_and_authored_role_wrappers_match() {
        #[derive(Deserialize)]
        struct Case {
            count: u8,
            palette: [u32; 3],
            crt_seed: u32,
            combat_seed: u32,
            generated: [Option<u32>; 6],
            next_crt_seed: u32,
            shuffled: [Option<u32>; 6],
            next_combat_seed: u32,
            combat_draws: u32,
        }
        #[derive(Deserialize)]
        struct Wrapper {
            palette: [u32; 3],
            packed_mode: u32,
            force_six: bool,
            crt_seed: u32,
            next_crt_seed: u32,
            enemies: [Option<u32>; 6],
        }
        #[derive(Deserialize)]
        struct Oracle {
            cases: Vec<Case>,
            wrappers: Vec<Wrapper>,
        }
        let oracle: Oracle = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_ENCOUNTER_FORMATION_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        assert!(!oracle.cases.is_empty() && !oracle.wrappers.is_empty());
        for (index, case) in oracle.cases.iter().enumerate() {
            let mut seed = case.crt_seed;
            let mut enemies =
                generate_ordinary_enemy_slots(case.count, case.palette, &mut seed).unwrap();
            assert_eq!(enemies, case.generated, "formation {index}");
            assert_eq!(seed, case.next_crt_seed, "CRT RNG {index}");
            let mut combat_rng = CombatRng::new(case.combat_seed);
            shuffle_enemy_slots(&mut enemies, &mut combat_rng);
            assert_eq!(enemies, case.shuffled, "slot shuffle {index}");
            assert_eq!(
                (combat_rng.state(), combat_rng.draws()),
                (case.next_combat_seed, case.combat_draws),
                "combat RNG {index}"
            );
            assert_eq!(seed, case.next_crt_seed);
        }
        for (index, case) in oracle.wrappers.iter().enumerate() {
            let mut seed = case.crt_seed;
            let count = if case.force_six {
                6
            } else {
                case.packed_mode as u8
            };
            assert_eq!(
                generate_ordinary_enemy_slots(count, case.palette, &mut seed),
                Ok(case.enemies),
                "authored role {index}"
            );
            assert_eq!(seed, case.next_crt_seed, "authored CRT RNG {index}");
        }
    }

    #[test]
    fn setup_rejects_unknown_data_without_changing_world_stats() {
        let data = crate::openpal3::loaders::stats::test_data();
        let party = PartyState::default();
        let stats = StatsState::default();
        let build = |stats: &StatsState, enemies| {
            BattleSetup::new(
                &party,
                stats,
                &MagicState::default(),
                &data,
                enemies,
                Opening::Normal,
                CombatRng::new(6),
                123,
            )
        };
        assert!(matches!(
            build(&stats, [Some(999); 6]),
            Err(SetupError::UnknownRole(999))
        ));
        // The missing weapon belongs to an absent character, but native entry
        // still accesses it during the five-character pattern initialization.
        assert!(matches!(
            build(&stats, [None; 6]),
            Err(SetupError::UnknownEquipment(82101))
        ));
    }

    #[test]
    fn party_poisons_copy_into_battle_like_native_4ed3d8() {
        let data = crate::openpal3::loaders::stats::test_data();
        let party = PartyState::default();
        let mut stats = StatsState::default();
        for role in 0..5 {
            for slot in 0..6 {
                stats.set_equipment(role, slot, None, &data);
            }
        }
        stats.set_poison(0, 0, 1);
        stats.set_poison(0, 3, 1);
        let setup = BattleSetup::new(
            &party,
            &stats,
            &MagicState::default(),
            &data,
            [None; 6],
            Opening::Normal,
            CombatRng::new(6),
            0,
        )
        .unwrap();
        assert_eq!(
            setup.battle.actor(0).unwrap().poison.active,
            [true, false, false, true, false]
        );
    }

    #[derive(Deserialize)]
    struct Character {
        level: i32,
        base: [i32; 12],
        current: [i32; 3],
        equipment: [Option<u32>; 6],
    }

    fn attributes(values: [i32; 12]) -> Attributes {
        let [
            hp,
            qi,
            mp,
            attack,
            defense,
            speed,
            luck,
            water,
            fire,
            wind,
            thunder,
            earth,
        ] = values;
        Attributes {
            hp,
            qi,
            mp,
            attack,
            defense,
            speed,
            luck,
            elements: [water, fire, wind, thunder, earth],
        }
    }

    fn states(members: u32, characters: &[Character; 5]) -> (PartyState, StatsState) {
        let party = serde_json::from_value(serde_json::json!({
            "members": std::array::from_fn::<_, 5, _>(|role| members & (1 << role) != 0),
            "formation_slots": [1, 2, 3, 4, 5]
        }))
        .unwrap();
        let mut value = serde_json::to_value(StatsState::default()).unwrap();
        for (role, character) in characters.iter().enumerate() {
            let saved = &mut value["characters"][role];
            saved["level"] = character.level.into();
            saved["base"] = serde_json::to_value(attributes(character.base)).unwrap();
            let [hp, qi, mp] = character.current;
            saved["current"] = serde_json::to_value(Resources { hp, qi, mp }).unwrap();
            saved["equipment"] = serde_json::to_value(character.equipment).unwrap();
        }
        (party, serde_json::from_value(value).unwrap())
    }

    #[test]
    #[ignore = "requires original assets and PAL3_SETUP_ORACLE"]
    fn original_scalar_entry_preserves_roster_resources_equipment_and_rng() {
        #[derive(Deserialize)]
        struct Actor {
            level: i32,
            attributes: [i32; 7],
            current: [i32; 3],
            enabled: bool,
            normal_attack: u32,
            qi_gain: i32,
            reduced: bool,
            weapon_subtype: u8,
            magic_sword: bool,
            sword_state: Option<[i32; 3]>,
            elements: [u32; 5],
            percentages: [f32; 3],
            steal_chance: i32,
            pool: [i32; 3],
            formation: u8,
            ready: i32,
        }
        #[derive(Deserialize)]
        struct ResultState {
            actors: [Option<Actor>; ACTOR_SLOTS],
            seed: u32,
            draws: u32,
        }
        #[derive(Deserialize)]
        struct Case {
            members: u32,
            enemies: [Option<u32>; 6],
            characters: [Character; 5],
            seed: u32,
            opening: u8,
            random_patterns: bool,
            #[serde(default)]
            ordinary: bool,
            result: ResultState,
        }
        #[derive(Deserialize)]
        struct Shuffle {
            enemies: [Option<u32>; 6],
            seed: u32,
            result: [Option<u32>; 6],
            next_seed: u32,
            draws: u32,
        }
        #[derive(Deserialize)]
        struct Oracle {
            cases: Vec<Case>,
            shuffle: Vec<Shuffle>,
        }
        let vfs = packfs::init_virtual_fs(std::env::var("PAL3_ASSET_PATH").unwrap(), None);
        let mut database = vfs
            .read_to_end("/basedata/basedata/cbdata/PAL3_Softstar.gdb")
            .unwrap();
        let combat = vfs
            .read_to_end_from_gbk("/basedata/basedata/datascript/combat.ini")
            .unwrap();
        let data = StatsData::load(&database, &combat).unwrap();
        let offset = u32::from_le_bytes(database[0x90..0x94].try_into().unwrap()) as usize;
        let count = u32::from_le_bytes(database[0x94..0x98].try_into().unwrap()) as usize;
        let record = database[offset..offset + count * 800]
            .chunks_exact_mut(800)
            .find(|record| u32::from_le_bytes(record[..4].try_into().unwrap()) == 82101)
            .unwrap();
        record[0x265] = 0;
        let random_data = StatsData::load(&database, &combat).unwrap();
        let oracle: Oracle = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_SETUP_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        assert!(!oracle.cases.is_empty() && !oracle.shuffle.is_empty());
        for (index, case) in oracle.cases.iter().enumerate() {
            let (party, stats) = states(case.members, &case.characters);
            let data = if case.random_patterns {
                &random_data
            } else {
                &data
            };
            let setup = if case.ordinary {
                BattleSetup::ordinary(
                    &party,
                    &stats,
                    &MagicState::default(),
                    data,
                    case.enemies,
                    match case.opening {
                        1 => EncounterApproach::PartyBehind,
                        2 => EncounterApproach::EnemiesBehind,
                        _ => EncounterApproach::Normal,
                    },
                    CombatRng::new(case.seed),
                    123,
                )
            } else {
                BattleSetup::new(
                    &party,
                    &stats,
                    &MagicState::default(),
                    data,
                    case.enemies,
                    match case.opening {
                        1 => Opening::PartyReady,
                        2 => Opening::EnemiesReady,
                        _ => Opening::Normal,
                    },
                    CombatRng::new(case.seed),
                    123,
                )
            }
            .unwrap();
            for slot in 0..ACTOR_SLOTS {
                let expected = &case.result.actors[slot];
                let actual = setup.battle.actor(slot);
                assert_eq!(
                    actual.is_some(),
                    expected.is_some(),
                    "setup {index} slot {slot}"
                );
                let Some(expected) = expected else { continue };
                let actual = actual.unwrap();
                let a = actual.attributes;
                assert_eq!(
                    [a.hp, a.qi, a.mp, a.attack, a.defense, a.speed, a.luck],
                    expected.attributes,
                    "stats {index}:{slot}"
                );
                let c = actual.vitals.current;
                assert_eq!(
                    [c.hp, c.qi, c.mp],
                    expected.current,
                    "resources {index}:{slot}"
                );
                assert_eq!(
                    (
                        actual.level,
                        actual.vitals.enabled,
                        actual.normal_attack,
                        actual.qi_gain,
                        actual.reduced_pattern
                    ),
                    (
                        expected.level,
                        expected.enabled,
                        expected.normal_attack,
                        expected.qi_gain,
                        expected.reduced
                    ),
                    "actor {index}:{slot}"
                );
                assert_eq!(
                    actual.element_table, expected.elements,
                    "elements {index}:{slot}"
                );
                assert_eq!(
                    [
                        actual.vitals.qi_discount_percent,
                        actual.vitals.mp_discount_percent,
                        actual.critical_bonus_percent
                    ],
                    expected.percentages,
                    "percentages {index}:{slot}"
                );
                assert_eq!(actual.steal_chance_percent, expected.steal_chance);
                assert_eq!(
                    (actual.weapon_subtype, actual.magic_sword),
                    (expected.weapon_subtype, expected.magic_sword)
                );
                assert_eq!(
                    actual.magic_sword_charge.map(|state| [
                        state.spell_id as i32,
                        state.gain_per_marker,
                        state.charge.to_bits() as i32,
                    ]),
                    expected.sword_state
                );
                assert_eq!(
                    [
                        actual.steal_pool.money,
                        actual.steal_pool.item_id as i32,
                        actual.steal_pool.item_count
                    ],
                    expected.pool
                );
                assert_eq!(setup.formation_slots[slot], Some(expected.formation));
                if slot < 5 {
                    assert_eq!(actual.formation, i32::from(expected.formation));
                }
                assert_eq!(
                    setup.battle.timeline().meter(slot).unwrap().ready,
                    expected.ready,
                    "meter {index}:{slot}"
                );
            }
            assert_eq!(
                (setup.battle.rng().state(), setup.battle.rng().draws()),
                (case.result.seed, case.result.draws),
                "setup RNG {index}"
            );
        }
        for case in &oracle.shuffle {
            let mut enemies = case.enemies;
            let mut rng = CombatRng::new(case.seed);
            shuffle_enemy_slots(&mut enemies, &mut rng);
            assert_eq!(enemies, case.result);
            assert_eq!((rng.state(), rng.draws()), (case.next_seed, case.draws));
        }
        use super::super::commands::{AttackMarkers, BattleCommands, CommandError};
        for role in 0..5 {
            let mut party = PartyState::default();
            party.set_in_team(0, false);
            party.set_in_team(role, true);
            let setup = BattleSetup::new(
                &party,
                &StatsState::default(),
                &MagicState::default(),
                &data,
                [Some(7301), None, None, None, None, None],
                Opening::PartyReady,
                CombatRng::new(6),
                123,
            )
            .unwrap();
            assert_eq!(
                setup
                    .battle
                    .actor(role as usize)
                    .unwrap()
                    .steal_chance_percent,
                0
            );
            let mut commands = BattleCommands::new(setup.battle);
            match role {
                1 => {
                    assert_eq!(
                        commands.queue_attack(1, 5),
                        Err(CommandError::UnsupportedMultiHit)
                    );
                    assert!(
                        commands
                            .queue_attack_with_markers(
                                1,
                                5,
                                AttackMarkers {
                                    primary: 10,
                                    secondary: 20,
                                }
                            )
                            .is_ok()
                    );
                }
                3 => {
                    assert!(commands.queue_attack(3, 5).is_ok());
                    assert!(commands.queue_defend(3).is_ok());
                }
                0 => assert!(
                    commands
                        .queue_attack_with_markers(
                            0,
                            5,
                            AttackMarkers {
                                primary: 10,
                                secondary: 20,
                            }
                        )
                        .is_ok()
                ),
                _ => assert!(commands.queue_attack(role as usize, 5).is_ok()),
            }
        }
        eprintln!(
            "Compared {} native scalar battle setups and {} permutations",
            oracle.cases.len(),
            oracle.shuffle.len()
        );
    }

    #[test]
    fn ornament_8114_rolls_battle_start_stealth() {
        use fileformats::pal3::gdb::{ItemDefinition, RoleDefinition};
        let mut enemy = RoleDefinition::default();
        enemy.id = 7301;
        enemy.name = "TestEnemy".into();
        enemy.attributes = [100, 0, 0, 10, 10, 10, 10, 0, 0, 0, 0, 0];
        let mut ornament = ItemDefinition::default();
        ornament.id = 8114;
        ornament.name = "StealthOrnament".into();
        let data = crate::openpal3::loaders::stats::test_data_with_combat_items(
            &[enemy],
            &[],
            &[ornament],
        );

        let mut party = PartyState::default();
        party.set_in_team(0, true);
        let mut stats = StatsState::default();
        for role in 0..5 {
            for slot in 0..6 {
                stats.set_equipment(role, slot, None, &data);
            }
        }
        // Find one seed whose post-setup u15 draw is < 102 and one >= 102.
        let mut hit_seed = None;
        let mut miss_seed = None;
        for seed in 1u32..5000 {
            let without = BattleSetup::new(
                &party,
                &stats,
                &MagicState::default(),
                &data,
                [Some(7301), None, None, None, None, None],
                Opening::PartyReady,
                CombatRng::new(seed),
                0,
            )
            .unwrap();
            let mut probe = without.battle.rng().clone();
            let roll = probe.next_u15() % 1024;
            if roll < 102 && hit_seed.is_none() {
                hit_seed = Some((seed, without.battle.rng().draws()));
            } else if roll >= 102 && miss_seed.is_none() {
                miss_seed = Some((seed, without.battle.rng().draws()));
            }
            if hit_seed.is_some() && miss_seed.is_some() {
                break;
            }
        }

        stats.set_equipment(0, 3, Some(8114), &data);

        let (hit_seed, hit_base_draws) = hit_seed.unwrap();
        let hit = BattleSetup::new(
            &party,
            &stats,
            &MagicState::default(),
            &data,
            [Some(7301), None, None, None, None, None],
            Opening::PartyReady,
            CombatRng::new(hit_seed),
            0,
        )
        .unwrap();
        assert!(hit.battle.actor(0).unwrap().vitals.invulnerable);
        assert_eq!(hit.battle.rng().draws(), hit_base_draws + 1);

        let (miss_seed, miss_base_draws) = miss_seed.unwrap();
        let miss = BattleSetup::new(
            &party,
            &stats,
            &MagicState::default(),
            &data,
            [Some(7301), None, None, None, None, None],
            Opening::PartyReady,
            CombatRng::new(miss_seed),
            0,
        )
        .unwrap();
        assert!(!miss.battle.actor(0).unwrap().vitals.invulnerable);
        assert_eq!(miss.battle.rng().draws(), miss_base_draws + 1);
    }

    #[test]
    fn equip_use_kind_21_falls_through_to_item_heal_bonus() {
        use fileformats::pal3::gdb::{ItemDefinition, RoleDefinition};
        let mut enemy = RoleDefinition::default();
        enemy.id = 7301;
        enemy.name = "TestEnemy".into();
        enemy.attributes = [100, 0, 0, 10, 10, 10, 10, 0, 0, 0, 0, 0];
        let mut ornament = ItemDefinition::default();
        ornament.id = 8199;
        ornament.name = "UseKind21Ornament".into();
        ornament.use_kind = 21;
        let data = crate::openpal3::loaders::stats::test_data_with_combat_items(
            &[enemy],
            &[],
            &[ornament],
        );

        let mut party = PartyState::default();
        party.set_in_team(0, true);
        let mut stats = StatsState::default();
        for role in 0..5 {
            for slot in 0..6 {
                stats.set_equipment(role, slot, None, &data);
            }
        }
        stats.set_equipment(0, 3, Some(8199), &data);

        let setup = BattleSetup::new(
            &party,
            &stats,
            &MagicState::default(),
            &data,
            [Some(7301), None, None, None, None, None],
            Opening::PartyReady,
            CombatRng::new(1),
            0,
        )
        .unwrap();
        let actor = setup.battle.actor(0).unwrap();
        assert_eq!(actor.experience_bonus_percent, 15.0);
        assert_eq!(actor.money_bonus_percent, 5.0);
        assert_eq!(actor.item_heal_bonus_percent, 10.0);
    }

    #[test]
    fn pal3a_battle_setup_propagates_game_type_and_disables_pal3_magic_sword_and_ornaments() {
        use fileformats::pal3::gdb::{ItemDefinition, RoleDefinition};

        let mut enemy = RoleDefinition::default();
        enemy.id = 7301;
        enemy.level = 10;
        enemy.attributes[0] = 200;
        enemy.attributes[5] = 5;
        enemy.normal_attack = 932;

        // Native PAL3A `0x4df94f..0x4df989` per-role fallback weapons with distinct subtypes:
        // role 0 subtype 1 -> not reduced (no PAL3 role-0 override);
        // role 1 subtype 2 -> reduced (`0x4dfade` PAL3A table).
        let fallback_specs = [
            (82110, 1u8),
            (82209, 2),
            (82310, 4),
            (82402, 3),
            (82508, 10),
        ];
        let mut items: Vec<ItemDefinition> = fallback_specs
            .iter()
            .map(|&(id, subtype)| ItemDefinition {
                id,
                subtype,
                hit_divisor: 1,
                ..Default::default()
            })
            .collect();
        let mut ornament = ItemDefinition::default();
        ornament.id = 8110;
        let mut pal3a_counter = ItemDefinition::default();
        pal3a_counter.id = 8108;
        items.push(ornament);
        items.push(pal3a_counter);

        let data = crate::openpal3::loaders::stats::test_data_with_combat_for_game(
            crate::GameType::PAL3A,
            &[enemy],
            &[],
            &items,
        );
        let mut party = PartyState::default();
        party.set_in_team(0, true);
        party.set_in_team(1, true);
        let mut stats = StatsState::default();
        for role in 0..5 {
            for slot in 0..6 {
                stats.set_equipment(role, slot, None, &data);
            }
        }
        stats.set_equipment(0, 3, Some(8110), &data);

        let setup = BattleSetup::new(
            &party,
            &stats,
            &MagicState::default(),
            &data,
            [Some(7301), None, None, None, None, None],
            Opening::PartyReady,
            CombatRng::new(1),
            0,
        )
        .unwrap();
        assert!(setup.battle.game() == crate::GameType::PAL3A);
        let slot0 = setup.battle.actor(0).unwrap();
        assert!(!slot0.magic_sword);
        assert!(slot0.magic_sword_charge.is_none());
        assert!(!slot0.counter);
        assert_eq!(slot0.weapon_subtype, 1);
        assert!(!slot0.reduced_pattern);
        let slot1 = setup.battle.actor(1).unwrap();
        assert_eq!(slot1.weapon_subtype, 2);
        assert!(slot1.reduced_pattern);
        assert!(setup.battle.actor(5).unwrap().reduced_pattern);

        // Native PAL3A `0x4e014c..0x4e015e`: ornament `8108` (`0x1fac`) enables counter-attack.
        stats.set_equipment(0, 4, Some(8108), &data);
        let with_8108 = BattleSetup::new(
            &party,
            &stats,
            &MagicState::default(),
            &data,
            [Some(7301), None, None, None, None, None],
            Opening::PartyReady,
            CombatRng::new(1),
            0,
        )
        .unwrap();
        assert!(with_8108.battle.actor(0).unwrap().counter);
    }

    #[test]
    fn setup_decodes_can_reach_back_for_pal3_and_pal3a_weapons_and_enemies() {
        use fileformats::pal3::gdb::{ItemDefinition, RoleDefinition};

        let make_enemy = |id: u32, normal_attack: u32| {
            let mut e = RoleDefinition::default();
            e.id = id;
            e.level = 10;
            e.attributes[0] = 200;
            e.attributes[5] = 5;
            e.normal_attack = normal_attack;
            e
        };
        let make_weapon = |id: u32, subtype: u8| ItemDefinition {
            id,
            subtype,
            hit_divisor: 1,
            ..Default::default()
        };

        // PAL3: role 0 overrides to (reduced=true, can_reach_back=true);
        // subtype 1/3 -> (true, true); subtype 4/7 -> (true, false); subtype 2 -> (false, false).
        // Enemy normal_attack: 918 -> can_reach_back=true, 916 -> reduced=true & can_reach_back=false,
        // 931 -> neither in PAL3.
        let pal3_items = vec![
            make_weapon(6603, 2),
            make_weapon(6611, 1),
            make_weapon(6614, 4),
            make_weapon(6612, 2),
        ];
        let pal3_enemies = vec![
            make_enemy(7401, 918),
            make_enemy(7402, 916),
            make_enemy(7403, 931),
        ];
        let pal3_data = crate::openpal3::loaders::stats::test_data_with_combat_for_game(
            crate::GameType::PAL3,
            &pal3_enemies,
            &[],
            &pal3_items,
        );
        let mut party = PartyState::default();
        for role in 0..4 {
            party.set_in_team(role, true);
        }
        let mut stats = StatsState::default();
        for role in 0..5 {
            for slot in 0..6 {
                stats.set_equipment(role, slot, None, &pal3_data);
            }
        }
        stats.set_equipment(0, 5, Some(6603), &pal3_data); // Jingtian override
        stats.set_equipment(1, 5, Some(6611), &pal3_data); // subtype 1 -> reach back
        stats.set_equipment(2, 5, Some(6614), &pal3_data); // subtype 4 -> row only
        stats.set_equipment(3, 5, Some(6612), &pal3_data); // subtype 2 -> melee

        let pal3_setup = BattleSetup::new(
            &party,
            &stats,
            &MagicState::default(),
            &pal3_data,
            [Some(7401), Some(7402), Some(7403), None, None, None],
            Opening::PartyReady,
            CombatRng::new(1),
            0,
        )
        .unwrap();
        assert!(pal3_setup.battle.actor(0).unwrap().can_reach_back);
        assert!(pal3_setup.battle.actor(1).unwrap().can_reach_back);
        assert!(pal3_setup.battle.actor(2).unwrap().reduced_pattern);
        assert!(!pal3_setup.battle.actor(2).unwrap().can_reach_back);
        assert!(!pal3_setup.battle.actor(3).unwrap().can_reach_back);
        assert!(pal3_setup.battle.actor(5).unwrap().can_reach_back); // 918
        assert!(pal3_setup.battle.actor(6).unwrap().reduced_pattern); // 916
        assert!(!pal3_setup.battle.actor(6).unwrap().can_reach_back);
        assert!(!pal3_setup.battle.actor(7).unwrap().can_reach_back); // 931 not PAL3

        // PAL3A: no role-0 override; subtype 4/9 -> can_reach_back=true; subtype 2/10 -> row only;
        // enemy normal_attack 931 -> can_reach_back=true, 933 -> reduced only.
        let pal3a_items = vec![
            make_weapon(82110, 1),
            make_weapon(82209, 2),
            make_weapon(82310, 4),
            make_weapon(82402, 9),
            make_weapon(82508, 10),
        ];
        let pal3a_enemies = vec![make_enemy(7403, 931), make_enemy(7404, 933)];
        let pal3a_data = crate::openpal3::loaders::stats::test_data_with_combat_for_game(
            crate::GameType::PAL3A,
            &pal3a_enemies,
            &[],
            &pal3a_items,
        );
        let mut pal3a_stats = StatsState::default();
        for role in 0..5 {
            for slot in 0..6 {
                pal3a_stats.set_equipment(role, slot, None, &pal3a_data);
            }
        }
        let pal3a_setup = BattleSetup::new(
            &party,
            &pal3a_stats,
            &MagicState::default(),
            &pal3a_data,
            [Some(7403), Some(7404), None, None, None, None],
            Opening::PartyReady,
            CombatRng::new(1),
            0,
        )
        .unwrap();
        assert!(!pal3a_setup.battle.actor(0).unwrap().can_reach_back); // subtype 1, no override
        assert!(pal3a_setup.battle.actor(1).unwrap().reduced_pattern); // subtype 2 -> row only
        assert!(!pal3a_setup.battle.actor(1).unwrap().can_reach_back);
        assert!(pal3a_setup.battle.actor(2).unwrap().can_reach_back); // subtype 4 -> reach back
        assert!(pal3a_setup.battle.actor(3).unwrap().can_reach_back); // subtype 9 -> reach back
        assert!(pal3a_setup.battle.actor(5).unwrap().can_reach_back); // 931 in PAL3A
        assert!(pal3a_setup.battle.actor(6).unwrap().reduced_pattern); // 933 row only
        assert!(!pal3a_setup.battle.actor(6).unwrap().can_reach_back);
    }
}
