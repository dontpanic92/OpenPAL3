use std::ops::Index;

use super::{
    ai::{AiError, EnemyAction, EnemyAiProfile},
    battle::{AttackError, AttackReport, BattleState},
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
        self.queue.command_mut(slot).markers = markers;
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
        if !self.battle.actor(target).unwrap().vitals.enabled {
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
        self.resolve_combined_action_command_with_notices(
            id,
            data,
            [true; ACTOR_SLOTS],
            |_, _, _| false,
        )
    }

    pub(super) fn resolve_combined_action_command_with_notices(
        &mut self,
        id: ActionId,
        data: &crate::openpal3::loaders::stats::StatsData,
        visible: [bool; ACTOR_SLOTS],
        mut publish: impl FnMut(&mut dyn GroupRoot, usize, ResourceNotice) -> bool,
    ) -> Result<super::battle::CombinedActionReport, CommandError> {
        let slot = self.find(id)?;
        let command = self.queue[slot].unwrap();
        if command.kind != CommandKind::Combined {
            return Err(CommandError::WrongCommand);
        }
        if !command.started {
            return Err(CommandError::NotStarted);
        }
        let pending = command.combined.ok_or(CommandError::WrongCommand)?;
        let queue = &mut self.queue;
        let report = self
            .battle
            .resolve_combined_action_with_notices(
                command.source,
                pending.combined_id,
                pending.initial_target,
                visible,
                data,
                &mut |target, notice| publish(queue, target, notice),
            )
            .map_err(CommandError::Spell)?;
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
        let queue = &mut self.queue;
        let report = self
            .battle
            .resolve_magic_sword_with_notices(command.source, data, visible, |target, notice| {
                publish(queue, target, notice)
            })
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
            SpellPhase::CastQueued => {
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
            SpellPhase::Preparing => {}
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
            FleePhase::ExecQueued => {
                command.flee = Some(FleePhase::Ready);
                self.queue.set(slot, Some(command));
                items.push(RootScanItem::Event(CommandEvent::FleeReady {
                    id: command.id,
                    source: command.source,
                }));
                return Ok(());
            }
            FleePhase::Preparing => {}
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
            CommandKind::Attack => std::array::from_fn(|slot| slot == command.target),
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
        self.battle
            .resolve_physical_with_theft_notice(command.source, command.target, allocate_notice)
            .map_err(CommandError::Attack)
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
        self.hit_frame_with_notices(
            id,
            frame,
            allocate_notice,
            [false; ACTOR_SLOTS],
            |_, _, _| false,
            None,
        )
    }

    pub(super) fn hit_frame_with_notices(
        &mut self,
        id: ActionId,
        frame: i32,
        allocate_notice: impl FnMut() -> bool,
        visible: [bool; ACTOR_SLOTS],
        mut publish: impl FnMut(&mut dyn GroupRoot, usize, ResourceNotice) -> bool,
        steal_inventory: Option<(
            &mut crate::openpal3::states::inventory::InventoryState,
            &crate::openpal3::loaders::stats::StatsData,
        )>,
    ) -> Result<Vec<AttackReport>, CommandError> {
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
        command.consumed_markers |= matched;
        self.queue.set(slot, Some(command));
        self.battle.advance_magic_sword_charge(command.source);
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
        if count == 0 {
            return Ok(vec![]);
        }
        let queue = &mut self.queue;
        self.battle
            .resolve_physical_batch_with_notices(
                command.source,
                command.target,
                count,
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
        } else if command.kind == CommandKind::Attack && command.started {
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
mod tests {
    use super::*;
    use crate::openpal3::{
        combat::{
            battle::{AttackOutcome, PhysicalActor},
            timeline::Opening,
        },
        states::{
            magic::MagicState,
            stats::{Attributes, Resources},
        },
    };

    fn battle() -> BattleState {
        let actor = || {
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
        };
        let mut actors = std::array::from_fn(|_| None);
        actors[0] = Some(actor());
        actors[5] = Some(actor());
        BattleState::new(actors, Opening::PartyReady, 1, 0)
    }

    #[test]
    fn live_root_slots_share_generations_with_groups_and_fail_closed_on_modal_dispatch() {
        use super::super::group_scheduler::{GroupCallback, GroupScheduler};

        let mut commands = BattleCommands::new(battle());
        let action = commands.insert_command(0, 5, CommandKind::Attack).unwrap();
        let slot = commands.find(action).unwrap();
        assert_eq!((action, slot), (ActionId(1), 0));
        assert_eq!(commands.queue.slots[slot].generation, Some(3));
        commands.advance_to(0.).unwrap();
        commands.advance_to(0.).unwrap();
        assert_eq!(commands.queue.generation, 3);
        let mut groups = GroupScheduler::default();
        let group = groups.allocate(6, None, true, &mut commands).unwrap();
        assert_eq!(group.generation, 4);
        assert_eq!(
            groups.register(group, GroupCallback::Function(()), 0., 0., &mut commands),
            Some(0)
        );
        assert_eq!(commands.queue.generation, 5);
        commands.queue.set(slot, None);
        assert!(commands.queue.slots[slot].generation.is_none());
        let replacement = commands.insert_command(0, 5, CommandKind::Attack).unwrap();
        assert_eq!(commands.find(replacement).unwrap(), slot);
        assert_eq!((replacement, commands.queue.generation), (ActionId(2), 6));
        for _ in 1..246 {
            groups.allocate(6, None, true, &mut commands).unwrap();
        }
        let before = commands.queue.generation;
        let group = groups.allocate(6, None, true, &mut commands).unwrap();
        assert_eq!(commands.queue.slots[2].generation, Some(before + 1));
        assert_eq!(group.generation, before + 2);
        assert_eq!(commands.queue.free_slot(), Some(3));
        for _ in 247..256 {
            groups.allocate(6, None, true, &mut commands).unwrap();
        }
        let before = commands.queue.generation;
        let modal_slot = commands.queue.free_slot().unwrap();
        assert!(groups.allocate(6, None, true, &mut commands).is_none());
        assert_eq!(commands.queue.generation, before + 1);
        assert_eq!(
            commands.queue.slots[modal_slot].generation,
            Some(before + 1)
        );
        let rng = *commands.battle.rng();
        assert_eq!(
            commands.advance_to(0.),
            Err(CommandError::UnsupportedPresentation)
        );
        assert_eq!(*commands.battle.rng(), rng);
        assert_eq!(commands.find(replacement).unwrap(), 0);
    }

    #[test]
    #[ignore = "requires PAL3_ROOT_FRAME_OWNER_ORACLE from local original root scans"]
    fn original_root_scans_match_live_command_slot_and_shared_generation_ownership() {
        use super::super::group_scheduler::{GroupCallback, GroupScheduler};

        let native: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_ROOT_FRAME_OWNER_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        for case in native["cases"].as_array().unwrap() {
            let mut commands = BattleCommands::new(battle());
            let a = commands.insert_command(0, 5, CommandKind::Attack).unwrap();
            let b = commands.insert_command(1, 5, CommandKind::Attack).unwrap();
            let mut c = None;
            let earlier_hole = case["earlier_hole"].as_bool().unwrap();
            let mut groups = GroupScheduler::default();
            for frame in case["frames"].as_array().unwrap() {
                let mut calls = vec![];
                for slot in 0..commands.queue.len() {
                    if slot == commands.queue.player_manager_slot {
                        calls.push(serde_json::json!({
                            "name": "manager", "slot": slot,
                            "generation": commands.queue.slots[slot].generation.unwrap(),
                        }));
                        continue;
                    }
                    let Some(command) = commands.queue[slot] else {
                        continue;
                    };
                    let name = if command.id == a {
                        "a"
                    } else if command.id == b {
                        "b"
                    } else {
                        assert_eq!(Some(command.id), c);
                        "c"
                    };
                    calls.push(serde_json::json!({
                        "name": name, "slot": slot,
                        "generation": commands.queue.slots[slot].generation.unwrap(),
                    }));
                    if command.id == a && case["group_interleave"].as_bool().unwrap() {
                        let group = groups.allocate(6, None, true, &mut commands).unwrap();
                        assert_eq!(group.generation, 5);
                        assert_eq!(
                            groups.register(
                                group,
                                GroupCallback::Function(()),
                                0.,
                                0.,
                                &mut commands,
                            ),
                            Some(0)
                        );
                    }
                    if (command.id == a && !earlier_hole) || (command.id == b && earlier_hole) {
                        c = Some(commands.insert_command(2, 5, CommandKind::Attack).unwrap());
                    }
                    commands.queue.set(slot, None);
                }
                assert_eq!(serde_json::Value::Array(calls), frame["calls"]);
                assert_eq!(
                    commands.queue.generation as u64,
                    frame["generation"].as_u64().unwrap()
                );
                assert_eq!(
                    commands
                        .queue
                        .slots
                        .iter()
                        .filter(|slot| slot.generation.is_some())
                        .count() as u64,
                    frame["root_count"].as_u64().unwrap()
                );
            }
        }
    }

    #[test]
    fn combined_attack_rejection_is_atomic_and_rechecked_only_before_start() {
        use fileformats::pal3::gdb::CombinedActionDefinition;
        let data = crate::openpal3::loaders::stats::test_data_with_combined_actions(
            crate::openpal3::loaders::stats::test_data(),
            vec![CombinedActionDefinition {
                name: "Combo508".into(),
                id: 508,
                action: 0,
                roles: [101, 104, 106, 107],
                formations: [1, 2, 3, 4],
                weapons: [2, 6, 5, 3],
                conditions: [0, 26, 26, 26],
                target_mode: 3,
                amounts: [-1, 0, 0],
            }],
        );
        let original = battle();
        let actors = std::array::from_fn(|slot| {
            if slot < 4 || slot == 5 {
                let mut actor = original.actor(0).unwrap().clone();
                if slot < 4 {
                    actor.formation = slot as i32 + 1;
                    actor.weapon_subtype = [2, 6, 5, 3][slot];
                    actor.poison.active[0] = slot > 0;
                }
                Some(actor)
            } else {
                None
            }
        });
        let mut commands = BattleCommands::new(
            BattleState::new(actors, Opening::PartyReady, 1, 0).with_combined_actions(&data),
        );
        assert!(commands.set_selection_source(Some(0)));
        assert_eq!(commands.battle().unsupported_attack_redirect(0), Some(508));
        let id = commands.queue_attack(0, 5).unwrap();
        let events = commands.advance_to(0.).unwrap();
        assert_eq!(
            events,
            vec![CommandEvent::CombinedReady {
                id,
                source: 0,
                combined_id: 508,
            }]
        );
        let report = commands.resolve_combined_action_command(id, &data).unwrap();
        assert_eq!(report.combined_id, 508);
        assert_eq!(report.targets.len(), 1);
        assert_eq!(report.targets[0].target, 5);
        assert!(report.targets[0].hp_change < 0);
        assert!(!commands.source_busy(0));

        // Re-check when condition is toggled off before start: runs normal attack and does not redirect after start.
        let mut commands = BattleCommands::new(
            BattleState::new(
                std::array::from_fn(|slot| {
                    if slot < 4 || slot == 5 {
                        let mut actor = original.actor(0).unwrap().clone();
                        if slot < 4 {
                            actor.formation = slot as i32 + 1;
                            actor.weapon_subtype = [2, 6, 5, 3][slot];
                            actor.poison.active[0] = slot > 0 && slot != 3;
                        }
                        Some(actor)
                    } else {
                        None
                    }
                }),
                Opening::PartyReady,
                1,
                0,
            )
            .with_combined_actions(&data),
        );
        assert!(commands.set_selection_source(Some(0)));
        let id = commands.queue_attack(0, 5).unwrap();
        let events = commands.advance_to(0.).unwrap();
        assert!(
            matches!(events.as_slice(), [CommandEvent::Started { id: started, .. }] if *started == id)
        );
        assert!(commands.battle.set_poison(3, 0, true).unwrap());
        commands.advance_to(0.1).unwrap();
        assert_eq!(commands.battle().actor(5).unwrap().vitals.current.hp, 10000);
    }

    fn caster() -> (
        BattleCommands,
        EnemyAiProfile,
        crate::openpal3::loaders::stats::StatsData,
    ) {
        use fileformats::pal3::gdb::{MagicDefinition, RoleDefinition};
        let profile = EnemyAiProfile {
            role_id: 706,
            spells: [207, 0, 0, 215],
            uses_items: false,
        };
        let mut spell = MagicDefinition {
            id: 207,
            kind: 2,
            target_mode: 3,
            mp_cost: 20,
            prerequisite: -1,
            ..Default::default()
        };
        spell.conditions[0] = 1;
        let instant = MagicDefinition {
            id: 215,
            ..spell.clone()
        };
        let data = crate::openpal3::loaders::stats::test_data_with_combat(
            &[RoleDefinition {
                id: 706,
                spells: profile.spells,
                spell_levels: [1, 0, 0, 0],
                ..Default::default()
            }],
            &[spell, instant],
        );
        let mut actors = std::array::from_fn(|_| None);
        actors[0] = Some(battle().actor(0).unwrap().clone());
        actors[5] = Some(battle().actor(5).unwrap().clone());
        let mut commands =
            BattleCommands::new(BattleState::new(actors, Opening::EnemiesReady, 1, 0));
        commands.set_running(true);
        (commands, profile, data)
    }

    fn idle_turns() -> TurnGates {
        TurnGates {
            actor_idle: [true; ACTOR_SLOTS],
            ui_open: false,
            external_mode_allows_turns: true,
        }
    }

    fn spell_timing() -> SpellTiming {
        SpellTiming {
            first_visual: 0.25,
            second_visual: 0.75,
            effect: 1.0,
        }
    }

    fn spell_signals() -> SpellAnimationSignals {
        SpellAnimationSignals {
            group_valid: true,
            actor_idle: true,
            aborted: false,
        }
    }

    fn party_caster(source: usize, spell: u32, rank: u8, speed: i32) -> BattleCommands {
        let baseline = battle();
        let mut actors = std::array::from_fn(|_| None);
        actors[source] = baseline.actor(0).cloned();
        actors[source].as_mut().unwrap().attributes.speed = speed;
        actors[5] = baseline.actor(5).cloned();
        let mut magic = serde_json::to_value(MagicState::default()).unwrap();
        magic["learned"][source][spell.to_string()] =
            serde_json::json!({ "level": rank, "uses": 0 });
        BattleCommands::new(
            BattleState::new(actors, Opening::PartyReady, 6, 200)
                .with_party_magic(serde_json::from_value(magic).unwrap()),
        )
    }

    fn party_spell_data() -> crate::openpal3::loaders::stats::StatsData {
        use fileformats::pal3::gdb::MagicDefinition;
        let mut spell = MagicDefinition {
            id: 301,
            kind: 2,
            target_mode: 3,
            prerequisite: -1,
            mp_cost: 20,
            elements: [false, false, true, false, false],
            usable_by: [true; 5],
            ..Default::default()
        };
        spell.resource_amounts[0] = -25;
        crate::openpal3::loaders::stats::test_data_with_magic(&[spell])
    }

    #[test]
    fn melee_group_completion_keeps_its_root_and_hold_until_the_manager_relative_poll() {
        for (root_slot, marked) in [(0, false), (0, true), (2, false), (2, true)] {
            let mut commands = BattleCommands::new(battle());
            let id = if marked {
                commands
                    .queue_attack_with_markers(0, 5, AttackMarkers::NATIVE)
                    .unwrap()
            } else {
                commands.queue_attack(0, 5).unwrap()
            };
            assert_eq!(
                commands.finish_melee_group(id),
                Err(CommandError::NotStarted)
            );
            commands.set_command_slot_for_test(id, root_slot);
            commands.advance_to(0.).unwrap();
            let rng = *commands.battle.rng();
            let generation = commands.queue.generation;
            commands.finish_melee_group(id).unwrap();
            if marked {
                assert_eq!(
                    commands.hit_frame(id, AttackMarkers::NATIVE.primary),
                    Err(CommandError::PresentationAlreadyCompleted)
                );
            } else {
                assert_eq!(
                    commands.hit(id),
                    Err(CommandError::PresentationAlreadyCompleted)
                );
            }
            assert_eq!(
                commands.finish_melee_group(id),
                Err(CommandError::PresentationAlreadyCompleted)
            );
            assert!(commands.command_targets(id).is_ok());
            assert!(commands.battle.timeline().meter(0).unwrap().held());
            commands.advance_before_player_manager(0.).unwrap();
            assert_eq!(commands.command_targets(id).is_ok(), root_slot == 2);
            assert_eq!(
                commands.battle.timeline().meter(0).unwrap().held(),
                root_slot == 2
            );
            commands.advance_after_player_manager(0.).unwrap();
            assert!(commands.command_targets(id).is_err());
            assert!(!commands.battle.timeline().meter(0).unwrap().held());
            assert_eq!(commands.queue.generation, generation);
            assert_eq!(*commands.battle.rng(), rng);
        }
    }

    #[test]
    fn casting_group_completion_waits_for_its_root_poll_without_releasing_early() {
        let data = party_spell_data();
        for root_slot in [0, 2] {
            let mut commands = party_caster(0, 301, 3, 20);
            let id = commands
                .queue_player_spell(0, 301, SpellTargets::Single(5), &data)
                .unwrap();
            assert_eq!(
                commands.finish_spell_group(id),
                Err(CommandError::NotStarted)
            );
            commands.advance_to(0.).unwrap();
            commands
                .start_spell_presentation(id, spell_timing())
                .unwrap();
            commands.set_command_slot_for_test(id, root_slot);
            let generation = commands.queue.generation;
            let rng = *commands.battle.rng();
            commands.finish_spell_group(id).unwrap();
            assert_eq!(commands.queue.generation, generation);
            assert!(commands.battle.timeline().meter(0).unwrap().held());
            assert!(commands.spell_action(id).is_ok());
            assert_eq!(
                commands.finish_spell_group(id),
                Err(CommandError::PresentationAlreadyCompleted)
            );
            assert!(
                commands
                    .advance_before_player_manager(0.)
                    .unwrap()
                    .is_empty()
            );
            assert_eq!(commands.spell_action(id).is_ok(), root_slot == 2);
            assert_eq!(
                commands.battle.timeline().meter(0).unwrap().held(),
                root_slot == 2
            );
            assert!(
                commands
                    .advance_after_player_manager(0.)
                    .unwrap()
                    .is_empty()
            );
            assert!(commands.spell_action(id).is_err());
            assert!(!commands.battle.timeline().meter(0).unwrap().held());
            assert_eq!(*commands.battle.rng(), rng);
            assert_eq!(commands.battle.actor(0).unwrap().vitals.current.mp, 100);
            assert_eq!(commands.queue.generation, generation);
        }
    }

    #[test]
    #[ignore = "requires PAL3_CASTING_ROOT_COMPLETION_ORACLE from local original composed root/group scans"]
    fn original_casting_root_poll_matches_group_completion_and_actor_release_phases() {
        use super::super::{
            actor_tasks::ActorTaskQueue,
            group_scheduler::{GroupCallback, GroupScheduler},
        };
        let native: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_CASTING_ROOT_COMPLETION_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        for case in native["cases"].as_array().unwrap() {
            let source = case["source"].as_u64().unwrap() as usize;
            let (mut commands, id) = if source < 5 {
                let data = party_spell_data();
                let mut commands = party_caster(source, 301, 3, 20);
                let id = commands
                    .queue_player_spell(source, 301, SpellTargets::Single(5), &data)
                    .unwrap();
                (commands, id)
            } else {
                let (mut commands, profile, data) = caster();
                if source != 5 {
                    let mut actors =
                        std::array::from_fn(|slot| commands.battle.actor(slot).cloned());
                    actors[source] = actors[5].take();
                    commands =
                        BattleCommands::new(BattleState::new(actors, Opening::EnemiesReady, 1, 0));
                    commands.set_running(true);
                }
                let id = commands
                    .queue_enemy_spell(source, &profile, 207, SpellTargets::Single(0), &data)
                    .unwrap();
                (commands, id)
            };
            commands.advance_to(0.).unwrap();
            if source >= 5 {
                commands
                    .battle
                    .timeline_mut()
                    .set_progress(source, 0, READY_THRESHOLD, true);
                commands.advance_to(0.).unwrap();
            }
            commands
                .start_spell_presentation(id, spell_timing())
                .unwrap();
            commands.set_command_slot_for_test(id, case["command_slot"].as_u64().unwrap() as usize);
            let mut groups = GroupScheduler::default();
            let group = groups.allocate(14, None, false, &mut commands).unwrap();
            for callback in 0..7 {
                let kind = if callback == 6 {
                    GroupCallback::ActorReturn(callback)
                } else {
                    GroupCallback::Function(callback)
                };
                groups
                    .register(group, kind, -1., 0., &mut commands)
                    .unwrap();
            }
            assert!(groups.start(group, 0.));
            let mut tasks = ActorTaskQueue::<()>::default();
            let mut allocated = true;
            let mut published = false;
            let rng = *commands.battle.rng();
            let snapshot = |commands: &BattleCommands,
                            groups: &GroupScheduler<usize>,
                            tasks: &ActorTaskQueue<()>,
                            allocated| {
                serde_json::json!({
                    "command_active": commands.spell_action(id).is_ok(),
                    "held": commands.battle.timeline().meter(source).unwrap().held(),
                    "group_allocated": allocated,
                    "group_state": if groups.result(group).is_some() { 4 } else { 3 },
                    "actor_owned": tasks.owner().is_some(),
                    "actor_owner": tasks.owner().map_or(0, |(owner, _)| owner),
                    "actor_tasks": tasks.tasks().len(),
                })
            };
            for (frame, expected) in case["frames"].as_array().unwrap().iter().enumerate() {
                let now = frame as f32 * 0.125;
                commands.advance_before_player_manager(now).unwrap();
                if allocated && commands.spell_action(id).is_err() {
                    assert!(groups.retire(group));
                    allocated = false;
                }
                let manager = snapshot(&commands, &groups, &tasks, allocated);
                for key in ["command_active", "held"] {
                    assert_eq!(
                        manager[key], expected["manager"][key],
                        "{source}/{frame}/{key}"
                    );
                }
                commands.advance_after_player_manager(now).unwrap();
                if allocated && commands.spell_action(id).is_err() {
                    assert!(groups.retire(group));
                    allocated = false;
                }
                assert_eq!(
                    snapshot(&commands, &groups, &tasks, allocated),
                    expected["root"]
                );
                groups.scan(now, |groups, call| {
                    match call.kind.payload() {
                        0 => assert!(tasks.acquire_group(u64::from(group.generation))),
                        6 => tasks.release(u64::from(group.generation)).unwrap(),
                        _ => {}
                    }
                    assert!(groups.finish(call, 0));
                });
                if !published && groups.result(group).is_some() {
                    commands.finish_spell_group(id).unwrap();
                    published = true;
                }
                assert_eq!(
                    snapshot(&commands, &groups, &tasks, allocated),
                    expected["groups"]
                );
            }
            assert_eq!(*commands.battle.rng(), rng);
            assert_eq!(
                commands.battle.actor(source).unwrap().vitals.current.mp,
                100
            );
        }
    }

    #[test]
    fn combined_spell_rejection_precedes_preparation_and_does_not_redirect_started_casts() {
        use fileformats::pal3::gdb::CombinedActionDefinition;
        let data = crate::openpal3::loaders::stats::test_data_with_combined_actions(
            party_spell_data(),
            vec![CombinedActionDefinition {
                name: "Combo501".into(),
                id: 501,
                action: 301,
                roles: [101, 102, 0, 0],
                formations: [0; 4],
                weapons: [0; 4],
                conditions: [-1, 26, -1, -1],
                target_mode: 2,
                amounts: [-1, 0, 0],
            }],
        );
        for rank in [0, 3] {
            let baseline = party_caster(0, 301, rank, 20);
            let mut actors = std::array::from_fn(|slot| baseline.battle().actor(slot).cloned());
            actors[4] = actors[0].clone();
            actors[4].as_mut().unwrap().poison.active[0] = true;
            let mut commands = BattleCommands::new(
                BattleState::new(actors.clone(), Opening::PartyReady, 6, 200)
                    .with_party_magic(baseline.battle().party_magic().unwrap().clone())
                    .with_combined_actions(&data),
            );
            commands.set_running(true);
            assert!(commands.set_selection_source(Some(0)));
            let id = commands
                .queue_player_spell(0, 301, SpellTargets::Single(5), &data)
                .unwrap();
            let events = commands.advance_to(0.).unwrap();
            assert_eq!(
                events,
                vec![CommandEvent::CombinedReady {
                    id,
                    source: 0,
                    combined_id: 501,
                }]
            );
            let report = commands.resolve_combined_action_command(id, &data).unwrap();
            assert_eq!(report.combined_id, 501);
            assert_eq!(report.targets.len(), 1);
            assert!(report.targets[0].hp_change < 0);
            assert_eq!(commands.battle().actor(0).unwrap().vitals.current.mp, 100);

            // Already-started cast is not redirected if partner meets condition mid-preparation.
            let mut commands = BattleCommands::new(
                BattleState::new(actors, Opening::PartyReady, 6, 200)
                    .with_party_magic(baseline.battle().party_magic().unwrap().clone())
                    .with_combined_actions(&data),
            );
            commands.set_running(true);
            assert!(commands.set_selection_source(Some(0)));
            assert!(commands.battle.set_poison(4, 0, false).unwrap());
            let id = commands
                .queue_player_spell(0, 301, SpellTargets::Single(5), &data)
                .unwrap();
            assert!(
                commands
                    .advance_to(0.)
                    .unwrap()
                    .iter()
                    .any(|event| matches!(
                        event, CommandEvent::SpellPreparing { id: started, .. } if *started == id
                    ))
            );
            assert!(commands.battle.set_poison(4, 0, true).unwrap());
            commands.advance_to(0.016).unwrap();
            assert_eq!(commands.battle().actor(0).unwrap().vitals.current.mp, 100);
            assert_eq!(commands.battle().actor(5).unwrap().vitals.current.hp, 10000);
        }
    }

    #[test]
    fn fatal_selector_releases_the_meter_without_releasing_its_ui_index_or_pause() {
        for source in 0..5 {
            let baseline = battle();
            let mut actors = std::array::from_fn(|_| None);
            actors[source] = baseline.actor(0).cloned();
            actors[5] = baseline.actor(5).cloned();
            let mut commands =
                BattleCommands::new(BattleState::new(actors, Opening::PartyReady, 1, 0));
            assert!(commands.set_selection_source(Some(source)));
            commands.set_paused(true);
            commands.battle.timeline_mut().hold_actor(5, true);
            commands.battle.mutate_hp_for_test(source, -10000);
            assert!(commands.take_deaths()[source]);
            assert!(commands.battle.timeline().meter(source).unwrap().held());
            for _ in 0..2 {
                assert!(commands.set_selection_source(Some(source)));
                assert_eq!(commands.selection_source, Some(source));
                assert!(!commands.battle.timeline().meter(source).unwrap().held());
                assert!(commands.battle.timeline().meter(5).unwrap().held());
                assert!(commands.battle.timeline().paused());
                assert!(commands.queue_attack(source, 5).is_err());
            }
            assert!(commands.set_selection_source(None));
            assert!(!commands.set_selection_source(Some(source)));
        }
    }

    #[test]
    fn selector_hold_keeps_its_source_admissible_and_transfers_only_to_its_action() {
        for source in 0..5 {
            let baseline = battle();
            let mut actors = std::array::from_fn(|_| None);
            actors[source] = baseline.actor(0).cloned();
            actors[5] = baseline.actor(5).cloned();
            let mut commands =
                BattleCommands::new(BattleState::new(actors, Opening::PartyReady, 1, 0));
            commands
                .battle
                .timeline_mut()
                .set_progress(5, READY_THRESHOLD, 0, false);
            commands.battle.timeline_mut().hold_actor(5, true);
            commands.battle.timeline_mut().hold_actor(source, true);
            assert!(!commands.set_selection_source(Some(source)));
            assert!(commands.battle.timeline().meter(source).unwrap().held());
            commands.battle.timeline_mut().hold_actor(source, false);
            assert!(commands.set_selection_source(Some(source)));
            assert!(commands.battle.timeline().meter(source).unwrap().held());
            assert_eq!(commands.ready_actors().collect::<Vec<_>>(), vec![source]);
            assert!(!commands.set_selection_source(Some(5)));
            assert!(!commands.set_selection_source(Some((source + 1) % 5)));
            assert_eq!(
                commands.queue_attack(5, source),
                Err(CommandError::NotReady)
            );
            assert!(commands.queue_attack(source, 10).is_err());
            assert!(commands.battle.timeline().meter(source).unwrap().held());

            assert!(commands.set_selection_source(None));
            assert!(!commands.battle.timeline().meter(source).unwrap().held());
            assert!(commands.battle.timeline().meter(5).unwrap().held());
            assert!(commands.set_selection_source(Some(source)));
            let id = commands.queue_attack(source, 5).unwrap();
            assert!(!commands.ready_actors().any(|slot| slot == source));
            assert!(commands.set_selection_source(None));
            assert!(commands.battle.timeline().meter(source).unwrap().held());
            commands.cancel(id).unwrap();
            assert!(!commands.battle.timeline().meter(source).unwrap().held());
            assert!(commands.ready_actors().any(|slot| slot == source));

            assert!(commands.set_selection_source(Some(source)));
            let id = commands.queue_attack(source, 5).unwrap();
            assert!(commands.set_selection_source(None));
            assert!(commands.advance_to(0.).unwrap().iter().any(
                |event| matches!(event, CommandEvent::Started { id: started, .. } if *started == id)
            ));
            assert!(commands.battle.timeline().meter(source).unwrap().held());
            commands.complete(id).unwrap();
            assert!(!commands.battle.timeline().meter(source).unwrap().held());
            assert!(commands.battle.timeline().meter(5).unwrap().held());
            assert!(!commands.set_selection_source(Some(source)));
            assert!(!commands.ready_actors().any(|slot| slot == source));
        }
    }

    #[test]
    fn selector_hold_handoff_releases_for_casting_defend_and_pending_failure() {
        let data = party_spell_data();
        for spell in [false, true] {
            let mut commands = party_caster(0, 301, 2, 3);
            assert!(commands.set_selection_source(Some(0)));
            let id = if spell {
                commands.queue_player_spell(0, 301, SpellTargets::Single(5), &data)
            } else {
                commands.queue_defend(0)
            }
            .unwrap();
            assert!(commands.set_selection_source(None));
            assert!(commands.battle.timeline().meter(0).unwrap().held());
            let events = commands.advance_to(0.).unwrap();
            assert!(events.iter().any(|event| if spell {
                matches!(event, CommandEvent::SpellPreparing { id: started, .. } if *started == id)
            } else {
                matches!(event, CommandEvent::DefendStarted { id: started, .. } if *started == id)
            }));
            assert!(!commands.battle.timeline().meter(0).unwrap().held());
            commands.cancel(id).unwrap();
        }
        let mut commands = party_caster(0, 301, 2, 3);
        assert!(commands.set_selection_source(Some(0)));
        let id = commands
            .queue_player_spell(0, 301, SpellTargets::Single(5), &data)
            .unwrap();
        commands.cancel(id).unwrap();
        assert!(commands.battle.timeline().meter(0).unwrap().held());
        let id = commands
            .queue_player_spell(0, 301, SpellTargets::Single(5), &data)
            .unwrap();
        assert!(commands.set_selection_source(None));
        commands.battle.timeline_mut().reset_progress(0);
        assert_eq!(
            commands.advance_to(0.).unwrap(),
            vec![CommandEvent::SpellCancelled {
                id,
                reason: SpellCancelReason::Interrupted,
            }]
        );
        assert!(!commands.battle.timeline().meter(0).unwrap().held());

        let mut commands = BattleCommands::new(battle());
        assert!(commands.set_selection_source(Some(0)));
        let id = commands.queue_attack(0, 5).unwrap();
        assert!(commands.set_selection_source(None));
        let mut actors = std::array::from_fn(|_| None);
        actors[0] = commands.battle.actor(0).cloned();
        commands.battle = BattleState::new(actors, Opening::PartyReady, 1, 0);
        commands.battle.timeline_mut().hold_actor(0, true);
        assert!(commands.advance_to(0.).unwrap().iter().any(
            |event| matches!(event, CommandEvent::Cancelled { id: cancelled, .. } if *cancelled == id)
        ));
        assert!(!commands.battle.timeline().meter(0).unwrap().held());
    }

    #[test]
    fn owned_party_command_uses_authored_casting_and_credits_only_one_timed_effect() {
        use fileformats::pal3::effect_link::EffectLinks;
        let data = party_spell_data();
        let mut commands = party_caster(0, 301, 3, 3);
        let id = commands
            .queue_player_spell(0, 301, SpellTargets::Single(5), &data)
            .unwrap();
        assert_eq!(
            commands.queue_player_spell(0, 301, SpellTargets::Single(5), &data),
            Err(CommandError::Busy)
        );
        assert!(commands.advance_to(0.0).unwrap().iter().any(
            |event| matches!(event, CommandEvent::SpellReady { id: ready, .. } if *ready == id)
        ));
        let mut bytes = vec![0; 384 * 60];
        bytes[..4].copy_from_slice(&301u32.to_le_bytes());
        bytes[4..8].copy_from_slice(&(-1i32).to_le_bytes());
        bytes[32..36].copy_from_slice(&(-1i32).to_le_bytes());
        for (offset, time) in [(24, 0.25f32), (52, 0.75), (28, 1.0)] {
            bytes[offset..offset + 4].copy_from_slice(&time.to_le_bytes());
        }
        let plan = commands
            .start_authored_spell_presentation(id, &EffectLinks::read(&bytes).unwrap(), &data)
            .unwrap();
        assert_eq!(plan.animation, "z06");
        let signals = spell_signals();
        for time in [0.0, 0.25, 0.75] {
            let report = commands
                .advance_spell_presentation(id, time, signals, [true; ACTOR_SLOTS], &data)
                .unwrap();
            assert!(report.effect.is_none());
            assert_eq!(commands.battle().actor(0).unwrap().vitals.current.mp, 100);
            assert_eq!(
                commands
                    .battle()
                    .party_magic()
                    .unwrap()
                    .progress(0, 301)
                    .unwrap()
                    .uses,
                0
            );
        }
        let mut animating = signals;
        animating.actor_idle = false;
        let hit = commands
            .advance_spell_presentation(id, 1.0, animating, [true; ACTOR_SLOTS], &data)
            .unwrap();
        assert!(!hit.presentation.ended);
        assert_eq!(hit.effect.unwrap().mp_change, -20);
        assert!(commands.battle().actor(5).unwrap().vitals.current.hp < 10000);
        let after = *commands.battle().rng();
        let finish = commands
            .advance_spell_presentation(id, 1.1, signals, [true; ACTOR_SLOTS], &data)
            .unwrap();
        assert!(finish.presentation.ended);
        assert!(finish.effect.is_none());
        commands.complete(id).unwrap();
        assert_eq!(*commands.battle().rng(), after);
        assert_eq!(commands.battle().actor(0).unwrap().vitals.current.mp, 80);
        let progress = commands
            .battle()
            .party_magic()
            .unwrap()
            .progress(0, 301)
            .unwrap();
        assert_eq!((progress.level, progress.uses), (3, 1));
    }

    #[test]
    fn interrupted_party_preparation_never_pays_or_credits_and_can_be_reselected() {
        let data = party_spell_data();
        let mut commands = party_caster(0, 301, 0, 3);
        assert_eq!(
            commands.queue_player_spell(0, 302, SpellTargets::Single(5), &data),
            Err(CommandError::Spell(SpellError::NotOwned))
        );
        assert_eq!(commands.next_id, 0);
        let id = commands
            .queue_player_spell(0, 301, SpellTargets::Single(5), &data)
            .unwrap();
        let before = *commands.battle().rng();
        commands.advance_to(0.0).unwrap();
        assert_eq!(
            commands.start_spell_presentation(id, spell_timing()),
            Err(CommandError::NotStarted)
        );
        commands
            .battle
            .timeline_mut()
            .set_progress(0, 5750, 0, false);
        assert_eq!(
            commands.advance_to(0.0).unwrap(),
            [CommandEvent::SpellCancelled {
                id,
                reason: SpellCancelReason::Interrupted
            }]
        );
        assert_eq!(commands.battle().actor(0).unwrap().vitals.current.mp, 100);
        assert_eq!(
            commands
                .battle()
                .party_magic()
                .unwrap()
                .progress(0, 301)
                .unwrap()
                .uses,
            0
        );
        assert_eq!(*commands.battle().rng(), before);
        assert_eq!(
            commands.queue_player_spell(0, 301, SpellTargets::Single(5), &data),
            Err(CommandError::NotReady)
        );
        commands
            .battle
            .timeline_mut()
            .set_progress(0, READY_THRESHOLD, 0, false);
        assert!(
            commands
                .queue_player_spell(0, 301, SpellTargets::Single(5), &data)
                .is_ok()
        );
    }

    #[test]
    #[ignore = "requires original assets and PAL3_PARTY_CASTING_ORACLE"]
    fn original_party_preparation_and_timed_dispatch_match_owned_commands() {
        use common::store_ext::StoreExt2;
        let vfs = packfs::init_virtual_fs(std::env::var("PAL3_ASSET_PATH").unwrap(), None);
        let data = crate::openpal3::loaders::stats::StatsData::load(
            &vfs.read_to_end("/basedata/basedata/cbdata/PAL3_Softstar.gdb")
                .unwrap(),
            &vfs.read_to_end_from_gbk("/basedata/basedata/datascript/combat.ini")
                .unwrap(),
        )
        .unwrap();
        let oracle: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_PARTY_CASTING_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        let preparation = oracle["preparation"].as_array().unwrap();
        let effects = oracle["effects"].as_array().unwrap();
        assert!(!preparation.is_empty() && !effects.is_empty());
        let targets = |spell| {
            if data.magic(spell).unwrap().target_mode == 3 {
                SpellTargets::Single(5)
            } else {
                let mut mask = [false; ACTOR_SLOTS];
                mask[5] = true;
                SpellTargets::Group(mask)
            }
        };
        for case in preparation {
            let source = case["source"].as_u64().unwrap() as usize;
            let spell = case["spell_id"].as_u64().unwrap() as u32;
            let mut commands = party_caster(
                source,
                spell,
                case["rank"].as_u64().unwrap() as u8,
                case["speed"].as_i64().unwrap() as i32,
            );
            commands.battle.timeline_mut().begin_action(source, 35);
            commands.battle.timeline_mut().set_progress(
                source,
                READY_THRESHOLD,
                case["action"].as_i64().unwrap() as i32,
                false,
            );
            let id = commands
                .queue_player_spell(source, spell, targets(spell), &data)
                .unwrap_or_else(|error| panic!("party preparation {case}: {error:?}"));
            commands.advance_to(0.0).unwrap();
            let meter = commands.battle().timeline().meter(source).unwrap();
            assert_eq!(
                [
                    meter.ready,
                    meter.action,
                    i32::from(meter.action_rate),
                    i32::from(meter.preparing)
                ],
                ["ready", "action", "rate", "preparing"].map(|name| if name == "preparing" {
                    i32::from(case["started"][name].as_bool().unwrap())
                } else {
                    case["started"][name].as_i64().unwrap() as i32
                }),
                "party preparation start {case}"
            );
            let slot = commands.find(id).unwrap();
            if commands.queue[slot].unwrap().spell.unwrap().phase == SpellPhase::Preparing {
                match case["phase"].as_str().unwrap() {
                    "ready" => {
                        commands.battle.timeline_mut().set_progress(
                            source,
                            0,
                            READY_THRESHOLD,
                            true,
                        );
                    }
                    "interrupted" => {
                        commands
                            .battle
                            .timeline_mut()
                            .set_progress(source, 5750, 0, false);
                    }
                    "defeated" => {
                        let meter = *commands.battle().timeline().meter(source).unwrap();
                        let mut actors =
                            std::array::from_fn(|slot| commands.battle().actor(slot).cloned());
                        actors[source].as_mut().unwrap().vitals.enabled = false;
                        commands.battle = BattleState::new(actors, Opening::PartyReady, 6, 200)
                            .with_party_magic(commands.battle().party_magic().unwrap().clone());
                        commands
                            .battle
                            .timeline_mut()
                            .begin_action(source, meter.action_rate);
                        commands.battle.timeline_mut().set_progress(
                            source,
                            meter.ready,
                            meter.action,
                            meter.preparing,
                        );
                    }
                    _ => {}
                }
                let mut silenced = [false; ACTOR_SLOTS];
                silenced[source] = case["phase"] == "silenced";
                commands
                    .advance_to_with_casting_signals(0.0, [0; ACTOR_SLOTS], silenced)
                    .unwrap();
            }
            let meter = commands.battle().timeline().meter(source).unwrap();
            assert_eq!(
                (
                    meter.ready,
                    meter.action,
                    meter.action_rate,
                    meter.preparing,
                    meter.held()
                ),
                (
                    case["result"]["ready"].as_i64().unwrap() as i32,
                    case["result"]["action"].as_i64().unwrap() as i32,
                    case["result"]["rate"].as_u64().unwrap() as u8,
                    case["result"]["preparing"].as_bool().unwrap(),
                    case["result"]["held"].as_bool().unwrap()
                ),
                "party preparation result {case}"
            );
            assert_eq!(
                commands.find(id).ok().is_some_and(|slot| {
                    commands.queue[slot].unwrap().spell.unwrap().phase == SpellPhase::Preparing
                }),
                case["active"].as_bool().unwrap(),
                "{case}"
            );
            assert_eq!(
                commands
                    .battle()
                    .party_magic()
                    .unwrap()
                    .progress(source as i32, spell)
                    .unwrap()
                    .uses,
                0
            );
        }
        for case in effects {
            let source = case["source"].as_u64().unwrap() as usize;
            let spell = case["spell_id"].as_u64().unwrap() as u32;
            let mut commands = party_caster(source, spell, 3, 3);
            let id = commands
                .queue_player_spell(source, spell, targets(spell), &data)
                .unwrap();
            commands.advance_to(0.0).unwrap();
            commands
                .start_spell_presentation(id, spell_timing())
                .unwrap();
            let mut actors = std::array::from_fn(|slot| commands.battle().actor(slot).cloned());
            actors[source].as_mut().unwrap().vitals.enabled = case["enabled"].as_bool().unwrap();
            if case["affordable"] == false {
                actors[source].as_mut().unwrap().vitals.current.mp = 0;
            }
            commands.battle = BattleState::new(actors, Opening::PartyReady, 6, 200)
                .with_party_magic(commands.battle().party_magic().unwrap().clone());
            let report = commands
                .advance_spell_presentation(
                    id,
                    case["elapsed"].as_f64().unwrap() as f32,
                    SpellAnimationSignals {
                        group_valid: case["valid_group"].as_bool().unwrap(),
                        actor_idle: case["idle"].as_bool().unwrap(),
                        aborted: case["aborted"].as_bool().unwrap(),
                    },
                    [true; ACTOR_SLOTS],
                    &data,
                )
                .unwrap();
            assert_eq!(report.effect.is_some(), case["dispatches"] == 1, "{case}");
            assert_eq!(
                report.presentation.ended,
                case["ended"].as_bool().unwrap(),
                "{case}"
            );
            let visuals: Vec<_> = [
                report.presentation.first_visual,
                report.presentation.second_visual,
            ]
            .into_iter()
            .enumerate()
            .filter_map(|(i, value)| value.then_some(i + 1))
            .collect();
            assert_eq!(serde_json::json!(visuals), case["visuals"], "{case}");
            assert_eq!(
                commands
                    .battle()
                    .party_magic()
                    .unwrap()
                    .progress(source as i32, spell)
                    .unwrap()
                    .uses,
                u8::from(report.effect.is_some()),
                "{case}"
            );
        }
        eprintln!(
            "Compared {} native owned party preparations and {} timed callbacks",
            preparation.len(),
            effects.len()
        );
    }

    #[test]
    fn authored_presentation_rejects_missing_or_invalid_timing_before_holding_caster() {
        use fileformats::pal3::effect_link::EffectLinks;
        let (mut commands, profile, data) = caster();
        let id = commands
            .queue_enemy_spell(5, &profile, 215, SpellTargets::Single(0), &data)
            .unwrap();
        commands.advance_to(0.0).unwrap();
        let mut bytes = vec![0; 384 * 60];
        let empty = EffectLinks::read(&bytes).unwrap();
        assert_eq!(
            commands.start_authored_spell_presentation(id, &empty, &data),
            Err(CommandError::UnknownEffectLink)
        );
        bytes[..4].copy_from_slice(&215u32.to_le_bytes());
        bytes[4..8].copy_from_slice(&379i32.to_le_bytes());
        bytes[28..32].copy_from_slice(&f32::NAN.to_le_bytes());
        bytes[32..36].copy_from_slice(&(-1i32).to_le_bytes());
        let invalid = EffectLinks::read(&bytes).unwrap();
        assert_eq!(
            commands.start_authored_spell_presentation(id, &invalid, &data),
            Err(CommandError::InvalidSpellTiming)
        );
        assert!(!commands.battle().timeline().meter(5).unwrap().held());
        assert_eq!(
            commands.battle().timeline().meter(5).unwrap().action,
            READY_THRESHOLD
        );
        bytes[28..32].copy_from_slice(&2.0f32.to_le_bytes());
        let links = EffectLinks::read(&bytes).unwrap();
        let plan = commands
            .start_authored_spell_presentation(id, &links, &data)
            .unwrap();
        assert_eq!(plan.animation, "x1");
        assert_eq!(plan.stages[0].unwrap().effect_id, 379);
        assert!(plan.stages[1].is_none());
        assert!(commands.battle().timeline().meter(5).unwrap().held());
    }

    #[test]
    #[ignore = "requires original assets and PAL3_EFFECT_LINK_ORACLE"]
    fn original_authored_effect_links_and_casting_assets_match() {
        use crate::openpal3::loaders::stats::StatsData;
        use common::store_ext::StoreExt2;
        use fileformats::pal3::effect_link::EffectLinks;
        let vfs = packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").expect("PAL3_ASSET_PATH"),
            None,
        );
        let bytes = vfs
            .read_to_end("/basedata/basedata/cbdata/efflinker.dat")
            .unwrap();
        let links = EffectLinks::read(&bytes).unwrap();
        let database = vfs
            .read_to_end("/basedata/basedata/cbdata/PAL3_Softstar.gdb")
            .unwrap();
        let combat = vfs
            .read_to_end_from_gbk("/basedata/basedata/datascript/combat.ini")
            .unwrap();
        let data = StatsData::load(&database, &combat).unwrap();
        let fixtures: serde_json::Value = serde_json::from_slice(
            &std::fs::read(
                std::env::var("PAL3_EFFECT_LINK_ORACLE").expect("PAL3_EFFECT_LINK_ORACLE"),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(
            links.iter().count(),
            fixtures["records"].as_array().unwrap().len()
        );
        for expected in fixtures["records"].as_array().unwrap() {
            let link = links
                .get(expected["action_id"].as_u64().unwrap() as u32)
                .unwrap();
            assert_eq!(
                link.effect_time.to_bits(),
                (expected["effect"].as_f64().unwrap() as f32).to_bits()
            );
            for (index, stage) in link.stages.iter().enumerate() {
                let expected = &expected["stages"][index];
                assert_eq!(
                    stage.effect_id,
                    expected["effect_id"].as_i64().unwrap() as i32
                );
                assert_eq!(
                    stage.start_time.to_bits(),
                    (expected["start"].as_f64().unwrap() as f32).to_bits()
                );
                for axis in 0..3 {
                    assert_eq!(
                        stage.position[axis].to_bits(),
                        (expected["position"][axis].as_f64().unwrap() as f32).to_bits()
                    );
                }
                for flag in 0..4 {
                    assert_eq!(
                        u64::from(stage.position_flags[flag]),
                        expected["flags"][flag].as_u64().unwrap()
                    );
                }
            }
        }
        for case in fixtures["callbacks"].as_array().unwrap() {
            let id = case["spell_id"].as_u64().unwrap() as u32;
            let link = links.get(id).unwrap();
            let mut presentation = SpellPresentation::new(SpellTiming {
                first_visual: link.stages[0].start_time,
                second_visual: link.stages[1].start_time,
                effect: link.effect_time,
            });
            let step = presentation
                .advance(
                    case["elapsed"].as_f64().unwrap() as f32,
                    SpellPresentationSignals {
                        group_valid: case["group_valid"].as_bool().unwrap(),
                        actor_idle: case["idle"].as_bool().unwrap(),
                        actor_enabled: true,
                        affordable: true,
                        aborted: false,
                    },
                )
                .unwrap();
            assert_eq!(
                u64::from(step.apply_effect),
                case["dispatches"].as_u64().unwrap(),
                "{case}"
            );
            assert_eq!(step.ended, case["ended"].as_bool().unwrap(), "{case}");
            let shown: Vec<_> = [step.first_visual, step.second_visual]
                .into_iter()
                .enumerate()
                .filter_map(|(index, shown)| shown.then_some(index as u64 + 1))
                .collect();
            let expected: Vec<_> = case["visuals"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_u64().unwrap())
                .collect();
            assert_eq!(shown, expected, "{case}");
            if let Some(parameter) = case["parameter"].as_f64() {
                let expected = fixtures["motions"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|motion| {
                        motion["slot"] == 5 && motion["parameter"].as_f64() == Some(parameter)
                    })
                    .unwrap();
                assert_eq!(
                    enemy_cast_animation(&data, 706, id).unwrap(),
                    expected["name"].as_str().unwrap(),
                    "{case}"
                );
            }
        }
        let profile = EnemyAiProfile::from_role(data.combat_role(706).unwrap());
        for spell_id in [207, 215] {
            let (mut commands, _, _) = caster();
            let id = commands
                .queue_enemy_spell(5, &profile, spell_id, SpellTargets::Single(0), &data)
                .unwrap();
            commands.advance_to(0.0).unwrap();
            commands.advance_to(4.0).unwrap();
            commands.advance_to(4.0).unwrap();
            let plan = commands
                .start_authored_spell_presentation(id, &links, &data)
                .unwrap();
            let motion = vfs
                .read_to_end(format!(
                    "/basedata/basedata/ROLE/B06/{}.mv3",
                    plan.animation
                ))
                .unwrap();
            let model = fileformats::mv3::read_mv3(&mut std::io::Cursor::new(motion)).unwrap();
            assert!(model.duration > 0);
            assert!(
                model
                    .models
                    .iter()
                    .any(|model| model.frame_count > 0 && model.vertex_per_frame > 0)
            );
            let first = commands
                .advance_spell_presentation(id, 0.0, spell_signals(), [true; ACTOR_SLOTS], &data)
                .unwrap();
            assert!(first.presentation.start_animation && first.presentation.first_visual);
            assert!(first.effect.is_none());
            assert!(
                commands
                    .advance_spell_presentation(
                        id,
                        1.99,
                        spell_signals(),
                        [true; ACTOR_SLOTS],
                        &data
                    )
                    .unwrap()
                    .effect
                    .is_none()
            );
            let effect = commands
                .advance_spell_presentation(id, 2.0, spell_signals(), [true; ACTOR_SLOTS], &data)
                .unwrap();
            assert_eq!(effect.effect.unwrap().mp_change, -20);
            assert!(
                commands
                    .battle()
                    .actor(0)
                    .unwrap()
                    .poison
                    .active
                    .contains(&true)
            );
        }
    }

    #[test]
    fn casting_prepares_then_applies_poison_and_costs_only_at_effect_time() {
        let (mut commands, profile, data) = caster();
        let id = commands
            .queue_enemy_spell(5, &profile, 207, SpellTargets::Single(0), &data)
            .unwrap();
        assert_eq!(
            commands.advance_to(0.0).unwrap(),
            vec![CommandEvent::SpellPreparing {
                id,
                source: 5,
                spell_id: 207
            }]
        );
        assert_eq!(
            commands.battle().timeline().meter(5).unwrap().action_rate,
            70
        );
        assert!(!commands.battle().timeline().meter(5).unwrap().held());
        commands.advance_to(4.0).unwrap();
        assert_eq!(commands.battle().actor(5).unwrap().vitals.current.mp, 100);
        assert_eq!(
            commands.advance_to(4.0).unwrap(),
            vec![CommandEvent::SpellReady {
                id,
                source: 5,
                spell_id: 207
            }]
        );
        commands
            .start_spell_presentation(id, spell_timing())
            .unwrap();
        assert!(commands.battle().timeline().meter(5).unwrap().held());
        let first = commands
            .advance_spell_presentation(id, 0.0, spell_signals(), [true; ACTOR_SLOTS], &data)
            .unwrap();
        assert!(first.presentation.start_animation && first.effect.is_none());
        let visual = commands
            .advance_spell_presentation(id, 0.5, spell_signals(), [true; ACTOR_SLOTS], &data)
            .unwrap();
        assert!(visual.presentation.first_visual && !visual.presentation.ended);
        assert_eq!(commands.battle().actor(5).unwrap().vitals.current.mp, 100);
        let effect = commands
            .advance_spell_presentation(id, 1.0, spell_signals(), [true; ACTOR_SLOTS], &data)
            .unwrap();
        assert!(effect.presentation.ended);
        assert_eq!(effect.effect.unwrap().mp_change, -20);
        assert!(commands.battle().actor(0).unwrap().poison.active[0]);
        assert_eq!(commands.battle().actor(0).unwrap().vitals.current.hp, 10000);
        commands.complete(id).unwrap();
        assert!(!commands.battle().timeline().meter(5).unwrap().held());
        assert_eq!(
            commands.advance_spell_presentation(
                id,
                2.0,
                spell_signals(),
                [true; ACTOR_SLOTS],
                &data
            ),
            Err(CommandError::UnknownAction)
        );
    }

    #[test]
    fn resident_guard_expiry_defers_only_an_earlier_cast_callback() {
        let data = party_spell_data();
        for source in [0, 4] {
            for rank in [0, 3] {
                for expire_guard in [false, true] {
                    let original = party_caster(source, 301, rank, 20);
                    let other = if source == 0 { 4 } else { 0 };
                    let mut actors =
                        std::array::from_fn(|slot| original.battle.actor(slot).cloned());
                    actors[other] = actors[source].clone();
                    let mut commands = BattleCommands::new(
                        BattleState::new(actors, Opening::PartyReady, 6, 200)
                            .with_party_magic(original.battle.party_magic().unwrap().clone()),
                    );
                    let guard = commands.queue_defend(other).unwrap();
                    commands.advance_to(0.).unwrap();
                    commands.complete(guard).unwrap();
                    let id = commands
                        .queue_player_spell(source, 301, SpellTargets::Single(5), &data)
                        .unwrap();
                    if rank == 0 {
                        commands.advance_to(0.).unwrap();
                        commands.battle.timeline_mut().set_progress(
                            source,
                            0,
                            READY_THRESHOLD,
                            true,
                        );
                    }
                    let mut turns = [0; ACTOR_SLOTS];
                    turns[other] = i32::from(expire_guard);
                    let events = commands.advance_to_with_turns(0., turns).unwrap();
                    assert_eq!(
                        events.iter().any(
                            |event| matches!(event, CommandEvent::SpellReady { id: ready, .. } if *ready == id)
                        ),
                        !expire_guard
                    );
                    assert_eq!(commands.find(guard).is_ok(), !expire_guard);
                    if expire_guard {
                        assert_eq!(
                            commands.start_spell_presentation(id, spell_timing()),
                            Err(CommandError::NotStarted)
                        );
                        let meter = commands.battle.timeline().meter(source).unwrap();
                        assert_eq!(
                            (meter.ready, meter.action, meter.preparing, meter.held()),
                            (0, READY_THRESHOLD, true, false)
                        );
                        assert_eq!(
                            commands.advance_to(0.).unwrap(),
                            vec![CommandEvent::SpellReady {
                                id,
                                source,
                                spell_id: 301
                            }]
                        );
                    }
                    commands
                        .start_spell_presentation(id, spell_timing())
                        .unwrap();
                    let meter = commands.battle.timeline().meter(source).unwrap();
                    assert_eq!(
                        (meter.ready, meter.action, meter.preparing, meter.held()),
                        (0, 0, false, true)
                    );
                    assert!(commands.advance_to(0.).unwrap().is_empty());
                }
            }
        }
    }

    #[test]
    fn entry_manager_starts_earlier_actions_next_scan_but_later_actions_in_the_same_scan() {
        let data = party_spell_data();
        for occupied_earlier in [false, true] {
            let original = party_caster(0, 301, 0, 20);
            let mut actors = std::array::from_fn(|slot| original.battle.actor(slot).cloned());
            actors[4] = actors[0].clone();
            let mut commands = BattleCommands::new(
                BattleState::new(actors, Opening::PartyReady, 6, 200)
                    .with_party_magic(original.battle.party_magic().unwrap().clone()),
            );
            commands.set_running(true);
            if occupied_earlier {
                let guard = commands.queue_defend(4).unwrap();
                commands.advance_to(0.).unwrap();
                commands.complete(guard).unwrap();
            }
            assert!(commands.set_selection_source(Some(0)));
            assert!(
                commands
                    .advance_before_player_manager(0.)
                    .unwrap()
                    .is_empty()
            );
            let id = commands
                .queue_player_spell(0, 301, SpellTargets::Single(5), &data)
                .unwrap();
            assert!(commands.set_selection_source(None));
            let events = commands.advance_after_player_manager(0.).unwrap();
            assert_eq!(
                events.iter().any(|event| matches!(
                    event, CommandEvent::SpellPreparing { id: started, .. } if *started == id
                )),
                occupied_earlier
            );
            if !occupied_earlier {
                let meter = commands.battle.timeline().meter(0).unwrap();
                assert_eq!(
                    (meter.ready, meter.action, meter.preparing, meter.held()),
                    (READY_THRESHOLD, 0, false, true)
                );
                assert!(commands.advance_before_player_manager(0.016).unwrap().iter().any(
                    |event| matches!(event, CommandEvent::SpellPreparing { id: started, .. } if *started == id)
                ));
            }
            commands.set_paused(true);
            commands.advance_after_player_manager(0.016).unwrap();
            let meter = commands.battle.timeline().meter(0).unwrap();
            assert_eq!(
                (meter.ready, meter.action, meter.preparing, meter.held()),
                (0, 0, true, false)
            );
        }
    }

    #[test]
    fn full_cast_callback_pool_rejects_without_accepting_or_losing_the_cast() {
        let (mut commands, profile, data) = caster();
        let id = commands
            .queue_enemy_spell(5, &profile, 215, SpellTargets::Single(0), &data)
            .unwrap();
        let pending = commands.queue[commands.find(id).unwrap()];
        commands.queue.fill(pending);
        assert_eq!(commands.advance_to(0.), Err(CommandError::QueueFull));
        assert_eq!(commands.spell_action(id).unwrap(), (5, 215));
        assert_eq!(
            commands.start_spell_presentation(id, spell_timing()),
            Err(CommandError::NotStarted)
        );
        assert!(!commands.battle.timeline().meter(5).unwrap().held());
    }

    #[test]
    fn fourth_spell_is_instant_but_interrupted_preparation_keeps_half_readiness() {
        let (mut commands, profile, data) = caster();
        let id = commands
            .queue_enemy_spell(5, &profile, 215, SpellTargets::Single(0), &data)
            .unwrap();
        assert_eq!(
            commands.advance_to(0.0).unwrap(),
            vec![
                CommandEvent::SpellPreparing {
                    id,
                    source: 5,
                    spell_id: 215
                },
                CommandEvent::SpellReady {
                    id,
                    source: 5,
                    spell_id: 215
                },
            ]
        );
        assert_eq!(commands.complete(id), Err(CommandError::NotStarted));
        commands.cancel(id).unwrap();
        assert_eq!(commands.battle().timeline().meter(5).unwrap().ready, 5750);
        commands
            .battle
            .timeline_mut()
            .set_progress(5, READY_THRESHOLD, 0, false);
        let id = commands
            .queue_enemy_spell(5, &profile, 207, SpellTargets::Single(0), &data)
            .unwrap();
        commands.advance_to(0.0).unwrap();
        commands.battle.timeline_mut().cancel_action(5);
        assert_eq!(
            commands.advance_to(0.0).unwrap(),
            vec![CommandEvent::SpellCancelled {
                id,
                reason: SpellCancelReason::Interrupted
            }]
        );
        assert_eq!(commands.battle().timeline().meter(5).unwrap().ready, 5750);
        assert_eq!(commands.battle().actor(5).unwrap().vitals.current.mp, 100);
    }

    #[test]
    fn dead_preparing_caster_is_retired_even_when_another_enemy_survives() {
        let (original, profile, data) = caster();
        let mut actors = std::array::from_fn(|_| None);
        actors[0] = original.battle.actor(0).cloned();
        actors[5] = original.battle.actor(5).cloned();
        actors[5].as_mut().unwrap().vitals.current.hp = 1;
        actors[10] = original.battle.actor(5).cloned();
        let mut commands =
            BattleCommands::new(BattleState::new(actors, Opening::EnemiesReady, 1, 0));
        commands.set_running(true);
        let id = commands
            .queue_enemy_spell(5, &profile, 207, SpellTargets::Single(0), &data)
            .unwrap();
        commands.advance_to(0.).unwrap();
        assert!(commands.battle.timeline().meter(5).unwrap().preparing);
        commands.battle.resolve_physical(0, 5).unwrap();
        commands.normalize_resources();
        assert!(!commands.enemies_disabled());
        assert_eq!(
            commands.advance_to(0.).unwrap(),
            vec![CommandEvent::SpellCancelled {
                id,
                reason: SpellCancelReason::Interrupted,
            }]
        );
        assert_eq!(commands.spell_action(id), Err(CommandError::UnknownAction));
        assert_eq!(commands.battle.actor(5).unwrap().vitals.current.mp, 100);
        assert!(!commands.battle.timeline().meter(5).unwrap().held());
    }

    #[test]
    fn lost_casting_group_never_spends_resources_or_installs_poison() {
        let (mut commands, profile, data) = caster();
        let id = commands
            .queue_enemy_spell(5, &profile, 215, SpellTargets::Single(0), &data)
            .unwrap();
        commands.advance_to(0.0).unwrap();
        commands
            .start_spell_presentation(id, spell_timing())
            .unwrap();
        let signals = SpellAnimationSignals {
            group_valid: false,
            ..spell_signals()
        };
        let result = commands
            .advance_spell_presentation(id, 2.0, signals, [true; ACTOR_SLOTS], &data)
            .unwrap();
        assert!(result.presentation.ended && result.effect.is_none());
        commands.complete(id).unwrap();
        assert_eq!(commands.battle().actor(5).unwrap().vitals.current.mp, 100);
        assert!(
            !commands
                .battle()
                .actor(0)
                .unwrap()
                .poison
                .active
                .contains(&true)
        );
    }

    #[test]
    fn offensive_ai_queues_real_casting_commands_without_spending_at_submission() {
        let mut saw_spell = false;
        for seed in 0..64 {
            let (mut commands, profile, data) = caster();
            let mut actors = std::array::from_fn(|_| None);
            actors[0] = Some(commands.battle().actor(0).unwrap().clone());
            actors[5] = Some(commands.battle().actor(5).unwrap().clone());
            commands.battle = BattleState::new(actors.clone(), Opening::EnemiesReady, seed, 0);
            let mut expected = BattleState::new(actors, Opening::EnemiesReady, seed, 0);
            let proposal = expected
                .choose_enemy_offensive_action(5, &profile, [true; ACTOR_SLOTS], &data)
                .unwrap();
            let queued = commands
                .queue_enemy_offensive_with_rest(5, &profile, [true; ACTOR_SLOTS], &data)
                .unwrap();
            assert_eq!(*commands.battle().rng(), *expected.rng());
            assert_eq!(commands.battle().actor(5).unwrap().vitals.current.mp, 100);
            match (proposal, queued) {
                (None, None) => {}
                (Some(EnemyAction::Physical { .. }), Some(id)) => {
                    assert!(
                        commands.queue[commands.find(id).unwrap()]
                            .unwrap()
                            .spell
                            .is_none()
                    );
                }
                (Some(EnemyAction::Spell { spell_id, target }), Some(id)) => {
                    saw_spell = true;
                    let spell = commands.queue[commands.find(id).unwrap()]
                        .unwrap()
                        .spell
                        .unwrap();
                    assert_eq!(spell.spell_id, spell_id);
                    assert_eq!(spell.targets, SpellTargets::Single(target.unwrap()));
                    assert!(matches!(
                        commands.advance_to(0.0).unwrap()[0],
                        CommandEvent::SpellPreparing { .. }
                    ));
                }
                _ => panic!("proposal and queued action differ"),
            }
        }
        assert!(saw_spell);
    }

    #[test]
    fn unsupported_accepted_turn_effects_reject_before_processing_other_actors() {
        let mut actors = std::array::from_fn(|_| None);
        actors[0] = Some(battle().actor(0).unwrap().clone());
        let mut enemy = battle().actor(5).unwrap().clone();
        enemy.unsupported_turn_effects = true;
        actors[5] = Some(enemy);
        let mut commands =
            BattleCommands::new(BattleState::new(actors, Opening::EnemiesReady, 1, 0));
        commands.set_running(true);
        commands.battle.set_poison(0, 3, true).unwrap();
        // Merely existing is not a reason to reject a non-due actor.
        assert!(
            commands
                .accept_turns(idle_turns())
                .unwrap()
                .turns
                .is_empty()
        );
        for source in [0, 5] {
            commands
                .battle
                .timeline_mut()
                .set_progress(source, READY_THRESHOLD - 1, 0, false);
        }
        commands.advance_to(1.0).unwrap();
        assert_eq!(
            commands.accept_turns(idle_turns()),
            Err(TurnError::UnsupportedActor(5))
        );
        assert_eq!(commands.processed_turns(), [0; ACTOR_SLOTS]);
        assert_eq!(
            commands.battle().actor(0).unwrap().poison.remaining[3],
            32767
        );
        assert_eq!(commands.battle().actor(0).unwrap().vitals.current.hp, 10000);
    }

    #[test]
    fn accepted_turns_gate_poison_and_do_not_drain_crossing_backlog_in_one_call() {
        let (mut commands, _, _) = caster();
        commands.battle.set_poison(0, 0, true).unwrap();
        for tick in 1..=3 {
            commands
                .battle
                .timeline_mut()
                .set_progress(0, READY_THRESHOLD - 1, 0, false);
            commands.advance_to(tick as f32).unwrap();
        }
        assert_eq!(
            commands
                .battle()
                .timeline()
                .meter(0)
                .unwrap()
                .ready_crossings,
            3
        );
        let mut gates = idle_turns();
        gates.actor_idle[0] = false;
        assert!(commands.accept_turns(gates).unwrap().turns.is_empty());
        gates.actor_idle[0] = true;
        gates.ui_open = true;
        assert!(commands.accept_turns(gates).unwrap().turns.is_empty());
        assert_eq!(commands.battle().actor(0).unwrap().poison.delay[0], 3);
        gates.ui_open = false;
        for accepted in 1..=3 {
            let report = commands.accept_turns(gates).unwrap();
            assert_eq!(report.turns.len(), 1);
            assert_eq!(report.turns[0].processed, accepted);
            assert_eq!(
                commands.battle().actor(0).unwrap().poison.delay[0],
                3 - accepted as i16
            );
        }
        assert!(commands.accept_turns(gates).unwrap().turns.is_empty());
        commands.set_paused(false);
        commands
            .battle
            .timeline_mut()
            .set_progress(0, READY_THRESHOLD - 1, 0, false);
        commands.advance_to(4.0).unwrap();
        commands.accept_turns(gates).unwrap();
        assert_eq!(commands.battle().actor(0).unwrap().vitals.current.hp, 2500);
    }

    #[test]
    fn round_limit_counts_only_slot_ten_and_stops_before_the_next_actor_phase() {
        let mut actors = std::array::from_fn(|_| None);
        for slot in [0, 5, 10] {
            actors[slot] = Some(battle().actor(0).unwrap().clone());
        }
        let mut commands = BattleCommands::new(BattleState::new(actors, Opening::PartyReady, 1, 0));
        commands.set_running(true);
        commands.set_max_rounds(1);
        for slot in [0, 5, 10] {
            commands
                .battle
                .timeline_mut()
                .set_progress(slot, READY_THRESHOLD - 1, 0, false);
        }
        commands.advance_to(1.0).unwrap();
        let report = commands.accept_turns(idle_turns()).unwrap();
        assert_eq!(
            report.turns.iter().map(|t| t.source).collect::<Vec<_>>(),
            [0, 5, 10]
        );
        assert!(!report.round_limit_reached);
        assert_eq!(commands.rounds(), 1);
        assert!(
            commands
                .accept_turns(idle_turns())
                .unwrap()
                .round_limit_reached
        );
        assert!(commands.battle().timeline().paused());
    }

    #[test]
    #[ignore = "requires original instruction fixtures via PAL3_CASTING_TURN_ORACLE"]
    fn original_turn_acceptance_and_spell_command_phases_match() {
        let fixtures: serde_json::Value = serde_json::from_slice(
            &std::fs::read(
                std::env::var("PAL3_CASTING_TURN_ORACLE").expect("PAL3_CASTING_TURN_ORACLE"),
            )
            .unwrap(),
        )
        .unwrap();
        for case in fixtures["turns"].as_array().unwrap() {
            let slot = case["slot"].as_u64().unwrap() as usize;
            let crossings = case["crossings"].as_i64().unwrap() as i32;
            let processed = case["processed"].as_i64().unwrap() as i32;
            let mut actor = battle().actor(0).unwrap().clone();
            actor.vitals.current.hp = 100;
            actor.vitals.maximum.hp = 100;
            actor.vitals.enabled = case["enabled"].as_bool().unwrap();
            let mut actors = std::array::from_fn(|_| None);
            actors[slot] = Some(actor);
            actors[6] = Some(battle().actor(5).unwrap().clone());
            let mut commands =
                BattleCommands::new(BattleState::new(actors, Opening::PartyReady, 1, 0));
            commands.set_running(true);
            for tick in 1..=crossings {
                commands
                    .battle
                    .timeline_mut()
                    .set_progress(slot, READY_THRESHOLD - 1, 0, false);
                let mut enabled = [false; ACTOR_SLOTS];
                enabled[slot] = true;
                commands
                    .battle
                    .timeline_mut()
                    .advance_to(tick as f32, enabled);
            }
            commands.battle.set_poison(slot, 3, true).unwrap();
            commands.processed_turns[slot] = processed;
            commands.rounds = case["rounds"].as_i64().unwrap() as i32;
            commands.max_rounds = case["limit"].as_i64().unwrap() as i32;
            commands.active = case["mode"].as_i64().unwrap() == 2;
            let mut gates = idle_turns();
            gates.actor_idle = [false; ACTOR_SLOTS];
            gates.actor_idle[slot] = case["idle"].as_bool().unwrap();
            gates.actor_idle[6] = gates.actor_idle[slot];
            gates.ui_open = case["ui"].as_bool().unwrap();
            commands.accept_turns(gates).unwrap();
            let result = &case["result"];
            assert_eq!(
                commands.processed_turns[slot],
                result["processed"].as_i64().unwrap() as i32,
                "{case}"
            );
            assert_eq!(
                commands.rounds,
                result["rounds"].as_i64().unwrap() as i32,
                "{case}"
            );
            assert_eq!(
                commands.battle().actor(slot).unwrap().vitals.current.hp,
                result["hp"].as_i64().unwrap() as i32,
                "{case}"
            );
            assert_eq!(
                commands.battle().actor(slot).unwrap().poison.remaining[3],
                result["remaining"].as_i64().unwrap() as i16,
                "{case}"
            );
            assert_eq!(
                commands.battle().timeline().paused(),
                result["paused"].as_bool().unwrap(),
                "{case}"
            );
        }
        for case in fixtures["preparations"].as_array().unwrap() {
            let (mut commands, profile, data) = caster();
            let mut actor = commands.battle().actor(5).unwrap().clone();
            actor.attributes.speed = case["speed"].as_i64().unwrap() as i32;
            let mut actors = std::array::from_fn(|_| None);
            actors[0] = Some(commands.battle().actor(0).unwrap().clone());
            actors[5] = Some(actor);
            commands.battle = BattleState::new(actors, Opening::EnemiesReady, 1, 0);
            let id = commands
                .queue_enemy_spell(5, &profile, 207, SpellTargets::Single(0), &data)
                .unwrap();
            let slot = commands.find(id).unwrap();
            commands
                .queue
                .command_mut(slot)
                .spell
                .as_mut()
                .unwrap()
                .rank = case["rank"].as_u64().unwrap() as u8;
            commands.battle.timeline_mut().set_progress(
                5,
                READY_THRESHOLD,
                case["action"].as_i64().unwrap() as i32,
                false,
            );
            commands.advance_to(0.0).unwrap();
            let slot = commands.find(id).unwrap();
            if commands.queue[slot].unwrap().spell.unwrap().phase == SpellPhase::Preparing {
                match case["phase"].as_str().unwrap() {
                    "ready" => {
                        commands
                            .battle
                            .timeline_mut()
                            .set_progress(5, 0, READY_THRESHOLD, true);
                    }
                    "interrupted" => {
                        commands
                            .battle
                            .timeline_mut()
                            .set_progress(5, 5750, 0, false);
                    }
                    "defeated" => {
                        let meter = *commands.battle().timeline().meter(5).unwrap();
                        let mut actor = commands.battle().actor(5).unwrap().clone();
                        actor.vitals.enabled = false;
                        let mut actors = std::array::from_fn(|_| None);
                        actors[0] = Some(commands.battle().actor(0).unwrap().clone());
                        actors[5] = Some(actor);
                        commands.battle = BattleState::new(actors, Opening::EnemiesReady, 1, 0);
                        commands
                            .battle
                            .timeline_mut()
                            .begin_action(5, meter.action_rate);
                        commands.battle.timeline_mut().set_progress(
                            5,
                            meter.ready,
                            meter.action,
                            meter.preparing,
                        );
                    }
                    _ => {}
                }
                let mut silenced = [false; ACTOR_SLOTS];
                silenced[5] = case["phase"] == "silenced";
                commands
                    .advance_to_with_casting_signals(0.0, [0; ACTOR_SLOTS], silenced)
                    .unwrap();
            }
            let meter = commands.battle().timeline().meter(5).unwrap();
            let expected = &case["result"];
            assert_eq!(
                meter.ready,
                expected["ready"].as_i64().unwrap() as i32,
                "{case}"
            );
            assert_eq!(
                meter.action,
                expected["action"].as_i64().unwrap() as i32,
                "{case}"
            );
            assert_eq!(
                meter.preparing,
                expected["preparing"].as_bool().unwrap(),
                "{case}"
            );
            let active = commands.find(id).ok().is_some_and(|slot| {
                commands.queue[slot].unwrap().spell.unwrap().phase == SpellPhase::Preparing
            });
            assert_eq!(active, case["active"].as_bool().unwrap(), "{case}");
        }
        for case in fixtures["presentations"].as_array().unwrap() {
            let (mut commands, profile, data) = caster();
            let id = commands
                .queue_enemy_spell(5, &profile, 215, SpellTargets::Single(0), &data)
                .unwrap();
            commands.advance_to(0.0).unwrap();
            commands
                .start_spell_presentation(id, spell_timing())
                .unwrap();
            if case["done"].as_bool().unwrap() {
                commands.complete(id).unwrap();
            }
            assert_eq!(
                commands.battle().timeline().meter(5).unwrap().held(),
                case["meter"]["held"].as_bool().unwrap()
            );
        }
    }

    #[test]
    fn twin_markers_apply_independent_hits_and_reject_duplicates_until_completion() {
        let mut actors = std::array::from_fn(|_| None);
        let mut attacker = battle().actor(0).unwrap().clone();
        attacker.hit_divisor = 2;
        attacker.weapon_subtype = 6;
        actors[1] = Some(attacker);
        actors[5] = Some(battle().actor(5).unwrap().clone());
        let mut commands =
            BattleCommands::new(BattleState::new(actors, Opening::PartyReady, 6, 200));
        assert_eq!(
            commands.queue_attack(1, 5),
            Err(CommandError::UnsupportedMultiHit)
        );
        let id = commands
            .queue_attack_with_markers(
                1,
                5,
                AttackMarkers {
                    primary: 10,
                    secondary: 20,
                },
            )
            .unwrap();
        assert_eq!(commands.hit_frame(id, 10), Err(CommandError::NotStarted));
        commands.advance_to(0.0).unwrap();
        assert_eq!(commands.hit(id), Err(CommandError::WrongCommand));
        let before = *commands.battle().rng();
        assert!(commands.hit_frame(id, 15).unwrap().is_empty());
        assert_eq!(*commands.battle().rng(), before);
        let first = commands.hit_frame(id, 10).unwrap();
        let second = commands.hit_frame(id, 20).unwrap();
        assert_eq!((first.len(), second.len()), (1, 1));
        assert_eq!(
            commands.battle().actor(5).unwrap().vitals.current.hp,
            10000 + first[0].hp_change + second[0].hp_change
        );
        let rng = *commands.battle().rng();
        assert_eq!(
            commands.hit_frame(id, 10),
            Err(CommandError::HitAlreadyConsumed)
        );
        assert_eq!(*commands.battle().rng(), rng);
        assert!(commands.battle().timeline().meter(1).unwrap().held());
        commands.complete(id).unwrap();
        assert_eq!(commands.hit_frame(id, 20), Err(CommandError::UnknownAction));
        assert!(!commands.battle().timeline().meter(1).unwrap().held());
    }

    #[test]
    fn suppressed_primary_and_batched_secondary_preserve_hits_after_zero_hp() {
        let mut actors = std::array::from_fn(|_| None);
        let mut attacker = battle().actor(0).unwrap().clone();
        attacker.hit_divisor = 3;
        attacker.weapon_subtype = 5;
        let mut target = battle().actor(5).unwrap().clone();
        target.vitals.current.hp = 1;
        actors[2] = Some(attacker);
        actors[5] = Some(target);
        let mut commands =
            BattleCommands::new(BattleState::new(actors, Opening::PartyReady, 6, 200));
        let id = commands
            .queue_attack_with_markers(
                2,
                5,
                AttackMarkers {
                    primary: 10,
                    secondary: 20,
                },
            )
            .unwrap();
        commands.advance_to(0.0).unwrap();
        let before = *commands.battle().rng();
        assert!(commands.hit_frame(id, 10).unwrap().is_empty());
        assert_eq!(*commands.battle().rng(), before);
        let hits = commands.hit_frame(id, 20).unwrap();
        assert_eq!(hits.len(), 3);
        assert_eq!(
            hits.iter().map(|hit| hit.hp_change).collect::<Vec<_>>(),
            [-1, 0, 0]
        );
        assert!(commands.battle().actor(5).unwrap().vitals.enabled);
        assert_eq!(commands.battle().actor(5).unwrap().vitals.current.hp, 0);
        assert_eq!(
            commands.hit_frame(id, 20),
            Err(CommandError::HitAlreadyConsumed)
        );
    }

    #[test]
    fn unsupported_sword_charge_and_unbounded_batches_reject_before_admission() {
        let mut actors = std::array::from_fn(|_| None);
        let mut sword = battle().actor(0).unwrap().clone();
        sword.magic_sword = true;
        let mut oversized = battle().actor(0).unwrap().clone();
        oversized.hit_divisor = 8;
        actors[0] = Some(sword);
        actors[2] = Some(oversized);
        actors[5] = Some(battle().actor(5).unwrap().clone());
        let mut commands =
            BattleCommands::new(BattleState::new(actors, Opening::PartyReady, 6, 200));
        let markers = AttackMarkers {
            primary: 10,
            secondary: 20,
        };
        let rng = *commands.battle().rng();
        assert_eq!(
            commands.queue_attack_with_markers(0, 5, markers),
            Err(CommandError::UnsupportedMagicSword)
        );
        assert_eq!(
            commands.queue_attack_with_markers(2, 5, markers),
            Err(CommandError::UnsupportedMultiHit)
        );
        assert_eq!(commands.next_id, 0);
        assert_eq!(*commands.battle().rng(), rng);
    }

    #[test]
    fn magic_sword_charge_advances_on_matching_markers_even_when_attack_misses() {
        use super::super::sword::MagicSwordCharge;
        let mut attacker = battle().actor(0).unwrap().clone();
        attacker.attributes.attack = 0;
        attacker.magic_sword = true;
        attacker.magic_sword_charge = Some(MagicSwordCharge::new(2224, 10));
        let mut actors = std::array::from_fn(|_| None);
        actors[0] = Some(attacker);
        actors[5] = Some(battle().actor(5).unwrap().clone());
        let mut commands =
            BattleCommands::new(BattleState::new(actors, Opening::PartyReady, 6, 200));
        let id = commands
            .queue_attack_with_markers(
                0,
                5,
                AttackMarkers {
                    primary: 10,
                    secondary: 20,
                },
            )
            .unwrap();
        commands.advance_to(0.0).unwrap();
        assert_eq!(
            commands.hit_frame(id, 10).unwrap()[0].outcome,
            AttackOutcome::Miss
        );
        let charge = |commands: &BattleCommands| {
            commands
                .battle()
                .actor(0)
                .unwrap()
                .magic_sword_charge
                .unwrap()
                .charge
        };
        assert_eq!(charge(&commands), 10.0);
        assert!(commands.hit_frame(id, 15).unwrap().is_empty());
        assert_eq!(
            commands.hit_frame(id, 10),
            Err(CommandError::HitAlreadyConsumed)
        );
        assert_eq!(charge(&commands), 10.0);
        commands.hit_frame(id, 20).unwrap();
        assert_eq!(charge(&commands), 20.0);
    }

    #[test]
    #[ignore = "requires PAL3_MULTIHIT_ORACLE"]
    fn native_markers_match_routing_repeated_effects_and_rng() {
        use super::super::loot::StealPool;
        use serde::Deserialize;
        #[derive(Deserialize)]
        struct Step {
            frame: i32,
            dispatches: Vec<[i32; 4]>,
            hp: [i32; 2],
            enabled: [bool; 2],
            money: i32,
            pool: [i32; 3],
            grants: Vec<(u32, i32)>,
            seed: u32,
            draws: u32,
        }
        #[derive(Deserialize)]
        struct Case {
            source: usize,
            target: usize,
            subtype: u8,
            divisor: i32,
            markers: [i32; 2],
            variant: String,
            steps: Vec<Step>,
        }
        #[derive(Deserialize)]
        struct Oracle {
            routing: Vec<Case>,
            effects: Vec<Case>,
        }
        let oracle: Oracle = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_MULTIHIT_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        assert!(!oracle.routing.is_empty() && !oracle.effects.is_empty());
        for (effects, cases) in [(false, &oracle.routing), (true, &oracle.effects)] {
            for (index, case) in cases.iter().enumerate() {
                let mut attacker = battle().actor(0).unwrap().clone();
                attacker.hit_divisor = case.divisor;
                attacker.weapon_subtype = case.subtype;
                let mut target = battle().actor(5).unwrap().clone();
                match case.variant.as_str() {
                    "lethal_target" => target.vitals.current.hp = 1,
                    "lethal_reflect" => {
                        attacker.vitals.current.hp = 1;
                        target.reflect = true;
                    }
                    "shield" => target.vitals.money_shield = true,
                    "theft" => {
                        attacker.steal_chance_percent = 100;
                        target.steal_pool = StealPool {
                            money: 37,
                            item_id: 6119,
                            item_count: 11,
                        };
                    }
                    _ => {}
                }
                let mut actors = std::array::from_fn(|_| None);
                actors[case.source] = Some(attacker);
                actors[case.target] = Some(target);
                let opening = if case.source < 5 {
                    Opening::PartyReady
                } else {
                    Opening::EnemiesReady
                };
                let mut commands = BattleCommands::new(BattleState::new(actors, opening, 6, 200));
                commands
                    .battle
                    .timeline_mut()
                    .set_progress(case.target, 1000, 0, false);
                let id = commands
                    .queue_attack_with_markers(
                        case.source,
                        case.target,
                        AttackMarkers {
                            primary: case.markers[0],
                            secondary: case.markers[1],
                        },
                    )
                    .unwrap();
                commands.advance_to(0.0).unwrap();
                for step in &case.steps {
                    let reports = commands.hit_frame(id, step.frame).unwrap();
                    assert_eq!(
                        reports.len(),
                        step.dispatches.len(),
                        "routing {effects}:{index}"
                    );
                    for packet in &step.dispatches {
                        assert_eq!(*packet, [0x103, 0, case.source as i32, case.target as i32]);
                    }
                    if effects {
                        for (side, slot) in [case.source, case.target].into_iter().enumerate() {
                            let actor = commands.battle().actor(slot).unwrap();
                            assert_eq!(
                                actor.vitals.current.hp, step.hp[side],
                                "HP {index}:{}:{slot}",
                                step.frame
                            );
                            assert_eq!(actor.vitals.enabled, step.enabled[side]);
                        }
                        let pool = commands.battle().actor(case.target).unwrap().steal_pool;
                        assert_eq!(
                            [pool.money, pool.item_id as i32, pool.item_count],
                            step.pool,
                            "pool {index}"
                        );
                        let grants: Vec<_> = reports
                            .iter()
                            .filter_map(|report| report.theft.and_then(|theft| theft.item))
                            .collect();
                        assert_eq!(grants, step.grants, "grants {index}");
                        assert_eq!(
                            (
                                commands.battle().money(),
                                commands.battle().rng().state(),
                                commands.battle().rng().draws()
                            ),
                            (step.money, step.seed, step.draws),
                            "RNG {index}:{}",
                            step.frame
                        );
                    }
                }
            }
        }
        eprintln!(
            "Compared {} native marker routes and {} multi-hit effect traces",
            oracle.routing.len(),
            oracle.effects.len()
        );
    }

    #[test]
    fn timed_turns_apply_damage_only_at_the_marker_and_reject_duplicate_callbacks() {
        let mut commands = BattleCommands::new(battle());
        commands.set_running(true);
        let id = commands.queue_attack(0, 5).unwrap();
        assert_eq!(commands.hit(id), Err(CommandError::NotStarted));
        assert_eq!(commands.queue_attack(0, 5), Err(CommandError::Busy));
        assert_eq!(
            commands.advance_to(0.125).unwrap(),
            [CommandEvent::Started {
                id,
                source: 0,
                target: 5
            },]
        );
        assert_eq!(commands.battle().actor(5).unwrap().vitals.current.hp, 10000);
        commands.advance_to(1.0).unwrap();
        assert_eq!(commands.battle().timeline().meter(0).unwrap().ready, 0);
        assert_eq!(commands.hit(id).unwrap().outcome, AttackOutcome::Hit);
        let hp = commands.battle().actor(5).unwrap().vitals.current.hp;
        let rng = *commands.battle().rng();
        assert_eq!(commands.hit(id), Err(CommandError::HitAlreadyConsumed));
        assert_eq!(*commands.battle().rng(), rng);
        assert_eq!(commands.battle().actor(5).unwrap().vitals.current.hp, hp);
        commands.complete(id).unwrap();
        commands.advance_to(1.125).unwrap();
        assert_eq!(commands.battle().timeline().meter(0).unwrap().ready, 218);
        assert_eq!(commands.hit(id), Err(CommandError::UnknownAction));
    }

    #[test]
    fn clock_errors_and_cancelled_or_reused_slots_do_not_execute_stale_commands() {
        let mut commands = BattleCommands::new(battle());
        commands.set_running(true);
        let old = commands.queue_attack(0, 5).unwrap();
        assert_eq!(
            commands.advance_to(f32::NAN),
            Err(CommandError::InvalidClock)
        );
        assert!(!commands.battle().timeline().meter(0).unwrap().held());
        commands.cancel(old).unwrap();
        let new = commands.queue_attack(0, 5).unwrap();
        assert_ne!(old, new);
        commands.advance_to(0.125).unwrap();
        assert_eq!(commands.complete(old), Err(CommandError::UnknownAction));
        commands.complete(new).unwrap();
        assert_eq!(commands.battle().actor(5).unwrap().vitals.current.hp, 10000);
        assert_eq!(commands.queue_attack(0, 5), Err(CommandError::NotReady));
    }

    #[test]
    fn headless_host_exchanges_timed_turns_with_a_critically_wounded_enemy_ai() {
        let mut actor = battle().actor(0).unwrap().clone();
        actor.vitals.current.hp = 1200;
        let mut actors = std::array::from_fn(|_| None);
        actors[0] = Some(actor.clone());
        actors[5] = Some(actor);
        let mut commands = BattleCommands::new(BattleState::new(actors, Opening::PartyReady, 1, 0));
        commands.set_running(true);
        let profile = EnemyAiProfile {
            role_id: 701,
            spells: [0; 4],
            uses_items: false,
        };
        let mut hits = 0;
        for frame in 1..=2000 {
            let ready: Vec<_> = commands.ready_actors().collect();
            for source in ready {
                let target = if source == 0 { 5 } else { 0 };
                if commands.battle().actor(target).unwrap().vitals.current.hp > 0 {
                    if source < 5 {
                        commands.queue_attack(source, target).unwrap();
                    } else {
                        commands.queue_enemy_physical(source, &profile).unwrap();
                    }
                }
            }
            let events = commands.advance_to(frame as f32 / 60.0).unwrap();
            // This test host supplies animation signals immediately; the game
            // renderer must supply real markers/completion, not guessed delays.
            for event in events {
                if let CommandEvent::Started { id, .. } = event {
                    if commands.hit(id).is_ok() {
                        hits += 1;
                    }
                    commands.complete(id).unwrap();
                }
            }
            if [0, 5]
                .iter()
                .any(|&slot| commands.battle().actor(slot).unwrap().vitals.current.hp == 0)
            {
                break;
            }
        }
        assert!(hits >= 3);
        assert!(
            [0, 5]
                .iter()
                .all(|&slot| commands.battle().actor(slot).unwrap().vitals.current.hp < 1200)
        );
        assert!(
            [0, 5]
                .iter()
                .any(|&slot| commands.battle().actor(slot).unwrap().vitals.current.hp == 0)
        );
    }

    #[test]
    fn enemy_ai_no_choice_preserves_readiness_and_caster_rejection_is_atomic() {
        let mut actor = battle().actor(0).unwrap().clone();
        actor.normal_attack = 924;
        let mut actors = std::array::from_fn(|_| None);
        actors[0] = Some(actor.clone());
        actors[5] = Some(actor);
        let state = BattleState::new(actors, Opening::EnemiesReady, 0, 0);
        let mut commands = BattleCommands::new(state);
        let profile = EnemyAiProfile {
            role_id: 701,
            spells: [0; 4],
            uses_items: false,
        };
        assert_eq!(commands.queue_enemy_physical(5, &profile), Ok(None));
        assert_eq!(commands.battle().rng().draws(), 8);
        assert_eq!(
            commands.battle().timeline().meter(5).unwrap().ready,
            READY_THRESHOLD
        );
        let mut caster = profile.clone();
        caster.spells[0] = 210;
        let before = *commands.battle().rng();
        assert_eq!(
            commands.queue_enemy_physical(5, &caster),
            Err(CommandError::Ai(AiError::UnsupportedCasting))
        );
        assert_eq!(*commands.battle().rng(), before);
        let mut queued = None;
        for _ in 0..64 {
            queued = commands.queue_enemy_physical(5, &profile).unwrap();
            if queued.is_some() {
                break;
            }
        }
        let id = queued.expect("the native retry path eventually proposes an attack");
        commands.set_running(true);
        assert_eq!(
            commands.advance_to(0.0).unwrap(),
            [CommandEvent::Started {
                id,
                source: 5,
                target: 0
            },]
        );
        assert!(commands.hit(id).unwrap().hp_change < 0);
        commands.complete(id).unwrap();
    }

    #[test]
    fn enemy_area_heal_targets_living_enemies_not_party() {
        use fileformats::pal3::gdb::{MagicDefinition, RoleDefinition};
        let mut heal500 = [0i16; 12];
        heal500[0] = 500;
        let profile = EnemyAiProfile {
            role_id: 701,
            spells: [303, 0, 0, 0],
            uses_items: false,
        };
        let data = crate::openpal3::loaders::stats::test_data_with_combat(
            &[RoleDefinition {
                id: 701,
                spells: profile.spells,
                spell_levels: [1, 0, 0, 0],
                ..Default::default()
            }],
            &[MagicDefinition {
                id: 303,
                kind: 3,
                target_mode: 2,
                mp_cost: 20,
                resource_amounts: heal500,
                prerequisite: -1,
                ..Default::default()
            }],
        );
        let mut base = battle().actor(0).unwrap().clone();
        base.vitals.current.hp = 4000;
        base.vitals.maximum.hp = 10000;
        let mut actors = std::array::from_fn(|_| None);
        actors[0] = Some(base.clone());
        actors[5] = Some(base.clone());
        actors[6] = Some(base);
        let mut commands =
            BattleCommands::new(BattleState::new(actors, Opening::EnemiesReady, 1, 0));
        let id = (0..64)
            .find_map(|_| {
                commands
                    .queue_enemy_offensive_with_markers(
                        5,
                        &profile,
                        [true; ACTOR_SLOTS],
                        &data,
                        None,
                    )
                    .unwrap()
            })
            .expect("area heal queued");
        commands.set_running(true);
        commands.advance_to(0.0).unwrap();
        commands.advance_to(4.0).unwrap();
        commands.advance_to(4.0).unwrap();
        commands
            .start_spell_presentation(id, spell_timing())
            .unwrap();
        let out = commands
            .advance_spell_presentation(id, 1.0, spell_signals(), [true; ACTOR_SLOTS], &data)
            .unwrap();
        assert_eq!(out.effect.unwrap().mp_change, -20);
        assert_eq!(commands.battle().actor(0).unwrap().vitals.current.hp, 4000);
        assert!(commands.battle().actor(5).unwrap().vitals.current.hp > 4000);
        assert!(commands.battle().actor(6).unwrap().vitals.current.hp > 4000);
    }

    #[test]
    fn marker_aware_physical_ai_preserves_no_choice_and_requires_authored_hit() {
        let actor = battle().actor(0).unwrap().clone();
        let mut actors = std::array::from_fn(|_| None);
        actors[0] = Some(actor.clone());
        actors[5] = Some(actor);
        let mut commands =
            BattleCommands::new(BattleState::new(actors, Opening::EnemiesReady, 0, 0));
        let profile = EnemyAiProfile {
            role_id: 701,
            spells: [0; 4],
            uses_items: false,
        };
        let queue = |commands: &mut BattleCommands| {
            commands.queue_enemy_physical_with_markers(
                5,
                &profile,
                [true; ACTOR_SLOTS],
                Some(AttackMarkers::NATIVE),
            )
        };
        assert_eq!(queue(&mut commands), Ok(None));
        assert_eq!(
            commands.battle().timeline().meter(5).unwrap().ready,
            READY_THRESHOLD
        );
        assert_eq!(commands.battle().rng().draws(), 8);
        let id = (0..64).find_map(|_| queue(&mut commands).unwrap()).unwrap();
        commands.set_running(true);
        assert_eq!(
            commands.advance_to(0.).unwrap(),
            [CommandEvent::Started {
                id,
                source: 5,
                target: 0
            }]
        );
        assert_eq!(commands.hit(id), Err(CommandError::WrongCommand));
        let hp = commands.battle().actor(0).unwrap().vitals.current.hp;
        assert!(commands.hit_frame(id, 0).unwrap().is_empty());
        assert_eq!(commands.battle().actor(0).unwrap().vitals.current.hp, hp);
        assert!(
            commands
                .hit_frame(id, AttackMarkers::NATIVE.primary)
                .unwrap()[0]
                .hp_change
                < 0
        );
        assert_eq!(
            commands.hit_frame(id, AttackMarkers::NATIVE.primary),
            Err(CommandError::HitAlreadyConsumed)
        );
    }

    #[test]
    fn verified_rest_snapshot_allows_enemy_choice_during_another_actors_animation() {
        let mut actor = battle().actor(0).unwrap().clone();
        actor.vitals.current.hp = 1200;
        let mut actors = std::array::from_fn(|_| None);
        for slot in [0, 1, 5] {
            actors[slot] = Some(actor.clone());
        }
        let mut commands = BattleCommands::new(BattleState::new(actors, Opening::PartyReady, 6, 0));
        commands.set_running(true);
        let party_action = commands.queue_attack(0, 5).unwrap();
        commands.advance_to(10.0).unwrap();
        let profile = EnemyAiProfile {
            role_id: 701,
            spells: [0; 4],
            uses_items: false,
        };
        let before = *commands.battle().rng();
        assert_eq!(
            commands.queue_enemy_physical(5, &profile),
            Err(CommandError::Ai(AiError::UnsupportedPresentation))
        );
        assert_eq!(*commands.battle().rng(), before);
        let mut rest = [true; ACTOR_SLOTS];
        rest[0] = false;
        let enemy_action = commands
            .queue_enemy_physical_with_rest(5, &profile, rest)
            .unwrap()
            .unwrap();
        assert_eq!(commands.battle().rng().draws(), 3);
        assert_eq!(
            commands.advance_to(10.0).unwrap(),
            [CommandEvent::Started {
                id: enemy_action,
                source: 5,
                target: 1
            }]
        );
        assert_eq!(commands.battle().actor(1).unwrap().vitals.current.hp, 1200);
        commands.complete(enemy_action).unwrap();
        commands.complete(party_action).unwrap();
    }

    #[test]
    fn defend_activates_at_its_marker_and_completion_retains_guard_until_readiness() {
        let mut baseline = battle();
        let expected_damage = baseline.resolve_physical(5, 0).unwrap().hp_change;
        let mut commands = BattleCommands::new(battle());
        commands.set_running(true);
        commands.set_paused(true);
        let guard = commands.queue_defend(0).unwrap();
        assert_eq!(
            commands.activate_defend(guard),
            Err(CommandError::NotStarted)
        );
        assert_eq!(commands.hit(guard), Err(CommandError::WrongCommand));
        assert_eq!(
            commands.advance_to(0.0).unwrap(),
            [CommandEvent::DefendStarted {
                id: guard,
                source: 0
            }]
        );
        assert!(!commands.battle().timeline().meter(0).unwrap().held());
        assert_eq!(commands.battle().timeline().meter(0).unwrap().ready, 0);
        assert!(!commands.battle().actor(0).unwrap().vitals.defending);
        let rng = *commands.battle().rng();
        commands.activate_defend(guard).unwrap();
        assert_eq!(
            commands.activate_defend(guard),
            Err(CommandError::GuardAlreadyActivated)
        );
        assert_eq!(*commands.battle().rng(), rng);
        commands
            .battle
            .timeline_mut()
            .set_progress(5, READY_THRESHOLD, 0, false);
        let enemy = commands.queue_attack(5, 0).unwrap();
        commands.advance_to(1.0).unwrap();
        assert_eq!(
            commands.activate_defend(enemy),
            Err(CommandError::WrongCommand)
        );
        assert_eq!(commands.hit(enemy).unwrap().hp_change, expected_damage / 2);
        commands.complete(guard).unwrap();
        assert!(commands.battle().actor(0).unwrap().vitals.defending);
        assert_eq!(
            commands.complete(guard),
            Err(CommandError::PresentationAlreadyCompleted)
        );
        commands
            .battle
            .timeline_mut()
            .set_progress(0, READY_THRESHOLD, 0, false);
        let attack = commands.queue_attack(0, 5).unwrap();
        assert_eq!(
            commands.advance_to(1.0).unwrap(),
            [
                CommandEvent::DefendEnded {
                    id: guard,
                    source: 0
                },
                CommandEvent::Started {
                    id: attack,
                    source: 0,
                    target: 5
                },
            ]
        );
        assert!(!commands.battle().actor(0).unwrap().vitals.defending);
        assert_eq!(
            commands.activate_defend(guard),
            Err(CommandError::UnknownAction)
        );
        assert_eq!(commands.complete(guard), Err(CommandError::UnknownAction));
        assert!(commands.battle().timeline().meter(0).unwrap().held());
        commands.complete(attack).unwrap();
        commands.complete(enemy).unwrap();
    }

    #[test]
    fn defend_expiry_uses_processed_turn_snapshots_and_active_mode_not_clock_pause() {
        let mut commands = BattleCommands::new(battle());
        commands.set_paused(true);
        let guard = commands.queue_defend(0).unwrap();
        let mut turns = [0; ACTOR_SLOTS];
        turns[0] = 3;
        commands.advance_to_with_turns(0.0, turns).unwrap();
        commands.activate_defend(guard).unwrap();
        turns[0] = 4;
        assert_eq!(
            commands.advance_to_with_turns(f32::NAN, turns),
            Err(CommandError::InvalidClock)
        );
        assert_eq!(commands.processed_turns[0], 3);
        assert!(commands.battle().actor(0).unwrap().vitals.defending);
        assert_eq!(
            commands.advance_to_with_turns(0.0, turns).unwrap(),
            [CommandEvent::DefendEnded {
                id: guard,
                source: 0
            }]
        );
        assert_eq!(commands.battle().timeline().meter(0).unwrap().ready, 0);
        commands
            .battle
            .timeline_mut()
            .set_progress(0, READY_THRESHOLD, 0, false);
        let guard = commands.queue_defend(0).unwrap();
        commands.advance_to(0.0).unwrap();
        commands.activate_defend(guard).unwrap();
        commands.set_active(false);
        assert_eq!(commands.queue_defend(5), Err(CommandError::NotActive));
        assert_eq!(commands.queue_attack(0, 5), Err(CommandError::NotActive));
        let profile = EnemyAiProfile {
            role_id: 701,
            spells: [0; 4],
            uses_items: false,
        };
        assert_eq!(
            commands.queue_enemy_physical(5, &profile),
            Err(CommandError::NotActive)
        );
        assert_eq!(
            commands.queue_enemy_physical_with_rest(5, &profile, [true; ACTOR_SLOTS]),
            Err(CommandError::NotActive)
        );
        assert_eq!(commands.ready_actors().next(), None);
        assert!(commands.battle().actor(0).unwrap().vitals.defending);
        assert_eq!(
            commands.advance_to(0.0).unwrap(),
            [CommandEvent::DefendEnded {
                id: guard,
                source: 0
            }]
        );
        assert!(!commands.battle().actor(0).unwrap().vitals.defending);
    }

    #[test]
    fn full_command_queue_rejects_without_consuming_an_id_or_readiness() {
        let mut commands = BattleCommands::new(battle());
        for _ in 0..1023 {
            commands.insert_command(4, 5, CommandKind::Attack).unwrap();
        }
        let next_id = commands.next_id;
        let generation = commands.queue.generation;
        let rng = *commands.battle().rng();
        assert_eq!(commands.queue_attack(0, 5), Err(CommandError::QueueFull));
        assert_eq!(commands.queue_defend(0), Err(CommandError::QueueFull));
        assert_eq!(commands.next_id, next_id);
        assert_eq!(commands.queue.generation, generation);
        assert_eq!(*commands.battle().rng(), rng);
        assert_eq!(
            commands.battle().timeline().meter(0).unwrap().ready,
            READY_THRESHOLD
        );
    }

    #[test]
    #[ignore = "requires PAL3_COMMAND_CAPACITY_ORACLE from local original allocation"]
    fn original_command_capacity_reserves_the_player_manager_and_reuses_action_holes() {
        let native: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_COMMAND_CAPACITY_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        let data = party_spell_data();
        for case in native["cases"].as_array().unwrap() {
            let original = party_caster(0, 301, 0, 20);
            let mut actors = std::array::from_fn(|slot| original.battle.actor(slot).cloned());
            actors[8] = actors[5].clone();
            let mut commands = BattleCommands::new(
                BattleState::new(actors, Opening::PartyReady, 6, 200)
                    .with_party_magic(original.battle.party_magic().unwrap().clone()),
            );
            commands.set_player_manager_slot_for_test(
                case["permanent_slot"].as_u64().unwrap() as usize,
            );
            assert!(commands.set_selection_source(Some(0)));
            for _ in 0..case["occupied_actions"].as_u64().unwrap() {
                commands.insert_command(4, 5, CommandKind::Attack).unwrap();
            }
            let request = |commands: &mut BattleCommands| match case["packet"][0].as_u64().unwrap()
            {
                0x103 => commands.queue_attack(0, 8),
                0x105 => commands.queue_player_spell(0, 301, SpellTargets::Single(8), &data),
                0x109 => commands.queue_defend(0),
                _ => unreachable!(),
            };
            let seed = *commands.battle.rng();
            let next_id = commands.next_id;
            let magic = commands.battle.party_magic().unwrap().clone();
            assert_eq!(request(&mut commands), Err(CommandError::QueueFull));
            assert_eq!(commands.next_id, next_id);
            assert_eq!(*commands.battle.rng(), seed);
            assert_eq!(commands.battle.party_magic().unwrap(), &magic);
            let meter = commands.battle.timeline().meter(0).unwrap();
            assert_eq!(
                (meter.ready, meter.action, meter.preparing, meter.held()),
                (READY_THRESHOLD, 0, false, true)
            );
            let hole = case["freed_slot"].as_u64().unwrap() as usize;
            commands.queue.set(hole, None);
            let id = request(&mut commands).unwrap();
            assert_eq!(commands.find(id).unwrap(), hole);
            assert_eq!(request(&mut commands), Err(CommandError::Busy));
            assert_eq!(commands.battle.actor(0).unwrap().vitals.current.mp, 100);
        }
    }

    #[test]
    fn theft_hit_publishes_inventory_once_and_does_not_repeat_pool_depletion() {
        use super::super::loot::StealPool;
        let mut party = battle().actor(0).unwrap().clone();
        party.steal_chance_percent = 100;
        let mut enemy = battle().actor(5).unwrap().clone();
        enemy.steal_pool = StealPool {
            money: 37,
            item_id: 6119,
            item_count: 11,
        };
        let mut actors = std::array::from_fn(|_| None);
        actors[0] = Some(party);
        actors[5] = Some(enemy);
        let mut commands =
            BattleCommands::new(BattleState::new(actors, Opening::PartyReady, 6, 200));
        let id = commands.queue_attack(0, 5).unwrap();
        commands.advance_to(0.0).unwrap();
        let mut allocations = 0;
        let theft = commands
            .hit_with_theft_notice(id, || {
                allocations += 1;
                true
            })
            .unwrap()
            .theft
            .unwrap();
        let pool = commands.battle().actor(5).unwrap().steal_pool;
        assert_eq!(allocations, 1);
        assert_eq!(theft.money, 37 - pool.money);
        assert_eq!(theft.item, Some((6119, 11 - pool.item_count)));
        assert_eq!(commands.battle().money(), 200 + theft.money);
        let rng = *commands.battle().rng();
        assert_eq!(
            commands.hit_with_theft_notice(id, || panic!("duplicate hit")),
            Err(CommandError::HitAlreadyConsumed)
        );
        assert_eq!(commands.battle().actor(5).unwrap().steal_pool, pool);
        assert_eq!(*commands.battle().rng(), rng);
    }

    #[test]
    #[ignore = "requires PAL3_DEFEND_ORACLE"]
    fn original_defend_start_activation_and_expiry_match() {
        use serde::Deserialize;
        #[derive(Debug, Deserialize, PartialEq)]
        struct Snapshot {
            ready: i32,
            action: i32,
            held: bool,
            preparing: bool,
            defending: bool,
            active: bool,
            captured_turn: i32,
        }
        #[derive(Deserialize)]
        struct Case {
            source: usize,
            held: bool,
            ready: i32,
            turn: i32,
            marker: bool,
            mode: i32,
            later_ready: i32,
            later_turn: i32,
            initial: Snapshot,
            activation: Snapshot,
            #[serde(rename = "final")]
            final_state: Snapshot,
            callbacks: Vec<u32>,
        }
        #[derive(Deserialize)]
        struct Oracle {
            cases: Vec<Case>,
        }
        let oracle: Oracle = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_DEFEND_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        assert!(!oracle.cases.is_empty());
        for (index, case) in oracle.cases.iter().enumerate() {
            let actor = battle().actor(0).unwrap().clone();
            let mut actors = std::array::from_fn(|_| None);
            actors[case.source] = Some(actor);
            let mut state = BattleState::new(actors, Opening::Normal, 6, 0);
            state
                .timeline_mut()
                .set_progress(case.source, case.ready, 500, true);
            state.timeline_mut().hold_actor(case.source, case.held);
            let mut commands = BattleCommands::new(state);
            let id = commands
                .insert_command(case.source, case.source, CommandKind::Defend)
                .unwrap();
            let snapshot = |commands: &BattleCommands| {
                let meter = commands.battle().timeline().meter(case.source).unwrap();
                let command = commands
                    .queue
                    .iter()
                    .flatten()
                    .find(|command| command.id == id);
                Snapshot {
                    ready: meter.ready,
                    action: meter.action,
                    held: meter.held(),
                    preparing: meter.preparing,
                    defending: commands
                        .battle()
                        .actor(case.source)
                        .unwrap()
                        .vitals
                        .defending,
                    active: command.is_some(),
                    captured_turn: command.map_or(0, |command| command.captured_turn),
                }
            };
            let rng = *commands.battle().rng();
            let mut turns = [0; ACTOR_SLOTS];
            turns[case.source] = case.turn;
            commands.advance_to_with_turns(0.0, turns).unwrap();
            assert_eq!(snapshot(&commands), case.initial, "start {index}");
            if case.marker {
                commands.activate_defend(id).unwrap();
            }
            assert_eq!(snapshot(&commands), case.activation, "activation {index}");
            commands
                .battle
                .timeline_mut()
                .set_progress(case.source, case.later_ready, 0, false);
            turns[case.source] = case.later_turn;
            commands.set_active(case.mode == 2);
            commands.advance_to_with_turns(0.0, turns).unwrap();
            assert_eq!(snapshot(&commands), case.final_state, "expiry {index}");
            assert_eq!(*commands.battle().rng(), rng);
            assert_eq!(case.callbacks, [0x4fe550, 0x5014e0, 0x4fe600]);
        }
        eprintln!(
            "Compared {} native defend lifecycle traces",
            oracle.cases.len()
        );
    }

    #[test]
    #[ignore = "requires PAL3_COMMAND_ORACLE"]
    fn original_melee_start_and_completion_match_meter_transitions() {
        use serde::Deserialize;
        #[derive(Deserialize)]
        struct Input {
            source: usize,
            ready: i32,
            action: i32,
            held: bool,
            done: bool,
        }
        #[derive(Deserialize)]
        struct ResultState {
            ready: i32,
            action: i32,
            preparing: bool,
            held: bool,
            active: bool,
            callbacks: Vec<u32>,
        }
        #[derive(Deserialize)]
        struct Case {
            input: Input,
            result: ResultState,
        }
        #[derive(Deserialize)]
        struct Oracle {
            cases: Vec<Case>,
        }
        let oracle: Oracle = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_COMMAND_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        assert!(!oracle.cases.is_empty());
        for (index, case) in oracle.cases.iter().enumerate() {
            let mut battle = battle();
            // These fixtures exercise the handler after command admission; its
            // meter reset is unconditional even for non-ready raw input.
            let source = case.input.source;
            let target = if source < 5 { 5 } else { 0 };
            let template = battle.actor(0).unwrap().clone();
            // Rebuild the roster to cover all native party/enemy slot boundaries.
            let mut actors = std::array::from_fn(|_| None);
            actors[source] = Some(template.clone());
            actors[target] = Some(template);
            battle = BattleState::new(actors, Opening::Normal, 1, 0);
            battle
                .timeline_mut()
                .set_progress(source, case.input.ready, case.input.action, true);
            battle.timeline_mut().hold_actor(source, case.input.held);
            let mut commands = BattleCommands::new(battle);
            let id = ActionId(1);
            commands.queue.set(
                0,
                Some(PendingCommand {
                    id,
                    source,
                    target,
                    started: false,
                    hit_consumed: false,
                    kind: CommandKind::Attack,
                    captured_turn: 0,
                    presentation_done: false,
                    markers: None,
                    consumed_markers: 0,
                    spell: None,
                    flee: None,
                    item: None,
                    skill: None,
                    combined: None,
                }),
            );
            commands.advance_to(0.0).unwrap();
            if case.input.done {
                commands.complete(id).unwrap();
            }
            let meter = commands.battle().timeline().meter(source).unwrap();
            assert_eq!(
                (
                    meter.ready,
                    meter.action,
                    meter.preparing,
                    meter.held(),
                    commands.find(id).is_ok()
                ),
                (
                    case.result.ready,
                    case.result.action,
                    case.result.preparing,
                    case.result.held,
                    case.result.active
                ),
                "native command {index}"
            );
            assert_eq!(
                case.result.callbacks,
                [0x4fe550, 0x4fe660, 0x4fece0, 0x4fefb0, 0x4fe600,],
                "native callback sequence {index}"
            );
        }
        eprintln!(
            "Compared {} native ordinary-command lifecycle cases",
            oracle.cases.len()
        );
    }

    #[test]
    fn flee_command_prepares_and_resolves_like_native_action_8() {
        let mut battle = battle();
        {
            let hero = battle.actor_mut_for_test(0).unwrap();
            hero.level = 10;
            hero.attributes.speed = 10;
            hero.attributes.luck = 20;
        }
        battle
            .timeline_mut()
            .set_progress(0, super::super::timeline::READY_THRESHOLD, 0, false);

        let mut commands = BattleCommands::new(battle);
        commands.set_running(true);
        let id = commands.queue_flee(0).unwrap();
        let start = commands.advance_to(0.0).unwrap();
        assert!(start
            .iter()
            .any(|event| matches!(event, CommandEvent::FleePreparing { id: eid, source: 0 } if *eid == id)));
        // Native 0x5152c8: speed 10 -> ((10 << 3) + 0x14) = 100 prep rate.
        assert_eq!(
            commands.battle().timeline().meter(0).unwrap().action_rate,
            100
        );
        assert!(commands.battle().timeline().meter(0).unwrap().preparing);

        let mut ready = false;
        for step in 1..=200 {
            let events = commands.advance_to(step as f32 * 0.05).unwrap();
            if events
                .iter()
                .any(|event| matches!(event, CommandEvent::FleeReady { id: eid, source: 0 } if *eid == id))
            {
                ready = true;
                break;
            }
        }
        assert!(ready, "Flee preparation must reach FleeReady");

        // Failure resets ATB and frees the command slot.
        assert!(!commands.resolve_flee(id, false, true).unwrap());
        assert!(commands.find(id).is_err());
        assert!(!commands.battle().timeline().meter(0).unwrap().preparing);
        assert_eq!(commands.battle().timeline().meter(0).unwrap().ready, 0);

        // Success pauses the battle timeline.
        commands.battle_mut_for_test().timeline_mut().set_progress(
            0,
            super::super::timeline::READY_THRESHOLD,
            0,
            false,
        );
        let id2 = commands.queue_flee(0).unwrap();
        let mut ready2 = false;
        let base = 11.0_f32;
        for step in 0..=200 {
            let events = commands.advance_to(base + step as f32 * 0.05).unwrap();
            if events
                .iter()
                .any(|event| matches!(event, CommandEvent::FleeReady { id: eid, source: 0 } if *eid == id2))
            {
                ready2 = true;
                break;
            }
        }
        assert!(ready2);
        assert!(commands.resolve_flee(id2, true, false).unwrap());
        assert!(commands.find(id2).is_err());
        assert!(commands.battle().timeline().paused());
    }

    #[test]
    fn item_command_emits_item_ready_and_cancels_when_source_disabled() {
        use crate::openpal3::{
            loaders::stats::test_data_with_items, states::inventory::InventoryState,
        };
        use fileformats::pal3::gdb::ItemDefinition;

        let mut heal = ItemDefinition {
            id: 6311,
            name: "止血草".into(),
            category: 1,
            use_kind: 0,
            use_scope: 1,
            use_context: 1,
            ..Default::default()
        };
        heal.amounts[0] = 40;
        let data = test_data_with_items(&[heal]);
        let mut inventory = InventoryState::default();
        inventory.add_stack(6311, 2);

        let mut battle = battle();
        battle
            .timeline_mut()
            .set_progress(0, super::super::timeline::READY_THRESHOLD, 0, false);
        battle.actor_mut_for_test(0).unwrap().vitals.current.hp = 50;
        let mut commands = BattleCommands::new(battle);
        commands.set_running(true);

        let id = commands
            .queue_player_item(0, 6311, SpellTargets::Single(0), &inventory, &data)
            .unwrap();
        let events = commands.advance_to(0.05).unwrap();
        assert!(
            events
                .iter()
                .any(|e| matches!(e, CommandEvent::ItemReady { id: eid, source: 0 } if *eid == id))
        );
        let mut notices = 0usize;
        let rep = commands
            .resolve_player_item_command_with_notices(
                id,
                &mut inventory,
                &data,
                [true; ACTOR_SLOTS],
                |_, _, _| {
                    notices += 1;
                    true
                },
            )
            .unwrap();
        assert_eq!(rep.item_id, 6311);
        assert_eq!(rep.targets[0].hp_change, 40);
        assert!(notices >= 1);
        assert_eq!(inventory.quantity(6311), 1);
        assert!(commands.find(id).is_err());

        // If the queued actor is disabled before root-scan, emit ItemCancelled and keep inventory.
        commands.battle_mut_for_test().timeline_mut().set_progress(
            0,
            super::super::timeline::READY_THRESHOLD,
            0,
            false,
        );
        let id2 = commands
            .queue_player_item(0, 6311, SpellTargets::Single(0), &inventory, &data)
            .unwrap();
        commands
            .battle_mut_for_test()
            .actor_mut_for_test(0)
            .unwrap()
            .vitals
            .enabled = false;
        let events = commands.advance_to(0.10).unwrap();
        assert!(events.iter().any(
            |e| matches!(e, CommandEvent::ItemCancelled { id: eid, source: 0 } if *eid == id2)
        ));
        assert_eq!(inventory.quantity(6311), 1);
        assert!(commands.find(id2).is_err());
    }

    #[test]
    fn skill_command_emits_skill_ready_deducts_qi_and_cancels_when_source_disabled() {
        use crate::openpal3::{loaders::stats::test_data_with_magic, states::magic::MagicState};
        use fileformats::pal3::gdb::MagicDefinition;

        let mut heal_skill = MagicDefinition {
            id: 4110,
            kind: 0,
            target_mode: 1,
            qi_cost: 25,
            prerequisite: -1,
            name: "润物无声".into(),
            usable_by: [true, false, false, false, false],
            ..Default::default()
        };
        heal_skill.resource_amounts[0] = 30; // 30% of max HP for single-ally skill

        let mut attack_skill = MagicDefinition {
            id: 4111,
            kind: 0,
            target_mode: 3,
            qi_cost: 20,
            prerequisite: -1,
            name: "飞岩术".into(),
            usable_by: [true, false, false, false, false],
            ..Default::default()
        };
        attack_skill.resource_amounts[0] = -100; // flat -100 with native ±10% enemy variance

        let mut gated_steal = MagicDefinition {
            id: 0x1005,
            kind: 0,
            target_mode: 3,
            qi_cost: 10,
            prerequisite: -1,
            name: "飞龙探云手".into(),
            usable_by: [true, false, false, false, false],
            ..Default::default()
        };
        gated_steal.resource_amounts[0] = -10;

        let data = test_data_with_magic(&[heal_skill, attack_skill, gated_steal]);
        let mut magic = MagicState::default();
        magic.learn(0, 4110, &data);
        magic.learn(0, 4111, &data);
        magic.learn(0, 0x1005, &data);

        let mut actors: [Option<PhysicalActor>; ACTOR_SLOTS] = std::array::from_fn(|_| None);
        actors[0] = Some(PhysicalActor::new(
            10,
            Attributes {
                hp: 200,
                qi: 100,
                mp: 100,
                ..Default::default()
            },
            Resources {
                hp: 100,
                qi: 60,
                mp: 100,
            },
        ));
        actors[5] = Some(PhysicalActor::new(
            10,
            Attributes {
                hp: 300,
                qi: 0,
                mp: 0,
                ..Default::default()
            },
            Resources {
                hp: 300,
                qi: 0,
                mp: 0,
            },
        ));
        let battle = BattleState::new(actors, Opening::PartyReady, 1, 0).with_party_magic(magic);
        let mut commands = BattleCommands::new(battle);

        // Single-ally skill applies percent HP heal (+30% of 200 = +60) and deducts 25 Qi.
        let id = commands
            .queue_player_skill(0, 4110, SpellTargets::Single(0), None, &data)
            .unwrap();
        let events = commands.advance_to(0.05).unwrap();
        assert!(
            events.iter().any(
                |e| matches!(e, CommandEvent::SkillReady { id: eid, source: 0 } if *eid == id)
            )
        );
        let mut notices = 0usize;
        let rep = commands
            .resolve_player_skill_command_with_notices(
                id,
                None,
                &data,
                [true; ACTOR_SLOTS],
                |_, _, _| {
                    notices += 1;
                    true
                },
            )
            .unwrap();
        assert_eq!(rep.skill_id, 4110);
        assert_eq!(rep.targets[0].hp_change, 60);
        assert_eq!(commands.battle().actor(0).unwrap().vitals.current.hp, 160);
        assert_eq!(commands.battle().actor(0).unwrap().vitals.current.qi, 35);
        assert!(notices >= 1);
        assert!(commands.find(id).is_err());

        // Single-enemy skill applies -100 ±10% (-109..=-91) and deducts 20 Qi.
        commands.battle_mut_for_test().timeline_mut().set_progress(
            0,
            super::super::timeline::READY_THRESHOLD,
            0,
            false,
        );
        let id_atk = commands
            .queue_player_skill(0, 4111, SpellTargets::Single(5), None, &data)
            .unwrap();
        let events = commands.advance_to(0.10).unwrap();
        assert!(events.iter().any(
            |e| matches!(e, CommandEvent::SkillReady { id: eid, source: 0 } if *eid == id_atk)
        ));
        let rep = commands
            .resolve_player_skill_command(id_atk, None, &data)
            .unwrap();
        assert!((-109..=-91).contains(&rep.targets[0].hp_change));
        assert_eq!(commands.battle().actor(0).unwrap().vitals.current.qi, 15);

        // If source is disabled before root-scan, emit SkillCancelled and keep Qi intact.
        commands.battle_mut_for_test().timeline_mut().set_progress(
            0,
            super::super::timeline::READY_THRESHOLD,
            0,
            false,
        );
        commands
            .battle_mut_for_test()
            .actor_mut_for_test(0)
            .unwrap()
            .vitals
            .current
            .qi = 30;
        let id_cancel = commands
            .queue_player_skill(0, 4111, SpellTargets::Single(5), None, &data)
            .unwrap();
        commands
            .battle_mut_for_test()
            .actor_mut_for_test(0)
            .unwrap()
            .vitals
            .enabled = false;
        let events = commands.advance_to(0.15).unwrap();
        assert!(events.iter().any(
            |e| matches!(e, CommandEvent::SkillCancelled { id: eid, source: 0 } if *eid == id_cancel)
        ));
        assert_eq!(commands.battle().actor(0).unwrap().vitals.current.qi, 30);
        assert!(commands.find(id_cancel).is_err());
    }

    #[test]
    fn magic_sword_command_validates_resolves_resets_charge_and_cancels_when_uncharged() {
        use crate::openpal3::loaders::stats::test_data_with_magic;
        use fileformats::pal3::gdb::MagicDefinition;

        let mut mj_attack = MagicDefinition {
            id: 4901,
            kind: 1,
            target_mode: 4, // all enemies
            qi_cost: 0,
            prerequisite: -1,
            name: "雷动九天".into(),
            usable_by: [true, false, false, false, false],
            ..Default::default()
        };
        mj_attack.resource_amounts[0] = -120;

        let data = test_data_with_magic(&[mj_attack]);

        let mut actors: [Option<PhysicalActor>; ACTOR_SLOTS] = std::array::from_fn(|_| None);
        let mut hero = PhysicalActor::new(
            10,
            Attributes {
                hp: 200,
                qi: 100,
                mp: 100,
                ..Default::default()
            },
            Resources {
                hp: 200,
                qi: 100,
                mp: 100,
            },
        );
        hero.magic_sword = true;
        hero.magic_sword_charge = Some(super::super::sword::MagicSwordCharge {
            spell_id: 4901,
            charge: 199.9,
            gain_per_marker: 25,
        });
        actors[0] = Some(hero);
        for slot in [5, 6] {
            actors[slot] = Some(PhysicalActor::new(
                10,
                Attributes {
                    hp: 300,
                    qi: 0,
                    mp: 0,
                    ..Default::default()
                },
                Resources {
                    hp: 300,
                    qi: 0,
                    mp: 0,
                },
            ));
        }

        let mut commands = BattleCommands::new(BattleState::new(actors, Opening::PartyReady, 1, 0));

        // Charge at threshold (199.9) must be rejected; native 0x4dc284 requires strictly > 199.9.
        assert!(commands.queue_magic_sword(0, &data).is_err());
        // Non-slot-0 actors cannot release Magic Sword (native 0x514610 hardcodes source = 0).
        assert!(commands.queue_magic_sword(1, &data).is_err());

        // Raise charge above 199.9 -> queue succeeds, root-scan emits MagicSwordReady,
        // resolution hits both enemies and resets charge to 0.0 + ATB progress to 0.
        commands
            .battle_mut_for_test()
            .actor_mut_for_test(0)
            .unwrap()
            .magic_sword_charge
            .as_mut()
            .unwrap()
            .charge = 200.0;
        let id = commands.queue_magic_sword(0, &data).unwrap();
        let events = commands.advance_to(0.05).unwrap();
        assert!(events.iter().any(
            |e| matches!(e, CommandEvent::MagicSwordReady { id: eid, source: 0 } if *eid == id)
        ));
        let rep = commands.resolve_magic_sword_command(id, &data).unwrap();
        assert_eq!(rep.skill_id, 4901);
        assert_eq!(rep.targets.len(), 2);
        for target in &rep.targets {
            assert!((-131..=-109).contains(&target.hp_change));
        }
        assert_eq!(
            commands
                .battle()
                .actor(0)
                .unwrap()
                .magic_sword_charge
                .unwrap()
                .charge,
            0.0
        );
        assert_eq!(commands.battle().timeline().meter(0).unwrap().ready, 0);
        assert!(commands.find(id).is_err());

        // If charge drops below threshold before root-scan, emit MagicSwordCancelled.
        commands.battle_mut_for_test().timeline_mut().set_progress(
            0,
            super::super::timeline::READY_THRESHOLD,
            0,
            false,
        );
        commands
            .battle_mut_for_test()
            .actor_mut_for_test(0)
            .unwrap()
            .magic_sword_charge
            .as_mut()
            .unwrap()
            .charge = 200.0;
        let id2 = commands.queue_magic_sword(0, &data).unwrap();
        commands
            .battle_mut_for_test()
            .actor_mut_for_test(0)
            .unwrap()
            .magic_sword_charge
            .as_mut()
            .unwrap()
            .charge = 0.0;
        let events = commands.advance_to(0.10).unwrap();
        assert!(events.iter().any(
            |e| matches!(e, CommandEvent::MagicSwordCancelled { id: eid, source: 0 } if *eid == id2)
        ));
        assert!(commands.find(id2).is_err());
    }
}
