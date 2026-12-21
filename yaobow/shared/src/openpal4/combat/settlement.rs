//! Post-battle evaluation (`CombatPrize` grades S/一/二/三/四), EXP/level-up,
//! money/item drops, and write-back into `Pal4PersistentState`.

use std::collections::BTreeMap;

use crate::openpal4::gameplay::GameplayCatalog;
use crate::openpal4::states::persistent_state::Pal4PersistentState;

use super::battle::BattleSimulation;
use super::catalog::PrizeCategory;
use super::formulas::settlement_exp;
use super::state::{BattleOutcome, CombatSide};

/// Combat evaluation rank (`特/一/二/三/四`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum CombatGrade {
    Special, // 特 (S, >= PRIZE_S = 230)
    First,   // 一 (>= PRIZE_1 = 180)
    Second,  // 二 (>= PRIZE_2 = 130)
    Third,   // 三 (>= PRIZE_3 = 80)
    Fourth,  // 四 (< 80)
}

impl CombatGrade {
    pub fn label(self) -> &'static str {
        match self {
            Self::Special => "特",
            Self::First => "一",
            Self::Second => "二",
            Self::Third => "三",
            Self::Fourth => "四",
        }
    }

    pub fn index(self) -> usize {
        match self {
            Self::Special => 0,
            Self::First => 1,
            Self::Second => 2,
            Self::Third => 3,
            Self::Fourth => 4,
        }
    }
}

#[derive(Debug, Clone)]
pub struct BattleSettlement {
    pub outcome: BattleOutcome,
    pub score: i32,
    pub grade: CombatGrade,
    pub total_base_exp: i32,
    pub exp_per_role: BTreeMap<usize, i32>,
    /// Pre-battle total EXP per role slot (captured in `apply_to_persistent_state`),
    /// used by `CombatEndingWindow` to compute `StaticNeedExp = next_level_exp - cur_exp`
    /// (`pal4_dump.exe` `0x54738e..0x5473d8`).
    pub pre_exp_per_role: BTreeMap<usize, i32>,
    pub level_ups: Vec<(usize, i32, i32)>,
    pub learned_skills: Vec<(usize, i32)>,
    pub money_gained: i32,
    pub items_gained: Vec<(i32, i32)>,
    /// Grade bonus items from `Property.PRIZE_LEVEL` tiers (`pal4_dump.exe` `0x570b20..0x5721fb`),
    /// kept separate from monster drops just like native `EditPrizeLeft`/`EditPrizeRight`.
    pub grade_bonus_items: Vec<(i32, i32)>,
    pub grade_bonus_item: Option<i32>,
    pub defeated_monster_ids: Vec<i32>,
}

impl CombatGrade {
    /// Native grade EXP & money multiplier (`pal4_dump.exe` `0x57148c..0x572038`):
    /// Special = 1.9x, First = 1.6x, Second = 1.3x, Third/Fourth = 1.0x.
    pub fn reward_multiplier(self) -> f32 {
        match self {
            Self::Special => 1.9,
            Self::First => 1.6,
            Self::Second => 1.3,
            Self::Third | Self::Fourth => 1.0,
        }
    }

    /// Native `Property.PRIZE_LEVEL` tiers rolled for each grade (`pal4_dump.exe` `0x570b27..0x5721fb`).
    pub fn prize_level_tiers(self) -> &'static [i32] {
        match self {
            Self::Special => &[4, 3, 2, 1, 5, 6],
            Self::First => &[3, 2, 1, 6],
            Self::Second => &[2, 1, 6],
            Self::Third => &[1],
            Self::Fourth => &[],
        }
    }
}

impl BattleSettlement {
    /// Computes battle rewards, grade, drops, and EXP from a finished `BattleSimulation`.
    pub fn compute(sim: &mut BattleSimulation) -> Self {
        let outcome = sim.outcome();
        if outcome != BattleOutcome::Victory {
            // In `pal4_dump.exe`, `9107` (`cbRole::onStealItem` `0x538760` -> `0x57a330` ->
            // `ItemManager::AddItem` `0x4c6860`) and `9108`/`9123` (`cbRole::onStealMoney`
            // `0x538710` -> `0x57a310` -> `ItemManager::AddMoney` `0x4c5870`) mutate persistent
            // inventory/money immediately during battle, so stolen items/money (and enemy-stolen
            // gold) persist even on Flee or Defeat.
            return Self {
                outcome,
                score: 0,
                grade: CombatGrade::Fourth,
                total_base_exp: 0,
                exp_per_role: BTreeMap::new(),
                pre_exp_per_role: BTreeMap::new(),
                level_ups: Vec::new(),
                learned_skills: Vec::new(),
                money_gained: sim.stolen_money,
                items_gained: sim.stolen_items.clone(),
                grade_bonus_items: Vec::new(),
                grade_bonus_item: None,
                defeated_monster_ids: Vec::new(),
            };
        }

        // Record end-of-battle evaluation bonuses (matches `pal4_dump.exe` 0x573be0..0x573d65).
        // `0x573c23..0x573d15` iterates `cbRoleManager` (active + reserve party members).
        let all_players_alive = sim
            .combatants
            .iter()
            .filter(|c| c.side == CombatSide::Player)
            .all(|c| c.alive())
            && sim.reserve.iter().all(|r| r.hp > 0);
        if all_players_alive {
            sim.prize_tracker.record(PrizeCategory::AllSurvive);
        }
        // `0x573bfd..0x573c1c`: loops all 4 role slots (`[edi+0x248 + i*4] == 0`) and records
        // `EST_UNATTACKED` once per unattacked slot.
        let mut damaged_slots = [false; 4];
        for c in sim
            .combatants
            .iter()
            .filter(|c| c.side == CombatSide::Player)
        {
            if c.took_damage {
                if let Some(slot) = c.role_slot {
                    if slot < 4 {
                        damaged_slots[slot] = true;
                    }
                }
            }
        }
        for r in &sim.reserve {
            if r.took_damage && r.role_slot < damaged_slots.len() {
                damaged_slots[r.role_slot] = true;
            }
        }
        let unattacked_slots = damaged_slots.iter().filter(|&&d| !d).count() as u32;
        sim.prize_tracker
            .record_n(PrizeCategory::Unattacked, unattacked_slots);

        // `0x573c52..0x573c70`: `EST_HP_IN_MAX` for each party role (active + reserve) at full HP.
        let full_hp_players = (sim
            .combatants
            .iter()
            .filter(|c| c.side == CombatSide::Player && c.alive() && c.hp >= c.stats.max_hp)
            .count()
            + sim
                .reserve
                .iter()
                .filter(|r| r.hp > 0 && r.hp >= r.stats.max_hp)
                .count()) as u32;
        sim.prize_tracker
            .record_n(PrizeCategory::HpInMax, full_hp_players);

        if sim.bout_count <= 1 {
            sim.prize_tracker.record(PrizeCategory::WinAtFirstBout);
        }
        let no_monster_acted = sim
            .combatants
            .iter()
            .chain(sim.defeated_monsters.iter())
            .filter(|c| c.side == CombatSide::Enemy)
            .all(|c| c.acted_count == 0);
        if no_monster_acted {
            sim.prize_tracker.record(PrizeCategory::MonsterDidntAct);
        }
        if !sim.killer_actors.is_empty() {
            let first = sim.killer_actors[0];
            if sim.killer_actors.iter().all(|&k| k == first) {
                sim.prize_tracker.record(PrizeCategory::KoByOneRole);
            }
        }

        // `0x573d2f..0x573d65`: compare integer average level of active players vs monsters
        // (`0x5334b0`) and record `EST_LEVEL_UPPER` (party > monster) or `EST_LEVEL_LOWER`
        // (party < monster) with the absolute level delta.
        let (p_lv_sum, p_count) = sim
            .combatants
            .iter()
            .filter(|c| c.side == CombatSide::Player)
            .fold((0i32, 0i32), |(s, n), c| (s + c.stats.level, n + 1));
        let (m_lv_sum, m_count) = sim
            .combatants
            .iter()
            .chain(sim.defeated_monsters.iter())
            .filter(|c| c.side == CombatSide::Enemy)
            .fold((0i32, 0i32), |(s, n), c| (s + c.stats.level, n + 1));
        if p_count > 0 && m_count > 0 {
            let p_avg = p_lv_sum / p_count;
            let m_avg = m_lv_sum / m_count;
            if p_avg > m_avg {
                sim.prize_tracker
                    .record_n(PrizeCategory::LevelUpper, (p_avg - m_avg) as u32);
            } else if m_avg > p_avg {
                sim.prize_tracker
                    .record_n(PrizeCategory::LevelLower, (m_avg - p_avg) as u32);
            }
        }

        // Compute prize score using `CombatPrize` deltas & caps (matches `pal4_dump.exe` 0x573e30):
        // positive contributions clamp down to `cap` (`min`), while non-positive penalties clamp up
        // to their negative `cap` (`max`), preventing a single -5 penalty from slamming to -100.
        let prize = &sim.catalog.prize;
        let mut score = prize.base_score;
        for (&cat, &count) in &sim.prize_tracker.counts {
            let delta = prize.deltas.get(&cat).copied().unwrap_or(0);
            let raw = delta * count as i32;
            let contrib = match prize.caps.get(&cat).copied() {
                Some(cap) => {
                    if raw > 0 {
                        raw.min(cap)
                    } else {
                        raw.max(cap)
                    }
                }
                None => raw,
            };
            score += contrib;
        }

        // Strict `>` thresholds match `pal4_dump.exe` `CombatPrize::GetGrade` (0x573800).
        // Quick combat (`isQuickCombat`, `0x5746d0`) always clamps grade to Fourth (0x573813).
        let grade = if sim.config.quick_combat || sim.config.automatic_entry {
            CombatGrade::Fourth
        } else if score > prize.threshold_s {
            CombatGrade::Special
        } else if score > prize.threshold_1 {
            CombatGrade::First
        } else if score > prize.threshold_2 {
            CombatGrade::Second
        } else if score > prize.threshold_3 {
            CombatGrade::Third
        } else {
            CombatGrade::Fourth
        };

        // Roll money, drops, and base EXP from defeated monsters.
        let mut total_base_exp = 0;
        let mut drop_money = 0i32;
        let mut items_gained = sim.stolen_items.clone();
        let mut defeated_monster_ids = Vec::new();

        let enemy_ids: Vec<(i32, i32)> = sim
            .defeated_monsters
            .iter()
            .chain(sim.combatants.iter())
            // Native settlement admits Dying and Dead, not Fleeing or Fled.
            .filter(|c| c.side == CombatSide::Enemy && !c.alive() && !c.fled)
            .filter_map(|c| c.monster_id.map(|mid| (mid, c.experience_reward)))
            .collect();

        for (monster_id, exp_reward) in enemy_ids {
            total_base_exp += exp_reward.max(0);
            if let Some(def) = sim.catalog.monsters.get(&monster_id).cloned() {
                if def.count_for_stats {
                    defeated_monster_ids.push(monster_id);
                }
                let lo = def.min_drop_money.min(def.max_drop_money) as f32 as f64;
                let hi = def.min_drop_money.max(def.max_drop_money) as f32 as f64;
                // Native adds the unrounded sample to the running total before truncating.
                let money = lo + (hi - lo) * sim.rng.next_probability_wide();
                drop_money = (drop_money as f64 + money) as i32;
                for drop in &def.drops {
                    if drop.item_id != 0 && sim.rng.next_probability_wide() <= drop.rate as f64 {
                        items_gained.push((drop.item_id, 1));
                    }
                }
            }
        }

        // Apply native grade multiplier to monster EXP & drop money (`pal4_dump.exe` `0x57148c..0x572038`):
        // Special = 1.9x, First = 1.6x, Second = 1.3x, Third/Fourth = 1.0x.
        let grade_mult = grade.reward_multiplier();
        if (grade_mult - 1.0).abs() > f32::EPSILON {
            total_base_exp = (total_base_exp as f32 * grade_mult) as i32;
            drop_money = (drop_money as f32 * grade_mult) as i32;
        }
        let money_gained = drop_money + sim.stolen_money;

        // Grade bonus items from `Property.PRIZE_LEVEL` tiers (`pal4_dump.exe` `0x570b20..0x5721fb`).
        let mut raw_bonus_items: Vec<(i32, i32)> = Vec::new();
        if !sim.catalog.prize_properties.is_empty() {
            for &tier in grade.prize_level_tiers() {
                if let Some(pool) = sim.catalog.prize_properties.get(&tier) {
                    if !pool.is_empty() {
                        // Native interpolates to count - 1 before truncating, even for one item.
                        let idx = (sim.rng.next_probability_wide() * (pool.len() - 1) as f32 as f64)
                            as usize;
                        raw_bonus_items.push((pool[idx], 1));
                    }
                }
            }
        } else if matches!(
            grade,
            CombatGrade::Special | CombatGrade::First | CombatGrade::Second
        ) && !sim.catalog.drop_properties.is_empty()
        {
            // Fallback for lightweight unit tests that only populate `drop_properties`.
            let idx = (sim.rng.next_u32() as usize) % sim.catalog.drop_properties.len();
            raw_bonus_items.push((sim.catalog.drop_properties[idx], 1));
        }

        let mut grade_bonus_items: Vec<(i32, i32)> = Vec::with_capacity(raw_bonus_items.len());
        for (item_id, count) in raw_bonus_items {
            if let Some(existing) = grade_bonus_items.iter_mut().find(|(id, _)| *id == item_id) {
                existing.1 += count;
            } else {
                grade_bonus_items.push((item_id, count));
            }
        }
        let grade_bonus_item = grade_bonus_items.first().map(|&(id, _)| id);

        // Per-role EXP calculation (`pal4_dump.exe` `0x005723d0`).
        // Native settlement checks the Automatic Battle flag. Manual Quick Combat
        // retains Yaobow's existing reward policy. The stage's ready-role pointer is
        // cleared by its combat-over callback before settlement; KO credit is unrelated.
        let reduced_exp = sim.config.automatic_entry || sim.config.quick_combat;
        let mut exp_per_role = BTreeMap::new();
        for c in &sim.combatants {
            if c.side == CombatSide::Player {
                if let Some(role) = c.role_slot {
                    let exp = settlement_exp(
                        &sim.catalog.formulas,
                        total_base_exp,
                        c.stats.level,
                        c.alive(),
                        false,
                        reduced_exp,
                    );
                    exp_per_role.insert(role, exp);
                }
            }
        }
        for r in &sim.reserve {
            let exp = settlement_exp(
                &sim.catalog.formulas,
                total_base_exp,
                r.stats.level,
                r.hp > 0,
                true,
                reduced_exp,
            );
            exp_per_role.insert(r.role_slot, exp);
        }

        // Aggregate duplicate item IDs while preserving first-seen order so multiple
        // identical drops (e.g. two monsters dropping the same item) display as `x2`.
        let mut merged_items: Vec<(i32, i32)> = Vec::with_capacity(items_gained.len());
        for (item_id, count) in items_gained {
            if let Some(existing) = merged_items.iter_mut().find(|(id, _)| *id == item_id) {
                existing.1 += count;
            } else {
                merged_items.push((item_id, count));
            }
        }
        let items_gained = merged_items;

        Self {
            outcome,
            score,
            grade,
            total_base_exp,
            exp_per_role,
            pre_exp_per_role: BTreeMap::new(),
            level_ups: Vec::new(),
            learned_skills: Vec::new(),
            money_gained,
            items_gained,
            grade_bonus_items,
            grade_bonus_item,
            defeated_monster_ids,
        }
    }

    /// Writes battle results back into `Pal4PersistentState` (HP/MP/rage, EXP & level-ups,
    /// money, items, and persistent battle statistics).
    pub fn apply_to_persistent_state(
        &mut self,
        sim: &BattleSimulation,
        state: &mut Pal4PersistentState,
        gameplay: &GameplayCatalog,
    ) {
        // Native field return discards battle rows before clamping to the rebuilt field caps.
        let mut write_field_resources = |role, hp: i32, mp: i32, rage: i32| {
            let p = state.player_mut(role);
            p.hp = hp.clamp(1, p.max_hp.max(1));
            p.mp = mp.clamp(0, p.max_mp.max(0));
            p.rage = rage.clamp(0, 100);
        };
        for c in &sim.combatants {
            if c.side == CombatSide::Player {
                if let Some(role) = c.role_slot {
                    write_field_resources(role, c.hp, c.mp, c.rage);
                }
            }
        }
        for r in &sim.reserve {
            write_field_resources(r.role_slot, r.hp, r.mp, r.rage);
        }

        // Deduct consumed items.
        for &(item_id, count) in &sim.consumed_items {
            if gameplay.properties.contains_key(&item_id) {
                let _ = state.add_property(item_id, -count, gameplay);
            } else {
                state.remove_equipment(item_id, count);
            }
        }
        if sim.consumed_money > 0 {
            state.add_money(-sim.consumed_money);
        }

        // Apply stolen/earned money & items across all outcomes (`9107`/`9108`/`9123` mutate
        // `ItemManager` immediately in `pal4_dump.exe` `0x57a310`/`0x57a330`, so steals persist on
        // Flee/Defeat as well as Victory; `Victory` also includes monster drops & grade multipliers).
        if self.money_gained != 0 {
            state.add_money(self.money_gained);
        }
        for &(item_id, count) in &self.items_gained {
            if gameplay.properties.contains_key(&item_id) {
                let _ = state.add_property(item_id, count, gameplay);
            } else {
                state.add_equipment(item_id, count);
            }
        }

        if self.outcome == BattleOutcome::Fled {
            state.record_battle_flee();
        } else if self.outcome == BattleOutcome::Victory {
            state.record_battle_victory(self.grade.index(), &self.defeated_monster_ids);
            for &(item_id, count) in &self.grade_bonus_items {
                if gameplay.properties.contains_key(&item_id) {
                    let _ = state.add_property(item_id, count, gameplay);
                } else {
                    state.add_equipment(item_id, count);
                }
            }

            // Award EXP and process level-ups from `UpgradeData` (`pal4_dump.exe` `0x572533..0x57255d`,
            // `0x580800` stat/HP/MP refresh + `0x539dc0`/`0x42ff90` level-up stunt learning).
            self.pre_exp_per_role.clear();
            self.level_ups.clear();
            self.learned_skills.clear();
            for (&role, &exp_gain) in &self.exp_per_role {
                let pre_exp = state.player(role).map(|p| p.experience).unwrap_or(0);
                self.pre_exp_per_role.insert(role, pre_exp);
                if exp_gain <= 0 {
                    continue;
                }
                let old_level = state.player(role).map(|p| p.level).unwrap_or(1).max(1);
                let mut new_level = old_level;
                let total_exp = pre_exp + exp_gain;
                while new_level < 99 {
                    // `pal4_dump.exe` `0x4e9580`: `UpgradeData[role, L].CA_EXPERIENCE` is the
                    // upper EXP bound of level `L` (threshold to advance to `L + 1`).
                    let Some(cur_row) = gameplay.levels.get(&(role, new_level)) else {
                        break;
                    };
                    if !gameplay.levels.contains_key(&(role, new_level + 1)) {
                        break;
                    }
                    if total_exp >= cur_row.experience && cur_row.experience > 0 {
                        new_level += 1;
                    } else {
                        break;
                    }
                }
                {
                    let p = state.player_mut(role);
                    p.experience = total_exp;
                }
                if new_level > old_level {
                    // `pal4_dump.exe` `0x580800`: replace base stats from `UpgradeData[role, new_level]`
                    // while preserving the 5 elemental affinities, then recalculate equipment/forging/
                    // magic bonuses (`vt[+0x114]`) and refill HP/MP to the new effective maxima.
                    if let Some(lvl_def) = gameplay.levels.get(&(role, new_level)) {
                        let p = state.player_mut(role);
                        let previous = p.base_stats.clone();
                        p.base_stats = lvl_def.stats.clone();
                        for name in [
                            "EFE_WATER",
                            "EFE_FIRE",
                            "EFE_THUNDER",
                            "EFE_AIR",
                            "EFE_EARTH",
                        ] {
                            p.base_stats
                                .integers
                                .insert(name.to_string(), previous.integer(name));
                        }
                        p.level = new_level;
                        if state.recalculate_player(role, gameplay).is_err() {
                            let p = state.player_mut(role);
                            p.max_hp = lvl_def.stats.integer("CA_MAX_HP").max(p.max_hp);
                            p.max_mp = lvl_def.stats.integer("CA_MAX_MP").max(p.max_mp);
                        }
                        let p = state.player_mut(role);
                        p.hp = p.max_hp;
                        p.mp = p.max_mp;
                    } else {
                        state.player_mut(role).level = new_level;
                    }
                    let p = state.player_mut(role);
                    if role < 4 {
                        for stunt in gameplay.stunts.values() {
                            let req = stunt.level_limits[role];
                            if req > 0 && new_level >= req && !p.skills.contains(&stunt.id) {
                                p.skills.push(stunt.id);
                                self.learned_skills.push((role, stunt.id));
                            }
                        }
                    }
                    self.level_ups.push((role, old_level, new_level));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use super::*;
    use crate::openpal4::combat::CombatRng;
    use crate::openpal4::combat::catalog::{
        CombatCatalog, CombatPrizeConfig, MonsterDefinition, MonsterDrop,
    };
    use crate::openpal4::combat::state::{BattleConfig, CombatCommand, Combatant, CombatantStats};

    #[test]
    fn battle_return_saves_field_caps_without_battle_statuses() {
        use super::super::state::{ActiveStatus, IntegerStatMode, IntegerStatOp};

        let gameplay = Rc::new(GameplayCatalog::default());
        let mut catalog = CombatCatalog::default();
        catalog.monsters.insert(
            2500,
            MonsterDefinition {
                id: 2500,
                ..Default::default()
            },
        );
        let catalog = Rc::new(catalog);
        let mut state = Pal4PersistentState::new("OpenPAL4".into());
        for role in 0..4 {
            state.set_in_team(role, true);
            let p = state.player_mut(role);
            p.base_stats.integers.extend([
                ("CA_MAX_HP".into(), 500),
                ("CA_MAX_MP".into(), 105),
                ("CA_PHYSICAL".into(), 113),
            ]);
            p.effective_stats = p.base_stats.clone();
            p.effective_stats
                .integers
                .extend([("CA_MAX_HP".into(), 530), ("CA_MAX_MP".into(), 115)]);
            (p.hp, p.mp, p.rage) = (400, 77, 71);
            (p.max_hp, p.max_mp) = (530, 115);
        }

        let make_battle = |state: &Pal4PersistentState| {
            BattleSimulation::from_party_and_monsters(
                gameplay.clone(),
                catalog.clone(),
                state,
                &[2500],
                BattleConfig::default(),
            )
            .unwrap()
        };
        let mut sim = make_battle(&state);
        let active = sim.combatant_mut(0).unwrap();
        active.statuses.push(ActiveStatus {
            skill_id: 7027,
            remaining_turns: -1,
            integer_stat_ops: [
                Some(IntegerStatOp {
                    key: "CA_MAX_HP",
                    amount: 0.2,
                    mode: IntegerStatMode::SourceRatio,
                }),
                None,
            ],
            ..Default::default()
        });
        active.statuses.push(ActiveStatus {
            skill_id: 7028,
            remaining_turns: 2,
            integer_stat_ops: [
                Some(IntegerStatOp {
                    key: "CA_MAX_MP",
                    amount: 0.2,
                    mode: IntegerStatMode::SourceRatio,
                }),
                None,
            ],
            ..Default::default()
        });
        (active.hp, active.mp) = (620, 130);
        assert_eq!(
            (active.effective_max_hp(), active.effective_max_mp()),
            (630, 136)
        );
        sim.combatant_mut(1).unwrap().hp = 0;
        let reserve = &mut sim.reserve[0];
        (reserve.stats.max_hp, reserve.stats.max_mp) = (630, 136);
        (reserve.hp, reserve.mp) = (620, 130);
        sim.combatants
            .iter_mut()
            .find(|c| c.side == CombatSide::Enemy)
            .unwrap()
            .hp = 0;

        let mut settlement = BattleSettlement::compute(&mut sim);
        assert_eq!(settlement.outcome, BattleOutcome::Victory);
        settlement.apply_to_persistent_state(&sim, &mut state, &gameplay);
        let check_field = |state: &Pal4PersistentState| {
            for (role, hp, mp) in [(0, 530, 115), (1, 1, 77), (2, 400, 77), (3, 530, 115)] {
                let p = state.player(role).unwrap();
                assert_eq!((p.hp, p.mp, p.rage), (hp, mp, 71), "role {role}");
                assert_eq!((p.max_hp, p.max_mp), (530, 115));
                assert_eq!(p.base_stats.integer("CA_MAX_HP"), 500);
                assert_eq!(p.effective_stats.integer("CA_MAX_HP"), 530);
            }
        };
        check_field(&state);

        let dir = std::env::temp_dir().join(format!(
            "yaobow-pal4-battle-return-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let path = dir.join("0.json");
        state.save_to_path(&path).unwrap();
        let saved = std::fs::read(&path).unwrap();
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(dir).unwrap();
        let loaded: Pal4PersistentState = serde_json::from_slice(&saved).unwrap();
        check_field(&loaded);
        let next = make_battle(&loaded);
        let active = next.combatant(0).unwrap();
        assert!(active.statuses.is_empty());
        assert_eq!(
            (active.effective_max_hp(), active.effective_max_mp()),
            (530, 115)
        );
    }

    #[test]
    fn settlement_computes_grade_exp_and_writes_back_to_persistent_state() {
        let mut catalog = CombatCatalog::default();
        catalog.prize = CombatPrizeConfig {
            deltas: [
                (PrizeCategory::AllSurvive, 100),
                (PrizeCategory::Unattacked, 100),
                (PrizeCategory::WinAtFirstBout, 50),
            ]
            .into_iter()
            .collect(),
            caps: [
                (PrizeCategory::AllSurvive, 100),
                (PrizeCategory::Unattacked, 100),
                (PrizeCategory::WinAtFirstBout, 50),
            ]
            .into_iter()
            .collect(),
            base_score: 0,
            threshold_s: 230,
            threshold_1: 180,
            threshold_2: 130,
            threshold_3: 80,
        };
        catalog.drop_properties = vec![3000];
        catalog.monsters.insert(
            2500,
            MonsterDefinition {
                id: 2500,
                name: "翼手".to_string(),
                icon: String::new(),
                model: String::new(),
                texture: String::new(),
                description: String::new(),
                race: 1,
                is_boss: false,
                ai_type: 0,
                stats: Default::default(),
                level: 2,
                experience: 100,
                physical_atk_target: 0,
                physical_atk_range: 0,
                magics: [0; 6],
                stealable_item_id: 0,
                stealable_item_count: 0,
                stealable_money: 0,
                drops: [
                    MonsterDrop {
                        item_id: 0,
                        rate: 1.0,
                    },
                    MonsterDrop {
                        item_id: 3101,
                        rate: 0.0,
                    },
                    MonsterDrop {
                        item_id: 3102,
                        rate: f32::from_bits(0x3f1b645b),
                    },
                    MonsterDrop {
                        item_id: 3103,
                        rate: 1.0,
                    },
                ],
                min_drop_money: 60,
                max_drop_money: 50,
                atk_added_rage: 10,
                initial_rage: 0,
                wounded_sounds: Default::default(),
                eff_final_hit: String::new(),
                act_type: 0,
                count_for_stats: true,
                immunities: Default::default(),
            },
        );

        let gameplay = Rc::new(GameplayCatalog::default());
        let p0 = Combatant {
            id: 0,
            side: CombatSide::Player,
            slot: 0,
            role_slot: Some(0),
            monster_id: None,
            name: "云天河".to_string(),
            model: String::new(),
            is_boss: false,
            ai_type: 0,
            stats: CombatantStats {
                level: 5,
                max_hp: 200,
                max_mp: 100,
                physical: 150,
                toughness: 10,
                speed: 200,
                lucky: 10,
                will: 40,
                ..Default::default()
            },
            hp: 200,
            mp: 100,
            rage: 0,
            atb_progress: 1.0,
            defending: false,
            fled: false,
            action_count: 0,
            pending_extra_attacks: 0,
            statuses: Vec::new(),
            magics: Vec::new(),
            stunts: Vec::new(),
            equip_skills: Vec::new(),
            equipped_weapon: None,
            physical_atk_target: 0,
            physical_atk_range: 0,
            experience_reward: 0,
            atk_added_rage: 0,
            stealable_item_id: 0,
            stealable_item_count: 0,
            stealable_money: 0,
            acted_count: 0,
            took_damage: false,
        };
        let e0 = Combatant {
            id: 1,
            side: CombatSide::Enemy,
            slot: 0,
            role_slot: None,
            monster_id: Some(2500),
            name: "翼手".to_string(),
            model: String::new(),
            is_boss: false,
            ai_type: 0,
            stats: CombatantStats {
                level: 2,
                max_hp: 30,
                max_mp: 0,
                physical: 10,
                toughness: 5,
                speed: 10,
                lucky: 5,
                will: 10,
                ..Default::default()
            },
            hp: 30,
            mp: 0,
            rage: 0,
            atb_progress: 0.0,
            defending: false,
            fled: false,
            action_count: 0,
            pending_extra_attacks: 0,
            statuses: Vec::new(),
            magics: Vec::new(),
            stunts: Vec::new(),
            equip_skills: Vec::new(),
            equipped_weapon: None,
            physical_atk_target: 0,
            physical_atk_range: 0,
            experience_reward: 100,
            atk_added_rage: 3,
            stealable_item_id: 0,
            stealable_item_count: 0,
            stealable_money: 0,
            acted_count: 0,
            took_damage: false,
        };

        let mut sim = BattleSimulation::from_combatants(
            gameplay.clone(),
            Rc::new(catalog),
            vec![p0, e0],
            BattleConfig::default(),
        );
        sim.tick(10.0);
        sim.submit_command(0, CombatCommand::Attack { target: 1 })
            .unwrap();
        assert_eq!(sim.outcome(), BattleOutcome::Victory);

        let mut fled = sim.combatant(1).unwrap().clone();
        fled.fled = true;
        fled.hp = 1;
        sim.defeated_monsters.push(fled);

        sim.rng = CombatRng::new(1);
        let mut settlement = BattleSettlement::compute(&mut sim);
        assert_eq!(settlement.grade, CombatGrade::Special);
        assert_eq!(settlement.money_gained, 112); // 59 after interpolation, then 1.9x.
        assert_eq!(settlement.items_gained, vec![(3102, 1), (3103, 1)]);
        assert_eq!(settlement.grade_bonus_item, Some(3000));
        assert_eq!(sim.killer_actors, [0]);
        assert_eq!(settlement.exp_per_role.get(&0), Some(&190));
        assert_eq!(sim.rng.next_u32(), 4_051_247_694);

        sim.rng = CombatRng::new(0);
        let zero_roll = BattleSettlement::compute(&mut sim);
        assert_eq!(
            zero_roll.items_gained,
            vec![(3101, 1), (3102, 1), (3103, 1)]
        );

        let mut ps = Pal4PersistentState::new("OpenPAL4".to_string());
        settlement.apply_to_persistent_state(&sim, &mut ps, &gameplay);
        assert_eq!(ps.money(), 112);
        assert_eq!(ps.player(0).unwrap().experience, 190);
        assert_eq!(ps.battle_wins(), 1);
        assert_eq!(ps.battle_grade_count(0), 1);
        assert_eq!(ps.defeated_monster_count(), 1);
    }

    #[test]
    fn settlement_grade_multipliers_prize_tiers_quick_combat_and_levelup_skills() {
        use crate::openpal4::gameplay::{CharacterStats, LevelDefinition, StuntDefinition};

        let mut gp = GameplayCatalog::default();
        let mut lvl1_stats = CharacterStats::default();
        lvl1_stats.integers.insert("CA_MAX_HP".to_string(), 200);
        lvl1_stats.integers.insert("CA_MAX_MP".to_string(), 50);
        lvl1_stats.integers.insert("CA_PHY_ATTACK".to_string(), 20);
        gp.levels.insert(
            (0, 1),
            LevelDefinition {
                experience: 100,
                stats: lvl1_stats,
            },
        );
        let mut lvl2_stats = CharacterStats::default();
        lvl2_stats.integers.insert("CA_MAX_HP".to_string(), 250);
        lvl2_stats.integers.insert("CA_MAX_MP".to_string(), 80);
        lvl2_stats.integers.insert("CA_PHY_ATTACK".to_string(), 32);
        gp.levels.insert(
            (0, 2),
            LevelDefinition {
                experience: 250,
                stats: lvl2_stats,
            },
        );
        gp.stunts.insert(
            7001,
            StuntDefinition {
                id: 7001,
                name: "飞羽箭".to_string(),
                description: String::new(),
                prop: String::new(),
                level_limits: [2, 0, 0, 0],
                consumed_rage: 20,
                ai_cmd_type: 0,
                target: 0,
            },
        );
        let gameplay = Rc::new(gp);

        let mut catalog = CombatCatalog::default();
        catalog.prize = CombatPrizeConfig {
            deltas: [(PrizeCategory::AllSurvive, 250)].into_iter().collect(),
            caps: [(PrizeCategory::AllSurvive, 250)].into_iter().collect(),
            base_score: 0,
            threshold_s: 230,
            threshold_1: 180,
            threshold_2: 130,
            threshold_3: 80,
        };
        for tier in 1..=6 {
            catalog.prize_properties.insert(tier, vec![9000 + tier]);
        }
        catalog
            .prize_properties
            .insert(4, vec![9004, 9104, 9204, 9304, 9404]);
        catalog.monsters.insert(
            2500,
            MonsterDefinition {
                id: 2500,
                name: "测试怪".to_string(),
                min_drop_money: 100,
                max_drop_money: 100,
                experience: 100,
                count_for_stats: true,
                ..Default::default()
            },
        );
        let catalog = Rc::new(catalog);

        let make_sim = |quick_combat: bool| {
            let p0 = Combatant {
                id: 0,
                side: CombatSide::Player,
                slot: 0,
                role_slot: Some(0),
                monster_id: None,
                name: "云天河".to_string(),
                model: String::new(),
                is_boss: false,
                ai_type: 0,
                hp: 100,
                mp: 20,
                rage: 0,
                atb_progress: 1.0,
                action_count: 0,
                pending_extra_attacks: 0,
                stats: CombatantStats {
                    level: 1,
                    max_hp: 200,
                    max_mp: 50,
                    physical: 500,
                    ..Default::default()
                },
                statuses: Vec::new(),
                defending: false,
                fled: false,
                magics: Vec::new(),
                stunts: Vec::new(),
                equip_skills: Vec::new(),
                equipped_weapon: None,
                physical_atk_target: 0,
                physical_atk_range: 0,
                experience_reward: 0,
                atk_added_rage: 5,
                stealable_item_id: 0,
                stealable_item_count: 0,
                stealable_money: 0,
                acted_count: 0,
                took_damage: false,
            };
            let e0 = Combatant {
                id: 1,
                side: CombatSide::Enemy,
                slot: 0,
                role_slot: None,
                monster_id: Some(2500),
                name: "测试怪".to_string(),
                model: String::new(),
                is_boss: false,
                ai_type: 1,
                hp: 10,
                mp: 0,
                rage: 0,
                atb_progress: 0.0,
                action_count: 0,
                pending_extra_attacks: 0,
                stats: CombatantStats {
                    level: 1,
                    max_hp: 10,
                    ..Default::default()
                },
                statuses: Vec::new(),
                defending: false,
                fled: false,
                magics: Vec::new(),
                stunts: Vec::new(),
                equip_skills: Vec::new(),
                equipped_weapon: None,
                physical_atk_target: 0,
                physical_atk_range: 0,
                experience_reward: 100,
                atk_added_rage: 0,
                stealable_item_id: 0,
                stealable_item_count: 0,
                stealable_money: 0,
                acted_count: 0,
                took_damage: false,
            };
            let mut cfg = BattleConfig::default();
            cfg.quick_combat = quick_combat;
            let mut sim = BattleSimulation::from_combatants(
                gameplay.clone(),
                catalog.clone(),
                vec![p0, e0],
                cfg,
            );
            sim.tick(10.0);
            sim.submit_command(0, CombatCommand::Attack { target: 1 })
                .unwrap();
            sim
        };

        // Normal combat -> Special grade: 6 prize tiers [4,3,2,1,5,6], 1.9x money/EXP, level-up learns stunt 7001.
        let mut sim_normal = make_sim(false);
        sim_normal.rng = CombatRng::new(1);
        let mut sett = BattleSettlement::compute(&mut sim_normal);
        assert_eq!(sett.grade, CombatGrade::Special);
        assert_eq!(sett.money_gained, 190);
        assert_eq!(
            sett.grade_bonus_items,
            vec![
                (9304, 1),
                (9003, 1),
                (9002, 1),
                (9001, 1),
                (9005, 1),
                (9006, 1)
            ]
        );
        assert_eq!(sim_normal.rng.next_u32(), 2_094_500_863);
        let mut ps = Pal4PersistentState::new("OpenPAL4".to_string());
        sett.apply_to_persistent_state(&sim_normal, &mut ps, &gameplay);
        assert_eq!(ps.player(0).unwrap().level, 2);
        assert_eq!(ps.player(0).unwrap().hp, 250);
        assert_eq!(ps.player(0).unwrap().mp, 80);
        assert!(ps.player(0).unwrap().skills.contains(&7001));
        assert_eq!(sett.learned_skills, vec![(0, 7001)]);

        // Quick combat -> always clamps to Fourth grade (0x573800), 0 bonus items, 1.0x money.
        let mut sim_quick = make_sim(true);
        let sett_quick = BattleSettlement::compute(&mut sim_quick);
        assert_eq!(sett_quick.grade, CombatGrade::Fourth);
        assert_eq!(sett_quick.money_gained, 100);
        assert!(sett_quick.grade_bonus_items.is_empty());
        assert_eq!(sett_quick.exp_per_role.get(&0), Some(&90));

        let mut sim_automatic = make_sim(false);
        sim_automatic.config.automatic_entry = true;
        let sett_automatic = BattleSettlement::compute(&mut sim_automatic);
        assert_eq!(sett_automatic.grade, CombatGrade::Fourth);
        assert_eq!(sett_automatic.exp_per_role.get(&0), Some(&90));

        // Verify `pre_exp_per_role` + `ending_exp_display` match `pal4_dump.exe` `0x54738e..0x5473d8`
        // + `0x4e97f0`: `getLevelExp(role, cur_level + 1)` looks up `UpgradeData[role, cur_level].CA_EXPERIENCE`.
        assert_eq!(sett.pre_exp_per_role.get(&0).copied(), Some(0));
        let mut gp_roll = GameplayCatalog::default();
        gp_roll.levels.insert(
            (0, 1),
            LevelDefinition {
                experience: 1000,
                stats: CharacterStats::default(),
            },
        );
        gp_roll.levels.insert(
            (0, 2),
            LevelDefinition {
                experience: 2500,
                stats: CharacterStats::default(),
            },
        );
        gp_roll.levels.insert(
            (0, 3),
            LevelDefinition {
                experience: 5000,
                stats: CharacterStats::default(),
            },
        );
        // Mid-level: pre_exp=600, shown_exp=100 -> cur_exp=700 -> Lv.1, need_exp=300 (1000 - 700).
        assert_eq!(
            super::super::ui::ending_exp_display(&gp_roll, 0, 1, 600, 100),
            (1, 300)
        );
        // Crossing Lv.2 threshold during rollout: pre_exp=600, shown_exp=500 -> cur_exp=1100 -> Lv.2, need_exp=1400 (2500 - 1100).
        assert_eq!(
            super::super::ui::ending_exp_display(&gp_roll, 0, 1, 600, 500),
            (2, 1400)
        );
    }

    #[test]
    fn level_up_recalculates_base_stats_equipment_bonuses_and_preserves_affinities() {
        use crate::openpal4::gameplay::{
            CharacterStats, EquipmentDefinition, EquipmentType, LevelDefinition,
        };

        let mut gp = GameplayCatalog::default();
        let mut lvl1 = CharacterStats::default();
        lvl1.integers.insert("CA_MAX_HP".to_string(), 200);
        lvl1.integers.insert("CA_MAX_MP".to_string(), 40);
        lvl1.integers.insert("CA_PHY_ATTACK".to_string(), 20);
        gp.levels.insert(
            (0, 1),
            LevelDefinition {
                experience: 54,
                stats: lvl1.clone(),
            },
        );
        let mut lvl2 = CharacterStats::default();
        lvl2.integers.insert("CA_MAX_HP".to_string(), 260);
        lvl2.integers.insert("CA_MAX_MP".to_string(), 65);
        lvl2.integers.insert("CA_PHY_ATTACK".to_string(), 35);
        gp.levels.insert(
            (0, 2),
            LevelDefinition {
                experience: 150,
                stats: lvl2,
            },
        );
        let mut armor_stats = CharacterStats::default();
        armor_stats.integers.insert("CA_MAX_HP".to_string(), 120);
        armor_stats.integers.insert("CA_PHY_ATTACK".to_string(), 10);
        gp.equipment.insert(
            3601,
            EquipmentDefinition {
                id: 3601,
                kind: EquipmentType::Body,
                name: "青铜甲".to_string(),
                description: String::new(),
                model: String::new(),
                texture: String::new(),
                level_limits: [1, 1, 1, 1],
                price: 0,
                skill_id: 0,
                forge_potential: 1,
                ling_info: String::new(),
                stats: armor_stats,
            },
        );
        let gameplay = Rc::new(gp);

        let mut catalog = CombatCatalog::default();
        catalog.monsters.insert(
            2600,
            MonsterDefinition {
                id: 2600,
                name: "山猪".to_string(),
                experience: 60,
                count_for_stats: true,
                ..Default::default()
            },
        );
        let p0 = Combatant {
            id: 0,
            side: CombatSide::Player,
            slot: 0,
            role_slot: Some(0),
            monster_id: None,
            name: "云天河".to_string(),
            model: String::new(),
            is_boss: false,
            ai_type: 0,
            hp: 50,
            mp: 10,
            rage: 0,
            atb_progress: 0.0,
            action_count: 1,
            pending_extra_attacks: 0,
            stats: CombatantStats {
                level: 1,
                max_hp: 320,
                max_mp: 40,
                ..Default::default()
            },
            statuses: Vec::new(),
            defending: false,
            fled: false,
            magics: Vec::new(),
            stunts: Vec::new(),
            equip_skills: Vec::new(),
            equipped_weapon: None,
            physical_atk_target: 0,
            physical_atk_range: 0,
            experience_reward: 0,
            atk_added_rage: 5,
            stealable_item_id: 0,
            stealable_item_count: 0,
            stealable_money: 0,
            acted_count: 1,
            took_damage: false,
        };
        let e0 = Combatant {
            id: 1,
            side: CombatSide::Enemy,
            slot: 0,
            role_slot: None,
            monster_id: Some(2600),
            name: "山猪".to_string(),
            model: String::new(),
            is_boss: false,
            ai_type: 1,
            hp: 0,
            mp: 0,
            rage: 0,
            atb_progress: 0.0,
            action_count: 0,
            pending_extra_attacks: 0,
            stats: CombatantStats {
                level: 1,
                max_hp: 10,
                ..Default::default()
            },
            statuses: Vec::new(),
            defending: false,
            fled: false,
            magics: Vec::new(),
            stunts: Vec::new(),
            equip_skills: Vec::new(),
            equipped_weapon: None,
            physical_atk_target: 0,
            physical_atk_range: 0,
            experience_reward: 60,
            atk_added_rage: 0,
            stealable_item_id: 0,
            stealable_item_count: 0,
            stealable_money: 0,
            acted_count: 0,
            took_damage: false,
        };
        let mut sim = BattleSimulation::from_combatants(
            Rc::clone(&gameplay),
            Rc::new(catalog),
            vec![p0, e0],
            BattleConfig::default(),
        );
        sim.phase = crate::openpal4::combat::BattlePhase::Ended(BattleOutcome::Victory);

        let mut state = Pal4PersistentState::new("PAL4".to_string());
        {
            let p = state.player_mut(0);
            p.level = 1;
            p.base_stats = lvl1;
            p.base_stats.integers.insert("EFE_FIRE".to_string(), 15);
            p.equipment.body = Some(3601);
        }
        state.recalculate_player(0, &gameplay).unwrap();
        assert_eq!(state.player(0).unwrap().max_hp, 320);

        let mut sett = BattleSettlement::compute(&mut sim);
        sett.apply_to_persistent_state(&sim, &mut state, &gameplay);

        let p = state.player(0).unwrap();
        assert_eq!(
            p.level, 2,
            "60 EXP >= Lv1 threshold (54) must level up to 2"
        );
        assert_eq!(
            p.effective_stats.integer("CA_PHY_ATTACK"),
            45,
            "Lv2 base ATK (35) + equipped body ATK (10)"
        );
        assert_eq!(
            p.effective_stats.integer("EFE_FIRE"),
            15,
            "elemental affinities must be preserved across level-up"
        );
        assert_eq!(p.max_hp, 380, "Lv2 base max_hp (260) + body bonus (120)");
        assert_eq!(p.hp, 380, "HP refilled to new effective max_hp");
        assert_eq!(p.max_mp, 65);
        assert_eq!(p.mp, 65, "MP refilled to new effective max_mp");
    }

    #[test]
    fn negative_prize_penalties_clamp_to_negative_cap_and_grades_use_strict_gt() {
        let mut catalog = CombatCatalog::default();
        catalog.prize = CombatPrizeConfig {
            deltas: [
                (PrizeCategory::AllSurvive, 100),
                (PrizeCategory::Unattacked, 100),
                (PrizeCategory::WinAtFirstBout, 35),
                (PrizeCategory::TakeAction, -5),
            ]
            .into_iter()
            .collect(),
            caps: [
                (PrizeCategory::AllSurvive, 100),
                (PrizeCategory::Unattacked, 100),
                (PrizeCategory::WinAtFirstBout, 35),
                (PrizeCategory::TakeAction, -100),
            ]
            .into_iter()
            .collect(),
            base_score: 0,
            threshold_s: 230,
            threshold_1: 180,
            threshold_2: 130,
            threshold_3: 80,
        };
        let gameplay = Rc::new(GameplayCatalog::default());

        let p0 = Combatant {
            id: 0,
            side: CombatSide::Player,
            slot: 0,
            role_slot: Some(0),
            monster_id: None,
            name: "云天河".to_string(),
            model: String::new(),
            is_boss: false,
            ai_type: 0,
            stats: CombatantStats {
                level: 5,
                max_hp: 500,
                max_mp: 100,
                physical: 150,
                toughness: 10,
                speed: 200,
                lucky: 10,
                will: 40,
                ..Default::default()
            },
            hp: 500,
            mp: 100,
            rage: 0,
            atb_progress: 1.0,
            defending: false,
            fled: false,
            action_count: 0,
            pending_extra_attacks: 0,
            statuses: Vec::new(),
            magics: Vec::new(),
            stunts: Vec::new(),
            equip_skills: Vec::new(),
            equipped_weapon: None,
            physical_atk_target: 0,
            physical_atk_range: 0,
            experience_reward: 0,
            atk_added_rage: 0,
            stealable_item_id: 0,
            stealable_item_count: 0,
            stealable_money: 0,
            acted_count: 0,
            took_damage: false,
        };

        let e0 = Combatant {
            id: 1,
            side: CombatSide::Enemy,
            slot: 0,
            role_slot: None,
            monster_id: Some(2500),
            name: "朱蛤".to_string(),
            model: String::new(),
            is_boss: false,
            ai_type: 0,
            stats: CombatantStats {
                level: 1,
                max_hp: 30,
                max_mp: 0,
                physical: 10,
                toughness: 5,
                speed: 1,
                lucky: 5,
                will: 5,
                ..Default::default()
            },
            hp: 30,
            mp: 0,
            rage: 0,
            atb_progress: 0.0,
            defending: false,
            fled: false,
            action_count: 0,
            pending_extra_attacks: 0,
            statuses: Vec::new(),
            magics: Vec::new(),
            stunts: Vec::new(),
            equip_skills: Vec::new(),
            equipped_weapon: None,
            physical_atk_target: 0,
            physical_atk_range: 0,
            experience_reward: 30,
            atk_added_rage: 0,
            stealable_item_id: 0,
            stealable_item_count: 0,
            stealable_money: 0,
            acted_count: 0,
            took_damage: false,
        };

        // 1 action: 100 + 100 + 35 - 5 = 230 -> strictly `>` 230 means First (not Special).
        let mut sim = BattleSimulation::from_combatants(
            gameplay.clone(),
            Rc::new(catalog.clone()),
            vec![p0.clone(), e0.clone()],
            BattleConfig::default(),
        );
        sim.tick(10.0);
        sim.submit_command(0, CombatCommand::Attack { target: 1 })
            .unwrap();
        let settlement = BattleSettlement::compute(&mut sim);
        assert_eq!(settlement.score, 230);
        assert_eq!(settlement.grade, CombatGrade::First);

        // 30 recorded TakeAction penalties: raw -150 clamps up to cap -100 -> 235 - 100 = 135 -> Second.
        let mut sim2 = BattleSimulation::from_combatants(
            gameplay,
            Rc::new(catalog),
            vec![p0, e0],
            BattleConfig::default(),
        );
        for _ in 0..29 {
            sim2.prize_tracker.record(PrizeCategory::TakeAction);
        }
        sim2.tick(10.0);
        sim2.submit_command(0, CombatCommand::Attack { target: 1 })
            .unwrap();
        let settlement2 = BattleSettlement::compute(&mut sim2);
        assert_eq!(settlement2.score, 135);
        assert_eq!(settlement2.grade, CombatGrade::Second);
    }

    #[test]
    fn steal_items_and_money_persist_on_flee_and_defeat() {
        let mut gp = GameplayCatalog::default();
        gp.properties.insert(
            3001,
            crate::openpal4::gameplay::PropertyDefinition {
                id: 3001,
                name: "止血草".to_string(),
                description: String::new(),
                detail: String::new(),
                category: 0,
                ai_cmd_type: 0,
                target: 1,
                model: String::new(),
                texture: String::new(),
                usable_by: [true; 4],
                usable_in_menu: true,
                droppable: true,
                price: 50,
                skill_id: 0,
            },
        );
        let gameplay = Rc::new(gp);
        let catalog = Rc::new(CombatCatalog::default());

        let make_pair = || {
            let p0 = Combatant {
                id: 0,
                side: CombatSide::Player,
                slot: 0,
                role_slot: Some(0),
                monster_id: None,
                name: "云天河".to_string(),
                model: String::new(),
                is_boss: false,
                ai_type: 0,
                stats: CombatantStats {
                    level: 1,
                    max_hp: 200,
                    max_mp: 50,
                    speed: 200,
                    ..Default::default()
                },
                hp: 200,
                mp: 50,
                rage: 0,
                atb_progress: 1.0,
                defending: false,
                fled: false,
                action_count: 0,
                pending_extra_attacks: 0,
                statuses: Vec::new(),
                magics: Vec::new(),
                stunts: Vec::new(),
                equip_skills: Vec::new(),
                equipped_weapon: None,
                physical_atk_target: 0,
                physical_atk_range: 0,
                experience_reward: 0,
                atk_added_rage: 0,
                stealable_item_id: 0,
                stealable_item_count: 0,
                stealable_money: 0,
                acted_count: 0,
                took_damage: false,
            };
            let e0 = Combatant {
                id: 1,
                side: CombatSide::Enemy,
                slot: 0,
                role_slot: None,
                monster_id: Some(2500),
                name: "山贼".to_string(),
                model: String::new(),
                is_boss: false,
                ai_type: 0,
                stats: CombatantStats {
                    level: 1,
                    max_hp: 200,
                    speed: 1,
                    ..Default::default()
                },
                hp: 200,
                mp: 0,
                rage: 0,
                atb_progress: 0.0,
                defending: false,
                fled: false,
                action_count: 0,
                pending_extra_attacks: 0,
                statuses: Vec::new(),
                magics: Vec::new(),
                stunts: Vec::new(),
                equip_skills: Vec::new(),
                equipped_weapon: None,
                physical_atk_target: 0,
                physical_atk_range: 0,
                experience_reward: 50,
                atk_added_rage: 0,
                stealable_item_id: 0,
                stealable_item_count: 0,
                stealable_money: 0,
                acted_count: 0,
                took_damage: false,
            };
            vec![p0, e0]
        };

        // Flee after stealing 1x 止血草 + 150 gold -> both persist in Pal4PersistentState.
        let mut sim_flee = BattleSimulation::from_combatants(
            gameplay.clone(),
            catalog.clone(),
            make_pair(),
            BattleConfig::default(),
        );
        sim_flee.stolen_items.push((3001, 1));
        sim_flee.stolen_money = 150;
        sim_flee.tick(10.0);
        sim_flee.submit_command(0, CombatCommand::Flee).unwrap();
        assert_eq!(sim_flee.outcome(), BattleOutcome::Fled);

        let mut sett_flee = BattleSettlement::compute(&mut sim_flee);
        assert_eq!(sett_flee.money_gained, 150);
        assert_eq!(sett_flee.items_gained, vec![(3001, 1)]);

        let mut ps = Pal4PersistentState::new("OpenPAL4".to_string());
        ps.add_money(100);
        sett_flee.apply_to_persistent_state(&sim_flee, &mut ps, &gameplay);
        assert_eq!(ps.money(), 250);
        assert_eq!(ps.equipment_count(3001), 1);
        assert_eq!(ps.battle_wins(), 0);

        // Defeat (story-allow-defeat) after enemy stole 30 gold (9123 -> stolen_money = -30) -> gold deducted.
        let mut sim_defeat = BattleSimulation::from_combatants(
            gameplay.clone(),
            catalog,
            make_pair(),
            BattleConfig::default(),
        );
        sim_defeat.stolen_money = -30;
        sim_defeat.combatant_mut(0).unwrap().hp = 0;
        assert_eq!(sim_defeat.outcome(), BattleOutcome::Defeat);

        let mut sett_defeat = BattleSettlement::compute(&mut sim_defeat);
        assert_eq!(sett_defeat.money_gained, -30);
        sett_defeat.apply_to_persistent_state(&sim_defeat, &mut ps, &gameplay);
        assert_eq!(ps.money(), 220);
    }

    #[test]
    fn end_of_battle_records_hp_in_max_unattacked_slots_and_level_delta() {
        let mut catalog = CombatCatalog::default();
        catalog.prize = CombatPrizeConfig {
            deltas: [
                (PrizeCategory::Unattacked, 10),
                (PrizeCategory::HpInMax, 15),
                (PrizeCategory::LevelUpper, -2),
                (PrizeCategory::LevelLower, 5),
                (PrizeCategory::HpInDanger, 7),
            ]
            .into_iter()
            .collect(),
            caps: [
                (PrizeCategory::Unattacked, 40),
                (PrizeCategory::HpInMax, 60),
                (PrizeCategory::LevelUpper, -50),
                (PrizeCategory::LevelLower, 50),
                (PrizeCategory::HpInDanger, 50),
            ]
            .into_iter()
            .collect(),
            base_score: 0,
            threshold_s: 230,
            threshold_1: 180,
            threshold_2: 130,
            threshold_3: 80,
        };
        let gameplay = Rc::new(GameplayCatalog::default());

        let p0 = Combatant {
            id: 0,
            side: CombatSide::Player,
            slot: 0,
            role_slot: Some(0),
            monster_id: None,
            name: "云天河".to_string(),
            model: String::new(),
            is_boss: false,
            ai_type: 0,
            stats: CombatantStats {
                level: 10,
                max_hp: 400,
                max_mp: 100,
                physical: 200,
                toughness: 10,
                speed: 200,
                lucky: 10,
                will: 40,
                ..Default::default()
            },
            hp: 400,
            mp: 100,
            rage: 0,
            atb_progress: 1.0,
            defending: false,
            fled: false,
            action_count: 0,
            pending_extra_attacks: 0,
            statuses: Vec::new(),
            magics: Vec::new(),
            stunts: Vec::new(),
            equip_skills: Vec::new(),
            equipped_weapon: None,
            physical_atk_target: 0,
            physical_atk_range: 0,
            experience_reward: 0,
            atk_added_rage: 0,
            stealable_item_id: 0,
            stealable_item_count: 0,
            stealable_money: 0,
            acted_count: 0,
            took_damage: false,
        };
        let e0 = Combatant {
            id: 1,
            side: CombatSide::Enemy,
            slot: 0,
            role_slot: None,
            monster_id: Some(2501),
            name: "朱蛤".to_string(),
            model: String::new(),
            is_boss: false,
            ai_type: 0,
            stats: CombatantStats {
                level: 4,
                max_hp: 10,
                max_mp: 0,
                physical: 1,
                toughness: 0,
                speed: 10,
                lucky: 0,
                will: 0,
                ..Default::default()
            },
            hp: 10,
            mp: 0,
            rage: 0,
            atb_progress: 0.0,
            defending: false,
            fled: false,
            action_count: 0,
            pending_extra_attacks: 0,
            statuses: Vec::new(),
            magics: Vec::new(),
            stunts: Vec::new(),
            equip_skills: Vec::new(),
            equipped_weapon: None,
            physical_atk_target: 0,
            physical_atk_range: 0,
            experience_reward: 50,
            atk_added_rage: 0,
            stealable_item_id: 0,
            stealable_item_count: 0,
            stealable_money: 0,
            acted_count: 0,
            took_damage: false,
        };

        // Case 1: Lv10 player at full HP beats Lv4 monster -> 4 unattacked slots (40) + 1 HpInMax (15) + LevelUpper*6 (-12) = 43.
        let mut sim = BattleSimulation::from_combatants(
            gameplay.clone(),
            Rc::new(catalog.clone()),
            vec![p0.clone(), e0.clone()],
            BattleConfig::default(),
        );
        sim.tick(10.0);
        sim.submit_command(0, CombatCommand::Attack { target: 1 })
            .unwrap();
        let s1 = BattleSettlement::compute(&mut sim);
        assert_eq!(
            sim.prize_tracker.counts.get(&PrizeCategory::Unattacked),
            Some(&4)
        );
        assert_eq!(
            sim.prize_tracker.counts.get(&PrizeCategory::HpInMax),
            Some(&1)
        );
        assert_eq!(
            sim.prize_tracker.counts.get(&PrizeCategory::LevelUpper),
            Some(&6)
        );
        assert_eq!(s1.score, 43);

        // Case 2: Lv4 player in danger HP (<= 25%) beats Lv10 monster -> 3 unattacked slots (30) + 1 HpInDanger (7) + LevelLower*6 (30) = 67.
        let mut p_low = p0;
        p_low.stats.level = 4;
        p_low.hp = 80; // 80/400 = 20% <= 25%
        p_low.took_damage = true;
        let mut e_high = e0;
        e_high.stats.level = 10;
        let mut sim2 = BattleSimulation::from_combatants(
            gameplay,
            Rc::new(catalog),
            vec![p_low, e_high],
            BattleConfig::default(),
        );
        sim2.tick(10.0);
        sim2.submit_command(0, CombatCommand::Attack { target: 1 })
            .unwrap();
        let s2 = BattleSettlement::compute(&mut sim2);
        assert_eq!(
            sim2.prize_tracker.counts.get(&PrizeCategory::Unattacked),
            Some(&3)
        );
        assert_eq!(sim2.prize_tracker.counts.get(&PrizeCategory::HpInMax), None);
        assert_eq!(
            sim2.prize_tracker.counts.get(&PrizeCategory::HpInDanger),
            Some(&1)
        );
        assert_eq!(
            sim2.prize_tracker.counts.get(&PrizeCategory::LevelLower),
            Some(&6)
        );
        assert_eq!(s2.score, 67);
    }

    #[test]
    fn settlement_all_survive_and_hp_in_max_include_reserve_party_members() {
        use super::super::state::ReserveMember;

        let gameplay = Rc::new(GameplayCatalog::default());
        let catalog = Rc::new(CombatCatalog::default());

        let p0 = Combatant {
            id: 0,
            side: CombatSide::Player,
            slot: 0,
            role_slot: Some(0),
            monster_id: None,
            name: "云天河".to_string(),
            model: String::new(),
            is_boss: false,
            ai_type: 0,
            stats: CombatantStats {
                max_hp: 400,
                ..Default::default()
            },
            hp: 400,
            mp: 100,
            rage: 0,
            atb_progress: 0.0,
            defending: false,
            fled: false,
            action_count: 0,
            pending_extra_attacks: 0,
            statuses: Vec::new(),
            magics: Vec::new(),
            stunts: Vec::new(),
            equip_skills: Vec::new(),
            equipped_weapon: None,
            physical_atk_target: 0,
            physical_atk_range: 0,
            experience_reward: 0,
            atk_added_rage: 0,
            stealable_item_id: 0,
            stealable_item_count: 0,
            stealable_money: 0,
            acted_count: 0,
            took_damage: false,
        };
        let mut e0 = p0.clone();
        e0.id = 1;
        e0.side = CombatSide::Enemy;
        e0.role_slot = None;
        e0.hp = 0; // already defeated

        let mk_reserve = |hp: i32| ReserveMember {
            id: 2,
            last_active_slot: None,
            action_count: 0,
            acted_count: 0,
            took_damage: false,
            role_slot: 3,
            name: "Reserve3".to_string(),
            model: String::new(),
            stats: CombatantStats {
                max_hp: 300,
                ..Default::default()
            },
            hp,
            mp: 50,
            rage: 0,
            magics: Vec::new(),
            stunts: Vec::new(),
            equip_skills: Vec::new(),
            equipped_weapon: None,
            physical_atk_target: 0,
            physical_atk_range: 0,
        };

        // Alive full-HP reserve member counts toward HpInMax and preserves AllSurvive.
        let mut sim_alive = BattleSimulation::from_combatants(
            gameplay.clone(),
            catalog.clone(),
            vec![p0.clone(), e0.clone()],
            BattleConfig::default(),
        );
        sim_alive.reserve.push(mk_reserve(300));
        let _ = BattleSettlement::compute(&mut sim_alive);
        assert_eq!(
            sim_alive
                .prize_tracker
                .counts
                .get(&PrizeCategory::AllSurvive),
            Some(&1)
        );
        assert_eq!(
            sim_alive.prize_tracker.counts.get(&PrizeCategory::HpInMax),
            Some(&2)
        );

        // Dead reserve member (e.g. swapped out while dead) suppresses AllSurvive and does not count for HpInMax.
        let mut sim_dead = BattleSimulation::from_combatants(
            gameplay,
            catalog,
            vec![p0, e0],
            BattleConfig::default(),
        );
        sim_dead.reserve.push(mk_reserve(0));
        let _ = BattleSettlement::compute(&mut sim_dead);
        assert_eq!(
            sim_dead
                .prize_tracker
                .counts
                .get(&PrizeCategory::AllSurvive),
            None
        );
        assert_eq!(
            sim_dead.prize_tracker.counts.get(&PrizeCategory::HpInMax),
            Some(&1)
        );
    }
}
