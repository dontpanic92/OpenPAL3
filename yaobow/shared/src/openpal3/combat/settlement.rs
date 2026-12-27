use fileformats::pal3::gdb::RoleDefinition;

use crate::openpal3::{
    completion::StatusTitleThresholds,
    loaders::stats::StatsData,
    states::{
        inventory::InventoryState,
        magic::{MagicGain, MagicState},
        persistent_state::PersistentState,
        stats::{Resources, StatsState},
    },
};

use super::{
    battle::{BattleState, PlayerAiStrategy},
    ending_exp::ExpCharacter,
    ending_gains::Gain,
    lifecycle::BattleOutcome,
    native_integer,
    resources::PartyResourceLosses,
};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DeathCredit {
    pub source: i32,
    pub time: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettlementFailure {
    UnsupportedOutcome,
    UnsupportedActor,
    UnknownRole,
    UnknownItem,
    InvalidParameters,
    RosterChanged,
    StaleWorld,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BattleFields {
    pub stats: StatsState,
    pub magic: MagicState,
    pub inventory: InventoryState,
    pub money: i32,
    pub favor: [i32; 5],
    pub members: [bool; 5],
    pub strategies: [PlayerAiStrategy; 5],
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettlementReport {
    pub pending_experience: [i32; 5],
    pub applied_experience: [i32; 5],
    pub levels: [i32; 5],
    pub money_gained: i32,
    pub items: Vec<(u32, i32)>,
    pub learned_spells: Vec<(i32, u32)>,
    pub gains: Vec<Gain>,
    /// Battle-local snapshots, before exploration copyback repairs KO HP.
    pub result_cards: [Option<ExpCharacter>; 5],
}

pub struct BattleSettlement {
    before: BattleFields,
    after: BattleFields,
    report: SettlementReport,
    handbook: Vec<u32>,
    party_losses: PartyResourceLosses,
    title_credit: Option<BattleTitleCredit>,
}

struct BattleTitleCredit {
    outcome: BattleOutcome,
    thresholds: StatusTitleThresholds,
    imbibed_enemies: usize,
}

impl BattleSettlement {
    /// Authored victory, defeat, and flee (`BattleOutcome::Other`) settlement.
    /// Native reward-group allocation gates EXP application and loot, but not
    /// victory resource copyback. This method never changes the world or RNG.
    pub fn prepare(
        battle: &BattleState,
        state: &PersistentState,
        data: &StatsData,
        outcome: BattleOutcome,
        reward_group_available: bool,
    ) -> Result<Self, SettlementFailure> {
        let before = state.battle_fields();
        validate_party_roster(battle, &before)?;
        let mut party_losses = PartyResourceLosses::default();
        for actor in (0..5).filter_map(|role| battle.actor(role)) {
            party_losses.accumulate(actor.vitals.party_losses());
        }
        let mut staged = state.clone();
        for (role, strategy) in staged.party_mut().strategies.iter_mut().enumerate() {
            if let Some(actor) = battle.actor(role) {
                *strategy = actor.ai;
            }
        }
        repair_missing_weapons(&mut staged, data)?;
        let handbook = if data.game().is_pal3_family() {
            (5..11)
                .filter_map(|slot| battle.actor(slot))
                .filter(|actor| {
                    actor.role_id.is_some()
                        && !actor.vitals.removed
                        && actor.vitals.current.hp <= 0
                        && !actor.escaped
                })
                .filter_map(|actor| actor.role_id)
                .collect()
        } else {
            Vec::new()
        };
        let mut report = SettlementReport {
            pending_experience: [0; 5],
            applied_experience: [0; 5],
            levels: std::array::from_fn(|role| {
                before.stats.character(role as i32).unwrap().level()
            }),
            money_gained: 0,
            items: Vec::new(),
            learned_spells: Vec::new(),
            gains: Vec::new(),
            result_cards: [None; 5],
        };
        let title_credit = data.status_title_thresholds().map(|thresholds| {
            let imbibed_enemies = match outcome {
                BattleOutcome::Victory => (5..11)
                    .filter_map(|slot| battle.actor(slot))
                    .filter(|actor| actor.imbibed_nimbus)
                    .count(),
                BattleOutcome::Defeat | BattleOutcome::Other => 0,
            };
            BattleTitleCredit {
                outcome,
                thresholds,
                imbibed_enemies,
            }
        });
        if outcome == BattleOutcome::Defeat {
            // Native defeat copies exploration flags, not battle HP/Qi/MP/EXP
            // or its currency. Already-used/granted inventory is in state.
            return Ok(Self {
                before,
                after: staged.battle_fields(),
                report,
                handbook,
                party_losses,
                title_credit,
            });
        }
        if outcome == BattleOutcome::Other {
            if data.game() == crate::GameType::PAL3A && reward_group_available {
                // Successful retreat pays defeated-enemy gold, but no EXP or drops.
                let base_money = (5..11)
                    .filter_map(|slot| battle.actor(slot))
                    .filter(|actor| !actor.vitals.enabled && !actor.escaped)
                    .try_fold(0i32, |total, actor| {
                        let role = data
                            .combat_role(actor.role_id.ok_or(SettlementFailure::UnknownRole)?)
                            .ok_or(SettlementFailure::UnknownRole)?;
                        Ok(total.wrapping_add(i32::from(role.money)))
                    })?;
                report.money_gained = battle_gold_reward(battle, base_money);
            }
            apply_flee_copyback(battle, &before, &mut staged, report.money_gained);
            return Ok(Self {
                before,
                after: staged.battle_fields(),
                report,
                handbook,
                party_losses,
                title_credit,
            });
        }
        if let Some(magic) = battle.party_magic() {
            *staged.magic_mut() = magic.clone();
        }
        let (definitions, total_exp, base_money) =
            collect_defeated_enemy_rewards(battle, data, &mut report)?;
        distribute_pending_experience(battle, total_exp, &mut report);
        let mut current: [Option<Resources>; 5] = std::array::from_fn(|role| {
            battle
                .actor(role)
                .map(|actor| settled_vitals(role, actor).0)
        });
        let mut maximum: [Option<Resources>; 5] = std::array::from_fn(|role| {
            battle
                .actor(role)
                .map(|actor| settled_vitals(role, actor).1)
        });
        if reward_group_available {
            apply_victory_rewards(
                battle,
                &before,
                &mut staged,
                data,
                &definitions,
                base_money,
                &mut current,
                &mut maximum,
                &mut report,
            )?;
        }
        write_back_victory_resources(battle, &before, &mut staged, &current, report.money_gained);
        Ok(Self {
            before,
            after: staged.battle_fields(),
            report,
            handbook,
            party_losses,
            title_credit,
        })
    }

    pub(in crate::openpal3) fn party_losses(&self) -> PartyResourceLosses {
        self.party_losses
    }

    pub fn report(&self) -> &SettlementReport {
        &self.report
    }

    pub fn commit(
        self,
        state: &mut PersistentState,
    ) -> Result<SettlementReport, SettlementFailure> {
        let low_cash_payout = self.report.money_gained > 0 && self.after.money < 50;
        state.commit_battle_fields(&self.before, self.after)?;
        if let Some(credit) = self.title_credit {
            if low_cash_payout {
                state.record_low_cash_transactions(1, credit.thresholds);
            }
            state.record_victory_streak_title(credit.outcome, credit.thresholds);
            state.record_imbibe_victory_title(credit.imbibed_enemies, credit.thresholds);
        }
        for id in self.handbook {
            state.unlock_handbook(id);
        }
        Ok(self.report)
    }
}

fn validate_party_roster(
    battle: &BattleState,
    before: &BattleFields,
) -> Result<(), SettlementFailure> {
    for role in 0..5 {
        if before.members[role] != battle.actor(role).is_some() {
            return Err(SettlementFailure::RosterChanged);
        }
        if let Some(actor) = battle.actor(role) {
            if actor.level != before.stats.character(role as i32).unwrap().level()
                || actor.unsupported_equipment
            {
                return Err(SettlementFailure::UnsupportedActor);
            }
            if !actor.experience_bonus_percent.is_finite() || !actor.money_bonus_percent.is_finite()
            {
                return Err(SettlementFailure::InvalidParameters);
            }
        }
    }
    Ok(())
}

/// Restores Wang Pengxu's (`slot 2`, PAL3A skill `4308` / `0x10d4`) saved pre-transform
/// HP / max HP if a battle ends while she is still in her temporary 400-HP beast form.
fn settled_vitals(role: usize, actor: &super::battle::PhysicalActor) -> (Resources, Resources) {
    let mut cur = actor.vitals.current;
    let mut max = actor.vitals.maximum;
    if role == 2 && actor.transformed {
        max.hp = actor.transform_saved_max_hp;
        cur.hp = if cur.hp <= 0 {
            0
        } else {
            actor.transform_saved_hp
        };
    }
    (cur, max)
}

/// Native PAL3 `0x4ed8c0` repairs missing weapons with `6603`;
/// native PAL3A `0x4df935..0x4df9a3` repairs missing weapons with per-role
/// defaults `[82110, 82209, 82310, 82402, 82508]` when present in the GDB.
fn repair_missing_weapons(
    staged: &mut PersistentState,
    data: &StatsData,
) -> Result<(), SettlementFailure> {
    for role in 0..5 {
        if staged.stats().character(role).unwrap().equipment()[5].is_none() {
            let fallback = super::setup::fallback_weapon_id(data.game(), role as usize);
            if data.game() == crate::GameType::PAL3A {
                if data.item(fallback).is_some() {
                    staged
                        .stats_mut()
                        .set_equipment(role, 5, Some(fallback), data);
                }
            } else {
                data.item(fallback).ok_or(SettlementFailure::UnknownItem)?;
                staged
                    .stats_mut()
                    .set_equipment(role, 5, Some(fallback), data);
            }
        }
    }
    Ok(())
}

/// Native PAL3 `0x4f34e0` (`ChangeLove`) excludes `role == 4` (Changqing);
/// native PAL3A `0x4e4254..0x4e426a` excludes both `role == 3` (Xing Xuan) and `role == 4` (Lei Yuange).
fn ko_favor_eligible(battle: &BattleState, role: usize) -> bool {
    battle.actor(0).is_some()
        && role != 4
        && !(battle.game() == crate::GameType::PAL3A && role == 3)
}

/// Native 0x4f7f97 -> 0x4ed870: flee writes back party HP (reviving KO members to 1 with
/// the native -2 favor penalty via 0x4f34e0 / PAL3A 0x4e4254) plus in-battle magic/money/favor
/// mutations, without 0x4ed680 Qi/MP/poison copyback or victory EXP/money/item rewards.
fn apply_flee_copyback(
    battle: &BattleState,
    before: &BattleFields,
    staged: &mut PersistentState,
    money_gained: i32,
) {
    if let Some(magic) = battle.party_magic() {
        *staged.magic_mut() = magic.clone();
    }
    for role in 0..5 {
        let Some(actor) = battle.actor(role) else {
            continue;
        };
        let (settled_current, _) = settled_vitals(role, actor);
        let mut resources = staged.stats().character(role as i32).unwrap().current();
        let delta = battle.favor_delta(role);
        let mut favor = before.favor[role].wrapping_add(delta).clamp(0, 999);
        let mut favor_changed = delta != 0;
        if settled_current.hp <= 0 {
            resources.hp = 1;
            if ko_favor_eligible(battle, role) {
                favor = favor.wrapping_sub(2).clamp(0, 999);
                favor_changed = true;
            }
        } else {
            resources.hp = settled_current.hp;
        }
        if favor_changed {
            staged.set_battle_favor(role, favor);
        }
        staged.stats_mut().set_battle_resources(role, resources);
    }
    staged.set_battle_money(battle.money().wrapping_add(money_gained));
}

fn collect_defeated_enemy_rewards<'a>(
    battle: &BattleState,
    data: &'a StatsData,
    report: &mut SettlementReport,
) -> Result<([Option<&'a RoleDefinition>; 6], i32, i32), SettlementFailure> {
    let mut definitions = [None; 6];
    let mut total_exp = 0i32;
    let mut base_money = 0i32;
    let mut latest = None;
    for index in 0..6 {
        let Some(actor) = battle.actor(index + 5) else {
            continue;
        };
        if actor.unsupported_equipment {
            return Err(SettlementFailure::UnsupportedActor);
        }
        let definition = data
            .combat_role(actor.role_id.ok_or(SettlementFailure::UnknownRole)?)
            .ok_or(SettlementFailure::UnknownRole)?;
        definitions[index] = Some(definition);
        if !actor.vitals.enabled && !actor.escaped {
            total_exp = total_exp.wrapping_add(definition.experience);
            base_money = base_money.wrapping_add(i32::from(definition.money));
            if let Some(credit) = actor.death_credit {
                if !credit.time.is_finite() {
                    return Err(SettlementFailure::InvalidParameters);
                }
                if credit.time > latest.map_or(0.0, |c: DeathCredit| c.time) {
                    latest = Some(credit);
                }
            }
        }
    }
    // 0x4fa930 uses the first latest-death tie and its same-time killer
    // cohort; it does not add an unconditional last-hit bonus.
    if let Some(credit) = latest {
        let mut cohort = 0i32;
        for (index, definition) in definitions.iter().enumerate() {
            let Some(definition) = definition else {
                continue;
            };
            let actor = battle.actor(index + 5).unwrap();
            if actor
                .death_credit
                .is_some_and(|other| other.time >= credit.time && other.source == credit.source)
            {
                cohort = cohort.wrapping_add(definition.experience);
            }
        }
        if let Some(pending) = usize::try_from(credit.source)
            .ok()
            .and_then(|role| report.pending_experience.get_mut(role))
        {
            *pending = cohort.wrapping_mul(3) / 10;
        }
    }
    Ok((definitions, total_exp, base_money))
}

fn distribute_pending_experience(
    battle: &BattleState,
    total_exp: i32,
    report: &mut SettlementReport,
) {
    let divisor = (0..5)
        .filter(|&role| {
            battle
                .actor(role)
                .is_some_and(|actor| actor.vitals.enabled && !actor.vitals.removed)
        })
        .count() as i32;
    let share = if divisor > 0 {
        total_exp / divisor
    } else {
        total_exp
    };
    for role in 0..5 {
        let Some(actor) = battle.actor(role) else {
            continue;
        };
        if actor.vitals.current.hp > 0 {
            let pending = report.pending_experience[role].wrapping_add(share);
            report.pending_experience[role] = native_integer(
                (f64::from(pending)
                    * (100.0 + f64::from(actor.experience_bonus_percent))
                    * f64::from(0.01f32)) as f32,
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn apply_victory_rewards(
    battle: &BattleState,
    before: &BattleFields,
    staged: &mut PersistentState,
    data: &StatsData,
    definitions: &[Option<&RoleDefinition>; 6],
    base_money: i32,
    current: &mut [Option<Resources>; 5],
    maximum: &mut [Option<Resources>; 5],
    report: &mut SettlementReport,
) -> Result<(), SettlementFailure> {
    for role in 0..5 {
        let Some(actor) = battle.actor(role) else {
            continue;
        };
        if !actor.vitals.enabled {
            continue;
        }
        let experience = before
            .stats
            .character(role as i32)
            .unwrap()
            .experience()
            .wrapping_add(report.pending_experience[role]);
        let level = data.level_for_experience(experience).max(actor.level);
        let delta = staged
            .stats_mut()
            .apply_battle_progress(role, experience, level)
            .ok_or(SettlementFailure::InvalidParameters)?;
        report.applied_experience[role] = report.pending_experience[role];
        report.levels[role] = level;
        let learned = if level > actor.level {
            report.gains.push(Gain::Level {
                role: role as i32,
                level,
            });
            // Native ordinary battle level-up refills all three pools.
            let (_, base_max) = settled_vitals(role, actor);
            current[role] = Some(Resources {
                hp: base_max.hp.wrapping_add(delta[0]),
                qi: base_max.qi.wrapping_add(delta[1]),
                mp: base_max.mp.wrapping_add(delta[2]),
            });
            maximum[role] = current[role];
            staged
                .magic_mut()
                .learn_after_level_up_gains(role as i32, level, data)
        } else {
            staged
                .magic_mut()
                .refresh_spell_learning_gains(role as i32, level, data)
        };
        for gain in learned {
            report.gains.push(match gain {
                MagicGain::Learned(spell) => {
                    report.learned_spells.push((role as i32, spell));
                    Gain::LearnedSpell {
                        role: role as i32,
                        spell,
                    }
                }
                MagicGain::Rank { spell, level } => Gain::SpellLevel {
                    role: role as i32,
                    spell,
                    level,
                },
            });
        }
    }
    report.money_gained = battle_gold_reward(battle, base_money);
    for (index, definition) in definitions.iter().enumerate() {
        let Some(definition) = definition else {
            continue;
        };
        let actor = battle.actor(index + 5).unwrap();
        if actor.vitals.enabled || actor.escaped {
            continue;
        }
        if definition.reward_item != 0 && definition.reward_item_count > 0 {
            report.items.push((
                definition.reward_item,
                i32::from(definition.reward_item_count),
            ));
        }
        if actor.extra_drop != 0 {
            report.items.push((actor.extra_drop, 1));
        }
    }
    for &(id, count) in &report.items {
        if !staged.add_item(id as i32, count, data) {
            return Err(SettlementFailure::UnknownItem);
        }
    }
    for role in 0..5 {
        let Some(actor) = battle.actor(role) else {
            continue;
        };
        let mut spell_uses = [0; 6];
        for definition in data
            .magics()
            .filter(|definition| matches!(definition.kind, 1..=3) && definition.usable_by[role])
        {
            let Some(progress) = staged.magic().progress(role as i32, definition.id) else {
                continue;
            };
            let group = if definition
                .elements
                .iter()
                .filter(|&&element| element)
                .count()
                > 1
            {
                5
            } else {
                let Some(group) = [0, 1, 3, 2, 4]
                    .iter()
                    .position(|&element| definition.elements[element])
                else {
                    continue;
                };
                group
            };
            spell_uses[group] += u16::from(progress.uses);
        }
        report.result_cards[role] = Some(ExpCharacter {
            level: report.levels[role],
            earned_experience: report.pending_experience[role],
            current: current[role].unwrap(),
            maximum: maximum[role].unwrap(),
            spell_uses,
            conditions: actor.poison.active,
        });
    }
    Ok(())
}

fn battle_gold_reward(battle: &BattleState, base_money: i32) -> i32 {
    if base_money <= 0 {
        return 0;
    }
    let bonus: f64 = (0..5)
        .filter_map(|role| battle.actor(role))
        .map(|actor| f64::from(actor.money_bonus_percent))
        .sum();
    base_money
        .wrapping_add(native_truncate(
            f64::from(base_money) * bonus * f64::from(0.01f32),
        ))
        .max(0)
}

fn write_back_victory_resources(
    battle: &BattleState,
    before: &BattleFields,
    staged: &mut PersistentState,
    current: &[Option<Resources>; 5],
    money_gained: i32,
) {
    for role in 0..5 {
        let Some(mut resources) = current[role] else {
            continue;
        };
        let delta = battle.favor_delta(role);
        let mut favor = before.favor[role].wrapping_add(delta).clamp(0, 999);
        let mut favor_changed = delta != 0;
        if resources.hp <= 0 {
            resources.hp = 1;
            if ko_favor_eligible(battle, role) {
                favor = favor.wrapping_sub(2).clamp(0, 999);
                favor_changed = true;
            }
        }
        if favor_changed {
            staged.set_battle_favor(role, favor);
        }
        // Native 0x4ed680 recomputes equipment maxima but retains the
        // copied current values, even after loot changes equipment.
        staged.stats_mut().set_battle_resources(role, resources);
        // Native 0x4ed800..0x4ed861: write back battle poison flags to persistent party stats.
        if let Some(actor) = battle.actor(role) {
            for (index, &active) in actor.poison.active.iter().enumerate() {
                staged
                    .stats_mut()
                    .set_poison(role as i32, index, u8::from(active));
            }
        }
    }
    staged.set_battle_money(battle.money().wrapping_add(money_gained));
}

fn native_truncate(value: f64) -> i32 {
    if (-9223372036854775808.0..9223372036854775808.0).contains(&value) {
        value as i64 as i32
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::openpal3::{
        combat::{
            battle::PhysicalActor,
            lifecycle::{BattleReturn, StoryBattleLifecycle},
            timeline::Opening,
        },
        loaders::stats::test_data_with_combat_items,
        states::stats::Attributes,
    };
    use fileformats::pal3::gdb::{ItemDefinition, MagicDefinition, RoleDefinition};

    fn fixture() -> (PersistentState, BattleState, StatsData) {
        let data = test_data_with_combat_items(
            &[RoleDefinition {
                id: 706,
                experience: 100,
                money: 10,
                reward_item: 42,
                reward_item_count: 2,
                ..Default::default()
            }],
            &[],
            &[ItemDefinition {
                id: 6603,
                category: 11,
                ..Default::default()
            }],
        );
        let mut state = PersistentState::new("OpenPAL3".into());
        state.add_money(200);
        let mut actors = std::array::from_fn(|_| None);
        actors[0] = Some(PhysicalActor::new(
            1,
            state.stats().attributes(0, &data).unwrap(),
            Resources {
                hp: 10,
                qi: 3,
                mp: 5,
            },
        ));
        let mut enemy = PhysicalActor::new(
            1,
            Attributes {
                hp: 100,
                ..Default::default()
            },
            Resources {
                hp: 0,
                qi: 0,
                mp: 0,
            },
        );
        enemy.role_id = Some(706);
        enemy.vitals.enabled = false;
        enemy.death_credit = Some(DeathCredit {
            source: 0,
            time: 1.0,
        });
        actors[5] = Some(enemy);
        (
            state,
            BattleState::new(actors, Opening::PartyReady, 1, 123),
            data,
        )
    }

    #[test]
    fn lineup_strategy_seeds_battle_and_battle_edits_copy_back() {
        let (mut state, _, data) = fixture();
        for role in 0..5 {
            for slot in 0..6 {
                state.stats_mut().set_equipment(role, slot, None, &data);
            }
        }
        assert!(state.party_mut().toggle_lineup_strategy(0, 5));
        assert!(state.party_mut().toggle_lineup_strategy(0, 3));
        let setup = crate::openpal3::combat::setup::BattleSetup::new(
            state.party(),
            state.stats(),
            state.magic(),
            &data,
            [None; 6],
            Opening::PartyReady,
            crate::openpal3::combat::CombatRng::new(1),
            state.money(),
        )
        .unwrap();
        let mut battle = setup.battle;
        let initial = battle.actor(0).unwrap().ai;
        assert!(initial.enabled && initial.attack && initial.magic);
        let updated = PlayerAiStrategy {
            item: true,
            magic: false,
            ..initial
        };
        assert!(battle.set_actor_ai(0, updated));
        BattleSettlement::prepare(&battle, &state, &data, BattleOutcome::Victory, false)
            .unwrap()
            .commit(&mut state)
            .unwrap();
        assert_eq!(state.party().strategies[0], updated);
        assert_eq!(state.party().formation_slot(0), Some(3));
    }

    fn shipped_pal3a_title_data() -> StatsData {
        use common::store_ext::StoreExt2;

        let game = crate::GameType::PAL3A;
        let vfs = packfs::init_virtual_fs(std::env::var("PAL3A_ASSET_PATH").unwrap(), None);
        let database = vfs
            .read_to_end("/basedata/basedata/cbdata/PAL3A_Softstar.gdb")
            .unwrap();
        let combat = vfs
            .read_to_end_from_gbk("/basedata/basedata/datascript/combat.ini")
            .unwrap();
        let names = vfs
            .read_to_end_from_gbk("/basedata/basedata/datascript/NameSys.txt")
            .unwrap();
        let mut data = StatsData::load_for_game(&database, &combat, game).unwrap();
        data.load_status_title_thresholds(&names).unwrap();
        data
    }

    #[test]
    #[ignore = "requires PAL3A_ASSET_PATH"]
    fn shipped_pal3a_low_cash_title_combines_deal_and_battle_payouts() {
        use crate::scripting::sce::commands::{DealCart, DealConfig};

        let game = crate::GameType::PAL3A;
        let data = shipped_pal3a_title_data();
        let prop = data
            .item(crate::openpal3::completion::HEMOSTATIC_HERB_ID)
            .unwrap();
        let gear = data
            .items_in_database_order()
            .find(|item| item.category == 11 && item.price > 0)
            .unwrap();
        let mut config = DealConfig::parse("");
        config.prop.push(prop.id as i32);
        config.equip.push(gear.id as i32);
        let mut initial = PersistentState::new(game.app_name().into());
        for _ in 0..98 {
            initial.set_battle_money(prop.price + 49);
            assert_eq!(
                config.buy(&mut initial, &data, prop.id as i32, -1, 1),
                Some(prop.price)
            );
        }
        initial.set_battle_money(prop.price + 50);
        assert_eq!(
            config.buy(&mut initial, &data, prop.id as i32, -1, 1),
            Some(prop.price)
        );
        let mut cart = DealCart::default();
        cart.add(gear.id, 1);
        initial.set_battle_money(gear.price - 1);
        assert_eq!(cart.settle(&config, &mut initial, &data, -1), None);
        initial.set_battle_money(gear.price + 49);
        assert_eq!(
            cart.settle(&config, &mut initial, &data, -1),
            Some(gear.price)
        );
        assert_eq!(initial.inventory().quantity(6601), 0);
        let saved = serde_json::to_string(&initial).unwrap();
        assert_eq!(data.combat_role(7801).unwrap().money, 5);
        for (outcome, available, cash, escaped, money, awards) in [
            (BattleOutcome::Other, true, 44, false, 49, 1),
            (BattleOutcome::Other, true, 45, false, 50, 0),
            (BattleOutcome::Other, false, 44, false, 44, 0),
            (BattleOutcome::Other, true, 44, true, 44, 0),
            (BattleOutcome::Victory, true, 44, false, 49, 1),
            (BattleOutcome::Defeat, true, 44, false, 44, 0),
        ] {
            let mut state: PersistentState = serde_json::from_str(&saved).unwrap();
            state.set_battle_money(cash);
            let mut actors = std::array::from_fn(|slot| {
                if slot >= 5 || !state.party().contains(slot as i32) {
                    return None;
                }
                let ch = state.stats().character(slot as i32).unwrap();
                Some(PhysicalActor::new(
                    ch.level(),
                    state.stats().attributes(slot as i32, &data).unwrap(),
                    ch.current(),
                ))
            });
            let mut enemy = PhysicalActor::new(1, Attributes::default(), Resources::default());
            enemy.role_id = Some(7801);
            enemy.vitals.enabled = false;
            enemy.escaped = escaped;
            actors[5] = Some(enemy);
            let mut battle = BattleState::new(actors, Opening::Normal, 1, cash);
            battle.set_game(game);
            let plan =
                BattleSettlement::prepare(&battle, &state, &data, outcome, available).unwrap();
            let report = plan.commit(&mut state).unwrap();
            assert_eq!(state.money(), money, "{outcome:?}");
            assert_eq!(state.inventory().quantity(6601), awards, "{outcome:?}");
            if outcome == BattleOutcome::Other {
                assert_eq!(report.applied_experience, [0; 5]);
                assert!(report.items.is_empty());
            }
            if awards == 1 {
                let earned = serde_json::to_string(&state).unwrap();
                let mut reloaded: PersistentState = serde_json::from_str(&earned).unwrap();
                reloaded.record_low_cash_title(1, &data);
                assert_eq!(reloaded.inventory().quantity(6601), 1);
            }
        }
    }

    #[test]
    #[ignore = "requires PAL3A_ASSET_PATH"]
    fn shipped_pal3a_normal_attacks_share_one_inventory_reward() {
        use crate::openpal3::completion::{
            AttackTitleEvent::Normal,
            NormalAttackTitleSource::{LeiYuange, NangongHuang, WangPengxu, WenHui, XingXuan},
        };

        let data = shipped_pal3a_title_data();
        let mut state = PersistentState::new(crate::GameType::PAL3A.app_name().into());
        for source in [NangongHuang, WenHui, WangPengxu, XingXuan, LeiYuange] {
            state.record_attack_titles(&[Normal(source); 2999], &data);
        }
        assert!(!state.inventory().contains(6610));

        let saved = serde_json::to_string(&state).unwrap();
        for sources in [
            [WenHui, NangongHuang, WangPengxu, XingXuan, LeiYuange],
            [NangongHuang, WenHui, WangPengxu, XingXuan, LeiYuange],
            [WangPengxu, WangPengxu, WenHui, XingXuan, LeiYuange],
            [XingXuan, WangPengxu, WenHui, NangongHuang, LeiYuange],
            [LeiYuange, XingXuan, WangPengxu, WenHui, NangongHuang],
        ] {
            let mut restored: PersistentState = serde_json::from_str(&saved).unwrap();
            restored.record_attack_titles(&sources.map(Normal), &data);
            assert_eq!(restored.inventory().quantity(6610), 1);
        }

        let mut pal3 = PersistentState::new(crate::GameType::PAL3.app_name().into());
        pal3.record_attack_titles(&[Normal(LeiYuange); 3000], &data);
        assert!(!pal3.inventory().contains(6610));
    }

    #[test]
    #[ignore = "requires PAL3A_ASSET_PATH"]
    fn shipped_pal3a_critical_and_normal_rewards_stack_in_retail_order_after_reload() {
        use crate::openpal3::completion::{
            AttackTitleEvent::{
                LeiYuangeCritical, NangongHuangCritical, Normal, WangPengxuCritical,
                WenHuiCritical, XingXuanCritical,
            },
            NormalAttackTitleSource::{LeiYuange, NangongHuang, WangPengxu, WenHui, XingXuan},
        };

        let data = shipped_pal3a_title_data();
        let mut state = PersistentState::new(crate::GameType::PAL3A.app_name().into());
        let nangong_huang = [NangongHuangCritical, Normal(NangongHuang)];
        let wen_hui = [WenHuiCritical, Normal(WenHui)];
        let wang_pengxu = [WangPengxuCritical, Normal(WangPengxu)];
        let xing_xuan = [XingXuanCritical, Normal(XingXuan)];
        let lei_yuange = [LeiYuangeCritical, Normal(LeiYuange)];
        let packets = [nangong_huang, wen_hui, wang_pengxu, xing_xuan, lei_yuange];
        for packet in packets {
            state.record_attack_titles(&packet.repeat(299), &data);
            state.record_attack_titles(&[packet[1]; 2700], &data);
        }
        assert!(state.inventory().stacks().is_empty());

        let saved = serde_json::to_string(&state).unwrap();
        for first in packets {
            let mut restored: PersistentState = serde_json::from_str(&saved).unwrap();
            restored.record_attack_titles(&first, &data);
            assert_eq!(
                restored
                    .inventory()
                    .stacks()
                    .iter()
                    .map(|stack| (stack.id, stack.count))
                    .collect::<Vec<_>>(),
                [(6611, 1), (6610, 1)]
            );
            let mut restored: PersistentState =
                serde_json::from_str(&serde_json::to_string(&restored).unwrap()).unwrap();
            for packet in packets {
                restored.record_attack_titles(&packet, &data);
            }
            assert_eq!(restored.inventory().quantity(6611), 1);
            assert_eq!(restored.inventory().quantity(6610), 1);
        }

        let mut pal3 = PersistentState::new(crate::GameType::PAL3.app_name().into());
        pal3.record_attack_titles(&lei_yuange.repeat(300), &data);
        assert!(!pal3.inventory().contains(6611));
    }

    #[test]
    #[ignore = "requires PAL3A_ASSET_PATH"]
    fn shipped_pal3a_hemostatic_herb_title_counts_accepted_field_use_and_resumes() {
        use crate::openpal3::states::stats::Resource;

        let data = shipped_pal3a_title_data();
        let mut state = PersistentState::new(crate::GameType::PAL3A.app_name().into());
        state.stats_mut().fill_all_resources(&data);
        state.inventory_mut().add_stack(6201, 3);
        state.record_hemostatic_herb_title(298, &data);
        assert!(!state.use_item(0, 6201, &data));
        assert_eq!(state.inventory().quantity(6201), 3);

        assert!(state.stats_mut().set_resource(0, Resource::Hp, 1, &data));
        assert!(state.use_item(0, 6201, &data));
        assert_eq!(state.inventory().quantity(6201), 2);
        assert!(!state.inventory().contains(6604));

        let mut restored: PersistentState =
            serde_json::from_str(&serde_json::to_string(&state).unwrap()).unwrap();
        restored.record_hemostatic_herb_title(1, &data);
        assert_eq!(restored.inventory().quantity(6604), 1);
        assert!(restored.stats_mut().set_resource(0, Resource::Hp, 1, &data));
        assert!(restored.use_item(0, 6201, &data));
        assert_eq!(restored.inventory().quantity(6604), 1);

        let mut pal3 = PersistentState::new(crate::GameType::PAL3.app_name().into());
        pal3.record_hemostatic_herb_title(300, &data);
        assert!(!pal3.inventory().contains(6604));
    }

    #[test]
    #[ignore = "requires PAL3A_ASSET_PATH"]
    fn shipped_pal3a_spirit_restoring_pill_title_shares_field_and_battle_progress() {
        use crate::openpal3::states::stats::Resource;

        let data = shipped_pal3a_title_data();
        let mut state = PersistentState::new(crate::GameType::PAL3A.app_name().into());
        state.stats_mut().fill_all_resources(&data);
        state.inventory_mut().add_stack(6206, 3);
        state.record_spirit_restoring_pill_title(298, &data);
        assert!(state.stats_mut().set_resource(0, Resource::Hp, 1, &data));
        assert!(!state.use_item(0, 6206, &data));
        assert_eq!(state.inventory().quantity(6206), 3);

        assert!(state.stats_mut().set_resource(0, Resource::Mp, 0, &data));
        assert!(state.use_item(0, 6206, &data));
        assert_eq!(state.inventory().quantity(6206), 2);
        assert!(!state.inventory().contains(6605));

        let round_trip = |state: &PersistentState| -> PersistentState {
            serde_json::from_str(&serde_json::to_string(state).unwrap()).unwrap()
        };
        let mut restored = round_trip(&state);
        restored.record_spirit_restoring_pill_title(1, &data);
        assert_eq!(restored.inventory().quantity(6605), 1);
        restored.inventory_mut().remove_one(6605);
        let mut restored = round_trip(&restored);
        restored.record_spirit_restoring_pill_title(1, &data);
        assert!(!restored.inventory().contains(6605));
        assert!(!restored.inventory().contains(6604));

        let mut pal3 = PersistentState::new(crate::GameType::PAL3.app_name().into());
        pal3.record_spirit_restoring_pill_title(300, &data);
        assert!(!pal3.inventory().contains(6605));
    }

    #[test]
    #[ignore = "requires PAL3A_ASSET_PATH"]
    fn shipped_pal3a_money_heal_title_resumes_and_awards_once() {
        let data = shipped_pal3a_title_data();
        let mut state = PersistentState::new(crate::GameType::PAL3A.app_name().into());
        state.record_money_heal_title(299, &data);
        assert!(!state.inventory().contains(6608));
        let mut restored: PersistentState =
            serde_json::from_str(&serde_json::to_string(&state).unwrap()).unwrap();
        restored.record_money_heal_title(1, &data);
        assert!(restored.inventory().contains(6608));
        restored.inventory_mut().remove_one(6608);
        restored.record_money_heal_title(2, &data);
        assert!(!restored.inventory().contains(6608));

        let mut pal3 = PersistentState::new(crate::GameType::PAL3.app_name().into());
        pal3.record_money_heal_title(300, &data);
        assert!(!pal3.inventory().contains(6608));
    }

    #[test]
    #[ignore = "requires PAL3A_ASSET_PATH"]
    fn shipped_pal3a_poison_cleanse_title_resumes_and_awards_once() {
        let data = shipped_pal3a_title_data();
        let mut state = PersistentState::new(crate::GameType::PAL3A.app_name().into());
        let skill = data.magic(4105).unwrap();
        assert_eq!(skill.target_mode, 1);
        for _ in 0..10 {
            assert!(state.advance_level(0, &data));
        }
        state.magic_mut().learn(0, 4105, &data);
        state.stats_mut().fill_all_resources(&data);
        state.stats_mut().set_poison(0, 0, 1);
        state.record_poison_cleanse_title(199, &data);
        assert!(state.cast_field_magic(0, 0, skill, &data, || panic!("cure drew RNG")));
        assert!(!state.inventory().contains(6609));

        let mut restored: PersistentState =
            serde_json::from_str(&serde_json::to_string(&state).unwrap()).unwrap();
        restored.record_poison_cleanse_title(1, &data);
        assert!(restored.inventory().contains(6609));
        restored.inventory_mut().remove_one(6609);
        restored.record_poison_cleanse_title(1, &data);
        assert!(!restored.inventory().contains(6609));
    }

    #[test]
    #[ignore = "requires PAL3A_ASSET_PATH"]
    fn shipped_pal3a_victory_streak_title_resets_only_on_defeat() {
        let game = crate::GameType::PAL3A;
        let data = shipped_pal3a_title_data();
        let thresholds = data.status_title_thresholds().unwrap();
        let mut initial = PersistentState::new(game.app_name().into());
        for _ in 0..199 {
            initial.record_victory_streak_title(BattleOutcome::Victory, thresholds);
        }
        assert!(!initial.inventory().contains(6612));
        let saved = serde_json::to_string(&initial).unwrap();
        let settle = |state: &mut PersistentState, outcome| {
            let actors = std::array::from_fn(|slot| {
                if slot >= 5 || !state.party().contains(slot as i32) {
                    return None;
                }
                let ch = state.stats().character(slot as i32).unwrap();
                Some(PhysicalActor::new(
                    ch.level(),
                    state.stats().attributes(slot as i32, &data).unwrap(),
                    ch.current(),
                ))
            });
            let mut battle = BattleState::new(actors, Opening::Normal, 1, 0);
            battle.set_game(game);
            BattleSettlement::prepare(&battle, state, &data, outcome, false)
                .unwrap()
                .commit(state)
                .unwrap();
        };
        let mut after_flee: PersistentState = serde_json::from_str(&saved).unwrap();
        settle(&mut after_flee, BattleOutcome::Other);
        assert!(!after_flee.inventory().contains(6612));
        settle(&mut after_flee, BattleOutcome::Victory);
        settle(&mut after_flee, BattleOutcome::Defeat);
        settle(&mut after_flee, BattleOutcome::Victory);
        assert_eq!(
            after_flee
                .inventory()
                .stacks()
                .iter()
                .filter(|stack| stack.id == 6612)
                .map(|stack| stack.count)
                .sum::<i32>(),
            1
        );

        let mut after_defeat: PersistentState = serde_json::from_str(&saved).unwrap();
        settle(&mut after_defeat, BattleOutcome::Defeat);
        settle(&mut after_defeat, BattleOutcome::Victory);
        assert!(!after_defeat.inventory().contains(6612));
    }

    #[test]
    #[ignore = "requires PAL3A_ASSET_PATH"]
    fn shipped_pal3a_imbibe_title_counts_marked_slots_only_on_victory() {
        let game = crate::GameType::PAL3A;
        let data = shipped_pal3a_title_data();
        let thresholds = data.status_title_thresholds().unwrap();
        let mut initial = PersistentState::new(game.app_name().into());
        initial.record_imbibe_victory_title(998, thresholds);
        let saved = serde_json::to_string(&initial).unwrap();
        let reward_count = |state: &PersistentState| -> i32 {
            state
                .inventory()
                .stacks()
                .iter()
                .filter(|stack| stack.id == 6623)
                .map(|stack| stack.count)
                .sum()
        };
        assert_eq!(reward_count(&initial), 0);

        for (outcome, marked, expected) in [
            (BattleOutcome::Defeat, 2, 0),
            (BattleOutcome::Other, 2, 0),
            (BattleOutcome::Victory, 0, 0),
            (BattleOutcome::Victory, 1, 0),
            (BattleOutcome::Victory, 2, 1),
        ] {
            let mut state: PersistentState = serde_json::from_str(&saved).unwrap();
            let actors = std::array::from_fn(|slot| {
                if slot < 5 && state.party().contains(slot as i32) {
                    let ch = state.stats().character(slot as i32).unwrap();
                    let mut attrs = state.stats().attributes(slot as i32, &data).unwrap();
                    attrs.attack = 500;
                    Some(PhysicalActor::new(ch.level(), attrs, ch.current()))
                } else if (5..8).contains(&slot) {
                    let mut actor = PhysicalActor::new(
                        1,
                        Attributes {
                            hp: 100,
                            ..Default::default()
                        },
                        Resources {
                            hp: i32::from(slot < 5 + marked),
                            ..Default::default()
                        },
                    );
                    actor.role_id = Some(7301);
                    actor.element_table = [1; 5];
                    Some(actor)
                } else {
                    None
                }
            });
            let mut battle = BattleState::new(actors, Opening::Normal, 1, 0);
            battle.set_game(game);
            assert_eq!(battle.resolve_pal3a_imbibe_nimbus().len(), marked);
            let plan = BattleSettlement::prepare(&battle, &state, &data, outcome, false).unwrap();
            assert_eq!(reward_count(&state), 0);
            plan.commit(&mut state).unwrap();
            assert_eq!(reward_count(&state), expected);
            if expected == 1 {
                state.record_imbibe_victory_title(1, thresholds);
                assert_eq!(reward_count(&state), 1);
            }
        }
    }

    #[test]
    fn pal3_family_handbook_unlocks_defeated_enemy_roles_only_once() {
        for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
            let (mut state, battle, _) = fixture();
            let data = crate::openpal3::loaders::stats::test_data_with_combat_for_game(
                game,
                &[RoleDefinition {
                    id: 706,
                    ..Default::default()
                }],
                &[],
                &[],
            );
            let plan =
                BattleSettlement::prepare(&battle, &state, &data, BattleOutcome::Defeat, false)
                    .unwrap();
            plan.commit(&mut state).unwrap();
            assert_eq!(state.handbook_records(), &[706]);
            assert!(!state.unlock_handbook(706));
        }
    }

    #[test]
    fn prepared_settlement_is_atomic_and_rejects_stale_world_without_partial_rewards() {
        let (mut state, battle, data) = fixture();
        let before = state.battle_fields();
        let plan = BattleSettlement::prepare(&battle, &state, &data, BattleOutcome::Victory, true)
            .unwrap();
        assert_eq!(state.battle_fields(), before);
        assert_eq!(plan.report().pending_experience[0], 130);
        state.add_money(1);
        let changed = state.battle_fields();
        assert_eq!(plan.commit(&mut state), Err(SettlementFailure::StaleWorld));
        assert_eq!(state.battle_fields(), changed);
    }

    #[test]
    fn story_commit_awards_and_refills_once_without_replacing_unrelated_world_state() {
        let (mut state, battle, data) = fixture();
        let mut lifecycle = StoryBattleLifecycle::default();
        let id = lifecycle.request([706, 0, 0, 0, 0, 0], false).unwrap();
        lifecycle.begin(id).unwrap();
        lifecycle
            .finish_presentation(id, BattleOutcome::Victory)
            .unwrap();
        let first = BattleSettlement::prepare(&battle, &state, &data, BattleOutcome::Victory, true)
            .unwrap();
        let duplicate =
            BattleSettlement::prepare(&battle, &state, &data, BattleOutcome::Victory, true)
                .unwrap();
        state.advance_play_time(5.0);
        let action = lifecycle
            .settle(id, || first.commit(&mut state).map(|_| ()))
            .unwrap();
        assert_eq!(
            action,
            BattleReturn::ContinueStory {
                restore_input: false
            }
        );
        assert_eq!(state.stats().character(0).unwrap().experience(), 130);
        assert_eq!(state.stats().character(0).unwrap().current().hp, 96);
        assert_eq!(state.money(), 133);
        assert_eq!(state.inventory().quantity(42), 2);
        assert_eq!(state.play_seconds(), 5);
        let restored: PersistentState =
            serde_json::from_str(&serde_json::to_string(&state).unwrap()).unwrap();
        assert_eq!(restored.battle_fields(), state.battle_fields());
        assert!(
            lifecycle
                .settle(id, || duplicate.commit(&mut state).map(|_| ()))
                .is_err()
        );
        assert_eq!(state.stats().character(0).unwrap().experience(), 130);
        assert_eq!(state.inventory().quantity(42), 2);
    }

    #[test]
    fn result_cards_preserve_battle_refills_conditions_and_ko_before_world_repair() {
        let (mut state, battle, _) = fixture();
        let data = test_data_with_combat_items(
            &[RoleDefinition {
                id: 706,
                experience: 100,
                money: 10,
                reward_item: 42,
                reward_item_count: 2,
                ..Default::default()
            }],
            &[MagicDefinition {
                id: 301,
                kind: 2,
                elements: [false, false, true, false, false],
                usable_by: [true, false, false, false, false],
                proficiency_uses: [15, 30, 45],
                ..Default::default()
            }],
            &[ItemDefinition {
                id: 6603,
                category: 11,
                ..Default::default()
            }],
        );
        let mut value = serde_json::to_value(&state).unwrap();
        value["magic"]["learned"][0]["301"]["uses"] = serde_json::json!(15);
        state = serde_json::from_value(value).unwrap();
        state.party_mut().set_in_team(1, true);
        let mut actors = std::array::from_fn(|role| battle.actor(role).cloned());
        actors[0].as_mut().unwrap().poison.active[3] = true;
        let maximum = state.stats().attributes(1, &data).unwrap();
        let mut defeated = PhysicalActor::new(
            state.stats().character(1).unwrap().level(),
            maximum,
            Resources {
                hp: 0,
                qi: 2,
                mp: 3,
            },
        );
        defeated.vitals.enabled = false;
        actors[1] = Some(defeated);
        let battle = BattleState::new(actors, Opening::PartyReady, 1, battle.money());
        let original = state.clone();
        let before = state.battle_fields();
        let plan = BattleSettlement::prepare(&battle, &state, &data, BattleOutcome::Victory, true)
            .unwrap();
        assert_eq!(state.battle_fields(), before);
        assert_eq!(
            plan.report().gains,
            [
                Gain::Level { role: 0, level: 2 },
                Gain::SpellLevel {
                    role: 0,
                    spell: 301,
                    level: 2
                },
            ]
        );
        let live = plan.report().result_cards[0].unwrap();
        assert_eq!(live.current, live.maximum);
        assert_eq!(live.current.hp, 96);
        assert_eq!(live.conditions, [false, false, false, true, false]);
        assert_eq!(live.spell_uses, [0, 0, 0, 15, 0, 0]);
        let ko = plan.report().result_cards[1].unwrap();
        assert_eq!(ko.current.hp, 0);
        assert_eq!(ko.earned_experience, 0);
        let report = plan.commit(&mut state).unwrap();
        assert_eq!(report.result_cards[1].unwrap(), ko);
        assert_eq!(
            state.stats().character(0).unwrap().poisons(),
            &[0, 0, 0, 1, 0]
        );
        assert_eq!(state.stats().character(1).unwrap().current().hp, 1);
        assert_eq!(battle.actor(1).unwrap().vitals.current.hp, 0);
        for (outcome, available) in [
            (BattleOutcome::Victory, false),
            (BattleOutcome::Defeat, true),
        ] {
            let plan =
                BattleSettlement::prepare(&battle, &original, &data, outcome, available).unwrap();
            assert!(plan.report().gains.is_empty());
            assert!(plan.report().result_cards.iter().all(Option::is_none));
        }
    }

    #[test]
    fn missing_reward_data_never_mutates_stats_or_inventory() {
        let (state, battle, _) = fixture();
        let data = test_data_with_combat_items(
            &[RoleDefinition {
                id: 706,
                experience: 100,
                money: 10,
                reward_item: 987654,
                reward_item_count: 1,
                ..Default::default()
            }],
            &[],
            &[ItemDefinition {
                id: 6603,
                category: 11,
                ..Default::default()
            }],
        );
        let before = state.battle_fields();
        assert!(matches!(
            BattleSettlement::prepare(&battle, &state, &data, BattleOutcome::Victory, true),
            Err(SettlementFailure::UnknownItem)
        ));
        assert_eq!(state.battle_fields(), before);
    }

    #[test]
    fn dispatched_spell_credit_is_committed_only_on_victory_and_promoted_only_for_live_rewards() {
        use super::super::magic::SpellTargets;
        let (mut original, baseline, _) = fixture();
        let data = test_data_with_combat_items(
            &[RoleDefinition {
                id: 706,
                experience: 100,
                ..Default::default()
            }],
            &[MagicDefinition {
                id: 301,
                kind: 2,
                target_mode: 3,
                prerequisite: -1,
                usable_by: [true, false, false, false, false],
                elements: [false, false, true, false, false],
                resource_amounts: std::array::from_fn(|index| if index == 0 { -25 } else { 0 }),
                proficiency_uses: [15, 30, 45],
                ..Default::default()
            }],
            &[ItemDefinition {
                id: 6603,
                category: 11,
                ..Default::default()
            }],
        );
        let mut value = serde_json::to_value(original.magic()).unwrap();
        value["learned"][0]["301"]["uses"] = serde_json::json!(14);
        *original.magic_mut() = serde_json::from_value(value).unwrap();
        let mut battle = baseline.with_party_magic(original.magic().clone());
        battle
            .resolve_player_spell(0, 301, SpellTargets::Single(5), [true; 11], &data)
            .unwrap();
        assert_eq!(original.magic().progress(0, 301).unwrap().uses, 14);
        assert_eq!(
            battle.party_magic().unwrap().progress(0, 301).unwrap().uses,
            15
        );
        assert_eq!(
            battle
                .party_magic()
                .unwrap()
                .progress(0, 301)
                .unwrap()
                .level,
            0
        );
        for (outcome, rewards, dead, expected_rank, expected_uses) in [
            (BattleOutcome::Victory, true, false, 1, 15),
            (BattleOutcome::Victory, true, true, 0, 15),
            (BattleOutcome::Victory, false, false, 0, 15),
            (BattleOutcome::Other, true, false, 0, 15),
            (BattleOutcome::Defeat, true, false, 0, 14),
        ] {
            let mut state = original.clone();
            let mut actors = std::array::from_fn(|slot| battle.actor(slot).cloned());
            if dead {
                let caster = actors[0].as_mut().unwrap();
                caster.vitals.enabled = false;
                caster.vitals.current.hp = 0;
            }
            let battle = BattleState::new(actors, Opening::PartyReady, 1, battle.money())
                .with_party_magic(battle.party_magic().unwrap().clone());
            let before = state.battle_fields();
            let plan = BattleSettlement::prepare(&battle, &state, &data, outcome, rewards).unwrap();
            assert_eq!(state.battle_fields(), before);
            plan.commit(&mut state).unwrap();
            let progress = state.magic().progress(0, 301).unwrap();
            assert_eq!(
                (progress.level, progress.uses),
                (expected_rank, expected_uses)
            );
            let restored: PersistentState =
                serde_json::from_str(&serde_json::to_string(&state).unwrap()).unwrap();
            assert_eq!(restored.magic(), state.magic());
            assert_eq!(
                battle
                    .party_magic()
                    .unwrap()
                    .progress(0, 301)
                    .unwrap()
                    .level,
                0
            );
        }
    }

    #[test]
    fn flee_settlement_matches_native_4ed870() {
        let (mut state, baseline, data) = fixture();
        state.party_mut().set_in_team(1, true);
        state.set_battle_favor(0, 50);
        state.set_battle_favor(1, 50);
        let before_r0 = state.stats().character(0).unwrap().current();
        let before_r1 = state.stats().character(1).unwrap().current();
        let mut actors = std::array::from_fn(|slot| baseline.actor(slot).cloned());
        let role0 = actors[0].as_mut().unwrap();
        role0.vitals.current.hp = 42;
        role0.vitals.current.qi = 7;
        role0.vitals.current.mp = 3;
        role0.poison.active[0] = true;
        let max1 = state.stats().attributes(1, &data).unwrap();
        let mut role1 = PhysicalActor::new(
            state.stats().character(1).unwrap().level(),
            max1,
            Resources {
                hp: 0,
                qi: 0,
                mp: 0,
            },
        );
        role1.vitals.enabled = false;
        actors[1] = Some(role1);
        let battle = BattleState::new(actors, Opening::PartyReady, 1, 123);

        let plan =
            BattleSettlement::prepare(&battle, &state, &data, BattleOutcome::Other, true).unwrap();
        let report = plan.commit(&mut state).unwrap();

        assert_eq!(report.pending_experience, [0; 5]);
        assert_eq!(report.applied_experience, [0; 5]);
        assert_eq!(report.money_gained, 0);
        assert!(report.items.is_empty());
        assert!(report.gains.is_empty());
        assert_eq!(report.result_cards, [None; 5]);
        assert_eq!(state.battle_fields().money, 123);

        let after_r0 = state.stats().character(0).unwrap().current();
        assert_eq!(after_r0.hp, 42);
        assert_eq!(after_r0.qi, before_r0.qi);
        assert_eq!(after_r0.mp, before_r0.mp);
        assert_eq!(state.stats().character(0).unwrap().poisons(), &[0; 5]);
        assert_eq!(state.battle_fields().favor[0], 50);

        let after_r1 = state.stats().character(1).unwrap().current();
        assert_eq!(after_r1.hp, 1);
        assert_eq!(after_r1.qi, before_r1.qi);
        assert_eq!(after_r1.mp, before_r1.mp);
        assert_eq!(state.battle_fields().favor[1], 48);
    }

    #[test]
    #[ignore = "requires original assets and PAL3_SPELL_COPYBACK_ORACLE"]
    fn original_owned_spell_use_and_rank_settlement_copyback_match() {
        use super::super::magic::SpellTargets;
        use common::store_ext::StoreExt2;
        use serde::Deserialize;
        #[derive(Deserialize)]
        struct Case {
            source: usize,
            spell_id: u32,
            reward_group: bool,
            outcome: u8,
            dead: bool,
            before: [u8; 2],
            after_saved: [u8; 2],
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
            &std::fs::read(std::env::var("PAL3_SPELL_COPYBACK_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        assert!(!oracle.cases.is_empty());
        for (index, case) in oracle.cases.iter().enumerate() {
            let (mut state, baseline, _) = fixture();
            let mut magic = serde_json::to_value(state.magic()).unwrap();
            magic["learned"][case.source][case.spell_id.to_string()] = serde_json::json!({
                "level": case.before[0], "uses": case.before[1],
            });
            *state.magic_mut() = serde_json::from_value(magic).unwrap();
            let mut actors = std::array::from_fn(|slot| baseline.actor(slot).cloned());
            for role in 0..5 {
                state.party_mut().set_in_team(role, true);
                let character = state.stats().character(role).unwrap();
                let mut maximum = state.stats().attributes(role, &data).unwrap();
                maximum.mp = 100;
                actors[role as usize] = Some(PhysicalActor::new(
                    character.level(),
                    maximum,
                    Resources {
                        hp: 10,
                        qi: 100,
                        mp: 100,
                    },
                ));
            }
            let mut battle = BattleState::new(actors, Opening::PartyReady, 6, 123)
                .with_party_magic(state.magic().clone());
            let targets = if data.magic(case.spell_id).unwrap().target_mode == 3 {
                SpellTargets::Single(5)
            } else {
                let mut mask = [false; 11];
                mask[5] = true;
                SpellTargets::Group(mask)
            };
            battle
                .resolve_player_spell(case.source, case.spell_id, targets, [true; 11], &data)
                .unwrap();
            let mut actors = std::array::from_fn(|slot| battle.actor(slot).cloned());
            if case.dead {
                actors[case.source].as_mut().unwrap().vitals.enabled = false;
                actors[case.source].as_mut().unwrap().vitals.current.hp = 0;
            }
            let battle = BattleState::new(actors, Opening::PartyReady, 6, 123)
                .with_party_magic(battle.party_magic().unwrap().clone());
            BattleSettlement::prepare(
                &battle,
                &state,
                &data,
                if case.outcome == 2 {
                    BattleOutcome::Victory
                } else {
                    BattleOutcome::Defeat
                },
                case.reward_group,
            )
            .unwrap()
            .commit(&mut state)
            .unwrap();
            let progress = state
                .magic()
                .progress(case.source as i32, case.spell_id)
                .unwrap();
            assert_eq!(
                [progress.level, progress.uses],
                case.after_saved,
                "native spell copyback {index}"
            );
        }
        eprintln!(
            "Compared {} native spell-use/rank settlement controls",
            oracle.cases.len()
        );
    }

    #[test]
    #[ignore = "requires original assets and PAL3_SETTLEMENT_ORACLE"]
    fn original_resource_experience_level_money_and_drop_settlement_match() {
        use common::store_ext::StoreExt2;
        let vfs = packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").expect("PAL3_ASSET_PATH"),
            None,
        );
        let database = vfs
            .read_to_end("/basedata/basedata/cbdata/PAL3_Softstar.gdb")
            .unwrap();
        let combat = vfs
            .read_to_end_from_gbk("/basedata/basedata/datascript/combat.ini")
            .unwrap();
        let data = StatsData::load(&database, &combat).unwrap();
        let fixtures: serde_json::Value = serde_json::from_slice(
            &std::fs::read(
                std::env::var("PAL3_SETTLEMENT_ORACLE").expect("PAL3_SETTLEMENT_ORACLE"),
            )
            .unwrap(),
        )
        .unwrap();
        for (case_index, case) in fixtures["cases"]
            .as_array()
            .or_else(|| fixtures["settlement"].as_array())
            .unwrap()
            .iter()
            .enumerate()
        {
            let mut value = serde_json::to_value(PersistentState::new("OpenPAL3".into())).unwrap();
            value["money"] = case["money"].clone();
            value["favor"] = case["favor"].clone();
            for role in 0..5 {
                let before = &case["before"][role];
                value["party"]["members"][role] =
                    serde_json::json!(case["members"].as_u64().unwrap() & (1 << role) != 0);
                let character = &mut value["stats"]["characters"][role];
                character["level"] = before["level"].clone();
                character["experience"] = before["experience"].clone();
                character["base"] = serde_json::to_value(attributes(&before["base"])).unwrap();
                character["current"] = serde_json::to_value(resources(&before["current"])).unwrap();
                character["equipment"][5] = before["weapon"].clone();
            }
            let mut state: PersistentState = serde_json::from_value(value).unwrap();
            let mut actors = std::array::from_fn(|_| None);
            for role in 0..5 {
                let input = &case["party"][role];
                if input.is_null() {
                    continue;
                }
                let mut actor = PhysicalActor::new(
                    state.stats().character(role as i32).unwrap().level(),
                    state.stats().attributes(role as i32, &data).unwrap(),
                    resources(&input["current"]),
                );
                actor.vitals.maximum = resources(&input["maximum"]);
                actor.vitals.enabled = input["enabled"].as_bool().unwrap();
                actor.vitals.removed = input["removed"].as_bool().unwrap();
                actor.experience_bonus_percent = input["exp_bonus"].as_f64().unwrap() as f32;
                actor.money_bonus_percent = input["money_bonus"].as_f64().unwrap() as f32;
                actors[role] = Some(actor);
            }
            for (index, input) in case["enemies"].as_array().unwrap().iter().enumerate() {
                let id = input["role_id"].as_u64().unwrap() as u32;
                let definition = data.combat_role(id).unwrap();
                let mut actor = PhysicalActor::new(
                    definition.level,
                    Attributes {
                        hp: 100,
                        ..Default::default()
                    },
                    Resources {
                        hp: input["hp"].as_i64().unwrap() as i32,
                        qi: 0,
                        mp: 0,
                    },
                );
                actor.role_id = Some(id);
                actor.vitals.enabled = input["enabled"].as_bool().unwrap();
                actor.extra_drop = input["extra_drop"].as_u64().unwrap_or(0) as u32;
                if !actor.vitals.enabled {
                    actor.death_credit = Some(DeathCredit {
                        source: input["killer"].as_i64().unwrap() as i32,
                        time: input["death_time"].as_f64().unwrap() as f32,
                    });
                }
                actors[index + 5] = Some(actor);
            }
            let battle = BattleState::new(
                actors,
                Opening::PartyReady,
                1,
                case["battle_money"].as_i64().unwrap() as i32,
            );
            let outcome = if case["outcome"] == 2 {
                BattleOutcome::Victory
            } else {
                BattleOutcome::Defeat
            };
            let plan = BattleSettlement::prepare(
                &battle,
                &state,
                &data,
                outcome,
                case["reward_group"].as_bool().unwrap(),
            )
            .unwrap();
            for role in 0..5 {
                assert_eq!(
                    i64::from(plan.report().pending_experience[role]),
                    case["pending"][role].as_i64().unwrap(),
                    "case {case_index}"
                );
            }
            let grants: Vec<(u32, i32)> = case["grants"]
                .as_array()
                .unwrap()
                .iter()
                .map(|grant| {
                    (
                        grant[0].as_u64().unwrap() as u32,
                        grant[1].as_i64().unwrap() as i32,
                    )
                })
                .collect();
            assert_eq!(plan.report().items, grants, "case {case_index}");
            if let Some(gains) = case.get("gains") {
                let actual: Vec<_> = plan
                    .report()
                    .gains
                    .iter()
                    .map(|gain| match *gain {
                        Gain::Level { role, level } => serde_json::json!(["level", role, level]),
                        Gain::LearnedSpell { role, spell } => {
                            serde_json::json!(["learned", role, spell])
                        }
                        Gain::SpellLevel { role, spell, level } => {
                            serde_json::json!(["rank", role, spell, level])
                        }
                    })
                    .collect();
                assert_eq!(serde_json::json!(actual), *gains, "case {case_index}");
                if let Some(cards) = case["cards"]
                    .as_array()
                    .filter(|_| case["reward_group"] == true && outcome == BattleOutcome::Victory)
                {
                    for role in 0..5 {
                        let snapshot = plan.report().result_cards[role];
                        let native = &cards[role];
                        if native.is_null() {
                            assert!(snapshot.is_none());
                            continue;
                        }
                        let snapshot = snapshot.unwrap();
                        assert_eq!(snapshot.level, native["level"].as_i64().unwrap() as i32);
                        assert_eq!(
                            snapshot.earned_experience,
                            native["earned_experience"].as_i64().unwrap() as i32
                        );
                        assert_eq!(
                            snapshot.current,
                            resources(&native["current"]),
                            "case {case_index} role {role}"
                        );
                        assert_eq!(
                            snapshot.maximum,
                            resources(&native["maximum"]),
                            "case {case_index} role {role}"
                        );
                        assert_eq!(serde_json::json!(snapshot.spell_uses), native["spell_uses"]);
                        assert_eq!(serde_json::json!(snapshot.conditions), native["conditions"]);
                    }
                } else {
                    assert!(plan.report().result_cards.iter().all(Option::is_none));
                }
            }
            plan.commit(&mut state).unwrap();
            for role in 0..5 {
                let actual = state.stats().character(role as i32).unwrap();
                let expected = &case["after"][role];
                assert_eq!(
                    i64::from(actual.level()),
                    expected["level"].as_i64().unwrap(),
                    "case {case_index} role {role}"
                );
                assert_eq!(
                    i64::from(actual.experience()),
                    expected["experience"].as_i64().unwrap(),
                    "case {case_index} role {role}"
                );
                assert_eq!(
                    actual.base(),
                    attributes(&expected["base"]),
                    "case {case_index} role {role}"
                );
                assert_eq!(
                    actual.current(),
                    resources(&expected["current"]),
                    "case {case_index} role {role}"
                );
                let learned: Vec<u32> = data
                    .magics()
                    .filter(|definition| {
                        state.magic().progress(role as i32, definition.id).is_some()
                    })
                    .map(|definition| definition.id)
                    .collect();
                let expected_learned: Vec<u32> = expected["learned"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|id| id.as_u64().unwrap() as u32)
                    .collect();
                assert_eq!(learned, expected_learned, "case {case_index} role {role}");
            }
            assert_eq!(
                i64::from(state.money()),
                case["after_money"].as_i64().unwrap(),
                "case {case_index}"
            );
            let snapshot = state.battle_fields();
            for role in 0..5 {
                assert_eq!(
                    i64::from(snapshot.favor[role]),
                    case["after_favor"][role].as_i64().unwrap(),
                    "case {case_index}"
                );
            }
        }
    }

    #[test]
    fn escaped_enemy_grants_no_xp_money_or_drops() {
        let (state, battle, data) = fixture();
        let mut actors = std::array::from_fn(|slot| battle.actor(slot).cloned());
        let enemy = actors[5].as_mut().unwrap();
        enemy.vitals.enabled = false;
        enemy.vitals.removed = true;
        enemy.escaped = true;
        enemy.death_credit = None;
        let battle = BattleState::new(actors, Opening::PartyReady, 1, 0);
        let plan = BattleSettlement::prepare(&battle, &state, &data, BattleOutcome::Victory, true)
            .unwrap();
        assert_eq!(plan.report().pending_experience[0], 0);
        assert_eq!(plan.report().money_gained, 0);
        assert!(plan.report().items.is_empty());
    }

    #[test]
    fn pal3a_transformed_slot2_restores_saved_hp_on_victory_and_flee_settlement() {
        let mut enemy = RoleDefinition::default();
        enemy.id = 7301;
        enemy.level = 1;
        enemy.attributes[0] = 100;
        enemy.experience = 0;
        enemy.money = 0;
        let data = crate::openpal3::loaders::stats::test_data_with_combat_for_game(
            crate::GameType::PAL3A,
            &[enemy],
            &[],
            &[],
        );

        let mut state = PersistentState::new("OpenPAL3A".into());
        state.party_mut().set_in_team(2, true);
        let base_level = state.stats().character(2).unwrap().level();
        state.stats_mut().apply_battle_progress(2, 0, base_level);

        let mut actors: [Option<PhysicalActor>; 11] = std::array::from_fn(|_| None);
        for slot in 0..5 {
            if state.party().contains(slot as i32) {
                let ch = state.stats().character(slot as i32).unwrap();
                let mut a = PhysicalActor::new(
                    ch.level(),
                    state.stats().attributes(slot as i32, &data).unwrap(),
                    ch.current(),
                );
                if slot == 2 {
                    a.transformed = true;
                    a.transform_saved_hp = 520;
                    a.transform_saved_max_hp = 850;
                    a.vitals.maximum.hp = 400;
                    a.vitals.current.hp = 123;
                }
                actors[slot] = Some(a);
            }
        }
        let mut defeated = PhysicalActor::new(
            1,
            Attributes {
                hp: 100,
                ..Default::default()
            },
            Resources {
                hp: 0,
                qi: 0,
                mp: 0,
            },
        );
        defeated.role_id = Some(7301);
        defeated.vitals.enabled = false;
        actors[5] = Some(defeated);

        let mut battle = BattleState::new(actors, Opening::PartyReady, 1, 0);
        battle.set_game(crate::GameType::PAL3A);

        // Victory (no level-up) writes back saved pre-transform HP (520), not beast pool HP (123).
        let mut victory_state = state.clone();
        let victory =
            BattleSettlement::prepare(&battle, &victory_state, &data, BattleOutcome::Victory, true)
                .unwrap();
        victory.commit(&mut victory_state).unwrap();
        assert_eq!(
            victory_state.stats().character(2).unwrap().level(),
            base_level
        );
        assert_eq!(
            victory_state.stats().character(2).unwrap().current().hp,
            520
        );

        // Victory (with level-up) refills from saved pre-transform max HP (850 + delta), not 400.
        let mut levelup_state = state.clone();
        levelup_state
            .stats_mut()
            .apply_battle_progress(2, 50_000, base_level);
        let levelup =
            BattleSettlement::prepare(&battle, &levelup_state, &data, BattleOutcome::Victory, true)
                .unwrap();
        levelup.commit(&mut levelup_state).unwrap();
        assert!(levelup_state.stats().character(2).unwrap().level() > base_level);
        assert!(levelup_state.stats().character(2).unwrap().current().hp >= 850);

        // Flee also writes back saved pre-transform HP (520), not beast pool HP (123).
        let mut flee_state = state;
        let flee =
            BattleSettlement::prepare(&battle, &flee_state, &data, BattleOutcome::Other, true)
                .unwrap();
        flee.commit(&mut flee_state).unwrap();
        assert_eq!(flee_state.stats().character(2).unwrap().current().hp, 520);
    }

    #[test]
    fn pal3a_ko_favor_penalty_skips_slot3_and_slot4() {
        let data = test_data_with_combat_items(
            &[RoleDefinition {
                id: 7301,
                experience: 0,
                money: 0,
                ..Default::default()
            }],
            &[],
            &[],
        );
        let mut state = PersistentState::new("OpenPAL3A".into());
        for role in 0..5 {
            state.party_mut().set_in_team(role as i32, true);
            state.set_battle_favor(role, 50);
        }
        let mut actors = std::array::from_fn(|_| None);
        for slot in 0..5 {
            let ch = state.stats().character(slot as i32).unwrap();
            let mut res = ch.current();
            if slot != 0 {
                res.hp = 0;
            }
            let mut a = PhysicalActor::new(
                ch.level(),
                state.stats().attributes(slot as i32, &data).unwrap(),
                res,
            );
            if slot != 0 {
                a.vitals.enabled = false;
            }
            actors[slot] = Some(a);
        }
        let mut defeated = PhysicalActor::new(
            1,
            Attributes {
                hp: 100,
                ..Default::default()
            },
            Resources {
                hp: 0,
                qi: 0,
                mp: 0,
            },
        );
        defeated.role_id = Some(7301);
        defeated.vitals.enabled = false;
        actors[5] = Some(defeated);

        // PAL3: slots 1, 2, 3 lose -2 favor on KO; slot 4 (Changqing) does not.
        let pal3_battle = BattleState::new(actors.clone(), Opening::PartyReady, 1, 0);
        let mut pal3_victory = state.clone();
        BattleSettlement::prepare(
            &pal3_battle,
            &pal3_victory,
            &data,
            BattleOutcome::Victory,
            true,
        )
        .unwrap()
        .commit(&mut pal3_victory)
        .unwrap();
        assert_eq!(pal3_victory.battle_fields().favor[1], 48);
        assert_eq!(pal3_victory.battle_fields().favor[2], 48);
        assert_eq!(pal3_victory.battle_fields().favor[3], 48);
        assert_eq!(pal3_victory.battle_fields().favor[4], 50);

        // PAL3A (`0x4e4254..0x4e426a`): slots 1, 2 lose -2 favor on KO; slots 3 (Xing Xuan) & 4 (Lei Yuange) do not.
        let mut pal3a_battle = BattleState::new(actors, Opening::PartyReady, 1, 0);
        pal3a_battle.set_game(crate::GameType::PAL3A);
        for outcome in [BattleOutcome::Victory, BattleOutcome::Other] {
            let mut pal3a_state = state.clone();
            BattleSettlement::prepare(&pal3a_battle, &pal3a_state, &data, outcome, true)
                .unwrap()
                .commit(&mut pal3a_state)
                .unwrap();
            assert_eq!(pal3a_state.battle_fields().favor[1], 48, "{outcome:?}");
            assert_eq!(pal3a_state.battle_fields().favor[2], 48, "{outcome:?}");
            assert_eq!(pal3a_state.battle_fields().favor[3], 50, "{outcome:?}");
            assert_eq!(pal3a_state.battle_fields().favor[4], 50, "{outcome:?}");
        }
    }

    #[test]
    fn combat_validation_wins_losses_escape_modifiers_learning_and_file_save_reload() {
        let data = test_data_with_combat_items(
            &[RoleDefinition {
                id: 706,
                experience: 100,
                money: 10,
                reward_item: 42,
                reward_item_count: 2,
                ..Default::default()
            }],
            &[
                MagicDefinition {
                    id: 301,
                    kind: 2,
                    usable_by: [true; 5],
                    elements: [true, false, false, false, false],
                    proficiency_uses: [1, 2, 3],
                    successor: 302,
                    successor_rank: 2,
                    learning_level: 1,
                    ..Default::default()
                },
                MagicDefinition {
                    id: 302,
                    kind: 2,
                    usable_by: [true; 5],
                    elements: [true, false, false, false, false],
                    ..Default::default()
                },
            ],
            &[
                ItemDefinition {
                    id: 42,
                    category: 1,
                    ..Default::default()
                },
                ItemDefinition {
                    id: 6603,
                    category: 11,
                    ..Default::default()
                },
            ],
        );
        let mut state = PersistentState::new("OpenPAL3".into());
        state.add_money(200);
        state.set_scene_name("q01".into(), "q01".into());
        assert!(state.add_item(42, 3, &data));
        state.set_five_wheel_charges([1, 2, 3, 4, 5]);
        // Simulate mid-battle item consumption and spell-use progress carried into settlement.
        assert!(state.remove_item(42, &data));
        let mut magic = state.magic().clone();
        assert!(magic.learn(0, 301, &data));
        magic.record_spell_use(0, 301);

        let mut actors = std::array::from_fn(|_| None);
        actors[0] = Some(PhysicalActor::new(
            1,
            state.stats().attributes(0, &data).unwrap(),
            Resources {
                hp: 10,
                qi: 3,
                mp: 5,
            },
        ));
        let mut enemy = PhysicalActor::new(
            1,
            Attributes {
                hp: 100,
                ..Default::default()
            },
            Resources {
                hp: 0,
                qi: 0,
                mp: 0,
            },
        );
        enemy.role_id = Some(706);
        enemy.vitals.enabled = false;
        enemy.death_credit = Some(DeathCredit {
            source: 0,
            time: 1.0,
        });
        actors[5] = Some(enemy);
        let battle = BattleState::new(actors, Opening::PartyReady, 1, 123).with_party_magic(magic);

        let mut lifecycle = StoryBattleLifecycle::default();
        lifecycle
            .configure(crate::openpal3::combat::lifecycle::BattleSettings {
                max_rounds: 12,
                game_over_enabled: true,
                must_fail: false,
            })
            .unwrap();
        let id = lifecycle.request([706, 0, 0, 0, 0, 0], true).unwrap();
        lifecycle.begin(id).unwrap();
        lifecycle
            .finish_presentation(id, BattleOutcome::Victory)
            .unwrap();
        let plan = BattleSettlement::prepare(&battle, &state, &data, BattleOutcome::Victory, true)
            .unwrap();
        let action = lifecycle
            .settle(id, || plan.commit(&mut state).map(|_| ()))
            .unwrap();
        assert_eq!(
            action,
            BattleReturn::ContinueStory {
                restore_input: true
            }
        );
        assert_eq!(lifecycle.take_return(id).unwrap(), Some(action));
        assert_eq!(lifecycle.script_result(), Some(true));
        // Battle modifiers must reset to default once the battle returns.
        assert_eq!(
            lifecycle.settings(),
            crate::openpal3::combat::lifecycle::BattleSettings::default()
        );
        // 3 added - 1 consumed + 2 battle loot = 4
        assert_eq!(state.inventory().quantity(42), 4);
        assert_eq!(state.magic().progress(0, 301).map(|p| p.uses), Some(1));
        assert!(state.magic().progress(0, 302).is_some());

        // On-disk save_to_path -> load_from_path roundtrip preserves all settled combat state.
        let save_path = std::env::temp_dir().join(format!(
            "openpal3_combat_validation_{}.json",
            std::process::id()
        ));
        state.save_to_path(&save_path).unwrap();
        let mut reloaded = PersistentState::load_from_path(state.app_name(), &save_path).unwrap();
        let _ = std::fs::remove_file(&save_path);
        assert_eq!(reloaded.battle_fields(), state.battle_fields());
        assert_eq!(reloaded.inventory().quantity(42), 4);
        assert_eq!(reloaded.magic().progress(0, 301).map(|p| p.uses), Some(1));
        assert!(reloaded.magic().progress(0, 302).is_some());
        assert_eq!(reloaded.five_wheel_charges(), [1, 2, 3, 4, 5]);

        // Escape (`BattleOutcome::Other`) after reload: build a fresh battle from `reloaded`'s
        // post-reload level & attributes, carry back current vitals, 0 rewards,
        // script_result = Some(false), and leave lifecycle ready for subsequent battles.
        let mut flee_actors = std::array::from_fn(|_| None);
        let reloaded_ch = reloaded.stats().character(0).unwrap();
        flee_actors[0] = Some(PhysicalActor::new(
            reloaded_ch.level(),
            reloaded.stats().attributes(0, &data).unwrap(),
            Resources {
                hp: 15,
                qi: 4,
                mp: 6,
            },
        ));
        let mut flee_enemy = PhysicalActor::new(
            1,
            Attributes {
                hp: 100,
                ..Default::default()
            },
            Resources {
                hp: 100,
                qi: 0,
                mp: 0,
            },
        );
        flee_enemy.role_id = Some(706);
        flee_actors[5] = Some(flee_enemy);
        let before_flee_money = reloaded.money();
        let before_flee_exp = reloaded.stats().character(0).unwrap().experience();
        let flee_battle = BattleState::new(flee_actors, Opening::PartyReady, 1, before_flee_money);
        let flee_id = lifecycle.request([706, 0, 0, 0, 0, 0], true).unwrap();
        lifecycle.begin(flee_id).unwrap();
        lifecycle
            .finish_presentation(flee_id, BattleOutcome::Other)
            .unwrap();
        let flee_plan =
            BattleSettlement::prepare(&flee_battle, &reloaded, &data, BattleOutcome::Other, true)
                .unwrap();
        assert_eq!(flee_plan.report().money_gained, 0);
        assert_eq!(flee_plan.report().pending_experience[0], 0);
        assert!(flee_plan.report().items.is_empty());
        let flee_action = lifecycle
            .settle(flee_id, || flee_plan.commit(&mut reloaded).map(|_| ()))
            .unwrap();
        assert_eq!(
            flee_action,
            BattleReturn::ContinueStory {
                restore_input: true
            }
        );
        assert_eq!(lifecycle.take_return(flee_id).unwrap(), Some(flee_action));
        // Native PAL3/PAL3A CBCR_FleeOK sets non-defeat script_result = Some(true).
        assert_eq!(lifecycle.script_result(), Some(true));
        assert_eq!(reloaded.stats().character(0).unwrap().current().hp, 15);
        assert_eq!(reloaded.money(), before_flee_money);
        assert_eq!(
            reloaded.stats().character(0).unwrap().experience(),
            before_flee_exp
        );

        // Story defeat (`game_over = false`) continues story without rewards; fatal defeat returns GameOver.
        for (game_over, expected_return) in [
            (
                false,
                BattleReturn::ContinueStory {
                    restore_input: false,
                },
            ),
            (true, BattleReturn::GameOver),
        ] {
            let mut loss_lifecycle = StoryBattleLifecycle::default();
            loss_lifecycle
                .configure(crate::openpal3::combat::lifecycle::BattleSettings {
                    game_over_enabled: game_over,
                    ..crate::openpal3::combat::lifecycle::BattleSettings::default()
                })
                .unwrap();
            let loss_id = loss_lifecycle.request([706, 0, 0, 0, 0, 0], false).unwrap();
            loss_lifecycle.begin(loss_id).unwrap();
            loss_lifecycle
                .finish_presentation(loss_id, BattleOutcome::Defeat)
                .unwrap();
            let loss_plan = BattleSettlement::prepare(
                &flee_battle,
                &reloaded,
                &data,
                BattleOutcome::Defeat,
                true,
            )
            .unwrap();
            let before_loss = reloaded.battle_fields();
            let loss_action = loss_lifecycle
                .settle(loss_id, || loss_plan.commit(&mut reloaded).map(|_| ()))
                .unwrap();
            assert_eq!(loss_action, expected_return);
            assert_eq!(loss_lifecycle.script_result(), Some(false));
            assert_eq!(reloaded.battle_fields(), before_loss);
        }
    }

    fn resources(value: &serde_json::Value) -> Resources {
        Resources {
            hp: value[0].as_i64().unwrap() as i32,
            qi: value[1].as_i64().unwrap() as i32,
            mp: value[2].as_i64().unwrap() as i32,
        }
    }

    fn attributes(value: &serde_json::Value) -> Attributes {
        Attributes {
            hp: value[0].as_i64().unwrap() as i32,
            qi: value[1].as_i64().unwrap() as i32,
            mp: value[2].as_i64().unwrap() as i32,
            attack: value[3].as_i64().unwrap() as i32,
            defense: value[4].as_i64().unwrap() as i32,
            speed: value[5].as_i64().unwrap() as i32,
            luck: value[6].as_i64().unwrap() as i32,
            elements: std::array::from_fn(|i| value[7 + i].as_i64().unwrap() as i32),
        }
    }
}
