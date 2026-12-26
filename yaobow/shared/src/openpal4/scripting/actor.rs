use std::{cell::Cell, rc::Rc};

use radiance::math::Vec3;

use crate::{
    as_params,
    scripting::angelscript::{ContinuationState, ScriptVm},
};

use super::{Pal4FunctionState, get_str};
use crate::openpal4::{
    actor::Pal4ActorAnimationController,
    scene::actor_animation_controller,
    vm_context::{Pal4VmContext, ScriptNpcMotion},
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
    vm.vm_context.player_unhold_act(player_id);
    Pal4FunctionState::Completed
}

pub(super) fn npc_unhold_act(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, file_str: i32);
    let name = get_str(vm, file_str as usize).unwrap_or_default();
    vm.vm_context.npc_unhold_act(&name);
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
    vm.vm_context.random_player_pos(-1, min_dist, max_dist);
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

pub(super) fn player_set_emotion(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, _player_id: i32, _emotion_file_str: i32);
    Pal4FunctionState::Completed
}

pub(super) fn player_reset_emotion(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, _player_id: i32);
    Pal4FunctionState::Completed
}

pub(super) fn player_current_set_emotion(
    _: &str,
    vm: &mut ScriptVm<Pal4VmContext>,
) -> Pal4FunctionState {
    as_params!(vm, _emotion_file_str: i32);
    Pal4FunctionState::Completed
}

pub(super) fn player_current_reset_emotion(
    _: &str,
    _vm: &mut ScriptVm<Pal4VmContext>,
) -> Pal4FunctionState {
    Pal4FunctionState::Completed
}

pub(super) fn lingsha_legs_injured(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, injured_file_str: i32);
    let texture = get_str(vm, injured_file_str as usize).unwrap_or_default();
    lingsha_leg_texture(vm.vm_context(), Some(&texture));
    Pal4FunctionState::Completed
}

pub(super) fn lingsha_legs_healing(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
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
    as_params!(vm, _npc_file_str:i32,_emotion_file_str:i32);
    Pal4FunctionState::Completed
}

pub(super) fn npc_reset_emotion(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm,_npc_file_str:i32);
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
    vm.vm_context.set_player_pos(player_id, &Vec3::new(x, y, z));
    vm.vm_context.set_player_ang(player_id, rot);
    Pal4FunctionState::Completed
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
    if !started || sync == 0 || (flag <= 0 && flag != -1) {
        return Pal4FunctionState::Completed;
    }

    let mut waited = 0.0f32;
    Pal4FunctionState::Yield(Box::new(move |vm, delta_sec| {
        if vm.vm_context.player_do_action_sync_completed(player, flag) {
            ContinuationState::Completed
        } else {
            waited += delta_sec;
            if waited > END_ACTION_TIMEOUT_SEC {
                log::warn!(
                    "giPlayerDoAction({}, flag={}): action did not complete within {}s; continuing",
                    player,
                    flag,
                    END_ACTION_TIMEOUT_SEC
                );
                return ContinuationState::Completed;
            }
            ContinuationState::Loop
        }
    }))
}

pub(super) fn player_do_action(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, player: i32, action_str: i32, flag: i32, sync: i32);

    let action = get_str(vm, action_str as usize).unwrap();
    let started = vm.vm_context.player_do_action(player, &action, flag);

    wait_player_do_action(player, flag, sync, started)
}

/// Upper bound on how long `giPlayerEndAction` /
/// `giPlayerCurrentEndAction` will wait for an action to play out
/// before giving up and letting the script continue. PAL4 actions are
/// only a few seconds long, so anything beyond this is an engine-side
/// stall — and stalling here freezes the entire game.
const END_ACTION_TIMEOUT_SEC: f32 = 10.0;

pub(super) fn player_end_action(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, player_id: i32);

    wait_player_end_action(vm, player_id)
}

fn wait_player_end_action(vm: &mut ScriptVm<Pal4VmContext>, player_id: i32) -> Pal4FunctionState {
    // PAL4 cutscenes pair `giPlayerDoAction(_, _, -1)` (which
    // starts an animation in `PauseOnHold` mode — playback
    // pauses at the "hold" event marker) with a later
    // `giPlayerEndAction(_)` that semantically means "release
    // any pending hold and wait for the animation to finish
    // playing out". The retail engine implicitly unholds; if we
    // don't, scripts wedge at the first unbalanced
    // PauseOnHold/EndAction pair (very common in M01 / Q01
    // dialog scenes — see `progress notes #M01-wedge`). Issue
    // the unhold up front so the continuation can observe a
    // natural Stopped state.
    vm.vm_context.player_unhold_act(player_id);

    let mut waited = 0.0f32;
    Pal4FunctionState::Yield(Box::new(move |vm, delta_sec| {
        if vm.vm_context.player_act_completed(player_id) {
            ContinuationState::Completed
        } else {
            // Safety net: never let a stuck armature wedge the whole
            // script (and with it the game). Actions in PAL4 are at
            // most a few seconds long.
            waited += delta_sec;
            if waited > END_ACTION_TIMEOUT_SEC {
                log::warn!(
                    "giPlayerEndAction({}): action did not complete within {}s; continuing",
                    player_id,
                    END_ACTION_TIMEOUT_SEC
                );
                return ContinuationState::Completed;
            }
            ContinuationState::Loop
        }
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
    wait_current_player_do_action(player, flag, sync, started)
}

fn wait_current_player_do_action(
    player: i32,
    flag: i32,
    sync: i32,
    started: bool,
) -> Pal4FunctionState {
    if !started || sync as u8 == 0 {
        return Pal4FunctionState::Completed;
    }
    if flag == 0 || flag < -1 {
        // Slot 246 submits a waiter even for an action with no terminal cycle.
        return Pal4FunctionState::Yield(Box::new(|_, _| ContinuationState::Loop));
    }
    wait_player_do_action(player, flag, 1, true)
}

pub(super) fn player_current_end_action(
    _: &str,
    vm: &mut ScriptVm<Pal4VmContext>,
) -> Pal4FunctionState {
    let player = vm.vm_context.leader();
    if !vm.vm_context.begin_current_player_end_action(player) {
        return Pal4FunctionState::Completed;
    }
    let mut waited = 0.;
    Pal4FunctionState::Yield(Box::new(move |vm, delta_sec| {
        if vm.vm_context.current_player_end_action_completed(player) {
            return ContinuationState::Completed;
        }
        waited += delta_sec;
        if waited > END_ACTION_TIMEOUT_SEC {
            log::warn!("giPlayerCurrentEndAction({player}): action did not complete; continuing");
            return ContinuationState::Completed;
        }
        ContinuationState::Loop
    }))
}

#[cfg(test)]
#[test]
fn current_player_do_action_wait_uses_the_low_byte_even_for_looping_actions() {
    for flag in [-2, -1, 0, 1, 2] {
        for (sync, waiting) in [(0, false), (1, true), (2, true), (256, false), (257, true)] {
            assert_eq!(
                matches!(
                    wait_current_player_do_action(2, flag, sync, true),
                    Pal4FunctionState::Yield(_)
                ),
                waiting,
                "flag {flag}, sync {sync}"
            );
        }
    }
    assert!(matches!(
        wait_current_player_do_action(2, 1, 1, false),
        Pal4FunctionState::Completed
    ));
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
    vm.vm_context.set_player_ang(player_id, ang);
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
    as_params!(vm, player1_id: i32, player2_id: i32, _sync: i32);
    let target = vm.vm_context.get_player_pos(player2_id);
    vm.vm_context.face_player_to_pos(player1_id, &target);
    Pal4FunctionState::Completed
}

pub(super) fn player_set_dir(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, player_id: i32, direction: f32, sync: i32);

    vm.vm_context.player_rotate_to(player_id, direction);
    wait_player_turn(vm, player_id, sync == 1)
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
    as_params!(vm, player_id: i32, npc_str: i32, _sync: i32);
    let name = get_str(vm, npc_str as usize).unwrap_or_default();
    if let Some(target) = vm.vm_context.npc_pos(&name) {
        vm.vm_context.face_player_to_pos(player_id, &target);
    }
    Pal4FunctionState::Completed
}

fn wait_player_move(
    vm: &mut ScriptVm<Pal4VmContext>,
    player_id: i32,
    sync: i32,
) -> Pal4FunctionState {
    if sync == 1 && vm.vm_context.player_moving(player_id) {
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
    wait_player_move(vm, player_id, sync)
}

pub(super) fn player_run_to(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, player_id:i32, x:f32, y:f32, z:f32, sync:i32);

    vm.vm_context
        .player_to(player_id, &Vec3::new(x, y, z), true);
    wait_player_move(vm, player_id, sync)
}

pub(super) fn player_current_walk_to(
    _: &str,
    vm: &mut ScriptVm<Pal4VmContext>,
) -> Pal4FunctionState {
    as_params!(vm, x: f32, y: f32, z: f32, sync: i32);
    vm.vm_context.player_to(-1, &Vec3::new(x, y, z), false);
    wait_player_move(vm, -1, sync)
}

pub(super) fn player_back_to(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, player_id:i32, x:f32, y:f32, z:f32, sync:i32);

    vm.vm_context
        .player_to(player_id, &Vec3::new(x, y, z), false);
    wait_player_move(vm, player_id, sync)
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
    wait_actor_blend(Some(completed), sync)
}

pub(super) fn wait_actor_blend(completed: Option<Rc<Cell<bool>>>, sync: i32) -> Pal4FunctionState {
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
    as_params!(vm, npc_str: i32, _sync: i32);
    let name = get_str(vm, npc_str as usize).unwrap_or_default();
    if let Some(target) = vm.vm_context.npc_pos(&name) {
        vm.vm_context.face_player_to_pos(-1, &target);
    }
    Pal4FunctionState::Completed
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
    as_params!(vm, player_id:i32);

    vm.vm_context.end_player_move_effects(player_id);
    Pal4FunctionState::Yield(Box::new(move |vm, _delta_sec| {
        if vm.vm_context.player_moving(player_id) {
            ContinuationState::Loop
        } else {
            ContinuationState::Completed
        }
    }))
}

pub(super) fn current_player_end_move(
    _: &str,
    vm: &mut ScriptVm<Pal4VmContext>,
) -> Pal4FunctionState {
    vm.vm_context.end_player_move_effects(-1);
    Pal4FunctionState::Yield(Box::new(move |vm, _delta_sec| {
        if vm.vm_context.player_moving(-1) {
            ContinuationState::Loop
        } else {
            ContinuationState::Completed
        }
    }))
}

pub(super) fn npc_walk_to(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, npc_file_str: i32, x: f32, y: f32, z: f32, sync: i32);

    let npc_name = get_str(vm, npc_file_str as usize).unwrap();
    vm.vm_context
        .npc_to(&npc_name, &Vec3::new(x, y, z), ScriptNpcMotion::Walk);
    wait_npc_move(vm, npc_name, sync)
}

pub(super) fn npc_run_to(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, npc_file_str: i32, x: f32, y: f32, z: f32, sync: i32);

    let npc_name = get_str(vm, npc_file_str as usize).unwrap();
    vm.vm_context
        .npc_to(&npc_name, &Vec3::new(x, y, z), ScriptNpcMotion::Run);
    wait_npc_move(vm, npc_name, sync)
}

pub(super) fn npc_back_to(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, npc_file_str: i32, x: f32, y: f32, z: f32, sync: i32);

    let npc_name = get_str(vm, npc_file_str as usize).unwrap();
    vm.vm_context
        .npc_to(&npc_name, &Vec3::new(x, y, z), ScriptNpcMotion::Back);
    wait_npc_move(vm, npc_name, sync)
}

pub(super) fn npc_do_action(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, npc_file_str: i32, action_file_str: i32, flag: i32, sync: i32);
    let name = get_str(vm, npc_file_str as usize).unwrap_or_default();
    let action = get_str(vm, action_file_str as usize).unwrap_or_default();
    let started = vm.vm_context.npc_do_action(&name, &action, flag);
    if !started || sync == 0 || (flag <= 0 && flag != -1) {
        return Pal4FunctionState::Completed;
    }

    let mut waited = 0.0f32;
    Pal4FunctionState::Yield(Box::new(move |vm, delta_sec| {
        if vm.vm_context.npc_do_action_sync_completed(&name, flag) {
            ContinuationState::Completed
        } else {
            waited += delta_sec;
            if waited > END_ACTION_TIMEOUT_SEC {
                log::warn!(
                    "giNpcDoAction('{}', flag={}): action did not complete within {}s; continuing",
                    name,
                    flag,
                    END_ACTION_TIMEOUT_SEC
                );
                return ContinuationState::Completed;
            }
            ContinuationState::Loop
        }
    }))
}

pub(super) fn npc_end_action(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, npc_file_str: i32, _end_action: i32);
    let name = get_str(vm, npc_file_str as usize).unwrap_or_default();
    if !vm.vm_context.begin_npc_end_action(&name) {
        return Pal4FunctionState::Completed;
    }
    Pal4FunctionState::Yield(Box::new(move |vm, _| {
        if vm.vm_context.npc_end_action_completed(&name) {
            ContinuationState::Completed
        } else {
            ContinuationState::Loop
        }
    }))
}

pub(super) fn npc_set_pos(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, npc_str: i32, x: f32, y: f32, z: f32);
    let name = get_str(vm, npc_str as usize).unwrap_or_default();
    vm.vm_context.npc_set_pos(&name, &Vec3::new(x, y, z));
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
    let name = get_str(vm, npc_str as usize).unwrap_or_default();
    vm.vm_context.npc_rotate_to(&name, direction);

    if sync == 1 && vm.vm_context.npc_rotating(&name) {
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

pub(super) fn npc_face_to_npc(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, npc1_str: i32, npc2_str: i32, _sync: i32);
    let name1 = get_str(vm, npc1_str as usize).unwrap_or_default();
    let name2 = get_str(vm, npc2_str as usize).unwrap_or_default();
    if let Some(target) = vm.vm_context.npc_pos(&name2) {
        vm.vm_context.face_npc_to_pos(&name1, &target);
    }
    Pal4FunctionState::Completed
}

pub(super) fn npc_face_to_player(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, npc_str: i32, player_id: i32, _sync: i32);
    let name = get_str(vm, npc_str as usize).unwrap_or_default();
    let target = vm.vm_context.get_player_pos(player_id);
    vm.vm_context.face_npc_to_pos(&name, &target);
    Pal4FunctionState::Completed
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
    wait_actor_blend(completed, sync)
}

pub(super) fn npc_face_to_current_player(
    _: &str,
    vm: &mut ScriptVm<Pal4VmContext>,
) -> Pal4FunctionState {
    as_params!(vm, npc_str: i32, _sync: i32);
    let name = get_str(vm, npc_str as usize).unwrap_or_default();
    let target = vm.vm_context.get_player_pos(-1);
    vm.vm_context.face_npc_to_pos(&name, &target);
    Pal4FunctionState::Completed
}

pub(super) fn npc_reset_dir(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, npc_file_str: i32);
    let name = get_str(vm, npc_file_str as usize).unwrap_or_default();
    vm.vm_context.npc_set_ang(&name, 0.0);
    Pal4FunctionState::Completed
}

pub(super) fn npc_do_action_repeat(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, npc_file_str: i32, action_file_str: i32);
    let name = get_str(vm, npc_file_str as usize).unwrap_or_default();
    let action = get_str(vm, action_file_str as usize).unwrap_or_default();
    vm.vm_context.npc_do_action(&name, &action, 0);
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
    as_params!(vm, npc_file_str:i32);

    let npc_name = get_str(vm, npc_file_str as usize).unwrap();

    Pal4FunctionState::Yield(Box::new(move |vm, _delta_sec| {
        if vm.vm_context.npc_moving(&npc_name) {
            ContinuationState::Loop
        } else {
            ContinuationState::Completed
        }
    }))
}

pub(super) fn npc_set_ang(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, npc_str: i32, ang: f32);
    let name = get_str(vm, npc_str as usize).unwrap_or_default();
    vm.vm_context.npc_set_ang(&name, ang);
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
    as_params!(vm,_x:f32,_y:f32,_z:f32,_rot:f32,_movment :i32);
    Pal4FunctionState::Completed
}

pub(super) fn npc_fly_to(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm,_npc_file_str:i32,_x:f32,_y:f32,_z:f32,_fly_to :i32);
    Pal4FunctionState::Completed
}
