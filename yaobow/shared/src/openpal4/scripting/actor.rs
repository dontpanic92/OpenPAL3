use std::{cell::Cell, fmt::Display, rc::Rc};

use radiance::{comdef::IEntityExt, math::Vec3};

use crate::{
    as_params,
    scripting::angelscript::{ContinuationState, ScriptVm},
};

use super::{Pal4FunctionState, get_str};
use crate::openpal4::{
    actor::{IPal4ActorAnimationControllerExt, Pal4ActorAnimationController},
    scene::{Pal4Scene, actor_animation_controller},
    vm_context::{Pal4VmContext, ScriptNpcGroundMotion},
};

pub(super) fn player_set_leader(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, leader_id: i32);

    vm.vm_context.set_script_leader(leader_id);

    Pal4FunctionState::Completed
}

pub(super) fn player_set_visible(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, player_id: i32, is_visible: i32);
    vm.vm_context()
        .set_script_player_visible(player_id as usize, is_visible as u8 != 0);
    Pal4FunctionState::Completed
}

pub(super) fn player_attach_collision(
    _: &str,
    vm: &mut ScriptVm<Pal4VmContext>,
) -> Pal4FunctionState {
    as_params!(vm, _player_id: i32);
    Pal4FunctionState::Completed
}

pub(super) fn player_detach_collision(
    _: &str,
    vm: &mut ScriptVm<Pal4VmContext>,
) -> Pal4FunctionState {
    as_params!(vm, _player_id: i32);
    Pal4FunctionState::Completed
}

pub(super) fn player_lock(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    vm.vm_context.lock_player(true);

    Pal4FunctionState::Completed
}

pub(super) fn player_unlock(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    vm.vm_context.lock_player(false);

    Pal4FunctionState::Completed
}

pub(super) fn set_npc_visible(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, npc_name: i32, is_visible: i32);

    if let Some(npc_name) = get_str(vm, npc_name as usize) {
        vm.vm_context_mut()
            .set_script_npc_visible(&npc_name, is_visible as u8 != 0);
    }

    Pal4FunctionState::Completed
}

pub(super) fn npc_create(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, npc_name: i32, model_name: i32, x: f32, y: f32, z: f32);
    let (Some(name), Some(model)) = (
        get_str(vm, npc_name as usize),
        get_str(vm, model_name as usize),
    ) else {
        log::warn!("giNpcCreate: invalid NPC name or model string");
        return Pal4FunctionState::Completed;
    };
    let context = vm.vm_context();
    if let Err(error) =
        context
            .scene
            .borrow()
            .create_script_npc(&context.loader, &name, &model, Vec3::new(x, y, z))
    {
        log::warn!("giNpcCreate: could not create {name:?} from {model:?}: {error:#}");
    }
    Pal4FunctionState::Completed
}

pub(super) fn npc_delete(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, npc_name: i32);
    if let Some(name) = get_str(vm, npc_name as usize) {
        vm.vm_context_mut().delete_script_npc(&name);
    } else {
        log::warn!("giNpcDelete: invalid NPC name string");
    }
    Pal4FunctionState::Completed
}

pub(super) fn npc_pause_beh(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, npc_name: i32);
    if let Some(name) = get_str(vm, npc_name as usize) {
        vm.vm_context()
            .scene
            .borrow_mut()
            .set_npc_behavior_paused(&name, true);
    } else {
        log::warn!("giNpcPauseBeh: invalid NPC name string");
    }
    Pal4FunctionState::Completed
}

pub(super) fn npc_resume_beh(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, npc_name: i32);
    if let Some(name) = get_str(vm, npc_name as usize) {
        vm.vm_context()
            .scene
            .borrow_mut()
            .set_npc_behavior_paused(&name, false);
    } else {
        log::warn!("giNpcResumeBeh: invalid NPC name string");
    }
    Pal4FunctionState::Completed
}

pub(super) fn player_get_leader(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    vm.set_ret_value(vm.vm_context.leader() as i32);
    Pal4FunctionState::Completed
}

pub(super) fn player_current_set_visible(
    _: &str,
    vm: &mut ScriptVm<Pal4VmContext>,
) -> Pal4FunctionState {
    as_params!(vm, is_visible: i32);
    let leader = vm.vm_context.leader();
    vm.vm_context()
        .set_script_player_visible(leader, is_visible as u8 != 0);
    Pal4FunctionState::Completed
}

pub(super) fn player_unhold_act(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, player_id: i32);
    vm.vm_context.player_unhold_script_action(player_id);
    Pal4FunctionState::Completed
}

pub(super) fn npc_unhold_act(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, file_str: i32);
    let name = get_str(vm, file_str as usize).unwrap_or_default();
    vm.vm_context.npc_unhold_script_action(&name);
    Pal4FunctionState::Completed
}

pub(super) fn player_random_position(
    _: &str,
    vm: &mut ScriptVm<Pal4VmContext>,
) -> Pal4FunctionState {
    as_params!(vm, player_id: i32, min_dist: f32, max_dist: f32);
    vm.vm_context
        .random_player_pos(player_id, min_dist, max_dist);
    Pal4FunctionState::Completed
}

pub(super) fn player_current_random_position(
    _: &str,
    vm: &mut ScriptVm<Pal4VmContext>,
) -> Pal4FunctionState {
    as_params!(vm, min_dist: f32, max_dist: f32);
    vm.vm_context.random_current_player_pos(min_dist, max_dist);
    Pal4FunctionState::Completed
}

pub(super) fn all_player_garb2(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    for slot in 0..3 {
        vm.vm_context.set_player_costume(slot, true);
    }
    Pal4FunctionState::Completed
}

pub(super) fn player_garb2(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, player_id: i32);
    vm.vm_context.set_player_costume(player_id, true);
    Pal4FunctionState::Completed
}

pub(super) fn all_player_garb1(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    for slot in 0..3 {
        vm.vm_context.set_player_costume(slot, false);
    }
    Pal4FunctionState::Completed
}

pub(super) fn player_garb1(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, player_id: i32);
    vm.vm_context.set_player_costume(player_id, false);
    Pal4FunctionState::Completed
}

fn player_emotion(context: &Pal4VmContext, slot: usize, expression: Option<&str>) {
    let player = context.scene.borrow().try_get_player(slot);
    if let Some(controller) = player.as_ref().and_then(actor_animation_controller) {
        let actor = controller.inner::<Pal4ActorAnimationController>();
        if let Some(expression) = expression {
            actor.set_emotion(expression);
        } else {
            actor.reset_emotion();
        }
    } else {
        log::debug!("PAL4 emotion: party slot {slot} has no actor");
    }
}

pub(super) fn player_set_emotion(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, player_id: i32, expression: i32);
    if let Some(expression) = get_str(vm, expression as usize) {
        player_emotion(vm.vm_context(), player_id as usize, Some(&expression));
    } else {
        log::warn!("giPlayerSetEmotion: invalid expression string");
    }
    Pal4FunctionState::Completed
}

pub(super) fn player_reset_emotion(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, player_id: i32);
    player_emotion(vm.vm_context(), player_id as usize, None);
    Pal4FunctionState::Completed
}

pub(super) fn player_current_set_emotion(
    _: &str,
    vm: &mut ScriptVm<Pal4VmContext>,
) -> Pal4FunctionState {
    as_params!(vm, expression: i32);
    if let Some(expression) = get_str(vm, expression as usize) {
        let context = vm.vm_context();
        player_emotion(context, context.leader(), Some(&expression));
    } else {
        log::warn!("giPlayerCurrentSetEmotion: invalid expression string");
    }
    Pal4FunctionState::Completed
}

pub(super) fn player_current_reset_emotion(
    _: &str,
    vm: &mut ScriptVm<Pal4VmContext>,
) -> Pal4FunctionState {
    let context = vm.vm_context();
    player_emotion(context, context.leader(), None);
    Pal4FunctionState::Completed
}

pub(super) fn lingsha_legs_injured(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, injured_file_str: i32);
    let texture = get_str(vm, injured_file_str as usize).unwrap_or_default();
    lingsha_leg_texture(vm.vm_context(), Some(&texture));
    Pal4FunctionState::Completed
}

pub(super) fn lingsha_legs_healing(
    _: &str,
    vm: &mut ScriptVm<Pal4VmContext>,
) -> Pal4FunctionState {
    lingsha_leg_texture(vm.vm_context(), None);
    Pal4FunctionState::Completed
}

fn lingsha_leg_texture(context: &Pal4VmContext, replacement: Option<&str>) {
    let actor = context.scene.borrow().try_get_player(1);
    if let Some(controller) = actor.as_ref().and_then(actor_animation_controller) {
        controller
            .inner::<Pal4ActorAnimationController>()
            .set_leg_texture(replacement);
    }
}

pub(super) fn npc_set_emotion(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, name: i32, expression: i32);
    if let (Some(name), Some(expression)) = (
        get_str(vm, name as usize),
        get_str(vm, expression as usize),
    ) {
        if let Some(controller) = vm.vm_context().scene.borrow().get_npc_controller(&name) {
            controller
                .inner::<Pal4ActorAnimationController>()
                .set_emotion(&expression);
        } else {
            log::debug!("giNpcSetEmotion: no actor named {name:?}");
        }
    } else {
        log::warn!("giNpcSetEmotion: invalid NPC name or expression string");
    }
    Pal4FunctionState::Completed
}

pub(super) fn npc_reset_emotion(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, name: i32);
    if let Some(name) = get_str(vm, name as usize) {
        if let Some(controller) = vm.vm_context().scene.borrow().get_npc_controller(&name) {
            controller
                .inner::<Pal4ActorAnimationController>()
                .reset_emotion();
        } else {
            log::debug!("giNpcResetEmotion: no actor named {name:?}");
        }
    } else {
        log::warn!("giNpcResetEmotion: invalid NPC name string");
    }
    Pal4FunctionState::Completed
}

pub(super) fn player_current_get_pos_x(
    _: &str,
    vm: &mut ScriptVm<Pal4VmContext>,
) -> Pal4FunctionState {
    let p = vm.vm_context.get_player_pos(-1);
    vm.set_ret_value(p.x);
    Pal4FunctionState::Completed
}

pub(super) fn player_current_get_pos_y(
    _: &str,
    vm: &mut ScriptVm<Pal4VmContext>,
) -> Pal4FunctionState {
    let p = vm.vm_context.get_player_pos(-1);
    vm.set_ret_value(p.y);
    Pal4FunctionState::Completed
}

pub(super) fn player_current_get_pos_z(
    _: &str,
    vm: &mut ScriptVm<Pal4VmContext>,
) -> Pal4FunctionState {
    let p = vm.vm_context.get_player_pos(-1);
    vm.set_ret_value(p.z);
    Pal4FunctionState::Completed
}

pub(super) fn player_set_pos_rot(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, player_id: i32, x: f32, y: f32, z: f32, rot: f32);
    set_indexed_player_pose(
        &vm.vm_context.scene.borrow(),
        player_id,
        Vec3::new(x, y, z),
        rot,
    );
    Pal4FunctionState::Completed
}

fn set_indexed_player_pose(scene: &Pal4Scene, player: i32, position: Vec3, yaw: f32) {
    let Some(actor) = usize::try_from(player)
        .ok()
        .and_then(|slot| scene.try_get_player(slot))
    else {
        log::debug!("giPlayerSetPosRot1: invalid party slot {player}");
        return;
    };
    actor
        .transform()
        .borrow_mut()
        .set_position(&position)
        .clear_rotation()
        .rotate_axis_angle_local(&Vec3::UP, yaw.to_radians());
}

#[test]
fn indexed_player_pose_does_not_treat_invalid_slots_as_the_leader() {
    let scene = Pal4Scene::new_empty();
    let other = scene.get_player(0);
    let actor = scene.get_player(1);
    actor.set_visible(false);
    let position = Vec3::new(126.8965, 235.3716, -448.4559);
    for invalid in [-1, 4] {
        set_indexed_player_pose(&scene, invalid, position, 274.);
    }
    assert_eq!(other.transform().borrow().position().norm(), 0.);
    assert_eq!(actor.transform().borrow().position().norm(), 0.);

    set_indexed_player_pose(&scene, 1, position, 274.);
    assert_eq!(
        Vec3::sub(&actor.transform().borrow().position(), &position).norm(),
        0.
    );
    assert_eq!(other.transform().borrow().position().norm(), 0.);
    let transform = actor.transform();
    assert!((transform.borrow().matrix()[0][2] - 274_f32.to_radians().sin()).abs() < 0.0001);
    assert!(!actor.visible());
}

pub(super) fn player_set_pos_rot_npc(
    _: &str,
    vm: &mut ScriptVm<Pal4VmContext>,
) -> Pal4FunctionState {
    as_params!(vm, npc_str: i32, x: f32, y: f32, z: f32, rot: f32);
    let name = get_str(vm, npc_str as usize).unwrap_or_default();
    vm.vm_context.npc_set_pos(&name, &Vec3::new(x, y, z));
    vm.vm_context.npc_set_ang(&name, rot);
    Pal4FunctionState::Completed
}

pub(super) fn reset_player_to_jump_start(
    _: &str,
    vm: &mut ScriptVm<Pal4VmContext>,
) -> Pal4FunctionState {
    vm.vm_context.reset_leap();
    Pal4FunctionState::Completed
}

pub(super) fn pet_show(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, show_pet: i32);
    vm.vm_context.set_field_pet_visible(show_pet as u8 != 0);
    Pal4FunctionState::Completed
}

fn wait_player_do_action(player: i32, flag: i32, sync: i32, started: bool) -> Pal4FunctionState {
    wait_actor_do_action(player, flag, sync, started, move |vm| {
        vm.vm_context.player_do_action_sync_completed(player, flag)
    })
}

fn wait_actor_do_action(
    actor: impl Display + 'static,
    flag: i32,
    sync: i32,
    started: bool,
    completed: impl Fn(&mut ScriptVm<Pal4VmContext>) -> bool + 'static,
) -> Pal4FunctionState {
    if !started || sync as u8 == 0 {
        return Pal4FunctionState::Completed;
    }
    if flag < -1 || flag == 0 {
        // The waiter is admitted even though the task cannot complete on its own.
        return Pal4FunctionState::Yield(Box::new(|_, _| ContinuationState::Loop));
    }

    let mut waited = 0.0f32;
    Pal4FunctionState::Yield(Box::new(move |vm, delta_sec| {
        if completed(vm) {
            ContinuationState::Completed
        } else {
            waited += delta_sec;
            if waited > END_ACTION_TIMEOUT_SEC {
                log::warn!(
                    "PAL4 DoAction({actor}, flag={flag}): action did not complete within {END_ACTION_TIMEOUT_SEC}s; continuing"
                );
                return ContinuationState::Completed;
            }
            ContinuationState::Loop
        }
    }))
}

pub(super) fn player_do_action(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, player: i32, action_str: i32, flag: i32, sync: i32);

    if indexed_action_player("giPlayerDoAction", player).is_none() {
        return Pal4FunctionState::Completed;
    }
    let Some(action) = get_str(vm, action_str as usize) else {
        log::warn!("giPlayerDoAction: invalid action name argument");
        return Pal4FunctionState::Completed;
    };
    let started = vm.vm_context.player_do_action(player, &action, flag);
    wait_player_do_action(player, flag, sync, started)
}

fn indexed_action_player(host: &str, player: i32) -> Option<usize> {
    let count = super::super::states::persistent_state::PLAYER_COUNT as i32;
    if !(0..count).contains(&player) {
        log::warn!("{host}: invalid party slot {player}");
        return None;
    }
    Some(player as usize)
}

const END_ACTION_TIMEOUT_SEC: f32 = 10.0;

pub(super) fn player_end_action(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, player_id: i32);

    let Some(player) = indexed_action_player("giPlayerEndAction", player_id) else {
        return Pal4FunctionState::Completed;
    };
    wait_player_action_model_end(vm, player)
}

fn wait_player_end_action(vm: &mut ScriptVm<Pal4VmContext>, player_id: i32) -> Pal4FunctionState {
    vm.vm_context.player_unhold_act(player_id);

    let mut waited = 0.;
    Pal4FunctionState::Yield(Box::new(move |vm, delta_sec| {
        if vm.vm_context.player_act_completed(player_id) {
            return ContinuationState::Completed;
        }
        waited += delta_sec;
        if waited > END_ACTION_TIMEOUT_SEC {
            log::warn!("giPlayerEndActionRepeat({player_id}): action did not complete; continuing");
            return ContinuationState::Completed;
        }
        ContinuationState::Loop
    }))
}

pub(super) fn player_current_do_action(
    _: &str,
    vm: &mut ScriptVm<Pal4VmContext>,
) -> Pal4FunctionState {
    as_params!(vm, action_str: i32, flag: i32, sync: i32);

    let Some(action) = get_str(vm, action_str as usize) else {
        log::warn!("giPlayerCurrentDoAction: invalid action name argument");
        return Pal4FunctionState::Completed;
    };
    let player = vm.vm_context.leader() as i32;
    let started = vm.vm_context.player_do_action(player, &action, flag);
    wait_player_do_action(player, flag, sync, started)
}

pub(super) fn player_current_end_action(
    _: &str,
    vm: &mut ScriptVm<Pal4VmContext>,
) -> Pal4FunctionState {
    let player = vm.vm_context.leader();
    wait_player_action_model_end(vm, player)
}

fn wait_player_action_model_end(
    vm: &mut ScriptVm<Pal4VmContext>,
    player: usize,
) -> Pal4FunctionState {
    if !vm.vm_context.begin_player_end_action(player) {
        return Pal4FunctionState::Completed;
    }
    let mut waited = 0.;
    Pal4FunctionState::Yield(Box::new(move |vm, delta_sec| {
        if vm.vm_context.player_end_action_completed(player) {
            return ContinuationState::Completed;
        }
        waited += delta_sec;
        if waited > END_ACTION_TIMEOUT_SEC {
            log::warn!("PAL4 player EndAction({player}): action did not complete; continuing");
            return ContinuationState::Completed;
        }
        ContinuationState::Loop
    }))
}

#[cfg(test)]
#[test]
fn actor_do_action_wait_uses_the_low_byte_even_for_looping_actions() {
    for flag in [-2, -1, 0, 1, 2] {
        for (sync, waiting) in [(0, false), (1, true), (2, true), (256, false), (257, true)] {
            assert_eq!(
                matches!(
                    wait_actor_do_action("MN001", flag, sync, true, |_| unreachable!()),
                    Pal4FunctionState::Yield(_)
                ),
                waiting,
                "flag {flag}, sync {sync}"
            );
        }
    }
    assert!(matches!(
        wait_actor_do_action("MN001", 1, 1, false, |_| unreachable!()),
        Pal4FunctionState::Completed
    ));
}

#[cfg(test)]
#[test]
fn indexed_player_action_rejects_out_of_range_slots_without_leader_aliasing() {
    assert_eq!(indexed_action_player("fixture", 0), Some(0));
    assert_eq!(indexed_action_player("fixture", 3), Some(3));
    assert_eq!(indexed_action_player("fixture", -1), None);
    assert_eq!(indexed_action_player("fixture", 4), None);
}

pub(super) fn player_set_pos(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, player_id: i32, x: f32, y: f32, z: f32);
    vm.vm_context
        .set_script_player_pos(player_id, &Vec3::new(x, y, z));
    Pal4FunctionState::Completed
}

pub(super) fn player_current_set_pos(
    _: &str,
    vm: &mut ScriptVm<Pal4VmContext>,
) -> Pal4FunctionState {
    as_params!(vm, x:f32, y:f32, z:f32);
    vm.vm_context.set_script_player_pos(-1, &Vec3::new(x, y, z));
    Pal4FunctionState::Completed
}

pub(super) fn player_set_rot(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, _player_id: i32, rot_file_str: i32);
    let rot_file = get_str(vm, rot_file_str as usize).unwrap();
    println!("rot_file {}", rot_file);

    Pal4FunctionState::Completed
}

pub(super) fn player_set_ang(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, player_id: i32, ang: f32);
    vm.vm_context.set_indexed_player_ang(player_id, ang);
    Pal4FunctionState::Completed
}

pub(super) fn player_current_set_ang(
    _: &str,
    vm: &mut ScriptVm<Pal4VmContext>,
) -> Pal4FunctionState {
    as_params!(vm, ang: f32);

    vm.vm_context.set_player_ang(-1, ang);

    Pal4FunctionState::Completed
}

pub(super) fn player_face_to_player(
    _: &str,
    vm: &mut ScriptVm<Pal4VmContext>,
) -> Pal4FunctionState {
    as_params!(vm, source: i32, target: i32, sync: i32);
    let turn = vm.vm_context.start_player_facing_player(source, target);
    wait_actor_task(turn, sync)
}

pub(super) fn player_set_dir(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, player_id: i32, direction: f32, sync: i32);

    let Some(slot) = vm
        .vm_context
        .start_indexed_player_turn(player_id, direction)
    else {
        return Pal4FunctionState::Completed;
    };
    wait_player_turn(vm, slot as i32, sync as u8 != 0)
}

fn wait_player_turn(
    vm: &mut ScriptVm<Pal4VmContext>,
    player_id: i32,
    sync: bool,
) -> Pal4FunctionState {
    if sync && vm.vm_context.player_rotating(player_id) {
        Pal4FunctionState::Yield(Box::new(move |vm, _| {
            if vm.vm_context.player_rotating(player_id) {
                ContinuationState::Loop
            } else {
                ContinuationState::Completed
            }
        }))
    } else {
        Pal4FunctionState::Completed
    }
}

pub(super) fn player_face_to_npc(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, player_id: i32, npc_str: i32, sync: i32);
    let turn = get_str(vm, npc_str as usize)
        .and_then(|name| vm.vm_context.start_player_facing_npc(player_id, &name));
    wait_actor_task(turn, sync)
}

fn wait_player_move(
    vm: &mut ScriptVm<Pal4VmContext>,
    player_id: i32,
    wait: bool,
) -> Pal4FunctionState {
    if wait && vm.vm_context.player_moving(player_id) {
        Pal4FunctionState::Yield(Box::new(move |vm, _| {
            if vm.vm_context.player_moving(player_id) {
                ContinuationState::Loop
            } else {
                ContinuationState::Completed
            }
        }))
    } else {
        Pal4FunctionState::Completed
    }
}

fn wait_npc_move(
    vm: &mut ScriptVm<Pal4VmContext>,
    npc_name: String,
    sync: i32,
) -> Pal4FunctionState {
    if sync == 1 && vm.vm_context.npc_moving(&npc_name) {
        Pal4FunctionState::Yield(Box::new(move |vm, _| {
            if vm.vm_context.npc_moving(&npc_name) {
                ContinuationState::Loop
            } else {
                ContinuationState::Completed
            }
        }))
    } else {
        Pal4FunctionState::Completed
    }
}

pub(super) fn player_walk_to(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, player_id:i32, x:f32, y:f32, z:f32, sync:i32);

    vm.vm_context
        .player_to(player_id, &Vec3::new(x, y, z), false);
    wait_player_move(vm, player_id, sync == 1)
}

fn run_to_wait_requested(sync: i32) -> bool {
    sync & 0xff != 0
}

pub(super) fn player_run_to(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, player_id:i32, x:f32, y:f32, z:f32, sync:i32);

    vm.vm_context
        .player_to(player_id, &Vec3::new(x, y, z), true);
    wait_player_move(vm, player_id, run_to_wait_requested(sync))
}

#[test]
fn indexed_run_to_uses_only_the_low_byte_for_waiting() {
    for (sync, waits) in [
        (0, false),
        (1, true),
        (2, true),
        (0x100, false),
        (0x101, true),
    ] {
        assert_eq!(run_to_wait_requested(sync), waits, "sync = {sync:#x}");
    }
}

pub(super) fn player_current_walk_to(
    _: &str,
    vm: &mut ScriptVm<Pal4VmContext>,
) -> Pal4FunctionState {
    as_params!(vm, x: f32, y: f32, z: f32, sync: i32);
    vm.vm_context.player_to(-1, &Vec3::new(x, y, z), false);
    wait_player_move(vm, -1, sync == 1)
}

pub(super) fn player_back_to(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, player_id:i32, x:f32, y:f32, z:f32, sync:i32);

    vm.vm_context.player_back_to(player_id, &Vec3::new(x, y, z));
    wait_player_move(vm, player_id, sync == 1)
}

pub(super) fn player_blend_out(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm,player:i32,duration:f32,sync:i32);
    player_blend(vm, player, duration, sync, false)
}

pub(super) fn player_blend_in(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm,player:i32,duration:f32,sync:i32);
    player_blend(vm, player, duration, sync, true)
}

fn player_blend(
    vm: &mut ScriptVm<Pal4VmContext>,
    player: i32,
    duration: f32,
    sync: i32,
    visible: bool,
) -> Pal4FunctionState {
    let completed = vm.vm_context.blend_player(player, duration, visible);
    wait_actor_task(Some(completed), sync)
}

pub(super) fn wait_actor_task(completed: Option<Rc<Cell<bool>>>, sync: i32) -> Pal4FunctionState {
    if sync as u8 != 0
        && let Some(completed) = completed
        && !completed.get()
    {
        Pal4FunctionState::Yield(Box::new(move |_, _| {
            if completed.get() {
                ContinuationState::Completed
            } else {
                ContinuationState::Loop
            }
        }))
    } else {
        Pal4FunctionState::Completed
    }
}

pub(super) fn player_face_to_current_player(
    _: &str,
    vm: &mut ScriptVm<Pal4VmContext>,
) -> Pal4FunctionState {
    as_params!(vm, player_id: i32, _sync: i32);
    let target = vm.vm_context.get_player_pos(-1);
    vm.vm_context.face_player_to_pos(player_id, &target);
    Pal4FunctionState::Completed
}

pub(super) fn current_player_face_to_npc(
    _: &str,
    vm: &mut ScriptVm<Pal4VmContext>,
) -> Pal4FunctionState {
    as_params!(vm, npc_str: i32, sync: i32);
    let turn = get_str(vm, npc_str as usize)
        .and_then(|name| vm.vm_context.start_current_player_facing_npc(&name));
    wait_actor_task(turn, sync)
}

pub(super) fn player_do_action_repeat(
    _: &str,
    vm: &mut ScriptVm<Pal4VmContext>,
) -> Pal4FunctionState {
    as_params!(vm, player: i32, action_str: i32);
    let action = get_str(vm, action_str as usize).unwrap();
    vm.vm_context.player_do_action(player, &action, 0);

    Pal4FunctionState::Completed
}

pub(super) fn player_end_action_repeat(
    _: &str,
    vm: &mut ScriptVm<Pal4VmContext>,
) -> Pal4FunctionState {
    as_params!(vm, player_id: i32);
    wait_player_end_action(vm, player_id)
}

pub(super) fn player_end_move(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, player_id: i32);
    wait_actor_task(vm.vm_context.start_player_end_move(Some(player_id)), 1)
}

pub(super) fn current_player_end_move(
    _: &str,
    vm: &mut ScriptVm<Pal4VmContext>,
) -> Pal4FunctionState {
    wait_actor_task(vm.vm_context.start_player_end_move(None), 1)
}

pub(super) fn npc_walk_to(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, npc_file_str: i32, x: f32, y: f32, z: f32, sync: i32);

    let npc_name = get_str(vm, npc_file_str as usize).unwrap();
    vm.vm_context.npc_walk_to(&npc_name, &Vec3::new(x, y, z));
    wait_npc_move(vm, npc_name, sync)
}

pub(super) fn npc_run_to(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, npc_file_str: i32, x: f32, y: f32, z: f32, sync: i32);

    let task = get_str(vm, npc_file_str as usize).and_then(|name| {
        vm.vm_context
            .start_npc_ground_move(&name, Vec3::new(x, y, z), ScriptNpcGroundMotion::Run)
    });
    wait_actor_task(task, sync)
}

pub(super) fn npc_back_to(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, npc_file_str: i32, x: f32, y: f32, z: f32, sync: i32);

    let task = get_str(vm, npc_file_str as usize).and_then(|name| {
        vm.vm_context
            .start_npc_ground_move(&name, Vec3::new(x, y, z), ScriptNpcGroundMotion::Back)
    });
    wait_actor_task(task, sync)
}

pub(super) fn npc_do_action(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, npc_file_str: i32, action_file_str: i32, flag: i32, sync: i32);
    let name = get_str(vm, npc_file_str as usize).unwrap_or_default();
    let action = get_str(vm, action_file_str as usize).unwrap_or_default();
    let Some((npc, controller)) = vm.vm_context.npc_do_action(&name, &action, flag) else {
        return Pal4FunctionState::Completed;
    };
    wait_actor_do_action(name, flag, sync, true, move |_| {
        !npc.enabled() || controller.do_action_sync_completed(flag)
    })
}

pub(super) fn npc_end_action(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, npc_file_str: i32, _end_action: i32);
    let name = get_str(vm, npc_file_str as usize).unwrap_or_default();
    let Some(poll) = begin_npc_end_action(&vm.vm_context.scene.borrow(), &name) else {
        return Pal4FunctionState::Completed;
    };
    Pal4FunctionState::Yield(Box::new(move |_, _| poll()))
}

fn begin_npc_end_action(
    scene: &Pal4Scene,
    name: &str,
) -> Option<impl Fn() -> ContinuationState + use<>> {
    let npc = scene.get_npc(name)?;
    let controller = actor_animation_controller(&npc)?;
    controller
        .inner::<Pal4ActorAnimationController>()
        .release_script_action_hold();

    Some(move || {
        if !npc.enabled() {
            return ContinuationState::Completed;
        }
        if !controller.animation_completed() {
            return ContinuationState::Loop;
        }
        controller
            .inner::<Pal4ActorAnimationController>()
            .finish_script_action();
        ContinuationState::Completed
    })
}

#[cfg(test)]
#[test]
#[ignore = "requires original PAL4 actors; set PAL4_ASSET_ROOT"]
fn npc_end_action_polls_the_submitted_npc_after_same_name_replacement() {
    use radiance::comdef::IEntityExt;

    use crate::openpal4::{
        actor::Pal4ActorAnimation, object_blend::tests::eft_fixture_loader, scene::TAG_NPC,
    };

    let archive = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap())
        .join("gamedata/PALActor.cpk");
    let loader = eft_fixture_loader(mini_fs::MiniFs::new(false).mount(
        "/gamedata/PALActor",
        packfs::cpk::CpkFs::new(archive).unwrap(),
    ));
    let hold = loader
        .load_amf("261", "C07")
        .into_iter()
        .find(|event| event.name.eq_ignore_ascii_case("hold"))
        .unwrap()
        .tick;
    let scene = Pal4Scene::new_empty();
    let original = loader.load_actor("MN001", "261", None).unwrap();
    let replacement = loader.load_actor("MN001", "261", None).unwrap();
    let original_controller = actor_animation_controller(&original).unwrap();
    let replacement_controller = actor_animation_controller(&replacement).unwrap();
    let original_actor = original_controller.inner::<Pal4ActorAnimationController>();
    let replacement_actor = replacement_controller.inner::<Pal4ActorAnimationController>();
    original.add_tag(TAG_NPC);
    scene.scene.add_entity(original.clone());
    scene.scene.load();
    original_actor.play_script_action("C07", -1).unwrap();
    scene.scene.update(hold);
    let poll = begin_npc_end_action(&scene, "MN001").unwrap();

    original.remove_tag(TAG_NPC);
    replacement.add_tag(TAG_NPC);
    scene.scene.add_entity(replacement.clone());
    assert_eq!(
        scene.get_npc("MN001").unwrap().ptr_value(),
        replacement.ptr_value()
    );
    assert!(replacement_controller.animation_completed());
    assert!(matches!(poll(), ContinuationState::Loop));

    replacement_actor.play_script_action("C07", -1).unwrap();
    scene.scene.update(hold);
    assert!(!replacement_controller.animation_completed());
    assert!(matches!(poll(), ContinuationState::Completed));
    assert_eq!(original_actor.current(), Pal4ActorAnimation::Idle);
    assert_ne!(replacement_actor.current(), Pal4ActorAnimation::Idle);
}

pub(super) fn npc_set_pos(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, npc_str: i32, x: f32, y: f32, z: f32);
    if let Some(name) = get_str(vm, npc_str as usize) {
        vm.vm_context
            .set_script_npc_position(&name, &Vec3::new(x, y, z));
    }
    Pal4FunctionState::Completed
}

pub(super) fn npc_set_rot(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, npc_str: i32, rot_str: i32);
    // PAL4 passes a string token resolved via lookup tables we don't
    // model yet. Forward numeric literals; otherwise leave the
    // rotation untouched.
    if let Some(s) = get_str(vm, rot_str as usize) {
        if let Ok(ang) = s.trim().parse::<f32>() {
            let name = get_str(vm, npc_str as usize).unwrap_or_default();
            vm.vm_context.npc_set_ang(&name, ang);
        }
    }
    Pal4FunctionState::Completed
}

pub(super) fn npc_set_dir(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, npc_str: i32, direction: f32, sync: i32);
    let admitted =
        get_str(vm, npc_str as usize).filter(|name| vm.vm_context.npc_rotate_to(name, direction));
    wait_npc_set_dir(admitted, sync)
}

fn wait_npc_set_dir(admitted: Option<String>, sync: i32) -> Pal4FunctionState {
    if sync as u8 != 0
        && let Some(name) = admitted
    {
        Pal4FunctionState::Yield(Box::new(move |vm, _| {
            if vm.vm_context.npc_rotating(&name) {
                ContinuationState::Loop
            } else {
                ContinuationState::Completed
            }
        }))
    } else {
        Pal4FunctionState::Completed
    }
}

#[cfg(test)]
#[test]
fn npc_set_dir_waits_only_for_admitted_tasks_with_a_nonzero_sync_byte() {
    for (sync, waiting) in [(0, false), (1, true), (2, true), (256, false), (257, true)] {
        assert_eq!(
            matches!(
                wait_npc_set_dir(Some("MN001".into()), sync),
                Pal4FunctionState::Yield(_)
            ),
            waiting
        );
        assert!(matches!(
            wait_npc_set_dir(None, sync),
            Pal4FunctionState::Completed
        ));
    }
}

pub(super) fn npc_face_to_npc(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, npc1_str: i32, npc2_str: i32, sync: i32);
    let turn = get_str(vm, npc1_str as usize)
        .zip(get_str(vm, npc2_str as usize))
        .and_then(|(source, target)| vm.vm_context.start_npc_facing_npc(&source, &target));
    wait_actor_task(turn, sync)
}

pub(super) fn npc_face_to_player(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, npc_str: i32, player_id: i32, sync: i32);
    let turn = get_str(vm, npc_str as usize)
        .and_then(|name| vm.vm_context.start_npc_facing_player(&name, player_id));
    wait_actor_task(turn, sync)
}

pub(super) fn npc_blend_out(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    npc_blend(vm, false)
}

pub(super) fn npc_blend_in(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    npc_blend(vm, true)
}

fn npc_blend(vm: &mut ScriptVm<Pal4VmContext>, visible: bool) -> Pal4FunctionState {
    as_params!(vm, npc_file_str: i32, duration: f32, sync: i32);
    let completed = get_str(vm, npc_file_str as usize)
        .and_then(|name| vm.vm_context.blend_npc(&name, duration, visible));
    wait_actor_task(completed, sync)
}

pub(super) fn npc_face_to_current_player(
    _: &str,
    vm: &mut ScriptVm<Pal4VmContext>,
) -> Pal4FunctionState {
    as_params!(vm, npc_str: i32, sync: i32);
    let turn = get_str(vm, npc_str as usize)
        .and_then(|name| vm.vm_context.start_npc_facing_current_player(&name));
    wait_actor_task(turn, sync)
}

#[cfg(test)]
#[test]
fn actor_facing_wait_respects_the_low_byte_and_task_admission() {
    for (sync, waiting) in [(0, false), (1, true), (2, true), (256, false)] {
        assert_eq!(
            matches!(
                wait_actor_task(Some(Rc::new(Cell::new(false))), sync),
                Pal4FunctionState::Yield(_)
            ),
            waiting
        );
    }
    assert!(matches!(
        wait_actor_task(None, 1),
        Pal4FunctionState::Completed
    ));
}

pub(super) fn npc_reset_dir(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, npc_file_str: i32);
    let task =
        get_str(vm, npc_file_str as usize).and_then(|name| vm.vm_context.npc_reset_dir(&name));
    wait_actor_task(task, 1)
}

pub(super) fn npc_do_action_repeat(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, npc_file_str: i32, action_file_str: i32);
    let name = get_str(vm, npc_file_str as usize).unwrap_or_default();
    let action = get_str(vm, action_file_str as usize).unwrap_or_default();
    let _ = vm.vm_context.npc_do_action(&name, &action, 0);
    Pal4FunctionState::Completed
}

pub(super) fn npc_end_action_repeat(
    _: &str,
    vm: &mut ScriptVm<Pal4VmContext>,
) -> Pal4FunctionState {
    as_params!(vm, npc_file_str: i32);
    let name = get_str(vm, npc_file_str as usize).unwrap_or_default();
    vm.vm_context.npc_unhold_act(&name);
    Pal4FunctionState::Completed
}

pub(super) fn npc_end_move(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, npc_str: i32);
    let Some(name) = get_str(vm, npc_str as usize) else {
        log::warn!("giNpcEndMove: invalid NPC name argument");
        return Pal4FunctionState::Completed;
    };
    wait_actor_task(vm.vm_context.start_npc_end_move(name), 1)
}

pub(super) fn npc_set_ang(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, npc_str: i32, ang: f32);
    if let Some(name) = get_str(vm, npc_str as usize) {
        vm.vm_context.set_script_npc_angle(&name, ang);
    }
    Pal4FunctionState::Completed
}

pub(super) fn player_current_face_to_gob(
    _: &str,
    vm: &mut ScriptVm<Pal4VmContext>,
) -> Pal4FunctionState {
    as_params!(vm, gob_name: i32, sync: i32);
    let Some(name) = get_str(vm, gob_name as usize) else {
        log::warn!("giPlayerCurrentFaceToGOB: invalid GOB name argument");
        return Pal4FunctionState::Completed;
    };
    if let Some(player) = vm.vm_context.turn_current_player_to_gob(&name) {
        return wait_player_turn(vm, player as i32, sync as u8 != 0);
    }
    Pal4FunctionState::Completed
}

pub(super) fn player_current_movement(
    _: &str,
    vm: &mut ScriptVm<Pal4VmContext>,
) -> Pal4FunctionState {
    as_params!(vm, duration: f32, x: f32, y: f32, z: f32, sync: i32);
    let task = vm
        .vm_context
        .start_current_player_movement(duration, Vec3::new(x, y, z));
    wait_actor_task(task, sync)
}

pub(super) fn npc_fly_to(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, npc_str: i32, x: f32, y: f32, z: f32, sync: i32);
    let Some(name) = get_str(vm, npc_str as usize) else {
        log::warn!("giNPCFlyTo: invalid NPC name argument");
        return Pal4FunctionState::Completed;
    };
    let task = vm.vm_context.start_npc_flight(&name, Vec3::new(x, y, z));
    wait_actor_task(task, sync)
}
