use crate::openpal3::states::{
    magic::MagicState,
    stats::{Attributes, Resources},
};

use super::{
    CombatRng,
    ai::{
        AiError, EnemyAction, EnemyAiProfile, choose_noncasting_physical,
        choose_noncasting_physical_with_rest, choose_offensive_action,
    },
    loot::{StealPool, TheftReport},
    magic::{
        SpellError, SpellReport, SpellTargetReport, SpellTargets, enemy_spell_delta,
        player_spell_delta,
    },
    native_integer, physical_base_delta,
    poison::{PoisonState, PoisonTick},
    resources::CombatVitals,
    settlement::DeathCredit,
    sword::MagicSwordCharge,
    timeline::{ACTOR_SLOTS, InitiativeTimeline, Opening, READY_THRESHOLD},
};

#[derive(Debug, Clone)]
pub struct PhysicalActor {
    pub role_id: Option<u32>,
    pub death_credit: Option<DeathCredit>,
    pub experience_bonus_percent: f32,
    pub money_bonus_percent: f32,
    pub extra_drop: u32,
    pub level: i32,
    pub attributes: Attributes,
    pub vitals: CombatVitals,
    pub normal_attack: u32,
    pub qi_gain: i32,
    pub hit_divisor: i32,
    pub weapon_subtype: u8,
    pub magic_sword: bool,
    pub magic_sword_charge: Option<MagicSwordCharge>,
    pub poison: PoisonState,
    pub poison_immune: bool,
    pub unsupported_turn_effects: bool,
    pub reduced_pattern: bool,
    pub double_damage: bool,
    pub reflect: bool,
    pub physical_barrier: bool,
    pub magic_barrier: bool,
    pub cannot_evade: bool,
    pub counter: bool,
    pub critical_bonus_percent: f32,
    pub unsupported_equipment: bool,
    pub unsupported_weapon_on_hit: bool,
    pub steal_chance_percent: i32,
    pub steal_pool: StealPool,
    /// Native packed formation/element flags, not the GDB stat affinities.
    pub element_table: [u32; 5],
    pub formation: i32,
}

impl PhysicalActor {
    /// One-based native IDs; an unowned condition is not equivalent to inactive.
    pub(super) fn native_condition(&self, condition: i32) -> Option<bool> {
        Some(match condition {
            1..=5 => self.poison.active[(condition - 1) as usize],
            14 => self.cannot_evade,
            19 => self.double_damage,
            20 => self.reflect,
            21 => self.physical_barrier,
            22 => self.magic_barrier,
            23 => self.vitals.invulnerable,
            26 => self.poison_immune,
            _ => return None,
        })
    }

    pub fn new(level: i32, attributes: Attributes, current: Resources) -> Self {
        Self {
            role_id: None,
            death_credit: None,
            experience_bonus_percent: 0.0,
            money_bonus_percent: 0.0,
            extra_drop: 0,
            level,
            attributes,
            vitals: CombatVitals::new(
                Resources {
                    hp: attributes.hp,
                    qi: attributes.qi,
                    mp: attributes.mp,
                },
                current,
            ),
            normal_attack: 0,
            qi_gain: 0,
            hit_divisor: 1,
            weapon_subtype: 0,
            magic_sword: false,
            magic_sword_charge: None,
            poison: PoisonState::default(),
            poison_immune: false,
            unsupported_turn_effects: false,
            reduced_pattern: false,
            double_damage: false,
            reflect: false,
            physical_barrier: false,
            magic_barrier: false,
            cannot_evade: false,
            counter: false,
            critical_bonus_percent: 0.0,
            unsupported_equipment: false,
            unsupported_weapon_on_hit: false,
            steal_chance_percent: 0,
            steal_pool: StealPool::default(),
            element_table: [0; 5],
            formation: 0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttackOutcome {
    Hit,
    Miss,
    Blocked,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttackError {
    InvalidActor,
    InvalidTarget,
    UnsupportedOnHitEffect,
    UnsupportedEquipment,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AttackReport {
    pub outcome: AttackOutcome,
    /// The action-wide critical roll can succeed even when the target evades.
    pub critical: bool,
    pub evaded: bool,
    pub reflected: bool,
    pub recipient: Option<usize>,
    pub hp_change: i32,
    pub qi_change: i32,
    pub theft: Option<TheftReport>,
}

/// Headless ordinary physical combat state. Command scheduling, enemy decisions,
/// special/on-hit effects and SCE/world lifecycle are separate integration layers.
pub struct BattleState {
    actors: [Option<PhysicalActor>; ACTOR_SLOTS],
    timeline: InitiativeTimeline,
    rng: CombatRng,
    money: i32,
    must_fail: bool,
    pending_deaths: [bool; ACTOR_SLOTS],
    party_magic: Option<MagicState>,
    combined_actions: Option<(
        crate::GameType,
        Vec<fileformats::pal3::gdb::CombinedActionDefinition>,
    )>,
}

impl BattleState {
    pub fn new(
        actors: [Option<PhysicalActor>; ACTOR_SLOTS],
        opening: Opening,
        seed: u32,
        money: i32,
    ) -> Self {
        Self::with_rng(actors, opening, CombatRng::new(seed), money)
    }

    pub(crate) fn with_rng(
        actors: [Option<PhysicalActor>; ACTOR_SLOTS],
        opening: Opening,
        mut rng: CombatRng,
        money: i32,
    ) -> Self {
        let speeds = std::array::from_fn(|slot| actors[slot].as_ref().map(|a| a.attributes.speed));
        let timeline = InitiativeTimeline::new(speeds, opening, &mut rng);
        Self {
            actors,
            timeline,
            rng,
            money,
            must_fail: false,
            pending_deaths: [false; ACTOR_SLOTS],
            party_magic: None,
            combined_actions: None,
        }
    }

    pub fn with_party_magic(mut self, magic: MagicState) -> Self {
        self.party_magic = Some(magic);
        self
    }

    pub fn party_magic(&self) -> Option<&MagicState> {
        self.party_magic.as_ref()
    }

    pub(crate) fn with_combined_actions(
        mut self,
        data: &crate::openpal3::loaders::stats::StatsData,
    ) -> Self {
        self.bind_combined_actions(data);
        self
    }

    pub(super) fn bind_combined_actions(
        &mut self,
        data: &crate::openpal3::loaders::stats::StatsData,
    ) {
        self.combined_actions
            .get_or_insert_with(|| (data.game(), data.combined_actions().to_vec()));
    }

    pub(super) fn unsupported_attack_redirect(&self, source: usize) -> Option<u32> {
        self.unsupported_action_redirect(source, 0)
    }

    pub(super) fn unsupported_action_redirect(&self, source: usize, action: u32) -> Option<u32> {
        let (game, rules) = self.combined_actions.as_ref()?;
        self.unsupported_redirect_in_rules(source, action, *game, rules)
    }

    pub(super) fn unsupported_spell_redirect(
        &self,
        source: usize,
        spell: u32,
        data: &crate::openpal3::loaders::stats::StatsData,
    ) -> Option<u32> {
        self.unsupported_redirect_in_rules(source, spell, data.game(), data.combined_actions())
    }

    fn unsupported_redirect_in_rules(
        &self,
        source: usize,
        action: u32,
        game: crate::GameType,
        rules: &[fileformats::pal3::gdb::CombinedActionDefinition],
    ) -> Option<u32> {
        if source >= 5 {
            return None;
        }
        let role_slot = |role: u32| {
            if game == crate::GameType::PAL3A {
                role.checked_sub(101)
                    .filter(|&slot| slot < 5)
                    .map(|slot| slot as usize)
            } else {
                match role {
                    101 => Some(0),
                    102 => Some(4),
                    104 => Some(1),
                    105 | 106 => Some(2),
                    107 => Some(3),
                    _ => None,
                }
            }
        };
        rules.iter().find_map(|rule| {
            if rule.action != action
                || role_slot(rule.roles[0]) != Some(source)
                || self
                    .actor(source)?
                    .role_id
                    .is_some_and(|id| id != rule.roles[0])
            {
                return None;
            }
            rule.roles
                .iter()
                .enumerate()
                .all(|(index, &role)| {
                    if role == 0 {
                        return true;
                    }
                    let Some(actor) = role_slot(role).and_then(|slot| self.actor(slot)) else {
                        return false;
                    };
                    let formation = match rule.formations[index] {
                        1..=6 => actor.formation as u8 == rule.formations[index],
                        7 => matches!(actor.formation, 2 | 3 | 4),
                        8 => matches!(actor.formation, 1 | 2 | 5),
                        _ => true,
                    };
                    // Unowned condition consumers must not downgrade a possible
                    // combined action to an ordinary action.
                    let condition = index == 0
                        || match rule.conditions[index] {
                            0..=25 => actor
                                .native_condition(rule.conditions[index] + 1)
                                .unwrap_or(true),
                            26 => actor.poison.active.contains(&true),
                            _ => true,
                        };
                    formation && actor.weapon_subtype == rule.weapons[index] && condition
                })
                .then_some(rule.id)
        })
    }

    pub fn actor(&self, slot: usize) -> Option<&PhysicalActor> {
        self.actors.get(slot)?.as_ref()
    }

    #[cfg(test)]
    pub(super) fn actor_mut_for_test(&mut self, slot: usize) -> Option<&mut PhysicalActor> {
        self.actors.get_mut(slot)?.as_mut()
    }

    pub fn timeline(&self) -> &InitiativeTimeline {
        &self.timeline
    }
    pub fn timeline_mut(&mut self) -> &mut InitiativeTimeline {
        &mut self.timeline
    }
    pub fn rng(&self) -> &CombatRng {
        &self.rng
    }
    pub fn money(&self) -> i32 {
        self.money
    }

    pub fn set_must_fail(&mut self, must_fail: bool) {
        self.must_fail = must_fail;
    }

    pub(super) fn take_deaths(&mut self) -> [bool; ACTOR_SLOTS] {
        std::mem::take(&mut self.pending_deaths)
    }

    #[cfg(test)]
    pub(super) fn mutate_hp_for_test(&mut self, slot: usize, delta: i32) {
        self.apply_hp(slot, delta, 5);
    }

    pub(super) fn clear_victory_invulnerability(&mut self) {
        for actor in self.actors[..5].iter_mut().flatten() {
            actor.vitals.invulnerable = false;
        }
    }

    /// Native 0x4f7880, before terminal selection and presentation updates.
    /// Returns newly disabled slots, not animation completion or actor removal.
    pub fn normalize_resources(&mut self) -> [bool; ACTOR_SLOTS] {
        std::array::from_fn(|slot| {
            let Some(actor) = self.actors[slot].as_mut() else {
                return false;
            };
            let current = &mut actor.vitals.current;
            current.hp = current.hp.max(0);
            current.qi = current.qi.max(0);
            current.mp = current.mp.max(0);
            let disabled = actor.vitals.enabled && current.hp == 0;
            if current.hp == 0 {
                actor.vitals.enabled = false;
            }
            disabled
        })
    }

    pub(super) fn set_defending(&mut self, slot: usize, defending: bool) {
        if let Some(actor) = self.actors.get_mut(slot).and_then(Option::as_mut) {
            actor.vitals.defending = defending;
        }
    }

    pub(super) fn advance_magic_sword_charge(&mut self, source: usize) {
        if source == 0 {
            if let Some(actor) = self.actors[source].as_mut() {
                if actor.magic_sword {
                    if let Some(charge) = actor.magic_sword_charge.as_mut() {
                        charge.advance_marker();
                    }
                }
            }
        }
    }

    pub fn choose_enemy_physical(
        &mut self,
        source: usize,
        profile: &EnemyAiProfile,
    ) -> Result<Option<usize>, AiError> {
        choose_noncasting_physical(&self.actors, source, profile, &mut self.rng)
    }

    pub fn choose_enemy_physical_with_rest(
        &mut self,
        source: usize,
        profile: &EnemyAiProfile,
        at_rest: [bool; ACTOR_SLOTS],
    ) -> Result<Option<usize>, AiError> {
        choose_noncasting_physical_with_rest(&self.actors, source, profile, &mut self.rng, at_rest)
    }

    pub fn choose_enemy_offensive_action(
        &mut self,
        source: usize,
        profile: &EnemyAiProfile,
        at_rest: [bool; ACTOR_SLOTS],
        data: &crate::openpal3::loaders::stats::StatsData,
    ) -> Result<Option<EnemyAction>, AiError> {
        choose_offensive_action(&self.actors, source, profile, &mut self.rng, at_rest, data)
    }

    /// Resolves effects after preparation, not player-command submission.
    /// Actor attributes are effective stats; weapon on-hit effects are not supported.
    pub fn resolve_physical(
        &mut self,
        source: usize,
        target: usize,
    ) -> Result<AttackReport, AttackError> {
        self.resolve_physical_with_theft_notice(source, target, || true)
    }

    /// The host may supply actual theft-notice allocation. The headless default
    /// assumes presentation capacity; allocation failure changes native awards.
    pub fn resolve_physical_with_theft_notice(
        &mut self,
        source: usize,
        target: usize,
        mut allocate_notice: impl FnMut() -> bool,
    ) -> Result<AttackReport, AttackError> {
        self.validate_physical(source, target)?;
        self.resolve_physical_effect(source, target, &mut allocate_notice)
    }

    /// An already-started native marker can dispatch multiple effects without
    /// yielding to death presentation. HP zero is not completed actor removal.
    pub(super) fn resolve_physical_batch(
        &mut self,
        source: usize,
        target: usize,
        count: usize,
        mut allocate_notice: impl FnMut() -> bool,
    ) -> Result<Vec<AttackReport>, AttackError> {
        self.validate_effect_pair(source, target)?;
        let mut reports = Vec::with_capacity(count);
        for _ in 0..count {
            reports.push(self.resolve_physical_effect(source, target, &mut allocate_notice)?);
        }
        Ok(reports)
    }

    fn resolve_physical_effect(
        &mut self,
        source: usize,
        target: usize,
        allocate_notice: &mut impl FnMut() -> bool,
    ) -> Result<AttackReport, AttackError> {
        let attacker = self.actor(source).ok_or(AttackError::InvalidActor)?.clone();
        let defender = self
            .actor(target)
            .ok_or(AttackError::InvalidTarget)?
            .clone();
        let critical_chance = if attacker.attributes.luck > 0 {
            (f64::from(attacker.attributes.luck / 2).sqrt() * 10.0) as i32
        } else {
            0
        };
        let critical = self.roll_percent(critical_chance);
        let mut report = AttackReport {
            outcome: AttackOutcome::Blocked,
            critical,
            evaded: false,
            reflected: false,
            recipient: None,
            hp_change: 0,
            qi_change: 0,
            theft: None,
        };
        if !defender.vitals.enabled || defender.physical_barrier {
            return Ok(report);
        }
        // Native enemies do not make the party's speed-based evasion roll.
        let mut evaded = target < 5
            && self.roll_percent(
                defender
                    .attributes
                    .speed
                    .wrapping_sub(attacker.attributes.speed)
                    .wrapping_mul(5)
                    .max(0),
            );
        if defender.cannot_evade || defender.reflect {
            evaded = false;
        }
        report.evaded = evaded;
        let mut delta = if defender.vitals.invulnerable {
            0
        } else {
            let mut delta = physical_base_delta(
                attacker.level,
                attacker.attributes.attack,
                defender.attributes.defense,
                Some(&mut self.rng),
            );
            if attacker.reduced_pattern {
                let offset = (self.rng.next_u15() % 5) as i32;
                let percent = if self.rng.next_u15() % 1024 >= 512 {
                    100 + offset
                } else {
                    100 - offset
                };
                delta = delta.wrapping_mul(percent - 45) / 100;
            }
            let adjustment = elemental_adjustment(&attacker.element_table, &defender.element_table);
            delta = native_integer(
                (f64::from(delta) * (1.0 - f64::from(0.05f32) * f64::from(adjustment))) as f32,
            );
            if source < 5 && attacker.hit_divisor > 1 {
                delta /= attacker.hit_divisor;
            }
            if attacker.double_damage {
                delta = delta.wrapping_mul(2);
            }
            if delta >= 0 {
                delta = (self.rng.next_u15() % 5 + 1) as i32;
            }
            delta
        };
        if evaded || delta >= 0 {
            report.outcome = AttackOutcome::Miss;
            return Ok(report);
        }
        report.outcome = AttackOutcome::Hit;
        if critical {
            delta = native_integer((f64::from(delta) * f64::from(1.3f32)) as f32);
            let bonus = native_integer(
                (f64::from(delta) * f64::from(attacker.critical_bonus_percent) * f64::from(0.01f32))
                    as f32,
            );
            delta = delta.wrapping_add(bonus);
        }
        // This draw occurs on every ordinary hit, even without a counter ability.
        let reflected = defender.reflect || (self.rng.next_u15() % 1024 < 41 && defender.counter);
        report.reflected = reflected;
        let recipient = if reflected { source } else { target };
        report.recipient = Some(recipient);
        if !reflected
            && self
                .timeline
                .meter(target)
                .is_some_and(|meter| meter.preparing && meter.action < READY_THRESHOLD)
        {
            self.timeline.cancel_action(target);
        }
        report.hp_change = self.apply_hp(
            recipient,
            delta,
            if reflected { target } else { source } as i32,
        );
        if !reflected {
            if target < 5 {
                let actor = self.actors[target].as_mut().unwrap();
                let before = actor.vitals.current.qi;
                actor.vitals.change_qi(attacker.qi_gain);
                report.qi_change = actor.vitals.current.qi.wrapping_sub(before);
            }
            if source >= 5 {
                // Native case 4 consumes RNG even when IDs 922..925 have no
                // additional effect. It uses target luck, not the case-3
                // party-level/minimum-luck formula.
                let chance = attacker
                    .attributes
                    .luck
                    .wrapping_sub(defender.attributes.luck)
                    .wrapping_add(5);
                self.roll_percent(chance);
            }
            if self.roll_percent(attacker.steal_chance_percent) {
                let theft = self.actors[target]
                    .as_mut()
                    .unwrap()
                    .steal_pool
                    .take(&mut self.rng, allocate_notice);
                self.money = self.money.wrapping_add(theft.money);
                report.theft = Some(theft);
            }
        }
        Ok(report)
    }

    pub(super) fn validate_physical(
        &self,
        source: usize,
        target: usize,
    ) -> Result<(), AttackError> {
        let attacker = self.actor(source).ok_or(AttackError::InvalidActor)?;
        let defender = self.actor(target).ok_or(AttackError::InvalidTarget)?;
        if !attacker.vitals.enabled || attacker.vitals.removed || attacker.vitals.current.hp <= 0 {
            return Err(AttackError::InvalidActor);
        }
        if (source < 5) == (target < 5)
            || defender.vitals.current.hp <= 0
            || defender.vitals.removed
        {
            return Err(AttackError::InvalidTarget);
        }
        self.validate_effect_pair(source, target)
    }

    /// HP/poison enemy spell effect stage (native 0x4f1070), not command preparation.
    /// Explicit target masks remain stable through death and movement. Costs are
    /// paid once after all targets, including when every single-target hit misses.
    pub fn resolve_enemy_spell(
        &mut self,
        source: usize,
        profile: &EnemyAiProfile,
        spell_id: u32,
        targets: SpellTargets,
        at_rest: [bool; ACTOR_SLOTS],
        data: &crate::openpal3::loaders::stats::StatsData,
    ) -> Result<SpellReport, SpellError> {
        self.validate_enemy_spell(source, profile, spell_id, targets, data, true)?;
        self.resolve_enemy_spell_packet(source, profile, spell_id, targets, at_rest, data)
    }

    pub(super) fn validate_enemy_spell(
        &self,
        source: usize,
        profile: &EnemyAiProfile,
        spell_id: u32,
        targets: SpellTargets,
        data: &crate::openpal3::loaders::stats::StatsData,
        admission: bool,
    ) -> Result<Vec<usize>, SpellError> {
        let caster = self.actor(source).ok_or(SpellError::InvalidActor)?;
        if source < 5
            || (admission
                && (!caster.vitals.enabled
                    || caster.vitals.removed
                    || caster.vitals.current.hp <= 0))
        {
            return Err(SpellError::InvalidActor);
        }
        if matches!(profile.role_id, 738 | 739) {
            return Err(SpellError::UnsupportedBoss);
        }
        if !profile.spells.contains(&spell_id) {
            return Err(SpellError::NotOwned);
        }
        self.validate_spell_effect(source, spell_id, targets, data, admission)
    }

    /// Owned party HP-spell effects, not command selection or preparation.
    /// Use credit is battle-local until settlement and never promotes rank here.
    pub fn resolve_player_spell(
        &mut self,
        source: usize,
        spell_id: u32,
        targets: SpellTargets,
        at_rest: [bool; ACTOR_SLOTS],
        data: &crate::openpal3::loaders::stats::StatsData,
    ) -> Result<SpellReport, SpellError> {
        self.validate_player_spell(source, spell_id, targets, data, true)?;
        self.resolve_player_spell_packet(source, spell_id, targets, at_rest, data)
    }

    pub(super) fn validate_player_spell(
        &self,
        source: usize,
        spell_id: u32,
        targets: SpellTargets,
        data: &crate::openpal3::loaders::stats::StatsData,
        admission: bool,
    ) -> Result<Vec<usize>, SpellError> {
        if source >= 5 || self.actor(source).is_none() {
            return Err(SpellError::InvalidActor);
        }
        if self
            .party_magic()
            .and_then(|magic| magic.progress(source as i32, spell_id))
            .is_none()
        {
            return Err(SpellError::NotOwned);
        }
        let spell = data.magic(spell_id).ok_or(SpellError::UnknownSpell)?;
        if !spell.usable_by[source] || !spell.elements.contains(&true) {
            return Err(SpellError::NotOwned);
        }
        if spell.conditions.iter().any(|&value| value != 0) {
            return Err(SpellError::UnsupportedConditions);
        }
        self.validate_spell_effect(source, spell_id, targets, data, admission)
    }

    pub(super) fn validate_player_spell_packet(
        &self,
        source: usize,
        spell_id: u32,
        targets: SpellTargets,
        data: &crate::openpal3::loaders::stats::StatsData,
    ) -> Result<Vec<usize>, SpellError> {
        let caster = self.actor(source).ok_or(SpellError::InvalidActor)?;
        if !caster.vitals.enabled || caster.vitals.removed || caster.vitals.current.hp <= 0 {
            return Err(SpellError::InvalidActor);
        }
        // A confirmed packet's 514870 initialization does not recheck MP.
        self.validate_player_spell(source, spell_id, targets, data, false)
    }

    fn validate_spell_effect(
        &self,
        source: usize,
        spell_id: u32,
        targets: SpellTargets,
        data: &crate::openpal3::loaders::stats::StatsData,
        admission: bool,
    ) -> Result<Vec<usize>, SpellError> {
        let caster = self.actor(source).ok_or(SpellError::InvalidActor)?;
        if admission
            && (!caster.vitals.enabled || caster.vitals.removed || caster.vitals.current.hp <= 0)
        {
            return Err(SpellError::InvalidActor);
        }
        let spell = data.magic(spell_id).ok_or(SpellError::UnknownSpell)?;
        if spell.kind != 2 || !matches!(spell.target_mode, 3 | 4) {
            return Err(SpellError::UnsupportedKind);
        }
        if spell.conditions[5..].iter().any(|&value| value != 0)
            || spell.conditions[..5]
                .iter()
                .any(|&value| !matches!(value, 0..=2))
        {
            return Err(SpellError::UnsupportedConditions);
        }
        if spell.resource_amounts[0] > 0
            || (spell.resource_amounts[0] == 0
                && !spell.conditions[..5].iter().any(|&value| value != 0))
            || spell.resource_modes[0] != 0
            || spell.resource_amounts[1..].iter().any(|&value| value != 0)
        {
            return Err(SpellError::UnsupportedResources);
        }
        if spell.prerequisite != -1 {
            return Err(SpellError::UnsupportedPrerequisite);
        }
        if admission && caster.vitals.current.mp < spell.mp_cost {
            return Err(SpellError::InsufficientMp);
        }
        if caster.unsupported_equipment {
            return Err(SpellError::UnsupportedEquipment);
        }
        let selected: Vec<_> = match (spell.target_mode, targets) {
            (3, SpellTargets::Single(target)) => vec![target],
            (4, SpellTargets::Group(mask)) => mask
                .into_iter()
                .enumerate()
                .filter_map(|(slot, selected)| selected.then_some(slot))
                .collect(),
            _ => return Err(SpellError::InvalidTarget),
        };
        for &target in &selected {
            let actor = self.actor(target).ok_or(SpellError::InvalidTarget)?;
            if (source < 5) == (target < 5) {
                return Err(SpellError::InvalidTarget);
            }
            if source < 5 && matches!(actor.role_id, Some(738 | 739)) {
                return Err(SpellError::UnsupportedBoss);
            }
            if actor.unsupported_equipment {
                return Err(SpellError::UnsupportedEquipment);
            }
        }
        Ok(selected)
    }

    /// Once the presentation callback has admitted a packet, costs are not
    /// rechecked at its later effect timestamp (native 0x500220).
    pub(super) fn resolve_enemy_spell_packet(
        &mut self,
        source: usize,
        profile: &EnemyAiProfile,
        spell_id: u32,
        targets: SpellTargets,
        at_rest: [bool; ACTOR_SLOTS],
        data: &crate::openpal3::loaders::stats::StatsData,
    ) -> Result<SpellReport, SpellError> {
        let selected =
            self.validate_enemy_spell(source, profile, spell_id, targets, data, false)?;
        Ok(self.resolve_spell_effects(source, spell_id, selected, at_rest, data))
    }

    pub(super) fn resolve_player_spell_packet(
        &mut self,
        source: usize,
        spell_id: u32,
        targets: SpellTargets,
        at_rest: [bool; ACTOR_SLOTS],
        data: &crate::openpal3::loaders::stats::StatsData,
    ) -> Result<SpellReport, SpellError> {
        let selected = self.validate_player_spell(source, spell_id, targets, data, false)?;
        let report = self.resolve_spell_effects(source, spell_id, selected, at_rest, data);
        self.party_magic
            .as_mut()
            .unwrap()
            .record_spell_use(source, spell_id);
        Ok(report)
    }

    fn resolve_spell_effects(
        &mut self,
        source: usize,
        spell_id: u32,
        selected: Vec<usize>,
        at_rest: [bool; ACTOR_SLOTS],
        data: &crate::openpal3::loaders::stats::StatsData,
    ) -> SpellReport {
        let spell = data.magic(spell_id).unwrap();
        let level = self.actor(source).unwrap().level;
        let formation = self.actor(source).unwrap().formation;
        let mut report = SpellReport {
            targets: vec![],
            qi_change: 0,
            mp_change: 0,
        };
        for target in selected {
            let missed = !spell.allow_moving_target && !at_rest[target];
            if missed || self.actors[target].as_ref().unwrap().magic_barrier {
                report.targets.push(SpellTargetReport {
                    target,
                    missed,
                    hp_change: 0,
                    poison_changed: false,
                });
                continue;
            }
            let actor = self.actors[target].as_mut().unwrap();
            let mut poison_changed = false;
            for (index, &request) in spell.conditions[..5].iter().enumerate() {
                if request != 0 {
                    poison_changed |= actor.poison.set(
                        index,
                        request == 1,
                        actor.vitals.invulnerable,
                        actor.poison_immune,
                    );
                }
            }
            let hp_change = if spell.resource_amounts[0] != 0 {
                let delta = if source < 5 {
                    player_spell_delta(
                        level,
                        spell.resource_amounts[0],
                        spell.elements,
                        formation,
                        &mut self.rng,
                    )
                } else {
                    enemy_spell_delta(level, spell.resource_amounts[0], &mut self.rng)
                };
                self.apply_hp(target, delta, source as i32)
            } else {
                0
            };
            if hp_change < 0
                && self
                    .timeline
                    .meter(target)
                    .is_some_and(|meter| meter.preparing && meter.action < READY_THRESHOLD)
            {
                let ready =
                    READY_THRESHOLD - READY_THRESHOLD * i32::from(spell.interrupt_eighths) / 8;
                self.timeline.set_progress(target, ready, 0, false);
            }
            report.targets.push(SpellTargetReport {
                target,
                missed: false,
                hp_change,
                poison_changed,
            });
        }
        let caster = self.actors[source].as_mut().unwrap();
        let before = caster.vitals.current;
        caster.vitals.change_qi(spell.qi_cost.wrapping_neg());
        caster.vitals.change_mp(spell.mp_cost.wrapping_neg());
        report.qi_change = caster.vitals.current.qi.wrapping_sub(before.qi);
        report.mp_change = caster.vitals.current.mp.wrapping_sub(before.mp);
        report
    }

    pub fn set_poison(
        &mut self,
        slot: usize,
        index: usize,
        enabled: bool,
    ) -> Result<bool, SpellError> {
        if index >= 5 {
            return Err(SpellError::UnsupportedConditions);
        }
        let actor = self
            .actors
            .get_mut(slot)
            .and_then(Option::as_mut)
            .ok_or(SpellError::InvalidActor)?;
        Ok(actor.poison.set(
            index,
            enabled,
            actor.vitals.invulnerable,
            actor.poison_immune,
        ))
    }

    /// Native poison phase 0x4f48c0, once per accepted actor-turn boundary.
    /// The host must honor native idle/UI/round-limit gates; elapsed time and
    /// readiness alone must not synthesize extra poison ticks.
    pub fn process_poison_turn(&mut self, slot: usize) -> Result<Vec<PoisonTick>, SpellError> {
        self.actor(slot).ok_or(SpellError::InvalidActor)?;
        let mut ticks = vec![];
        for index in 0..5 {
            let actor = self.actors[slot].as_mut().unwrap();
            if !actor.poison.active[index] {
                continue;
            }
            if actor.poison.delay[index] > 0 {
                actor.poison.delay[index] -= 1;
                ticks.push(PoisonTick {
                    index,
                    requested_hp_change: 0,
                    hp_change: 0,
                });
                continue;
            }
            let effect_requested = actor.poison.remaining[index] > 0;
            let delta = if effect_requested {
                actor
                    .poison
                    .damage(index, actor.vitals.current.hp, actor.vitals.maximum.hp)
            } else {
                0
            };
            let hp_change = if effect_requested {
                self.apply_hp(slot, delta, -1)
            } else {
                0
            };
            let actor = self.actors[slot].as_mut().unwrap();
            if index == 4 && effect_requested {
                actor.poison.earth_damage = (f64::from(actor.poison.earth_damage) * 1.5) as f32;
            }
            actor.poison.finish_turn(index, actor.vitals.invulnerable);
            ticks.push(PoisonTick {
                index,
                requested_hp_change: delta,
                hp_change,
            });
        }
        Ok(ticks)
    }

    fn validate_effect_pair(&self, source: usize, target: usize) -> Result<(), AttackError> {
        let attacker = self.actor(source).ok_or(AttackError::InvalidActor)?;
        let defender = self.actor(target).ok_or(AttackError::InvalidTarget)?;
        if (source < 5) == (target < 5) {
            return Err(AttackError::InvalidTarget);
        }
        if attacker.unsupported_equipment || defender.unsupported_equipment {
            return Err(AttackError::UnsupportedEquipment);
        }
        if attacker.unsupported_weapon_on_hit {
            return Err(AttackError::UnsupportedOnHitEffect);
        }
        if source >= 5
            && (901..=929).contains(&attacker.normal_attack)
            && !(922..=925).contains(&attacker.normal_attack)
        {
            return Err(AttackError::UnsupportedOnHitEffect);
        }
        Ok(())
    }

    fn roll_percent(&mut self, chance: i32) -> bool {
        chance > 0
            && ((self.rng.next_u15() % 1024) as i32)
                < native_integer((f64::from(chance) * f64::from(10.24f32)) as f32)
    }

    fn apply_hp(&mut self, slot: usize, delta: i32, source: i32) -> i32 {
        let actor = self.actors[slot].as_mut().unwrap();
        let before = actor.vitals.current.hp;
        let mutation = actor
            .vitals
            .mutate_hp(delta, &mut self.money, self.must_fail && slot == 10);
        let after = actor.vitals.current.hp;
        if mutation.applied && after == 0 {
            self.pending_deaths[slot] = true;
            actor.death_credit = Some(DeathCredit {
                source,
                time: self.timeline.time(),
            });
            actor.poison.clear_on_death();
            actor.double_damage = false;
            actor.reflect = false;
            actor.physical_barrier = false;
            actor.cannot_evade = false;
            self.timeline.reset_progress(slot);
        }
        after.wrapping_sub(before)
    }
}

fn elemental_adjustment(source: &[u32; 5], target: &[u32; 5]) -> i32 {
    if !target.iter().any(|&value| value != 0) {
        return 0;
    }
    let Some(element) = source.iter().position(|&value| value & 0xffff0000 != 0) else {
        return 0;
    };
    let counter = [5, 1, 4, 2, 3][element] - 1;
    let weaker = [2, 4, 5, 3, 1][element] - 1;
    i32::from(target[counter] != 0) - i32::from(target[weaker] != 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn actor() -> PhysicalActor {
        let mut actor = PhysicalActor::new(
            20,
            Attributes {
                hp: 10000,
                qi: 100,
                mp: 100,
                attack: 350,
                defense: 30,
                speed: 3,
                luck: 2,
                ..Default::default()
            },
            Resources {
                hp: 10000,
                qi: 0,
                mp: 100,
            },
        );
        actor.normal_attack = 924;
        actor.qi_gain = 8;
        actor
    }

    #[test]
    fn combined_barrier_requirements_use_owned_statuses_without_guessing_unknown_conditions() {
        use fileformats::pal3::gdb::CombinedActionDefinition;
        let rule = CombinedActionDefinition {
            id: 505,
            action: 4301,
            roles: [106, 101, 104, 0],
            formations: [6, 1, 2, 0],
            weapons: [5, 2, 6, 0],
            conditions: [0, 20, 21, -1],
        };
        for physical in [false, true] {
            for magical in [false, true] {
                for unknown in [false, true] {
                    let mut rule = rule.clone();
                    if unknown {
                        rule.conditions[1] = 11;
                    }
                    let data = crate::openpal3::loaders::stats::test_data_with_combined_actions(
                        crate::openpal3::loaders::stats::test_data(),
                        vec![rule.clone()],
                    );
                    let mut actors = std::array::from_fn(|_| None);
                    for (member, slot) in [2, 0, 1].into_iter().enumerate() {
                        let mut actor = actor();
                        actor.role_id = Some(rule.roles[member]);
                        actor.formation = i32::from(rule.formations[member]);
                        actor.weapon_subtype = rule.weapons[member];
                        actors[slot] = Some(actor);
                    }
                    actors[0].as_mut().unwrap().physical_barrier = physical;
                    actors[1].as_mut().unwrap().magic_barrier = magical;
                    let battle = BattleState::new(actors, Opening::PartyReady, 1, 0)
                        .with_combined_actions(&data);
                    assert_eq!(
                        battle.unsupported_action_redirect(2, 4301),
                        (magical && (physical || unknown)).then_some(505),
                        "physical={physical} magical={magical} unknown={unknown}",
                    );
                }
            }
        }
    }

    #[test]
    fn invalid_and_unsupported_actions_leave_everything_unchanged() {
        let mut actors = std::array::from_fn(|_| None);
        actors[0] = Some(actor());
        let mut enemy = actor();
        enemy.normal_attack = 901;
        actors[5] = Some(enemy);
        let mut battle = BattleState::new(actors, Opening::Normal, 1, 200);
        let rng = *battle.rng();
        assert_eq!(
            battle.resolve_physical(11, 0),
            Err(AttackError::InvalidActor)
        );
        assert_eq!(
            battle.resolve_physical(0, 1),
            Err(AttackError::InvalidTarget)
        );
        assert_eq!(
            battle.resolve_physical(5, 0),
            Err(AttackError::UnsupportedOnHitEffect)
        );
        assert_eq!(*battle.rng(), rng);
        assert_eq!(battle.actor(0).unwrap().vitals.current.hp, 10000);
        assert_eq!(battle.money(), 200);
    }

    #[test]
    fn must_fail_restores_only_the_final_enemy_slot_before_lethal_cleanup() {
        let mut actors = std::array::from_fn(|_| None);
        actors[0] = Some(actor());
        for slot in [9, 10] {
            let mut enemy = actor();
            enemy.vitals.current.hp = 1;
            enemy.vitals.defending = slot == 10;
            actors[slot] = Some(enemy);
        }
        let mut battle = BattleState::new(actors, Opening::Normal, 1, 0);
        battle.set_must_fail(true);
        battle.set_poison(10, 0, true).unwrap();
        assert_eq!(battle.resolve_physical(0, 10).unwrap().hp_change, 9999);
        assert_eq!(battle.actor(10).unwrap().vitals.current.hp, 10000);
        assert!(battle.actor(10).unwrap().vitals.defending);
        assert!(battle.actor(10).unwrap().poison.active[0]);
        assert_eq!(battle.resolve_physical(0, 9).unwrap().hp_change, -1);
        assert_eq!(battle.actor(9).unwrap().vitals.current.hp, 0);
    }

    #[test]
    fn death_credit_tracks_reflection_and_completed_hp_mutations_not_disabled_clears() {
        let mut actors = std::array::from_fn(|_| None);
        let mut party = actor();
        party.reflect = true;
        actors[0] = Some(party);
        let mut enemy = actor();
        enemy.vitals.current.hp = 1;
        actors[5] = Some(enemy);
        let mut battle = BattleState::new(actors, Opening::Normal, 1, 0);
        battle.timeline_mut().advance_to(1.0, [true; ACTOR_SLOTS]);
        assert!(battle.resolve_physical(5, 0).unwrap().reflected);
        assert_eq!(battle.take_deaths(), std::array::from_fn(|slot| slot == 5));
        assert_eq!(
            battle.actor(5).unwrap().death_credit,
            Some(DeathCredit {
                source: 0,
                time: 1.0
            })
        );
        battle.set_poison(5, 0, true).unwrap();
        battle.timeline_mut().advance_to(2.0, [true; ACTOR_SLOTS]);
        battle.apply_hp(5, 0, -1);
        assert!(battle.take_deaths()[5]);
        assert_eq!(
            battle.actor(5).unwrap().death_credit,
            Some(DeathCredit {
                source: -1,
                time: 2.0
            })
        );
        assert!(
            !battle
                .actor(5)
                .unwrap()
                .poison
                .active
                .iter()
                .any(|&value| value)
        );
        assert!(battle.normalize_resources()[5]);
        battle.set_poison(5, 0, true).unwrap();
        battle.apply_hp(5, 0, 0);
        assert_eq!(battle.take_deaths(), [false; ACTOR_SLOTS]);
        assert_eq!(
            battle.actor(5).unwrap().death_credit,
            Some(DeathCredit {
                source: -1,
                time: 2.0
            })
        );
        assert!(battle.actor(5).unwrap().poison.active[0]);
    }

    #[test]
    fn resource_update_disables_zero_hp_without_removing_or_reviving_actors() {
        let mut actors = std::array::from_fn(|_| None);
        let mut enemy = actor();
        enemy.vitals.current = Resources {
            hp: -1,
            qi: -1,
            mp: 20000,
        };
        enemy.death_credit = Some(DeathCredit {
            source: 0,
            time: 1.0,
        });
        actors[5] = Some(enemy);
        let mut disabled = actor();
        disabled.vitals.enabled = false;
        disabled.vitals.removed = true;
        actors[10] = Some(disabled);
        let mut battle = BattleState::new(actors, Opening::Normal, 1, 0);
        assert_eq!(
            battle.normalize_resources(),
            std::array::from_fn(|slot| slot == 5)
        );
        let enemy = battle.actor(5).unwrap();
        assert_eq!(
            (
                enemy.vitals.current.hp,
                enemy.vitals.current.qi,
                enemy.vitals.current.mp
            ),
            (0, 0, 20000)
        );
        assert!(!enemy.vitals.removed);
        assert_eq!(
            enemy.death_credit,
            Some(DeathCredit {
                source: 0,
                time: 1.0
            })
        );
        assert!(!battle.actor(10).unwrap().vitals.enabled);
        assert!(battle.actor(10).unwrap().vitals.removed);
        assert_eq!(battle.normalize_resources(), [false; ACTOR_SLOTS]);
        assert_eq!(battle.take_deaths(), [false; ACTOR_SLOTS]);
    }

    #[test]
    #[ignore = "requires PAL3_DEATH_ALPHA_ORACLE from the original executable"]
    fn fatal_presentation_requests_match_original_hp_mutations() {
        let oracle: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_DEATH_ALPHA_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        for case in oracle["mutations"].as_array().unwrap() {
            let slot = case["source"].as_u64().unwrap() as usize;
            let mut actor = PhysicalActor::new(
                1,
                Attributes {
                    hp: 100,
                    ..Default::default()
                },
                Resources {
                    hp: case["hp"].as_i64().unwrap() as i32,
                    ..Default::default()
                },
            );
            actor.vitals.enabled = case["enabled"].as_bool().unwrap();
            actor.vitals.removed = case["removed"].as_bool().unwrap();
            actor.vitals.invulnerable = case["invulnerable"].as_bool().unwrap();
            let mut actors = std::array::from_fn(|_| None);
            actors[slot] = Some(actor);
            let mut battle = BattleState::new(actors, Opening::Normal, 1, 0);
            battle.apply_hp(slot, case["delta"].as_i64().unwrap() as i32, -1);
            assert_eq!(
                battle.actor(slot).unwrap().vitals.current.hp,
                case["hp_after"].as_i64().unwrap() as i32,
                "{case}"
            );
            let reset = !case["requests"].as_array().unwrap().is_empty();
            assert_eq!(
                battle.take_deaths(),
                std::array::from_fn(|index| index == slot && reset),
                "{case}"
            );
            assert_eq!(battle.take_deaths(), [false; ACTOR_SLOTS]);
        }
    }

    #[test]
    #[ignore = "requires PAL3_DEATH_UPDATE_ORACLE"]
    fn resource_update_matches_original_zero_hp_normalization() {
        use serde::Deserialize;

        #[derive(Deserialize)]
        struct Snapshot {
            current: [i32; 3],
            enabled: bool,
            removed: bool,
        }
        #[derive(Deserialize)]
        struct Case {
            slot: usize,
            current: [i32; 3],
            enabled: bool,
            removed: bool,
            result: Snapshot,
        }
        #[derive(Deserialize)]
        struct Oracle {
            cases: Vec<Case>,
        }
        let oracle: Oracle = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_DEATH_UPDATE_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        assert!(!oracle.cases.is_empty());
        for case in oracle.cases {
            let mut actors = std::array::from_fn(|_| None);
            let mut actor = actor();
            actor.vitals.maximum = Resources {
                hp: 100,
                qi: 100,
                mp: 100,
            };
            actor.vitals.current = Resources {
                hp: case.current[0],
                qi: case.current[1],
                mp: case.current[2],
            };
            actor.vitals.enabled = case.enabled;
            actor.vitals.removed = case.removed;
            actors[case.slot] = Some(actor);
            let mut battle = BattleState::new(actors, Opening::Normal, 1, 0);
            assert_eq!(
                battle.normalize_resources(),
                std::array::from_fn(|slot| {
                    slot == case.slot && case.enabled && !case.result.enabled
                })
            );
            let actor = battle.actor(case.slot).unwrap();
            assert_eq!(
                [
                    actor.vitals.current.hp,
                    actor.vitals.current.qi,
                    actor.vitals.current.mp
                ],
                case.result.current
            );
            assert_eq!(actor.vitals.enabled, case.result.enabled);
            assert_eq!(actor.vitals.removed, case.result.removed);
            assert_eq!(battle.normalize_resources(), [false; ACTOR_SLOTS]);
        }
    }

    #[test]
    fn hits_cancel_preparation_and_lethal_damage_resets_the_meter() {
        let mut actors = std::array::from_fn(|_| None);
        actors[0] = Some(actor());
        let mut enemy = actor();
        enemy.vitals.current.hp = 1;
        actors[5] = Some(enemy);
        let mut battle = BattleState::new(actors, Opening::Normal, 1, 200);
        battle.timeline_mut().begin_action(5, 35);
        let report = battle.resolve_physical(0, 5).unwrap();
        assert_eq!(report.outcome, AttackOutcome::Hit);
        assert_eq!(report.hp_change, -1);
        assert_eq!(battle.actor(5).unwrap().vitals.current.hp, 0);
        let meter = battle.timeline().meter(5).unwrap();
        assert_eq!((meter.ready, meter.action, meter.preparing), (0, 0, false));
    }

    #[test]
    fn reflection_redirects_damage_without_interrupting_or_charging_the_defender() {
        let mut actors = std::array::from_fn(|_| None);
        actors[0] = Some(actor());
        let mut enemy = actor();
        enemy.reflect = true;
        actors[5] = Some(enemy);
        let mut battle = BattleState::new(actors, Opening::Normal, 1, 200);
        battle.timeline_mut().begin_action(5, 35);
        let report = battle.resolve_physical(0, 5).unwrap();
        assert_eq!(report.outcome, AttackOutcome::Hit);
        assert!(report.reflected && report.hp_change < 0);
        assert_eq!(report.recipient, Some(0));
        assert_eq!(battle.actor(5).unwrap().vitals.current.hp, 10000);
        assert_eq!(battle.actor(5).unwrap().vitals.current.qi, 0);
        assert!(battle.timeline().meter(5).unwrap().preparing);
    }

    #[test]
    fn ordinary_on_hit_rng_uses_the_victim_not_other_party_members() {
        let mut actors = std::array::from_fn(|_| None);
        actors[0] = Some(actor());
        actors[5] = Some(actor());
        let mut baseline = BattleState::new(actors.clone(), Opening::Normal, 0, 200);
        let mut other = actor();
        other.level = 40;
        other.attributes.luck = 0;
        actors[1] = Some(other);
        let mut expanded = BattleState::new(actors, Opening::Normal, 0, 200);
        baseline.rng = CombatRng::new(0);
        expanded.rng = CombatRng::new(0);
        assert_eq!(
            baseline.resolve_physical(5, 0).unwrap(),
            expanded.resolve_physical(5, 0).unwrap()
        );
        assert_eq!(baseline.rng(), expanded.rng());
    }

    #[test]
    fn unsupported_equipment_on_either_participant_rejects_before_damage_or_rng() {
        for guarded in [0, 5] {
            let mut actors = std::array::from_fn(|_| None);
            actors[0] = Some(actor());
            actors[5] = Some(actor());
            actors[guarded].as_mut().unwrap().unsupported_equipment = true;
            let mut battle = BattleState::new(actors, Opening::PartyReady, 6, 200);
            let before = *battle.rng();
            assert_eq!(
                battle.resolve_physical(0, 5),
                Err(AttackError::UnsupportedEquipment)
            );
            assert_eq!(
                battle.resolve_physical(5, 0),
                Err(AttackError::UnsupportedEquipment)
            );
            assert_eq!(*battle.rng(), before);
            assert_eq!(battle.actor(0).unwrap().vitals.current.hp, 10000);
            assert_eq!(battle.actor(5).unwrap().vitals.current.hp, 10000);
        }
    }

    #[test]
    fn unsupported_weapon_proc_blocks_its_owner_attack_not_incoming_damage() {
        let mut actors = std::array::from_fn(|_| None);
        let mut party = actor();
        party.unsupported_weapon_on_hit = true;
        actors[0] = Some(party);
        actors[5] = Some(actor());
        let mut battle = BattleState::new(actors, Opening::PartyReady, 6, 200);
        let before = *battle.rng();
        assert_eq!(
            battle.resolve_physical(0, 5),
            Err(AttackError::UnsupportedOnHitEffect)
        );
        assert_eq!(*battle.rng(), before);
        assert!(battle.resolve_physical(5, 0).unwrap().hp_change < 0);
    }

    #[test]
    #[ignore = "requires PAL3_ATTACK_ORACLE"]
    fn full_original_physical_actions_match_resources_meter_effects_and_rng() {
        compare_native_attacks("PAL3_ATTACK_ORACLE", "cases");
    }

    #[test]
    #[ignore = "requires PAL3_THEFT_ORACLE"]
    fn full_original_theft_attacks_match_pools_publications_and_rng() {
        compare_native_attacks("PAL3_THEFT_ORACLE", "attacks");
    }

    fn compare_native_attacks(environment: &str, collection: &str) {
        use serde::Deserialize;
        #[derive(Deserialize)]
        struct ActorInput {
            level: i32,
            hp: i32,
            qi: i32,
            attack: i32,
            defense: i32,
            speed: i32,
            luck: i32,
            normal_attack: u32,
            qi_gain: i32,
            divisor: i32,
            reduced: bool,
            defending: bool,
            cannot_evade: bool,
            double_damage: bool,
            reflect: bool,
            barrier: bool,
            invulnerable: bool,
            removed: bool,
            money_shield: bool,
            counter: bool,
            critical_bonus: f32,
            elements: [u32; 5],
            enabled: bool,
            preparing: bool,
            #[serde(default)]
            weapon_on_hit_unsupported: bool,
        }
        #[derive(Deserialize)]
        struct Input {
            source: usize,
            target: usize,
            actors: [Option<ActorInput>; ACTOR_SLOTS],
            seed: u32,
            money: i32,
            #[serde(default)]
            chance: i32,
            #[serde(default)]
            pool: [i32; 3],
        }
        #[derive(Deserialize)]
        struct ActorResult {
            hp: i32,
            qi: i32,
            defending: bool,
            preparing: bool,
            ready: i32,
            action: i32,
        }
        #[derive(Deserialize)]
        struct ResultState {
            actors: [Option<ActorResult>; ACTOR_SLOTS],
            money: i32,
            seed: u32,
            draws: u32,
            critical: bool,
            evaded: bool,
            reflected: bool,
            missed: bool,
            blocked: bool,
            #[serde(default)]
            pool: [i32; 3],
            #[serde(default)]
            grants: Vec<(u32, i32)>,
            #[serde(default)]
            theft_called: bool,
        }
        #[derive(Deserialize)]
        struct Case {
            input: Input,
            result: ResultState,
        }
        let oracle: serde_json::Value =
            serde_json::from_slice(&std::fs::read(std::env::var(environment).unwrap()).unwrap())
                .unwrap();
        let cases: Vec<Case> = serde_json::from_value(oracle[collection].clone()).unwrap();
        assert!(!cases.is_empty());
        for (index, case) in cases.iter().enumerate() {
            let mut actors = std::array::from_fn(|slot| {
                case.input.actors[slot].as_ref().map(|a| {
                    let mut result = actor();
                    result.level = a.level;
                    result.attributes.attack = a.attack;
                    result.attributes.defense = a.defense;
                    result.attributes.speed = a.speed;
                    result.attributes.luck = a.luck;
                    result.vitals.current.hp = a.hp;
                    result.vitals.current.qi = a.qi;
                    result.normal_attack = a.normal_attack;
                    result.qi_gain = a.qi_gain;
                    result.hit_divisor = a.divisor;
                    result.reduced_pattern = a.reduced;
                    result.vitals.defending = a.defending;
                    result.cannot_evade = a.cannot_evade;
                    result.double_damage = a.double_damage;
                    result.reflect = a.reflect;
                    result.physical_barrier = a.barrier;
                    result.vitals.invulnerable = a.invulnerable;
                    result.vitals.removed = a.removed;
                    result.vitals.money_shield = a.money_shield;
                    result.counter = a.counter;
                    result.critical_bonus_percent = a.critical_bonus;
                    result.element_table = a.elements;
                    result.vitals.enabled = a.enabled;
                    result.unsupported_weapon_on_hit = a.weapon_on_hit_unsupported;
                    result
                })
            });
            actors[case.input.source]
                .as_mut()
                .unwrap()
                .steal_chance_percent = case.input.chance;
            let [money, item_id, item_count] = case.input.pool;
            actors[case.input.target].as_mut().unwrap().steal_pool = StealPool {
                money,
                item_id: item_id as u32,
                item_count,
            };
            let mut battle =
                BattleState::new(actors, Opening::Normal, case.input.seed, case.input.money);
            // The native action fixtures start after meter/weapon initialization.
            battle.rng = CombatRng::new(case.input.seed);
            for (slot, actor) in case.input.actors.iter().enumerate() {
                if let Some(actor) = actor {
                    battle.timeline.set_progress(
                        slot,
                        1000,
                        if actor.preparing { 500 } else { 0 },
                        actor.preparing,
                    );
                }
            }
            let report = battle
                .resolve_physical(case.input.source, case.input.target)
                .unwrap();
            assert_eq!(
                (
                    report.critical,
                    report.evaded,
                    report.reflected,
                    report.outcome == AttackOutcome::Miss,
                    report.outcome == AttackOutcome::Blocked
                ),
                (
                    case.result.critical,
                    case.result.evaded,
                    case.result.reflected,
                    case.result.missed,
                    case.result.blocked
                ),
                "rolls case {index}"
            );
            assert_eq!(
                (battle.money(), battle.rng().state(), battle.rng().draws()),
                (case.result.money, case.result.seed, case.result.draws),
                "RNG/money case {index}"
            );
            let pool = battle.actor(case.input.target).unwrap().steal_pool;
            assert_eq!(
                [pool.money, pool.item_id as i32, pool.item_count],
                case.result.pool,
                "loot pool {index}"
            );
            assert_eq!(
                report.theft.is_some(),
                case.result.theft_called,
                "theft call {index}"
            );
            assert_eq!(
                report
                    .theft
                    .and_then(|theft| theft.item)
                    .into_iter()
                    .collect::<Vec<_>>(),
                case.result.grants,
                "theft publication {index}"
            );
            for (slot, expected) in case.result.actors.iter().enumerate() {
                if let Some(expected) = expected {
                    let actual = battle.actor(slot).unwrap();
                    let meter = battle.timeline().meter(slot).unwrap();
                    assert_eq!(
                        (
                            actual.vitals.current.hp,
                            actual.vitals.current.qi,
                            actual.vitals.defending,
                            meter.preparing,
                            meter.ready,
                            meter.action
                        ),
                        (
                            expected.hp,
                            expected.qi,
                            expected.defending,
                            expected.preparing,
                            expected.ready,
                            expected.action
                        ),
                        "actor case {index}, slot {slot}"
                    );
                }
            }
        }
        eprintln!("Compared {} full native physical actions", cases.len());
    }
}
