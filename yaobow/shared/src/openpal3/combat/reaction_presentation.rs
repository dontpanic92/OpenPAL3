use anyhow::{Context, Result, bail};
use crosscom::ComRc;
use radiance::{comdef::IEntity, components::mesh::AnimatedMeshComponent};

use crate::openpal3::scene::{RoleAnimationRepeatMode, RoleController};

use super::{
    action_clips::CombatActionClips,
    actor_animation::ActorAnimation,
    battle::{BattleState, PhysicalActor},
};

fn reaction_clip_with(
    clips: CombatActionClips,
    slot: usize,
    actor: &PhysicalActor,
    current: &str,
) -> &'static str {
    // Native 0x50ebab rewinds an already-selected reaction instead of
    // choosing a new one, even if the guard flag changed between hits.
    if current == clips.be_attack {
        return clips.be_attack;
    }
    if current == clips.defence_be_attack {
        return clips.defence_be_attack;
    }
    if current == "b" {
        return "b";
    }
    if slot >= 5 {
        "b"
    } else if actor.vitals.defending {
        clips.defence_be_attack
    } else {
        clips.be_attack
    }
}

#[cfg(test)]
fn reaction_clip(slot: usize, actor: &PhysicalActor, current: &str) -> &'static str {
    reaction_clip_with(CombatActionClips::PAL3, slot, actor, current)
}

fn party_reaction_sound(slot: usize, defending: bool) -> Option<&'static str> {
    if slot >= 5 {
        None
    } else if defending {
        Some("we020")
    } else {
        ["we015", "we016", "we017", "we018", "we019"]
            .get(slot)
            .copied()
    }
}

pub(super) fn idle_clip_with(
    clips: CombatActionClips,
    slot: usize,
    actor: &PhysicalActor,
) -> &'static str {
    if slot >= 5 {
        "z1"
    } else if actor.vitals.current.hp <= 0 {
        clips.dead
    } else if actor.vitals.defending {
        clips.defence
    } else if actor.vitals.current.hp < actor.vitals.maximum.hp / 4
        && !(clips == CombatActionClips::PAL3A && slot == 2 && actor.transformed)
    {
        clips.dying
    } else {
        clips.pre_attack
    }
}

pub(super) fn peach_beast_model(battle: &BattleState, slot: usize, role: &RoleController) -> bool {
    battle.game() == crate::GameType::PAL3A && slot == 2 && role.model_name() == "106"
}

pub(super) fn missing_peach_beast_guard(
    battle: &BattleState,
    slot: usize,
    role: &RoleController,
    clip: &str,
) -> bool {
    let clips = battle.action_clips();
    peach_beast_model(battle, slot, role)
        && [clips.start_defence, clips.defence, clips.defence_be_attack].contains(&clip)
        && !role.prepare_anim(clip)
}

pub(super) fn pause_missing_guard(role: &RoleController) {
    // Retail selects no replacement action. Keep the rendered pose without playing a fallback.
    role.active_animation()
        .inner::<AnimatedMeshComponent>()
        .set_playback_paused(true);
}

pub(super) fn play_reaction_idle(
    battle: &BattleState,
    slot: usize,
    role: &RoleController,
) -> Result<()> {
    let actor = battle.actor(slot).context("Missing reaction idle actor")?;
    let clip = idle_clip_with(battle.action_clips(), slot, actor);
    if missing_peach_beast_guard(battle, slot, role, clip) {
        pause_missing_guard(role);
    } else if !role.try_play_anim(clip, RoleAnimationRepeatMode::Loop) {
        bail!("Missing reaction idle animation {clip}");
    }
    Ok(())
}

#[cfg(test)]
pub(super) fn idle_clip(slot: usize, actor: &PhysicalActor) -> &'static str {
    idle_clip_with(CombatActionClips::PAL3, slot, actor)
}

/// Native 0x513791, during fatal HP mutation, not reaction completion.
pub(super) fn restore_death_opacity(entity: &ComRc<IEntity>) -> Result<()> {
    let controller = RoleController::get_role_controller(entity.clone())
        .context("Missing death role controller")?;
    let role = controller.inner::<RoleController>();
    if !role.is_active() || role.auto_play_idle() {
        bail!("Death requires a battle-owned active role");
    }
    if !role.set_model_alpha(None) {
        bail!("Cannot restore death model opacity");
    }
    Ok(())
}

/// Native 0x50a1b0 recomputes condition23 opacity, unlike the fatal reset.
pub(in crate::openpal3) fn restore_status_opacity(
    entity: &ComRc<IEntity>,
    invulnerable: bool,
) -> Result<()> {
    let controller = RoleController::get_role_controller(entity.clone())
        .context("Missing status role controller")?;
    if !controller
        .inner::<RoleController>()
        .set_model_alpha(invulnerable.then_some(0.44))
    {
        bail!("Cannot restore status model opacity");
    }
    Ok(())
}

enum Phase {
    Reaction(Option<ActorAnimation>),
    RestoreIdle,
    Done,
}

#[derive(Default)]
pub struct ReactionStep {
    pub sound: Option<&'static str>,
    pub footstep_volume: Option<f32>,
    pub over: bool,
    pub hidden: bool,
    pub finished: bool,
}

impl ReactionStep {
    pub fn play_audio(
        &self,
        state: &mut crate::openpal3::states::global_state::GlobalState,
    ) -> std::io::Result<()> {
        if let Some(name) = self.sound {
            state.play_combat_sound(name)?;
        }
        // Gain requests address the actor's walking/weapon handles, not this cue.
        Ok(())
    }
}

/// Ordinary native 0x50eb00 reaction and 0x50bbd0 idle selection.
/// Zero HP affects the idle pose; normalized enabled state affects enemy drawing.
pub struct HitReaction {
    slot: usize,
    role_id: Option<u32>,
    entity: ComRc<IEntity>,
    playback_id: u64,
    mesh_playback_id: u64,
    initializing: bool,
    sound: Option<&'static str>,
    phase: Phase,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fatal_opacity_restores_cached_body_clips_without_changing_playback_or_inactive_roles() {
        let (entity, controller) = crate::openpal3::scene::blink_melee_fixture();
        let role = controller.inner::<RoleController>();
        for alpha in [0.5, -0.25, 0.44] {
            assert!(role.set_model_alpha(Some(alpha)));
            let role_id = role.playback_id();
            let mesh_id = role
                .active_animation()
                .inner::<AnimatedMeshComponent>()
                .playback_id();
            restore_death_opacity(&entity).unwrap();
            assert_eq!(role.model_alpha(), None);
            assert_eq!(role.playback_id(), role_id);
            assert_eq!(
                role.active_animation()
                    .inner::<AnimatedMeshComponent>()
                    .playback_id(),
                mesh_id
            );
            assert!(role.try_play_anim("z18", RoleAnimationRepeatMode::Loop));
            assert_eq!(role.model_alpha(), None);
        }
        assert!(role.set_model_alpha(Some(0.5)));
        role.set_active(false);
        assert!(restore_death_opacity(&entity).is_err());
        assert_eq!(role.model_alpha(), Some(0.5));
        entity.unload();
    }

    #[test]
    fn repeated_reaction_rewinds_selected_clip_even_after_guard_changes() {
        let mut actor = PhysicalActor::new(1, Default::default(), Default::default());
        actor.vitals.defending = true;
        assert_eq!(reaction_clip(2, &actor, "z04"), "z142");
        assert_eq!(reaction_clip(2, &actor, "z05"), "z05");
        actor.vitals.defending = false;
        assert_eq!(reaction_clip(2, &actor, "z142"), "z142");
        assert_eq!(party_reaction_sound(2, false), Some("we017"));
        assert_eq!(party_reaction_sound(2, true), Some("we020"));
    }

    #[test]
    #[ignore = "requires PAL3_REACTION_ORACLE from the original executable"]
    fn party_reaction_and_idle_choices_match_original_callbacks() {
        let oracle: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_REACTION_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        for case in oracle["cases"].as_array().unwrap() {
            let slot = case["slot"].as_u64().unwrap() as usize;
            let hp = case["hp"].as_i64().unwrap() as i32;
            let maximum = case["maximum"].as_i64().unwrap() as i32;
            let mut actor = PhysicalActor::new(
                1,
                crate::openpal3::states::stats::Attributes {
                    hp: maximum,
                    ..Default::default()
                },
                crate::openpal3::states::stats::Resources {
                    hp,
                    ..Default::default()
                },
            );
            actor.vitals.defending = case["defending"].as_bool().unwrap();
            let current = case["current"].as_u64().unwrap();
            let name = match current {
                33 => "z05",
                43 => "z142",
                _ => "z01",
            };
            let suppressed = case["condition14"].as_bool().unwrap();
            let mut events = vec![serde_json::json!(["gain", 0.25])];
            if !suppressed {
                if matches!(current, 33 | 43) {
                    events.push(serde_json::json!(["restart", 0]));
                } else {
                    let animation = match reaction_clip(slot, &actor, name) {
                        "z05" => 33,
                        "z142" => 43,
                        _ => unreachable!(),
                    };
                    events.push(serde_json::json!(["animation", animation]));
                }
            }
            events.push(serde_json::json!([
                "play",
                party_reaction_sound(slot, actor.vitals.defending).unwrap(),
                1
            ]));
            assert_eq!(
                serde_json::json!(events),
                case["steps"][0]["events"],
                "{case}"
            );
            assert_eq!(case["steps"][0]["finished"], false, "{case}");
            if !suppressed {
                assert_eq!(case["steps"][1]["finished"], false, "{case}");
                assert_eq!(case["steps"][2]["finished"], true, "{case}");
                let expected_idle = match idle_clip(slot, &actor) {
                    "z04" => 32,
                    "z17" => 46,
                    "z18" => 47,
                    "z141" => 42,
                    _ => unreachable!(),
                };
                assert_eq!(case["idle"].as_u64().unwrap(), expected_idle, "{case}");
            }
        }
    }
}
impl HitReaction {
    pub fn preflight(battle: &BattleState, slot: usize, entity: &ComRc<IEntity>) -> Result<()> {
        let actor = battle.actor(slot).context("Missing reaction actor")?;
        if !matches!(slot, 0..=10)
            || (slot >= 5 && actor.role_id.is_none())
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
        let clips = battle.action_clips();
        let clip = reaction_clip_with(clips, slot, actor, &role.active_animation_name());
        let party_idles = [clips.pre_attack, clips.dying, clips.dead, clips.defence];
        let idle = if peach_beast_model(battle, slot, role) {
            &[clips.pre_attack, clips.be_attack][..]
        } else if slot < 5 {
            &party_idles[..]
        } else {
            &["z1"][..]
        };
        for name in std::iter::once(clip).chain(idle.iter().copied()) {
            if !role.prepare_anim(name) && !missing_peach_beast_guard(battle, slot, role, name) {
                bail!("Missing reaction/idle animation {name}");
            }
        }
        Ok(())
    }

    pub fn start(battle: &BattleState, slot: usize, entity: ComRc<IEntity>) -> Result<Self> {
        Self::preflight(battle, slot, &entity)?;
        let actor = battle.actor(slot).unwrap();
        let controller = RoleController::get_role_controller(entity.clone()).unwrap();
        let role = controller.inner::<RoleController>();
        let current = role.active_animation_name();
        let clip = if peach_beast_model(battle, slot, role) && actor.vitals.defending {
            battle.action_clips().defence_be_attack
        } else {
            reaction_clip_with(battle.action_clips(), slot, actor, &current)
        };
        let animation = if missing_peach_beast_guard(battle, slot, role, clip) {
            pause_missing_guard(role);
            None
        } else {
            Some(
                if clip == current {
                    ActorAnimation::rewind_current(controller.clone())
                } else {
                    ActorAnimation::start(controller.clone(), clip)
                }
                .map_err(|error| anyhow::anyhow!("Cannot start hit reaction: {error:?}"))?,
            )
        };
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
            initializing: true,
            sound: party_reaction_sound(slot, actor.vitals.defending),
            phase: Phase::Reaction(animation),
        })
    }

    pub(super) fn relinquish_capture(&mut self) {
        if let Phase::Reaction(Some(animation)) = &mut self.phase {
            animation.relinquish_capture();
        }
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
        if self.initializing {
            self.initializing = false;
            return Ok(ReactionStep {
                sound: self.sound,
                footstep_volume: Some(0.25),
                ..Default::default()
            });
        }
        match &mut self.phase {
            Phase::Reaction(animation) => {
                let over = if let Some(animation) = animation {
                    let step = animation
                        .poll()
                        .map_err(|error| anyhow::anyhow!("Invalidated hit animation: {error:?}"))?;
                    step.finished || step.events.iter().any(|event| event.name == "over")
                } else {
                    true
                };
                // gbActor::Update (0x100034a2) generates over independently of
                // MV3 descriptors after updating the terminal pose.
                if over {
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
                        footstep_volume: Some(0.01),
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
                play_reaction_idle(battle, self.slot, role)?;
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
