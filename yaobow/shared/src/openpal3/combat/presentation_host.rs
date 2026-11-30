use anyhow::{Context, Result, bail};
use radiance::comdef::{IEntityExt, ISceneExt};

use super::{
    arena::{BattleArena, rest_yaw},
    camera::EntryCamera,
    commands::{ActionId, AttackMarkers, BattleCommands, CommandEvent},
    ending_exp::ExpRowsStep,
    ending_music::EndingMusicState,
    ending_presentation::{BattleEndingHost, EndingHostStep},
    ending_ui::EndingUiInput,
    lifecycle::{BattleTerminal, TerminalPhase, TerminalSignals},
    melee_presentation::{MeleePresentation, MeleeStep},
    movement::apply_heading,
    reaction_presentation::{HitReaction, ReactionStep},
    settlement::SettlementReport,
    timeline::ACTOR_SLOTS,
};

#[derive(Default)]
pub struct PresentationHostStep {
    pub entry_finished: bool,
    pub melee: Option<MeleeStep>,
    pub reactions: Vec<(usize, ReactionStep)>,
    pub disabled: [bool; ACTOR_SLOTS],
    pub ending: Option<EndingHostStep>,
}

impl PresentationHostStep {
    pub fn play_motion_audio(
        &self,
        state: &mut crate::openpal3::states::global_state::GlobalState,
    ) -> std::io::Result<()> {
        if let Some(melee) = &self.melee {
            melee.play_motion_audio(state)?;
        }
        Ok(())
    }
}

/// Actual arena/animation driver for supported ordinary physical presentations.
/// It neither owns the adventure scene stack nor publishes a battle outcome.
/// General actor-task suspension, casting, UI/AI admission and adventure/SCE
/// ownership must be bound before this can arm a story battle.
pub struct BattlePresentationHost {
    arena: BattleArena,
    commands: BattleCommands,
    entry: EntryCamera,
    entry_finished: bool,
    time: f32,
    queued: Option<ActionId>,
    melee: Option<MeleePresentation>,
    reactions: [Option<HitReaction>; ACTOR_SLOTS],
    ending: Option<BattleEndingHost>,
    blocked: Option<String>,
}

impl BattlePresentationHost {
    pub fn new(
        arena: BattleArena,
        mut commands: BattleCommands,
        mut entry: EntryCamera,
    ) -> Result<Self> {
        for slot in 0..ACTOR_SLOTS {
            match (commands.battle().actor(slot), arena.actor(slot)) {
                (None, None) => continue,
                (Some(actor), Some(entity)) => {
                    if actor.vitals.current.hp <= 0 || actor.reflect || actor.counter {
                        bail!("Unsupported initial actor state or reaction interruption");
                    }
                    MeleePresentation::preflight_actor(commands.battle(), slot, &entity)?;
                    HitReaction::preflight(commands.battle(), slot, &entity)?;
                }
                _ => bail!("Battle scalar/arena actor mismatch at slot {slot}"),
            }
        }
        let time = commands.battle().timeline().time();
        entry.update_camera(&mut arena.scene.camera_mut(), time)?;
        commands.set_running(false);
        commands.set_active(false);
        Ok(Self {
            arena,
            commands,
            entry,
            entry_finished: false,
            time,
            queued: None,
            melee: None,
            reactions: std::array::from_fn(|_| None),
            ending: None,
            blocked: None,
        })
    }

    pub fn arena(&self) -> &BattleArena {
        &self.arena
    }

    pub fn commands(&self) -> &BattleCommands {
        &self.commands
    }

    pub fn entry_finished(&self) -> bool {
        self.entry_finished
    }

    pub fn blocked(&self) -> Option<&str> {
        self.blocked.as_deref()
    }

    pub fn ending(&self) -> Option<&BattleEndingHost> {
        self.ending.as_ref()
    }

    pub fn ending_terminal_signals(&self) -> Option<TerminalSignals> {
        if self.blocked.is_some() || !self.arena.scene.is_active() {
            return None;
        }
        self.ending.as_ref().map(|ending| {
            let mut signals = ending.terminal_signals(self.commands.rounds());
            signals.active_presentations += i32::from(self.melee.is_some())
                + self
                    .reactions
                    .iter()
                    .filter(|reaction| reaction.is_some())
                    .count() as i32;
            signals
        })
    }

    /// The native terminal selector supplies the phase, not a caller-chosen
    /// victory. Only verified post-attack party returns and enemy reactions
    /// may overlap victory; other physical/casting ownership must drain first.
    pub fn begin_ending(
        &mut self,
        assets: &crate::openpal3::asset_manager::AssetManager,
        terminal: &BattleTerminal,
        report: Option<&SettlementReport>,
        music: EndingMusicState,
    ) -> Result<()> {
        let pending_return = self
            .melee
            .as_ref()
            .and_then(|melee| melee.victory_return_slot(&self.commands));
        let unsupported_pending = self.has_pending_presentations()
            && (terminal.phase() != TerminalPhase::Victory
                || self.queued.is_some()
                || (self.melee.is_some() && pending_return.is_none())
                || self.reactions[..5].iter().any(Option::is_some));
        if !self.entry_finished
            || self.blocked.is_some()
            || unsupported_pending
            || self.ending.is_some()
            || !self.arena.scene.is_active()
            || terminal.outcome().is_some()
        {
            bail!("Physical arena is not ready for ending ownership");
        }
        let ending = match (terminal.phase(), report) {
            (TerminalPhase::Victory, Some(report)) => {
                BattleEndingHost::new_victory_with_pending_return(
                    assets,
                    &self.arena,
                    self.commands.battle(),
                    report,
                    self.time,
                    music,
                    pending_return,
                )?
            }
            (TerminalPhase::Defeat, None) => {
                BattleEndingHost::new_defeat(assets, &self.arena, self.time, music)?
            }
            _ => bail!("Unsupported or unstaged terminal ending"),
        };
        if terminal.phase() == TerminalPhase::Victory {
            for slot in 0..5 {
                if let Some(entity) = self.arena.actor(slot) {
                    apply_heading(&mut entity.transform().borrow_mut(), rest_yaw(slot));
                }
            }
        }
        self.ending = Some(ending);
        self.commands.set_active(false);
        self.commands.set_running(false);
        Ok(())
    }

    /// Separate UI update phase; neither call advances the ending-group clock.
    pub fn advance_ending_rows_to(&mut self, now: f32) -> Result<Option<ExpRowsStep>> {
        let valid = self.blocked.is_none() && self.arena.scene.is_active();
        let result = self
            .ending
            .as_mut()
            .context("No ending UI owner")?
            .advance_rows_to(now, valid);
        self.guard_result(result)
    }

    pub fn advance_ending_gauges(&mut self, delta: f32) -> Result<()> {
        let valid = self.blocked.is_none() && self.arena.scene.is_active();
        let result = self
            .ending
            .as_mut()
            .context("No ending UI owner")?
            .advance_gauges(delta, valid);
        self.guard_result(result)
    }

    pub fn has_pending_presentations(&self) -> bool {
        self.queued.is_some() || self.melee.is_some() || self.reactions.iter().any(Option::is_some)
    }

    /// Admission is capability-gated, not an AI fallback or guessed idle signal.
    pub fn queue_attack(&mut self, source: usize, target: usize) -> Result<ActionId> {
        if !self.entry_finished
            || self.blocked.is_some()
            || self.has_pending_presentations()
            || self.ending.is_some()
        {
            bail!("Physical presentation host is not ready for another action");
        }
        let id = self
            .commands
            .queue_attack_with_markers(source, target, AttackMarkers::NATIVE)
            .map_err(|error| anyhow::anyhow!("Cannot queue physical presentation: {error:?}"))?;
        self.queued = Some(id);
        Ok(id)
    }

    /// Called once by the director, before the engine ticks the arena scene.
    /// Never tick the scene here: doing so would advance rendered markers twice.
    pub fn advance(&mut self, delta_sec: f64) -> Result<PresentationHostStep> {
        self.advance_with_ending_input(delta_sec, EndingUiInput::default(), true)
    }

    pub fn advance_with_ending_input(
        &mut self,
        delta_sec: f64,
        input: EndingUiInput,
        manage_music: bool,
    ) -> Result<PresentationHostStep> {
        if !delta_sec.is_finite() || delta_sec < 0. {
            bail!("Invalid physical presentation delta");
        }
        let now = (f64::from(self.time) + delta_sec) as f32;
        if !now.is_finite() {
            bail!("Invalid physical presentation clock");
        }
        let result = self.advance_frame(now, delta_sec, input, manage_music);
        self.guard_result(result)
    }

    fn guard_result<T>(&mut self, result: Result<T>) -> Result<T> {
        if let Err(error) = &result {
            self.blocked = Some(error.to_string());
            self.commands.set_active(false);
            self.commands.set_running(false);
        }
        result
    }

    fn advance_frame(
        &mut self,
        now: f32,
        delta_sec: f64,
        input: EndingUiInput,
        manage_music: bool,
    ) -> Result<PresentationHostStep> {
        if let Some(reason) = &self.blocked {
            bail!("Physical presentation host blocked: {reason}");
        }
        if !self.arena.scene.is_active() {
            bail!("Physical presentation arena is inactive");
        }
        self.time = now;
        let mut report = PresentationHostStep::default();
        if self.ending.is_some() {
            let events = self.commands.advance_to(now).map_err(|error| {
                anyhow::anyhow!("Cannot advance ending battle clock: {error:?}")
            })?;
            if !events.is_empty() {
                bail!("Unexpected physical command after ending admission");
            }
            report.entry_finished = true;
            self.advance_presentations(delta_sec, &mut report)?;
            if self.blocked.is_some() {
                return Ok(report);
            }
            let pending_return = self
                .melee
                .as_ref()
                .and_then(|melee| melee.victory_return_slot(&self.commands));
            report.ending = Some(
                self.ending
                    .as_mut()
                    .unwrap()
                    .advance_to_with_pending_return(
                        now,
                        self.commands.battle(),
                        input,
                        manage_music,
                        pending_return,
                    )?,
            );
            return Ok(report);
        }
        if !self.entry_finished {
            self.entry_finished = self
                .entry
                .update_camera(&mut self.arena.scene.camera_mut(), now)?;
            self.commands
                .advance_to(now)
                .map_err(|error| anyhow::anyhow!("Cannot advance entry clock: {error:?}"))?;
            if self.entry_finished {
                self.commands.set_running(true);
                self.commands.set_active(true);
            }
            report.entry_finished = self.entry_finished;
            return Ok(report);
        }
        let events = self
            .commands
            .advance_to(now)
            .map_err(|error| anyhow::anyhow!("Cannot advance battle clock: {error:?}"))?;
        for event in events {
            match event {
                CommandEvent::Started { id, .. } if Some(id) == self.queued => {
                    self.queued = None;
                    self.melee = Some(self.arena.start_melee(&mut self.commands, id)?);
                }
                CommandEvent::Cancelled { id, .. } if Some(id) == self.queued => {
                    self.queued = None;
                }
                _ => bail!("Unexpected command in physical presentation host"),
            }
        }
        self.advance_presentations(delta_sec, &mut report)?;
        report.entry_finished = true;
        Ok(report)
    }

    fn advance_presentations(
        &mut self,
        delta_sec: f64,
        report: &mut PresentationHostStep,
    ) -> Result<()> {
        // Poll existing reactions first. A reaction admitted by this frame's
        // hit starts now but cannot complete its next actor task in this frame.
        for (slot, reaction) in self.reactions.iter_mut().enumerate() {
            if let Some(current) = reaction {
                let step = current.advance(self.commands.battle(), true)?;
                if step.finished {
                    *reaction = None;
                }
                report.reactions.push((slot, step));
            }
        }
        if let Some(melee) = &mut self.melee {
            let step = melee.advance(&mut self.commands, delta_sec, true, || false)?;
            if step.cancelled {
                self.blocked = Some(
                    step.failure
                        .clone()
                        .unwrap_or_else(|| "Invalidated melee presentation".into()),
                );
                self.commands.set_active(false);
                self.commands.set_running(false);
            }
            if step.finished {
                self.melee = None;
            }
            report.melee = Some(step);
        }
        report.disabled = self.commands.normalize_resources();
        if let Some(melee) = &report.melee {
            for hit in &melee.hits {
                let Some(slot) = hit.recipient else { continue };
                let entity = self
                    .arena
                    .actor(slot)
                    .context("Missing hit recipient entity")?;
                let reaction = HitReaction::start(self.commands.battle(), slot, entity)?;
                // A new hit replays the reaction. Dropping the superseded owner
                // cannot disable event capture for the new mesh generation.
                self.reactions[slot] = Some(reaction);
            }
        }
        Ok(())
    }
}
