use anyhow::{Context, Result, bail};
use crosscom::ComRc;
use radiance::{
    comdef::{IEntity, IEntityExt, IScene, ISceneExt},
    components::mesh::AnimatedMeshComponent,
};

use crate::openpal3::{
    asset_manager::AssetManager,
    scene::{RoleAnimationRepeatMode, RoleController},
};

use super::{
    actor_animation::ActorAnimation,
    arena::{BattleArena, rest_yaw_for_opening},
    battle::BattleState,
    camera::{Ending, EndingCamera},
    ending_exp::ExpRowsStep,
    ending_gains::GainLabels,
    ending_group::{
        DefeatPresentation, DefeatStep, EndingEvent, EndingGroup, VictoryEvent, VictoryGroupStep,
        VictoryPresentation,
    },
    ending_music::EndingMusicState,
    ending_rewards::RewardLabels,
    ending_ui::EndingUiInput,
    lifecycle::TerminalSignals,
    movement::apply_heading,
    reaction_presentation::idle_clip_with,
    settlement::SettlementReport,
};

enum Phase {
    Victory(ActorAnimation),
    RestoreIdle,
    Done,
}

#[derive(Default)]
pub struct VictoryStep {
    pub over: bool,
    pub finished: bool,
}

/// Survivor part of native group24 (0x501cf0 / actor task0x50fa20).
/// The caller must own the actor's group and wait for its previous tasks.
/// This does not implement aggregate group23 or publish/settle an outcome.
pub struct VictoryPose {
    slot: usize,
    role_id: Option<u32>,
    entity: ComRc<IEntity>,
    playback_id: u64,
    mesh_playback_id: u64,
    phase: Phase,
}

impl VictoryPose {
    pub fn preflight(battle: &BattleState, slot: usize, entity: &ComRc<IEntity>) -> Result<()> {
        Self::preflight_idle(battle, slot, entity, false)
    }

    fn preflight_idle(
        battle: &BattleState,
        slot: usize,
        entity: &ComRc<IEntity>,
        held_guard: bool,
    ) -> Result<()> {
        Self::preflight_resources(battle, slot, entity)?;
        let actor = battle.actor(slot).unwrap();
        let controller = RoleController::get_role_controller(entity.clone()).unwrap();
        let role = controller.inner::<RoleController>();
        let clips = battle.action_clips();
        if role.repeat_mode() != RoleAnimationRepeatMode::Loop
            || role.active_animation_name()
                != if held_guard {
                    clips.defence
                } else {
                    idle_clip_with(clips, slot, actor)
                }
        {
            bail!("Victory pose requires a battle-owned idle survivor");
        }
        Ok(())
    }

    fn preflight_resources(
        battle: &BattleState,
        slot: usize,
        entity: &ComRc<IEntity>,
    ) -> Result<()> {
        let actor = battle.actor(slot).context("Missing victory survivor")?;
        if slot >= 5
            || !actor.vitals.enabled
            || actor.vitals.current.hp <= 0
            || actor.vitals.removed
            || actor.unsupported_turn_effects
        {
            bail!("Unsupported victory survivor");
        }
        let controller = RoleController::get_role_controller(entity.clone())
            .context("Missing victory role controller")?;
        let role = controller.inner::<RoleController>();
        if !role.is_active() || role.auto_play_idle() {
            bail!("Victory pose requires a battle-owned active survivor");
        }
        let clips = battle.action_clips();
        for clip in [clips.win, idle_clip_with(clips, slot, actor)] {
            if !role.prepare_anim(clip) {
                bail!("Missing victory animation {clip}");
            }
        }
        Ok(())
    }

    pub fn start(
        battle: &BattleState,
        slot: usize,
        entity: ComRc<IEntity>,
        rest_yaw: f32,
    ) -> Result<Self> {
        Self::start_with_guard(battle, slot, entity, rest_yaw, false)
    }

    fn start_with_guard(
        battle: &BattleState,
        slot: usize,
        entity: ComRc<IEntity>,
        rest_yaw: f32,
        held_guard: bool,
    ) -> Result<Self> {
        if !rest_yaw.is_finite() {
            bail!("Invalid victory rest yaw");
        }
        Self::preflight_idle(battle, slot, &entity, held_guard)?;
        let actor = battle.actor(slot).unwrap();
        let controller = RoleController::get_role_controller(entity.clone()).unwrap();
        let animation = ActorAnimation::start(controller.clone(), battle.action_clips().win)
            .map_err(|error| anyhow::anyhow!("Cannot start victory pose: {error:?}"))?;
        apply_heading(&mut entity.transform().borrow_mut(), rest_yaw);
        Ok(Self {
            slot,
            role_id: actor.role_id,
            playback_id: controller.inner::<RoleController>().playback_id(),
            mesh_playback_id: controller
                .inner::<RoleController>()
                .active_animation()
                .inner::<AnimatedMeshComponent>()
                .playback_id(),
            entity,
            phase: Phase::Victory(animation),
        })
    }

    pub fn advance(&mut self, battle: &BattleState, group_valid: bool) -> Result<VictoryStep> {
        let actor = battle
            .actor(self.slot)
            .context("Missing victory survivor")?;
        let controller = RoleController::get_role_controller(self.entity.clone())
            .context("Missing victory role controller")?;
        let role = controller.inner::<RoleController>();
        if !group_valid
            || !role.is_active()
            || role.playback_id() != self.playback_id
            || role
                .active_animation()
                .inner::<AnimatedMeshComponent>()
                .playback_id()
                != self.mesh_playback_id
            || actor.role_id != self.role_id
            || !actor.vitals.enabled
            || actor.vitals.current.hp <= 0
            || actor.vitals.removed
            || actor.unsupported_turn_effects
        {
            bail!("Invalidated victory pose");
        }
        match &mut self.phase {
            Phase::Victory(animation) => {
                let step = animation
                    .poll()
                    .map_err(|error| anyhow::anyhow!("Invalidated victory animation: {error:?}"))?;
                if step.finished || step.events.iter().any(|event| event.name == "over") {
                    self.phase = Phase::RestoreIdle;
                    Ok(VictoryStep {
                        over: true,
                        ..Default::default()
                    })
                } else {
                    Ok(VictoryStep::default())
                }
            }
            Phase::RestoreIdle => {
                let clip = idle_clip_with(battle.action_clips(), self.slot, actor);
                if !role.try_play_anim(clip, RoleAnimationRepeatMode::Loop) {
                    bail!("Missing victory idle animation {clip}");
                }
                self.playback_id = role.playback_id();
                self.mesh_playback_id = role
                    .active_animation()
                    .inner::<AnimatedMeshComponent>()
                    .playback_id();
                self.phase = Phase::Done;
                Ok(VictoryStep {
                    finished: true,
                    ..Default::default()
                })
            }
            Phase::Done => Ok(VictoryStep {
                finished: true,
                ..Default::default()
            }),
        }
    }
}

struct SurvivorGroup {
    group: EndingGroup,
    slot: usize,
    entity: ComRc<IEntity>,
    playback_id: u64,
    mesh_playback_id: u64,
    awaiting_return: bool,
    held_guard: bool,
    pose: Option<VictoryPose>,
}

impl SurvivorGroup {
    fn new(
        start: f32,
        battle: &BattleState,
        slot: usize,
        entity: ComRc<IEntity>,
        awaiting_return: bool,
        held_guard: bool,
    ) -> Result<Self> {
        if held_guard
            && (awaiting_return || !battle.actor(slot).is_some_and(|a| a.vitals.defending))
        {
            bail!("Invalid held guard handoff");
        }
        if awaiting_return {
            VictoryPose::preflight_resources(battle, slot, &entity)?;
        } else {
            VictoryPose::preflight_idle(battle, slot, &entity, held_guard)?;
        }
        let controller = RoleController::get_role_controller(entity.clone()).unwrap();
        Ok(Self {
            group: EndingGroup::new(start, &[-1.; 3])?,
            slot,
            playback_id: controller.inner::<RoleController>().playback_id(),
            mesh_playback_id: controller
                .inner::<RoleController>()
                .active_animation()
                .inner::<AnimatedMeshComponent>()
                .playback_id(),
            awaiting_return,
            held_guard,
            entity,
            pose: None,
        })
    }

    fn advance_to(
        &mut self,
        now: f32,
        battle: &BattleState,
        return_pending: bool,
    ) -> Result<Vec<VictoryStep>> {
        let mut steps = Vec::new();
        let slot = self.slot;
        let entity = &self.entity;
        let pose = &mut self.pose;
        let playback_id = &mut self.playback_id;
        let mesh_playback_id = &mut self.mesh_playback_id;
        let awaiting_return = &mut self.awaiting_return;
        let held_guard = self.held_guard;
        self.group.advance_to(now, false, true, |index, _, _| {
            let controller = RoleController::get_role_controller(entity.clone())
                .context("Missing ending survivor controller")?;
            let role = controller.inner::<RoleController>();
            if index == 0 && *awaiting_return {
                // Native group24 acquire waits for the protected action owner.
                // The physical host validates every generation until release.
                if return_pending {
                    return Ok(false);
                }
                *playback_id = role.playback_id();
                *mesh_playback_id = role
                    .active_animation()
                    .inner::<AnimatedMeshComponent>()
                    .playback_id();
                *awaiting_return = false;
            }
            if !role.is_active()
                || role.auto_play_idle()
                || role.playback_id() != *playback_id
                || role
                    .active_animation()
                    .inner::<AnimatedMeshComponent>()
                    .playback_id()
                    != *mesh_playback_id
            {
                bail!("Invalidated ending survivor ownership");
            }
            match index {
                0 => {
                    VictoryPose::preflight_idle(battle, slot, entity, held_guard)?;
                    Ok(true)
                }
                1 => {
                    if pose.is_none() {
                        // Native 0x501da4..0x501e22: Sleep (17) and Hold (14) skip appending
                        // actor task 0x50fa20 ("z20") and complete the pose step immediately.
                        if battle
                            .actor(slot)
                            .is_some_and(|actor| actor.sleep || actor.cannot_evade)
                        {
                            return Ok(true);
                        }
                        *pose = Some(VictoryPose::start_with_guard(
                            battle,
                            slot,
                            entity.clone(),
                            rest_yaw_for_opening(slot, battle.opening()),
                            held_guard,
                        )?);
                        *playback_id = role.playback_id();
                        *mesh_playback_id = role
                            .active_animation()
                            .inner::<AnimatedMeshComponent>()
                            .playback_id();
                        steps.push(VictoryStep::default());
                        return Ok(false);
                    }
                    let step = pose.as_mut().unwrap().advance(battle, true)?;
                    *playback_id = role.playback_id();
                    *mesh_playback_id = role
                        .active_animation()
                        .inner::<AnimatedMeshComponent>()
                        .playback_id();
                    let finished = step.finished;
                    steps.push(step);
                    Ok(finished)
                }
                2 => {
                    // Native release is unconditional. Never let a stale
                    // group reach it after a newer animation has taken over.
                    if let Some(pose) = pose.as_mut() {
                        pose.advance(battle, true)?;
                    }
                    Ok(true)
                }
                _ => unreachable!(),
            }
        })?;
        Ok(steps)
    }
}

enum EndingTasks {
    Victory(VictoryPresentation),
    Defeat(DefeatPresentation),
}

pub enum EndingGroupStep {
    Victory(VictoryGroupStep),
    Defeat(DefeatStep),
}

pub struct EndingHostStep {
    pub group: EndingGroupStep,
    pub survivors: Vec<(usize, VictoryStep)>,
    pub camera_finished: bool,
}

impl EndingHostStep {
    pub fn play_audio(
        &self,
        state: &mut crate::openpal3::states::global_state::GlobalState,
    ) -> std::io::Result<()> {
        match &self.group {
            EndingGroupStep::Victory(group) => {
                for event in &group.events {
                    match event {
                        VictoryEvent::Music(music) => {
                            music.apply(&mut [Some(state.bgm_source()), None, None]);
                        }
                        VictoryEvent::Ui(ui) | VictoryEvent::Reward { step: ui, .. } => {
                            ui.play_audio(state)?;
                        }
                        VictoryEvent::Gain { step, .. } => step.play_audio(state)?,
                    }
                }
            }
            EndingGroupStep::Defeat(group) => {
                for event in &group.events {
                    match event {
                        EndingEvent::Music(music) => {
                            music.apply(&mut [Some(state.bgm_source()), None, None]);
                        }
                        EndingEvent::Ui(ui) => ui.play_audio(state)?,
                    }
                }
            }
        }
        Ok(())
    }
}

/// Concurrent ending owner for a physical arena. Camera/UI leaf
/// clocks are not central task groups and never replace the native result gate.
/// This owner does not tick the scene, commit rewards or resume the story VM.
pub struct BattleEndingHost {
    scene: ComRc<IScene>,
    camera: EndingCamera,
    tasks: EndingTasks,
    survivors: Vec<SurvivorGroup>,
    music: EndingMusicState,
    last_time: f32,
}

impl BattleEndingHost {
    pub(super) fn suppresses_spell_names(&self) -> Option<bool> {
        self.camera.suppresses_spell_names()
    }

    pub fn new_victory(
        assets: &AssetManager,
        arena: &BattleArena,
        battle: &BattleState,
        report: &SettlementReport,
        start: f32,
        music: EndingMusicState,
    ) -> Result<Self> {
        Self::new_victory_with_handoffs(
            assets, arena, battle, report, start, music, [false; 5], [false; 5],
        )
    }

    pub(super) fn new_victory_with_handoffs(
        assets: &AssetManager,
        arena: &BattleArena,
        battle: &BattleState,
        report: &SettlementReport,
        start: f32,
        music: EndingMusicState,
        pending_returns: [bool; 5],
        held_guards: [bool; 5],
    ) -> Result<Self> {
        if (0..5).any(|slot| battle.actor(slot).is_some() != report.result_cards[slot].is_some()) {
            bail!("Victory report does not match the ending roster");
        }
        let camera = EndingCamera::load(assets, Ending::Victory)?;
        let tasks = VictoryPresentation::new(
            start,
            report,
            &GainLabels::load(assets)?,
            &RewardLabels::load(assets)?,
            &assets.stats_data(),
        )?;
        let mut survivors = Vec::new();
        for slot in 0..5 {
            let Some(actor) = battle.actor(slot) else {
                continue;
            };
            if actor.vitals.enabled {
                let entity = arena
                    .actor(slot)
                    .context("Missing ending survivor entity")?;
                survivors.push(SurvivorGroup::new(
                    start,
                    battle,
                    slot,
                    entity,
                    pending_returns[slot],
                    held_guards[slot],
                )?);
            }
        }
        Ok(Self {
            scene: arena.scene.clone(),
            camera,
            tasks: EndingTasks::Victory(tasks),
            survivors,
            music,
            last_time: start,
        })
    }

    pub fn new_defeat(
        assets: &AssetManager,
        arena: &BattleArena,
        start: f32,
        music: EndingMusicState,
    ) -> Result<Self> {
        Ok(Self {
            scene: arena.scene.clone(),
            camera: EndingCamera::load(assets, Ending::Defeat)?,
            tasks: EndingTasks::Defeat(DefeatPresentation::new(start)?),
            survivors: Vec::new(),
            music,
            last_time: start,
        })
    }

    /// Native victory checks group23's ID; defeat checks the central group
    /// count. An unfinished camera, EXP counter or survivor pose is not an
    /// additional victory-result gate.
    pub fn terminal_signals(&self, rounds: i32) -> TerminalSignals {
        let (victory_group_active, ending_active) = match &self.tasks {
            EndingTasks::Victory(group) => (group.active(), group.active()),
            EndingTasks::Defeat(group) => (false, group.active()),
        };
        TerminalSignals {
            rounds,
            blocking_hit_group: false,
            victory_group_active,
            active_presentations: i32::from(ending_active)
                + self
                    .survivors
                    .iter()
                    .filter(|group| group.group.active())
                    .count() as i32,
        }
    }

    pub fn victory_presentation(&self) -> Option<&VictoryPresentation> {
        match &self.tasks {
            EndingTasks::Victory(group) => Some(group),
            EndingTasks::Defeat(_) => None,
        }
    }

    pub fn advance_rows_to(&mut self, now: f32, group_valid: bool) -> Result<Option<ExpRowsStep>> {
        if !group_valid || !self.scene.is_active() || !now.is_finite() {
            bail!("Invalidated ending UI owner or clock");
        }
        match &mut self.tasks {
            EndingTasks::Victory(group) => group.advance_rows_to(now, group_valid).map(Some),
            EndingTasks::Defeat(_) => Ok(None),
        }
    }

    pub fn advance_gauges(&mut self, delta: f32, group_valid: bool) -> Result<()> {
        if !group_valid || !self.scene.is_active() || !delta.is_finite() || delta < 0. {
            bail!("Invalidated ending UI owner or frame delta");
        }
        match &mut self.tasks {
            EndingTasks::Victory(group) => group.advance_gauges(delta, group_valid),
            EndingTasks::Defeat(_) => Ok(()),
        }
    }

    pub fn advance_to(
        &mut self,
        now: f32,
        battle: &BattleState,
        input: EndingUiInput,
        manage_music: bool,
    ) -> Result<EndingHostStep> {
        self.advance_to_with_pending_returns(now, battle, input, manage_music, [false; 5])
    }

    pub(super) fn advance_to_with_pending_returns(
        &mut self,
        now: f32,
        battle: &BattleState,
        input: EndingUiInput,
        manage_music: bool,
        pending_returns: [bool; 5],
    ) -> Result<EndingHostStep> {
        if !self.scene.is_active() || !now.is_finite() || now < self.last_time {
            bail!("Invalidated ending arena or clock");
        }
        self.last_time = now;
        let camera_finished = self
            .camera
            .update_camera(&mut self.scene.camera_mut(), now)?;
        let mut survivors = Vec::new();
        for group in &mut self.survivors {
            for step in group.advance_to(now, battle, pending_returns[group.slot])? {
                survivors.push((group.slot, step));
            }
        }
        let group = match &mut self.tasks {
            EndingTasks::Victory(group) => EndingGroupStep::Victory(group.advance_to(
                now,
                input,
                manage_music,
                true,
                &mut self.music,
            )?),
            EndingTasks::Defeat(group) => EndingGroupStep::Defeat(group.advance_to(
                now,
                input,
                manage_music,
                true,
                &mut self.music,
            )?),
        };
        Ok(EndingHostStep {
            group,
            survivors,
            camera_finished,
        })
    }
}
