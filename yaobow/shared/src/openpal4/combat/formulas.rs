//! Native PAL4 combat formulas verified against `pal4_dump.exe` (`0x527f50`, `0x538990`,
//! `0x557890`, `0x5723d0`, `0x57c1e0..0x57ce20`).

use super::catalog::CombatFormulaConfig;
use super::rng::CombatRng;

/// Five-element counter cycle (`pal4_dump.exe` `0x0057c1e0`):
/// Water(0)->Fire(1)->Thunder(2)->Wind(3)->Earth(4)->Water(0).
#[inline]
pub fn element_counter(element: usize) -> usize {
    (element + 1) % 5
}

/// Action-bar fill duration in milliseconds (`pal4_dump.exe` `0x0057cd60`):
/// `max(0.01, cfg[10] - speed * cfg[11])`.
#[inline]
pub fn atb_duration_ms(cfg: &CombatFormulaConfig, speed: f32) -> f32 {
    (cfg.atb_base_ms() - speed * cfg.atb_speed_scale()).max(0.01)
}

/// Initial ATB progress at battle start (`pal4_dump.exe` `0x00527f6d..0x00528000`):
/// uniform in `[cfg[24], cfg[25]]` (`0.35..0.90`).
pub fn initial_atb_progress(cfg: &CombatFormulaConfig, rng: &mut CombatRng) -> f32 {
    let (lo, hi) = cfg.initial_atb_range();
    rng.range_f32(lo, hi).clamp(0.0, 0.99)
}

/// Hit probability before skill bonus (`pal4_dump.exe` `0x0057cb40`):
/// `clamp(cfg[19] + (atk_lv - tgt_lv) * cfg[20] + (atk_spd - tgt_spd) * cfg[21] + atk_extra, 0, 1)`.
pub fn hit_rate(
    cfg: &CombatFormulaConfig,
    atk_level: i32,
    atk_speed: i32,
    atk_hit_extra: f32,
    tgt_level: i32,
    tgt_speed: i32,
) -> f32 {
    let raw = cfg.hit_base_rate()
        + (atk_level - tgt_level) as f32 * cfg.hit_level_scale()
        + (atk_speed - tgt_speed) as f32 * cfg.hit_speed_scale()
        + atk_hit_extra;
    raw.clamp(0.0, 1.0)
}

/// Rolls hit success including skill `HIT_EXTRA` (`pal4_dump.exe` `0x0057cc00`).
pub fn roll_hit(
    cfg: &CombatFormulaConfig,
    atk_level: i32,
    atk_speed: i32,
    atk_hit_extra: f32,
    tgt_level: i32,
    tgt_speed: i32,
    skill_hit_extra: f32,
    rng: &mut CombatRng,
) -> bool {
    let rate = (hit_rate(
        cfg,
        atk_level,
        atk_speed,
        atk_hit_extra,
        tgt_level,
        tgt_speed,
    ) + skill_hit_extra)
        .clamp(0.0, 1.0);
    rng.chance(rate)
}

/// Critical-hit probability (`pal4_dump.exe` `0x0057ca50`):
/// `clamp(cfg[22] + (atk_lucky - tgt_lucky) * cfg[4] + atk_crit_extra, 0, 1)`.
pub fn crit_rate(
    cfg: &CombatFormulaConfig,
    atk_lucky: i32,
    atk_crit_extra: f32,
    tgt_lucky: i32,
) -> f32 {
    let raw = cfg.crit_base_rate()
        + (atk_lucky - tgt_lucky) as f32 * cfg.crit_lucky_scale()
        + atk_crit_extra;
    raw.clamp(0.0, 1.0)
}

/// Block / fend-off probability (`pal4_dump.exe` `0x0057cd00`):
/// `clamp(target_fend_off + 0.01, 0, 1)`.
pub fn block_rate(target_fend_off: f32) -> f32 {
    (target_fend_off + 0.01).clamp(0.0, 1.0)
}

/// Native block (`0x0057cd10`) compares both expressions without f32 stores.
pub(crate) fn roll_block(target_fend_off: f32, rng: &mut CombatRng) -> bool {
    rng.next_probability_wide() < target_fend_off as f64 + 0.01f32 as f64
}

/// Flee probability (`pal4_dump.exe` `0x0057cc60`, called by `cbFleeAction` `0x00568ae0`):
/// `min(1.0, cfg[9] * (actor_speed / opponent_avg_speed))`.
pub fn flee_rate(cfg: &CombatFormulaConfig, actor_speed: f32, opponent_avg_speed: f32) -> f32 {
    if opponent_avg_speed <= 0.0 {
        return 1.0;
    }
    (cfg.flee_base_rate() * (actor_speed / opponent_avg_speed)).clamp(0.0, 1.0)
}

/// Protect (援护) trigger probability (`pal4_dump.exe` `0x00538920..0x00538a42`):
/// `favor / cfg[12] * cfg[13] + cfg[14] + (0.05 if target_wounded else 0.10 for critical)`.
pub fn protect_rate(cfg: &CombatFormulaConfig, favor: f32, target_wounded: bool) -> f32 {
    let (div, mult, base) = cfg.protect_params();
    let favor_ratio = (favor as f64 / div as f64) as f32;
    let scaled_favor = (favor_ratio as f64 * mult as f64) as f32;
    let extra = if target_wounded { 0.05f32 } else { 0.10f32 };
    (scaled_favor as f64 + base as f64 + extra as f64) as f32
}

/// Joint-attack (合击) check (`pal4_dump.exe` `0x00557890`):
/// partner must have ATB `>= cfg[16]` (`0.75`), rolled at probability `cfg[15]` (`0.25`).
pub fn roll_joint_attack(cfg: &CombatFormulaConfig, partner_atb: f32, rng: &mut CombatRng) -> bool {
    partner_atb >= cfg.joint_atk_atb_threshold() && rng.chance(cfg.joint_atk_rate())
}

/// Inputs for damage calculations.
#[derive(Debug, Clone, Copy)]
pub struct DamageActorView {
    pub physical: i32,
    pub toughness: i32,
    pub will: i32,
    pub efe: [i32; 5],
    pub add_phys: i32,
    pub add_elem: [i32; 5],
    /// Index 0 = physical, 1..=5 = Water/Fire/Thunder/Wind/Earth.
    pub extract: [f32; 6],
    /// Index 0 = physical, 1..=5 = Water/Fire/Thunder/Wind/Earth.
    pub react: [f32; 6],
    pub phys_atk_mult: f32,
    pub magic_atk_mult: f32,
    pub race_atk_mult: f32,
    pub defending: bool,
}

impl Default for DamageActorView {
    fn default() -> Self {
        Self {
            physical: 0,
            toughness: 0,
            will: 0,
            efe: [0; 5],
            add_phys: 0,
            add_elem: [0; 5],
            extract: [0.0; 6],
            react: [0.0; 6],
            phys_atk_mult: 1.0,
            magic_atk_mult: 1.0,
            race_atk_mult: 1.0,
            defending: false,
        }
    }
}

/// Output of a damage calculation. Positive `target_damage` reduces target HP;
/// negative `target_damage` heals target (elemental absorb when `extract > 1.0`).
/// Positive `reflect_damage` damages the attacker.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DamageOutput {
    pub target_damage: i32,
    pub reflect_damage: i32,
}

/// Basic physical attack damage (`pal4_dump.exe` `0x0057c1f0` normal / `0x0057c4f0` crit / `0x0057cdd0` defend).
pub fn basic_physical_damage(
    cfg: &CombatFormulaConfig,
    attacker: &DamageActorView,
    target: &DamageActorView,
    is_crit: bool,
    bypass_defend: bool,
    rng: &mut CombatRng,
) -> DamageOutput {
    let base = (attacker.physical as f32 * cfg.phys_atk_scale() - target.toughness as f32).max(0.0);
    // Crit (`0x0057c4f0..0x0057c584`) multiplies `base` by `param[3]` directly without `phys_rand_range`.
    let mult = if is_crit {
        cfg.crit_damage_mult()
    } else {
        let (rmin, rmax) = cfg.phys_rand_range();
        rng.range_f32(rmin, rmax)
    };
    let phys = base * mult * attacker.phys_atk_mult * attacker.race_atk_mult;
    let reflect = phys * target.react[0];
    let mut total = phys * (1.0 - target.extract[0]);

    // Defend (`0x0057cdd0` = 0.5) halves only the base physical component before `add_phys` & `add_elem`.
    // Joint Attack (`flag3 = true`, `0x0057c334` / `0x0057c5c4`) bypasses Defend halving.
    if !bypass_defend && target.defending && total > 0.0 {
        total *= 0.5;
    }

    // Additional flat physical damage (`vtable[+0x58](0)`) is added after extract/react/defend.
    total += attacker.add_phys as f32;

    // Additional elemental damages on basic attacks (`0x0057c37f..0x0057c4ce`):
    // each non-zero `add_elem[e]` deals a mini magic hit using `will * (add_elem[e] * 0.01) * param[5]`.
    let (mr_min, mr_max) = cfg.magic_rand_range();
    for elem in 0..5 {
        let add = attacker.add_elem[elem];
        if add != 0 {
            let counter = element_counter(elem);
            let elem_mult = 1.0 + 0.01 * (attacker.efe[elem] + target.efe[counter]) as f32;
            let e_dmg = attacker.will as f32
                * (add as f32 * 0.01)
                * cfg.magic_atk_scale()
                * elem_mult
                * rng.range_f32(mr_min, mr_max)
                * attacker.magic_atk_mult;
            total += e_dmg;
        }
    }

    DamageOutput {
        target_damage: total.round() as i32,
        reflect_damage: reflect.max(0.0).round() as i32,
    }
}

/// Physical/stunt skill damage (`pal4_dump.exe` `0x0057c940`, called by skill fn `9117`).
pub fn skill_physical_damage(
    cfg: &CombatFormulaConfig,
    attacker: &DamageActorView,
    target: &DamageActorView,
    power: f32,
) -> DamageOutput {
    let base = (attacker.physical as f32 * cfg.phys_atk_scale() - target.toughness as f32).max(0.0);
    let raw = base * power * attacker.phys_atk_mult * attacker.race_atk_mult;
    let reflect = raw * target.react[0];
    let mut total = raw * (1.0 - target.extract[0]);
    if target.defending && total > 0.0 {
        total *= 0.5;
    }
    DamageOutput {
        target_damage: total.round() as i32,
        reflect_damage: reflect.max(0.0).round() as i32,
    }
}

/// Magic damage (`pal4_dump.exe` `0x0057c790`, called by skill fn `9116`).
pub fn magic_damage(
    cfg: &CombatFormulaConfig,
    attacker: &DamageActorView,
    target: &DamageActorView,
    element: usize,
    power: f32,
    rng: &mut CombatRng,
) -> DamageOutput {
    let elem = element.min(4);
    let counter = element_counter(elem);
    let base = attacker.will as f32 * power * cfg.magic_atk_scale();
    let elem_mult = 1.0 + 0.01 * (attacker.efe[elem] + target.efe[counter]) as f32;
    let (rmin, rmax) = cfg.magic_rand_range();
    let rand_mult = rng.range_f32(rmin, rmax);
    let raw = (base * elem_mult * rand_mult).max(0.0) * attacker.magic_atk_mult;
    let reflect = raw * target.react[elem + 1];
    let mut total = raw * (1.0 - target.extract[elem + 1]);
    if target.defending && total > 0.0 {
        total *= 0.5;
    }
    DamageOutput {
        target_damage: total.round() as i32,
        reflect_damage: reflect.max(0.0).round() as i32,
    }
}

/// Per-character EXP settlement (`pal4_dump.exe` `0x005723dc..0x00572493`).
pub fn settlement_exp(
    cfg: &CombatFormulaConfig,
    base_exp: i32,
    level: i32,
    alive: bool,
    is_reserve: bool,
    is_quick_combat: bool,
    is_last_hit: bool,
) -> i32 {
    if !alive || level >= 99 || base_exp <= 0 {
        return 0;
    }
    let mut exp = base_exp as f32;
    if is_reserve {
        exp *= cfg.reserve_exp_mult();
    }
    if is_quick_combat {
        exp *= cfg.quick_combat_exp_mult();
    }
    if is_last_hit {
        exp *= 1.0 + cfg.last_hit_exp_bonus();
    }
    // `pal4_dump.exe` `0x57249c..0x5724a7` converts via `_ftol2_sse` (truncation toward zero).
    exp as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protection_adds_base_and_hp_bonus_before_final_float_store() {
        let mut cfg = CombatFormulaConfig::default();
        cfg.values[12..15].copy_from_slice(&[269.36044, 0.04280133, 0.24978538]);
        assert_eq!(protect_rate(&cfg, 2775.0, false).to_bits(), 0x3f4a6d71);
    }

    #[test]
    fn block_compares_at_native_precision() {
        let mut rng = CombatRng::new(1);
        rng.next_u64();
        assert!(roll_block(0.59700006, &mut rng));
        assert_eq!(rng.next_u32(), 3_809_380_472);
    }

    #[test]
    fn element_counter_cycle_matches_binary() {
        assert_eq!(element_counter(0), 1); // Water -> Fire
        assert_eq!(element_counter(1), 2); // Fire -> Thunder
        assert_eq!(element_counter(2), 3); // Thunder -> Wind
        assert_eq!(element_counter(3), 4); // Wind -> Earth
        assert_eq!(element_counter(4), 0); // Earth -> Water
    }

    #[test]
    fn atb_duration_matches_native_formula() {
        let cfg = CombatFormulaConfig::default();
        assert!((atb_duration_ms(&cfg, 100.0) - 4100.0).abs() < 1e-4);
        assert!((atb_duration_ms(&cfg, 2000.0) - 0.01).abs() < 1e-6);
    }

    #[test]
    fn magic_damage_applies_counter_element_extract_reflect_and_defend() {
        let cfg = CombatFormulaConfig::default();
        let attacker = DamageActorView {
            will: 100,
            efe: [20, 0, 0, 0, 0], // Water 20
            ..Default::default()
        };
        let target = DamageActorView {
            efe: [0, 30, 0, 0, 0], // Fire 30 (countered by Water)
            extract: [0.0, 0.2, 0.0, 0.0, 0.0, 0.0],
            react: [0.0, 0.1, 0.0, 0.0, 0.0, 0.0],
            defending: true,
            ..Default::default()
        };
        let mut rng = CombatRng::new(42);
        let out = magic_damage(&cfg, &attacker, &target, 0, 1.0, &mut rng);
        // base = 100 * 1.0 * 1.6 = 160; elem_mult = 1.5 -> 240; * rand(0.9..1.1) -> 216..264
        // reflect = 10% -> 22..26; target = 80% * 0.5 (defend) = 40% -> 86..106
        assert!((86..=106).contains(&out.target_damage));
        assert!((21..=27).contains(&out.reflect_damage));
    }

    #[test]
    fn exp_settlement_respects_dead_max_level_reserve_quick_and_last_hit() {
        let cfg = CombatFormulaConfig::default();
        assert_eq!(
            settlement_exp(&cfg, 1000, 10, false, false, false, false),
            0
        );
        assert_eq!(settlement_exp(&cfg, 1000, 99, true, false, false, false), 0);
        assert_eq!(
            settlement_exp(&cfg, 1000, 10, true, true, false, false),
            900
        );
        assert_eq!(
            settlement_exp(&cfg, 1000, 10, true, false, true, false),
            900
        );
        assert_eq!(
            settlement_exp(&cfg, 1000, 10, true, false, false, true),
            1010
        );
    }

    #[test]
    fn basic_physical_damage_crit_add_phys_and_add_elem_match_binary() {
        let mut cfg = CombatFormulaConfig::default();
        // Make magic_rand_range deterministic (1.0..1.0) so we can assert exact values.
        cfg.values[6] = 1.0;
        cfg.values[7] = 1.0;
        let mut rng = CombatRng::new(99);

        let attacker = DamageActorView {
            physical: 100, // base = 100 * 1.2 - 40 = 80
            will: 100,
            add_phys: 25,
            add_elem: [50, 0, 0, 0, 0], // Water +50 -> 100 * 0.50 * 1.6 * (1 + 0.2) = 96
            efe: [20, 0, 0, 0, 0],
            ..Default::default()
        };
        let target = DamageActorView {
            toughness: 40,
            defending: true,
            ..Default::default()
        };

        // Crit (`0x0057c4f0`): phys = 80 * 1.5 (crit_mult, NO phys_rand_range) = 120.
        // Defend halves ONLY phys -> 60. Then + add_phys (25) + add_elem (96) = 181.
        let out = basic_physical_damage(&cfg, &attacker, &target, true, false, &mut rng);
        assert_eq!(out.target_damage, 181);
        assert_eq!(out.reflect_damage, 0);
    }
}
