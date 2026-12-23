use super::{
    battle::BattleState,
    encounters::EncounterApproach,
    resources::{CombatSide, DefeatCheck, PartyResourceLosses, side_defeated},
    timeline::ACTOR_SLOTS,
};

pub(super) const M19_FINAL_BOSS: u32 = 722;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BattleSettings {
    pub max_rounds: i32,
    pub must_fail: bool,
    pub game_over_enabled: bool,
}

impl Default for BattleSettings {
    fn default() -> Self {
        Self {
            max_rounds: i32::MAX,
            must_fail: false,
            game_over_enabled: true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BattleOutcome {
    Victory = 2,
    Defeat = 3,
    /// Native result 4; its admission policy remains separate.
    Other = 4,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalPhase {
    Fighting = 2,
    Victory = 5,
    Other = 6,
    Defeat = 7,
}

#[derive(Debug, Clone, Copy)]
pub struct TerminalSignals {
    pub rounds: i32,
    pub blocking_hit_group: bool,
    /// Native group23 ID predicate, not all victory-related animations.
    pub victory_group_active: bool,
    /// Central task-group count; camera and EXP widget clocks are separate.
    pub active_presentations: i32,
}

pub struct BattleTerminal {
    settings: BattleSettings,
    phase: TerminalPhase,
    outcome: Option<BattleOutcome>,
}

impl BattleTerminal {
    pub fn new(settings: BattleSettings) -> Self {
        Self {
            settings,
            phase: TerminalPhase::Fighting,
            outcome: None,
        }
    }

    pub fn phase(&self) -> TerminalPhase {
        self.phase
    }
    pub fn outcome(&self) -> Option<BattleOutcome> {
        self.outcome
    }

    /// Native 0x4f7910 tests enabled state after resource normalization.
    /// The host installs the selected ending presentation before calling finish.
    pub fn select(
        &mut self,
        battle: &BattleState,
        signals: TerminalSignals,
    ) -> Option<TerminalPhase> {
        if self.phase != TerminalPhase::Fighting || signals.blocking_hit_group {
            return None;
        }
        let actors: [_; ACTOR_SLOTS] =
            std::array::from_fn(|slot| battle.actor(slot).map(|a| a.vitals.clone()));
        if side_defeated(&actors, CombatSide::Party, DefeatCheck::Enabled) {
            self.phase = TerminalPhase::Defeat;
        } else if side_defeated(&actors, CombatSide::Enemies, DefeatCheck::Enabled)
            || (signals.rounds >= self.settings.max_rounds && !self.settings.must_fail)
        {
            self.phase = TerminalPhase::Victory;
        } else {
            return None;
        }
        Some(self.phase)
    }

    /// Native 0x500d50 transitions `[CBSystem + 0x78]` to 6 (`Other`) on successful flee.
    pub fn select_flee(&mut self) -> Option<TerminalPhase> {
        if self.phase != TerminalPhase::Fighting {
            return None;
        }
        self.phase = TerminalPhase::Other;
        Some(self.phase)
    }

    /// Native 0x4f7f2e publishes only after the actual ending-group predicate.
    /// No guessed timeout or animation duration can complete a battle here.
    pub fn finish(&mut self, signals: TerminalSignals) -> Option<BattleOutcome> {
        if self.outcome.is_some() {
            return None;
        }
        let outcome = match self.phase {
            TerminalPhase::Victory if !signals.victory_group_active => BattleOutcome::Victory,
            TerminalPhase::Defeat if signals.active_presentations <= 0 => BattleOutcome::Defeat,
            TerminalPhase::Other if signals.active_presentations <= 0 => BattleOutcome::Other,
            _ => return None,
        };
        self.outcome = Some(outcome);
        Some(outcome)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct BattleId(u64);

#[derive(Debug, Clone)]
pub struct StoryBattleRequest {
    pub id: BattleId,
    pub enemies: [Option<u32>; 6],
    pub settings: BattleSettings,
    pub restore_input: bool,
    pub ordinary_approach: Option<EncounterApproach>,
    pub(super) starts_in_wolf_form: bool,
    pub(super) starts_in_peach_beast_form: bool,
    pub battle_request_flags: [bool; 2],
    pub(super) music: Option<String>,
    pub(super) m19_bonus: Option<PartyResourceLosses>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LifecycleError {
    Busy,
    InvalidEnemy,
    UnsupportedEncounterOwner,
    UnknownBattle,
    WrongPhase,
    IdExhausted,
}

#[derive(Debug, PartialEq, Eq)]
pub enum SettlementError<E> {
    Lifecycle(LifecycleError),
    Commit(E),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BattleReturn {
    ContinueStory { restore_input: bool },
    GameOver,
}

impl BattleReturn {
    fn for_outcome(outcome: BattleOutcome, game_over_enabled: bool, restore_input: bool) -> Self {
        // Native PAL3 (0x4f7e09->0x4f7f16->0x4f7f58->0x405a28) and PAL3A
        // (0x407537..0x40754c) both treat flee (`BattleOutcome::Other` /
        // `CBCR_FleeOK`) as non-lethal return (`ContinueStory`), never GameOver.
        if outcome == BattleOutcome::Defeat && game_over_enabled {
            Self::GameOver
        } else {
            Self::ContinueStory { restore_input }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StoryPhase {
    Idle,
    Requested,
    Active,
    AwaitingSettlement(BattleOutcome),
    Ready { action: BattleReturn, taken: bool },
}

/// Battle-local SCE bridge. Neither requests nor suspended execution enter saves.
/// CombatBoss dispatch is armed by the live host only after settlement is wired.
pub struct StoryBattleLifecycle {
    trial_enabled: bool,
    settings: BattleSettings,
    request: Option<StoryBattleRequest>,
    phase: StoryPhase,
    next_id: u64,
    last_result: bool,
    start_in_wolf_form: bool,
    start_in_peach_beast_form: bool,
    m19_carry_armed: bool,
    party_losses: PartyResourceLosses,
}

impl Default for StoryBattleLifecycle {
    fn default() -> Self {
        Self {
            trial_enabled: false,
            settings: BattleSettings::default(),
            request: None,
            phase: StoryPhase::Idle,
            next_id: 0,
            last_result: false,
            start_in_wolf_form: false,
            start_in_peach_beast_form: false,
            m19_carry_armed: false,
            party_losses: PartyResourceLosses::default(),
        }
    }
}

impl StoryBattleLifecycle {
    pub fn enable_trial(&mut self) {
        self.trial_enabled = true;
    }

    pub fn trial_enabled(&self) -> bool {
        self.trial_enabled
    }

    pub fn settings(&self) -> BattleSettings {
        self.settings
    }

    pub fn current(&self) -> Option<&StoryBattleRequest> {
        self.request.as_ref()
    }
    pub fn last_result(&self) -> bool {
        self.last_result
    }
    pub fn script_result(&self) -> Option<bool> {
        (self.next_id != 0).then_some(self.last_result)
    }
    pub fn suspended(&self) -> bool {
        self.phase != StoryPhase::Idle
    }

    pub fn configure(&mut self, settings: BattleSettings) -> Result<(), LifecycleError> {
        if self.suspended() {
            return Err(LifecycleError::Busy);
        }
        self.settings = settings;
        Ok(())
    }

    pub(crate) fn set_wolf_form_at_battle_start(&mut self) {
        self.start_in_wolf_form = true;
    }

    pub(crate) fn set_peach_beast_form_at_battle_start(&mut self) {
        self.start_in_peach_beast_form = true;
    }

    pub(crate) fn arm_m19_carryover(&mut self) {
        self.m19_carry_armed = true;
    }

    fn m19_bonus_for(&self, enemies: &[Option<u32>; 6]) -> Option<PartyResourceLosses> {
        (self.m19_carry_armed && enemies.contains(&Some(M19_FINAL_BOSS)))
            .then_some(self.party_losses)
    }

    pub fn request(
        &mut self,
        enemies: [i32; 6],
        restore_input: bool,
    ) -> Result<BattleId, LifecycleError> {
        self.request_with_music(enemies, restore_input, None, [false; 2])
    }

    pub(crate) fn request_with_music(
        &mut self,
        enemies: [i32; 6],
        restore_input: bool,
        music: Option<String>,
        battle_request_flags: [bool; 2],
    ) -> Result<BattleId, LifecycleError> {
        if self.suspended() {
            return Err(LifecycleError::Busy);
        }
        if enemies.iter().any(|&id| id < 0) {
            return Err(LifecycleError::InvalidEnemy);
        }
        let next = self
            .next_id
            .checked_add(1)
            .ok_or(LifecycleError::IdExhausted)?;
        let id = BattleId(next);
        self.next_id = next;
        let enemies = enemies.map(|id| (id != 0).then_some(id as u32));
        self.request = Some(StoryBattleRequest {
            id,
            enemies,
            settings: self.settings,
            restore_input,
            ordinary_approach: None,
            starts_in_wolf_form: self.start_in_wolf_form,
            starts_in_peach_beast_form: self.start_in_peach_beast_form,
            battle_request_flags,
            music,
            m19_bonus: self.m19_bonus_for(&enemies),
        });
        self.phase = StoryPhase::Requested;
        Ok(id)
    }

    /// Native 0x417802..0x417824 ordinary world-encounter battle request.
    /// Resets battle settings to ordinary defaults (no must-fail, default round
    /// limit, game-over enabled) and carries the resolved contact approach.
    pub fn request_ordinary(
        &mut self,
        enemies: [Option<u32>; 6],
        approach: EncounterApproach,
        restore_input: bool,
        battle_request_flags: [bool; 2],
    ) -> Result<BattleId, LifecycleError> {
        if self.suspended() {
            return Err(LifecycleError::Busy);
        }
        if enemies.iter().all(Option::is_none) {
            return Err(LifecycleError::InvalidEnemy);
        }
        let next = self
            .next_id
            .checked_add(1)
            .ok_or(LifecycleError::IdExhausted)?;
        let id = BattleId(next);
        self.next_id = next;
        self.settings = BattleSettings::default();
        self.request = Some(StoryBattleRequest {
            id,
            enemies,
            settings: self.settings,
            restore_input,
            ordinary_approach: Some(approach),
            starts_in_wolf_form: self.start_in_wolf_form,
            starts_in_peach_beast_form: self.start_in_peach_beast_form,
            battle_request_flags,
            music: None,
            m19_bonus: self.m19_bonus_for(&enemies),
        });
        self.phase = StoryPhase::Requested;
        Ok(id)
    }

    pub fn begin(&mut self, id: BattleId) -> Result<(), LifecycleError> {
        self.check(id)?;
        if self.phase != StoryPhase::Requested {
            return Err(LifecycleError::WrongPhase);
        }
        // Retail resets the counters on unarmed battle entry, not when arming.
        if !self.m19_carry_armed {
            self.party_losses = PartyResourceLosses::default();
        } else if self
            .request
            .as_ref()
            .is_some_and(|request| request.m19_bonus.is_some())
        {
            self.m19_carry_armed = false;
        }
        self.phase = StoryPhase::Active;
        Ok(())
    }

    pub fn finish_presentation(
        &mut self,
        id: BattleId,
        outcome: BattleOutcome,
    ) -> Result<(), LifecycleError> {
        self.check(id)?;
        if self.phase != StoryPhase::Active {
            return Err(LifecycleError::WrongPhase);
        }
        // Native PAL3 (0x4f7f58->0x405a28) and PAL3A (0x407537..0x40754c) set
        // `last_result = true` for both Victory and FleeOK (`Other`).
        self.last_result = outcome != BattleOutcome::Defeat;
        self.start_in_wolf_form = false;
        self.start_in_peach_beast_form = false;
        self.phase = StoryPhase::AwaitingSettlement(outcome);
        Ok(())
    }

    pub fn settlement_outcome(&self, id: BattleId) -> Result<BattleOutcome, LifecycleError> {
        self.check(id)?;
        match self.phase {
            StoryPhase::AwaitingSettlement(outcome) => Ok(outcome),
            _ => Err(LifecycleError::WrongPhase),
        }
    }

    /// commit must apply an atomic, prevalidated settlement plan. An error
    /// leaves SCE suspended; successful duplicate callbacks never invoke it again.
    pub fn settle<E>(
        &mut self,
        id: BattleId,
        commit: impl FnOnce() -> Result<(), E>,
    ) -> Result<BattleReturn, SettlementError<E>> {
        self.settle_with_losses(id, PartyResourceLosses::default(), commit)
    }

    pub(in crate::openpal3) fn settle_with_losses<E>(
        &mut self,
        id: BattleId,
        losses: PartyResourceLosses,
        commit: impl FnOnce() -> Result<(), E>,
    ) -> Result<BattleReturn, SettlementError<E>> {
        self.check(id).map_err(SettlementError::Lifecycle)?;
        let StoryPhase::AwaitingSettlement(outcome) = self.phase else {
            return Err(SettlementError::Lifecycle(LifecycleError::WrongPhase));
        };
        commit().map_err(SettlementError::Commit)?;
        self.party_losses.accumulate(losses);
        let request = self.request.as_ref().unwrap();
        let action = BattleReturn::for_outcome(
            outcome,
            request.settings.game_over_enabled,
            request.restore_input,
        );
        self.settings = BattleSettings::default();
        self.phase = StoryPhase::Ready {
            action,
            taken: false,
        };
        Ok(action)
    }

    pub fn take_return(&mut self, id: BattleId) -> Result<Option<BattleReturn>, LifecycleError> {
        self.check(id)?;
        let StoryPhase::Ready { action, taken } = self.phase else {
            return Err(LifecycleError::WrongPhase);
        };
        if taken {
            return Ok(None);
        }
        if matches!(action, BattleReturn::ContinueStory { .. }) {
            self.phase = StoryPhase::Idle;
            self.request = None;
        } else {
            self.phase = StoryPhase::Ready {
                action,
                taken: true,
            };
        }
        Ok(Some(action))
    }

    fn check(&self, id: BattleId) -> Result<(), LifecycleError> {
        if self
            .request
            .as_ref()
            .is_some_and(|request| request.id == id)
        {
            Ok(())
        } else {
            Err(LifecycleError::UnknownBattle)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::openpal3::{
        combat::{battle::PhysicalActor, resources::CombatVitals, timeline::Opening},
        states::stats::{Attributes, Resources},
    };

    fn actor(state: &str) -> Option<PhysicalActor> {
        if state == "absent" {
            return None;
        }
        let mut actor = PhysicalActor::new(
            1,
            Attributes {
                hp: 100,
                speed: 3,
                ..Default::default()
            },
            Resources {
                hp: if matches!(state, "disabled" | "zero") {
                    0
                } else {
                    100
                },
                qi: 0,
                mp: 0,
            },
        );
        actor.vitals.enabled = state != "disabled";
        actor.vitals.removed = state == "removed";
        Some(actor)
    }

    fn battle(party: &str, enemy: &str) -> BattleState {
        let mut actors = std::array::from_fn(|_| None);
        actors[0] = actor(party);
        actors[5] = actor(enemy);
        BattleState::new(actors, Opening::PartyReady, 1, 0)
    }

    #[test]
    fn m19_carryover_preserves_existing_totals_and_only_accepts_committed_losses() {
        let mut lifecycle = StoryBattleLifecycle::default();
        let earlier = lifecycle.request([701, 0, 0, 0, 0, 0], false).unwrap();
        lifecycle.begin(earlier).unwrap();
        lifecycle
            .finish_presentation(earlier, BattleOutcome::Victory)
            .unwrap();
        lifecycle
            .settle_with_losses(earlier, PartyResourceLosses { hp: 5, mp: 3 }, || {
                Ok::<_, ()>(())
            })
            .unwrap();
        lifecycle.take_return(earlier).unwrap();

        lifecycle.arm_m19_carryover();
        lifecycle.arm_m19_carryover();
        let first = lifecycle.request([721, 0, 0, 0, 0, 0], false).unwrap();
        assert!(lifecycle.current().unwrap().m19_bonus.is_none());
        lifecycle.begin(first).unwrap();
        lifecycle
            .finish_presentation(first, BattleOutcome::Victory)
            .unwrap();
        let losses = PartyResourceLosses { hp: 20, mp: 30 };
        assert_eq!(
            lifecycle.settle_with_losses(first, losses, || Err("failed commit")),
            Err(SettlementError::Commit("failed commit"))
        );
        lifecycle
            .settle_with_losses(first, losses, || Ok::<_, ()>(()))
            .unwrap();
        assert_eq!(
            lifecycle.settle_with_losses(first, losses, || panic!("duplicate commit")),
            Err::<BattleReturn, SettlementError<()>>(SettlementError::Lifecycle(
                LifecycleError::WrongPhase
            ))
        );
        lifecycle.take_return(first).unwrap();

        let second = lifecycle.request([722, 0, 0, 0, 0, 0], false).unwrap();
        assert_eq!(
            lifecycle.current().unwrap().m19_bonus,
            Some(PartyResourceLosses { hp: 25, mp: 33 })
        );
        assert!(lifecycle.m19_carry_armed);
        lifecycle.begin(second).unwrap();
        assert!(!lifecycle.m19_carry_armed);
        lifecycle
            .finish_presentation(second, BattleOutcome::Victory)
            .unwrap();
        lifecycle.settle(second, || Ok::<_, ()>(())).unwrap();
        lifecycle.take_return(second).unwrap();

        let unarmed = lifecycle.request([722, 0, 0, 0, 0, 0], false).unwrap();
        assert!(lifecycle.current().unwrap().m19_bonus.is_none());
        lifecycle.begin(unarmed).unwrap();
        assert_eq!(lifecycle.party_losses, PartyResourceLosses::default());
    }

    #[test]
    fn ordinary_encounter_request_resets_settings_and_carries_approach() {
        let mut lifecycle = StoryBattleLifecycle::default();
        lifecycle
            .configure(BattleSettings {
                max_rounds: 3,
                must_fail: true,
                game_over_enabled: false,
            })
            .unwrap();
        assert_eq!(
            lifecycle.request_ordinary([None; 6], EncounterApproach::PartyBehind, true, [false; 2]),
            Err(LifecycleError::InvalidEnemy)
        );
        let id = lifecycle
            .request_ordinary(
                [Some(7301), None, None, None, None, None],
                EncounterApproach::PartyBehind,
                true,
                [true, false],
            )
            .unwrap();
        let req = lifecycle.current().unwrap();
        assert_eq!(req.id, id);
        assert_eq!(req.settings, BattleSettings::default());
        assert_eq!(req.ordinary_approach, Some(EncounterApproach::PartyBehind));
        assert!(req.restore_input);
        assert_eq!(req.battle_request_flags, [true, false]);
        assert_eq!(
            lifecycle.request_ordinary(
                [Some(7301), None, None, None, None, None],
                EncounterApproach::Normal,
                true,
                [false, true],
            ),
            Err(LifecycleError::Busy)
        );
        assert_eq!(
            lifecycle.current().unwrap().battle_request_flags,
            [true, false]
        );
    }

    fn signals() -> TerminalSignals {
        TerminalSignals {
            rounds: 0,
            blocking_hit_group: false,
            victory_group_active: true,
            active_presentations: 1,
        }
    }

    #[test]
    fn terminal_waits_for_resource_update_hit_group_and_actual_ending_group() {
        let mut state = battle("alive", "zero");
        let mut terminal = BattleTerminal::new(BattleSettings::default());
        assert_eq!(terminal.select(&state, signals()), None);
        assert_eq!(
            state.normalize_resources(),
            std::array::from_fn(|slot| slot == 5)
        );
        assert!(state.actor(0).unwrap().vitals.enabled);
        assert!(!state.actor(5).unwrap().vitals.removed);
        assert_eq!(state.normalize_resources(), [false; ACTOR_SLOTS]);
        assert_eq!(
            terminal.select(
                &state,
                TerminalSignals {
                    blocking_hit_group: true,
                    ..signals()
                }
            ),
            None
        );
        assert_eq!(
            terminal.select(&state, signals()),
            Some(TerminalPhase::Victory)
        );
        assert_eq!(terminal.finish(signals()), None);
        let ready = TerminalSignals {
            victory_group_active: false,
            ..signals()
        };
        assert_eq!(terminal.finish(ready), Some(BattleOutcome::Victory));
        assert_eq!(terminal.finish(ready), None);
    }

    #[test]
    fn finite_must_fail_caps_turns_without_publishing_an_outcome() {
        use crate::openpal3::combat::{
            commands::{BattleCommands, TurnGates},
            timeline::READY_THRESHOLD,
        };

        let mut actors = std::array::from_fn(|_| None);
        for slot in [0, 5, 10] {
            actors[slot] = actor("alive");
        }
        let mut commands = BattleCommands::new(BattleState::new(actors, Opening::PartyReady, 1, 0));
        commands.set_running(true);
        commands.set_max_rounds(1);
        let mut terminal = BattleTerminal::new(BattleSettings {
            max_rounds: 1,
            must_fail: true,
            ..Default::default()
        });
        let gates = TurnGates {
            actor_idle: [true; ACTOR_SLOTS],
            ui_open: false,
            external_mode_allows_turns: true,
        };
        let at_round = |commands: &BattleCommands| TerminalSignals {
            rounds: commands.rounds(),
            ..signals()
        };
        assert_eq!(
            terminal.select(commands.battle(), at_round(&commands)),
            None
        );
        for slot in [0, 5, 10] {
            commands.battle_mut_for_test().timeline_mut().set_progress(
                slot,
                READY_THRESHOLD - 1,
                0,
                false,
            );
        }
        commands.advance_to(1.).unwrap();
        let report = commands.accept_turns(gates).unwrap();
        assert_eq!(
            report
                .turns
                .iter()
                .map(|turn| turn.source)
                .collect::<Vec<_>>(),
            [0, 5, 10]
        );
        assert!(!report.round_limit_reached);
        assert_eq!(commands.rounds(), 1);
        assert_eq!(
            terminal.select(commands.battle(), at_round(&commands)),
            None
        );
        assert_eq!(terminal.finish(at_round(&commands)), None);
        assert!(commands.accept_turns(gates).unwrap().round_limit_reached);
        assert!(commands.battle().timeline().paused());
        assert!(commands.accept_turns(gates).unwrap().turns.is_empty());
        assert_eq!(
            terminal.select(
                commands.battle(),
                TerminalSignals {
                    blocking_hit_group: true,
                    ..at_round(&commands)
                }
            ),
            None
        );
        assert_eq!(
            terminal.select(commands.battle(), at_round(&commands)),
            None
        );
        assert_eq!(
            terminal.finish(TerminalSignals {
                victory_group_active: false,
                active_presentations: 0,
                ..at_round(&commands)
            }),
            None
        );
        assert_eq!(terminal.phase(), TerminalPhase::Fighting);

        let mut defeated = BattleTerminal::new(BattleSettings {
            max_rounds: 1,
            must_fail: true,
            ..Default::default()
        });
        let mut party_defeated = battle("zero", "alive");
        party_defeated.normalize_resources();
        assert_eq!(
            defeated.select(
                &party_defeated,
                TerminalSignals {
                    rounds: 1,
                    ..signals()
                }
            ),
            Some(TerminalPhase::Defeat)
        );
        let mut victorious = BattleTerminal::new(BattleSettings {
            max_rounds: 1,
            must_fail: true,
            ..Default::default()
        });
        let mut enemies_defeated = battle("alive", "zero");
        enemies_defeated.normalize_resources();
        assert_eq!(
            victorious.select(
                &enemies_defeated,
                TerminalSignals {
                    rounds: 1,
                    ..signals()
                }
            ),
            Some(TerminalPhase::Victory)
        );
    }

    #[test]
    fn story_stays_suspended_until_atomic_settlement_then_restores_prior_input_and_modifiers() {
        let mut lifecycle = StoryBattleLifecycle::default();
        assert_eq!(lifecycle.script_result(), None);
        lifecycle
            .configure(BattleSettings {
                max_rounds: 5,
                must_fail: true,
                game_over_enabled: false,
            })
            .unwrap();
        let id = lifecycle.request([0, 0, 0, 706, 706, 0], false).unwrap();
        assert!(lifecycle.suspended());
        assert_eq!(lifecycle.take_return(id), Err(LifecycleError::WrongPhase));
        lifecycle.begin(id).unwrap();
        lifecycle
            .finish_presentation(id, BattleOutcome::Victory)
            .unwrap();
        assert!(lifecycle.last_result());
        assert_eq!(
            lifecycle.settle(id, || Err("failed")),
            Err(SettlementError::Commit("failed"))
        );
        assert!(lifecycle.suspended());
        let mut commits = 0;
        let action = lifecycle
            .settle(id, || {
                commits += 1;
                Ok::<_, &str>(())
            })
            .unwrap();
        assert_eq!(
            action,
            BattleReturn::ContinueStory {
                restore_input: false
            }
        );
        assert_eq!(
            lifecycle.settle(id, || {
                commits += 1;
                Ok::<_, &str>(())
            }),
            Err(SettlementError::Lifecycle(LifecycleError::WrongPhase))
        );
        assert_eq!(commits, 1);
        assert_eq!(lifecycle.take_return(id).unwrap(), Some(action));
        assert!(!lifecycle.suspended());
        assert!(lifecycle.last_result());
        let next = lifecycle.request([0, 0, 0, 706, 706, 0], true).unwrap();
        assert_ne!(id, next);
        assert_eq!(
            lifecycle.current().unwrap().settings,
            BattleSettings::default()
        );
        assert_eq!(
            lifecycle.finish_presentation(id, BattleOutcome::Defeat),
            Err(LifecycleError::UnknownBattle)
        );
    }

    #[test]
    fn game_over_delivery_never_resumes_the_old_script_or_accepts_another_battle() {
        let mut lifecycle = StoryBattleLifecycle::default();
        let id = lifecycle.request([0, 0, 0, 706, 706, 0], true).unwrap();
        lifecycle.begin(id).unwrap();
        lifecycle
            .finish_presentation(id, BattleOutcome::Defeat)
            .unwrap();
        assert_eq!(lifecycle.script_result(), Some(false));
        assert_eq!(
            lifecycle.settle(id, || Ok::<_, ()>(())),
            Ok(BattleReturn::GameOver)
        );
        assert_eq!(
            lifecycle.take_return(id).unwrap(),
            Some(BattleReturn::GameOver)
        );
        assert_eq!(lifecycle.take_return(id).unwrap(), None);
        assert!(lifecycle.suspended());
        assert_eq!(lifecycle.request([0; 6], true), Err(LifecycleError::Busy));
    }

    #[test]
    fn flee_outcome_continues_story_even_with_game_over_enabled() {
        let mut lifecycle = StoryBattleLifecycle::default();
        let id = lifecycle.request([0, 0, 0, 706, 706, 0], true).unwrap();
        lifecycle.begin(id).unwrap();
        lifecycle
            .finish_presentation(id, BattleOutcome::Other)
            .unwrap();
        assert_eq!(lifecycle.script_result(), Some(true));
        assert_eq!(
            lifecycle.settle(id, || Ok::<_, ()>(())),
            Ok(BattleReturn::ContinueStory {
                restore_input: true,
            })
        );
        assert_eq!(
            lifecycle.take_return(id).unwrap(),
            Some(BattleReturn::ContinueStory {
                restore_input: true,
            })
        );
        assert!(!lifecycle.suspended());
        assert!(lifecycle.request([0, 0, 0, 706, 0, 0], true).is_ok());
    }

    #[test]
    fn invalid_roster_does_not_consume_an_id_or_clamp_signed_round_settings() {
        let mut lifecycle = StoryBattleLifecycle::default();
        lifecycle
            .configure(BattleSettings {
                max_rounds: -1,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(
            lifecycle.request([-1, 0, 0, 0, 0, 0], true),
            Err(LifecycleError::InvalidEnemy)
        );
        assert_eq!(
            lifecycle.request([0, 0, 0, 706, 706, 0], true).unwrap(),
            BattleId(1)
        );
        assert_eq!(lifecycle.current().unwrap().settings.max_rounds, -1);
    }

    #[test]
    #[ignore = "requires PAL3_STORY_BATTLE_ORACLE"]
    fn original_terminal_and_must_fail_hp_policies_match() {
        let fixtures = fixtures();
        for case in fixtures["terminals"].as_array().unwrap() {
            let state = battle(
                case["party"].as_str().unwrap(),
                case["enemy"].as_str().unwrap(),
            );
            let settings = BattleSettings {
                max_rounds: case["limit"].as_i64().unwrap() as i32,
                must_fail: case["must_fail"].as_bool().unwrap(),
                ..Default::default()
            };
            let mut terminal = BattleTerminal::new(settings);
            terminal.phase = match case["mode"].as_i64().unwrap() {
                2 => TerminalPhase::Fighting,
                5 => TerminalPhase::Victory,
                6 => TerminalPhase::Other,
                7 => TerminalPhase::Defeat,
                _ => unreachable!(),
            };
            let signals = TerminalSignals {
                rounds: case["rounds"].as_i64().unwrap() as i32,
                blocking_hit_group: case["hit"].as_bool().unwrap(),
                victory_group_active: case["victory"].as_bool().unwrap(),
                active_presentations: case["presentations"].as_i64().unwrap() as i32,
            };
            terminal.select(&state, signals);
            terminal.finish(signals);
            let expected = &case["result"];
            assert_eq!(
                terminal.phase() as u64,
                expected["mode"].as_u64().unwrap(),
                "{case}"
            );
            assert_eq!(
                terminal.outcome().map_or(1, |outcome| outcome as u64),
                expected["result"].as_u64().unwrap(),
                "{case}"
            );
            assert_eq!(
                terminal.outcome().is_some(),
                expected["finished"].as_bool().unwrap(),
                "{case}"
            );
        }
        for case in fixtures["hp"].as_array().unwrap() {
            let mut vitals = CombatVitals::new(
                Resources {
                    hp: 100,
                    qi: 100,
                    mp: 100,
                },
                Resources {
                    hp: 35,
                    qi: 0,
                    mp: 100,
                },
            );
            let flag = case["flag"].as_str().unwrap();
            vitals.enabled = flag != "disabled";
            vitals.removed = flag == "removed";
            vitals.invulnerable = flag == "invulnerable";
            vitals.defending = flag == "defending";
            vitals.money_shield = flag == "shield";
            let mut money = 20;
            let returned = vitals.change_hp_under_policy(
                case["delta"].as_i64().unwrap() as i32,
                &mut money,
                case["must_fail"].as_bool().unwrap() && case["slot"] == 10,
            );
            assert_eq!(
                i64::from(returned),
                case["returned"].as_i64().unwrap(),
                "{case}"
            );
            assert_eq!(
                i64::from(vitals.current.hp),
                case["hp"].as_i64().unwrap(),
                "{case}"
            );
            assert_eq!(
                vitals.defending,
                case["defending"].as_bool().unwrap(),
                "{case}"
            );
            assert_eq!(i64::from(money), case["money"].as_i64().unwrap(), "{case}");
        }
    }

    #[test]
    #[ignore = "requires PAL3_STORY_BATTLE_ORACLE"]
    fn original_sce_battle_request_result_and_return_resets_match() {
        let fixtures = fixtures();
        for case in fixtures["scripts"].as_array().unwrap() {
            let mut lifecycle = StoryBattleLifecycle::default();
            lifecycle.last_result = case["last"].as_bool().unwrap();
            lifecycle
                .configure(BattleSettings {
                    max_rounds: case["limit"].as_i64().unwrap() as i32,
                    must_fail: case["must_fail"].as_bool().unwrap(),
                    game_over_enabled: !case["no_game_over"].as_bool().unwrap(),
                })
                .unwrap();
            lifecycle
                .request(
                    std::array::from_fn(|i| case["enemies"][i].as_i64().unwrap() as i32),
                    true,
                )
                .unwrap();
            let request = lifecycle.current().unwrap();
            assert!(lifecycle.suspended());
            assert_eq!(case["wait_kind"], 6);
            assert_eq!(
                i32::from(lifecycle.script_result().unwrap()),
                case["read_result"].as_i64().unwrap() as i32
            );
            assert_eq!(
                request.settings.max_rounds,
                case["native_limit"].as_i64().unwrap() as i32
            );
            assert_eq!(
                request.settings.must_fail,
                case["native_fail"].as_bool().unwrap()
            );
            assert_eq!(
                i32::from(request.settings.game_over_enabled),
                case["native_game_over"].as_i64().unwrap() as i32
            );
            for index in 0..6 {
                assert_eq!(
                    i64::from(request.enemies[index].unwrap_or(0)),
                    case["copied"][index].as_i64().unwrap()
                );
            }
        }
        for case in fixtures["returns"].as_array().unwrap() {
            let mut lifecycle = StoryBattleLifecycle::default();
            lifecycle
                .configure(BattleSettings {
                    max_rounds: case["limit"].as_i64().unwrap() as i32,
                    must_fail: case["must_fail"].as_bool().unwrap(),
                    game_over_enabled: case["game_over_enabled"].as_bool().unwrap(),
                })
                .unwrap();
            let id = lifecycle.request([0, 0, 0, 706, 706, 0], true).unwrap();
            lifecycle.begin(id).unwrap();
            let outcome = match case["result"].as_i64().unwrap() {
                2 => BattleOutcome::Victory,
                3 => BattleOutcome::Defeat,
                4 => BattleOutcome::Other,
                _ => unreachable!(),
            };
            lifecycle.finish_presentation(id, outcome).unwrap();
            let action = lifecycle.settle(id, || Ok::<_, ()>(())).unwrap();
            assert_eq!(lifecycle.last_result(), case["last"].as_bool().unwrap());
            assert_eq!(
                action == BattleReturn::GameOver,
                case["game_over"].as_bool().unwrap()
            );
            assert_eq!(
                lifecycle.settings.max_rounds,
                case["reset_limit"].as_i64().unwrap() as i32
            );
            assert_eq!(
                lifecycle.settings.must_fail,
                case["reset_fail"].as_bool().unwrap()
            );
            assert_eq!(
                i32::from(lifecycle.settings.game_over_enabled),
                case["reset_game_over"].as_i64().unwrap() as i32
            );
        }
    }

    fn fixtures() -> serde_json::Value {
        serde_json::from_slice(
            &std::fs::read(
                std::env::var("PAL3_STORY_BATTLE_ORACLE").expect("PAL3_STORY_BATTLE_ORACLE"),
            )
            .unwrap(),
        )
        .unwrap()
    }
}
