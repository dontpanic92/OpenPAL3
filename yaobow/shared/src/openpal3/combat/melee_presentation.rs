use anyhow::{Context, Result, bail};
use crosscom::ComRc;
use radiance::{
    comdef::{IEntity, IEntityExt},
    components::mesh::AnimatedMeshComponent,
    math::Vec3,
};

use crate::openpal3::scene::RoleController;

use super::{
    actor_animation::ActorAnimation,
    actor_tasks::{ActorTaskCallback, ActorTaskMode, ActorTaskQueue},
    battle::{AttackReport, BattleState, PhysicalActor},
    blink_travel::{ActorBlinkTravel, blink_departure_particle},
    commands::{ActionId, AttackMarkers, BattleCommands, CommandError},
    ending_group::EndingGroup,
    group_scheduler::GroupRoot,
    movement::{ActorTravel, TravelStep, apply_heading, finite, heading, normalize, reflected},
    reaction_presentation::{HitReaction, ReactionStep, idle_clip_with},
    resources::ResourceNotice,
    timeline::ACTOR_SLOTS,
};

pub(super) enum ProtectStep {
    MoveIn(ActorTravel),
    Pose(Option<(u64, u64)>),
    Return(ActorTravel),
}

pub(super) enum Phase {
    Queued,
    PendingBlinkApproach(ActorBlinkTravel, ActorTravel),
    BlinkApproach(ActorBlinkTravel),
    FaceTarget(f32),
    Approach(ActorTravel),
    TravelComplete,
    StartAttack,
    Attack(ActorAnimation),
    StartReturn,
    BlinkReturn(ActorBlinkTravel),
    RestoreBlinkRest,
    Return(ActorTravel),
    RestoreRest(ActorTravel),
    Reaction(Option<HitReaction>),
    Guard(Option<super::guard_presentation::GuardPose>),
    Protect(ProtectStep),
    Casting(super::casting::CastingAnimation),
    SourceDeath,
    DeathReleased,
    Done,
    Cancelled,
}

// Native 0x4fefb0 checks ownership, allocated actor tasks, then cancellation/HP.
fn return_callback_finished(owner_matches: bool, idle: bool, cancelled: bool, hp: i32) -> bool {
    !owner_matches || idle || (cancelled && hp == 0)
}

#[cfg(test)]
fn party_attack_clip(source: usize, weapon_subtype: u8) -> &'static str {
    party_attack_clip_for_game(crate::GameType::PAL3, source, weapon_subtype)
}

fn party_attack_clip_for_game(
    game: crate::GameType,
    source: usize,
    weapon_subtype: u8,
) -> &'static str {
    let secondary = match game {
        // Native PAL3A 0x501ea2..0x501f09: Wen Hui subtype 4, Wang Pengxu subtype 6, Xing Xuan subtype 9.
        crate::GameType::PAL3A => matches!((source, weapon_subtype), (1, 4) | (2, 6) | (4, 9)),
        _ => matches!((source, weapon_subtype), (2, 7) | (3, 4) | (4, 2)),
    };
    if secondary { "z02" } else { "z01" }
}

#[cfg(test)]
fn party_attack_sound(
    source: usize,
    weapon_subtype: u8,
    magic_sword: bool,
    frame: i32,
    markers: AttackMarkers,
) -> Option<&'static str> {
    party_attack_sound_for_game(
        crate::GameType::PAL3,
        source,
        weapon_subtype,
        magic_sword,
        frame,
        markers,
    )
}

fn party_attack_sound_for_game(
    game: crate::GameType,
    source: usize,
    weapon_subtype: u8,
    magic_sword: bool,
    frame: i32,
    markers: AttackMarkers,
) -> Option<&'static str> {
    if frame != markers.primary && frame != markers.secondary {
        return None;
    }
    if game == crate::GameType::PAL3A {
        // Native PAL3A 0x501f6e..0x50203e.
        return match source {
            0 => Some("wd025"),
            1 => Some(if weapon_subtype == 3 {
                "wd026"
            } else {
                "wd023"
            }),
            2 => Some(if weapon_subtype == 5 {
                "wd027"
            } else {
                "wd028"
            }),
            3 => Some("wd028"),
            4 => Some(if weapon_subtype == 9 {
                "wd031"
            } else {
                "wd030"
            }),
            _ => None,
        };
    }
    match source {
        0 => Some(if magic_sword { "wd023" } else { "wd025" }),
        1 => Some("wd028"),
        2 if weapon_subtype == 7 => Some("wd030"),
        2 if frame == markers.secondary => Some("wd024"),
        3 => Some(if weapon_subtype == 4 {
            "wd027"
        } else {
            "wd026"
        }),
        4 => Some(if weapon_subtype == 2 {
            "wd025"
        } else {
            "wd029"
        }),
        _ => None,
    }
}

#[derive(Default)]
pub struct MeleeStep {
    pub hits: Vec<AttackReport>,
    pub(super) packet_criticals: Vec<bool>,
    pub(super) attack_markers: usize,
    pub attack_sounds: Vec<&'static str>,
    pub travel: Option<TravelStep>,
    pub travel_particle: Option<(u32, Vec3)>,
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
        for name in &self.attack_sounds {
            state.play_combat_sound(name)?;
        }
        Ok(())
    }
}

#[derive(Default, PartialEq, Eq)]
pub(super) enum ProtectStage {
    #[default]
    Unregistered,
    Pending,
    Submitted,
}

pub struct MeleePresentation {
    id: ActionId,
    owner: u64,
    source: usize,
    target: usize,
    entity: ComRc<IEntity>,
    enemy_role: Option<u32>,
    ranged_in_place: bool,
    attack_clip: &'static str,
    game: crate::GameType,
    action_clips: super::action_clips::CombatActionClips,
    pub(super) protect_stage: ProtectStage,
    first_marker_seen: bool,
    rest: Vec3,
    rest_yaw: f32,
    playback_id: u64,
    mesh_playback_id: u64,
    // Central transitions are separate from actor-owned playback and cancellation.
    phase: Phase,
    tasks: ActorTaskQueue<Phase>,
    tail: EndingGroup,
    released: bool,
    finished: bool,
}

impl MeleePresentation {
    /// Only the post-attack ordinary party return is verified for ending overlap.
    /// No remaining attack marker may mutate an already-staged settlement.
    pub(super) fn victory_return_slot(&self, commands: &BattleCommands) -> Option<usize> {
        if self.source >= 5
            || !matches!(
                self.active_phase(),
                Phase::StartReturn
                    | Phase::Return(_)
                    | Phase::RestoreRest(_)
                    | Phase::BlinkReturn(_)
                    | Phase::RestoreBlinkRest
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
        let owner_matches = self.tasks.owner() == Some((self.owner, true))
            && commands.melee_presentation_slots(self.id) == Ok((self.source, self.target))
            && self.playback_valid();
        (actor.vitals.enabled
            && actor.vitals.current.hp > 0
            && !actor.vitals.removed
            && !return_callback_finished(owner_matches, false, true, actor.vitals.current.hp))
        .then_some(self.source)
    }

    fn clips_with(
        game: crate::GameType,
        source: usize,
        actor: &PhysicalActor,
    ) -> Result<(&'static str, &'static str, &'static str)> {
        Self::motion_clips_with(game, source, actor)
    }

    #[cfg(test)]
    fn clips(
        source: usize,
        actor: &PhysicalActor,
    ) -> Result<(&'static str, &'static str, &'static str)> {
        Self::clips_with(crate::GameType::PAL3, source, actor)
    }

    fn motion_clips_with(
        game: crate::GameType,
        source: usize,
        actor: &PhysicalActor,
    ) -> Result<(&'static str, &'static str, &'static str)> {
        let clips = super::action_clips::CombatActionClips::for_game(game);
        Ok(match source {
            0..=4 if game == crate::GameType::PAL3A => (
                party_attack_clip_for_game(game, source, actor.weapon_subtype),
                clips.attack_move,
                clips.pre_attack,
            ),
            0 | 1 | 3 | 4 => (
                party_attack_clip_for_game(game, source, actor.weapon_subtype),
                clips.attack_move,
                clips.pre_attack,
            ),
            2 if actor.weapon_subtype == 5 => (clips.attack1, clips.attack_move, clips.pre_attack),
            2 => (
                party_attack_clip_for_game(game, source, actor.weapon_subtype),
                clips.attack_move,
                clips.pre_attack,
            ),
            5..=10 if actor.role_id.is_some() => ("g", "z3", "z1"),
            _ => bail!("Unsupported melee presentation actor {source}"),
        })
    }

    #[cfg(test)]
    fn motion_clips(
        source: usize,
        actor: &PhysicalActor,
    ) -> Result<(&'static str, &'static str, &'static str)> {
        Self::motion_clips_with(crate::GameType::PAL3, source, actor)
    }

    pub(super) fn preflight_actor(
        battle: &BattleState,
        source: usize,
        entity: &ComRc<IEntity>,
    ) -> Result<()> {
        let actor = battle.actor(source).context("Missing melee actor")?;
        Self::clips_with(battle.game(), source, actor)?;
        Self::preflight_motion_actor(battle, source, entity)
    }

    fn preflight_motion_actor(
        battle: &BattleState,
        source: usize,
        entity: &ComRc<IEntity>,
    ) -> Result<()> {
        let actor = battle.actor(source).context("Missing melee actor")?;
        let action_clips = battle.action_clips();
        let clips = Self::motion_clips_with(battle.game(), source, actor)?;
        let controller = RoleController::get_role_controller(entity.clone())
            .context("Missing melee role controller")?;
        let role = controller.inner::<RoleController>();
        if !role.is_active() || role.auto_play_idle() {
            bail!("Melee requires a battle-owned active role");
        }
        for clip in [
            clips.0,
            clips.1,
            clips.2,
            idle_clip_with(action_clips, source, actor),
        ] {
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
        Self::start_with_tasks_and_owner(
            commands,
            id,
            id.task_owner(),
            entity,
            contact,
            rest,
            rest_yaw,
            tasks,
        )
    }

    pub(super) fn start_with_tasks_and_owner(
        commands: &mut BattleCommands,
        id: ActionId,
        owner: u64,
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
            commands, id, owner, entity, source, target, contact, rest, rest_yaw, tasks,
        );
        if result.is_err() {
            let _ = commands.cancel(id);
        }
        result
    }

    fn prepare(
        commands: &BattleCommands,
        id: ActionId,
        owner: u64,
        entity: ComRc<IEntity>,
        source: usize,
        target: usize,
        contact: Vec3,
        rest: Vec3,
        rest_yaw: f32,
        tasks: ActorTaskQueue<Phase>,
    ) -> Result<Self> {
        Self::preflight_actor(commands.battle(), source, &entity)?;
        Self::prepare_motion(
            commands, id, owner, entity, source, target, contact, rest, rest_yaw, tasks,
        )
    }

    fn prepare_motion(
        commands: &BattleCommands,
        id: ActionId,
        owner: u64,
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
        let game = commands.battle().game();
        let action_clips = commands.battle().action_clips();
        let actor = commands.battle().actor(source).unwrap();
        let (attack_clip, _, _) = Self::motion_clips_with(game, source, actor)?;
        Self::preflight_motion_actor(commands.battle(), source, &entity)?;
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
        let ranged_in_place = source < 5 && actor.weapon_subtype == 5;
        let phase = Self::approach_phase(
            entity.clone(),
            source,
            actor.role_id,
            ranged_in_place,
            contact,
            rest_yaw,
            action_clips,
        )?;
        // Validate the return destination before the first movement/hit.
        if ranged_in_place {
            if !finite(contact) || !finite(rest) {
                bail!("Invalid ranged attack coordinates");
            }
        } else if source == 2 || actor.role_id == Some(720) {
            ActorBlinkTravel::new_with_clips(entity.clone(), source, rest, rest_yaw, action_clips)?;
        } else {
            ActorTravel::new_with_clips(entity.clone(), source, actor.role_id, rest, action_clips)?;
        }
        if !tasks.acquire_group(owner) {
            bail!("Melee actor queue is already protected");
        }
        let mut presentation = Self {
            id,
            owner,
            source,
            target,
            entity,
            enemy_role: actor.role_id,
            ranged_in_place,
            attack_clip,
            game,
            action_clips,
            protect_stage: ProtectStage::Unregistered,
            first_marker_seen: false,
            rest,
            rest_yaw,
            playback_id: role.playback_id(),
            mesh_playback_id: role
                .active_animation()
                .inner::<AnimatedMeshComponent>()
                .playback_id(),
            phase,
            tasks,
            tail: EndingGroup::new(commands.battle().timeline().time(), &[-1., -1.])?,
            released: false,
            finished: false,
        };
        presentation.queue_pending_phase()?;
        Ok(presentation)
    }

    fn approach_phase(
        entity: ComRc<IEntity>,
        source: usize,
        enemy_role: Option<u32>,
        ranged_in_place: bool,
        contact: Vec3,
        rest_yaw: f32,
        action_clips: super::action_clips::CombatActionClips,
    ) -> Result<Phase> {
        if ranged_in_place {
            if !finite(contact) {
                bail!("Invalid ranged attack target position");
            }
            let origin = entity.transform().borrow().position();
            if !finite(origin) {
                bail!("Invalid ranged attack origin position");
            }
            let delta = Vec3::sub(&reflected(contact), &reflected(origin));
            let yaw = if super::movement::length(delta) < f64::from(0.005f32) {
                rest_yaw
            } else {
                heading(normalize(delta))
            };
            return Ok(Phase::FaceTarget(yaw));
        }
        Ok(if source == 2 {
            let standard = ActorTravel::new_with_clips(
                entity.clone(),
                source,
                enemy_role,
                contact,
                action_clips,
            )?;
            Phase::PendingBlinkApproach(
                ActorBlinkTravel::new_with_clips(entity, source, contact, rest_yaw, action_clips)?,
                standard,
            )
        } else if enemy_role == Some(720) {
            // Native `0x4fe943`: boss `720` (`0x2d0`) queues a single `0x50c970` blink approach.
            Phase::BlinkApproach(ActorBlinkTravel::new_with_clips(
                entity,
                source,
                contact,
                rest_yaw,
                action_clips,
            )?)
        } else {
            Phase::Approach(ActorTravel::new_with_clips(
                entity,
                source,
                enemy_role,
                contact,
                action_clips,
            )?)
        })
    }

    fn queue_pending_phase(&mut self) -> Result<()> {
        if !self.tasks.is_idle() || matches!(self.phase, Phase::Queued) {
            return Ok(());
        }
        // Both native callbacks are allocated together in the shared queue.
        // Completing the blink must not dispatch its follower in the same scan.
        let phases = match std::mem::replace(&mut self.phase, Phase::Queued) {
            Phase::PendingBlinkApproach(blink, standard) => {
                vec![Phase::BlinkApproach(blink), Phase::Approach(standard)]
            }
            Phase::StartReturn if self.ranged_in_place => vec![Phase::RestoreBlinkRest],
            Phase::StartReturn if self.source == 2 || self.enemy_role == Some(720) => vec![
                Phase::BlinkReturn(ActorBlinkTravel::new_with_clips(
                    self.entity.clone(),
                    self.source,
                    self.rest,
                    self.rest_yaw,
                    self.action_clips,
                )?),
                Phase::RestoreBlinkRest,
            ],
            phase => vec![phase],
        };
        for phase in phases {
            self.tasks
                .push(self.owner, ActorTaskMode::Append, phase)
                .map_err(|error| anyhow::anyhow!("Cannot queue melee phase: {error:?}"))?;
        }
        Ok(())
    }

    pub fn advance(
        &mut self,
        commands: &mut BattleCommands,
        delta_sec: f64,
        group_valid: bool,
        allocate_theft_notice: impl FnMut() -> bool,
    ) -> Result<MeleeStep> {
        self.advance_with_notices(
            commands,
            delta_sec,
            group_valid,
            |_| Ok(true),
            allocate_theft_notice,
            [false; ACTOR_SLOTS],
            |_, _, _| false,
            None,
        )
    }

    pub(super) fn advance_with_notices(
        &mut self,
        commands: &mut BattleCommands,
        delta_sec: f64,
        group_valid: bool,
        target_at_rest: impl FnMut(usize) -> Result<bool>,
        allocate_theft_notice: impl FnMut() -> bool,
        visible: [bool; ACTOR_SLOTS],
        publish: impl FnMut(&mut dyn GroupRoot, usize, ResourceNotice) -> bool,
        steal_inventory: Option<(
            &mut crate::openpal3::states::inventory::InventoryState,
            &crate::openpal3::loaders::stats::StatsData,
        )>,
    ) -> Result<MeleeStep> {
        if !delta_sec.is_finite() || delta_sec < 0. {
            bail!("Invalid melee presentation delta");
        }
        if self.finished || matches!(self.phase, Phase::Cancelled) {
            return Ok(MeleeStep {
                finished: true,
                cancelled: matches!(self.phase, Phase::Cancelled),
                ..Default::default()
            });
        }
        let slots = commands.melee_presentation_slots(self.id);
        if !group_valid
            || self.tasks.owner() != (!self.released).then_some((self.owner, true))
            || (!self.death_released() && !self.playback_valid())
            || slots != Ok((self.source, self.target))
        {
            return Ok(self.cancel(commands));
        }
        if matches!(self.phase, Phase::SourceDeath | Phase::DeathReleased) {
            let mut report = MeleeStep::default();
            if matches!(self.phase, Phase::SourceDeath) {
                if commands
                    .battle()
                    .actor(self.source)
                    .is_none_or(|actor| actor.vitals.current.hp != 0 || actor.vitals.removed)
                {
                    bail!("Invalidated source-death handoff");
                }
                report.stop_sound = self
                    .tasks
                    .tasks()
                    .iter()
                    .find_map(|task| self.phase_travel_sound(&task.payload));
                if !self.released {
                    self.tasks.release(self.owner).map_err(|error| {
                        anyhow::anyhow!("Cannot release dying melee actor: {error:?}")
                    })?;
                    self.released = true;
                }
                self.phase = Phase::DeathReleased;
                report.released_reaction = Some(self.source);
            }
            // Source cancellation finishes return/release, not the group or root.
            // The unowned death reaction may already have replaced our playback.
            self.tail.advance_to(
                commands.battle().timeline().time(),
                true,
                true,
                |_, _, _| Ok(true),
            )?;
            if !self.tail.active() {
                commands.finish_melee_group(self.id).map_err(|error| {
                    anyhow::anyhow!("Cannot publish dying melee completion: {error:?}")
                })?;
                self.finished = true;
                report.finished = true;
            }
            return Ok(report);
        }
        let actor = commands.battle().actor(self.source).unwrap();
        // An earlier group can normalize HP before the deferred hit notification.
        // Keep the command alive for its death handoff on the next scan.
        if actor.vitals.current.hp == 0
            && !actor.vitals.removed
            && (!actor.vitals.enabled || !matches!(self.active_phase(), Phase::Attack(_)))
        {
            self.phase = Phase::SourceDeath;
            return Ok(MeleeStep::default());
        }
        if !actor.vitals.enabled {
            return Ok(self.cancel(commands));
        }
        let stop_sound = self.travel_sound();
        let mut report = MeleeStep::default();
        let returned = matches!(self.phase, Phase::Done);
        let tasks = &mut self.tasks;
        let released = &mut self.released;
        let owner = self.owner;
        // Native group11's return callback polls the actor before the actor scan.
        // Its release finishes this scan; group completion is recognized later.
        self.tail.advance_to(
            commands.battle().timeline().time(),
            false,
            true,
            |index, _, _| match index {
                0 => Ok(returned && tasks.is_idle()),
                1 => {
                    tasks.release(owner).map_err(|error| {
                        anyhow::anyhow!("Cannot release returned melee actor: {error:?}")
                    })?;
                    *released = true;
                    Ok(true)
                }
                _ => unreachable!(),
            },
        )?;
        let result = if returned && self.tasks.is_idle() {
            Ok(())
        } else {
            self.advance_phase(
                commands,
                delta_sec,
                target_at_rest,
                allocate_theft_notice,
                visible,
                publish,
                steal_inventory,
                &mut report,
            )
        };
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
            let _ = self.tasks.release(self.owner);
            self.phase = Phase::Cancelled;
            report.finished = true;
            report.cancelled = true;
            report.stop_sound = stop_sound;
            report.failure = Some(error.to_string());
        } else if !self.tail.active() {
            commands
                .finish_melee_group(self.id)
                .map_err(|error| anyhow::anyhow!("Cannot publish melee completion: {error:?}"))?;
            self.finished = true;
            report.finished = true;
        }
        Ok(report)
    }

    /// Native 0x50b430 invokes one actor task per update. Do not fast-forward
    /// through approach, attack, return and rest inside one frame.
    fn advance_phase(
        &mut self,
        commands: &mut BattleCommands,
        delta_sec: f64,
        mut target_at_rest: impl FnMut(usize) -> Result<bool>,
        mut allocate_theft_notice: impl FnMut() -> bool,
        visible: [bool; ACTOR_SLOTS],
        mut publish: impl FnMut(&mut dyn GroupRoot, usize, ResourceNotice) -> bool,
        mut steal_inventory: Option<(
            &mut crate::openpal3::states::inventory::InventoryState,
            &crate::openpal3::loaders::stats::StatsData,
        )>,
        result: &mut MeleeStep,
    ) -> Result<()> {
        self.queue_pending_phase()?;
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
                        Phase::BlinkApproach(travel) | Phase::BlinkReturn(travel) => {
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
                self.advance_task(
                    commands,
                    delta_sec,
                    &mut target_at_rest,
                    &mut allocate_theft_notice,
                    visible,
                    &mut publish,
                    steal_inventory
                        .as_mut()
                        .map(|(inv, data)| (&mut **inv, *data)),
                    result,
                )?;
                Ok(ActorTaskCallback {
                    finished: matches!(
                        self.phase,
                        Phase::StartAttack
                            | Phase::TravelComplete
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
            if !matches!(next, Phase::Reaction(_) | Phase::TravelComplete) {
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
        Ok(())
    }

    fn advance_task(
        &mut self,
        commands: &mut BattleCommands,
        delta_sec: f64,
        mut target_at_rest: impl FnMut(usize) -> Result<bool>,
        mut allocate_theft_notice: impl FnMut() -> bool,
        visible: [bool; ACTOR_SLOTS],
        mut publish: impl FnMut(&mut dyn GroupRoot, usize, ResourceNotice) -> bool,
        mut steal_inventory: Option<(
            &mut crate::openpal3::states::inventory::InventoryState,
            &crate::openpal3::loaders::stats::StatsData,
        )>,
        result: &mut MeleeStep,
    ) -> Result<()> {
        let phase = std::mem::replace(&mut self.phase, Phase::Cancelled);
        let returning_blink = matches!(&phase, Phase::BlinkReturn(_));
        match phase {
            Phase::BlinkApproach(mut travel) | Phase::BlinkReturn(mut travel) => {
                let actor = commands.battle().actor(self.source).unwrap();
                let enabled = actor.vitals.enabled;
                let step = travel.advance(delta_sec, enabled, actor.vitals.invulnerable)?;
                if !enabled {
                    bail!("Disabled melee blink source");
                }
                self.phase = if step.travel.finished {
                    if !returning_blink && self.source >= 5 {
                        Phase::StartAttack
                    } else {
                        Phase::TravelComplete
                    }
                } else if returning_blink {
                    Phase::BlinkReturn(travel)
                } else {
                    Phase::BlinkApproach(travel)
                };
                result.travel = Some(step.travel);
                result.travel_particle = step.particle;
            }
            Phase::FaceTarget(yaw) => {
                let enabled = commands.battle().actor(self.source).unwrap().vitals.enabled;
                if !enabled {
                    bail!("Disabled ranged approach source");
                }
                apply_heading(&mut self.entity.transform().borrow_mut(), yaw);
                self.phase = Phase::StartAttack;
            }
            Phase::Approach(mut travel) => {
                let enabled = commands.battle().actor(self.source).unwrap().vitals.enabled;
                let departure = (self.game == crate::GameType::PAL3A
                    && self.source >= 5
                    && self.enemy_role == Some(713))
                .then(|| self.entity.transform().borrow().position());
                let step = travel.advance(delta_sec, enabled)?;
                if !enabled {
                    bail!("Disabled melee approach source");
                }
                if step.start_animation {
                    // PAL3A queues a blink before ordinary approach. Keep
                    // only its departure art without changing travel or pose.
                    result.travel_particle =
                        departure.map(|position| blink_departure_particle(self.source, position));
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
                        self.first_marker_seen = true;
                        result.attack_markers += 1;
                        let actor = commands.battle().actor(self.source).unwrap();
                        if let Some(sound) = party_attack_sound_for_game(
                            self.game,
                            self.source,
                            actor.weapon_subtype,
                            actor.magic_sword,
                            marker,
                            AttackMarkers::NATIVE,
                        ) {
                            result.attack_sounds.push(sound);
                        }
                        let targets = commands.command_targets(self.id).map_err(|error| {
                            anyhow::anyhow!("Invalid melee callback targets: {error:?}")
                        })?;
                        let mut at_rest = [false; ACTOR_SLOTS];
                        for (target, selected) in targets.into_iter().enumerate() {
                            if selected && commands.battle().physical_target_present(target) {
                                at_rest[target] = target_at_rest(target)?;
                            }
                        }
                        let packets = commands
                            .hit_frame_with_notices(
                                self.id,
                                marker,
                                at_rest,
                                &mut allocate_theft_notice,
                                visible,
                                &mut publish,
                                steal_inventory
                                    .as_mut()
                                    .map(|(inv, data)| (&mut **inv, *data)),
                            )
                            .map_err(|error| {
                                anyhow::anyhow!("Melee hit callback failed: {error:?}")
                            })?;
                        for packet in packets {
                            // PAL3A 0x4e20fc fires on the critical roll, not on a successful hit.
                            if self.game == crate::GameType::PAL3A && packet.critical {
                                result.attack_sounds.push("wd036");
                            }
                            result.packet_criticals.push(packet.critical);
                            result.hits.extend(packet.hits);
                        }
                    }
                }
                self.phase = if step.finished {
                    Phase::StartReturn
                } else {
                    Phase::Attack(animation)
                };
            }
            Phase::StartReturn => {
                if self.game == crate::GameType::PAL3A
                    && self.source >= 5
                    && self.enemy_role == Some(713)
                {
                    let departure = self.entity.transform().borrow().position();
                    // PAL3A 0x4f136a schedules a blink home. Bind only the
                    // departure art without changing the existing return travel.
                    if super::movement::length(Vec3::sub(&self.rest, &departure)) >= 2. {
                        result.travel_particle =
                            Some(blink_departure_particle(self.source, departure));
                    }
                }
                let mut travel = ActorTravel::new_with_clips(
                    self.entity.clone(),
                    self.source,
                    self.enemy_role,
                    self.rest,
                    self.action_clips,
                )?;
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
                    idle_clip_with(
                        self.action_clips,
                        self.source,
                        commands.battle().actor(self.source).unwrap(),
                    ),
                )?;
                self.capture_playback();
                self.phase = Phase::Done;
            }
            Phase::RestoreBlinkRest => {
                let controller = RoleController::get_role_controller(self.entity.clone()).unwrap();
                ActorAnimation::start_loop(
                    controller,
                    idle_clip_with(
                        self.action_clips,
                        self.source,
                        commands.battle().actor(self.source).unwrap(),
                    ),
                )
                .map_err(|error| anyhow::anyhow!("Cannot restore blink rest: {error:?}"))?;
                apply_heading(&mut self.entity.transform().borrow_mut(), self.rest_yaw);
                self.phase = Phase::Done;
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
            | Phase::PendingBlinkApproach(_, _)
            | Phase::TravelComplete
            | Phase::SourceDeath
            | Phase::DeathReleased
            | Phase::Done
            | Phase::Cancelled
            | Phase::Guard(_)
            | Phase::Protect(_)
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
        if self.tasks.owner() != (!self.released).then_some((self.owner, true))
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
        self.phase_travel_sound(self.active_phase())
    }

    fn phase_travel_sound(&self, phase: &Phase) -> Option<&'static str> {
        match phase {
            Phase::BlinkApproach(_) | Phase::BlinkReturn(_) => Some("we014"),
            Phase::Approach(_) | Phase::Return(_) | Phase::RestoreRest(_) => match self.source {
                0 => Some("we011"),
                1 => Some("we012"),
                3 => Some("we013"),
                4 => Some("we011b"),
                _ => None,
            },
            _ => None,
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

    pub(super) fn death_released(&self) -> bool {
        matches!(self.phase, Phase::DeathReleased)
    }

    pub(super) fn actor_idle(&self) -> bool {
        self.tasks.is_idle()
    }

    #[cfg(test)]
    pub(super) fn completion_state_for_test(&self) -> Option<(bool, usize)> {
        matches!(self.phase, Phase::Done)
            .then_some((self.tasks.owner().is_some(), self.tasks.tasks().len()))
    }

    pub(super) fn pending_approach(&self) -> Option<(usize, usize)> {
        (self.tasks.is_idle()
            && matches!(
                self.phase,
                Phase::Approach(_) | Phase::PendingBlinkApproach(_, _)
            ))
        .then_some((self.source, self.target))
    }

    pub(super) fn can_schedule_protect(&self, commands: &BattleCommands) -> bool {
        !self.first_marker_seen
            && self.tasks.owner() == Some((self.owner, true))
            && self.playback_valid()
            && commands.melee_presentation_slots(self.id) == Ok((self.source, self.target))
            && commands.battle().actor(self.source).is_some_and(|actor| {
                actor.vitals.enabled && !actor.vitals.removed && actor.vitals.current.hp > 0
            })
            && matches!(
                self.active_phase(),
                Phase::PendingBlinkApproach(..)
                    | Phase::BlinkApproach(_)
                    | Phase::FaceTarget(_)
                    | Phase::Approach(_)
                    | Phase::TravelComplete
                    | Phase::StartAttack
                    | Phase::Attack(_)
            )
    }

    pub(super) fn target(&self) -> usize {
        self.target
    }

    pub(super) fn refresh_approach(&mut self, contact: Vec3) -> Result<()> {
        self.phase = Self::approach_phase(
            self.entity.clone(),
            self.source,
            self.enemy_role,
            self.ranged_in_place,
            contact,
            self.rest_yaw,
            self.action_clips,
        )?;
        Ok(())
    }

    #[cfg(test)]
    pub(super) fn task_owner(&self) -> u64 {
        self.owner
    }

    #[cfg(test)]
    pub(super) fn actor_tasks_owner(&self) -> Option<(u64, bool)> {
        self.tasks.owner()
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
            let _ = self.tasks.release(self.owner);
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
    use crate::openpal3::{
        comdef::IRoleController,
        scene::blink_melee_fixture,
        states::stats::{Attributes, Resources},
    };

    fn blink_melee(
        source: usize,
        invulnerable: bool,
    ) -> (
        BattleCommands,
        MeleePresentation,
        ComRc<IEntity>,
        ComRc<IRoleController>,
    ) {
        let (entity, controller) = blink_melee_fixture();
        blink_melee_on_entity(source, invulnerable, entity, controller)
    }

    fn blink_melee_on_entity(
        source: usize,
        invulnerable: bool,
        entity: ComRc<IEntity>,
        controller: ComRc<IRoleController>,
    ) -> (
        BattleCommands,
        MeleePresentation,
        ComRc<IEntity>,
        ComRc<IRoleController>,
    ) {
        let actor = || {
            PhysicalActor::new(
                20,
                Attributes {
                    hp: 10000,
                    attack: 350,
                    defense: 30,
                    speed: 3,
                    ..Default::default()
                },
                Resources {
                    hp: 10000,
                    ..Default::default()
                },
            )
        };
        let mut actors = std::array::from_fn(|_| None);
        let mut attacker = actor();
        attacker.weapon_subtype = 7;
        attacker.hit_divisor = 2;
        attacker.normal_attack = 924;
        attacker.vitals.invulnerable = invulnerable;
        actors[source] = Some(attacker);
        actors[5] = Some(actor());
        let mut commands = BattleCommands::new(BattleState::new(
            actors,
            super::super::timeline::Opening::PartyReady,
            1,
            0,
        ));
        let id = commands
            .queue_attack_with_markers(source, 5, AttackMarkers::NATIVE)
            .unwrap();
        commands.advance_to(0.).unwrap();
        let melee = MeleePresentation::start_with_tasks(
            &mut commands,
            id,
            entity.clone(),
            Vec3::new(100., 0., 0.),
            Vec3::new(0., 0., 0.),
            37.,
            ActorTaskQueue::default(),
        )
        .unwrap();
        (commands, melee, entity, controller)
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH; controlled alpha backend, not native GPU"]
    fn shipped_long_kui_body_and_weapons_complete_scythe_blink_attack_and_return() {
        use std::rc::Rc;

        use mini_fs::StoreExt;

        use crate::openpal3::{
            asset_manager::AssetManager,
            scene::{alpha_test_factory, create_mv3_entity},
            states::persistent_state::PersistentState,
        };
        let assets = Rc::new(AssetManager::new(
            alpha_test_factory(),
            Rc::new(packfs::init_virtual_fs(
                std::env::var("PAL3_ASSET_PATH").unwrap(),
                None,
            )),
        ));
        let data = assets.stats_data();
        let mut persistent = PersistentState::new("OpenPAL3".into());
        persistent.party_mut().set_in_team(2, true);
        persistent.stats_mut().set_equipment(2, 5, None, &data);
        let fallback = super::super::setup::BattleSetup::new(
            persistent.party(),
            persistent.stats(),
            persistent.magic(),
            &data,
            [None; 6],
            super::super::timeline::Opening::Normal,
            super::super::CombatRng::new(1),
            persistent.money(),
        )
        .unwrap();
        let fallback_actor = fallback.battle.actor(2).unwrap();
        assert_eq!(
            fallback_actor.weapon_subtype,
            data.item(6603).unwrap().subtype
        );
        assert!(MeleePresentation::clips(2, fallback_actor).is_ok());
        let model = super::super::arena::party_battle_model(2).unwrap();
        let clip = fileformats::mv3::read_mv3(
            &mut assets.vfs().open(assets.mv3_path(model, "z02")).unwrap(),
        )
        .unwrap();
        let markers: Vec<_> = clip
            .action_desc
            .iter()
            .filter_map(|event| {
                let name = event.name.as_str().unwrap();
                AttackMarkers::event_id(&name).map(|_| name)
            })
            .collect();
        let entity =
            create_mv3_entity(assets.clone(), model, "z04", "long-kui-body".into(), true).unwrap();
        let controller = RoleController::get_role_controller(entity.clone()).unwrap();
        let role = controller.inner::<RoleController>();
        role.set_active(true);
        role.set_auto_play_idle(false);
        let scene = radiance::scene::CoreScene::create();
        scene.add_entity(entity.clone());
        super::super::weapons::attach(
            &assets,
            &scene,
            2,
            entity.clone(),
            assets.stats_data().item(82111).unwrap(),
        )
        .unwrap();
        scene.load();
        let weapons: Vec<_> = entity
            .children()
            .into_iter()
            .filter(|node| node.name().starts_with("battle-weapon-"))
            .collect();
        assert_eq!(weapons.len(), 2);
        let (mut commands, mut melee, _, _) =
            blink_melee_on_entity(2, false, entity.clone(), controller.clone());
        MeleePresentation::preflight_actor(commands.battle(), 2, &entity).unwrap();
        let mut particles = 0;
        let mut hits = 0;
        let mut sounds = vec![];
        let mut finished = false;
        for _ in 0..1200 {
            let step = melee
                .advance(&mut commands, 1. / 60., true, || true)
                .unwrap();
            scene.update(1. / 60.);
            assert!(!step.cancelled, "{:?}", step.failure);
            assert!(weapons[0].visible());
            assert!(!weapons[1].visible());
            assert_eq!(
                weapons[0].transform().borrow().matrix().floats(),
                role.attachment_transform("tag_weapon1").unwrap().floats(),
            );
            particles += usize::from(step.travel_particle.is_some());
            hits += step.hits.len();
            sounds.extend(step.attack_sounds);
            if step.finished {
                finished = true;
                break;
            }
        }
        assert!(finished);
        assert_eq!(particles, 2);
        assert_eq!(hits, markers.len() * 2, "{markers:?}");
        assert_eq!(hits, 2);
        assert_eq!(sounds, ["wd030"]);
        assert!(commands.battle().actor(5).unwrap().vitals.current.hp < 10000);
        assert_eq!(melee.tasks.owner(), None);
        assert!(commands.melee_presentation_slots(melee.id).is_ok());
        assert!(commands.battle().timeline().meter(2).unwrap().held());
        commands.advance_to(0.).unwrap();
        assert!(commands.melee_presentation_slots(melee.id).is_err());
        assert_eq!(role.active_animation_name(), "z04");
        assert_eq!(role.model_alpha(), None);
        let position = entity.transform().borrow().position();
        assert_eq!((position.x, position.y, position.z), (0., 0., 0.));
        scene.unload();
    }

    #[test]
    fn blink_melee_dispatches_followup_and_rest_on_separate_scans_and_hits_only_at_markers() {
        let (mut commands, mut melee, entity, controller) = blink_melee(2, false);
        let role = controller.inner::<RoleController>();
        MeleePresentation::preflight_actor(commands.battle(), 2, &entity).unwrap();
        assert_eq!(melee.tasks.tasks().len(), 2);
        assert!(matches!(
            melee.tasks.tasks()[0].payload,
            Phase::BlinkApproach(_)
        ));
        assert!(matches!(melee.tasks.tasks()[1].payload, Phase::Approach(_)));
        assert!(
            melee
                .tasks
                .tasks()
                .iter()
                .all(|task| { task.mode == ActorTaskMode::Append && !task.initialized })
        );
        let mut particles = 0;
        for frame in 0..20 {
            let step = melee.advance(&mut commands, 0.2, true, || true).unwrap();
            assert!(!step.cancelled, "{:?}", step.failure);
            assert!(step.hits.is_empty());
            assert_eq!(commands.battle().actor(5).unwrap().vitals.current.hp, 10000);
            particles += usize::from(step.travel_particle.is_some());
            if frame == 0 {
                let (effect, position) = step.travel_particle.unwrap();
                assert_eq!(effect, 221);
                assert_eq!((position.x, position.y, position.z), (0., -20., 0.));
                assert_eq!(step.travel.unwrap().start_sound.unwrap().name, "we014");
            }
            if step.travel.unwrap().finished {
                break;
            }
        }
        assert_eq!(particles, 1);
        assert_eq!(entity.transform().borrow().position().x, 100.);
        assert_eq!(role.model_alpha(), None);
        assert_eq!(melee.tasks.tasks().len(), 1);
        assert!(matches!(melee.tasks.tasks()[0].payload, Phase::Approach(_)));
        assert!(!melee.tasks.tasks()[0].initialized);
        let followup = melee.advance(&mut commands, 0., true, || true).unwrap();
        assert!(followup.travel.unwrap().finished);
        assert!(!followup.travel.unwrap().start_animation);
        assert_eq!(role.active_animation_name(), "z04");
        assert!(matches!(melee.phase, Phase::StartAttack));
        let attack = melee.advance(&mut commands, 0., true, || true).unwrap();
        assert!(attack.hits.is_empty());
        assert_eq!(role.active_animation_name(), "z02");
        entity.update(0.1);
        for _ in 0..2 {
            let hit = melee.advance(&mut commands, 0., true, || true).unwrap();
            assert_eq!(hit.hits.len(), 2);
            assert_eq!(hit.attack_sounds, ["wd030"]);
            assert!(matches!(melee.active_phase(), Phase::Attack(_)));
        }
        assert!(commands.battle().actor(5).unwrap().vitals.current.hp < 10000);
        assert!(
            melee
                .advance(&mut commands, 0., true, || true)
                .unwrap()
                .hits
                .is_empty()
        );
        entity.update(0.1);
        let over = melee.advance(&mut commands, 0., true, || true).unwrap();
        assert!(over.hits.is_empty() && !over.finished);
        assert!(matches!(melee.phase, Phase::StartReturn));
        for _ in 0..20 {
            assert_eq!(melee.victory_return_slot(&commands), Some(2));
            let step = melee.advance(&mut commands, 0.2, true, || true).unwrap();
            assert!(!step.cancelled, "{:?}", step.failure);
            assert!(step.hits.is_empty() && !step.finished);
            particles += usize::from(step.travel_particle.is_some());
            if step.travel.unwrap().finished {
                break;
            }
            assert!(matches!(
                melee.tasks.tasks()[0].payload,
                Phase::BlinkReturn(_)
            ));
            assert!(matches!(
                melee.tasks.tasks()[1].payload,
                Phase::RestoreBlinkRest
            ));
            assert!(!melee.tasks.tasks()[1].initialized);
        }
        assert_eq!(particles, 2);
        assert_eq!(entity.transform().borrow().position().x, 0.);
        assert_eq!(melee.tasks.tasks().len(), 1);
        assert!(matches!(
            melee.tasks.tasks()[0].payload,
            Phase::RestoreBlinkRest
        ));
        assert!(commands.melee_presentation_slots(melee.id).is_ok());
        let rest = melee.advance(&mut commands, 0., true, || true).unwrap();
        assert!(!rest.finished && !rest.cancelled);
        assert!(rest.travel.is_none() && rest.hits.is_empty());
        assert_eq!(melee.tasks.owner(), Some((melee.id.task_owner(), true)));
        assert!(melee.tasks.is_idle());
        assert!(commands.battle().timeline().meter(2).unwrap().held());
        let release = melee.advance(&mut commands, 0., true, || true).unwrap();
        assert!(!release.finished && release.hits.is_empty());
        assert_eq!(melee.tasks.owner(), None);
        assert!(commands.melee_presentation_slots(melee.id).is_ok());
        let complete = melee.advance(&mut commands, 0., true, || true).unwrap();
        assert!(complete.finished && complete.hits.is_empty());
        assert!(commands.melee_presentation_slots(melee.id).is_ok());
        assert!(commands.battle().timeline().meter(2).unwrap().held());
        commands.advance_to(0.).unwrap();
        assert!(commands.melee_presentation_slots(melee.id).is_err());
        assert!(!commands.battle().timeline().meter(2).unwrap().held());
        assert_eq!(role.active_animation_name(), "z04");
        assert_eq!(role.model_alpha(), None);
        let transform = entity.transform();
        let transform = transform.borrow();
        let yaw = transform.matrix()[0][2]
            .atan2(transform.matrix()[2][2])
            .to_degrees();
        assert!((yaw - 37.).abs() < 0.0001);
        drop(transform);
        entity.unload();
    }

    #[test]
    fn returned_melee_waits_for_reaction_tasks_and_preserves_a_post_release_reaction() {
        let (mut commands, mut melee, entity, _) = blink_melee(2, false);
        melee.tasks.clear(melee.id.task_owner()).unwrap();
        melee.phase = Phase::Done;
        melee.receive_damage(&commands).unwrap();
        let rng = *commands.battle().rng();
        for _ in 0..30 {
            let idle = melee.tasks.is_idle();
            let step = melee.advance(&mut commands, 0., true, || true).unwrap();
            assert!(!step.finished && !step.cancelled && step.hits.is_empty());
            assert!(commands.battle().timeline().meter(2).unwrap().held());
            assert_eq!(melee.released, idle);
            if melee.released {
                break;
            }
            entity.update(0.1);
        }
        assert!(melee.released);
        melee.receive_damage(&commands).unwrap();
        assert_eq!(melee.tasks.owner(), None);
        let step = melee.advance(&mut commands, 0., true, || true).unwrap();
        assert!(step.finished && !step.cancelled && step.hits.is_empty());
        assert!(step.reaction.is_some());
        assert_eq!(melee.tasks.owner(), None);
        assert!(!melee.tasks.is_idle());
        assert!(commands.melee_presentation_slots(melee.id).is_ok());
        commands.advance_to(0.).unwrap();
        assert!(commands.melee_presentation_slots(melee.id).is_err());
        assert!(!melee.tasks.is_idle());
        assert_eq!(*commands.battle().rng(), rng);
        entity.unload();
    }

    #[test]
    fn fatal_melee_handoff_preserves_root_hold_before_and_after_actor_release() {
        for already_released in [false, true] {
            let (mut commands, mut melee, entity, controller) = blink_melee(2, false);
            if already_released {
                melee.tasks.clear(melee.id.task_owner()).unwrap();
                melee.phase = Phase::Done;
                melee.advance(&mut commands, 0., true, || true).unwrap();
                assert!(melee.released);
            }
            commands
                .battle_mut_for_test()
                .actor_mut_for_test(2)
                .unwrap()
                .vitals
                .current
                .hp = 0;
            commands.normalize_resources();
            melee.receive_damage(&commands).unwrap();
            let rng = *commands.battle().rng();
            let step = melee.advance(&mut commands, 0., true, || true).unwrap();
            assert_eq!(step.finished, already_released);
            assert!(!step.cancelled);
            assert_eq!(step.released_reaction, Some(2));
            assert_eq!(melee.tasks.owner(), None);
            assert!(melee.tasks.is_idle());
            assert!(commands.melee_presentation_slots(melee.id).is_ok());
            assert!(commands.battle().timeline().meter(2).unwrap().held());
            if !already_released {
                commands.advance_to(0.).unwrap();
                assert!(commands.melee_presentation_slots(melee.id).is_ok());
                assert!(commands.battle().timeline().meter(2).unwrap().held());
                ActorAnimation::start_loop(controller, "z04").unwrap();
                let complete = melee.advance(&mut commands, 0., true, || true).unwrap();
                assert!(complete.finished && !complete.cancelled);
                assert!(complete.released_reaction.is_none());
                assert!(commands.melee_presentation_slots(melee.id).is_ok());
            }
            commands.advance_to(0.).unwrap();
            assert!(commands.melee_presentation_slots(melee.id).is_err());
            assert!(!commands.battle().timeline().meter(2).unwrap().held());
            assert_eq!(*commands.battle().rng(), rng);
            entity.unload();
        }
    }

    #[test]
    fn blink_melee_reaction_reinitializes_only_the_blink_and_cancellation_does_not_reset_alpha() {
        let (mut commands, mut melee, entity, controller) = blink_melee(2, false);
        let role = controller.inner::<RoleController>();
        melee.advance(&mut commands, 0.2, true, || true).unwrap();
        assert_eq!(role.model_alpha(), Some(0.5));
        melee.receive_damage(&commands).unwrap();
        assert_eq!(melee.tasks.tasks().len(), 3);
        assert!(!melee.tasks.tasks()[1].initialized);
        let reaction = melee.advance(&mut commands, 0., true, || true).unwrap();
        assert_eq!(reaction.reaction.unwrap().1.sound, Some("we017"));
        assert_eq!(role.model_alpha(), Some(0.5));
        entity.update(0.1);
        entity.update(0.1);
        let over = melee.advance(&mut commands, 0., true, || true).unwrap();
        assert!(over.reaction.unwrap().1.finished);
        assert_eq!(melee.tasks.tasks().len(), 2);
        assert!(matches!(
            melee.tasks.tasks()[0].payload,
            Phase::BlinkApproach(_)
        ));
        assert!(matches!(melee.tasks.tasks()[1].payload, Phase::Approach(_)));
        let resumed = melee.advance(&mut commands, 0.1, true, || true).unwrap();
        assert_eq!(resumed.travel.unwrap().start_sound.unwrap().name, "we014");
        assert_eq!(role.model_alpha(), Some(0.25));
        assert_eq!(entity.transform().borrow().position().x, 0.);
        assert!(!melee.tasks.tasks()[1].initialized);
        let cancelled = melee.cancel(&mut commands);
        assert!(cancelled.finished && cancelled.cancelled);
        assert_eq!(cancelled.stop_sound, Some("we014"));
        assert_eq!(role.model_alpha(), Some(0.25));
        assert_eq!(melee.tasks.owner(), None);
        assert_eq!(commands.battle().actor(5).unwrap().vitals.current.hp, 10000);
        entity.unload();
    }

    #[test]
    fn zi_xuan_melee_clips_and_cancellation_stop_we013() {
        let mut actor = PhysicalActor::new(
            20,
            Attributes {
                hp: 10000,
                attack: 350,
                defense: 30,
                speed: 3,
                ..Default::default()
            },
            Resources {
                hp: 10000,
                ..Default::default()
            },
        );
        actor.weapon_subtype = 3;
        assert_eq!(
            MeleePresentation::motion_clips(3, &actor).unwrap(),
            ("z01", "z03", "z04")
        );
        actor.weapon_subtype = 4;
        assert_eq!(
            MeleePresentation::motion_clips(3, &actor).unwrap(),
            ("z02", "z03", "z04")
        );

        let (mut commands, mut melee, entity, _controller) = blink_melee(3, false);
        let started = melee.advance(&mut commands, 0.1, true, || true).unwrap();
        let travel = started.travel.unwrap();
        assert!(travel.start_animation);
        assert_eq!(travel.start_sound.unwrap().name, "we013");
        assert_eq!(travel.footstep_volume, Some(0.4));
        let cancelled = melee.cancel(&mut commands);
        assert!(cancelled.finished && cancelled.cancelled);
        assert_eq!(cancelled.stop_sound, Some("we013"));
        entity.unload();
    }

    #[test]
    fn long_kui_bow_faces_target_in_place_without_blink_and_restores_rest_yaw() {
        let mut bow = PhysicalActor::new(
            20,
            Attributes {
                hp: 10000,
                attack: 350,
                defense: 30,
                speed: 3,
                ..Default::default()
            },
            Resources {
                hp: 10000,
                ..Default::default()
            },
        );
        bow.weapon_subtype = 5;
        bow.hit_divisor = 2;
        bow.normal_attack = 924;
        assert_eq!(
            MeleePresentation::clips(2, &bow).unwrap(),
            ("z01", "z03", "z04")
        );

        let enemy = PhysicalActor::new(
            20,
            Attributes {
                hp: 10000,
                attack: 350,
                defense: 30,
                speed: 3,
                ..Default::default()
            },
            Resources {
                hp: 10000,
                ..Default::default()
            },
        );
        let mut actors = std::array::from_fn(|_| None);
        actors[2] = Some(bow);
        actors[5] = Some(enemy);
        let mut commands = BattleCommands::new(BattleState::new(
            actors,
            super::super::timeline::Opening::PartyReady,
            1,
            0,
        ));
        let id = commands
            .queue_attack_with_markers(2, 5, AttackMarkers::NATIVE)
            .unwrap();
        commands.advance_to(0.).unwrap();

        let (entity, controller) = blink_melee_fixture();
        let role = controller.inner::<RoleController>();
        let mut melee = MeleePresentation::start(
            &mut commands,
            id,
            entity.clone(),
            Vec3::new(100., 0., 0.),
            Vec3::new(0., 0., 0.),
            37.,
        )
        .unwrap();

        // Approach faces target in place without blink travel or sound.
        let face = melee.advance(&mut commands, 0.1, true, || true).unwrap();
        assert!(face.travel.is_none());
        assert_eq!(entity.transform().borrow().position().x, 0.);
        assert_eq!(role.model_alpha(), None);

        // Next tick starts z01 attack in place.
        let start = melee.advance(&mut commands, 0.1, true, || true).unwrap();
        assert!(start.travel.is_none());
        assert_eq!(start.footstep_volume, Some(0.25));
        assert_eq!(entity.transform().borrow().position().x, 0.);

        // Step animation through completion; Long Kui stays at rest, never blinks, and finishes.
        let mut saw_wd024 = false;
        let mut saw_hits = 0usize;
        let mut finished = false;
        for _ in 0..40 {
            entity.update(0.1);
            let step = melee.advance(&mut commands, 0.1, true, || true).unwrap();
            assert!(step.travel.is_none());
            assert_eq!(role.model_alpha(), None);
            assert_eq!(entity.transform().borrow().position().x, 0.);
            if step.attack_sounds.contains(&"wd024") {
                saw_wd024 = true;
            }
            saw_hits += step.hits.len();
            if step.finished {
                finished = true;
                break;
            }
        }
        assert!(finished);
        assert!(saw_wd024 || saw_hits == 0);
        entity.unload();
    }

    #[test]
    fn blink_melee_waits_for_unowned_reaction_and_refreshes_both_approach_tasks() {
        let (mut commands, mut melee, entity, _) = blink_melee(2, false);
        melee.tasks.release(melee.id.task_owner()).unwrap();
        melee
            .tasks
            .inject(ActorTaskMode::Interrupt, Phase::Reaction(None))
            .unwrap();
        assert!(melee.tasks.acquire_group(melee.id.task_owner()));
        melee.refresh_approach(Vec3::new(150., 0., 0.)).unwrap();
        melee.queue_pending_phase().unwrap();
        assert_eq!(melee.tasks.tasks().len(), 1);
        assert!(melee.pending_approach().is_none());
        melee.advance(&mut commands, 0., true, || true).unwrap();
        entity.update(0.1);
        entity.update(0.1);
        melee.advance(&mut commands, 0., true, || true).unwrap();
        assert_eq!(melee.pending_approach(), Some((2, 5)));
        melee.refresh_approach(Vec3::new(200., 0., 0.)).unwrap();
        for _ in 0..20 {
            let step = melee.advance(&mut commands, 0.2, true, || true).unwrap();
            assert!(!step.cancelled, "{:?}", step.failure);
            if step.travel.unwrap().finished {
                break;
            }
        }
        assert_eq!(entity.transform().borrow().position().x, 200.);
        assert_eq!(melee.tasks.tasks().len(), 1);
        let standard = melee.advance(&mut commands, 0., true, || true).unwrap();
        assert!(standard.travel.unwrap().finished && !standard.travel.unwrap().start_animation);
        assert_eq!(entity.transform().borrow().position().x, 200.);
        melee.cancel(&mut commands);
        entity.unload();
    }

    #[test]
    #[ignore = "requires PAL3_BLINK_QUEUE_ORACLE from the original executable"]
    fn blink_composite_queues_match_original_callbacks() {
        let oracle: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_BLINK_QUEUE_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        for case in oracle["cases"].as_array().unwrap().iter().filter(|case| {
            case["subtype"] == 7
                && case["owner_matches"] == true
                && case["busy"] == false
                && (case["source"] == 2 || case["group_callback"] == 0x4FE660u32)
        }) {
            let source = case["source"].as_u64().unwrap() as usize;
            let (mut commands, mut melee, entity, _) = blink_melee(source, false);
            if case["group_callback"] == 0x4FEFB0u32 {
                melee.tasks.clear(melee.id.task_owner()).unwrap();
                melee.phase = Phase::StartReturn;
                melee.queue_pending_phase().unwrap();
            }
            let actual: Vec<_> = melee
                .tasks
                .tasks()
                .iter()
                .map(|task| {
                    assert_eq!(task.mode, ActorTaskMode::Append);
                    assert!(!task.initialized);
                    match task.payload {
                        Phase::BlinkApproach(_) | Phase::BlinkReturn(_) => 0x50C970,
                        Phase::Approach(_) | Phase::StartReturn => 0x50BCD0,
                        Phase::RestoreBlinkRest => 0x50E0D0,
                        _ => unreachable!(),
                    }
                })
                .collect();
            let expected: Vec<_> = case["tasks"]
                .as_array()
                .unwrap()
                .iter()
                .map(|task| task["callback"].as_u64().unwrap() as u32)
                .collect();
            assert_eq!(actual, expected, "{case}");
            melee.cancel(&mut commands);
            entity.unload();
        }
    }

    #[test]
    fn blink_melee_uses_condition23_alpha_cap_through_standard_followup_and_attack() {
        let (mut commands, mut melee, entity, controller) = blink_melee(2, true);
        let role = controller.inner::<RoleController>();
        assert!(role.set_model_alpha(Some(0.44)));
        for _ in 0..20 {
            let step = melee.advance(&mut commands, 0.2, true, || true).unwrap();
            assert!(!step.cancelled, "{:?}", step.failure);
            if step.travel.unwrap().finished {
                break;
            }
        }
        assert_eq!(entity.transform().borrow().position().x, 100.);
        assert_eq!(role.model_alpha(), Some(0.44));
        let followup = melee.advance(&mut commands, 0., true, || true).unwrap();
        assert!(followup.travel.unwrap().finished);
        assert_eq!(role.model_alpha(), Some(0.44));
        melee.advance(&mut commands, 0., true, || true).unwrap();
        assert_eq!(role.active_animation_name(), "z02");
        assert_eq!(role.model_alpha(), Some(0.44));
        melee.cancel(&mut commands);
        assert_eq!(role.model_alpha(), Some(0.44));
        entity.unload();
    }

    #[test]
    fn pal3a_party_attack_clips_and_sounds_match_native_dispatcher() {
        let g = crate::GameType::PAL3A;
        let m = AttackMarkers::NATIVE;
        assert_eq!(party_attack_clip_for_game(g, 0, 1), "z01");
        assert_eq!(party_attack_clip_for_game(g, 1, 3), "z01");
        assert_eq!(party_attack_clip_for_game(g, 1, 4), "z02");
        assert_eq!(party_attack_clip_for_game(g, 2, 5), "z01");
        assert_eq!(party_attack_clip_for_game(g, 2, 6), "z02");
        assert_eq!(party_attack_clip_for_game(g, 3, 7), "z01");
        assert_eq!(party_attack_clip_for_game(g, 4, 8), "z01");
        assert_eq!(party_attack_clip_for_game(g, 4, 9), "z02");

        assert_eq!(
            party_attack_sound_for_game(g, 0, 1, false, m.primary, m),
            Some("wd025")
        );
        assert_eq!(
            party_attack_sound_for_game(g, 1, 3, false, m.primary, m),
            Some("wd026")
        );
        assert_eq!(
            party_attack_sound_for_game(g, 1, 4, false, m.primary, m),
            Some("wd023")
        );
        assert_eq!(
            party_attack_sound_for_game(g, 2, 5, false, m.primary, m),
            Some("wd027")
        );
        assert_eq!(
            party_attack_sound_for_game(g, 2, 6, false, m.primary, m),
            Some("wd028")
        );
        assert_eq!(
            party_attack_sound_for_game(g, 3, 7, false, m.primary, m),
            Some("wd028")
        );
        assert_eq!(
            party_attack_sound_for_game(g, 4, 9, false, m.primary, m),
            Some("wd031")
        );
        assert_eq!(
            party_attack_sound_for_game(g, 4, 8, false, m.primary, m),
            Some("wd030")
        );
        assert_eq!(party_attack_sound_for_game(g, 0, 1, false, 0, m), None);
    }

    #[test]
    fn attack_cues_follow_weapon_and_markers_and_admit_long_kui_fallback() {
        let markers = AttackMarkers::NATIVE;
        assert_eq!(party_attack_clip(2, 7), "z02");
        assert_eq!(party_attack_clip(2, 5), "z01");
        assert_eq!(
            party_attack_sound(2, 5, false, markers.primary, markers),
            None
        );
        assert_eq!(
            party_attack_sound(2, 5, false, markers.secondary, markers),
            Some("wd024"),
        );
        assert_eq!(
            party_attack_sound(2, 7, false, markers.primary, markers),
            Some("wd030"),
        );
        assert_eq!(
            party_attack_sound(0, 0, true, markers.primary, markers),
            Some("wd023"),
        );
        assert_eq!(party_attack_sound(1, 0, false, 0, markers), None);
        let mut actor = PhysicalActor::new(1, Default::default(), Default::default());
        assert_eq!(
            MeleePresentation::clips(2, &actor).unwrap(),
            ("z01", "z03", "z04")
        );
        actor.weapon_subtype = 7;
        assert_eq!(
            MeleePresentation::clips(2, &actor).unwrap(),
            ("z02", "z03", "z04")
        );
        actor.weapon_subtype = 5;
        assert_eq!(
            MeleePresentation::clips(2, &actor).unwrap(),
            ("z01", "z03", "z04")
        );
        actor.weapon_subtype = 0;
        assert_eq!(
            MeleePresentation::clips(3, &actor).unwrap(),
            ("z01", "z03", "z04")
        );
    }

    #[test]
    #[ignore = "requires PAL3_ATTACK_PRESENTATION_ORACLE from the original executable"]
    fn attack_cues_match_original_initialization_and_marker_callbacks() {
        let oracle: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_ATTACK_PRESENTATION_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        for case in oracle["cases"].as_array().unwrap() {
            let source = case["source"].as_u64().unwrap() as usize;
            let subtype = case["subtype"].as_u64().unwrap() as u8;
            let magic_sword = case["magic_sword"].as_bool().unwrap();
            let markers = AttackMarkers {
                primary: case["markers"][0].as_i64().unwrap() as i32,
                secondary: case["markers"][1].as_i64().unwrap() as i32,
            };
            let native_animation = case["initialization"]
                .as_array()
                .unwrap()
                .iter()
                .find(|event| event[0] == "animation")
                .unwrap()[1]
                .as_u64()
                .unwrap();
            assert_eq!(
                party_attack_clip(source, subtype),
                if native_animation == 30 {
                    "z02"
                } else {
                    assert_eq!(native_animation, 29, "{case}");
                    "z01"
                },
                "{case}",
            );
            for step in case["steps"].as_array().unwrap() {
                let frame = step["frame"].as_i64().unwrap() as i32;
                let expected: Vec<_> =
                    party_attack_sound(source, subtype, magic_sword, frame, markers)
                        .into_iter()
                        .map(|name| serde_json::json!(["play", name, 1]))
                        .collect();
                assert_eq!(
                    serde_json::json!(expected),
                    step["events"],
                    "{case}\n{step}",
                );
            }
        }
    }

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
