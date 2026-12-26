use std::ops::Index;

use super::{
    ai::{AiError, EnemyAction, EnemyAiProfile},
    battle::{AttackError, AttackReport, BattleState, CombinedActionPlan, PhysicalAttackPacket},
    casting::{
        SpellAnimationSignals, SpellPresentation, SpellPresentationPlan, SpellPresentationSignals,
        SpellPresentationStep, SpellTiming, begin_preparation, enemy_cast_animation,
        enemy_spell_rank,
    },
    group_scheduler::{GroupRoot, next_generation},
    magic::{SpellError, SpellReport, SpellTargets},
    poison::PoisonTick,
    resources::ResourceNotice,
    timeline::{ACTOR_SLOTS, READY_THRESHOLD},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ActionId(u64);

impl ActionId {
    pub(super) fn task_owner(self) -> u64 {
        self.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AttackMarkers {
    pub primary: i32,
    pub secondary: i32,
}

impl AttackMarkers {
    // Original gbengine.dll 0x100277e0, stored by PAL3 0x509390/0x50939d.
    pub const NATIVE: Self = Self {
        primary: 0x776f726b,
        secondary: 0x6f726bce,
    };

    pub fn event_id(name: &str) -> Option<i32> {
        match name {
            "work" => Some(Self::NATIVE.primary),
            "work1" => Some(Self::NATIVE.secondary),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandError {
    Ai(AiError),
    Attack(AttackError),
    Spell(SpellError),
    NotReady,
    Busy,
    UnsupportedMultiHit,
    UnsupportedMagicSword,
    UnsupportedCombinedAction(u32),
    InvalidClock,
    UnknownAction,
    NotStarted,
    HitAlreadyConsumed,
    GuardAlreadyActivated,
    PresentationAlreadyCompleted,
    WrongCommand,
    NotActive,
    QueueFull,
    IdExhausted,
    InvalidSpellTiming,
    UnknownEffectLink,
    UnsupportedPresentation,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandEvent {
    Started {
        id: ActionId,
        source: usize,
        target: usize,
    },
    Cancelled {
        id: ActionId,
        reason: AttackError,
    },
    DefendStarted {
        id: ActionId,
        source: usize,
    },
    DefendEnded {
        id: ActionId,
        source: usize,
    },
    SpellPreparing {
        id: ActionId,
        source: usize,
        spell_id: u32,
    },
    SpellReady {
        id: ActionId,
        source: usize,
        spell_id: u32,
    },
    SpellCancelled {
        id: ActionId,
        reason: SpellCancelReason,
    },
    FleePreparing {
        id: ActionId,
        source: usize,
    },
    FleeReady {
        id: ActionId,
        source: usize,
    },
    FleeCancelled {
        id: ActionId,
        source: usize,
    },
    ItemReady {
        id: ActionId,
        source: usize,
    },
    ItemCancelled {
        id: ActionId,
        source: usize,
    },
    SkillReady {
        id: ActionId,
        source: usize,
    },
    SkillCancelled {
        id: ActionId,
        source: usize,
    },
    MagicSwordReady {
        id: ActionId,
        source: usize,
    },
    MagicSwordCancelled {
        id: ActionId,
        source: usize,
    },
    CombinedReady {
        id: ActionId,
        source: usize,
        combined_id: u32,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RootScanItem {
    Event(CommandEvent),
    Completed(ActionId),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpellCancelReason {
    EnemiesDefeated,
    Silenced,
    Interrupted,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CastingReport {
    pub presentation: SpellPresentationStep,
    pub effect: Option<SpellReport>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TurnGates {
    pub actor_idle: [bool; ACTOR_SLOTS],
    pub ui_open: bool,
    pub external_mode_allows_turns: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnError {
    UnsupportedActor(usize),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcceptedTurn {
    pub source: usize,
    pub processed: i32,
    pub poison: Vec<PoisonTick>,
    pub summoned: Option<(usize, u32)>,
    pub(super) escape_meter: Option<super::timeline::InitiativeMeter>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnReport {
    pub turns: Vec<AcceptedTurn>,
    pub round_limit_reached: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CommandKind {
    Attack,
    Defend,
    Spell,
    Flee,
    Item,
    Skill,
    MagicSword,
    Combined,
}

#[derive(Clone, Copy)]
struct PendingCombined {
    combined_id: u32,
    initial_target: Option<usize>,
}

#[derive(Clone, Copy)]
struct PendingItem {
    item_id: u32,
    targets: SpellTargets,
}

#[derive(Clone, Copy)]
struct PendingSkill {
    skill_id: u32,
    targets: SpellTargets,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FleePhase {
    Preparing,
    ExecQueued,
    Ready,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SpellPhase {
    Preparing,
    CastQueued,
    Ready,
    GroupFinished,
}

#[derive(Clone, Copy)]
struct PendingSpell {
    profile: Option<EnemyAiProfile>,
    spell_id: u32,
    rank: u8,
    targets: SpellTargets,
    phase: SpellPhase,
    presentation: Option<SpellPresentation>,
}

#[derive(Clone, Copy)]
struct PendingCommand {
    id: ActionId,
    source: usize,
    target: usize,
    started: bool,
    hit_consumed: bool,
    kind: CommandKind,
    captured_turn: i32,
    presentation_done: bool,
    markers: Option<AttackMarkers>,
    attack_targets: [bool; ACTOR_SLOTS],
    consumed_markers: u8,
    spell: Option<PendingSpell>,
    flee: Option<FleePhase>,
    item: Option<PendingItem>,
    skill: Option<PendingSkill>,
    combined: Option<PendingCombined>,
}

#[derive(Clone, Copy, Default)]
struct CommandSlot {
    generation: Option<u32>,
    command: Option<PendingCommand>,
}

struct CommandQueue {
    slots: Vec<CommandSlot>,
    generation: u32,
    player_manager_slot: usize,
    unsupported_modal: bool,
}

impl CommandQueue {
    fn new() -> Self {
        let mut queue = Self {
            slots: vec![CommandSlot::default(); 1024],
            generation: 0,
            player_manager_slot: 1,
            unsupported_modal: false,
        };
        // Entry513eb0 registers manager513840 before retiring its own slot0.
        next_generation(&mut queue.generation);
        queue.slots[1].generation = Some(next_generation(&mut queue.generation));
        queue
    }

    fn len(&self) -> usize {
        self.slots.len()
    }

    fn iter(&self) -> impl Iterator<Item = &Option<PendingCommand>> {
        self.slots.iter().map(|slot| &slot.command)
    }

    fn free_slot(&self) -> Option<usize> {
        self.slots.iter().position(|slot| slot.generation.is_none())
    }

    fn set(&mut self, slot: usize, command: Option<PendingCommand>) {
        assert_ne!(slot, self.player_manager_slot);
        if command.is_some() {
            assert!(self.slots[slot].generation.is_none() || self.slots[slot].command.is_some());
            if self.slots[slot].generation.is_none() {
                self.slots[slot].generation = Some(next_generation(&mut self.generation));
            }
            self.slots[slot].command = command;
        } else {
            self.slots[slot] = CommandSlot::default();
        }
    }

    fn command_mut(&mut self, slot: usize) -> &mut PendingCommand {
        self.slots[slot].command.as_mut().unwrap()
    }

    fn register_overload(&mut self) {
        self.unsupported_modal = true;
        if let Some(slot) = self.free_slot() {
            self.slots[slot].generation = Some(next_generation(&mut self.generation));
        }
    }

    #[cfg(test)]
    fn set_player_manager_slot(&mut self, slot: usize) {
        self.slots.swap(self.player_manager_slot, slot);
        self.player_manager_slot = slot;
    }

    #[cfg(test)]
    fn fill(&mut self, command: Option<PendingCommand>) {
        for slot in 0..self.len() {
            if slot != self.player_manager_slot {
                self.set(slot, command);
            }
        }
    }
}

impl Index<usize> for CommandQueue {
    type Output = Option<PendingCommand>;

    fn index(&self, slot: usize) -> &Self::Output {
        &self.slots[slot].command
    }
}

/// Command flow driven by native meter phases and explicit presentation signals.
pub struct BattleCommands {
    battle: BattleState,
    queue: CommandQueue,
    next_id: u64,
    active: bool,
    processed_turns: [i32; ACTOR_SLOTS],
    rounds: i32,
    max_rounds: i32,
    selection_source: Option<usize>,
}

impl GroupRoot for CommandQueue {
    fn generation(&mut self) -> &mut u32 {
        &mut self.generation
    }

    fn overload(&mut self) {
        self.register_overload();
    }
}

impl GroupRoot for BattleCommands {
    fn generation(&mut self) -> &mut u32 {
        self.queue.generation()
    }

    fn overload(&mut self) {
        self.queue.overload();
    }
}

impl BattleCommands {
    pub fn new(battle: BattleState) -> Self {
        Self {
            battle,
            queue: CommandQueue::new(),
            next_id: 0,
            active: true,
            processed_turns: [0; ACTOR_SLOTS],
            rounds: 0,
            max_rounds: i32::MAX,
            selection_source: None,
        }
    }

    pub fn battle(&self) -> &BattleState {
        &self.battle
    }

    pub(super) fn battle_mut(&mut self) -> &mut BattleState {
        &mut self.battle
    }

    /// Native `0x5136d0`: cancels any queued/active command owned by `slot`
    /// (used when boss `738` transforms in-place into `739`).
    pub(super) fn cancel_actor_commands(&mut self, slot: usize) {
        for idx in 0..self.queue.len() {
            if self
                .queue
                .iter()
                .nth(idx)
                .and_then(Option::as_ref)
                .is_some_and(|cmd| cmd.source == slot)
            {
                self.queue.set(idx, None);
            }
        }
        if self.selection_source == Some(slot) {
            self.selection_source = None;
        }
        self.battle.timeline_mut().hold_actor(slot, false);
        self.battle.timeline_mut().reset_progress(slot);
    }

    #[cfg(test)]
    pub(super) fn set_player_manager_slot_for_test(&mut self, slot: usize) {
        assert!(slot < self.queue.len());
        self.queue.set_player_manager_slot(slot);
    }

    #[cfg(test)]
    pub(super) fn set_command_slot_for_test(&mut self, id: ActionId, slot: usize) {
        let current = self.find(id).unwrap();
        assert_ne!(slot, self.queue.player_manager_slot);
        assert!(current == slot || self.queue.slots[slot].generation.is_none());
        self.queue.slots.swap(current, slot);
    }

    #[cfg(test)]
    pub(super) fn battle_mut_for_test(&mut self) -> &mut BattleState {
        &mut self.battle
    }

    pub(super) fn normalize_resources(&mut self) -> [bool; ACTOR_SLOTS] {
        self.battle.normalize_resources()
    }

    pub(super) fn clear_victory_invulnerability(&mut self) {
        self.battle.clear_victory_invulnerability();
    }

    pub(super) fn take_deaths(&mut self) -> [bool; ACTOR_SLOTS] {
        self.battle.take_deaths()
    }

    pub(super) fn melee_presentation_slots(
        &self,
        id: ActionId,
    ) -> Result<(usize, usize), CommandError> {
        let command = self.queue[self.find(id)?].unwrap();
        if command.kind != CommandKind::Attack || command.markers != Some(AttackMarkers::NATIVE) {
            return Err(CommandError::WrongCommand);
        }
        if !command.started {
            return Err(CommandError::NotStarted);
        }
        Ok((command.source, command.target))
    }

    pub fn set_running(&mut self, running: bool) {
        self.battle.timeline_mut().set_running(running);
    }

    pub fn set_paused(&mut self, paused: bool) {
        self.battle.timeline_mut().set_paused(paused);
    }

    /// Native battle mode 2; distinct from pausing or stopping the meter clock.
    pub fn set_active(&mut self, active: bool) {
        self.active = active;
    }

    pub(super) fn set_selection_source(&mut self, source: Option<usize>) -> bool {
        if self.selection_source == source {
            if let Some(source) = source.filter(|&slot| {
                !self.battle.actor(slot).is_some_and(|actor| {
                    actor.vitals.enabled && !actor.vitals.removed && actor.vitals.current.hp > 0
                })
            }) {
                self.battle.timeline_mut().hold_actor(source, false);
            }
            return true;
        }
        if source
            .is_some_and(|source| source >= 5 || !self.ready_actors().any(|slot| slot == source))
        {
            return false;
        }
        if let Some(previous) = self.selection_source {
            // Native deactivation retains the hold for the queued action;
            // final cancellation releases it instead.
            if !self.source_busy(previous) {
                self.battle.timeline_mut().hold_actor(previous, false);
            }
        }
        self.selection_source = source;
        if let Some(source) = source {
            self.battle.timeline_mut().hold_actor(source, true);
        }
        true
    }

    pub fn ready_actors(&self) -> impl Iterator<Item = usize> + '_ {
        (0..ACTOR_SLOTS).filter(|&source| {
            self.active
                && self.battle.actor(source).is_some_and(|actor| {
                    actor.vitals.enabled && !actor.vitals.removed && actor.vitals.current.hp > 0
                })
                && self.battle.timeline().meter(source).is_some_and(|meter| {
                    meter.ready >= READY_THRESHOLD
                        && !meter.preparing
                        && (!meter.held() || self.selection_source == Some(source))
                })
                && !self.source_busy(source)
        })
    }

    pub fn queue_attack(&mut self, source: usize, target: usize) -> Result<ActionId, CommandError> {
        self.queue_attack_internal(source, target, None)
    }

    /// Markers are native actor+0x19f8/0x19fc action-event IDs, not frame
    /// indices, durations or a guessed hit count.
    pub fn queue_attack_with_markers(
        &mut self,
        source: usize,
        target: usize,
        markers: AttackMarkers,
    ) -> Result<ActionId, CommandError> {
        self.queue_attack_internal(source, target, Some(markers))
    }

    fn queue_attack_internal(
        &mut self,
        source: usize,
        target: usize,
        markers: Option<AttackMarkers>,
    ) -> Result<ActionId, CommandError> {
        self.validate_attack_command(source, target, markers)?;
        let id = self.insert_command(source, target, CommandKind::Attack)?;
        let slot = self.find(id)?;
        let mask = self.battle.physical_attack_mask(source, target);
        let command = self.queue.command_mut(slot);
        command.markers = markers;
        command.attack_targets = mask;
        Ok(id)
    }

    pub(super) fn validate_attack_command(
        &self,
        source: usize,
        target: usize,
        markers: Option<AttackMarkers>,
    ) -> Result<(), CommandError> {
        if !self.active {
            return Err(CommandError::NotActive);
        }
        self.battle
            .validate_physical(source, target)
            .map_err(CommandError::Attack)?;
        if !self.battle.actor(target).unwrap().vitals.enabled
            || !self.battle.can_attack_back_role(source, target)
        {
            return Err(CommandError::Attack(AttackError::InvalidTarget));
        }
        let actor = self.battle.actor(source).unwrap();
        if markers.is_none() && source < 5 && actor.hit_divisor > 1 {
            return Err(CommandError::UnsupportedMultiHit);
        }
        if markers.is_some() {
            if actor.magic_sword && actor.magic_sword_charge.is_none() {
                return Err(CommandError::UnsupportedMagicSword);
            }
            // Seven is the maximum divisor in the shipped weapon catalog.
            if source == 2 && actor.hit_divisor > 7 {
                return Err(CommandError::UnsupportedMultiHit);
            }
        }
        if self.source_busy(source) {
            return Err(CommandError::Busy);
        }
        let meter = self.battle.timeline().meter(source).unwrap();
        if meter.ready < READY_THRESHOLD
            || meter.preparing
            || (meter.held() && self.selection_source != Some(source))
        {
            return Err(CommandError::NotReady);
        }
        Ok(())
    }

    pub fn queue_defend(&mut self, source: usize) -> Result<ActionId, CommandError> {
        if !self.active {
            return Err(CommandError::NotActive);
        }
        self.validate_defend(source).map_err(CommandError::Attack)?;
        if self.source_busy(source) {
            return Err(CommandError::Busy);
        }
        if !self.ready_actors().any(|slot| slot == source) {
            return Err(CommandError::NotReady);
        }
        self.insert_command(source, source, CommandKind::Defend)
    }

    pub fn set_actor_ai(&mut self, slot: usize, ai: super::battle::PlayerAiStrategy) -> bool {
        self.battle.set_actor_ai(slot, ai)
    }

    pub fn cancel_all_party_ai(&mut self) -> bool {
        self.battle.cancel_all_party_ai()
    }

    /// Native `0x513ab8` (`0x4db750(slot, 0, 0, 0)`): resets a ready incapacitated actor's
    /// ATB meter after its turn-boundary status timers have ticked.
    pub(super) fn skip_incapacitated_turn(&mut self, slot: usize) {
        self.battle.timeline_mut().reset_progress(slot);
    }

    /// Native 0x4df3d0 (`CanLineup`): allowed when no living party member has a queued/active command.
    pub fn can_lineup(&self) -> bool {
        (0..5).all(|slot| {
            !self
                .battle
                .actor(slot)
                .is_some_and(|actor| actor.vitals.current.hp > 0 && self.source_busy(slot))
        })
    }

    pub fn swap_party_formation(&mut self, slot: usize, target_formation: i32) -> bool {
        self.can_lineup() && self.battle.swap_party_formation(slot, target_formation)
    }

    pub fn can_open_protect(&self, source: usize) -> bool {
        self.battle.can_open_protect(source)
    }

    pub fn protect_target(&self) -> Option<usize> {
        self.battle.protect_target()
    }

    pub fn set_protect_target(&mut self, target: Option<usize>) -> bool {
        self.battle.set_protect_target(target)
    }

    /// Native 0x4dcaff -> 0x515200 command-wheel Flee.
    pub fn queue_flee(&mut self, source: usize) -> Result<ActionId, CommandError> {
        if !self.active {
            return Err(CommandError::NotActive);
        }
        self.validate_defend(source).map_err(CommandError::Attack)?;
        if self.source_busy(source) {
            return Err(CommandError::Busy);
        }
        if !self.ready_actors().any(|slot| slot == source) {
            return Err(CommandError::NotReady);
        }
        let id = self.insert_command(source, source, CommandKind::Flee)?;
        let slot = self.find(id)?;
        self.queue.command_mut(slot).flee = Some(FleePhase::Preparing);
        Ok(id)
    }

    /// Native 0x4dd340 (`ProcItemList`) -> 0x4f2750 (`ApplyItem`) command submission.
    pub fn queue_player_item(
        &mut self,
        source: usize,
        item_id: u32,
        targets: SpellTargets,
        inventory: &crate::openpal3::states::inventory::InventoryState,
        data: &crate::openpal3::loaders::stats::StatsData,
    ) -> Result<ActionId, CommandError> {
        if !self.active {
            return Err(CommandError::NotActive);
        }
        self.battle
            .validate_player_item(source, item_id, targets, inventory, data)
            .map_err(CommandError::Spell)?;
        if self.source_busy(source) {
            return Err(CommandError::Busy);
        }
        if !self.ready_actors().any(|slot| slot == source) {
            return Err(CommandError::NotReady);
        }
        let target = match targets {
            SpellTargets::Single(target) => target,
            SpellTargets::Group(mask) => {
                mask.iter().position(|&selected| selected).unwrap_or(source)
            }
        };
        let id = self.insert_command(source, target, CommandKind::Item)?;
        let slot = self.find(id)?;
        self.queue.command_mut(slot).item = Some(PendingItem { item_id, targets });
        Ok(id)
    }

    pub fn resolve_player_item_command(
        &mut self,
        id: ActionId,
        inventory: &mut crate::openpal3::states::inventory::InventoryState,
        data: &crate::openpal3::loaders::stats::StatsData,
    ) -> Result<super::battle::ItemReport, CommandError> {
        self.resolve_player_item_command_with_notices(
            id,
            inventory,
            data,
            [true; ACTOR_SLOTS],
            |_, _, _| false,
        )
    }

    pub(super) fn resolve_player_item_command_with_notices(
        &mut self,
        id: ActionId,
        inventory: &mut crate::openpal3::states::inventory::InventoryState,
        data: &crate::openpal3::loaders::stats::StatsData,
        visible: [bool; ACTOR_SLOTS],
        mut publish: impl FnMut(&mut dyn GroupRoot, usize, ResourceNotice) -> bool,
    ) -> Result<super::battle::ItemReport, CommandError> {
        let slot = self.find(id)?;
        let command = self.queue[slot].unwrap();
        if command.kind != CommandKind::Item {
            return Err(CommandError::WrongCommand);
        }
        let pending = command.item.ok_or(CommandError::WrongCommand)?;
        let queue = &mut self.queue;
        let report = self
            .battle
            .resolve_player_item_with_notices(
                command.source,
                pending.item_id,
                pending.targets,
                inventory,
                data,
                visible,
                |target, notice| publish(queue, target, notice),
            )
            .map_err(CommandError::Spell)?;
        self.battle.timeline_mut().reset_progress(command.source);
        self.battle.timeline_mut().hold_actor(command.source, false);
        self.queue.set(slot, None);
        Ok(report)
    }

    /// Native 0x4dcd40 (`ProcSkillList`) -> 0x4f1420 (`ExecuteSkill`) command submission.
    pub fn queue_player_skill(
        &mut self,
        source: usize,
        skill_id: u32,
        targets: SpellTargets,
        inventory: Option<&crate::openpal3::states::inventory::InventoryState>,
        data: &crate::openpal3::loaders::stats::StatsData,
    ) -> Result<ActionId, CommandError> {
        if !self.active {
            return Err(CommandError::NotActive);
        }
        self.battle
            .validate_player_skill(source, skill_id, targets, inventory, data)
            .map_err(CommandError::Spell)?;
        if self.source_busy(source) {
            return Err(CommandError::Busy);
        }
        if !self.ready_actors().any(|slot| slot == source) {
            return Err(CommandError::NotReady);
        }
        let target = match targets {
            SpellTargets::Single(target) => target,
            SpellTargets::Group(mask) => {
                mask.iter().position(|&selected| selected).unwrap_or(source)
            }
        };
        let id = self.insert_command(source, target, CommandKind::Skill)?;
        self.battle.bind_combined_actions(data);
        let slot = self.find(id)?;
        self.queue.command_mut(slot).skill = Some(PendingSkill { skill_id, targets });
        Ok(id)
    }

    pub fn resolve_combined_action_command(
        &mut self,
        id: ActionId,
        data: &crate::openpal3::loaders::stats::StatsData,
    ) -> Result<super::battle::CombinedActionReport, CommandError> {
        let plan = self.plan_combined_action_command(id, data)?;
        self.apply_combined_action_command(id, plan, [true; ACTOR_SLOTS], |_, _, _| false)
    }

    pub(super) fn plan_combined_action_command(
        &self,
        id: ActionId,
        data: &crate::openpal3::loaders::stats::StatsData,
    ) -> Result<CombinedActionPlan, CommandError> {
        let command = self.queue[self.find(id)?].unwrap();
        if command.kind != CommandKind::Combined {
            return Err(CommandError::WrongCommand);
        }
        if !command.started {
            return Err(CommandError::NotStarted);
        }
        let pending = command.combined.ok_or(CommandError::WrongCommand)?;
        self.battle
            .plan_combined_action(pending.combined_id, pending.initial_target, data)
            .map_err(CommandError::Spell)
    }

    pub(super) fn apply_combined_action_command(
        &mut self,
        id: ActionId,
        plan: CombinedActionPlan,
        visible: [bool; ACTOR_SLOTS],
        mut publish: impl FnMut(&mut dyn GroupRoot, usize, ResourceNotice) -> bool,
    ) -> Result<super::battle::CombinedActionReport, CommandError> {
        let slot = self.find(id)?;
        let command = self.queue[slot].unwrap();
        if command.kind != CommandKind::Combined || !command.started {
            return Err(CommandError::WrongCommand);
        }
        let queue = &mut self.queue;
        let report = self.battle.apply_combined_action(
            command.source,
            plan,
            visible,
            &mut |target, notice| publish(queue, target, notice),
        );
        self.battle.timeline_mut().reset_progress(command.source);
        self.battle.timeline_mut().hold_actor(command.source, false);
        self.queue.set(slot, None);
        Ok(report)
    }

    pub fn resolve_player_skill_command(
        &mut self,
        id: ActionId,
        inventory: Option<&crate::openpal3::states::inventory::InventoryState>,
        data: &crate::openpal3::loaders::stats::StatsData,
    ) -> Result<super::battle::SkillReport, CommandError> {
        self.resolve_player_skill_command_with_notices(
            id,
            inventory,
            data,
            [true; ACTOR_SLOTS],
            |_, _, _| false,
        )
    }

    pub(super) fn resolve_player_skill_command_with_notices(
        &mut self,
        id: ActionId,
        inventory: Option<&crate::openpal3::states::inventory::InventoryState>,
        data: &crate::openpal3::loaders::stats::StatsData,
        visible: [bool; ACTOR_SLOTS],
        mut publish: impl FnMut(&mut dyn GroupRoot, usize, ResourceNotice) -> bool,
    ) -> Result<super::battle::SkillReport, CommandError> {
        let slot = self.find(id)?;
        let command = self.queue[slot].unwrap();
        if command.kind != CommandKind::Skill {
            return Err(CommandError::WrongCommand);
        }
        let pending = command.skill.ok_or(CommandError::WrongCommand)?;
        let queue = &mut self.queue;
        let report = self
            .battle
            .resolve_player_skill_with_notices(
                command.source,
                pending.skill_id,
                pending.targets,
                inventory,
                data,
                visible,
                |target, notice| publish(queue, target, notice),
            )
            .map_err(CommandError::Spell)?;
        self.battle.timeline_mut().reset_progress(command.source);
        self.battle.timeline_mut().hold_actor(command.source, false);
        self.queue.set(slot, None);
        Ok(report)
    }

    /// Native 0x4dc997 (`0x10d`) -> 0x514610 -> 0x4f1b20 (`CalculateMagicSword`) command submission.
    pub fn queue_magic_sword(
        &mut self,
        source: usize,
        data: &crate::openpal3::loaders::stats::StatsData,
    ) -> Result<ActionId, CommandError> {
        if !self.active {
            return Err(CommandError::NotActive);
        }
        let (spell_id, targets, selected) = self
            .battle
            .validate_magic_sword(source, data)
            .map_err(CommandError::Spell)?;
        if self.source_busy(source) {
            return Err(CommandError::Busy);
        }
        if !self.ready_actors().any(|slot| slot == source) {
            return Err(CommandError::NotReady);
        }
        let target = selected[0];
        let id = self.insert_command(source, target, CommandKind::MagicSword)?;
        let slot = self.find(id)?;
        self.queue.command_mut(slot).skill = Some(PendingSkill {
            skill_id: spell_id,
            targets,
        });
        Ok(id)
    }

    pub fn resolve_magic_sword_command(
        &mut self,
        id: ActionId,
        data: &crate::openpal3::loaders::stats::StatsData,
    ) -> Result<super::battle::SkillReport, CommandError> {
        self.resolve_magic_sword_command_with_notices(id, data, [true; ACTOR_SLOTS], |_, _, _| {
            false
        })
    }

    pub(super) fn resolve_magic_sword_command_with_notices(
        &mut self,
        id: ActionId,
        data: &crate::openpal3::loaders::stats::StatsData,
        visible: [bool; ACTOR_SLOTS],
        mut publish: impl FnMut(&mut dyn GroupRoot, usize, ResourceNotice) -> bool,
    ) -> Result<super::battle::SkillReport, CommandError> {
        let slot = self.find(id)?;
        let command = self.queue[slot].unwrap();
        if command.kind != CommandKind::MagicSword {
            return Err(CommandError::WrongCommand);
        }
        let captured = if self.battle.game() == crate::GameType::PAL3 {
            let Some(PendingSkill {
                skill_id,
                targets: SpellTargets::Group(mask),
            }) = command.skill
            else {
                return Err(CommandError::WrongCommand);
            };
            Some((skill_id, mask))
        } else {
            None
        };
        let queue = &mut self.queue;
        let report = self
            .battle
            .resolve_magic_sword_with_notices(
                command.source,
                captured,
                data,
                visible,
                |target, notice| publish(queue, target, notice),
            )
            .map_err(CommandError::Spell)?;
        self.battle.timeline_mut().reset_progress(command.source);
        self.battle.timeline_mut().hold_actor(command.source, false);
        self.queue.set(slot, None);
        Ok(report)
    }

    pub fn queue_enemy_spell(
        &mut self,
        source: usize,
        profile: &EnemyAiProfile,
        spell_id: u32,
        targets: SpellTargets,
        data: &crate::openpal3::loaders::stats::StatsData,
    ) -> Result<ActionId, CommandError> {
        if !self.active {
            return Err(CommandError::NotActive);
        }
        self.battle
            .validate_enemy_spell(source, profile, spell_id, targets, data, true)
            .map_err(CommandError::Spell)?;
        let rank =
            enemy_spell_rank(data, profile.role_id, spell_id).map_err(CommandError::Spell)?;
        self.insert_spell(source, Some(*profile), spell_id, rank, targets)
    }

    pub fn queue_player_spell(
        &mut self,
        source: usize,
        spell_id: u32,
        targets: SpellTargets,
        data: &crate::openpal3::loaders::stats::StatsData,
    ) -> Result<ActionId, CommandError> {
        self.validate_player_spell_command(source, spell_id, targets, data)?;
        self.insert_player_spell(source, spell_id, targets, data)
    }

    pub(super) fn queue_player_spell_packet(
        &mut self,
        source: usize,
        spell_id: u32,
        targets: SpellTargets,
        data: &crate::openpal3::loaders::stats::StatsData,
    ) -> Result<ActionId, CommandError> {
        self.validate_player_spell_packet(source, spell_id, targets, data)?;
        self.insert_player_spell(source, spell_id, targets, data)
    }

    fn insert_player_spell(
        &mut self,
        source: usize,
        spell_id: u32,
        targets: SpellTargets,
        data: &crate::openpal3::loaders::stats::StatsData,
    ) -> Result<ActionId, CommandError> {
        let rank = self
            .battle
            .party_magic()
            .unwrap()
            .progress(source as i32, spell_id)
            .unwrap()
            .level
            .saturating_add(1);
        let id = self.insert_spell(source, None, spell_id, rank, targets)?;
        self.battle.bind_combined_actions(data);
        Ok(id)
    }

    pub(super) fn validate_player_spell_command(
        &self,
        source: usize,
        spell_id: u32,
        targets: SpellTargets,
        data: &crate::openpal3::loaders::stats::StatsData,
    ) -> Result<(), CommandError> {
        if !self.active {
            return Err(CommandError::NotActive);
        }
        self.battle
            .validate_player_spell(source, spell_id, targets, data, true)
            .map_err(CommandError::Spell)?;
        self.validate_player_spell_owner(source, spell_id, data)
    }

    pub(super) fn validate_player_spell_packet(
        &self,
        source: usize,
        spell_id: u32,
        targets: SpellTargets,
        data: &crate::openpal3::loaders::stats::StatsData,
    ) -> Result<(), CommandError> {
        if !self.active {
            return Err(CommandError::NotActive);
        }
        self.battle
            .validate_player_spell_packet(source, spell_id, targets, data)
            .map_err(CommandError::Spell)?;
        self.validate_player_spell_owner(source, spell_id, data)
    }

    fn validate_player_spell_owner(
        &self,
        source: usize,
        _spell_id: u32,
        _data: &crate::openpal3::loaders::stats::StatsData,
    ) -> Result<(), CommandError> {
        if self.source_busy(source) {
            return Err(CommandError::Busy);
        }
        if !self.ready_actors().any(|slot| slot == source) {
            return Err(CommandError::NotReady);
        }
        Ok(())
    }

    fn insert_spell(
        &mut self,
        source: usize,
        profile: Option<EnemyAiProfile>,
        spell_id: u32,
        rank: u8,
        targets: SpellTargets,
    ) -> Result<ActionId, CommandError> {
        if self.source_busy(source) {
            return Err(CommandError::Busy);
        }
        if !self.ready_actors().any(|slot| slot == source) {
            return Err(CommandError::NotReady);
        }
        let id = self.insert_command(source, source, CommandKind::Spell)?;
        let slot = self.find(id)?;
        self.queue.command_mut(slot).spell = Some(PendingSpell {
            profile,
            spell_id,
            rank,
            targets,
            phase: SpellPhase::Preparing,
            presentation: None,
        });
        Ok(id)
    }

    pub fn queue_enemy_offensive_with_rest(
        &mut self,
        source: usize,
        profile: &EnemyAiProfile,
        at_rest: [bool; ACTOR_SLOTS],
        data: &crate::openpal3::loaders::stats::StatsData,
    ) -> Result<Option<ActionId>, CommandError> {
        self.queue_enemy_offensive_with_markers(source, profile, at_rest, data, None)
    }

    pub(super) fn queue_enemy_offensive_with_markers(
        &mut self,
        source: usize,
        profile: &EnemyAiProfile,
        at_rest: [bool; ACTOR_SLOTS],
        data: &crate::openpal3::loaders::stats::StatsData,
        markers: Option<AttackMarkers>,
    ) -> Result<Option<ActionId>, CommandError> {
        if !self.active {
            return Err(CommandError::NotActive);
        }
        if self.source_busy(source) {
            return Err(CommandError::Busy);
        }
        if !self.ready_actors().any(|slot| slot == source) {
            return Err(CommandError::NotReady);
        }
        let choice = self
            .battle
            .choose_enemy_offensive_action(source, profile, at_rest, data)
            .map_err(CommandError::Ai)?;
        match choice {
            Some(EnemyAction::Physical { target }) => self
                .queue_attack_internal(source, target, markers)
                .map(Some),
            Some(EnemyAction::Spell { spell_id, target }) => {
                let targets = target.map_or_else(
                    || {
                        let ally_group = data
                            .magic(spell_id)
                            .is_some_and(|spell| spell.target_mode == 2);
                        SpellTargets::Group(std::array::from_fn(|slot| {
                            (if ally_group { slot >= 5 } else { slot < 5 })
                                && self.battle.actor(slot).is_some_and(|a| a.vitals.enabled)
                        }))
                    },
                    SpellTargets::Single,
                );
                self.queue_enemy_spell(source, profile, spell_id, targets, data)
                    .map(Some)
            }
            None => Ok(None),
        }
    }

    pub fn queue_enemy_physical(
        &mut self,
        source: usize,
        profile: &EnemyAiProfile,
    ) -> Result<Option<ActionId>, CommandError> {
        if !self.active {
            return Err(CommandError::NotActive);
        }
        if self.source_busy(source) {
            return Err(CommandError::Busy);
        }
        if !self.ready_actors().any(|slot| slot == source) {
            return Err(CommandError::NotReady);
        }
        if self
            .queue
            .iter()
            .flatten()
            .any(|command| command.started && !command.presentation_done)
        {
            return Err(CommandError::Ai(AiError::UnsupportedPresentation));
        }
        self.queue_enemy_physical_with_rest(source, profile, [true; ACTOR_SLOTS])
    }

    /// Rest predicates must come from current actor positions, not queue/busy flags.
    pub fn queue_enemy_physical_with_rest(
        &mut self,
        source: usize,
        profile: &EnemyAiProfile,
        at_rest: [bool; ACTOR_SLOTS],
    ) -> Result<Option<ActionId>, CommandError> {
        self.queue_enemy_physical_with_markers(source, profile, at_rest, None)
    }

    pub(super) fn queue_enemy_physical_with_markers(
        &mut self,
        source: usize,
        profile: &EnemyAiProfile,
        at_rest: [bool; ACTOR_SLOTS],
        markers: Option<AttackMarkers>,
    ) -> Result<Option<ActionId>, CommandError> {
        if !self.active {
            return Err(CommandError::NotActive);
        }
        if self.source_busy(source) {
            return Err(CommandError::Busy);
        }
        if !self.ready_actors().any(|slot| slot == source) {
            return Err(CommandError::NotReady);
        }
        let choice = self
            .battle
            .choose_enemy_physical_with_rest(source, profile, at_rest)
            .map_err(CommandError::Ai)?;
        choice
            .map(|target| self.queue_attack_internal(source, target, markers))
            .transpose()
    }

    /// Native command handlers run before the meter update (0x513060).
    /// Starting melee holds the actor and clears both meters (0x513fd0).
    pub fn advance_to(&mut self, now: f32) -> Result<Vec<CommandEvent>, CommandError> {
        self.advance_to_with_turns(now, self.processed_turns)
    }

    /// Host snapshots of native actor+0x590, NOT meter readiness-crossing counts.
    /// Full status/turn processing and its idle/UI/round-limit gates are separate.
    pub fn advance_to_with_turns(
        &mut self,
        now: f32,
        processed_turns: [i32; ACTOR_SLOTS],
    ) -> Result<Vec<CommandEvent>, CommandError> {
        self.advance_to_with_casting_signals(now, processed_turns, [false; ACTOR_SLOTS])
    }

    /// Silence is the host's actual native condition-15 snapshot, not an
    /// animation completion flag. Unsupported general status timing is separate.
    pub fn advance_to_with_casting_signals(
        &mut self,
        now: f32,
        processed_turns: [i32; ACTOR_SLOTS],
        silenced: [bool; ACTOR_SLOTS],
    ) -> Result<Vec<CommandEvent>, CommandError> {
        if !now.is_finite() || now < self.battle.timeline().time() {
            return Err(CommandError::InvalidClock);
        }
        self.processed_turns = processed_turns;
        let items = self.advance_slots_items(now, 0..self.queue.len(), silenced)?;
        self.advance_timeline(now);
        Ok(items
            .into_iter()
            .filter_map(|item| match item {
                RootScanItem::Event(event) => Some(event),
                RootScanItem::Completed(_) => None,
            })
            .collect())
    }

    #[cfg(test)]
    pub(super) fn advance_before_player_manager(
        &mut self,
        now: f32,
    ) -> Result<Vec<CommandEvent>, CommandError> {
        Ok(self
            .advance_before_player_manager_items(now)?
            .into_iter()
            .filter_map(|item| match item {
                RootScanItem::Event(event) => Some(event),
                RootScanItem::Completed(_) => None,
            })
            .collect())
    }

    #[cfg(test)]
    pub(super) fn advance_after_player_manager(
        &mut self,
        now: f32,
    ) -> Result<Vec<CommandEvent>, CommandError> {
        Ok(self
            .advance_after_player_manager_items(now)?
            .into_iter()
            .filter_map(|item| match item {
                RootScanItem::Event(event) => Some(event),
                RootScanItem::Completed(_) => None,
            })
            .collect())
    }

    pub(super) fn advance_before_player_manager_items(
        &mut self,
        now: f32,
    ) -> Result<Vec<RootScanItem>, CommandError> {
        self.advance_slots_items(now, 0..self.queue.player_manager_slot, [false; ACTOR_SLOTS])
    }

    pub(super) fn advance_after_player_manager_items(
        &mut self,
        now: f32,
    ) -> Result<Vec<RootScanItem>, CommandError> {
        let items = self.advance_slots_items(
            now,
            self.queue.player_manager_slot + 1..self.queue.len(),
            [false; ACTOR_SLOTS],
        )?;
        self.advance_timeline(now);
        Ok(items)
    }

    fn advance_slots_items(
        &mut self,
        now: f32,
        slots: std::ops::Range<usize>,
        silenced: [bool; ACTOR_SLOTS],
    ) -> Result<Vec<RootScanItem>, CommandError> {
        if !now.is_finite() || now < self.battle.timeline().time() {
            return Err(CommandError::InvalidClock);
        }
        if self.queue.unsupported_modal {
            return Err(CommandError::UnsupportedPresentation);
        }
        let mut items = vec![];
        for slot in slots {
            let Some(mut command) = self.queue[slot] else {
                continue;
            };
            if command.kind == CommandKind::Spell {
                let spell_silenced = silenced[command.source]
                    || self
                        .battle
                        .actor(command.source)
                        .and_then(|actor| actor.native_condition(15))
                        .unwrap_or(false);
                self.advance_spell_preparation(slot, command, spell_silenced, &mut items)?;
                continue;
            }
            if command.kind == CommandKind::Flee {
                self.advance_flee_preparation(slot, command, &mut items)?;
                continue;
            }
            if command.kind == CommandKind::Item {
                if !command.started {
                    let can_use = self.battle.actor(command.source).is_some_and(|actor| {
                        actor.vitals.enabled
                            && actor.vitals.current.hp > 0
                            && !actor.native_condition(16).unwrap_or(false)
                    });
                    if !can_use {
                        self.release_pending_hold(command.source);
                        self.queue.set(slot, None);
                        items.push(RootScanItem::Event(CommandEvent::ItemCancelled {
                            id: command.id,
                            source: command.source,
                        }));
                    } else {
                        self.battle.timeline_mut().hold_actor(command.source, true);
                        command.started = true;
                        self.queue.set(slot, Some(command));
                        items.push(RootScanItem::Event(CommandEvent::ItemReady {
                            id: command.id,
                            source: command.source,
                        }));
                    }
                }
                continue;
            }
            if command.kind == CommandKind::Combined {
                continue;
            }
            if command.kind == CommandKind::Skill {
                if !command.started {
                    let can_use = self.battle.actor(command.source).is_some_and(|actor| {
                        actor.vitals.enabled
                            && actor.vitals.current.hp > 0
                            && !actor.native_condition(16).unwrap_or(false)
                    });
                    if !can_use {
                        self.release_pending_hold(command.source);
                        self.queue.set(slot, None);
                        items.push(RootScanItem::Event(CommandEvent::SkillCancelled {
                            id: command.id,
                            source: command.source,
                        }));
                    } else if let Some(combined_id) = command.skill.and_then(|skill| {
                        self.battle
                            .unsupported_action_redirect(command.source, skill.skill_id)
                    }) {
                        let initial_target = command.skill.and_then(|skill| match skill.targets {
                            SpellTargets::Single(target) => Some(target),
                            SpellTargets::Group(_) => None,
                        });
                        self.battle.timeline_mut().hold_actor(command.source, true);
                        self.battle.timeline_mut().reset_progress(command.source);
                        command.kind = CommandKind::Combined;
                        command.skill = None;
                        command.combined = Some(PendingCombined {
                            combined_id,
                            initial_target,
                        });
                        command.started = true;
                        self.queue.set(slot, Some(command));
                        items.push(RootScanItem::Event(CommandEvent::CombinedReady {
                            id: command.id,
                            source: command.source,
                            combined_id,
                        }));
                    } else {
                        self.battle.timeline_mut().hold_actor(command.source, true);
                        command.started = true;
                        self.queue.set(slot, Some(command));
                        items.push(RootScanItem::Event(CommandEvent::SkillReady {
                            id: command.id,
                            source: command.source,
                        }));
                    }
                }
                continue;
            }
            if command.kind == CommandKind::MagicSword {
                if !command.started {
                    let can_use = self.battle.actor(command.source).is_some_and(|actor| {
                        actor.vitals.enabled
                            && actor.vitals.current.hp > 0
                            && actor.magic_sword
                            && actor.magic_sword_charge.is_some_and(|charge| {
                                charge.spell_id != 0
                                    && charge.charge > super::ui_skin::MAGIC_SWORD_RELEASE_THRESHOLD
                            })
                    });
                    if !can_use {
                        self.release_pending_hold(command.source);
                        self.queue.set(slot, None);
                        items.push(RootScanItem::Event(CommandEvent::MagicSwordCancelled {
                            id: command.id,
                            source: command.source,
                        }));
                    } else {
                        self.battle.timeline_mut().hold_actor(command.source, true);
                        command.started = true;
                        self.queue.set(slot, Some(command));
                        items.push(RootScanItem::Event(CommandEvent::MagicSwordReady {
                            id: command.id,
                            source: command.source,
                        }));
                    }
                }
                continue;
            }
            if command.started {
                if command.kind == CommandKind::Defend {
                    let mut expired = vec![];
                    self.expire_defend(slot, command, &mut expired);
                    items.extend(expired.into_iter().map(RootScanItem::Event));
                } else if command.kind == CommandKind::Attack && command.presentation_done {
                    self.complete(command.id)?;
                    items.push(RootScanItem::Completed(command.id));
                }
                continue;
            }
            let validation = match command.kind {
                CommandKind::Attack => self
                    .battle
                    .validate_physical(command.source, command.target),
                CommandKind::Defend => self.validate_defend(command.source),
                CommandKind::Spell
                | CommandKind::Flee
                | CommandKind::Item
                | CommandKind::Skill
                | CommandKind::MagicSword
                | CommandKind::Combined => {
                    unreachable!()
                }
            };
            if let Err(reason) = validation {
                self.release_pending_hold(command.source);
                self.queue.set(slot, None);
                items.push(RootScanItem::Event(CommandEvent::Cancelled {
                    id: command.id,
                    reason,
                }));
                continue;
            }
            if command.kind == CommandKind::Attack {
                if let Some(combined_id) = self.battle.unsupported_attack_redirect(command.source) {
                    self.battle.timeline_mut().hold_actor(command.source, true);
                    self.battle.timeline_mut().reset_progress(command.source);
                    command.kind = CommandKind::Combined;
                    command.combined = Some(PendingCombined {
                        combined_id,
                        initial_target: Some(command.target),
                    });
                    command.started = true;
                    command.captured_turn = self.processed_turns[command.source];
                    self.queue.set(slot, Some(command));
                    items.push(RootScanItem::Event(CommandEvent::CombinedReady {
                        id: command.id,
                        source: command.source,
                        combined_id,
                    }));
                    continue;
                }
            }
            self.battle
                .timeline_mut()
                .hold_actor(command.source, command.kind == CommandKind::Attack);
            self.battle.timeline_mut().reset_progress(command.source);
            command.started = true;
            command.captured_turn = self.processed_turns[command.source];
            self.queue.set(slot, Some(command));
            match command.kind {
                CommandKind::Attack => items.push(RootScanItem::Event(CommandEvent::Started {
                    id: command.id,
                    source: command.source,
                    target: command.target,
                })),
                CommandKind::Defend => {
                    items.push(RootScanItem::Event(CommandEvent::DefendStarted {
                        id: command.id,
                        source: command.source,
                    }));
                    let mut expired = vec![];
                    self.expire_defend(slot, command, &mut expired);
                    items.extend(expired.into_iter().map(RootScanItem::Event));
                }
                CommandKind::Spell
                | CommandKind::Flee
                | CommandKind::Item
                | CommandKind::Skill
                | CommandKind::MagicSword
                | CommandKind::Combined => {
                    unreachable!()
                }
            }
        }
        Ok(items)
    }

    fn advance_timeline(&mut self, now: f32) {
        let enabled = std::array::from_fn(|slot| {
            self.battle
                .actor(slot)
                .is_some_and(|actor| actor.vitals.enabled)
        });
        assert!(self.battle.timeline_mut().advance_to(now, enabled));
    }

    fn advance_spell_preparation(
        &mut self,
        slot: usize,
        mut command: PendingCommand,
        silenced: bool,
        items: &mut Vec<RootScanItem>,
    ) -> Result<(), CommandError> {
        let mut spell = command.spell.unwrap();
        match spell.phase {
            SpellPhase::GroupFinished => {
                self.complete(command.id)?;
                items.push(RootScanItem::Completed(command.id));
                return Ok(());
            }
            SpellPhase::Ready => return Ok(()),
            SpellPhase::CastQueued | SpellPhase::Preparing => {
                let source_alive = self.battle.actor(command.source).is_some_and(|actor| {
                    actor.vitals.enabled && !actor.vitals.removed && actor.vitals.current.hp > 0
                });
                if !source_alive {
                    self.release_pending_hold(command.source);
                    self.queue.set(slot, None);
                    items.push(RootScanItem::Event(CommandEvent::SpellCancelled {
                        id: command.id,
                        reason: SpellCancelReason::Interrupted,
                    }));
                    return Ok(());
                }
                if spell.phase == SpellPhase::CastQueued {
                    spell.phase = SpellPhase::Ready;
                    command.spell = Some(spell);
                    self.queue.set(slot, Some(command));
                    items.push(RootScanItem::Event(CommandEvent::SpellReady {
                        id: command.id,
                        source: command.source,
                        spell_id: spell.spell_id,
                    }));
                    return Ok(());
                }
            }
        }
        if !command.started {
            if let Some(combined_id) = self
                .battle
                .unsupported_action_redirect(command.source, spell.spell_id)
            {
                let initial_target = match spell.targets {
                    SpellTargets::Single(target) => Some(target),
                    SpellTargets::Group(_) => None,
                };
                self.battle.timeline_mut().hold_actor(command.source, true);
                self.battle.timeline_mut().reset_progress(command.source);
                command.kind = CommandKind::Combined;
                command.spell = None;
                command.combined = Some(PendingCombined {
                    combined_id,
                    initial_target,
                });
                command.started = true;
                self.queue.set(slot, Some(command));
                items.push(RootScanItem::Event(CommandEvent::CombinedReady {
                    id: command.id,
                    source: command.source,
                    combined_id,
                }));
                return Ok(());
            }
            let meter = self.battle.timeline().meter(command.source).unwrap();
            if meter.ready < READY_THRESHOLD {
                self.release_pending_hold(command.source);
                self.queue.set(slot, None);
                items.push(RootScanItem::Event(CommandEvent::SpellCancelled {
                    id: command.id,
                    reason: SpellCancelReason::Interrupted,
                }));
                return Ok(());
            }
            let speed = self.battle.actor(command.source).unwrap().effective_speed();
            begin_preparation(
                self.battle.timeline_mut(),
                command.source,
                speed,
                spell.rank,
            );
            command.started = true;
            items.push(RootScanItem::Event(CommandEvent::SpellPreparing {
                id: command.id,
                source: command.source,
                spell_id: spell.spell_id,
            }));
        }
        let reason = if self.enemies_disabled() {
            Some(SpellCancelReason::EnemiesDefeated)
        } else if silenced {
            self.battle.timeline_mut().reset_progress(command.source);
            self.battle.timeline_mut().hold_actor(command.source, false);
            Some(SpellCancelReason::Silenced)
        } else {
            let meter = self.battle.timeline().meter(command.source).unwrap();
            if meter.action >= READY_THRESHOLD {
                // Native allocates 514ae0 before retiring 514870; an earlier
                // free slot cannot execute until the next ascending scan.
                let Some(cast_slot) = self.queue.free_slot() else {
                    command.spell = Some(spell);
                    self.queue.set(slot, Some(command));
                    return Err(CommandError::QueueFull);
                };
                spell.phase = SpellPhase::CastQueued;
                command.spell = Some(spell);
                self.queue.set(cast_slot, Some(command));
                self.queue.set(slot, None);
                return Ok(());
            } else if !meter.preparing {
                Some(SpellCancelReason::Interrupted)
            } else {
                None
            }
        };
        if let Some(reason) = reason {
            self.queue.set(slot, None);
            items.push(RootScanItem::Event(CommandEvent::SpellCancelled {
                id: command.id,
                reason,
            }));
        } else {
            command.spell = Some(spell);
            self.queue.set(slot, Some(command));
        }
        Ok(())
    }

    fn advance_flee_preparation(
        &mut self,
        slot: usize,
        mut command: PendingCommand,
        items: &mut Vec<RootScanItem>,
    ) -> Result<(), CommandError> {
        let phase = command.flee.unwrap_or(FleePhase::Preparing);
        match phase {
            FleePhase::Ready => return Ok(()),
            FleePhase::ExecQueued | FleePhase::Preparing => {
                let source_alive = self.battle.actor(command.source).is_some_and(|actor| {
                    actor.vitals.enabled && !actor.vitals.removed && actor.vitals.current.hp > 0
                });
                if !source_alive {
                    self.release_pending_hold(command.source);
                    self.queue.set(slot, None);
                    items.push(RootScanItem::Event(CommandEvent::FleeCancelled {
                        id: command.id,
                        source: command.source,
                    }));
                    return Ok(());
                }
                if phase == FleePhase::ExecQueued {
                    command.flee = Some(FleePhase::Ready);
                    self.queue.set(slot, Some(command));
                    items.push(RootScanItem::Event(CommandEvent::FleeReady {
                        id: command.id,
                        source: command.source,
                    }));
                    return Ok(());
                }
            }
        }
        if !command.started {
            let meter = self.battle.timeline().meter(command.source).unwrap();
            if meter.ready < READY_THRESHOLD {
                self.release_pending_hold(command.source);
                self.queue.set(slot, None);
                items.push(RootScanItem::Event(CommandEvent::FleeCancelled {
                    id: command.id,
                    source: command.source,
                }));
                return Ok(());
            }
            // Native 0x515286..0x5152a3: rate = ((speed as u8) << 3) + 0x14.
            let speed = self.battle.actor(command.source).unwrap().effective_speed();
            let rate = (speed as u8).wrapping_shl(3).wrapping_add(0x14);
            self.battle.timeline_mut().hold_actor(command.source, false);
            self.battle
                .timeline_mut()
                .begin_action(command.source, rate);
            command.started = true;
            items.push(RootScanItem::Event(CommandEvent::FleePreparing {
                id: command.id,
                source: command.source,
            }));
        }
        if self.enemies_disabled() {
            self.queue.set(slot, None);
            items.push(RootScanItem::Event(CommandEvent::FleeCancelled {
                id: command.id,
                source: command.source,
            }));
            return Ok(());
        }
        let meter = self.battle.timeline().meter(command.source).unwrap();
        if meter.action >= READY_THRESHOLD {
            let Some(exec_slot) = self.queue.free_slot() else {
                self.queue.set(slot, Some(command));
                return Err(CommandError::QueueFull);
            };
            command.flee = Some(FleePhase::ExecQueued);
            self.queue.set(exec_slot, Some(command));
            self.queue.set(slot, None);
            return Ok(());
        }
        if !meter.preparing {
            self.queue.set(slot, None);
            items.push(RootScanItem::Event(CommandEvent::FleeCancelled {
                id: command.id,
                source: command.source,
            }));
            return Ok(());
        }
        self.queue.set(slot, Some(command));
        Ok(())
    }

    /// Native 0x5155d0 + 0x500d50 flee resolution after FleeReady.
    pub fn resolve_flee(
        &mut self,
        id: ActionId,
        forced_flee: bool,
        no_flee: bool,
    ) -> Result<bool, CommandError> {
        let slot = self.find(id)?;
        let command = self.queue[slot].unwrap();
        if command.kind != CommandKind::Flee {
            return Err(CommandError::WrongCommand);
        }
        if command.flee != Some(FleePhase::Ready) {
            return Err(CommandError::NotStarted);
        }
        let escaped = self
            .battle
            .roll_flee(command.source, forced_flee, no_flee)
            .map_err(CommandError::Attack)?;
        self.battle.timeline_mut().reset_progress(command.source);
        if escaped {
            self.battle.timeline_mut().set_paused(true);
        } else {
            self.battle.timeline_mut().hold_actor(command.source, false);
        }
        self.queue.set(slot, None);
        Ok(escaped)
    }

    pub(super) fn command_targets(
        &self,
        id: ActionId,
    ) -> Result<[bool; ACTOR_SLOTS], CommandError> {
        let command = self.queue[self.find(id)?].unwrap();
        Ok(match command.kind {
            CommandKind::Attack => command.attack_targets,
            CommandKind::Defend | CommandKind::Flee => [false; ACTOR_SLOTS],
            CommandKind::Spell => match command.spell.unwrap().targets {
                SpellTargets::Single(target) => std::array::from_fn(|slot| slot == target),
                SpellTargets::Group(mask) => mask,
            },
            CommandKind::Item => match command.item.unwrap().targets {
                SpellTargets::Single(target) => std::array::from_fn(|slot| slot == target),
                SpellTargets::Group(mask) => mask,
            },
            CommandKind::Skill | CommandKind::MagicSword => match command.skill.unwrap().targets {
                SpellTargets::Single(target) => std::array::from_fn(|slot| slot == target),
                SpellTargets::Group(mask) => mask,
            },
            CommandKind::Combined => match command.combined.and_then(|c| c.initial_target) {
                Some(target) => std::array::from_fn(|slot| slot == target),
                None => [false; ACTOR_SLOTS],
            },
        })
    }

    pub(super) fn spell_action(&self, id: ActionId) -> Result<(usize, u32), CommandError> {
        let command = self.queue[self.find(id)?].unwrap();
        let spell = command.spell.ok_or(CommandError::WrongCommand)?;
        Ok((command.source, spell.spell_id))
    }

    pub(super) fn skill_action(&self, id: ActionId) -> Result<(u32, SpellTargets), CommandError> {
        let command = self.queue[self.find(id)?].unwrap();
        let skill = command.skill.ok_or(CommandError::WrongCommand)?;
        Ok((skill.skill_id, skill.targets))
    }

    pub(super) fn spell_single_target(&self, id: ActionId) -> Result<Option<usize>, CommandError> {
        let command = self.queue[self.find(id)?].unwrap();
        let spell = command.spell.ok_or(CommandError::WrongCommand)?;
        Ok(match spell.targets {
            SpellTargets::Single(target) => Some(target),
            SpellTargets::Group(_) => None,
        })
    }

    pub(super) fn is_spell_preparing(&self, id: ActionId) -> bool {
        self.find(id).ok().is_some_and(|slot| {
            let command = self.queue[slot].unwrap();
            command.started
                && command
                    .spell
                    .is_some_and(|spell| matches!(spell.phase, SpellPhase::Preparing))
        })
    }

    /// Start the native 0x514ae0 presentation group after SpellReady. The host
    /// must provide actual effect-cache timing, not infer it from animation length.
    pub fn start_spell_presentation(
        &mut self,
        id: ActionId,
        timing: SpellTiming,
    ) -> Result<(), CommandError> {
        let slot = self.find(id)?;
        let command = self.queue.command_mut(slot);
        let spell = command.spell.as_mut().ok_or(CommandError::WrongCommand)?;
        if !matches!(spell.phase, SpellPhase::Ready) {
            return Err(CommandError::NotStarted);
        }
        if spell.presentation.is_some() {
            return Err(CommandError::Busy);
        }
        if !timing.valid() {
            return Err(CommandError::InvalidSpellTiming);
        }
        spell.presentation = Some(SpellPresentation::new(timing));
        self.battle.timeline_mut().hold_actor(command.source, true);
        self.battle.timeline_mut().reset_progress(command.source);
        Ok(())
    }

    pub fn start_authored_spell_presentation(
        &mut self,
        id: ActionId,
        links: &fileformats::pal3::effect_link::EffectLinks,
        data: &crate::openpal3::loaders::stats::StatsData,
    ) -> Result<SpellPresentationPlan, CommandError> {
        let slot = self.find(id)?;
        let spell = self.queue[slot]
            .unwrap()
            .spell
            .ok_or(CommandError::WrongCommand)?;
        let link = links
            .get(spell.spell_id)
            .ok_or(CommandError::UnknownEffectLink)?;
        let animation = if let Some(profile) = spell.profile {
            enemy_cast_animation(data, profile.role_id, spell.spell_id)
                .map_err(CommandError::Spell)?
        } else {
            self.battle.action_clips().magic
        };
        self.start_spell_presentation(
            id,
            SpellTiming {
                first_visual: link.stages[0].start_time,
                second_visual: link.stages[1].start_time,
                effect: link.effect_time,
            },
        )?;
        Ok(SpellPresentationPlan {
            animation,
            stages: link
                .stages
                .map(|stage| (stage.effect_id != -1).then_some(stage)),
        })
    }

    /// Forward the current group's callback with its real idle/validity signals.
    /// Damage and costs occur at the effect timestamp, never on completion.
    pub fn advance_spell_presentation(
        &mut self,
        id: ActionId,
        elapsed: f32,
        signals: SpellAnimationSignals,
        at_rest: [bool; ACTOR_SLOTS],
        data: &crate::openpal3::loaders::stats::StatsData,
    ) -> Result<CastingReport, CommandError> {
        self.advance_spell_presentation_with_notices(
            id,
            elapsed,
            signals,
            at_rest,
            data,
            [false; ACTOR_SLOTS],
            |_, _, _| false,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn advance_spell_presentation_with_notices(
        &mut self,
        id: ActionId,
        elapsed: f32,
        signals: SpellAnimationSignals,
        at_rest: [bool; ACTOR_SLOTS],
        data: &crate::openpal3::loaders::stats::StatsData,
        visible: [bool; ACTOR_SLOTS],
        mut publish: impl FnMut(&mut dyn GroupRoot, usize, ResourceNotice) -> bool,
    ) -> Result<CastingReport, CommandError> {
        let slot = self.find(id)?;
        let command = self.queue[slot].unwrap();
        let mut spell = command.spell.ok_or(CommandError::WrongCommand)?;
        let presentation = spell
            .presentation
            .as_mut()
            .ok_or(CommandError::NotStarted)?;
        let actor = self.battle.actor(command.source).unwrap();
        let definition = data
            .magic(spell.spell_id)
            .ok_or(CommandError::Spell(SpellError::UnknownSpell))?;
        let step = presentation
            .advance(
                elapsed,
                SpellPresentationSignals {
                    group_valid: signals.group_valid,
                    actor_idle: signals.actor_idle,
                    aborted: signals.aborted,
                    actor_enabled: actor.vitals.enabled,
                    affordable: actor.vitals.current.mp >= definition.mp_cost,
                },
            )
            .ok_or(CommandError::InvalidClock)?;
        let effect = if step.apply_effect {
            let queue = &mut self.queue;
            let battle = &mut self.battle;
            Some(if let Some(profile) = spell.profile {
                battle
                    .resolve_enemy_spell_packet_with_notices(
                        command.source,
                        &profile,
                        spell.spell_id,
                        spell.targets,
                        at_rest,
                        data,
                        visible,
                        |target, notice| publish(queue, target, notice),
                    )
                    .map_err(CommandError::Spell)?
            } else {
                battle
                    .resolve_player_spell_packet_with_notices(
                        command.source,
                        spell.spell_id,
                        spell.targets,
                        at_rest,
                        data,
                        visible,
                        |target, notice| publish(queue, target, notice),
                    )
                    .map_err(CommandError::Spell)?
            })
        } else {
            None
        };
        self.queue.command_mut(slot).spell = Some(spell);
        Ok(CastingReport {
            presentation: step,
            effect,
        })
    }

    pub(super) fn rng_mut(&mut self) -> &mut super::CombatRng {
        self.battle.rng_mut()
    }

    pub fn rounds(&self) -> i32 {
        self.rounds
    }

    pub fn processed_turns(&self) -> [i32; ACTOR_SLOTS] {
        self.processed_turns
    }

    pub fn set_max_rounds(&mut self, max_rounds: i32) {
        self.max_rounds = max_rounds;
    }

    /// Run once after meter/presentation updates, before admitting new actions.
    /// 0x513840/0x4ecb20 accept at most one crossing per idle present actor.
    /// The native round counter advances only on accepted slot-10 turns.
    pub fn accept_turns(&mut self, gates: TurnGates) -> Result<TurnReport, TurnError> {
        self.accept_turns_with_notices(gates, [false; ACTOR_SLOTS], |_, _, _| false)
    }

    pub(super) fn accept_turns_with_notices(
        &mut self,
        gates: TurnGates,
        visible: [bool; ACTOR_SLOTS],
        mut publish: impl FnMut(&mut dyn GroupRoot, usize, ResourceNotice) -> bool,
    ) -> Result<TurnReport, TurnError> {
        let mut report = TurnReport {
            turns: vec![],
            round_limit_reached: false,
        };
        if !self.active || !gates.external_mode_allows_turns || self.enemies_disabled() {
            return Ok(report);
        }
        if gates.ui_open {
            self.battle.timeline_mut().set_paused(true);
            return Ok(report);
        }
        for slot in 0..ACTOR_SLOTS {
            if gates.actor_idle[slot]
                && self.rounds < self.max_rounds
                && self
                    .battle
                    .timeline()
                    .meter(slot)
                    .is_some_and(|meter| self.processed_turns[slot] < meter.ready_crossings)
                && self.battle.actor(slot).is_some_and(|actor| {
                    actor.unsupported_equipment || actor.unsupported_turn_effects
                })
            {
                return Err(TurnError::UnsupportedActor(slot));
            }
        }
        for slot in 0..ACTOR_SLOTS {
            if self.battle.actor(slot).is_none() || !gates.actor_idle[slot] {
                continue;
            }
            if self.rounds >= self.max_rounds {
                report.round_limit_reached = true;
                self.battle.timeline_mut().set_paused(true);
                break;
            }
            if self.processed_turns[slot]
                < self.battle.timeline().meter(slot).unwrap().ready_crossings
            {
                self.processed_turns[slot] = self.processed_turns[slot].wrapping_add(1);
                if slot == 10 {
                    self.rounds = self.rounds.wrapping_add(1);
                }
                let escape_meter = if slot >= 5 && !self.battle.actor(slot).unwrap().escaped {
                    self.battle.timeline().meter(slot).copied()
                } else {
                    None
                };
                let queue = &mut self.queue;
                let (poison, summoned) = self
                    .battle
                    .process_poison_turn_with_notices(slot, visible, |target, notice| {
                        publish(queue, target, notice)
                    })
                    .unwrap();
                if let Some((target_slot, _)) = summoned {
                    self.processed_turns[target_slot] = 0;
                }
                report.turns.push(AcceptedTurn {
                    source: slot,
                    processed: self.processed_turns[slot],
                    poison,
                    summoned,
                    escape_meter: escape_meter.filter(|_| self.battle.actor(slot).unwrap().escaped),
                });
            }
        }
        Ok(report)
    }

    fn enemies_disabled(&self) -> bool {
        !(5..ACTOR_SLOTS).any(|slot| self.battle.actor(slot).is_some_and(|a| a.vitals.enabled))
    }

    /// The animation host calls this on the game thread at the native hit marker.
    /// IDs prevent late/duplicate callbacks from damaging a subsequent action.
    pub fn hit(&mut self, id: ActionId) -> Result<AttackReport, CommandError> {
        self.hit_with_theft_notice(id, || true)
    }

    pub fn hit_with_theft_notice(
        &mut self,
        id: ActionId,
        allocate_notice: impl FnMut() -> bool,
    ) -> Result<AttackReport, CommandError> {
        let slot = self.find(id)?;
        let mut command = self.queue[slot].unwrap();
        if command.kind != CommandKind::Attack {
            return Err(CommandError::WrongCommand);
        }
        if command.markers.is_some() {
            return Err(CommandError::WrongCommand);
        }
        if !command.started {
            return Err(CommandError::NotStarted);
        }
        if command.presentation_done {
            return Err(CommandError::PresentationAlreadyCompleted);
        }
        if command.hit_consumed {
            return Err(CommandError::HitAlreadyConsumed);
        }
        command.hit_consumed = true;
        self.queue.set(slot, Some(command));
        if command
            .attack_targets
            .iter()
            .filter(|&&selected| selected)
            .count()
            == 1
        {
            return self
                .battle
                .resolve_physical_with_theft_notice(command.source, command.target, allocate_notice)
                .map_err(CommandError::Attack);
        }
        self.battle
            .validate_physical(command.source, command.target)
            .map_err(CommandError::Attack)?;
        if !self.battle.physical_target_present(command.target) {
            return Err(CommandError::Attack(AttackError::InvalidTarget));
        }
        // Preserve the headless API's anchor report; the packet still applies all hits.
        let anchor_index = (0..command.target)
            .filter(|&slot| {
                command.attack_targets[slot] && self.battle.physical_target_present(slot)
            })
            .count();
        self.battle
            .resolve_physical_batch_with_notices(
                command.source,
                command.attack_targets,
                1,
                [true; ACTOR_SLOTS],
                allocate_notice,
                [false; ACTOR_SLOTS],
                |_, _| false,
                None,
            )
            .map_err(CommandError::Attack)?
            .into_iter()
            .flat_map(|packet| packet.hits)
            .nth(anchor_index)
            .ok_or(CommandError::Attack(AttackError::InvalidTarget))
    }

    pub fn hit_frame(
        &mut self,
        id: ActionId,
        frame: i32,
    ) -> Result<Vec<AttackReport>, CommandError> {
        self.hit_frame_with_theft_notice(id, frame, || true)
    }

    /// Forward event IDs only from the currently active native animation group;
    /// its invalidation must cancel this action. A matching event dispatches
    /// its complete batch before delayed death/removal can run.
    pub fn hit_frame_with_theft_notice(
        &mut self,
        id: ActionId,
        frame: i32,
        allocate_notice: impl FnMut() -> bool,
    ) -> Result<Vec<AttackReport>, CommandError> {
        Ok(self
            .hit_frame_with_notices(
                id,
                frame,
                [true; ACTOR_SLOTS],
                allocate_notice,
                [false; ACTOR_SLOTS],
                |_, _, _| false,
                None,
            )?
            .into_iter()
            .flat_map(|packet| packet.hits)
            .collect())
    }

    pub(super) fn hit_frame_with_notices(
        &mut self,
        id: ActionId,
        frame: i32,
        at_rest: [bool; ACTOR_SLOTS],
        allocate_notice: impl FnMut() -> bool,
        visible: [bool; ACTOR_SLOTS],
        mut publish: impl FnMut(&mut dyn GroupRoot, usize, ResourceNotice) -> bool,
        steal_inventory: Option<(
            &mut crate::openpal3::states::inventory::InventoryState,
            &crate::openpal3::loaders::stats::StatsData,
        )>,
    ) -> Result<Vec<PhysicalAttackPacket>, CommandError> {
        let slot = self.find(id)?;
        let mut command = self.queue[slot].unwrap();
        if command.kind != CommandKind::Attack {
            return Err(CommandError::WrongCommand);
        }
        let markers = command.markers.ok_or(CommandError::WrongCommand)?;
        if !command.started {
            return Err(CommandError::NotStarted);
        }
        if command.presentation_done {
            return Err(CommandError::PresentationAlreadyCompleted);
        }
        let matched =
            u8::from(frame == markers.primary) | (u8::from(frame == markers.secondary) << 1);
        if matched == 0 {
            return Ok(vec![]);
        }
        if command.consumed_markers & matched != 0 {
            return Err(CommandError::HitAlreadyConsumed);
        }
        let actor = self.battle.actor(command.source).unwrap();
        let count = if command.source >= 5 && frame != markers.primary {
            0
        } else if command.source == 2 {
            if frame == markers.primary && actor.weapon_subtype == 5 {
                0
            } else {
                actor.hit_divisor.max(1) as usize
            }
        } else {
            1
        };
        command.consumed_markers |= matched;
        self.queue.set(slot, Some(command));
        self.battle.advance_magic_sword_charge(command.source);
        if count == 0 {
            return Ok(vec![]);
        }
        let queue = &mut self.queue;
        self.battle
            .resolve_physical_batch_with_notices(
                command.source,
                command.attack_targets,
                count,
                at_rest,
                allocate_notice,
                visible,
                |target, notice| publish(queue, target, notice),
                steal_inventory,
            )
            .map_err(CommandError::Attack)
    }

    pub(super) fn finish_melee_group(&mut self, id: ActionId) -> Result<(), CommandError> {
        let slot = self.find(id)?;
        let command = self.queue.command_mut(slot);
        if command.kind != CommandKind::Attack {
            return Err(CommandError::WrongCommand);
        }
        if !command.started {
            return Err(CommandError::NotStarted);
        }
        if command.presentation_done {
            return Err(CommandError::PresentationAlreadyCompleted);
        }
        command.presentation_done = true;
        Ok(())
    }

    pub(super) fn finish_spell_group(&mut self, id: ActionId) -> Result<(), CommandError> {
        let slot = self.find(id)?;
        let command = self.queue.command_mut(slot);
        let spell = command.spell.as_mut().ok_or(CommandError::WrongCommand)?;
        if spell.phase == SpellPhase::GroupFinished {
            return Err(CommandError::PresentationAlreadyCompleted);
        }
        if !command.started || spell.phase != SpellPhase::Ready || spell.presentation.is_none() {
            return Err(CommandError::NotStarted);
        }
        spell.phase = SpellPhase::GroupFinished;
        Ok(())
    }

    /// Retire an action and release its meter hold without resetting meters again.
    /// A completed/aborted animation need not have produced a hit.
    /// Defend completion ends presentation only; its guard command remains active.
    pub fn complete(&mut self, id: ActionId) -> Result<(), CommandError> {
        let slot = self.find(id)?;
        let mut command = self.queue[slot].unwrap();
        if !command.started {
            return Err(CommandError::NotStarted);
        }
        if command.kind == CommandKind::Spell && command.spell.unwrap().presentation.is_none() {
            return Err(CommandError::NotStarted);
        }
        if command.kind == CommandKind::Defend {
            if command.presentation_done {
                return Err(CommandError::PresentationAlreadyCompleted);
            }
            command.presentation_done = true;
            self.queue.set(slot, Some(command));
            return Ok(());
        }
        self.battle.timeline_mut().hold_actor(command.source, false);
        self.queue.set(slot, None);
        Ok(())
    }

    pub fn cancel(&mut self, id: ActionId) -> Result<(), CommandError> {
        let slot = self.find(id)?;
        let command = self.queue[slot].unwrap();
        if command.kind == CommandKind::Defend && command.started {
            self.battle.set_defending(command.source, false);
        } else if command.kind == CommandKind::Spell && command.started {
            if command.spell.unwrap().presentation.is_some() {
                self.battle.timeline_mut().hold_actor(command.source, false);
            } else {
                self.battle.timeline_mut().cancel_action(command.source);
            }
        } else if matches!(command.kind, CommandKind::Attack | CommandKind::Skill)
            && command.started
        {
            self.battle.timeline_mut().hold_actor(command.source, false);
        } else if !command.started {
            self.release_pending_hold(command.source);
        }
        self.queue.set(slot, None);
        Ok(())
    }

    /// Called at the native defend animation's activation signal (0x50ee64).
    pub fn activate_defend(&mut self, id: ActionId) -> Result<(), CommandError> {
        let slot = self.find(id)?;
        let mut command = self.queue[slot].unwrap();
        if command.kind != CommandKind::Defend {
            return Err(CommandError::WrongCommand);
        }
        if !command.started {
            return Err(CommandError::NotStarted);
        }
        if command.presentation_done {
            return Err(CommandError::PresentationAlreadyCompleted);
        }
        if command.hit_consumed {
            return Err(CommandError::GuardAlreadyActivated);
        }
        command.hit_consumed = true;
        self.queue.set(slot, Some(command));
        self.battle.set_defending(command.source, true);
        Ok(())
    }

    pub(super) fn defend_presentation_source(&self, id: ActionId) -> Result<usize, CommandError> {
        let command = self.queue[self.find(id)?].unwrap();
        if command.kind != CommandKind::Defend {
            return Err(CommandError::WrongCommand);
        }
        if !command.started {
            return Err(CommandError::NotStarted);
        }
        if command.presentation_done {
            return Err(CommandError::PresentationAlreadyCompleted);
        }
        Ok(command.source)
    }

    pub(super) fn activate_defend_callback(
        &mut self,
        id: ActionId,
        source: usize,
    ) -> Result<(), CommandError> {
        // 0x515c50 removes the command, not group19. Its valid actor task can
        // still set guard at 0x50ee64 after readiness/turn/mode expiry.
        if self.find(id).is_ok() {
            if self.defend_presentation_source(id)? != source {
                return Err(CommandError::WrongCommand);
            }
            self.activate_defend(id)?;
        } else {
            self.battle.set_defending(source, true);
        }
        Ok(())
    }

    pub(super) fn complete_defend_presentation(
        &mut self,
        id: ActionId,
        source: usize,
    ) -> Result<(), CommandError> {
        if self.find(id).is_ok() {
            if self.defend_presentation_source(id)? != source {
                return Err(CommandError::WrongCommand);
            }
            self.complete(id)?;
        }
        Ok(())
    }
    fn expire_defend(
        &mut self,
        slot: usize,
        command: PendingCommand,
        events: &mut Vec<CommandEvent>,
    ) {
        if !self.active
            || self.battle.timeline().meter(command.source).unwrap().ready >= READY_THRESHOLD
            || self.processed_turns[command.source] > command.captured_turn
        {
            self.battle.set_defending(command.source, false);
            self.queue.set(slot, None);
            events.push(CommandEvent::DefendEnded {
                id: command.id,
                source: command.source,
            });
        }
    }

    fn validate_defend(&self, source: usize) -> Result<(), AttackError> {
        let actor = self.battle.actor(source).ok_or(AttackError::InvalidActor)?;
        if !actor.vitals.enabled || actor.vitals.removed || actor.vitals.current.hp <= 0 {
            return Err(AttackError::InvalidActor);
        }
        if actor.unsupported_equipment {
            return Err(AttackError::UnsupportedEquipment);
        }
        Ok(())
    }

    pub(super) fn expire_defends_for_mode(&mut self, mode_allows: bool) -> Vec<CommandEvent> {
        let mut events = vec![];
        if !mode_allows {
            for slot in 0..self.queue.len() {
                if let Some(command) = self.queue[slot]
                    .filter(|command| command.kind == CommandKind::Defend && command.started)
                {
                    self.battle.set_defending(command.source, false);
                    self.queue.set(slot, None);
                    events.push(CommandEvent::DefendEnded {
                        id: command.id,
                        source: command.source,
                    });
                }
            }
        }
        events
    }

    pub(super) fn has_pending_defend_presentations(&self) -> bool {
        self.queue
            .iter()
            .flatten()
            .any(|command| command.kind == CommandKind::Defend && !command.presentation_done)
    }

    pub(super) fn has_unowned_defend_presentations(
        &self,
        active_guards: &[Option<ActionId>; 5],
    ) -> bool {
        self.queue.iter().flatten().any(|command| {
            command.kind == CommandKind::Defend
                && !command.presentation_done
                && !active_guards.contains(&Some(command.id))
        })
    }

    fn release_pending_hold(&mut self, source: usize) {
        if self.selection_source != Some(source) {
            self.battle.timeline_mut().hold_actor(source, false);
        }
    }

    fn source_busy(&self, source: usize) -> bool {
        self.queue
            .iter()
            .flatten()
            .any(|command| command.source == source && !command.presentation_done)
    }

    fn insert_command(
        &mut self,
        source: usize,
        target: usize,
        kind: CommandKind,
    ) -> Result<ActionId, CommandError> {
        let slot = self.queue.free_slot().ok_or(CommandError::QueueFull)?;
        let next = self
            .next_id
            .checked_add(1)
            .ok_or(CommandError::IdExhausted)?;
        self.next_id = next;
        let id = ActionId(next);
        self.queue.set(
            slot,
            Some(PendingCommand {
                id,
                source,
                target,
                kind,
                started: false,
                hit_consumed: false,
                captured_turn: 0,
                presentation_done: false,
                markers: None,
                attack_targets: [false; ACTOR_SLOTS],
                consumed_markers: 0,
                spell: None,
                flee: None,
                item: None,
                skill: None,
                combined: None,
            }),
        );
        Ok(id)
    }

    fn find(&self, id: ActionId) -> Result<usize, CommandError> {
        self.queue
            .iter()
            .position(|command| command.is_some_and(|command| command.id == id))
            .ok_or(CommandError::UnknownAction)
    }
}

#[cfg(test)]
#[path = "commands_tests.rs"]
mod tests;
