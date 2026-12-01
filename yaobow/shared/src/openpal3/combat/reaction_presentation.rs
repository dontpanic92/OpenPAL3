use anyhow::{Context, Result, bail};
use crosscom::ComRc;
use radiance::{comdef::IEntity, components::mesh::AnimatedMeshComponent};

use crate::openpal3::scene::{RoleAnimationRepeatMode, RoleController};

use super::{
    actor_animation::ActorAnimation,
    battle::{BattleState, PhysicalActor},
};

fn reaction_clip(slot: usize, actor: &PhysicalActor) -> &'static str {
    if slot >= 5 {
        "b"
    } else if actor.vitals.defending {
        "z142"
    } else {
        "z05"
    }
}

pub(super) fn idle_clip(slot: usize, actor: &PhysicalActor) -> &'static str {
    if slot >= 5 {
        "z1"
    } else if actor.vitals.current.hp <= 0 {
        "z18"
    } else if actor.vitals.defending {
        "z141"
    } else if actor.vitals.current.hp < actor.vitals.maximum.hp / 4 {
        "z17"
    } else {
        "z04"
    }
}

enum Phase {
    Reaction(ActorAnimation),
    RestoreIdle,
    Done,
}

#[derive(Default)]
pub struct ReactionStep {
    pub over: bool,
    pub hidden: bool,
    pub finished: bool,
}

/// Ordinary native 0x50eb00 reaction and 0x50bbd0 idle selection.
/// Zero HP affects the idle pose; normalized enabled state affects enemy drawing.
pub struct HitReaction {
    slot: usize,
    role_id: Option<u32>,
    entity: ComRc<IEntity>,
    playback_id: u64,
    mesh_playback_id: u64,
    phase: Phase,
}

impl HitReaction {
    pub fn preflight(battle: &BattleState, slot: usize, entity: &ComRc<IEntity>) -> Result<()> {
        let actor = battle.actor(slot).context("Missing reaction actor")?;
        if !matches!(slot, 0 | 1 | 4 | 5..=10)
            || (slot >= 5
                && (actor.role_id.is_none() || matches!(actor.role_id, Some(720 | 738 | 739))))
            || actor.unsupported_turn_effects
            || actor.vitals.removed
        {
            bail!("Unsupported reaction actor");
        }
        let controller = RoleController::get_role_controller(entity.clone())
            .context("Missing reaction role controller")?;
        let role = controller.inner::<RoleController>();
        if !role.is_active() || role.auto_play_idle() {
            bail!("Reaction requires a battle-owned active role");
        }
        let clip = reaction_clip(slot, actor);
        let idle = if slot < 5 {
            &["z04", "z17", "z18", "z141"][..]
        } else {
            &["z1"][..]
        };
        for name in std::iter::once(clip).chain(idle.iter().copied()) {
            if !role.prepare_anim(name) {
                bail!("Missing reaction/idle animation {name}");
            }
        }
        Ok(())
    }

    pub fn start(battle: &BattleState, slot: usize, entity: ComRc<IEntity>) -> Result<Self> {
        Self::preflight(battle, slot, &entity)?;
        let actor = battle.actor(slot).unwrap();
        let controller = RoleController::get_role_controller(entity.clone()).unwrap();
        let animation = ActorAnimation::start(controller.clone(), reaction_clip(slot, actor))
            .map_err(|error| anyhow::anyhow!("Cannot start hit reaction: {error:?}"))?;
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
            phase: Phase::Reaction(animation),
        })
    }

    pub fn advance(&mut self, battle: &BattleState, group_valid: bool) -> Result<ReactionStep> {
        self.advance_inner(battle, group_valid, true)
    }

    pub(super) fn validate(&self, battle: &BattleState) -> Result<()> {
        let actor = battle.actor(self.slot).context("Missing reaction actor")?;
        let controller = RoleController::get_role_controller(self.entity.clone())
            .context("Missing reaction role controller")?;
        let role = controller.inner::<RoleController>();
        if !role.is_active()
            || role.playback_id() != self.playback_id
            || role
                .active_animation()
                .inner::<AnimatedMeshComponent>()
                .playback_id()
                != self.mesh_playback_id
            || actor.role_id != self.role_id
            || actor.vitals.removed
        {
            bail!("Invalidated hit reaction");
        }
        Ok(())
    }

    pub(super) fn advance_task(
        &mut self,
        battle: &BattleState,
        group_valid: bool,
    ) -> Result<ReactionStep> {
        self.advance_inner(battle, group_valid, false)
    }

    fn advance_inner(
        &mut self,
        battle: &BattleState,
        group_valid: bool,
        restore_idle: bool,
    ) -> Result<ReactionStep> {
        if matches!(self.phase, Phase::Done) {
            return Ok(ReactionStep {
                finished: true,
                ..Default::default()
            });
        }
        let actor = battle.actor(self.slot).context("Missing reaction actor")?;
        let controller = RoleController::get_role_controller(self.entity.clone())
            .context("Missing reaction role controller")?;
        let role = controller.inner::<RoleController>();
        self.validate(battle)?;
        if !group_valid {
            bail!("Invalidated hit reaction");
        }
        match &mut self.phase {
            Phase::Reaction(animation) => {
                let step = animation
                    .poll()
                    .map_err(|error| anyhow::anyhow!("Invalidated hit animation: {error:?}"))?;
                // gbActor::Update (0x100034a2) generates over independently of
                // MV3 descriptors after updating the terminal pose.
                if step.finished || step.events.iter().any(|event| event.name == "over") {
                    // Native 0x50ed79 clears task visibility at over. Party
                    // rendering ignores that flag (0x509e28); enemy rendering does not.
                    let hidden = self.slot >= 5 && !actor.vitals.enabled;
                    if hidden {
                        self.entity.set_visible(false);
                    }
                    self.phase = if restore_idle {
                        Phase::RestoreIdle
                    } else {
                        Phase::Done
                    };
                    Ok(ReactionStep {
                        over: true,
                        hidden,
                        finished: !restore_idle,
                        ..Default::default()
                    })
                } else {
                    Ok(ReactionStep::default())
                }
            }
            Phase::RestoreIdle => {
                let clip = idle_clip(self.slot, actor);
                if !role.try_play_anim(clip, RoleAnimationRepeatMode::Loop) {
                    bail!("Missing reaction idle animation {clip}");
                }
                self.playback_id = role.playback_id();
                self.mesh_playback_id = role
                    .active_animation()
                    .inner::<AnimatedMeshComponent>()
                    .playback_id();
                self.phase = Phase::Done;
                Ok(ReactionStep {
                    finished: true,
                    ..Default::default()
                })
            }
            Phase::Done => unreachable!(),
        }
    }
}
