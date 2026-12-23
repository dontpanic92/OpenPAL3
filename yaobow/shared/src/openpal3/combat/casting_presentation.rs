use anyhow::{Context, Result, bail};
use crosscom::ComRc;
use fileformats::pal3::effect_link::{EffectLinks, EffectStage};
use radiance::{
    comdef::{IEntity, IEntityExt},
    components::mesh::AnimatedMeshComponent,
};

use crate::openpal3::{
    loaders::stats::StatsData,
    scene::{RoleAnimationRepeatMode, RoleController},
};

use super::{
    actor_tasks::{ActorTaskCallback, ActorTaskMode, ActorTaskQueue},
    arena::rest_yaw,
    casting::{CastingAnimation, SpellAnimationSignals, SpellPresentationPlan},
    commands::{ActionId, BattleCommands, CastingReport},
    ending_group::EndingGroup,
    group_scheduler::GroupRoot,
    melee_presentation::Phase,
    movement::apply_heading,
    reaction_presentation::{HitReaction, ReactionStep, idle_clip_with, peach_beast_model},
    resources::ResourceNotice,
    spell_name::{SpellName, SpellNameStep},
    timeline::ACTOR_SLOTS,
};

#[derive(Default)]
pub struct CastingStep {
    pub spell_id: u32,
    pub animation_started: bool,
    pub visuals: Vec<EffectStage>,
    pub callback: Option<CastingReport>,
    pub reaction: Option<ReactionStep>,
    pub finished: bool,
    pub(super) name: SpellNameStep,
}

/// Trial-only group14 driver. Native actor ownership, callback ordering and
/// clocks are retained; tint/VFX/audio are not rendered.
pub(super) struct CastingPresentation {
    id: ActionId,
    owner: u64,
    source: usize,
    spell_id: u32,
    target: Option<usize>,
    role_id: Option<u32>,
    entity: ComRc<IEntity>,
    playback: (u64, u64),
    tasks: ActorTaskQueue<Phase>,
    group: EndingGroup,
    plan: SpellPresentationPlan,
    acquired: bool,
    released: bool,
    reset: [bool; 2],
    death_reaction: bool,
    name: SpellName,
}

impl CastingPresentation {
    #[cfg(test)]
    pub(super) fn new(
        commands: &mut BattleCommands,
        id: ActionId,
        entity: ComRc<IEntity>,
        tasks: ActorTaskQueue<Phase>,
        now: f32,
        links: &EffectLinks,
        data: &StatsData,
    ) -> Result<Self> {
        Self::new_with_owner(
            commands,
            id,
            id.task_owner(),
            entity,
            tasks,
            now,
            links,
            data,
        )
    }

    pub(super) fn new_with_owner(
        commands: &mut BattleCommands,
        id: ActionId,
        owner: u64,
        entity: ComRc<IEntity>,
        tasks: ActorTaskQueue<Phase>,
        now: f32,
        links: &EffectLinks,
        data: &StatsData,
    ) -> Result<Self> {
        let (source, spell_id) = commands
            .spell_action(id)
            .map_err(|error| anyhow::anyhow!("Missing casting command: {error:?}"))?;
        let target = commands
            .spell_single_target(id)
            .map_err(|error| anyhow::anyhow!("Missing casting target: {error:?}"))?;
        let playback = Self::playback(&entity)?;
        // Original 0x514ae0: acquire, name, tint, idle, timed spell, idle, release.
        // Zero delays overlap, but activate strictly after predecessor activation.
        let group = EndingGroup::new(now, &[-1., -1., 0., 0., -1., -1., -1.])?;
        let plan = commands
            .start_authored_spell_presentation(id, links, data)
            .map_err(|error| anyhow::anyhow!("Cannot start authored casting: {error:?}"))?;
        Ok(Self {
            id,
            owner,
            source,
            spell_id,
            target,
            role_id: commands.battle().actor(source).unwrap().role_id,
            entity,
            playback,
            tasks,
            group,
            plan,
            acquired: false,
            released: false,
            reset: [false; 2],
            death_reaction: false,
            name: SpellName::default(),
        })
    }

    fn playback(entity: &ComRc<IEntity>) -> Result<(u64, u64)> {
        let controller = RoleController::get_role_controller(entity.clone())
            .context("Missing casting controller")?;
        let role = controller.inner::<RoleController>();
        if !role.is_active() || role.auto_play_idle() {
            bail!("Invalidated casting role");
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
            .context("Missing caster")?;
        if actor.role_id != self.role_id
            || actor.vitals.removed
            || commands.spell_action(self.id) != Ok((self.source, self.spell_id))
            || Self::playback(&self.entity)? != self.playback
            || (self.acquired
                && self.tasks.owner() != (!self.released).then_some((self.owner, true)))
        {
            bail!("Invalidated casting ownership or playback");
        }
        Ok(())
    }

    #[cfg(test)]
    pub(super) fn advance(
        &mut self,
        commands: &mut BattleCommands,
        now: f32,
        at_rest: [bool; ACTOR_SLOTS],
        data: &StatsData,
        names_suppressed: bool,
    ) -> Result<CastingStep> {
        self.advance_with_notices(
            commands,
            now,
            at_rest,
            data,
            names_suppressed,
            [false; ACTOR_SLOTS],
            |_, _, _| false,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn advance_with_notices(
        &mut self,
        commands: &mut BattleCommands,
        now: f32,
        at_rest: [bool; ACTOR_SLOTS],
        data: &StatsData,
        names_suppressed: bool,
        visible: [bool; ACTOR_SLOTS],
        mut publish: impl FnMut(&mut dyn GroupRoot, usize, ResourceNotice) -> bool,
    ) -> Result<CastingStep> {
        self.validate(commands)?;
        let mut report = CastingStep {
            spell_id: self.spell_id,
            ..Default::default()
        };
        let source = self.source;
        let id = self.id;
        let owner = self.owner;
        let entity = &self.entity;
        let tasks = &mut self.tasks;
        let acquired = &mut self.acquired;
        let released = &mut self.released;
        let reset = &mut self.reset;
        let name = &mut self.name;
        let plan = self.plan;
        // Native 0x5136d0 -> 0x4fcd50 cancels groups belonging to a dead source.
        let cancelled = commands.battle().actor(source).unwrap().vitals.current.hp <= 0;
        self.group.advance_to(
            now,
            cancelled,
            true,
            |index, start, cancelled| match index {
                0 => {
                    *acquired = tasks.acquire_group(owner);
                    Ok(*acquired)
                }
                1 => {
                    report.name = name.advance(now, start, 1., cancelled, names_suppressed);
                    Ok(report.name.finished)
                }
                2 => Ok(cancelled || f64::from(now) - f64::from(start) >= 2.),
                3 | 5 => {
                    let initialized = &mut reset[usize::from(index == 5)];
                    if !*initialized && tasks.is_idle() {
                        let controller =
                            RoleController::get_role_controller(entity.clone()).unwrap();
                        let actor = commands.battle().actor(source).unwrap();
                        if !controller.inner::<RoleController>().try_play_anim(
                            idle_clip_with(commands.battle().action_clips(), source, actor),
                            RoleAnimationRepeatMode::Loop,
                        ) {
                            bail!("Cannot restore casting idle");
                        }
                        if index == 3 {
                            apply_heading(&mut entity.transform().borrow_mut(), rest_yaw(source));
                        }
                        *initialized = true;
                    }
                    Ok(cancelled || tasks.is_idle())
                }
                4 => {
                    let callback = commands
                        .advance_spell_presentation_with_notices(
                            id,
                            now - start,
                            SpellAnimationSignals {
                                group_valid: tasks.owner() == Some((owner, true)),
                                actor_idle: tasks.is_idle(),
                                aborted: cancelled,
                            },
                            at_rest,
                            data,
                            visible,
                            &mut publish,
                        )
                        .map_err(|error| {
                            anyhow::anyhow!("Cannot advance casting callback: {error:?}")
                        })?;
                    if callback.presentation.start_animation {
                        let controller =
                            RoleController::get_role_controller(entity.clone()).unwrap();
                        let animation = CastingAnimation::new_for_source(
                            controller,
                            plan.animation,
                            source >= 5,
                        )
                        .map_err(|error| anyhow::anyhow!("Cannot queue casting pose: {error:?}"))?;
                        tasks
                            .push(owner, ActorTaskMode::Append, Phase::Casting(animation))
                            .map_err(|error| {
                                anyhow::anyhow!("Cannot queue casting actor task: {error:?}")
                            })?;
                    }
                    for (requested, stage) in [
                        (callback.presentation.first_visual, plan.stages[0]),
                        (callback.presentation.second_visual, plan.stages[1]),
                    ] {
                        if let Some(stage) = requested.then_some(stage).flatten() {
                            report.visuals.push(stage);
                        }
                    }
                    let done = callback.presentation.ended;
                    report.callback = Some(callback);
                    Ok(done)
                }
                6 => {
                    tasks.release(owner).map_err(|error| {
                        anyhow::anyhow!("Cannot release casting actor: {error:?}")
                    })?;
                    *released = true;
                    Ok(true)
                }
                _ => unreachable!(),
            },
        )?;
        if self.released && self.death_reaction {
            self.tasks
                .inject(ActorTaskMode::Interrupt, Phase::Reaction(None))
                .map_err(|error| anyhow::anyhow!("Cannot queue caster death: {error:?}"))?;
            self.death_reaction = false;
        }
        self.tasks
            .dispatch_event(|phase, initialized| -> Result<_> {
                match phase {
                    Phase::Casting(animation) => {
                        let step = animation
                            .advance(
                                initialized,
                                commands.battle().actor(source).unwrap().vitals.enabled,
                            )
                            .map_err(|error| {
                                anyhow::anyhow!("Invalidated casting pose: {error:?}")
                            })?;
                        report.animation_started |= step.started;
                        Ok(step.callback)
                    }
                    Phase::Reaction(reaction) => {
                        if !*initialized {
                            *reaction = Some(HitReaction::start(
                                commands.battle(),
                                source,
                                entity.clone(),
                            )?);
                            *initialized = true;
                        }
                        let step = reaction
                            .as_mut()
                            .context("Missing casting reaction")?
                            .advance_task(commands.battle(), true)?;
                        let finished = step.over || step.finished;
                        report.reaction = Some(step);
                        Ok(ActorTaskCallback {
                            finished,
                            ..Default::default()
                        })
                    }
                    _ => bail!("Unexpected casting actor task"),
                }
            })?;
        self.playback = Self::playback(&self.entity)?;
        report.finished = !self.group.active();
        if report.finished {
            commands
                .finish_spell_group(self.id)
                .map_err(|error| anyhow::anyhow!("Cannot publish casting completion: {error:?}"))?;
        }
        Ok(report)
    }

    pub(super) fn receive_damage(&mut self, commands: &BattleCommands) -> Result<()> {
        self.validate(commands)?;
        if self.awaiting_peach_beast_death_swap(commands) {
            return Ok(());
        }
        HitReaction::preflight(commands.battle(), self.source, &self.entity)?;
        if commands
            .battle()
            .actor(self.source)
            .unwrap()
            .vitals
            .current
            .hp
            <= 0
            && !self.released
        {
            self.death_reaction = true;
        } else {
            self.tasks
                .inject(ActorTaskMode::Interrupt, Phase::Reaction(None))
                .map_err(|error| anyhow::anyhow!("Cannot interrupt casting pose: {error:?}"))?;
        }
        Ok(())
    }

    pub(super) fn awaiting_peach_beast_death_swap(&self, commands: &BattleCommands) -> bool {
        let battle = commands.battle();
        battle
            .actor(self.source)
            .is_some_and(|actor| actor.vitals.current.hp <= 0)
            && RoleController::get_role_controller(self.entity.clone()).is_some_and(|controller| {
                peach_beast_model(battle, self.source, controller.inner::<RoleController>())
            })
    }

    pub(super) fn rebind_for_death(
        &mut self,
        commands: &BattleCommands,
        entity: ComRc<IEntity>,
    ) -> Result<()> {
        if self.acquired && !self.released {
            self.tasks.clear(self.owner).map_err(|error| {
                anyhow::anyhow!(
                    "Cannot clear transforming caster's previous model tasks: {error:?}"
                )
            })?;
        } else {
            self.tasks = ActorTaskQueue::default();
        }
        self.playback = Self::playback(&entity)?;
        self.entity = entity;
        self.receive_damage(commands)
    }

    pub(super) fn actor_idle(&self) -> bool {
        self.tasks.is_idle()
    }

    pub(super) fn target(&self) -> Option<usize> {
        self.target
    }

    pub(super) fn take_tasks(&mut self) -> ActorTaskQueue<Phase> {
        std::mem::take(&mut self.tasks)
    }
}
