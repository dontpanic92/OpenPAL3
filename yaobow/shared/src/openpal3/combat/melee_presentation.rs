use anyhow::{Context, Result, bail};
use crosscom::ComRc;
use radiance::{comdef::IEntity, math::Vec3};

use crate::openpal3::scene::RoleController;

use super::{
    actor_animation::ActorAnimation,
    battle::{AttackReport, BattleState, PhysicalActor},
    commands::{ActionId, AttackMarkers, BattleCommands, CommandError},
    movement::{ActorTravel, TravelStep},
    reaction_presentation::idle_clip,
};

enum Phase {
    Approach(ActorTravel),
    StartAttack,
    Attack(ActorAnimation),
    StartReturn,
    Return(ActorTravel),
    RestoreRest(ActorTravel),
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
    phase: Phase,
}

impl MeleePresentation {
    /// Only the post-attack ordinary party return is verified for ending overlap.
    /// No remaining attack marker may mutate an already-staged settlement.
    pub(super) fn victory_return_slot(&self, commands: &BattleCommands) -> Option<usize> {
        if self.source >= 5
            || !matches!(
                self.phase,
                Phase::StartReturn | Phase::Return(_) | Phase::RestoreRest(_)
            )
        {
            return None;
        }
        let actor = commands.battle().actor(self.source)?;
        let owner_matches = commands.melee_presentation_slots(self.id)
            == Ok((self.source, self.target))
            && RoleController::get_role_controller(self.entity.clone()).is_some_and(|controller| {
                let role = controller.inner::<RoleController>();
                role.is_active() && role.playback_id() == self.playback_id
            });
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
            0 => ("z01", "z03", "z04"),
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
            _ => bail!("Unsupported melee presentation actor"),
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
        let (source, target) = commands
            .melee_presentation_slots(id)
            .map_err(|error| anyhow::anyhow!("Invalid melee command: {error:?}"))?;
        let result = Self::prepare(
            commands, id, entity, source, target, contact, rest, rest_yaw,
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
    ) -> Result<Self> {
        if !rest_yaw.is_finite() {
            bail!("Invalid melee rest yaw");
        }
        let actor = commands.battle().actor(source).unwrap();
        let (attack_clip, _, _) = Self::clips(source, actor)?;
        Self::preflight_actor(commands.battle(), source, &entity)?;
        let controller = RoleController::get_role_controller(entity.clone())
            .ok_or_else(|| anyhow::anyhow!("Missing melee role controller"))?;
        let role = controller.inner::<RoleController>();
        let approach = ActorTravel::new(entity.clone(), source, actor.role_id, contact)?;
        // Validate the return destination before the first movement/hit.
        ActorTravel::new(entity.clone(), source, actor.role_id, rest)?;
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
            phase: Phase::Approach(approach),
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
        let source_animation_valid = RoleController::get_role_controller(self.entity.clone())
            .is_some_and(|controller| {
                let role = controller.inner::<RoleController>();
                role.is_active() && role.playback_id() == self.playback_id
            });
        if !group_valid
            || !source_animation_valid
            || slots != Ok((self.source, self.target))
            || !commands
                .battle()
                .actor(self.source)
                .is_some_and(|actor| actor.vitals.enabled)
        {
            return Ok(self.cancel(commands));
        }
        let stop_sound = self.travel_sound();
        let mut report = MeleeStep::default();
        if let Err(error) =
            self.advance_phase(commands, delta_sec, allocate_theft_notice, &mut report)
        {
            // Preserve already-applied hit reports so the host can still
            // schedule their resource/death presentation after cancellation.
            let _ = commands.cancel(self.id);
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
            Phase::Done | Phase::Cancelled => unreachable!(),
        }
        Ok(())
    }

    fn travel_sound(&self) -> Option<&'static str> {
        if matches!(
            self.phase,
            Phase::Approach(_) | Phase::Return(_) | Phase::RestoreRest(_),
        ) {
            match self.source {
                0 => Some("we011"),
                4 => Some("we011b"),
                _ => None,
            }
        } else {
            None
        }
    }

    fn capture_playback(&mut self) {
        self.playback_id = RoleController::get_role_controller(self.entity.clone())
            .unwrap()
            .inner::<RoleController>()
            .playback_id();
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
