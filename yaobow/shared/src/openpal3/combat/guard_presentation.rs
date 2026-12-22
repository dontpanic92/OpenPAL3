use anyhow::{Context, Result, bail};
use crosscom::ComRc;
use radiance::{
    comdef::{IEntity, IEntityExt},
    components::mesh::AnimatedMeshComponent,
};

use crate::openpal3::scene::RoleController;

use super::{
    actor_animation::ActorAnimation,
    actor_tasks::{ActorTaskCallback, ActorTaskMode, ActorTaskQueue},
    arena::rest_yaw,
    battle::{AttackReport, BattleState},
    commands::{ActionId, BattleCommands},
    melee_presentation::Phase,
    movement::apply_heading,
    reaction_presentation::{
        HitReaction, ReactionStep, missing_peach_beast_guard, pause_missing_guard,
        play_reaction_idle,
    },
};

pub(super) struct GuardPose {
    animation: Option<ActorAnimation>,
}

#[derive(Default)]
pub struct GuardStep {
    pub started: bool,
    pub activated: bool,
    pub finished: bool,
    pub cancelled: bool,
    pub footstep_volume: Option<f32>,
    pub reaction: Option<ReactionStep>,
}

/// Native group19: acquire, wait for the queue, append 0x50eda0, release.
/// Command expiry does not cancel this group or its eventual guard activation.
pub struct GuardPresentation {
    id: ActionId,
    owner: u64,
    source: usize,
    role_id: Option<u32>,
    entity: ComRc<IEntity>,
    tasks: ActorTaskQueue<Phase>,
    playback: (u64, u64),
    started: bool,
    finished: bool,
    cancelled: bool,
}

impl GuardPresentation {
    pub fn preflight(battle: &BattleState, source: usize, entity: &ComRc<IEntity>) -> Result<()> {
        let actor = battle.actor(source).context("Missing guard actor")?;
        // Native 0x50eda0 / 0x4ed010 / 0x4ed040 admit all party slots 0..5 regardless of poison.
        if source >= 5
            || actor.vitals.removed
            || actor.unsupported_equipment
            || actor.unsupported_turn_effects
        {
            bail!("Unsupported guard actor");
        }
        HitReaction::preflight(battle, source, entity)?;
        let controller = RoleController::get_role_controller(entity.clone())
            .context("Missing guard role controller")?;
        let role = controller.inner::<RoleController>();
        let clips = battle.action_clips();
        for name in [clips.start_defence, clips.defence, clips.defence_be_attack] {
            if !role.prepare_anim(name) && !missing_peach_beast_guard(battle, source, role, name) {
                bail!("Missing guard animation {name}");
            }
        }
        Ok(())
    }

    pub(super) fn new_with_owner(
        commands: &BattleCommands,
        id: ActionId,
        owner: u64,
        entity: ComRc<IEntity>,
        mut tasks: ActorTaskQueue<Phase>,
    ) -> Result<Self> {
        let source = commands
            .defend_presentation_source(id)
            .map_err(|error| anyhow::anyhow!("Cannot acquire guard command: {error:?}"))?;
        Self::preflight(commands.battle(), source, &entity)?;
        if !tasks.acquire_group(owner) {
            bail!("Guard actor is already protected");
        }
        let playback = Self::playback(&entity)?;
        Ok(Self {
            id,
            owner,
            source,
            role_id: commands.battle().actor(source).unwrap().role_id,
            entity,
            tasks,
            playback,
            started: false,
            finished: false,
            cancelled: false,
        })
    }

    pub(super) fn id(&self) -> ActionId {
        self.id
    }

    #[cfg(test)]
    pub(super) fn actor_tasks_owner(&self) -> Option<(u64, bool)> {
        self.tasks.owner()
    }

    pub fn cancel(&mut self) {
        self.cancelled = true;
    }

    pub(super) fn validate_for_ending(&self, commands: &BattleCommands) -> Result<()> {
        self.validate(commands)
    }

    pub(super) fn cancel_for_death(&mut self, commands: &mut BattleCommands) -> Result<()> {
        self.validate(commands)?;
        commands
            .complete_defend_presentation(self.id, self.source)
            .map_err(|error| anyhow::anyhow!("Cannot retire fatal guard group: {error:?}"))?;
        // Native 0x5136d0 cancels the group before damage-group6 admission.
        // Clearing its tasks must not flush the model's retained reaction queue.
        for task in self.tasks.tasks_mut() {
            match &mut task.payload {
                Phase::Guard(Some(GuardPose {
                    animation: Some(animation),
                })) => {
                    animation.relinquish_capture();
                }
                Phase::Reaction(Some(reaction)) => reaction.relinquish_capture(),
                _ => {}
            }
        }
        self.tasks
            .release(self.owner)
            .map_err(|error| anyhow::anyhow!("Cannot release fatal guard actor: {error:?}"))?;
        self.cancelled = true;
        self.finished = true;
        Ok(())
    }

    fn playback(entity: &ComRc<IEntity>) -> Result<(u64, u64)> {
        let controller = RoleController::get_role_controller(entity.clone())
            .context("Missing guard role controller")?;
        let role = controller.inner::<RoleController>();
        if !role.is_active() || role.auto_play_idle() {
            bail!("Invalidated guard role");
        }
        Ok((
            role.playback_id(),
            role.active_animation()
                .inner::<AnimatedMeshComponent>()
                .playback_id(),
        ))
    }

    fn validate(&self, commands: &BattleCommands) -> Result<()> {
        let actor = commands
            .battle()
            .actor(self.source)
            .context("Missing guard actor")?;
        if actor.role_id != self.role_id
            || actor.vitals.removed
            || self.tasks.owner() != Some((self.owner, true))
            || Self::playback(&self.entity)? != self.playback
        {
            bail!("Invalidated guard ownership or playback");
        }
        Ok(())
    }

    pub(super) fn advance(&mut self, commands: &mut BattleCommands) -> Result<GuardStep> {
        if self.finished {
            return Ok(GuardStep {
                finished: true,
                ..Default::default()
            });
        }
        self.validate(commands)?;
        if self.cancelled || (self.started && self.tasks.is_idle()) {
            let actor = commands.battle().actor(self.source).unwrap();
            let controller = RoleController::get_role_controller(self.entity.clone()).unwrap();
            play_reaction_idle(
                commands.battle(),
                self.source,
                controller.inner::<RoleController>(),
            )?;
            let footstep_volume =
                (actor.vitals.current.hp > 0 && actor.vitals.defending).then_some(0.25);
            commands
                .complete_defend_presentation(self.id, self.source)
                .map_err(|error| anyhow::anyhow!("Cannot retire guard presentation: {error:?}"))?;
            self.tasks
                .release(self.owner)
                .map_err(|error| anyhow::anyhow!("Cannot release guard actor: {error:?}"))?;
            self.finished = true;
            return Ok(GuardStep {
                finished: true,
                cancelled: self.cancelled,
                footstep_volume,
                ..Default::default()
            });
        }
        if !self.started && self.tasks.is_idle() {
            self.tasks
                .push(self.owner, ActorTaskMode::Append, Phase::Guard(None))
                .map_err(|error| anyhow::anyhow!("Cannot queue guard pose: {error:?}"))?;
            self.started = true;
        }
        let mut report = GuardStep::default();
        let event = self
            .tasks
            .dispatch_event(|phase, initialized| -> Result<_> {
                let finished = match phase {
                    Phase::Guard(pose) => {
                        if !*initialized {
                            *pose = None;
                            let controller =
                                RoleController::get_role_controller(self.entity.clone()).unwrap();
                            let role = controller.inner::<RoleController>();
                            let clip = commands.battle().action_clips().start_defence;
                            let animation = if missing_peach_beast_guard(
                                commands.battle(),
                                self.source,
                                role,
                                clip,
                            ) {
                                pause_missing_guard(role);
                                None
                            } else {
                                Some(ActorAnimation::start(controller, clip).map_err(|error| {
                                    anyhow::anyhow!("Cannot start guard animation: {error:?}")
                                })?)
                            };
                            apply_heading(
                                &mut self.entity.transform().borrow_mut(),
                                rest_yaw(self.source),
                            );
                            *pose = Some(GuardPose { animation });
                            *initialized = true;
                            report.started = true;
                            report.footstep_volume = Some(0.01);
                            false
                        } else {
                            let finished =
                                if !commands.battle().actor(self.source).unwrap().vitals.enabled {
                                    true
                                } else if let Some(animation) =
                                    &mut pose.as_mut().context("Missing guard pose")?.animation
                                {
                                    animation
                                        .poll()
                                        .map_err(|error| {
                                            anyhow::anyhow!(
                                                "Invalidated guard animation: {error:?}"
                                            )
                                        })?
                                        .finished
                                } else {
                                    true
                                };
                            if finished {
                                commands
                                    .activate_defend_callback(self.id, self.source)
                                    .map_err(|error| {
                                        anyhow::anyhow!("Cannot activate guard callback: {error:?}")
                                    })?;
                                report.activated = true;
                                report.footstep_volume = Some(0.01);
                            }
                            finished
                        }
                    }
                    Phase::Reaction(reaction) => {
                        if !*initialized {
                            *reaction = Some(HitReaction::start(
                                commands.battle(),
                                self.source,
                                self.entity.clone(),
                            )?);
                            *initialized = true;
                        }
                        let step = reaction
                            .as_mut()
                            .context("Missing guard reaction")?
                            .advance_task(commands.battle(), true)?;
                        let finished = step.over || step.finished;
                        report.reaction = Some(step);
                        finished
                    }
                    _ => bail!("Unexpected guard actor task"),
                };
                Ok(ActorTaskCallback {
                    finished,
                    ..Default::default()
                })
            })?;
        if event
            .abandoned
            .iter()
            .any(|phase| !matches!(phase, Phase::Reaction(_)))
        {
            bail!("Unexpected abandoned guard task");
        }
        if event.dispatched.is_some() {
            self.playback = Self::playback(&self.entity)?;
        }
        Ok(report)
    }

    pub(super) fn receive_hit(
        &mut self,
        commands: &BattleCommands,
        hit: &AttackReport,
    ) -> Result<()> {
        if hit.recipient != Some(self.source) {
            bail!("Mismatched guard hit recipient");
        }
        self.receive_damage(commands)
    }

    pub(super) fn receive_damage(&mut self, commands: &BattleCommands) -> Result<()> {
        self.validate(commands)?;
        HitReaction::preflight(commands.battle(), self.source, &self.entity)?;
        self.tasks
            .inject(ActorTaskMode::Interrupt, Phase::Reaction(None))
            .map_err(|error| anyhow::anyhow!("Cannot interrupt guard pose: {error:?}"))?;
        Ok(())
    }

    pub(super) fn actor_idle(&self) -> bool {
        self.tasks.is_idle()
    }

    pub(super) fn take_tasks(&mut self) -> ActorTaskQueue<Phase> {
        std::mem::take(&mut self.tasks)
    }
}
