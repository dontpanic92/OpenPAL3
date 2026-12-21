//! Full PAL4 skill effect engine covering all 30 distinct `Skill.FUNCTION` IDs
//! registered in `pal4_dump.exe` (`0x005890d0..0x005895d0`).

use std::collections::BTreeMap;

use crate::openpal4::gameplay::SkillDefinition;

use super::battle::BattleSimulation;
use super::catalog::PrizeCategory;
use super::formulas::{magic_damage, skill_physical_damage};
use super::state::{
    ADDITIONAL_ATTACK_KEYS, ActiveStatus, BattleOutcome, BattlePhase, CombatEvent, CombatSide,
    Combatant, CombatantId, PAY_FOR_SPARE_KEY, REFLECT_KEYS, StatOp, StatOpMode, StatusKind,
};

/// Exact `Skill.TRIGER` (`ESTT_*`) enum from `pal4_dump.exe` (`0x0050e8f0..0x0050ec63`).
pub const ESTT_HITTED_BY_MAGIC: i32 = 0;
pub const ESTT_EVER_LASTING: i32 = 1;
pub const ESTT_USE: i32 = 2;
pub const ESTT_HITTED: i32 = 3;
pub const ESTT_HIT_TARGET: i32 = 4;
pub const ESTT_RESERVED: i32 = 5;
pub const ESTT_BOUT: i32 = 6;
pub const ESTT_HITTED_BY_WATER: i32 = 7;
pub const ESTT_HITTED_BY_FIRE: i32 = 8;
pub const ESTT_HITTED_BY_THUNDER: i32 = 9;
pub const ESTT_HITTED_BY_AIR: i32 = 10;
pub const ESTT_HITTED_BY_EARTH: i32 = 11;
pub const ESTT_HITTED_AND_REACT: i32 = 12;
pub const ESTT_HIT_TARGET_FOR_SELF: i32 = 13;
pub const ESTT_ON_ATTACK: i32 = 14;

/// Maps element index (`0..=4`: Water, Fire, Thunder, Air, Earth) to its `ESTT_HITTED_BY_*` trigger.
pub fn hitted_by_element_trigger(element: usize) -> Option<i32> {
    match element {
        0 => Some(ESTT_HITTED_BY_WATER),
        1 => Some(ESTT_HITTED_BY_FIRE),
        2 => Some(ESTT_HITTED_BY_THUNDER),
        3 => Some(ESTT_HITTED_BY_AIR),
        4 => Some(ESTT_HITTED_BY_EARTH),
        _ => None,
    }
}

/// Maps `Pal4db.db::Skill.STATUS_ID` to a canonical `StatusKind`.
///
/// Matches the 1-based `STATUS_ID` table in `pal4_dump.exe` (`ResetCombatIcon`
/// `0x54ab80..0x54b600`, `getStatusIconId` `0x588090`, and the status decorator
/// factory `0x56d120..0x56d6a0`).
pub fn status_kind_from_id(status_id: i32) -> StatusKind {
    match status_id {
        1 => StatusKind::Bound,           // ding (定)
        2 => StatusKind::Seal,            // feng (封)
        3 => StatusKind::Forbidden,       // jing (禁)
        4 => StatusKind::Sleep,           // mian (眠)
        5 => StatusKind::Disorder,        // luan (乱)
        6 => StatusKind::Mad,             // kuang (狂)
        7 => StatusKind::WaterPoison,     // shui (水毒)
        8 => StatusKind::FirePoison,      // huo (火毒)
        9 => StatusKind::ThunderPoison,   // lei (雷毒)
        10 => StatusKind::AirPoison,      // fen (风毒)
        11 => StatusKind::EarthPoison,    // tu (土毒)
        12 => StatusKind::ReflectMagic,   // jin (镜)
        13 => StatusKind::ImmunePhysical, // bi (壁)
        14 => StatusKind::ImmuneMagic,    // jie (界)
        15 => StatusKind::Conceal,        // ying (隐)
        16 => StatusKind::MagicAbsorb,    // ning (宁)
        17 => StatusKind::ImmunePoison,   // bi2 (辟)
        _ => StatusKind::StatMod,
    }
}

/// Returns the target's immunity rate `[0, 1]` for a given `StatusKind`
/// (base monster/role immunity + active `9100` `ESTT_EVER_LASTING` ZhuLing immunities `58..=68`).
pub fn immunity_for_status(target: &Combatant, kind: StatusKind) -> f32 {
    let im = &target.stats.immunities;
    let (base, code) = match kind {
        StatusKind::WaterPoison => (im.water, Some(58)),
        StatusKind::FirePoison => (im.fire, Some(59)),
        StatusKind::ThunderPoison => (im.thunder, Some(60)),
        StatusKind::AirPoison => (im.air, Some(61)),
        StatusKind::EarthPoison => (im.earth, Some(62)),
        StatusKind::Bound => (im.bondage, Some(63)),
        StatusKind::Seal => (im.seal, Some(64)),
        StatusKind::Forbidden => (im.forbidden, Some(65)),
        StatusKind::Sleep => (im.sleep, Some(66)),
        StatusKind::Mad => (im.mad, Some(67)),
        StatusKind::Disorder => (im.disorder, Some(68)),
        _ => (0.0, None),
    };
    let bonus: f32 = code
        .map(|c| {
            let key = format!("IMMUNE_STATUS_{c}");
            target
                .statuses
                .iter()
                .filter_map(|s| s.stat_deltas.get(&key))
                .sum()
        })
        .unwrap_or(0.0);
    (base + bonus).clamp(0.0, 1.0)
}

/// Executes a `Skill` chain (`ATTACHED_SKILL`) starting at `skill_id` for `caster_id`
/// against `targets`, covering all 30 native `Skill.FUNCTION` IDs.
pub fn execute_skill_chain(
    sim: &mut BattleSimulation,
    caster_id: CombatantId,
    skill_id: i32,
    element_hint: Option<usize>,
    hit_extra: f32,
    targets: &[CombatantId],
    events: &mut Vec<CombatEvent>,
    depth: usize,
) {
    execute_chain(
        sim,
        caster_id,
        skill_id,
        element_hint,
        hit_extra,
        targets,
        events,
        depth,
        false,
    );
}

pub(super) fn rebuild_knockout_passives(
    sim: &mut BattleSimulation,
    actor_id: CombatantId,
    events: &mut Vec<CombatEvent>,
) {
    let skills = sim
        .combatant(actor_id)
        .map(|c| c.equip_skills.clone())
        .unwrap_or_default();
    for id in skills {
        if sim
            .gameplay
            .skills
            .get(&id)
            .is_some_and(|s| s.duration == -1 && s.trigger == ESTT_EVER_LASTING)
        {
            execute_chain(sim, actor_id, id, None, 0.0, &[actor_id], events, 1, true);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn execute_chain(
    sim: &mut BattleSimulation,
    caster_id: CombatantId,
    mut skill_id: i32,
    element_hint: Option<usize>,
    hit_extra: f32,
    targets: &[CombatantId],
    events: &mut Vec<CombatEvent>,
    depth: usize,
    rebuilding_passives: bool,
) {
    if depth >= 16 {
        return;
    }
    let mut chain_steps = 0;
    while skill_id > 0 && chain_steps < 16 {
        chain_steps += 1;
        let Some(skill) = sim.gameplay.skills.get(&skill_id).cloned() else {
            break;
        };
        execute_single_skill(
            sim,
            caster_id,
            skill_id,
            &skill,
            element_hint,
            hit_extra,
            targets,
            events,
            depth,
            rebuilding_passives,
        );
        skill_id = skill.attached;
    }
}

#[allow(clippy::too_many_arguments)]
fn execute_single_skill(
    sim: &mut BattleSimulation,
    caster_id: CombatantId,
    skill_id: i32,
    skill: &SkillDefinition,
    element_hint: Option<usize>,
    hit_extra: f32,
    targets: &[CombatantId],
    events: &mut Vec<CombatEvent>,
    depth: usize,
    rebuilding_passives: bool,
) {
    let p = skill.parameters;
    let Some(caster) = sim.combatant(caster_id).cloned() else {
        return;
    };

    match skill.function {
        // 9000: Attach/execute child skills `p[1..=8]` with probability `p[0]`
        // (`pal4_dump.exe` `0x0057eef0`: single roll vs `p[0]`, then loop over all 8 params `p[1..=8]`).
        9000 => {
            let prob = if p[0] > 0.0 { p[0] } else { 1.0 };
            for &tid in targets {
                if !sim.combatant(tid).is_some_and(Combatant::alive) {
                    continue;
                }
                if sim.rng.chance(prob) {
                    for &raw_child in &p[1..=8] {
                        let child_id = raw_child as i32;
                        if child_id > 0 {
                            execute_skill_chain(
                                sim,
                                caster_id,
                                child_id,
                                element_hint,
                                hit_extra,
                                &[tid],
                                events,
                                depth + 1,
                            );
                        }
                    }
                }
            }
        }

        // 9001: Conditional child skill by status-track attribute (`pal4_dump.exe` `0x0057ef60`):
        // requires `39 <= p[1] <= 47` (`EAST_A..CA_PAY_FOR_SPARE`), rolls `p[0]`, compares
        // `ftol(target.attr[p[1]]) == ftol(p[2])`, and if equal executes child skill `p[3]` on target.
        9001 => {
            let attr_id = p[1] as i32;
            if !(39..=47).contains(&attr_id) {
                return;
            }
            let prob = if p[0] > 0.0 { p[0] } else { 1.0 };
            let expected = p[2] as i32;
            let child_id = p[3] as i32;
            if child_id <= 0 {
                return;
            }
            for &tid in targets {
                if !sim.rng.chance(prob) {
                    continue;
                }
                let matches = sim
                    .combatant(tid)
                    .is_some_and(|tgt| (read_combatant_attr(tgt, attr_id) as i32) == expected);
                if matches {
                    execute_skill_chain(
                        sim,
                        caster_id,
                        child_id,
                        element_hint,
                        hit_extra,
                        &[tid],
                        events,
                        depth + 1,
                    );
                }
            }
        }

        // 9100: Timed or passive stat modifier / status application.
        9100 => {
            let prob = if p[0] > 0.0 { p[0] } else { 1.0 };
            let kind = status_kind_from_id(skill.status);
            let is_revive =
                (p[3] as i32 == 43 && p[4] == 0.0) || (p[6] as i32 == 43 && p[7] == 0.0);
            for &tid in targets {
                let Some(tgt_snap) = sim.combatant(tid).cloned() else {
                    continue;
                };
                if !tgt_snap.alive() && !is_revive && !rebuilding_passives {
                    continue;
                }
                if kind.is_poison() && tgt_snap.has_status(StatusKind::ImmunePoison) {
                    events.push(CombatEvent::ImmunityTriggered { target: tid });
                    continue;
                }
                let imm = immunity_for_status(&tgt_snap, kind);
                if imm >= 1.0 {
                    events.push(CombatEvent::ImmunityTriggered { target: tid });
                    continue;
                }
                let eff_prob = (prob * (1.0 - imm)).clamp(0.0, 1.0);
                if rebuilding_passives {
                    if sim.rng.next_probability_wide() > f64::from(p[0]) {
                        continue;
                    }
                } else if !sim.rng.chance(eff_prob) {
                    continue;
                }
                let mut stat_deltas = BTreeMap::new();
                let mut stat_ops = [None, None];
                let mut phys_atk_mult = 1.0_f32;
                let mut magic_atk_mult = 1.0_f32;
                let mut instant_applied = false;
                for (index, (code, amount, mode)) in [
                    (p[3] as i32, p[4], p[5] as i32),
                    (p[6] as i32, p[7], p[8] as i32),
                ]
                .into_iter()
                .enumerate()
                {
                    if code == 0 {
                        continue;
                    }
                    // Instant HP/Rage/MP resource deltas and `EAST_E` (43) revive in `9100`
                    // (e.g. `7018` 怒气 +3 rage, `17141` 集气 +10 rage, `7231` 还魂香 revive).
                    match code {
                        2 => {
                            let delta = if mode == 4 {
                                (tgt_snap.effective_max_hp() as f32 * amount).round() as i32
                            } else {
                                amount.round() as i32
                            };
                            sim.apply_hp_change(tid, delta, None, events);
                            instant_applied = true;
                        }
                        3 => {
                            let delta = amount.round() as i32;
                            if let Some(t) = sim.combatant_mut(tid) {
                                t.add_rage(delta);
                            }
                            instant_applied = true;
                        }
                        6 => {
                            let delta = if mode == 4 {
                                (tgt_snap.effective_max_mp() as f32 * amount).round() as i32
                            } else {
                                amount.round() as i32
                            };
                            if let Some(t) = sim.combatant_mut(tid) {
                                let applied = t.apply_mp_delta(delta);
                                events.push(CombatEvent::MpChanged {
                                    target: tid,
                                    delta: applied,
                                    new_mp: t.mp,
                                });
                            }
                            instant_applied = true;
                        }
                        43 if amount == 0.0 => {
                            let mut revived_player = false;
                            if let Some(t) = sim.combatant_mut(tid) {
                                if !t.alive() {
                                    t.hp = 1;
                                    t.atb_progress = 0.0;
                                    revived_player = t.side == CombatSide::Player;
                                    events.push(CombatEvent::HpChanged {
                                        target: tid,
                                        delta: 1,
                                        new_hp: t.hp,
                                        attack_impact: None,
                                    });
                                }
                            }
                            if revived_player {
                                sim.prize_tracker.record(PrizeCategory::Revive);
                            }
                            instant_applied = true;
                        }
                        _ => {
                            let op =
                                if skill.trigger == ESTT_EVER_LASTING && p[0] == 1.0 && p[1] == 0.0
                                {
                                    phase_one_stat_op(code, amount, mode)
                                } else {
                                    None
                                };
                            if let Some(op) = op {
                                stat_ops[index] = Some(op);
                            } else {
                                apply_stat_param(
                                    &tgt_snap,
                                    code,
                                    amount,
                                    mode,
                                    &mut stat_deltas,
                                    &mut phys_atk_mult,
                                    &mut magic_atk_mult,
                                );
                            }
                        }
                    }
                }
                if rebuilding_passives {
                    // 0x57f0be samples the secondary branch even though shipped
                    // equipment passives set its probability to zero.
                    sim.rng.next_u32();
                }
                if instant_applied
                    && stat_deltas.is_empty()
                    && stat_ops.iter().all(Option::is_none)
                    && (phys_atk_mult - 1.0).abs() < 1e-6
                    && (magic_atk_mult - 1.0).abs() < 1e-6
                    && skill.status == 0
                {
                    continue;
                }
                let status = ActiveStatus {
                    skill_id,
                    status_id: skill.status,
                    mutex_id: skill.mutex,
                    kind,
                    remaining_turns: if skill.duration == 0 {
                        3
                    } else {
                        skill.duration
                    },
                    stat_deltas,
                    stat_ops,
                    phys_atk_mult,
                    magic_atk_mult,
                    periodic_hp_delta: 0,
                    periodic_hp_ratio: 0.0,
                };
                attach_status(sim, tid, status, events);
            }
        }

        // 9105: Water/Wind/Earth poison (`pal4_dump.exe` `0x0057f220`):
        // `p[1] == 1` (`7045`, `17006` WaterPoison) sets HP recovery multiplier (`vtable[+0x38](2, p[0])`,
        // `0.0` = blocks HP healing); `p[1] == 3` (`7048` WindPoison, `17010` EarthPoison) sets MP
        // recovery multiplier (`vtable[+0x38](3, p[0])`, `0.0` = blocks MP recovery). No periodic DoT.
        9105 => {
            let kind = status_kind_from_id(skill.status);
            let mode = p[1] as i32;
            let mult = p[0];
            for &tid in targets {
                let Some(tgt_snap) = sim.combatant(tid).cloned() else {
                    continue;
                };
                if !tgt_snap.alive() {
                    continue;
                }
                if kind.is_poison() && tgt_snap.has_status(StatusKind::ImmunePoison) {
                    events.push(CombatEvent::ImmunityTriggered { target: tid });
                    continue;
                }
                let imm = immunity_for_status(&tgt_snap, kind);
                if imm >= 1.0 {
                    events.push(CombatEvent::ImmunityTriggered { target: tid });
                    continue;
                }
                let eff_prob = (1.0 - imm).clamp(0.0, 1.0);
                if !sim.rng.chance(eff_prob) {
                    continue;
                }
                let mut stat_deltas = BTreeMap::new();
                if mode == 1 {
                    stat_deltas.insert("HEAL_HP_MULT".to_string(), mult);
                } else if mode == 3 {
                    stat_deltas.insert("HEAL_MP_MULT".to_string(), mult);
                }
                let status = ActiveStatus {
                    skill_id,
                    status_id: skill.status,
                    mutex_id: skill.mutex,
                    kind,
                    remaining_turns: if skill.duration == 0 {
                        4
                    } else {
                        skill.duration
                    },
                    stat_deltas,
                    periodic_hp_ratio: 0.0,
                    ..Default::default()
                };
                attach_status(sim, tid, status, events);
            }
        }

        // 9106: Life/MP siphon (`pal4_dump.exe` `0x0057f260..0x0057f35b`):
        // rolls `rand() % 1000 * 0.001 <= p[0]`, checks siphon immunity (`0x57d040(target+0x154, 0)`),
        // then transfers `trunc(target.max_hp * p[1])` HP and `trunc(target.max_mp * p[2])` MP
        // from target to caster (`_ftol2_sse` truncation, no `.round()` and no `.max(1)`).
        9106 => {
            let prob = p[0];
            for &tid in targets {
                let Some(tgt) = sim.combatant(tid).cloned() else {
                    continue;
                };
                if !tgt.alive() {
                    continue;
                }
                let eff_prob = (prob * (1.0 - tgt.stats.immunities.siphon)).clamp(0.0, 1.0);
                if eff_prob <= 0.0 || !sim.rng.chance(eff_prob) {
                    continue;
                }
                if p[1] > 0.0 {
                    let drain = (tgt.stats.max_hp as f32 * p[1]) as i32;
                    if drain > 0 {
                        sim.apply_damage(tid, drain, Some(caster_id), events);
                        sim.apply_hp_change(caster_id, drain, None, events);
                    }
                }
                if p[2] > 0.0 {
                    let mp_drain = (tgt.stats.max_mp as f32 * p[2]) as i32;
                    if mp_drain > 0 {
                        if let Some(t) = sim.combatant_mut(tid) {
                            let lost = t.apply_mp_delta(-mp_drain);
                            events.push(CombatEvent::MpChanged {
                                target: tid,
                                delta: lost,
                                new_mp: t.mp,
                            });
                        }
                        if let Some(c) = sim.combatant_mut(caster_id) {
                            let gained = c.apply_mp_delta(mp_drain);
                            events.push(CombatEvent::MpChanged {
                                target: caster_id,
                                delta: gained,
                                new_mp: c.mp,
                            });
                        }
                    }
                }
            }
        }

        // 9107: Steal item (`搜囊探宝` / `凌空摘星`).
        9107 => {
            let prob = if p[0] > 0.0 { p[0] } else { 0.8 };
            for &tid in targets {
                let Some(tgt) = sim.combatant_mut(tid) else {
                    continue;
                };
                if !tgt.alive() || tgt.stealable_item_id <= 0 || tgt.stealable_item_count <= 0 {
                    events.push(CombatEvent::StealResult {
                        actor: caster.id,
                        target: tid,
                        item_id: None,
                        money: 0,
                        succeeded: false,
                    });
                    continue;
                }
                let item_id = tgt.stealable_item_id;
                let count = tgt.stealable_item_count;
                if sim.rng.chance(prob) {
                    if let Some(t) = sim.combatant_mut(tid) {
                        t.stealable_item_count = 0;
                    }
                    sim.stolen_items.push((item_id, count));
                    events.push(CombatEvent::StealResult {
                        actor: caster.id,
                        target: tid,
                        item_id: Some(item_id),
                        money: 0,
                        succeeded: true,
                    });
                } else {
                    events.push(CombatEvent::StealResult {
                        actor: caster.id,
                        target: tid,
                        item_id: None,
                        money: 0,
                        succeeded: false,
                    });
                }
            }
        }

        // 9108: Steal money.
        9108 => {
            let prob = if p[0] > 0.0 { p[0] } else { 0.8 };
            for &tid in targets {
                let Some(tgt) = sim.combatant(tid) else {
                    continue;
                };
                if !tgt.alive() || tgt.stealable_money <= 0 {
                    events.push(CombatEvent::StealResult {
                        actor: caster.id,
                        target: tid,
                        item_id: None,
                        money: 0,
                        succeeded: false,
                    });
                    continue;
                }
                let money = tgt.stealable_money;
                if sim.rng.chance(prob) {
                    if let Some(t) = sim.combatant_mut(tid) {
                        t.stealable_money = 0;
                    }
                    sim.stolen_money += money;
                    events.push(CombatEvent::StealResult {
                        actor: caster.id,
                        target: tid,
                        item_id: None,
                        money,
                        succeeded: true,
                    });
                } else {
                    events.push(CombatEvent::StealResult {
                        actor: caster.id,
                        target: tid,
                        item_id: None,
                        money: 0,
                        succeeded: false,
                    });
                }
            }
        }

        // 9109: Counterpunch rate boost (`pal4_dump.exe` `0x0057f500`:
        // `target->vtable[+0x38](4, p[0])` adds `p[0]` to `floatAttr[4]` at `actor + 0x258`,
        // which is rolled against `rand() % 1000 * 0.001` at `0x005643fc` for counterpunch).
        9109 => {
            let bonus = p[0];
            for &tid in targets {
                if let Some(tgt) = sim.combatant_mut(tid) {
                    tgt.stats.counterpunch_rate =
                        (tgt.stats.counterpunch_rate + bonus).clamp(0.0, 1.0);
                }
            }
        }

        // 9110: Extra follow-up attack count (`连击`, `pal4_dump.exe` `0x0057f520`:
        // `vtable[+0x54](3, ftol(p[0]))`).
        9110 => {
            let extra = (p[0].round() as u32).max(1);
            for &tid in targets {
                if let Some(tgt) = sim.combatant_mut(tid) {
                    if tgt.alive() {
                        tgt.pending_extra_attacks = tgt.pending_extra_attacks.saturating_add(extra);
                    }
                }
            }
        }

        // 9111: Ally-wide stat modifier (`pal4_dump.exe` `0x0057f540`: rolls `p[0]`, collects
        // all allies via `vtable[+0x160]`, and applies `0x5806f0` stat modifiers to each).
        9111 => {
            let prob = if p[0] > 0.0 { p[0] } else { 1.0 };
            if !sim.rng.chance(prob) {
                return;
            }
            let dur = if skill.duration == 0 {
                3
            } else {
                skill.duration
            };
            let ally_ids: Vec<CombatantId> = sim
                .combatants
                .iter()
                .filter(|c| c.side == caster.side && c.alive())
                .map(|c| c.id)
                .collect();
            for aid in ally_ids {
                let Some(ally_snap) = sim.combatant(aid).cloned() else {
                    continue;
                };
                let mut stat_deltas = BTreeMap::new();
                let mut phys_atk_mult = 1.0_f32;
                let mut magic_atk_mult = 1.0_f32;
                for (code, amount, mode) in [
                    (p[1] as i32, p[2], p[3] as i32),
                    (p[3] as i32, p[4], p[5] as i32),
                    (p[6] as i32, p[7], p[8] as i32),
                ] {
                    if code != 0 {
                        apply_stat_param(
                            &ally_snap,
                            code,
                            amount,
                            mode,
                            &mut stat_deltas,
                            &mut phys_atk_mult,
                            &mut magic_atk_mult,
                        );
                    }
                }
                let status = ActiveStatus {
                    skill_id,
                    status_id: skill.status,
                    mutex_id: skill.mutex,
                    kind: status_kind_from_id(skill.status),
                    remaining_turns: dur,
                    stat_deltas,
                    phys_atk_mult,
                    magic_atk_mult,
                    ..Default::default()
                };
                attach_status(sim, aid, status, events);
            }
        }

        // 9112: Magic damage multiplier additive (`pal4_dump.exe` `0x0057f680`:
        // calls `target->vtable[+0x38](0, p[0])` -> `floatAttr[0]` at `actor + 0x248`).
        9112 => {
            let delta = p[0];
            for &tid in targets {
                if let Some(tgt) = sim.combatant_mut(tid) {
                    tgt.stats.magic_atk_mult = (tgt.stats.magic_atk_mult + delta).max(0.0);
                }
            }
        }

        // 9113: Physical damage multiplier additive (`pal4_dump.exe` `0x0057f6a0`:
        // calls `target->vtable[+0x38](1, p[0])` -> `floatAttr[1]` at `actor + 0x24c`).
        9113 => {
            let delta = p[0];
            for &tid in targets {
                if let Some(tgt) = sim.combatant_mut(tid) {
                    tgt.stats.phys_atk_mult = (tgt.stats.phys_atk_mult + delta).max(0.0);
                }
            }
        }

        // 9114: Passive race damage multiplier (`猎兽`, `pal4_dump.exe` `0x0057f6c0`):
        // `p[0]` in `50..=56` (`Race` 0..=6; `56` = Beast), adds `p[1]` to `RACE_ATK_MULT_{race}`.
        9114 => {
            let code = p[0] as i32;
            let bonus = p[1].max(0.0);
            if !(50..=56).contains(&code) || bonus <= 0.0 {
                return;
            }
            let race = code - 50;
            for &tid in targets {
                let mut stat_deltas = BTreeMap::new();
                stat_deltas.insert(format!("RACE_ATK_MULT_{race}"), bonus);
                let status = ActiveStatus {
                    skill_id,
                    status_id: skill.status,
                    mutex_id: skill.mutex,
                    kind: StatusKind::StatMod,
                    remaining_turns: -1,
                    stat_deltas,
                    ..Default::default()
                };
                attach_status(sim, tid, status, events);
            }
        }

        // 9115: Summon monsters (`pal4_dump.exe` `0x0057f700`):
        // counts alive allies on caster's side; only summons when `(alive_allies as f32) <= p[0]`,
        // then spawns all 4 `(monster_id, count)` pairs `(p[1], p[2]) .. (p[7], p[8])`.
        9115 => {
            let alive_allies = sim
                .combatants
                .iter()
                .filter(|c| c.side == caster.side && c.alive())
                .count();
            if (alive_allies as f32) > p[0] {
                return;
            }
            let mut spawned_ids = Vec::new();
            for pair in [(1, 2), (3, 4), (5, 6), (7, 8)] {
                let monster_id = p[pair.0] as i32;
                let count = p[pair.1] as usize;
                if monster_id <= 0 || count == 0 {
                    continue;
                }
                for _ in 0..count {
                    if let Some(spawned_id) = sim.summon_monster(monster_id, events) {
                        spawned_ids.push(spawned_id);
                    }
                }
            }
            if !spawned_ids.is_empty() {
                events.push(CombatEvent::MonsterSummoned {
                    caster: caster.id,
                    spawned_ids,
                });
            }
        }

        // 9116: Magic elemental damage (`pal4_dump.exe` `0x57f840` -> `0x57c790`).
        // `p[0]` = prob, `p[1]` = splash prob, `p[2]` = splash mult (`p[2] * p[3]`),
        // `p[3]` = power, `p[4]` = element (0..4).
        9116 => {
            let splash_mult = p[2];
            let power = if p[3] > 0.0 { p[3] } else { 1.0 };
            let elem = element_hint.unwrap_or(p[4].max(0.0) as usize).min(4);
            for &tid in targets {
                let Some(tgt) = sim.combatant(tid).cloned() else {
                    continue;
                };
                if !tgt.alive() || sim.rng.next_probability_wide() > p[0] as f64 {
                    continue;
                }
                if tgt.has_status(StatusKind::ImmuneMagic) {
                    events.push(CombatEvent::ImmunityTriggered { target: tid });
                    continue;
                }
                let out = magic_damage(
                    &sim.catalog.formulas,
                    &caster.damage_view(caster.race_atk_mult_against(tgt.stats.race)),
                    &tgt.damage_view(1.0),
                    elem,
                    power,
                    &mut sim.rng,
                );
                let mut total_reflect = 0i32;
                if tgt.has_status(StatusKind::MagicAbsorb) {
                    // `Spec5` (`0x8476a8`, `0x56d030..0x56d090`): when struck by skill function
                    // `9116`, HP loss is inverted into HP recovery (`cur_hp + |dmg|`).
                    let heal = out.target_damage.max(0);
                    if heal > 0 {
                        sim.apply_hp_change(tid, heal, None, events);
                    }
                } else {
                    sim.apply_damage(tid, out.target_damage, Some(caster_id), events);
                    total_reflect = total_reflect.saturating_add(out.reflect_damage);
                }

                // Unlike the primary gate, splash is strict and rolls even at zero chance.
                if sim.rng.next_probability_wide() < p[1] as f64 && splash_mult > 0.0 {
                    let neighbors = splash_neighbor_ids(sim, tid);
                    for nid in neighbors {
                        let Some(ntgt) = sim.combatant(nid).cloned() else {
                            continue;
                        };
                        if !ntgt.alive() || ntgt.has_status(StatusKind::ImmuneMagic) {
                            continue;
                        }
                        let sout = magic_damage(
                            &sim.catalog.formulas,
                            &caster.damage_view(caster.race_atk_mult_against(ntgt.stats.race)),
                            &ntgt.damage_view(1.0),
                            elem,
                            splash_mult * power,
                            &mut sim.rng,
                        );
                        sim.apply_damage(nid, sout.target_damage, Some(caster_id), events);
                        total_reflect = total_reflect.saturating_add(sout.reflect_damage);
                    }
                }

                if total_reflect > 0 {
                    sim.apply_damage(caster_id, total_reflect, Some(tid), events);
                }
            }
        }

        // 9117: Physical / stunt skill damage (`pal4_dump.exe` `0x57fa50` -> `0x57c940`).
        // `p[0]` = prob, `p[1]` = splash prob, `p[2]` = splash mult (`primary_dmg * p[2]`), `p[3]` = power.
        9117 => {
            let splash_mult = p[2];
            let power = if p[3] > 0.0 { p[3] } else { 1.0 };
            for &tid in targets {
                let Some(tgt) = sim.combatant(tid).cloned() else {
                    continue;
                };
                if !tgt.alive() || sim.rng.next_probability_wide() > p[0] as f64 {
                    continue;
                }
                if tgt.has_status(StatusKind::ImmunePhysical) {
                    events.push(CombatEvent::ImmunityTriggered { target: tid });
                    continue;
                }
                let out = skill_physical_damage(
                    &sim.catalog.formulas,
                    &caster.damage_view(caster.race_atk_mult_against(tgt.stats.race)),
                    &tgt.damage_view(1.0),
                    power,
                );
                // `Dec3_Mirror` (`0x847288`, 镜, `+0x2c` `0x56cec0` + `+0xa8` `0x56ced0`):
                // on Stunt hit, redirects the HP loss to `caster` and target takes 0 damage.
                if tgt.has_status(StatusKind::ReflectMagic) {
                    if out.target_damage > 0 {
                        sim.apply_damage(caster_id, out.target_damage, Some(tid), events);
                    }
                } else {
                    let died = sim.apply_damage(tid, out.target_damage, Some(caster_id), events);
                    // `0x57fad4..0x57faf1`: reflected damage applies only if target survived (`hp > 0`).
                    if !died && out.reflect_damage > 0 {
                        sim.apply_damage(caster_id, out.reflect_damage, Some(tid), events);
                    }
                }

                // Splash to horizontal formation neighbors (`pal4_dump.exe` `0x57faff..0x57fbb6`).
                if sim.rng.next_probability_wide() < p[1] as f64 && splash_mult > 0.0 {
                    let splash_dmg = (out.target_damage as f32 * splash_mult).trunc() as i32;
                    if splash_dmg > 0 {
                        let neighbors = splash_neighbor_ids(sim, tid);
                        for nid in neighbors {
                            if sim.combatant(nid).is_some_and(|n| {
                                n.alive() && !n.has_status(StatusKind::ImmunePhysical)
                            }) {
                                sim.apply_damage(nid, splash_dmg, Some(caster_id), events);
                            }
                        }
                    }
                }
            }
        }

        // 9118: Direct HP/MP/Rage recovery, revival, or periodic/triggered poison (`pal4_dump.exe` `0x57fbe0`).
        9118 => {
            let prob = if p[0] > 0.0 { p[0] } else { 1.0 };
            // If `duration > 0` and `status > 0`, attach a timed status (`ESTT_BOUT` ticks per
            // turn; `ESTT_ON_ATTACK` / `ESTT_HITTED_BY_*` attach with `periodic_hp_ratio = 0.0`
            // and fire their direct delta when that trigger event occurs).
            if skill.duration > 0 && skill.status > 0 {
                let kind = status_kind_from_id(skill.status);
                let ratio = if skill.trigger == ESTT_BOUT {
                    if p[3] < 0.0 { p[3] } else { p[4] }
                } else {
                    0.0
                };
                for &tid in targets {
                    let Some(tgt_snap) = sim.combatant(tid).cloned() else {
                        continue;
                    };
                    if !tgt_snap.alive() {
                        continue;
                    }
                    let eff_prob =
                        (prob * (1.0 - immunity_for_status(&tgt_snap, kind))).clamp(0.0, 1.0);
                    if !sim.rng.chance(eff_prob) {
                        continue;
                    }
                    let status = ActiveStatus {
                        skill_id,
                        status_id: skill.status,
                        mutex_id: skill.mutex,
                        kind,
                        remaining_turns: skill.duration,
                        periodic_hp_ratio: ratio,
                        ..Default::default()
                    };
                    attach_status(sim, tid, status, events);
                }
                return;
            }

            apply_9118_direct(sim, skill, targets, events);
        }

        // 9119: Pick random child skill from `p[1..=8]` (`pal4_dump.exe` `0x0057fd10`).
        9119 => {
            let prob = if p[0] > 0.0 { p[0] } else { 1.0 };
            let choices: Vec<i32> = p[1..=8]
                .iter()
                .map(|&v| v as i32)
                .filter(|&id| id > 0)
                .collect();
            if !choices.is_empty() && sim.rng.chance(prob) {
                let idx = (sim.rng.next_u32() as usize) % choices.len();
                execute_skill_chain(
                    sim,
                    caster_id,
                    choices[idx],
                    element_hint,
                    hit_extra,
                    targets,
                    events,
                    depth + 1,
                );
            }
        }

        // 9120 / 9121: Map-only items (no-op in combat).
        9120 | 9121 => {}

        // 9122: Kill all other allies on caster's side (`pal4_dump.exe` `0x0057fe10`:
        // calls `caster->vtable[+0x160](&allies)`, and for every `ally != caster` sets HP = 0
        // via `vtable[+0x44](7, 0)` and triggers death via `vtable[+0x184]()`).
        9122 => {
            let victims: Vec<(CombatantId, i32)> = sim
                .combatants
                .iter()
                .filter(|c| c.side == caster.side && c.id != caster_id && c.alive())
                .map(|c| (c.id, c.hp))
                .collect();
            for (vid, lethal_hp) in victims {
                sim.apply_damage(vid, lethal_hp, Some(caster_id), events);
            }
        }

        // 9123: Money transfer (`招财进宝` / `灵猴探宝`, `pal4_dump.exe` `0x0057feb0`):
        // subtracts `ftol(p[0])` gold from target (`vtable[+0x16c](-amt)`) and adds to caster.
        9123 => {
            let amt = p[0].max(0.0).round() as i32;
            if amt <= 0 {
                return;
            }
            for &tid in targets {
                let Some(tgt) = sim.combatant(tid) else {
                    continue;
                };
                if !tgt.alive() {
                    continue;
                }
                if caster.side == CombatSide::Player {
                    sim.stolen_money = sim.stolen_money.saturating_add(amt);
                    events.push(CombatEvent::StealResult {
                        actor: caster_id,
                        target: tid,
                        item_id: None,
                        money: amt,
                        succeeded: true,
                    });
                } else {
                    sim.stolen_money = sim.stolen_money.saturating_sub(amt);
                }
            }
        }

        // 9124: Dispel all statuses whose `mutex_id` matches any non-zero param in `p[0..=8]`
        // (`pal4_dump.exe` `0x0057fee0`: loops all 9 params calling `0x588bd0(target, ftol(p[i]), 0)`).
        9124 => {
            let mutex_ids: Vec<i32> = p.iter().map(|&v| v as i32).filter(|&id| id > 0).collect();
            for &tid in targets {
                if let Some(tgt) = sim.combatant_mut(tid) {
                    remove_statuses(tgt, events, |s| {
                        mutex_ids.is_empty() || mutex_ids.contains(&s.mutex_id)
                    });
                }
            }
        }

        // 9125: Conditional boss/monster transform (`pal4_dump.exe` `0x0057ff30`).
        // `p[0]` mode: 0 => `cur_hp / max_hp <= p[1]`; 1 => `bout_count == p[1]`;
        // 2 (else) => `bout_count % max(1, p[1]) == 0`. Randomly picks from non-zero `p[2..=8]`.
        9125 => {
            if !check_transform_condition(&caster, sim.bout_count, p[0] as i32, p[1]) {
                return;
            }
            let candidates: Vec<i32> = p[2..=8]
                .iter()
                .map(|&v| v as i32)
                .filter(|&id| id > 0)
                .collect();
            if !candidates.is_empty() {
                let idx = (sim.rng.next_u32() as usize) % candidates.len();
                let new_monster_id = candidates[idx];
                if let Some(def) = sim.catalog.monsters.get(&new_monster_id).cloned() {
                    if let Some(c) = sim.combatant_mut(caster_id) {
                        c.monster_id = Some(def.id);
                        c.name = def.name.clone();
                        c.model = def.model.clone();
                        c.ai_type = def.ai_type;
                        c.magics = def.magics.iter().copied().filter(|&m| m > 0).collect();
                        c.stats.efe = [
                            def.stats.integer("EFE_WATER"),
                            def.stats.integer("EFE_FIRE"),
                            def.stats.integer("EFE_THUNDER"),
                            def.stats.integer("EFE_AIR"),
                            def.stats.integer("EFE_EARTH"),
                        ];
                    }
                }
            }
        }

        // 9126: Conditional allied-minion dismissal / kill (`pal4_dump.exe` `0x00580090`).
        // Uses the same `p[0]`/`p[1]` condition as `9125`, then kills every alive allied
        // combatant whose `monster_id` appears in `p[2..=8]`.
        9126 => {
            if !check_transform_condition(&caster, sim.bout_count, p[0] as i32, p[1]) {
                return;
            }
            let target_monster_ids: Vec<i32> = p[2..=8]
                .iter()
                .map(|&v| v as i32)
                .filter(|&id| id > 0)
                .collect();
            if target_monster_ids.is_empty() {
                return;
            }
            let victims: Vec<(CombatantId, i32)> = sim
                .combatants
                .iter()
                .filter(|c| {
                    c.side == caster.side
                        && c.alive()
                        && c.monster_id
                            .is_some_and(|mid| target_monster_ids.contains(&mid))
                })
                .map(|c| (c.id, c.hp))
                .collect();
            for (vid, lethal_hp) in victims {
                sim.apply_damage(vid, lethal_hp, Some(caster_id), events);
            }
        }

        // 9127: Instant death (`pal4_dump.exe` `0x00580220`):
        // rolls `p[0]`, then checks `ESI_MORTAL` immunity (`0x57d040(target, 1)`).
        9127 => {
            let prob = p[0].clamp(0.0, 1.0);
            for &tid in targets {
                let Some(tgt) = sim.combatant(tid).cloned() else {
                    continue;
                };
                if !tgt.alive() || !sim.rng.chance(prob) {
                    continue;
                }
                let immunity = read_combatant_attr(&tgt, 77).clamp(0.0, 1.0);
                if immunity >= 1.0 || (immunity > 0.0 && sim.rng.chance(immunity)) {
                    continue;
                }
                let lethal = tgt.hp;
                sim.apply_damage(tid, lethal, Some(caster_id), events);
            }
        }

        // 9128 / 9129: Set attributes `p[0..=8]` in `0x8f7958` (`0x5806d0`) on target to
        // `1.0` (`9128`, `pal4_dump.exe` `0x005802b0`) or `0.0` (`9129`, `0x005802f0`).
        9128 | 9129 => {
            let value = if skill.function == 9128 { 1.0 } else { 0.0 };
            for &tid in targets {
                if let Some(tgt) = sim.combatant_mut(tid) {
                    for &raw in p.iter() {
                        let attr_id = raw as i32;
                        if (1..=77).contains(&attr_id) {
                            set_combatant_attr(tgt, attr_id, value);
                        }
                    }
                }
            }
        }

        // 9130: Guaranteed flee (`烟雨夺魂`, `pal4_dump.exe` `0x00580330`: rolls `p[0]`).
        9130 => {
            let prob = if p[0] > 0.0 {
                p[0].clamp(0.0, 1.0)
            } else {
                1.0
            };
            if sim.config.allow_flee && sim.rng.chance(prob) {
                sim.phase = BattlePhase::Ended(BattleOutcome::Fled);
                events.push(CombatEvent::FleeAttempt {
                    actor: caster_id,
                    succeeded: true,
                });
            }
        }

        // 9131: Remove attached skills by skill ID `p[0..=8]` from target
        // (`pal4_dump.exe` `0x00580380`: loops all 9 params calling `target->vtable[+0x110](ftol(p[i]))`).
        9131 => {
            let skill_ids: Vec<i32> = p.iter().map(|&v| v as i32).filter(|&id| id > 0).collect();
            for &tid in targets {
                if let Some(tgt) = sim.combatant_mut(tid) {
                    remove_statuses(tgt, events, |s| {
                        skill_ids.contains(&s.skill_id)
                            || (skill.mutex > 0 && s.mutex_id == skill.mutex)
                    });
                }
            }
        }

        // 0x5803c0 calls the target's attachment adapter with EF1/BIND1 and discards the handle.
        9132 => {
            for &target in targets {
                // Native 0x58972c keeps the same target across callbacks, even after a reserve enters.
                if sim.combatant(target).is_some()
                    || sim.defeated_monsters.iter().any(|actor| actor.id == target)
                {
                    events.push(CombatEvent::SkillTargetEffect { target, skill_id });
                }
            }
        }

        // 9133: Probabilistic random child skill (`pal4_dump.exe` `0x005803f0`).
        // Rolls `p[0]` probability, then picks uniformly among all non-zero IDs in `p[1..=8]`.
        9133 => {
            let prob = if p[0] > 0.0 { p[0] } else { 1.0 };
            let choices: Vec<i32> = p[1..=8]
                .iter()
                .map(|&v| v as i32)
                .filter(|&id| id > 0)
                .collect();
            if !choices.is_empty() && sim.rng.chance(prob) {
                let idx = (sim.rng.next_u32() as usize) % choices.len();
                execute_skill_chain(
                    sim,
                    caster_id,
                    choices[idx],
                    element_hint,
                    hit_extra,
                    targets,
                    events,
                    depth + 1,
                );
            }
        }

        // 9134: `毒龙胆` conditional dispel-or-kill (`p[0]` mutex group, `p[1]` if present, `p[2]` if absent).
        9134 => {
            let mutex_group = p[0] as i32;
            let on_present = p[1] as i32;
            let on_absent = p[2] as i32;
            for &tid in targets {
                let has_mutex = sim
                    .combatant(tid)
                    .is_some_and(|c| c.statuses.iter().any(|s| s.mutex_id == mutex_group));
                let next_skill = if has_mutex { on_present } else { on_absent };
                if next_skill > 0 {
                    execute_skill_chain(
                        sim,
                        caster_id,
                        next_skill,
                        element_hint,
                        hit_extra,
                        &[tid],
                        events,
                        depth + 1,
                    );
                }
            }
        }

        // 9135: Remove attached skills by skill ID `p[0..=8]` from caster
        // (`pal4_dump.exe` `0x00580560`: loops all 9 params calling `caster->vtable[+0x110](ftol(p[i]))`).
        9135 => {
            let skill_ids: Vec<i32> = p.iter().map(|&v| v as i32).filter(|&id| id > 0).collect();
            if !skill_ids.is_empty() {
                if let Some(c) = sim.combatant_mut(caster_id) {
                    remove_statuses(c, events, |s| skill_ids.contains(&s.skill_id));
                }
            }
        }

        // 9136: Attribute-equality branch (`pal4_dump.exe` `0x005805a0`):
        // compares `|target.attr[p[0]]| == |p[1]|` within `1e-4`; if equal runs `p[2]` (or resists
        // when `p[2] == 0`), else runs `p[3]`. Used for poison (`58..62`) and mortal (`77`) immunity.
        9136 => {
            let attr_id = p[0] as i32;
            let expected = p[1].abs();
            let on_equal = p[2] as i32;
            let on_not_equal = p[3] as i32;
            for &tid in targets {
                let Some(val) = sim
                    .combatant(tid)
                    .map(|tgt| read_combatant_attr(tgt, attr_id))
                else {
                    continue;
                };
                let is_equal = (val.abs() - expected).abs() < 1e-4;
                let child = if is_equal { on_equal } else { on_not_equal };
                if is_equal && on_equal == 0 && ((58..=68).contains(&attr_id) || attr_id == 77) {
                    events.push(CombatEvent::ImmunityTriggered { target: tid });
                }
                if child > 0 {
                    execute_skill_chain(
                        sim,
                        caster_id,
                        child,
                        element_hint,
                        hit_extra,
                        &[tid],
                        events,
                        depth + 1,
                    );
                }
            }
        }

        _ => {}
    }
}

fn check_transform_condition(
    caster: &Combatant,
    bout_count: u32,
    mode: i32,
    threshold: f32,
) -> bool {
    match mode {
        0 => {
            if caster.stats.max_hp <= 0 {
                false
            } else {
                (caster.hp.max(0) as f32) / (caster.stats.max_hp as f32) <= threshold
            }
        }
        1 => bout_count as i32 == threshold as i32,
        _ => {
            let period = (threshold as i32).max(1);
            (bout_count as i32) % period == 0
        }
    }
}

/// Directly executes a `9118` skill's HP/MP/Rage delta without re-attaching a timed status
/// (`pal4_dump.exe` `0x0057fbe0` + `0x005806f0` + `0x0057c190`).
/// Used both for instant `9118` skills and when a timed triggered status (`ESTT_ON_ATTACK`,
/// `ESTT_HITTED_BY_*`) fires its effect.
pub(super) fn apply_9118_direct(
    sim: &mut BattleSimulation,
    skill: &SkillDefinition,
    targets: &[CombatantId],
    events: &mut Vec<CombatEvent>,
) {
    let p = &skill.parameters;
    for &tid in targets {
        // 0x57fbee rejects Conceal before the roll; 0x57fc4d checks death after it.
        if !sim
            .combatant(tid)
            .is_some_and(|tgt| !tgt.fled && !tgt.has_status(StatusKind::Conceal))
            || sim.rng.next_probability_wide() > f64::from(p[0])
            || !sim.combatant(tid).is_some_and(Combatant::alive)
        {
            continue;
        }
        for start in [3, 6] {
            let stat_code = p[start] as i32;
            let amount = p[start + 1];
            let mode = p[start + 2] as i32;
            if stat_code == 0 || (amount == 0.0 && mode != 2) {
                continue;
            }
            if let Some(tgt) = sim.combatant_mut(tid) {
                if !tgt.alive() {
                    continue;
                }
                if stat_code == 2 {
                    let raw_delta = match mode {
                        1 => tgt.hp as f32 * amount,
                        2 => amount - tgt.hp as f32,
                        3 | 4 => tgt.effective_max_hp() as f32 * amount,
                        _ => amount,
                    };
                    let scaled = raw_delta * tgt.heal_hp_mult();
                    let delta = scaled.round() as i32;
                    if delta != 0 {
                        sim.apply_hp_change(tid, delta, None, events);
                    }
                } else if stat_code == 6 {
                    let raw_delta = match mode {
                        1 => tgt.mp as f32 * amount,
                        2 => amount - tgt.mp as f32,
                        3 | 4 => tgt.effective_max_mp() as f32 * amount,
                        _ => amount,
                    };
                    let scaled = raw_delta * tgt.heal_mp_mult();
                    let delta = scaled.round() as i32;
                    if delta != 0 {
                        let applied = tgt.apply_mp_delta(delta);
                        events.push(CombatEvent::MpChanged {
                            target: tid,
                            delta: applied,
                            new_mp: tgt.mp,
                        });
                    }
                } else if stat_code == 4 && tgt.alive() {
                    let delta = amount.round() as i32;
                    tgt.add_rage(delta);
                }
            }
        }
    }
}

/// Fires a triggered skill already attached as an active status (e.g. `17008` ThunderPoison on
/// `ESTT_ON_ATTACK`, or `7696`/`7697` on `ESTT_HITTED_BY_WATER`).
pub(super) fn execute_triggered_status_skill(
    sim: &mut BattleSimulation,
    caster_id: CombatantId,
    skill_id: i32,
    targets: &[CombatantId],
    events: &mut Vec<CombatEvent>,
) {
    let Some(skill) = sim.gameplay.skills.get(&skill_id).cloned() else {
        return;
    };
    if skill.function == 9118 {
        apply_9118_direct(sim, &skill, targets, events);
    } else {
        execute_skill_chain(sim, caster_id, skill_id, None, 0.0, targets, events, 1);
    }
}

fn attach_status(
    sim: &mut BattleSimulation,
    target_id: CombatantId,
    status: ActiveStatus,
    events: &mut Vec<CombatEvent>,
) {
    let skill_id = status.skill_id;
    let kind = status.kind;
    let dur = status.remaining_turns;
    if let Some(tgt) = sim.combatant_mut(target_id) {
        // `pal4_dump.exe` `0x52c5e8`: `Conceal` (`bodyState == 4`) blocks status attachment,
        // and `ImmunePoison` (`bi2`, status 17) blocks all 5 elemental poisons.
        if tgt.has_status(StatusKind::Conceal) {
            return;
        }
        if kind.is_poison() && tgt.has_status(StatusKind::ImmunePoison) {
            return;
        }
        remove_statuses(tgt, events, |s| {
            if status.mutex_id > 0 {
                s.mutex_id == status.mutex_id
            } else {
                s.skill_id == skill_id
            }
        });
        tgt.statuses.push(status);
        events.push(CombatEvent::StatusApplied {
            target: target_id,
            skill_id,
            kind,
            duration: dur,
        });
    }
}

pub(super) fn remove_statuses(
    target: &mut Combatant,
    events: &mut Vec<CombatEvent>,
    mut remove: impl FnMut(&ActiveStatus) -> bool,
) {
    let mut rebuild_resources = false;
    target.statuses.retain(|status| {
        if !remove(status) {
            return true;
        }
        events.push(status_expired(target.id, status));
        rebuild_resources |= status.modifies_resource_limits();
        false
    });
    if rebuild_resources {
        target.clamp_rebuilt_resources();
    }
}

pub(super) fn status_expired(target: CombatantId, status: &ActiveStatus) -> CombatEvent {
    CombatEvent::StatusExpired {
        target,
        skill_id: status.skill_id,
        kind: status.kind,
    }
}

/// Reads a combatant attribute by the 78-entry `0x008f7958` (`0x005806d0`) table used by
/// `Skill.FUNCTION` `9001` (`EAST_A..CA_PAY_FOR_SPARE`, codes `39..=47`) and `9136`
/// (poison/status/mortal immunities, codes `58..=68` and `77`).
fn read_combatant_attr(target: &Combatant, attr_id: i32) -> f32 {
    match attr_id {
        47 => target.effective_pay_for_spare() as f32,
        39..=46 => {
            let key = format!("EAST_{attr_id}");
            target
                .statuses
                .iter()
                .rev()
                .find_map(|s| s.stat_deltas.get(&key).copied())
                .unwrap_or(0.0)
        }
        58 => immunity_for_status(target, StatusKind::WaterPoison),
        59 => immunity_for_status(target, StatusKind::FirePoison),
        60 => immunity_for_status(target, StatusKind::ThunderPoison),
        61 => immunity_for_status(target, StatusKind::AirPoison),
        62 => immunity_for_status(target, StatusKind::EarthPoison),
        63 => immunity_for_status(target, StatusKind::Bound),
        64 => immunity_for_status(target, StatusKind::Seal),
        65 => immunity_for_status(target, StatusKind::Forbidden),
        66 => immunity_for_status(target, StatusKind::Sleep),
        67 => immunity_for_status(target, StatusKind::Mad),
        68 => immunity_for_status(target, StatusKind::Disorder),
        77 => {
            let bonus: f32 = target
                .statuses
                .iter()
                .filter_map(|s| s.stat_deltas.get("IMMUNE_STATUS_77"))
                .sum();
            (target.stats.immunities.mortal + bonus).clamp(0.0, 1.0)
        }
        _ => 0.0,
    }
}

/// Sets a combatant's attribute from the `pal4_dump.exe` `0x008f7958` (`0x005806d0`) table
/// via `attr->vtable[+8](target, value)` (`0x0057c110` -> `0x005ecf70`).
/// Used by skill functions `9128` (`value = 1.0`) and `9129` (`value = 0.0`).
fn set_combatant_attr(target: &mut Combatant, attr_id: i32, value: f32) {
    match attr_id {
        17 => target.stats.additional_critical = value,
        18 => target.stats.fend_off = value,
        19 => target.stats.additional_hitting = value,
        20 => target.stats.extract[0] = value,
        22 => target.stats.react[0] = value,
        28..=32 => target.stats.extract[(attr_id - 27) as usize] = value,
        33..=37 => target.stats.react[(attr_id - 32) as usize] = value,
        39..=47 => {
            if attr_id == 47 {
                target.stats.pay_for_spare = value;
            }
            let key = format!("EAST_{attr_id}");
            for status in &mut target.statuses {
                if status.stat_deltas.contains_key(&key) {
                    status.stat_deltas.insert(key.clone(), value);
                }
            }
            if value != 0.0
                && !target
                    .statuses
                    .iter()
                    .any(|s| s.stat_deltas.contains_key(&key))
            {
                let mut stat_deltas = BTreeMap::new();
                stat_deltas.insert(key, value);
                target.statuses.push(ActiveStatus {
                    skill_id: 0,
                    status_id: 0,
                    mutex_id: 0,
                    kind: StatusKind::StatMod,
                    remaining_turns: -1,
                    stat_deltas,
                    ..Default::default()
                });
            }
        }
        48 => target.stats.phys_atk_mult = value.max(0.0),
        49 => target.stats.magic_atk_mult = value.max(0.0),
        58 => target.stats.immunities.water = value,
        59 => target.stats.immunities.fire = value,
        60 => target.stats.immunities.thunder = value,
        61 => target.stats.immunities.air = value,
        62 => target.stats.immunities.earth = value,
        63 => target.stats.immunities.bondage = value,
        64 => target.stats.immunities.seal = value,
        65 => target.stats.immunities.forbidden = value,
        66 => target.stats.immunities.sleep = value,
        67 => target.stats.immunities.mad = value,
        68 => target.stats.immunities.disorder = value,
        77 => target.stats.immunities.mortal = value,
        _ => {}
    }
}

fn apply_stat_param(
    target: &Combatant,
    stat_code: i32,
    amount: f32,
    mode: i32,
    stat_deltas: &mut BTreeMap<String, f32>,
    phys_atk_mult: &mut f32,
    magic_atk_mult: &mut f32,
) {
    // Original `pal4_dump.exe` `0x005806f0` 5-way mode switch (`0x005807e0`):
    // Native mode 1 reads the effective block (+0x154), mode 3 the source block (+4).
    // The modifier snapshot below does not distinguish those two baselines.
    let proportional = mode == 1 || mode == 3 || mode == 4;
    let (key, base) = match stat_code {
        // Authoritative 77-code table from `pal4_dump.exe` `0x008f7958` (`0x005806d0`):
        1 => ("CA_MAX_HP", target.stats.max_hp as f32),
        4 => ("CA_ADDITIONAL_RAGE", target.stats.additional_rage as f32),
        5 => ("CA_MAX_MP", target.stats.max_mp as f32),
        7 => ("CA_PHYSICAL", target.stats.physical as f32),
        8 => ("CA_TOUGHNESS", target.stats.toughness as f32),
        9 => ("CA_SPEED", target.stats.speed as f32),
        10 => ("CA_LUCKY", target.stats.lucky as f32),
        11 => ("CA_WILL", target.stats.will as f32),
        12 => ("EFE_WATER", target.stats.efe[0] as f32),
        13 => ("EFE_FIRE", target.stats.efe[1] as f32),
        14 => ("EFE_THUNDER", target.stats.efe[2] as f32),
        15 => ("EFE_AIR", target.stats.efe[3] as f32),
        16 => ("EFE_EARTH", target.stats.efe[4] as f32),
        17 => ("CA_ADDITIONAL_CRITICAL", target.stats.additional_critical),
        18 => ("CA_FEND_OFF", target.stats.fend_off),
        19 => ("CA_ADDITIONAL_HITTING", target.stats.additional_hitting),
        20 => ("CA_ATTACK_PHYSICAL_EXTRACT", target.stats.extract[0]),
        21 => (
            "CA_ATTACK_PHYSICAL_ADDITIONAL",
            target.stats.add_phys as f32,
        ),
        22 => ("CA_ATTACK_PHYSICAL_REACT", target.stats.react[0]),
        23 => (
            "CA_ATTACK_WATER_ADDITIONAL",
            target.stats.add_elem[0] as f32,
        ),
        24 => ("CA_ATTACK_FIRE_ADDITIONAL", target.stats.add_elem[1] as f32),
        25 => (
            "CA_ATTACK_THUNDER_ADDITIONAL",
            target.stats.add_elem[2] as f32,
        ),
        26 => ("CA_ATTACK_AIR_ADDITIONAL", target.stats.add_elem[3] as f32),
        27 => (
            "CA_ATTACK_EARTH_ADDITIONAL",
            target.stats.add_elem[4] as f32,
        ),
        28 => ("CA_ATTACK_WATER_EXTRACT", target.stats.extract[1]),
        29 => ("CA_ATTACK_FIRE_EXTRACT", target.stats.extract[2]),
        30 => ("CA_ATTACK_THUNDER_EXTRACT", target.stats.extract[3]),
        31 => ("CA_ATTACK_AIR_EXTRACT", target.stats.extract[4]),
        32 => ("CA_ATTACK_EARTH_EXTRACT", target.stats.extract[5]),
        33 => ("CA_ATTACK_WATER_REACT", target.stats.react[1]),
        34 => ("CA_ATTACK_FIRE_REACT", target.stats.react[2]),
        35 => ("CA_ATTACK_THUNDER_REACT", target.stats.react[3]),
        36 => ("CA_ATTACK_AIR_REACT", target.stats.react[4]),
        37 => ("CA_ATTACK_EARTH_REACT", target.stats.react[5]),
        // `39..=47`: Actor status tracks (`EAST_A..EAST_H`, `CA_PAY_FOR_SPARE`).
        39..=47 => {
            stat_deltas.insert(format!("EAST_{stat_code}"), amount);
            return;
        }
        // `7069` 武魂: physical damage +30% (`stat_code = 48`).
        48 => {
            *phys_atk_mult *= 1.0 + amount;
            return;
        }
        // `7068` 灵梦: magic damage +30% (`stat_code = 49`).
        49 => {
            *magic_atk_mult *= 1.0 + amount;
            return;
        }
        // Race-specific damage multipliers (`50..=56` -> `Race` 0..=6; `53` = `7026` 镇魂 vs Ghost).
        50..=56 => {
            let race = stat_code - 50;
            *stat_deltas
                .entry(format!("RACE_ATK_MULT_{race}"))
                .or_insert(0.0) += amount;
            return;
        }
        // `57`: `AI_TYPE` (e.g. `7430` sets boss phase AI to type 2 for 5 turns).
        57 => ("AI_TYPE", target.ai_type as f32),
        // Status immunities (`58..=62` five-element poisons, `63..=68` 定/封/禁/眠/狂/乱免).
        58..=68 => {
            *stat_deltas
                .entry(format!("IMMUNE_STATUS_{stat_code}"))
                .or_insert(0.0) += amount;
            return;
        }
        _ => return,
    };
    let delta = if proportional {
        base * amount
    } else if mode == 2 {
        // `mode == 2` sets the attribute to `amount` (delta from base).
        amount - base
    } else {
        amount
    };
    *stat_deltas.entry(key.to_string()).or_insert(0.0) += delta;
}

fn phase_one_stat_op(code: i32, amount: f32, mode: i32) -> Option<StatOp> {
    let key = match code {
        1 => "CA_MAX_HP",
        5 => "CA_MAX_MP",
        7 => "CA_PHYSICAL",
        8 => "CA_TOUGHNESS",
        9 => "CA_SPEED",
        10 => "CA_LUCKY",
        11 => "CA_WILL",
        17 => "CA_ADDITIONAL_CRITICAL",
        18 => "CA_FEND_OFF",
        19 => "CA_ADDITIONAL_HITTING",
        20 => "CA_ATTACK_PHYSICAL_EXTRACT",
        21 => ADDITIONAL_ATTACK_KEYS[0],
        22 => REFLECT_KEYS[0],
        23..=27 => ADDITIONAL_ATTACK_KEYS[(code - 22) as usize],
        28 => "CA_ATTACK_WATER_EXTRACT",
        29 => "CA_ATTACK_FIRE_EXTRACT",
        30 => "CA_ATTACK_THUNDER_EXTRACT",
        31 => "CA_ATTACK_AIR_EXTRACT",
        32 => "CA_ATTACK_EARTH_EXTRACT",
        33..=37 => REFLECT_KEYS[(code - 32) as usize],
        47 if mode == 2 => PAY_FOR_SPARE_KEY,
        _ => return None,
    };
    let mode = match mode {
        0 => StatOpMode::Add,
        1 => StatOpMode::EffectiveRatio,
        2 => StatOpMode::Set,
        3 if matches!(code, 1 | 5) => StatOpMode::SourceRatio,
        _ => return None,
    };
    Some(StatOp { key, amount, mode })
}

/// Exact horizontal formation neighbor table from `pal4_dump.exe` `0x0052c950`
/// (`cbActor::vtable[+0x15c]`, jump table `0x52cbfc`): front row `0-1-2`, back row `3-4-5`.
fn adjacent_formation_slots(slot: usize) -> &'static [usize] {
    match slot {
        0 => &[1],
        1 => &[0, 2],
        2 => &[1],
        3 => &[4],
        4 => &[3, 5],
        5 => &[4],
        _ => &[],
    }
}

fn splash_neighbor_ids(sim: &BattleSimulation, target: CombatantId) -> Vec<CombatantId> {
    let Some(source) = sim.combatant(target) else {
        return Vec::new();
    };
    // Both splash callbacks read the actor's position after damage. Ordinary
    // monsters are removed even without a reserve; only their snapshot remains.
    if !sim.is_on_field(source) {
        return Vec::new();
    }
    let adj = adjacent_formation_slots(source.slot);
    sim.combatants
        .iter()
        .filter(|c| c.side == source.side && c.is_targetable() && adj.contains(&c.slot))
        .map(|c| c.id)
        .collect()
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use super::*;
    use crate::openpal4::combat::catalog::CombatCatalog;
    use crate::openpal4::combat::state::{BattleConfig, CombatantStats};
    use crate::openpal4::gameplay::{GameplayCatalog, SkillDefinition};

    fn make_unit(id: CombatantId, side: CombatSide, hp: i32) -> Combatant {
        Combatant {
            id,
            side,
            slot: id as usize,
            role_slot: (side == CombatSide::Player).then_some(id as usize),
            monster_id: (side == CombatSide::Enemy).then_some(2500),
            name: format!("U{id}"),
            model: String::new(),
            is_boss: false,
            ai_type: 0,
            stats: CombatantStats {
                level: 10,
                max_hp: hp,
                max_mp: 100,
                physical: 50,
                toughness: 10,
                speed: 80,
                lucky: 10,
                will: 50,
                ..Default::default()
            },
            hp,
            mp: 100,
            rage: 50,
            atb_progress: 0.5,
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
            atk_added_rage: 3,
            stealable_item_id: 3001,
            stealable_item_count: 1,
            stealable_money: 200,
            acted_count: 0,
            took_damage: false,
        }
    }

    #[test]
    fn recovery_skips_conceal_before_sampling_and_uses_authored_chance() {
        use crate::openpal4::combat::rng::CombatRng;

        let mut unit = make_unit(1, CombatSide::Player, 100);
        unit.hp = 50;
        unit.statuses.push(ActiveStatus {
            kind: StatusKind::Conceal,
            ..Default::default()
        });
        let mut skill = SkillDefinition {
            kind: 0,
            trigger: ESTT_USE,
            duration: 0,
            function: 9118,
            parameters: [1.0, 0.0, 0.0, 2.0, 10.0, 0.0, 0.0, 0.0, 0.0],
            attached: 0,
            mutex: 0,
            status: 0,
        };
        let seed = 42;
        let mut expected = CombatRng::new(seed);
        let mut sim = BattleSimulation::from_combatants(
            Rc::new(GameplayCatalog::default()),
            Rc::new(CombatCatalog::default()),
            vec![unit],
            BattleConfig {
                rng_seed: seed,
                ..Default::default()
            },
        );
        let mut events = Vec::new();
        apply_9118_direct(&mut sim, &skill, &[1], &mut events);
        assert!(events.is_empty());
        assert_eq!(sim.rng.next_u32(), expected.next_u32());

        sim.combatant_mut(1).unwrap().statuses.clear();
        skill.parameters[0] = 0.0;
        apply_9118_direct(&mut sim, &skill, &[1], &mut events);
        assert!(events.is_empty());
        assert_eq!(sim.combatant(1).unwrap().hp, 50);
        expected.next_u32();
        assert_eq!(sim.rng.next_u32(), expected.next_u32());
    }

    #[test]
    fn status_replacement_emits_exact_removals_before_accepted_adds() {
        let mut unit = make_unit(1, CombatSide::Player, 100);
        unit.statuses.push(ActiveStatus {
            skill_id: 30,
            mutex_id: 7,
            kind: StatusKind::Sleep,
            remaining_turns: 2,
            ..Default::default()
        });
        unit.statuses.push(ActiveStatus {
            skill_id: 31,
            kind: StatusKind::Sleep,
            remaining_turns: 2,
            ..Default::default()
        });
        let mut sim = BattleSimulation::from_combatants(
            Rc::new(GameplayCatalog::default()),
            Rc::new(CombatCatalog::default()),
            vec![unit],
            BattleConfig::default(),
        );
        let replacement = ActiveStatus {
            skill_id: 32,
            mutex_id: 7,
            kind: StatusKind::Sleep,
            remaining_turns: 3,
            ..Default::default()
        };
        let mut events = Vec::new();
        attach_status(&mut sim, 1, replacement.clone(), &mut events);
        attach_status(&mut sim, 1, replacement.clone(), &mut events);
        let statuses = &mut sim.combatant_mut(1).unwrap().statuses;
        assert!(statuses.iter().any(|status| status.skill_id == 31));
        statuses.push(ActiveStatus {
            kind: StatusKind::Conceal,
            remaining_turns: 2,
            ..Default::default()
        });
        attach_status(&mut sim, 1, replacement, &mut events);
        assert!(matches!(
            events.as_slice(),
            [
                CombatEvent::StatusExpired { skill_id: 30, .. },
                CombatEvent::StatusApplied { skill_id: 32, .. },
                CombatEvent::StatusExpired { skill_id: 32, .. },
                CombatEvent::StatusApplied { skill_id: 32, .. },
            ]
        ));
    }

    #[test]
    fn skill_9107_9108_steal_item_and_money() {
        let mut gp = GameplayCatalog::default();
        gp.skills.insert(
            7407,
            SkillDefinition {
                kind: 1,
                trigger: 2,
                duration: 0,
                function: 9107,
                parameters: [1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
                attached: 17044,
                mutex: 0,
                status: 0,
            },
        );
        gp.skills.insert(
            17044,
            SkillDefinition {
                kind: 1,
                trigger: 2,
                duration: 0,
                function: 9108,
                parameters: [1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
                attached: 0,
                mutex: 0,
                status: 0,
            },
        );

        let mut sim = BattleSimulation::from_combatants(
            Rc::new(gp),
            Rc::new(CombatCatalog::default()),
            vec![
                make_unit(0, CombatSide::Player, 200),
                make_unit(1, CombatSide::Enemy, 200),
            ],
            BattleConfig::default(),
        );
        let mut events = Vec::new();
        execute_skill_chain(&mut sim, 0, 7407, None, 0.0, &[1], &mut events, 0);
        assert_eq!(sim.stolen_items, vec![(3001, 1)]);
        assert_eq!(sim.stolen_money, 200);
    }

    #[test]
    fn skill_9134_dulongdan_cures_poison_or_kills_if_unpoisoned() {
        let mut gp = GameplayCatalog::default();
        gp.skills.insert(
            7242,
            SkillDefinition {
                kind: 1,
                trigger: 2,
                duration: 0,
                function: 9134,
                parameters: [39.0, 17046.0, 17047.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
                attached: 0,
                mutex: 0,
                status: 0,
            },
        );
        gp.skills.insert(
            17046,
            SkillDefinition {
                kind: 0,
                trigger: 2,
                duration: 0,
                function: 9124,
                parameters: [39.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
                attached: 0,
                mutex: 0,
                status: 0,
            },
        );
        gp.skills.insert(
            17047,
            SkillDefinition {
                kind: 0,
                trigger: 2,
                duration: 0,
                function: 9127,
                parameters: [1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
                attached: 0,
                mutex: 0,
                status: 0,
            },
        );

        let mut p = make_unit(0, CombatSide::Player, 200);
        p.statuses.push(ActiveStatus {
            mutex_id: 39,
            kind: StatusKind::WaterPoison,
            remaining_turns: 3,
            ..Default::default()
        });
        let mut sim = BattleSimulation::from_combatants(
            Rc::new(gp),
            Rc::new(CombatCatalog::default()),
            vec![p, make_unit(1, CombatSide::Enemy, 200)],
            BattleConfig::default(),
        );
        let mut events = Vec::new();
        // First use: poisoned -> cures poison, stays alive.
        execute_skill_chain(&mut sim, 0, 7242, None, 0.0, &[0], &mut events, 0);
        assert!(sim.combatant(0).unwrap().alive());
        assert!(sim.combatant(0).unwrap().statuses.is_empty());

        // Second use: unpoisoned -> instant death!
        execute_skill_chain(&mut sim, 0, 7242, None, 0.0, &[0], &mut events, 0);
        assert!(!sim.combatant(0).unwrap().alive());
    }

    #[test]
    fn status_id_mapping_and_special_decorators_15_16_17_match_pal4() {
        assert_eq!(status_kind_from_id(5), StatusKind::Disorder);
        assert_eq!(status_kind_from_id(6), StatusKind::Mad);
        assert_eq!(status_kind_from_id(12), StatusKind::ReflectMagic);
        assert_eq!(status_kind_from_id(13), StatusKind::ImmunePhysical);
        assert_eq!(status_kind_from_id(14), StatusKind::ImmuneMagic);
        assert_eq!(status_kind_from_id(15), StatusKind::Conceal);
        assert_eq!(status_kind_from_id(16), StatusKind::MagicAbsorb);
        assert_eq!(status_kind_from_id(17), StatusKind::ImmunePoison);

        let mut gp = GameplayCatalog::default();
        // 9116 magic nuke
        gp.skills.insert(
            5001,
            SkillDefinition {
                kind: 0,
                trigger: 2,
                duration: 0,
                function: 9116,
                parameters: [1.0, 0.0, 0.0, 50.0, 1.0, 0.0, 0.0, 0.0, 0.0],
                attached: 0,
                mutex: 0,
                status: 0,
            },
        );
        // 9105 water poison
        gp.skills.insert(
            5002,
            SkillDefinition {
                kind: 0,
                trigger: 2,
                duration: 3,
                function: 9105,
                parameters: [1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
                attached: 0,
                mutex: 39,
                status: 7,
            },
        );

        let mut target = make_unit(1, CombatSide::Enemy, 200);
        target.hp = 100;
        target.statuses.push(ActiveStatus {
            status_id: 16,
            kind: StatusKind::MagicAbsorb,
            remaining_turns: 3,
            ..Default::default()
        });
        target.statuses.push(ActiveStatus {
            status_id: 17,
            kind: StatusKind::ImmunePoison,
            remaining_turns: 3,
            ..Default::default()
        });
        let mut concealed = make_unit(2, CombatSide::Enemy, 200);
        concealed.statuses.push(ActiveStatus {
            status_id: 15,
            kind: StatusKind::Conceal,
            remaining_turns: 3,
            ..Default::default()
        });
        assert!(!concealed.is_targetable());

        let mut sim = BattleSimulation::from_combatants(
            Rc::new(gp),
            Rc::new(CombatCatalog::default()),
            vec![make_unit(0, CombatSide::Player, 200), target, concealed],
            BattleConfig::default(),
        );
        let mut events = Vec::new();
        // Spec5 (MagicAbsorb): 9116 heals instead of damaging.
        execute_skill_chain(&mut sim, 0, 5001, Some(1), 1.0, &[1], &mut events, 0);
        assert!(sim.combatant(1).unwrap().hp > 100);
        // Spec6 (ImmunePoison): 9105 poison is blocked.
        execute_skill_chain(&mut sim, 0, 5002, None, 0.0, &[1], &mut events, 0);
        assert!(
            !sim.combatant(1)
                .unwrap()
                .has_status(StatusKind::WaterPoison)
        );
    }

    #[test]
    fn zhuling_9100_stat_codes_mode1_proportional_and_instant_rage_match_binary() {
        let mut gp = GameplayCatalog::default();
        let mut add_9100 = |id: i32, code: f32, amount: f32, mode: f32, status: i32| {
            gp.skills.insert(
                id,
                SkillDefinition {
                    kind: 0,
                    trigger: ESTT_EVER_LASTING,
                    duration: -1,
                    function: 9100,
                    parameters: [1.0, 0.0, 0.0, code, amount, mode, 0.0, 0.0, 0.0],
                    attached: 0,
                    mutex: 0,
                    status,
                },
            );
        };
        // 7050 武降: mode=1 proportional -50% base physical (`0x5806f0`).
        add_9100(7050, 7.0, -0.5, 1.0, 24);
        // 17141 集气: instant +10 rage (`code=3`).
        add_9100(17141, 3.0, 10.0, 0.0, 0);
        // 7026 镇魂 (+50% vs Ghost race=3), 7069 武魂 (+30% phys), 7068 灵梦 (+30% magic),
        // 7031 会心 (+20% crit), 7029 格挡 (+20% block), 7030 必中 (+20% hit),
        // 7032 荆棘 (set 30% phys reflect), 7064 炙炎 (+50 fire add),
        // 7066 烛龙之护 (+20% water absorb), 7033 定免 (Bound immunity).
        add_9100(7026, 53.0, 0.5, 0.0, 0);
        add_9100(7069, 48.0, 0.3, 0.0, 0);
        add_9100(7068, 49.0, 0.3, 0.0, 0);
        add_9100(7031, 17.0, 0.2, 0.0, 0);
        add_9100(7029, 18.0, 0.2, 0.0, 0);
        add_9100(7030, 19.0, 0.2, 0.0, 0);
        add_9100(7032, 22.0, 0.3, 2.0, 0);
        add_9100(7064, 24.0, 50.0, 0.0, 0);
        add_9100(7066, 28.0, 0.2, 0.0, 0);
        add_9100(7033, 63.0, 1.0, 2.0, 0);

        let mut p0 = make_unit(0, CombatSide::Player, 300);
        p0.stats.physical = 100;
        p0.rage = 20;
        let mut e0 = make_unit(1, CombatSide::Enemy, 300);
        e0.stats.race = 3; // Ghost

        let mut sim = BattleSimulation::from_combatants(
            Rc::new(gp),
            Rc::new(CombatCatalog::default()),
            vec![p0, e0],
            BattleConfig::default(),
        );
        let mut events = Vec::new();
        for sid in [7026, 7069, 7068, 7031, 7029, 7030, 7032, 7064, 7066, 7033] {
            execute_skill_chain(&mut sim, 0, sid, None, 0.0, &[0], &mut events, 0);
        }
        // Instant rage (+10) must not attach a dummy status.
        let status_count_before = sim.combatant(0).unwrap().statuses.len();
        execute_skill_chain(&mut sim, 0, 17141, None, 0.0, &[0], &mut events, 0);
        let u0 = sim.combatant(0).unwrap();
        assert_eq!(u0.rage, 30);
        assert_eq!(u0.statuses.len(), status_count_before);
        assert!((u0.phys_atk_mult() - 1.3).abs() < 1e-4);
        assert!((u0.magic_atk_mult() - 1.3).abs() < 1e-4);
        assert!((u0.race_atk_mult_against(3) - 1.5).abs() < 1e-4);
        assert!((u0.race_atk_mult_against(0) - 1.0).abs() < 1e-4);
        assert!((u0.effective_additional_critical() - 0.2).abs() < 1e-4);
        assert!((u0.effective_fend_off() - 0.2).abs() < 1e-4);
        assert!((u0.effective_additional_hitting() - 0.2).abs() < 1e-4);
        assert!((u0.effective_react()[0] - 0.3).abs() < 1e-4);
        assert_eq!(u0.effective_add_elem()[1], 50);
        assert!((u0.effective_extract()[1] - 0.2).abs() < 1e-4);
        assert!((immunity_for_status(u0, StatusKind::Bound) - 1.0).abs() < 1e-4);

        // Proportional mode=1 debuff (-50% of 100 physical -> 50).
        execute_skill_chain(&mut sim, 1, 7050, None, 0.0, &[0], &mut events, 0);
        assert_eq!(sim.combatant(0).unwrap().effective_physical(), 50);
    }

    #[test]
    fn skill_9110_9111_9114_9123_match_binary_semantics() {
        use crate::openpal4::combat::state::CombatCommand;

        let mut gp = GameplayCatalog::default();
        // 9110 (`连击` 17103): queues 1 follow-up basic attack.
        gp.skills.insert(
            17103,
            SkillDefinition {
                kind: 0,
                function: 9110,
                trigger: ESTT_HIT_TARGET_FOR_SELF,
                duration: 0,
                parameters: [1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
                attached: 0,
                mutex: 0,
                status: 0,
            },
        );
        // 9111 (`7538`): +50 Thunder add (code 25) to all alive allies for 3 turns.
        gp.skills.insert(
            7538,
            SkillDefinition {
                kind: 0,
                function: 9111,
                trigger: 0,
                duration: 3,
                parameters: [1.0, 0.0, 0.0, 25.0, 50.0, 0.0, 0.0, 0.0, 0.0],
                attached: 0,
                mutex: 0,
                status: 0,
            },
        );
        // 9114 (`猎兽` 7400): +50% damage vs Beast (code 56 -> race 6) only.
        gp.skills.insert(
            7400,
            SkillDefinition {
                kind: 0,
                function: 9114,
                trigger: 0,
                duration: 0,
                parameters: [56.0, 0.5, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
                attached: 0,
                mutex: 0,
                status: 0,
            },
        );
        // 9123 (`灵猴探宝` 17048): transfers 30 gold, must NOT deal HP damage.
        gp.skills.insert(
            17048,
            SkillDefinition {
                kind: 0,
                function: 9123,
                trigger: 0,
                duration: 0,
                parameters: [30.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
                attached: 0,
                mutex: 0,
                status: 0,
            },
        );

        let mut p0 = make_unit(0, CombatSide::Player, 300);
        p0.equip_skills.push(17103);
        let p1 = make_unit(1, CombatSide::Player, 300);
        let mut e0 = make_unit(2, CombatSide::Enemy, 500);
        e0.stats.race = 6; // Beast

        let mut sim = BattleSimulation::from_combatants(
            Rc::new(gp),
            Rc::new(CombatCatalog::default()),
            vec![p0, p1, e0],
            BattleConfig::default(),
        );
        let mut events = Vec::new();

        // 9114: Beast-only +50%, Human stays 1.0x.
        execute_skill_chain(&mut sim, 0, 7400, None, 0.0, &[0], &mut events, 0);
        let u0 = sim.combatant(0).unwrap();
        assert!((u0.race_atk_mult_against(6) - 1.5).abs() < 1e-4);
        assert!((u0.race_atk_mult_against(0) - 1.0).abs() < 1e-4);
        assert!((u0.phys_atk_mult() - 1.0).abs() < 1e-4);

        // 9111: buffs BOTH alive player allies' Thunder add (+50) and does NOT buff enemy.
        execute_skill_chain(&mut sim, 0, 7538, None, 0.0, &[0], &mut events, 0);
        assert_eq!(sim.combatant(0).unwrap().effective_add_elem()[2], 50);
        assert_eq!(sim.combatant(1).unwrap().effective_add_elem()[2], 50);
        assert_eq!(sim.combatant(2).unwrap().effective_add_elem()[2], 0);

        // 9123: enemy casts 17048 on player -> deducts 30 gold, leaves HP intact.
        let hp_before = sim.combatant(0).unwrap().hp;
        execute_skill_chain(&mut sim, 2, 17048, None, 0.0, &[0], &mut events, 0);
        assert_eq!(sim.combatant(0).unwrap().hp, hp_before);
        assert_eq!(sim.stolen_money, -30);

        // 9110: basic attack with `连击` triggers a follow-up AttackPerformed (2 total hits).
        sim.combatant_mut(0).unwrap().atb_progress = 1.0;
        let _ = sim.tick(0.01);
        let cmd_events = sim
            .submit_command(0, CombatCommand::Attack { target: 2 })
            .unwrap();
        let hits = cmd_events
            .iter()
            .filter(|e| matches!(e, CombatEvent::AttackPerformed { attacker: 0, .. }))
            .count();
        assert_eq!(hits, 2);
        assert_eq!(sim.combatant(0).unwrap().pending_extra_attacks, 0);
    }

    #[test]
    fn skill_9100_remaining_attr_codes_match_0x8f7958_table() {
        let mut gp = GameplayCatalog::default();
        let mut add = |id: i32, code: f32, amount: f32, mode: f32| {
            gp.skills.insert(
                id,
                SkillDefinition {
                    kind: 0,
                    function: 9100,
                    trigger: 0,
                    duration: 5,
                    parameters: [1.0, 0.0, 0.0, code, amount, mode, 0.0, 0.0, 0.0],
                    attached: 0,
                    mutex: 0,
                    status: 0,
                },
            );
        };
        // 7027 CA_MAX_HP +20%, 7028 CA_MAX_MP +20%, 7659 EFE_FIRE +20,
        // 7720 EFE_EARTH +99, 7550 CA_ATTACK_PHYSICAL_EXTRACT -1.0,
        // 7430 AI_TYPE set to 2, 7231 EAST_E=0 revive.
        add(7027, 1.0, 0.2, 3.0);
        add(7028, 5.0, 0.2, 3.0);
        add(7659, 13.0, 20.0, 0.0);
        add(7720, 16.0, 99.0, 0.0);
        add(7550, 20.0, -1.0, 0.0);
        add(7430, 57.0, 2.0, 2.0);
        add(7231, 43.0, 0.0, 2.0);

        let mut p0 = make_unit(0, CombatSide::Player, 500);
        p0.stats.max_hp = 500;
        p0.stats.max_mp = 200;
        p0.stats.physical = 100;
        let mut p1 = make_unit(1, CombatSide::Player, 0); // dead ally
        p1.stats.max_hp = 300;
        let mut e0 = make_unit(2, CombatSide::Enemy, 500);
        e0.ai_type = 0;

        let mut sim = BattleSimulation::from_combatants(
            Rc::new(gp),
            Rc::new(CombatCatalog::default()),
            vec![p0, p1, e0],
            BattleConfig::default(),
        );
        let mut events = Vec::new();
        for sid in [7027, 7028, 7659, 7720, 7550] {
            execute_skill_chain(&mut sim, 0, sid, None, 0.0, &[0], &mut events, 0);
        }
        let u0 = sim.combatant(0).unwrap();
        assert_eq!(u0.effective_max_hp(), 600);
        assert_eq!(u0.effective_max_mp(), 240);
        // code 1 must NOT mutate CA_PHYSICAL
        assert_eq!(u0.effective_physical(), 100);
        assert_eq!(u0.effective_efe()[1], 20);
        assert_eq!(u0.effective_efe()[4], 99);
        assert!((u0.effective_extract()[0] - (-1.0)).abs() < 1e-4);

        // 7430 switches enemy AI_TYPE to 2.
        execute_skill_chain(&mut sim, 2, 7430, None, 0.0, &[2], &mut events, 0);
        assert_eq!(sim.combatant(2).unwrap().effective_ai_type(), 2);

        // 7231 (`还魂香`, EAST_E=0) revives dead ally p1.
        execute_skill_chain(&mut sim, 0, 7231, None, 0.0, &[1], &mut events, 0);
        assert!(sim.combatant(1).unwrap().alive());
        assert_eq!(sim.combatant(1).unwrap().hp, 1);
    }

    #[test]
    fn phase_one_integer_modifiers_rebuild_in_order_without_refilling_resources() {
        let mut gp = GameplayCatalog::default();
        for (id, duration, mutex, params) in [
            (7027, -1, 0, [1.0, 0.2, 3.0, 0.0, 0.0, 0.0]),
            (7028, -1, 0, [5.0, 0.2, 3.0, 0.0, 0.0, 0.0]),
            (7300, 5, 1, [7.0, 100.0, 0.0, 0.0, 0.0, 0.0]),
            (7434, 3, 8, [7.0, -0.1, 1.0, 0.0, 0.0, 0.0]),
            (1, 5, 0, [7.0, 0.1, 1.0, 7.0, -0.2, 1.0]),
        ] {
            let mut parameters = [0.0; 9];
            parameters[0] = 1.0;
            parameters[3..].copy_from_slice(&params);
            gp.skills.insert(
                id,
                SkillDefinition {
                    kind: 1,
                    function: 9100,
                    trigger: ESTT_EVER_LASTING,
                    duration,
                    parameters,
                    attached: 0,
                    mutex,
                    status: 0,
                },
            );
        }
        let mut player = make_unit(0, CombatSide::Player, 451);
        player.stats.physical = 113;
        player.stats.max_hp = 533;
        player.stats.max_mp = 127;
        player.stats.source_maxima = Some([503, 107]);
        player.mp = 97;
        player.rage = 71;
        let mut sim = BattleSimulation::from_combatants(
            Rc::new(gp),
            Rc::new(CombatCatalog::default()),
            vec![player, make_unit(1, CombatSide::Enemy, 500)],
            BattleConfig::default(),
        );
        let mut events = Vec::new();
        for id in [7027, 7028, 7300, 7434] {
            execute_skill_chain(&mut sim, 0, id, None, 0.0, &[0], &mut events, 0);
        }
        let player = sim.combatant(0).unwrap();
        assert_eq!(player.effective_physical(), 191);
        assert_eq!(
            (player.effective_max_hp(), player.effective_max_mp()),
            (633, 148)
        );
        assert_eq!((player.hp, player.mp, player.rage), (451, 97, 71));

        let player = sim.combatant_mut(0).unwrap();
        player
            .statuses
            .iter_mut()
            .find(|s| s.skill_id == 7434)
            .unwrap()
            .remaining_turns = 1;
        player.atb_progress = 1.0;
        sim.tick(0.01);
        let player = sim.combatant_mut(0).unwrap();
        assert_eq!(player.effective_physical(), 213);
        assert_eq!((player.hp, player.mp, player.rage), (451, 97, 71));
        remove_statuses(player, &mut events, |s| s.skill_id == 7300);
        for id in [7434, 7300] {
            execute_skill_chain(&mut sim, 0, id, None, 0.0, &[0], &mut events, 0);
        }
        let player = sim.combatant_mut(0).unwrap();
        assert_eq!(player.effective_physical(), 201);
        remove_statuses(player, &mut events, |s| matches!(s.skill_id, 7300 | 7434));
        execute_skill_chain(&mut sim, 0, 1, None, 0.0, &[0], &mut events, 0);
        let player = sim.combatant(0).unwrap();
        assert_eq!(player.effective_physical(), 101);
        assert_eq!(
            (player.stats.physical, player.hp, player.mp, player.rage),
            (113, 451, 97, 71)
        );
    }

    #[test]
    fn phase_one_reflect_uses_live_attack_lane_and_decorator() {
        let mut gp = GameplayCatalog::default();
        for (id, duration, params) in [
            (1, -1, [24.0, 1.0, 2.0, 34.0, 1.0, 2.0]),
            (2, -1, [34.0, 1.0, 2.0, 24.0, 1.0, 2.0]),
            (3, -1, [24.0, 1.0, 2.0, 33.0, 1.0, 2.0]),
            (4, -1, [22.0, 0.0, 2.0, 0.0, 0.0, 0.0]),
            (5, -1, [47.0, 4.0, 2.0, 0.0, 0.0, 0.0]),
            (6, -1, [22.0, 0.5, 1.0, 0.0, 0.0, 0.0]),
            (7, 3, [22.0, 0.05, 0.0, 47.0, 0.0, 2.0]),
            (8, 3, [47.0, 4.0, 2.0, 22.0, 0.5, 2.0]),
        ] {
            let mut parameters = [0.0; 9];
            parameters[0] = 1.0;
            parameters[3..].copy_from_slice(&params);
            gp.skills.insert(
                id,
                SkillDefinition {
                    kind: 1,
                    function: 9100,
                    trigger: ESTT_EVER_LASTING,
                    duration,
                    parameters,
                    attached: 0,
                    mutex: 0,
                    status: 0,
                },
            );
        }
        let mut actor = make_unit(0, CombatSide::Player, 451);
        actor.stats.react = [0.2, 0.3, 0.3, 0.0, 0.0, 0.0];
        actor.stats.extract[1] = 1.0;
        // Raw field state alone does not install a battle decorator during rebuild.
        actor.stats.pay_for_spare = 4.0;
        let mut sim = BattleSimulation::from_combatants(
            Rc::new(gp),
            Rc::new(CombatCatalog::default()),
            vec![actor, make_unit(1, CombatSide::Enemy, 500)],
            BattleConfig::default(),
        );
        let mut events = Vec::new();
        for (rows, expected) in [
            (&[1][..], [0.2, 0.3, 0.3]),
            (&[2][..], [0.2, 0.3, 1.0]),
            (&[3][..], [0.2, 1.0, 0.3]),
            (&[4][..], [0.2, 0.3, 0.3]),
            (&[5, 6][..], [0.5, 0.3, 0.3]),
            (&[6, 5][..], [0.4, 0.3, 0.3]),
            (&[7, 5][..], [f32::from_bits(0x3eb3_3334), 0.3, 0.3]),
            (&[8][..], [0.6, 0.3, 0.3]),
        ] {
            for &id in rows {
                execute_skill_chain(&mut sim, 0, id, None, 0.0, &[0], &mut events, 0);
            }
            let actor = sim.combatant_mut(0).unwrap();
            let view = actor.damage_view(1.0);
            assert_eq!(view.react[..3], expected, "rows {rows:?}");
            assert_eq!(view.add_elem[1], i32::from(rows[0] <= 3));
            if rows == [5, 6] {
                assert_eq!(read_combatant_attr(actor, 47), 4.0);
                remove_statuses(actor, &mut events, |s| s.skill_id == 5);
                assert_eq!(actor.effective_react()[0], 0.3);
            }
            remove_statuses(actor, &mut events, |_| true);
            assert_eq!(actor.effective_react()[0], 0.2);
        }
    }

    #[test]
    fn phase_one_rates_rebuild_with_integer_rows_and_round_each_write() {
        let mut gp = GameplayCatalog::default();
        for (id, duration, params) in [
            (7031, -1, [17.0, 0.2, 0.0, 0.0, 0.0, 0.0]),
            (9901, 5, [7.0, 100.0, 0.0, 28.0, 0.2, 0.0]),
            (9902, 5, [7.0, -0.1, 1.0, 17.0, 0.5, 1.0]),
            (9903, -1, [17.0, 0.3, 2.0, 17.0, 0.5, 1.0]),
            (9904, -1, [20.0, -1.0, 0.0, 18.0, -0.25, 2.0]),
            (9905, -1, [17.0, 1.4, 2.0, 19.0, 0.25, 1.0]),
        ] {
            let mut parameters = [0.0; 9];
            parameters[0] = 1.0;
            parameters[3..].copy_from_slice(&params);
            gp.skills.insert(
                id,
                SkillDefinition {
                    kind: 1,
                    function: 9100,
                    trigger: ESTT_EVER_LASTING,
                    duration,
                    parameters,
                    attached: 0,
                    mutex: 0,
                    status: 0,
                },
            );
        }
        let mut actor = make_unit(0, CombatSide::Player, 451);
        actor.stats.physical = 113;
        actor.stats.additional_critical = 0.1;
        actor.stats.additional_hitting = 0.2;
        actor.stats.extract[0] = 0.35;
        actor.stats.extract[1] = 0.1;
        actor.mp = 97;
        actor.rage = 71;
        let mut sim = BattleSimulation::from_combatants(
            Rc::new(gp),
            Rc::new(CombatCatalog::default()),
            vec![actor, make_unit(1, CombatSide::Enemy, 500)],
            BattleConfig::default(),
        );
        let mut events = Vec::new();
        for skill in [9901, 9902, 7031] {
            execute_skill_chain(&mut sim, 0, skill, None, 0.0, &[0], &mut events, 0);
        }
        let actor = sim.combatant_mut(0).unwrap();
        assert_eq!(actor.effective_physical(), 191);
        assert_eq!(actor.effective_additional_critical().to_bits(), 0x3ee6_6667);
        assert_eq!(actor.effective_extract()[1].to_bits(), 0.3_f32.to_bits());

        remove_statuses(actor, &mut events, |s| s.skill_id == 9902);
        assert_eq!(actor.effective_physical(), 213);
        assert_eq!(
            actor.effective_additional_critical().to_bits(),
            0.3_f32.to_bits()
        );
        assert_eq!((actor.hp, actor.mp, actor.rage), (451, 97, 71));
        remove_statuses(actor, &mut events, |_| true);

        for skill in [9903, 9904] {
            execute_skill_chain(&mut sim, 0, skill, None, 0.0, &[0], &mut events, 0);
        }
        let actor = sim.combatant(0).unwrap();
        assert_eq!(actor.effective_additional_critical().to_bits(), 0x3eb3_3334);
        assert_eq!(actor.effective_extract()[0], -0.65);
        assert_eq!(actor.effective_fend_off(), -0.25);
        execute_skill_chain(&mut sim, 0, 9905, None, 0.0, &[0], &mut events, 0);
        let actor = sim.combatant(0).unwrap();
        assert_eq!(actor.effective_additional_critical(), 1.4);
        assert_eq!(actor.effective_additional_hitting(), 0.25);
        remove_statuses(sim.combatant_mut(0).unwrap(), &mut events, |s| {
            s.skill_id == 9903
        });
        execute_skill_chain(&mut sim, 0, 9903, None, 0.0, &[0], &mut events, 0);
        assert_eq!(
            sim.combatant(0).unwrap().effective_additional_critical(),
            1.0
        );
    }

    #[test]
    fn refreshing_and_removing_maximum_skills_clamps_only_affected_resources() {
        let mut gp = GameplayCatalog::default();
        for (id, code) in [(7027, 1.0), (7028, 5.0)] {
            gp.skills.insert(
                id,
                SkillDefinition {
                    kind: 1,
                    function: 9100,
                    trigger: 1,
                    duration: -1,
                    parameters: [1.0, 0.0, 0.0, code, 0.2, 3.0, 0.0, 0.0, 0.0],
                    attached: 0,
                    mutex: 0,
                    status: 0,
                },
            );
        }
        gp.skills.insert(
            1,
            SkillDefinition {
                kind: 0,
                function: 9131,
                trigger: 0,
                duration: 0,
                parameters: [7028.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
                attached: 0,
                mutex: 0,
                status: 0,
            },
        );
        let mut actor = make_unit(0, CombatSide::Player, 105);
        actor.stats.max_hp = 105;
        actor.stats.max_mp = 500;
        actor.mp = 500;
        let mut sim = BattleSimulation::from_combatants(
            Rc::new(gp),
            Rc::new(CombatCatalog::default()),
            vec![actor],
            BattleConfig::default(),
        );
        let mut events = Vec::new();
        for skill in [7027, 7028] {
            execute_skill_chain(&mut sim, 0, skill, None, 0.0, &[0], &mut events, 0);
        }
        let actor = sim.combatant_mut(0).unwrap();
        assert_eq!((actor.hp, actor.mp), (105, 500));
        actor.hp = 126;
        actor.mp = 600;
        actor.statuses.push(ActiveStatus {
            kind: StatusKind::WaterPoison,
            ..Default::default()
        });

        execute_skill_chain(&mut sim, 0, 7027, None, 0.0, &[0], &mut events, 0);
        let actor = sim.combatant(0).unwrap();
        assert_eq!(
            (actor.hp, actor.mp, actor.effective_max_hp()),
            (105, 600, 126)
        );
        assert!(!actor.took_damage);

        execute_skill_chain(&mut sim, 0, 1, None, 0.0, &[0], &mut events, 0);
        let actor = sim.combatant(0).unwrap();
        assert_eq!(
            (actor.hp, actor.mp, actor.effective_max_mp()),
            (105, 500, 500)
        );
        assert_eq!((actor.stats.max_hp, actor.stats.max_mp), (105, 500));
        assert!(!events.iter().any(|e| matches!(
            e,
            CombatEvent::HpChanged { .. } | CombatEvent::MpChanged { .. }
        )));
    }

    #[test]
    fn skill_9000_9001_9131_9135_9136_match_binary_semantics() {
        let mut gp = GameplayCatalog::default();
        // 9000 (`7405`): executes BOTH p[1]=7428 AND p[2]=7446 on target.
        gp.skills.insert(
            7405,
            SkillDefinition {
                kind: 0,
                function: 9000,
                trigger: 2,
                duration: 0,
                parameters: [1.0, 7428.0, 7446.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
                attached: 0,
                mutex: 0,
                status: 0,
            },
        );
        gp.skills.insert(
            7428,
            SkillDefinition {
                kind: 0,
                function: 9100,
                trigger: 2,
                duration: 5,
                parameters: [1.0, 0.0, 0.0, 7.0, 20.0, 0.0, 0.0, 0.0, 0.0],
                attached: 0,
                mutex: 0,
                status: 0,
            },
        );
        gp.skills.insert(
            7446,
            SkillDefinition {
                kind: 0,
                function: 9100,
                trigger: 2,
                duration: 5,
                parameters: [1.0, 0.0, 0.0, 8.0, 15.0, 0.0, 0.0, 0.0, 0.0],
                attached: 0,
                mutex: 0,
                status: 0,
            },
        );
        // 9001 (`7251`): if target EAST_B (40) == 1, execute 7344 (9124 dispel mutex 40).
        gp.skills.insert(
            7055,
            SkillDefinition {
                kind: 0,
                function: 9100,
                trigger: 2,
                duration: 5,
                parameters: [1.0, 0.0, 0.0, 40.0, 1.0, 2.0, 0.0, 0.0, 0.0],
                attached: 0,
                mutex: 40,
                status: 1, // Bound
            },
        );
        gp.skills.insert(
            7251,
            SkillDefinition {
                kind: 0,
                function: 9001,
                trigger: 2,
                duration: 0,
                parameters: [1.0, 40.0, 1.0, 7344.0, 0.0, 0.0, 0.0, 0.0, 0.0],
                attached: 0,
                mutex: 0,
                status: 0,
            },
        );
        gp.skills.insert(
            7344,
            SkillDefinition {
                kind: 0,
                function: 9124,
                trigger: 2,
                duration: 0,
                parameters: [40.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
                attached: 0,
                mutex: 0,
                status: 0,
            },
        );
        // 9131 (`17046`): removes ALL 5 poison skill IDs p[0..=4] from target.
        gp.skills.insert(
            17046,
            SkillDefinition {
                kind: 0,
                function: 9131,
                trigger: 2,
                duration: 0,
                parameters: [
                    17006.0, 17007.0, 17008.0, 17009.0, 17010.0, 0.0, 0.0, 0.0, 0.0,
                ],
                attached: 0,
                mutex: 0,
                status: 0,
            },
        );
        // 9135 (`17024`): removes p[0]=7445 and p[1]=17049 from CASTER (not target).
        gp.skills.insert(
            17024,
            SkillDefinition {
                kind: 0,
                function: 9135,
                trigger: 2,
                duration: 0,
                parameters: [7445.0, 17049.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
                attached: 0,
                mutex: 0,
                status: 0,
            },
        );
        // 9136 (`17047`): if target ESI_MORTAL (77) == 1.0 -> resist (p[2]=0), else run 17100 (instant death).
        gp.skills.insert(
            17047,
            SkillDefinition {
                kind: 0,
                function: 9136,
                trigger: 2,
                duration: 0,
                parameters: [77.0, 1.0, 0.0, 17100.0, 0.0, 0.0, 0.0, 0.0, 0.0],
                attached: 0,
                mutex: 0,
                status: 0,
            },
        );
        gp.skills.insert(
            17100,
            SkillDefinition {
                kind: 0,
                function: 9127,
                trigger: 2,
                duration: 0,
                parameters: [1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
                attached: 0,
                mutex: 0,
                status: 0,
            },
        );

        let mut p0 = make_unit(0, CombatSide::Player, 500);
        p0.statuses.push(ActiveStatus {
            skill_id: 7445,
            kind: StatusKind::StatMod,
            remaining_turns: 5,
            ..Default::default()
        });
        p0.statuses.push(ActiveStatus {
            skill_id: 17049,
            kind: StatusKind::StatMod,
            remaining_turns: 5,
            ..Default::default()
        });
        let mut e0 = make_unit(1, CombatSide::Enemy, 500);
        e0.statuses.push(ActiveStatus {
            skill_id: 17007,
            kind: StatusKind::FirePoison,
            remaining_turns: 5,
            ..Default::default()
        });
        e0.statuses.push(ActiveStatus {
            skill_id: 17010,
            kind: StatusKind::EarthPoison,
            remaining_turns: 5,
            ..Default::default()
        });
        let mut e_immune = make_unit(2, CombatSide::Enemy, 500);
        e_immune.stats.immunities.mortal = 1.0;

        let mut sim = BattleSimulation::from_combatants(
            Rc::new(gp),
            Rc::new(CombatCatalog::default()),
            vec![p0, e0, e_immune],
            BattleConfig::default(),
        );
        let mut events = Vec::new();

        // 9000: both p[1] (+20 physical) and p[2] (+15 toughness) must apply.
        execute_skill_chain(&mut sim, 0, 7405, None, 0.0, &[0], &mut events, 0);
        assert_eq!(sim.combatant(0).unwrap().effective_physical(), 70);
        assert_eq!(sim.combatant(0).unwrap().effective_toughness(), 25);

        // 9001: apply EAST_B=1 (`7055`), then `7251` matches EAST_B==1 and runs `7344` to dispel it.
        execute_skill_chain(&mut sim, 1, 7055, None, 0.0, &[0], &mut events, 0);
        assert!(sim.combatant(0).unwrap().has_status(StatusKind::Bound));
        execute_skill_chain(&mut sim, 0, 7251, None, 0.0, &[0], &mut events, 0);
        assert!(!sim.combatant(0).unwrap().has_status(StatusKind::Bound));

        // 9131: removes BOTH 17007 (p[1]) and 17010 (p[4]) from target e0.
        execute_skill_chain(&mut sim, 0, 17046, None, 0.0, &[1], &mut events, 0);
        assert!(!sim.combatant(1).unwrap().has_status(StatusKind::FirePoison));
        assert!(
            !sim.combatant(1)
                .unwrap()
                .has_status(StatusKind::EarthPoison)
        );

        // 9135: removes 7445 & 17049 from CASTER p0 even when targeted at e0.
        execute_skill_chain(&mut sim, 0, 17024, None, 0.0, &[1], &mut events, 0);
        assert!(
            !sim.combatant(0)
                .unwrap()
                .statuses
                .iter()
                .any(|s| s.skill_id == 7445 || s.skill_id == 17049)
        );

        // 9136: e_immune (mortal=1.0) resists 17047 and emits ImmunityTriggered; e0 (mortal=0.0) gets instant-killed by 17100.
        events.clear();
        execute_skill_chain(&mut sim, 0, 17047, None, 0.0, &[2], &mut events, 0);
        assert!(sim.combatant(2).unwrap().alive());
        assert!(
            events
                .iter()
                .any(|e| matches!(e, CombatEvent::ImmunityTriggered { target: 2 })),
            "mortal immunity resistance must emit ImmunityTriggered for zi0/mianyi"
        );
        execute_skill_chain(&mut sim, 0, 17047, None, 0.0, &[1], &mut events, 0);
        assert!(!sim.combatant(1).unwrap().alive());
    }

    #[test]
    fn damage_skill_primary_gate_is_inclusive_but_zero_splash_still_draws() {
        for function in [9116, 9117] {
            for (seed, primary_chance, hits) in [(0, 0.0, true), (1, 0.0, false), (1, 1.0, true)] {
                let mut gp = GameplayCatalog::default();
                gp.skills.insert(
                    1,
                    SkillDefinition {
                        kind: 0,
                        function,
                        trigger: 2,
                        duration: 0,
                        parameters: [
                            primary_chance,
                            0.0,
                            if seed == 0 { 1.0 } else { 0.0 },
                            1.0,
                            1.0,
                            0.0,
                            0.0,
                            0.0,
                            0.0,
                        ],
                        attached: 0,
                        mutex: 0,
                        status: 0,
                    },
                );
                let mut sim = BattleSimulation::from_combatants(
                    Rc::new(gp),
                    Rc::new(CombatCatalog::default()),
                    vec![
                        make_unit(0, CombatSide::Player, 1000),
                        make_unit(1, CombatSide::Enemy, 1000),
                        make_unit(2, CombatSide::Enemy, 1000),
                    ],
                    BattleConfig {
                        rng_seed: seed,
                        ..Default::default()
                    },
                );
                let mut expected = sim.rng.clone();
                expected.next_u32();
                if hits {
                    if function == 9116 {
                        expected.next_u32(); // Primary damage variation.
                    }
                    expected.next_u32(); // Splash roll, even when disabled.
                }
                let mut events = Vec::new();
                execute_skill_chain(&mut sim, 0, 1, None, 0.0, &[1], &mut events, 0);
                assert_eq!(sim.combatant(1).unwrap().hp < 1000, hits);
                assert!(
                    !events
                        .iter()
                        .any(|e| matches!(e, CombatEvent::HpChanged { target: 2, .. }))
                );
                assert_eq!(
                    sim.rng.next_u32(),
                    expected.next_u32(),
                    "{function}, seed {seed}, chance {primary_chance}"
                );
            }
        }
    }

    #[test]
    fn lethal_splash_uses_the_targets_post_hit_formation_position() {
        use crate::openpal4::combat::catalog::MonsterDefinition;

        for function in [9116, 9117] {
            for (side, reserve) in [
                (CombatSide::Enemy, false),
                (CombatSide::Enemy, true),
                (CombatSide::Player, false),
            ] {
                let mut gp = GameplayCatalog::default();
                gp.skills.insert(
                    1,
                    SkillDefinition {
                        kind: 0,
                        function,
                        trigger: 2,
                        duration: 0,
                        parameters: [1.0, 1.0, 1.0, 10.0, 1.0, 0.0, 0.0, 0.0, 0.0],
                        attached: 0,
                        mutex: 0,
                        status: 0,
                    },
                );
                let mut catalog = CombatCatalog::default();
                catalog.monsters.insert(2501, MonsterDefinition::default());
                let caster_side = if side == CombatSide::Enemy {
                    CombatSide::Player
                } else {
                    CombatSide::Enemy
                };
                let caster = make_unit(0, caster_side, 1000);
                let primary = make_unit(1, side, 1);
                let mut visible = make_unit(2, side, 1000);
                visible.slot = 0;
                let mut concealed = make_unit(3, side, 1000);
                concealed.slot = 2;
                concealed.statuses.push(ActiveStatus {
                    kind: StatusKind::Conceal,
                    remaining_turns: 3,
                    ..Default::default()
                });
                let mut sim = BattleSimulation::from_combatants(
                    Rc::new(gp),
                    Rc::new(catalog),
                    vec![caster, primary, visible, concealed],
                    BattleConfig::default(),
                );
                if reserve {
                    sim.reserve_enemies.push_back(2501);
                }

                let mut events = Vec::new();
                execute_skill_chain(&mut sim, 0, 1, Some(1), 0.0, &[1], &mut events, 0);
                assert!(
                    events
                        .iter()
                        .any(|event| matches!(event, CombatEvent::CombatantDefeated { id: 1, .. }))
                );
                assert_eq!(
                    events.iter().any(|event| matches!(
                        event,
                        CombatEvent::HpChanged { target: 2, delta, .. } if *delta < 0
                    )),
                    side == CombatSide::Player,
                    "skill {function}, side {side:?}, reserve {reserve}"
                );
                assert_eq!(sim.combatant(3).unwrap().hp, 1000);
                if reserve {
                    assert!(events.iter().any(|event| matches!(
                        event,
                        CombatEvent::ReserveEnemyEntered { replaced_id: 1, .. }
                    )));
                }
            }
        }
    }

    #[test]
    fn skill_9116_9117_splash_and_9119_9124_match_binary() {
        let mut gp = GameplayCatalog::default();
        // 9116 (`7510`): magic splash p[1]=1.0, p[2]=0.7, p[3]=0.6, p[4]=1 (fire).
        gp.skills.insert(
            7510,
            SkillDefinition {
                kind: 0,
                function: 9116,
                trigger: 2,
                duration: 0,
                parameters: [1.0, 1.0, 0.7, 0.6, 1.0, 0.0, 0.0, 0.0, 0.0],
                attached: 0,
                mutex: 0,
                status: 0,
            },
        );
        // 9117 (`7625`): physical skill splash p[1]=1.0, p[2]=0.5, p[3]=1.2.
        gp.skills.insert(
            7625,
            SkillDefinition {
                kind: 0,
                function: 9117,
                trigger: 2,
                duration: 0,
                parameters: [1.0, 1.0, 0.5, 1.2, 0.0, 0.0, 0.0, 0.0, 0.0],
                attached: 0,
                mutex: 0,
                status: 0,
            },
        );
        // 9119: picks randomly among non-zero p[1..=8] (put child only in p[7]).
        gp.skills.insert(
            9919,
            SkillDefinition {
                kind: 0,
                function: 9119,
                trigger: 2,
                duration: 0,
                parameters: [1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 9924.0, 0.0],
                attached: 0,
                mutex: 0,
                status: 0,
            },
        );
        // 9127: mortal instant death (respects p[0] and ESI_MORTAL).
        gp.skills.insert(
            9927,
            SkillDefinition {
                kind: 0,
                function: 9127,
                trigger: 2,
                duration: 0,
                parameters: [1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
                attached: 0,
                mutex: 0,
                status: 0,
            },
        );
        // 9130: flee with p[0]=0.0 must NOT flee; p[0]=1.0 flees.
        gp.skills.insert(
            9930,
            SkillDefinition {
                kind: 0,
                function: 9130,
                trigger: 2,
                duration: 0,
                parameters: [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
                attached: 0,
                mutex: 0,
                status: 0,
            },
        );
        // 9124: dispel multiple mutex IDs p[0]=39, p[1]=40.
        gp.skills.insert(
            9924,
            SkillDefinition {
                kind: 0,
                function: 9124,
                trigger: 2,
                duration: 0,
                parameters: [39.0, 40.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
                attached: 0,
                mutex: 0,
                status: 0,
            },
        );

        let p0 = make_unit(0, CombatSide::Player, 1000);
        let mut e0 = make_unit(1, CombatSide::Enemy, 1000);
        e0.slot = 0;
        let mut e1 = make_unit(2, CombatSide::Enemy, 1000);
        e1.slot = 1; // center front row (adjacent to 0 and 2, NOT 3)
        let mut e2 = make_unit(3, CombatSide::Enemy, 1000);
        e2.slot = 2;
        let mut e3 = make_unit(4, CombatSide::Enemy, 1000);
        e3.slot = 3; // back row left (NOT adjacent to slot 1)
        e3.stats.immunities.mortal = 1.0;

        e1.statuses.push(ActiveStatus {
            skill_id: 1,
            kind: StatusKind::Bound,
            mutex_id: 39,
            remaining_turns: 3,
            ..Default::default()
        });
        e1.statuses.push(ActiveStatus {
            skill_id: 2,
            kind: StatusKind::Seal,
            mutex_id: 40,
            remaining_turns: 3,
            ..Default::default()
        });

        let mut sim = BattleSimulation::from_combatants(
            Rc::new(gp),
            Rc::new(CombatCatalog::default()),
            vec![p0, e0, e1, e2, e3],
            BattleConfig::default(),
        );
        let mut events = Vec::new();

        // 9116 on slot 1 splashes to slots 0 and 2, leaving back-row slot 3 untouched.
        execute_skill_chain(&mut sim, 0, 7510, Some(1), 0.0, &[2], &mut events, 0);
        assert!(sim.combatant(2).unwrap().hp < 1000);
        assert!(sim.combatant(1).unwrap().hp < 1000);
        assert!(sim.combatant(3).unwrap().hp < 1000);
        assert_eq!(sim.combatant(4).unwrap().hp, 1000);

        // 9117 on slot 1 also splashes to slots 0 and 2, leaving back-row slot 3 untouched.
        let hp_e0 = sim.combatant(1).unwrap().hp;
        let hp_e1 = sim.combatant(2).unwrap().hp;
        let hp_e2 = sim.combatant(3).unwrap().hp;
        execute_skill_chain(&mut sim, 0, 7625, None, 0.0, &[2], &mut events, 0);
        assert!(sim.combatant(2).unwrap().hp < hp_e1);
        assert!(sim.combatant(1).unwrap().hp < hp_e0);
        assert!(sim.combatant(3).unwrap().hp < hp_e2);
        assert_eq!(sim.combatant(4).unwrap().hp, 1000);

        // 9119 picks child in p[7]=9924, which dispels BOTH mutex 39 (p[0]) and mutex 40 (p[1]).
        execute_skill_chain(&mut sim, 0, 9919, None, 0.0, &[2], &mut events, 0);
        assert!(sim.combatant(2).unwrap().statuses.is_empty());

        // 9127: e3 has ESI_MORTAL=1.0 -> survives; e0 has 0.0 -> instant-killed.
        execute_skill_chain(&mut sim, 0, 9927, None, 0.0, &[4], &mut events, 0);
        assert!(sim.combatant(4).unwrap().alive());
        execute_skill_chain(&mut sim, 0, 9927, None, 0.0, &[1], &mut events, 0);
        assert!(!sim.combatant(1).unwrap().alive());

        // 9130: p[0]=0.0 -> target does not flee.
        execute_skill_chain(&mut sim, 2, 9930, None, 0.0, &[2], &mut events, 0);
        assert!(sim.combatant(2).unwrap().alive());

        // 9117 reflect damage must NOT trigger when primary hit kills the target (0x57fadd).
        sim.combatant_mut(3).unwrap().hp = 1;
        sim.combatant_mut(3).unwrap().stats.react[0] = 1.0;
        let caster_hp_before = sim.combatant(0).unwrap().hp;
        execute_skill_chain(&mut sim, 0, 7625, None, 0.0, &[3], &mut events, 0);
        assert!(!sim.combatant(3).unwrap().alive());
        assert_eq!(sim.combatant(0).unwrap().hp, caster_hp_before);
    }

    #[test]
    fn skill_9105_heal_block_and_9115_ally_threshold_match_binary() {
        let mut gp = GameplayCatalog::default();
        // 7045 WaterPoison: 9105 p=[0.0, 1.0] -> blocks HP healing (heal_hp_mult=0.0).
        gp.skills.insert(
            7045,
            SkillDefinition {
                kind: 0,
                function: 9105,
                trigger: 1,
                duration: 4,
                parameters: [0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
                attached: 0,
                mutex: 39,
                status: 7,
            },
        );
        // 7048 WindPoison: 9105 p=[0.0, 3.0] -> blocks MP recovery (heal_mp_mult=0.0).
        gp.skills.insert(
            7048,
            SkillDefinition {
                kind: 0,
                function: 9105,
                trigger: 1,
                duration: 4,
                parameters: [0.0, 3.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
                attached: 0,
                mutex: 39,
                status: 10,
            },
        );
        // 7200: 9118 heal +300 HP, +50 MP.
        gp.skills.insert(
            7200,
            SkillDefinition {
                kind: 0,
                function: 9118,
                trigger: 2,
                duration: 0,
                parameters: [1.0, 0.0, 0.0, 2.0, 300.0, 0.0, 6.0, 50.0, 0.0],
                attached: 0,
                mutex: 0,
                status: 0,
            },
        );
        // 7681: 9115 summon when alive_allies <= 1.0 (p[7]=9901, p[8]=1 tests 4th pair).
        gp.skills.insert(
            7681,
            SkillDefinition {
                kind: 0,
                function: 9115,
                trigger: 2,
                duration: 0,
                parameters: [1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 9901.0, 1.0],
                attached: 0,
                mutex: 0,
                status: 0,
            },
        );

        let mut catalog = CombatCatalog::default();
        catalog.monsters.insert(
            9901,
            crate::openpal4::combat::catalog::MonsterDefinition {
                id: 9901,
                name: "Summoned".to_string(),
                ..Default::default()
            },
        );

        let mut p0 = make_unit(0, CombatSide::Player, 1000);
        p0.hp = 400;
        p0.mp = 20;
        let e0 = make_unit(1, CombatSide::Enemy, 500);
        let e1 = make_unit(2, CombatSide::Enemy, 500);

        let mut sim = BattleSimulation::from_combatants(
            Rc::new(gp),
            Rc::new(catalog),
            vec![p0, e0, e1],
            BattleConfig::default(),
        );
        let mut events = Vec::new();

        // WaterPoison (7045) blocks HP healing from 7200 while still allowing MP recovery.
        execute_skill_chain(&mut sim, 1, 7045, None, 0.0, &[0], &mut events, 0);
        execute_skill_chain(&mut sim, 0, 7200, None, 0.0, &[0], &mut events, 0);
        assert_eq!(sim.combatant(0).unwrap().hp, 400);
        assert_eq!(sim.combatant(0).unwrap().mp, 70);

        // AirPoison (7048, same mutex 39) replaces WaterPoison -> blocks MP (stays 70),
        // restores heal_hp_mult=1.0, and AirPoison's 0x56b2a0 decorator reverses +300 heal into -300 (400 -> 100).
        execute_skill_chain(&mut sim, 1, 7048, None, 0.0, &[0], &mut events, 0);
        execute_skill_chain(&mut sim, 0, 7200, None, 0.0, &[0], &mut events, 0);
        assert_eq!(sim.combatant(0).unwrap().hp, 100);
        assert_eq!(sim.combatant(0).unwrap().mp, 70);

        // 9115 with p[0]=1.0 must NOT summon when 2 enemies are alive.
        execute_skill_chain(&mut sim, 1, 7681, None, 0.0, &[1], &mut events, 0);
        assert_eq!(
            sim.combatants
                .iter()
                .filter(|c| c.side == CombatSide::Enemy && c.alive())
                .count(),
            2
        );

        // Kill e1 -> alive_allies == 1 <= p[0]=1.0 -> summons from 4th pair (p[7], p[8]).
        sim.combatant_mut(2).unwrap().hp = 0;
        execute_skill_chain(&mut sim, 1, 7681, None, 0.0, &[1], &mut events, 0);
        assert_eq!(
            sim.combatants
                .iter()
                .filter(|c| c.side == CombatSide::Enemy && c.alive())
                .count(),
            2
        );
        assert!(sim.combatants.iter().any(|c| c.monster_id == Some(9901)));
    }

    #[test]
    fn skill_9112_9113_9122_9128_9129_match_binary_semantics() {
        let mut gp = GameplayCatalog::default();
        // 9112: magic_atk_mult += 0.25 (`floatAttr[0]`).
        gp.skills.insert(
            9912,
            SkillDefinition {
                kind: 0,
                function: 9112,
                trigger: 2,
                duration: 0,
                parameters: [0.25, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
                attached: 0,
                mutex: 0,
                status: 0,
            },
        );
        // 9113: phys_atk_mult += 0.50 (`floatAttr[1]`).
        gp.skills.insert(
            9913,
            SkillDefinition {
                kind: 0,
                function: 9113,
                trigger: 2,
                duration: 0,
                parameters: [0.50, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
                attached: 0,
                mutex: 0,
                status: 0,
            },
        );
        // 9122: kill all other allies on caster's side (preserving caster & enemies).
        gp.skills.insert(
            9922,
            SkillDefinition {
                kind: 0,
                function: 9122,
                trigger: 2,
                duration: 0,
                parameters: [0.0; 9],
                attached: 0,
                mutex: 0,
                status: 0,
            },
        );
        // 9128: set attr 63 (Bound immunity) & 77 (Mortal immunity) to 1.0.
        gp.skills.insert(
            9928,
            SkillDefinition {
                kind: 0,
                function: 9128,
                trigger: 2,
                duration: 0,
                parameters: [63.0, 77.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
                attached: 0,
                mutex: 0,
                status: 0,
            },
        );
        // 9129: clear attr 63 & 77 back to 0.0.
        gp.skills.insert(
            9929,
            SkillDefinition {
                kind: 0,
                function: 9129,
                trigger: 2,
                duration: 0,
                parameters: [63.0, 77.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
                attached: 0,
                mutex: 0,
                status: 0,
            },
        );

        let p0 = make_unit(0, CombatSide::Player, 500);
        let e0 = make_unit(1, CombatSide::Enemy, 500);
        let e1 = make_unit(2, CombatSide::Enemy, 500);
        let e2 = make_unit(3, CombatSide::Enemy, 500);

        let mut sim = BattleSimulation::from_combatants(
            Rc::new(gp),
            Rc::new(CombatCatalog::default()),
            vec![p0, e0, e1, e2],
            BattleConfig::default(),
        );
        let mut events = Vec::new();

        // 9112 & 9113: additively modify magic_atk_mult / phys_atk_mult.
        execute_skill_chain(&mut sim, 0, 9912, None, 0.0, &[0], &mut events, 0);
        execute_skill_chain(&mut sim, 0, 9913, None, 0.0, &[0], &mut events, 0);
        assert!((sim.combatant(0).unwrap().magic_atk_mult() - 1.25).abs() < 1e-4);
        assert!((sim.combatant(0).unwrap().phys_atk_mult() - 1.50).abs() < 1e-4);

        // 9128 sets Bound (63) & Mortal (77) immunities to 1.0; 9129 clears them to 0.0.
        execute_skill_chain(&mut sim, 0, 9928, None, 0.0, &[0], &mut events, 0);
        assert!((read_combatant_attr(sim.combatant(0).unwrap(), 63) - 1.0).abs() < 1e-4);
        assert!((read_combatant_attr(sim.combatant(0).unwrap(), 77) - 1.0).abs() < 1e-4);
        execute_skill_chain(&mut sim, 0, 9929, None, 0.0, &[0], &mut events, 0);
        assert!((read_combatant_attr(sim.combatant(0).unwrap(), 63) - 0.0).abs() < 1e-4);
        assert!((read_combatant_attr(sim.combatant(0).unwrap(), 77) - 0.0).abs() < 1e-4);

        // 9122 cast by e0 kills allied minions e1 & e2, leaving caster e0 and player p0 alive.
        execute_skill_chain(&mut sim, 1, 9922, None, 0.0, &[0], &mut events, 0);
        assert!(sim.combatant(0).unwrap().alive());
        assert!(sim.combatant(1).unwrap().alive());
        assert!(!sim.combatant(2).unwrap().alive());
        assert!(!sim.combatant(3).unwrap().alive());
    }
}
