use anyhow::{Context, Result, bail};
use radiance::comdef::ISceneExt;

use super::{
    arena::BattleArena,
    camera::EntryCamera,
    commands::{ActionId, AttackMarkers, BattleCommands, CommandEvent},
    melee_presentation::{MeleePresentation, MeleeStep},
    reaction_presentation::{HitReaction, ReactionStep},
    timeline::ACTOR_SLOTS,
};

#[derive(Default)]
pub struct PresentationHostStep {
    pub entry_finished: bool,
    pub melee: Option<MeleeStep>,
    pub reactions: Vec<(usize, ReactionStep)>,
    pub disabled: [bool; ACTOR_SLOTS],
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
/// Concurrent actor-task suspension, casting, UI/AI admission and authored
/// ending groups must be bound before this can arm a story battle.
pub struct BattlePresentationHost {
    arena: BattleArena,
    commands: BattleCommands,
    entry: EntryCamera,
    entry_finished: bool,
    time: f32,
    queued: Option<ActionId>,
    melee: Option<MeleePresentation>,
    reactions: [Option<HitReaction>; ACTOR_SLOTS],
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

    pub fn has_pending_presentations(&self) -> bool {
        self.queued.is_some() || self.melee.is_some() || self.reactions.iter().any(Option::is_some)
    }

    /// Admission is capability-gated, not an AI fallback or guessed idle signal.
    pub fn queue_attack(&mut self, source: usize, target: usize) -> Result<ActionId> {
        if !self.entry_finished || self.blocked.is_some() || self.has_pending_presentations() {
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
        if !delta_sec.is_finite() || delta_sec < 0. {
            bail!("Invalid physical presentation delta");
        }
        let now = (f64::from(self.time) + delta_sec) as f32;
        if !now.is_finite() {
            bail!("Invalid physical presentation clock");
        }
        let result = self.advance_frame(now, delta_sec);
        if let Err(error) = &result {
            self.blocked = Some(error.to_string());
            self.commands.set_active(false);
            self.commands.set_running(false);
        }
        result
    }

    fn advance_frame(&mut self, now: f32, delta_sec: f64) -> Result<PresentationHostStep> {
        if let Some(reason) = &self.blocked {
            bail!("Physical presentation host blocked: {reason}");
        }
        if !self.arena.scene.is_active() {
            bail!("Physical presentation arena is inactive");
        }
        self.time = now;
        let mut report = PresentationHostStep::default();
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
        report.entry_finished = true;
        Ok(report)
    }
}
