use anyhow::{Context, Result, bail};
use crosscom::ComRc;
use radiance::{comdef::IEntity, components::mesh::AnimatedMeshComponent, math::Vec3};

use crate::openpal3::scene::RoleController;

use super::{
    actor_animation::ActorAnimation,
    actor_tasks::{ActorTaskCallback, ActorTaskMode, ActorTaskQueue},
    battle::{AttackReport, BattleState, PhysicalActor},
    commands::{ActionId, AttackMarkers, BattleCommands, CommandError},
    movement::{ActorTravel, TravelStep},
    reaction_presentation::{HitReaction, ReactionStep, idle_clip},
};

pub(super) enum Phase {
    Queued,
    Approach(ActorTravel),
    StartAttack,
    Attack(ActorAnimation),
    StartReturn,
    Return(ActorTravel),
    RestoreRest(ActorTravel),
    Reaction(Option<HitReaction>),
    Guard(Option<super::guard_presentation::GuardPose>),
    Casting(super::casting::CastingAnimation),
    SourceDeath,
    Done,
    Cancelled,
}

// Native 0x4fefb0 checks ownership, allocated actor tasks, then cancellation/HP.
fn return_callback_finished(owner_matches: bool, idle: bool, cancelled: bool, hp: i32) -> bool {
    !owner_matches || idle || (cancelled && hp == 0)
}

#[derive(Default)]
pub struct MeleeStep {
    pub hits: Vec<AttackReport>,
    pub travel: Option<TravelStep>,
    pub footstep_volume: Option<f32>,
    pub stop_sound: Option<&'static str>,
    pub queued_reaction: Option<usize>,
    pub released_reaction: Option<usize>,
    pub reaction: Option<(usize, ReactionStep)>,
    pub finished: bool,
    pub cancelled: bool,
    pub failure: Option<String>,
}

impl MeleeStep {
    pub fn play_motion_audio(
        &self,
        state: &mut crate::openpal3::states::global_state::GlobalState,
    ) -> std::io::Result<()> {
        if let Some(travel) = self.travel {
            travel.play_audio(state)?;
        }
        if let Some(name) = self.stop_sound {
            state.stop_combat_sound(name);
        }
        Ok(())
    }
}

pub struct MeleePresentation {
    id: ActionId,
    source: usize,
    target: usize,
    entity: ComRc<IEntity>,
    enemy_role: Option<u32>,
    attack_clip: &'static str,
    rest: Vec3,
    rest_yaw: f32,
    playback_id: u64,
    mesh_playback_id: u64,
    // Central transitions are separate from actor-owned playback and cancellation.
    phase: Phase,
    tasks: ActorTaskQueue<Phase>,
}

impl MeleePresentation {
    /// Only the post-attack ordinary party return is verified for ending overlap.
    /// No remaining attack marker may mutate an already-staged settlement.
    pub(super) fn victory_return_slot(&self, commands: &BattleCommands) -> Option<usize> {
        if self.source >= 5
            || !matches!(
                self.active_phase(),
                Phase::StartReturn | Phase::Return(_) | Phase::RestoreRest(_)
            )
            || self
                .tasks
                .tasks()
                .iter()
                .any(|task| matches!(task.payload, Phase::Reaction(_)))
        {
            return None;
        }
        let actor = commands.battle().actor(self.source)?;
        let owner_matches = self.tasks.owner() == Some((self.id.task_owner(), true))
            && commands.melee_presentation_slots(self.id) == Ok((self.source, self.target))
            && self.playback_valid();
        (actor.vitals.enabled
            && actor.vitals.current.hp > 0
            && !actor.vitals.removed
            && !return_callback_finished(owner_matches, false, true, actor.vitals.current.hp))
        .then_some(self.source)
    }

    fn clips(
        source: usize,
        actor: &PhysicalActor,
    ) -> Result<(&'static str, &'static str, &'static str)> {
        Ok(match source {
            0 | 1 => ("z01", "z03", "z04"),
            4 => (
                if actor.weapon_subtype == 2 {
                    "z02"
                } else {
                    "z01"
                },
                "z03",
                "z04",
            ),
            5..=10
                if actor.role_id.is_some() && !matches!(actor.role_id, Some(720 | 738 | 739)) =>
            {
                ("g", "z3", "z1")
            }
            _ => bail!("Unsupported melee presentation actor {source}"),
        })
    }

    pub(super) fn preflight_actor(
        battle: &BattleState,
        source: usize,
        entity: &ComRc<IEntity>,
    ) -> Result<()> {
        let actor = battle.actor(source).context("Missing melee actor")?;
        let clips = Self::clips(source, actor)?;
        let controller = RoleController::get_role_controller(entity.clone())
            .context("Missing melee role controller")?;
        let role = controller.inner::<RoleController>();
        if !role.is_active() || role.auto_play_idle() {
            bail!("Melee requires a battle-owned active role");
        }
        for clip in [clips.0, clips.1, clips.2, idle_clip(source, actor)] {
            if !role.prepare_anim(clip) {
                bail!("Missing melee animation {clip}");
            }
        }
        Ok(())
    }

    /// Contact coordinates and rest yaw come from native entry/geometry setup.
    /// Preflight all clips without changing the current actor animation.
    pub fn start(
        commands: &mut BattleCommands,
        id: ActionId,
        entity: ComRc<IEntity>,
        contact: Vec3,
        rest: Vec3,
        rest_yaw: f32,
    ) -> Result<Self> {
        Self::start_with_tasks(
            commands,
            id,
            entity,
            contact,
            rest,
            rest_yaw,
            ActorTaskQueue::default(),
        )
    }

    pub(super) fn start_with_tasks(
        commands: &mut BattleCommands,
        id: ActionId,
        entity: ComRc<IEntity>,
        contact: Vec3,
        rest: Vec3,
        rest_yaw: f32,
        tasks: ActorTaskQueue<Phase>,
    ) -> Result<Self> {
        let (source, target) = commands
            .melee_presentation_slots(id)
            .map_err(|error| anyhow::anyhow!("Invalid melee command: {error:?}"))?;
        let result = Self::prepare(
            commands, id, entity, source, target, contact, rest, rest_yaw, tasks,
        );
        if result.is_err() {
            let _ = commands.cancel(id);
        }
        result
    }

    fn prepare(
        commands: &BattleCommands,
        id: ActionId,
        entity: ComRc<IEntity>,
        source: usize,
        target: usize,
        contact: Vec3,
        rest: Vec3,
        rest_yaw: f32,
        mut tasks: ActorTaskQueue<Phase>,
    ) -> Result<Self> {
        if !rest_yaw.is_finite() {
            bail!("Invalid melee rest yaw");
        }
        let actor = commands.battle().actor(source).unwrap();
        let (attack_clip, _, _) = Self::clips(source, actor)?;
        Self::preflight_actor(commands.battle(), source, &entity)?;
        if commands
            .battle()
            .actor(target)
            .is_some_and(|actor| actor.reflect || actor.counter)
        {
            HitReaction::preflight(commands.battle(), source, &entity)?;
        }
        let controller = RoleController::get_role_controller(entity.clone())
            .ok_or_else(|| anyhow::anyhow!("Missing melee role controller"))?;
        let role = controller.inner::<RoleController>();
        let approach = ActorTravel::new(entity.clone(), source, actor.role_id, contact)?;
        // Validate the return destination before the first movement/hit.
        ActorTravel::new(entity.clone(), source, actor.role_id, rest)?;
        if !tasks.acquire_group(id.task_owner()) {
            bail!("Melee actor queue is already protected");
        }
        let phase = if tasks.is_idle() {
            tasks
                .push(
                    id.task_owner(),
                    ActorTaskMode::Append,
                    Phase::Approach(approach),
                )
                .map_err(|error| anyhow::anyhow!("Cannot queue melee approach: {error:?}"))?;
            Phase::Queued
        } else {
            Phase::Approach(approach)
        };
        Ok(Self {
            id,
            source,
            target,
            entity,
            enemy_role: actor.role_id,
            attack_clip,
            rest,
            rest_yaw,
            playback_id: role.playback_id(),
            mesh_playback_id: role
                .active_animation()
                .inner::<AnimatedMeshComponent>()
                .playback_id(),
            phase,
            tasks,
        })
    }

    pub fn advance(
        &mut self,
        commands: &mut BattleCommands,
        delta_sec: f64,
        group_valid: bool,
        allocate_theft_notice: impl FnMut() -> bool,
    ) -> Result<MeleeStep> {
        if !delta_sec.is_finite() || delta_sec < 0. {
            bail!("Invalid melee presentation delta");
        }
        if matches!(self.phase, Phase::Done | Phase::Cancelled) {
            return Ok(MeleeStep {
                finished: true,
                cancelled: matches!(self.phase, Phase::Cancelled),
                ..Default::default()
            });
        }
        let slots = commands.melee_presentation_slots(self.id);
        if !group_valid
            || self.tasks.owner() != Some((self.id.task_owner(), true))
            || !self.playback_valid()
            || slots != Ok((self.source, self.target))
        {
            return Ok(self.cancel(commands));
        }
        if matches!(self.phase, Phase::SourceDeath) {
            if commands
                .battle()
                .actor(self.source)
                .is_none_or(|actor| actor.vitals.current.hp != 0 || actor.vitals.removed)
            {
                bail!("Invalidated source-death handoff");
            }
            // 0x5136d0 cancels group11; the next central scan runs attack,
            // return and release before damage group6 admits its unowned reaction.
            let stop_sound = self
                .tasks
                .tasks()
                .iter()
                .any(|task| {
                    matches!(
                        task.payload,
                        Phase::Approach(_) | Phase::Return(_) | Phase::RestoreRest(_)
                    )
                })
                .then(|| match self.source {
                    0 => Some("we011"),
                    1 => Some("we012"),
                    4 => Some("we011b"),
                    _ => None,
                })
                .flatten();
            self.tasks
                .release(self.id.task_owner())
                .map_err(|error| anyhow::anyhow!("Cannot release dying melee actor: {error:?}"))?;
            commands
                .cancel(self.id)
                .map_err(|error| anyhow::anyhow!("Cannot retire dying melee command: {error:?}"))?;
            self.phase = Phase::Done;
            return Ok(MeleeStep {
                finished: true,
                released_reaction: Some(self.source),
                stop_sound,
                ..Default::default()
            });
        }
        if !commands
            .battle()
            .actor(self.source)
            .is_some_and(|actor| actor.vitals.enabled)
        {
            return Ok(self.cancel(commands));
        }
        if commands
            .battle()
            .actor(self.source)
            .unwrap()
            .vitals
            .current
            .hp
            == 0
            && !matches!(self.active_phase(), Phase::Attack(_))
        {
            self.phase = Phase::SourceDeath;
            return Ok(MeleeStep::default());
        }
        let stop_sound = self.travel_sound();
        let mut report = MeleeStep::default();
        let result = self.advance_phase(commands, delta_sec, allocate_theft_notice, &mut report);
        let source_died = commands
            .battle()
            .actor(self.source)
            .is_some_and(|actor| actor.vitals.current.hp == 0);
        let result = if source_died && (result.is_ok() || !report.hits.is_empty()) {
            // Original 0x50e550 still dispatches same-scan attack markers after
            // source death. Preserve their hits before next-scan cancellation.
            self.phase = Phase::SourceDeath;
            report.queued_reaction = Some(self.source);
            Ok(())
        } else {
            result.and_then(|()| {
                for hit in &report.hits {
                    if hit.recipient == Some(self.source) {
                        self.admit_reaction(commands)?;
                        report.queued_reaction = Some(self.source);
                    }
                }
                Ok(())
            })
        };
        if let Err(error) = result {
            // Preserve already-applied hit reports so the host can still
            // schedule their resource/death presentation after cancellation.
            let _ = commands.cancel(self.id);
            let _ = self.tasks.release(self.id.task_owner());
            self.phase = Phase::Cancelled;
            report.finished = true;
            report.cancelled = true;
            report.stop_sound = stop_sound;
            report.failure = Some(error.to_string());
        }
        Ok(report)
    }

    /// Native 0x50b430 invokes one actor task per update. Do not fast-forward
    /// through approach, attack, return and rest inside one frame.
    fn advance_phase(
        &mut self,
        commands: &mut BattleCommands,
        delta_sec: f64,
        mut allocate_theft_notice: impl FnMut() -> bool,
        result: &mut MeleeStep,
    ) -> Result<()> {
        if self.tasks.is_idle() && !matches!(self.phase, Phase::Queued) {
            let phase = std::mem::replace(&mut self.phase, Phase::Queued);
            self.tasks
                .push(self.id.task_owner(), ActorTaskMode::Append, phase)
                .map_err(|error| anyhow::anyhow!("Cannot queue melee phase: {error:?}"))?;
        }
        let pending = std::mem::replace(&mut self.phase, Phase::Queued);
        let mut tasks = std::mem::take(&mut self.tasks);
        let event = tasks.dispatch_event(|task, initialized| {
            self.phase = std::mem::replace(task, Phase::Cancelled);
            let step = (|| {
                if !*initialized {
                    match &mut self.phase {
                        Phase::Approach(travel) | Phase::Return(travel) => {
                            travel.reinitialize()?;
                        }
                        Phase::RestoreRest(travel) => {
                            travel.reinitialize()?;
                            if !travel.advance(0., true)?.finished {
                                bail!("Interrupted rest restoration before arrival");
                            }
                        }
                        Phase::Attack(_) => self.phase = Phase::StartAttack,
                        Phase::Reaction(reaction) => *reaction = None,
                        _ => {}
                    }
                    *initialized = true;
                }
                self.advance_task(commands, delta_sec, &mut allocate_theft_notice, result)?;
                Ok(ActorTaskCallback {
                    finished: matches!(
                        self.phase,
                        Phase::StartAttack
                            | Phase::StartReturn
                            | Phase::RestoreRest(_)
                            | Phase::Done
                    ) || result
                        .reaction
                        .as_ref()
                        .is_some_and(|(_, step)| step.finished),
                    promote_front: !result.hits.is_empty(),
                    ..Default::default()
                })
            })();
            *task = std::mem::replace(&mut self.phase, Phase::Queued);
            step
        });
        self.tasks = tasks;
        self.phase = pending;
        let event = event?;
        if event.dispatched.is_some() {
            self.capture_playback();
        }
        if let Some(next) = event.completed {
            if !matches!(next, Phase::Reaction(_)) {
                self.phase = next;
            }
        }
        if event
            .abandoned
            .iter()
            .any(|phase| matches!(phase, Phase::Attack(_)))
        {
            self.phase = Phase::StartReturn;
        }
        if matches!(self.phase, Phase::Done) {
            self.tasks
                .release(self.id.task_owner())
                .map_err(|error| anyhow::anyhow!("Cannot release melee tasks: {error:?}"))?;
        }
        Ok(())
    }

    fn advance_task(
        &mut self,
        commands: &mut BattleCommands,
        delta_sec: f64,
        mut allocate_theft_notice: impl FnMut() -> bool,
        result: &mut MeleeStep,
    ) -> Result<()> {
        let phase = std::mem::replace(&mut self.phase, Phase::Cancelled);
        match phase {
            Phase::Approach(mut travel) => {
                let enabled = commands.battle().actor(self.source).unwrap().vitals.enabled;
                let step = travel.advance(delta_sec, enabled)?;
                if !enabled {
                    bail!("Disabled melee approach source");
                }
                if step.start_animation {
                    self.capture_playback();
                }
                self.phase = if step.finished {
                    Phase::StartAttack
                } else {
                    Phase::Approach(travel)
                };
                result.travel = Some(step);
            }
            Phase::StartAttack => {
                let controller = RoleController::get_role_controller(self.entity.clone()).unwrap();
                let animation = ActorAnimation::start(controller, self.attack_clip)
                    .map_err(|error| anyhow::anyhow!("Cannot start melee animation: {error:?}"))?;
                result.footstep_volume = (self.source < 5).then_some(0.25);
                self.capture_playback();
                self.phase = Phase::Attack(animation);
            }
            Phase::Attack(mut animation) => {
                let step = animation
                    .poll()
                    .map_err(|error| anyhow::anyhow!("Invalidated melee animation: {error:?}"))?;
                for event in step.events {
                    if let Some(marker) = AttackMarkers::event_id(&event.name) {
                        result.hits.extend(
                            commands
                                .hit_frame_with_theft_notice(
                                    self.id,
                                    marker,
                                    &mut allocate_theft_notice,
                                )
                                .map_err(|error| {
                                    anyhow::anyhow!("Melee hit callback failed: {error:?}")
                                })?,
                        );
                    }
                }
                self.phase = if step.finished {
                    Phase::StartReturn
                } else {
                    Phase::Attack(animation)
                };
            }
            Phase::StartReturn => {
                let mut travel =
                    ActorTravel::new(self.entity.clone(), self.source, self.enemy_role, self.rest)?;
                let step = travel.advance(delta_sec, true)?;
                if step.start_animation {
                    self.capture_playback();
                }
                self.phase = if step.finished {
                    Phase::RestoreRest(travel)
                } else {
                    Phase::Return(travel)
                };
                result.travel = Some(step);
            }
            Phase::Return(mut travel) => {
                let enabled = commands.battle().actor(self.source).unwrap().vitals.enabled;
                let step = travel.advance(delta_sec, enabled)?;
                if !enabled {
                    bail!("Disabled melee return source");
                }
                self.phase = if step.finished {
                    Phase::RestoreRest(travel)
                } else {
                    Phase::Return(travel)
                };
                result.travel = Some(step);
            }
            Phase::RestoreRest(mut travel) => {
                travel.restore_rest_pose(
                    self.rest_yaw,
                    idle_clip(self.source, commands.battle().actor(self.source).unwrap()),
                )?;
                self.capture_playback();
                commands
                    .complete(self.id)
                    .map_err(|error| anyhow::anyhow!("Cannot finish melee command: {error:?}"))?;
                self.phase = Phase::Done;
                result.finished = true;
            }
            Phase::Reaction(mut reaction) => {
                let current = match &mut reaction {
                    Some(current) => current,
                    None => reaction.insert(HitReaction::start(
                        commands.battle(),
                        self.source,
                        self.entity.clone(),
                    )?),
                };
                result.reaction =
                    Some((self.source, current.advance_task(commands.battle(), true)?));
                self.phase = Phase::Reaction(reaction);
            }
            Phase::Queued
            | Phase::SourceDeath
            | Phase::Done
            | Phase::Cancelled
            | Phase::Guard(_)
            | Phase::Casting(_) => unreachable!(),
        }
        Ok(())
    }

    fn admit_reaction(&mut self, commands: &BattleCommands) -> Result<()> {
        if !commands.battle().actor(self.source).is_some_and(|actor| {
            actor.vitals.enabled && actor.vitals.current.hp > 0 && !actor.vitals.removed
        }) {
            bail!("Invalidated living source reaction");
        }
        HitReaction::preflight(commands.battle(), self.source, &self.entity)?;
        self.tasks
            .inject(ActorTaskMode::Interrupt, Phase::Reaction(None))
            .map_err(|error| anyhow::anyhow!("Cannot queue source reaction: {error:?}"))?;
        Ok(())
    }

    pub(super) fn receive_hit(
        &mut self,
        commands: &BattleCommands,
        hit: &AttackReport,
    ) -> Result<()> {
        if hit.recipient != Some(self.source) {
            bail!("Mismatched melee hit recipient");
        }
        self.receive_damage(commands)
    }

    pub(super) fn receive_damage(&mut self, commands: &BattleCommands) -> Result<()> {
        if self.tasks.owner() != Some((self.id.task_owner(), true))
            || commands.melee_presentation_slots(self.id) != Ok((self.source, self.target))
            || !self.playback_valid()
        {
            bail!("Invalidated incoming melee reaction");
        }
        let actor = commands.battle().actor(self.source).unwrap();
        if actor.vitals.removed {
            bail!("Removed incoming melee reaction actor");
        }
        if actor.vitals.current.hp == 0 {
            self.phase = Phase::SourceDeath;
            return Ok(());
        }
        self.admit_reaction(commands)
    }

    fn active_phase(&self) -> &Phase {
        if matches!(self.phase, Phase::Queued) {
            self.tasks
                .tasks()
                .first()
                .map(|task| &task.payload)
                .unwrap_or(&self.phase)
        } else {
            &self.phase
        }
    }

    fn travel_sound(&self) -> Option<&'static str> {
        if matches!(
            self.active_phase(),
            Phase::Approach(_) | Phase::Return(_) | Phase::RestoreRest(_),
        ) {
            match self.source {
                0 => Some("we011"),
                1 => Some("we012"),
                4 => Some("we011b"),
                _ => None,
            }
        } else {
            None
        }
    }

    fn capture_playback(&mut self) {
        let controller = RoleController::get_role_controller(self.entity.clone()).unwrap();
        let role = controller.inner::<RoleController>();
        self.playback_id = role.playback_id();
        self.mesh_playback_id = role
            .active_animation()
            .inner::<AnimatedMeshComponent>()
            .playback_id();
    }

    fn playback_valid(&self) -> bool {
        RoleController::get_role_controller(self.entity.clone()).is_some_and(|controller| {
            let role = controller.inner::<RoleController>();
            role.is_active()
                && role.playback_id() == self.playback_id
                && role
                    .active_animation()
                    .inner::<AnimatedMeshComponent>()
                    .playback_id()
                    == self.mesh_playback_id
        })
    }

    pub(super) fn take_tasks(&mut self) -> ActorTaskQueue<Phase> {
        std::mem::take(&mut self.tasks)
    }

    pub(super) fn actor_idle(&self) -> bool {
        self.tasks.is_idle()
    }

    pub(super) fn pending_approach(&self) -> Option<(usize, usize)> {
        (self.tasks.is_idle() && matches!(self.phase, Phase::Approach(_)))
            .then_some((self.source, self.target))
    }

    pub(super) fn refresh_approach(&mut self, contact: Vec3) -> Result<()> {
        self.phase = Phase::Approach(ActorTravel::new(
            self.entity.clone(),
            self.source,
            self.enemy_role,
            contact,
        )?);
        Ok(())
    }

    pub fn cancel(&mut self, commands: &mut BattleCommands) -> MeleeStep {
        if matches!(self.phase, Phase::Done) {
            return MeleeStep {
                finished: true,
                ..Default::default()
            };
        }
        let stop_sound = self.travel_sound();
        if !matches!(self.phase, Phase::Done | Phase::Cancelled) {
            match commands.cancel(self.id) {
                Ok(()) | Err(CommandError::UnknownAction) => {}
                Err(error) => log::warn!("Cannot cancel melee presentation: {error:?}"),
            }
            self.phase = Phase::Cancelled;
            let _ = self.tasks.release(self.id.task_owner());
        }
        MeleeStep {
            finished: true,
            cancelled: true,
            stop_sound,
            ..Default::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires PAL3_MELEE_CANCEL_ORACLE from the original executable"]
    fn return_cancellation_gates_match_original_callbacks() {
        let oracle: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_MELEE_CANCEL_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        for gate in oracle["gates"].as_array().unwrap() {
            assert_eq!(
                return_callback_finished(
                    gate["owner_matches"].as_bool().unwrap(),
                    gate["idle_after"].as_bool().unwrap(),
                    gate["cancelled"].as_bool().unwrap(),
                    gate["hp"].as_i64().unwrap() as i32,
                ),
                gate["finished"].as_bool().unwrap(),
                "{gate}",
            );
        }
    }
}
