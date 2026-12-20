use radiance::math::Vec3;

use crate::{
    as_params,
    scripting::angelscript::{ContinuationState, ScriptVm},
};

use super::{Pal4FunctionState, get_str};
use crate::openpal4::vm_context::Pal4VmContext;

pub(super) fn player_set_leader(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, leader_id: i32);

    vm.vm_context.set_script_leader(leader_id);

    Pal4FunctionState::Completed
}

pub(super) fn player_set_visible(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, player_id: i32, is_visible: i32);
    set_script_player_visible(vm, player_id as usize, is_visible as u8 != 0);
    Pal4FunctionState::Completed
}

fn set_script_player_visible(vm: &ScriptVm<Pal4VmContext>, player_id: usize, visible: bool) {
    let scene = vm.vm_context().scene.borrow();
    if let Some(player) = scene.players.get(player_id) {
        scene.set_script_actor_visible(player, visible);
    }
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
        let scene = vm.vm_context().scene.borrow();
        if let Some(npc) = scene.get_npc(&npc_name) {
            scene.set_script_actor_visible(&npc, is_visible as u8 != 0);
        }
    }

    Pal4FunctionState::Completed
}

pub(super) fn npc_create(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, _npc_name: i32, _behaviour_name: i32, _x_pos:f32,_y_pos:f32,_z_pos:f32);
    Pal4FunctionState::Completed
}

pub(super) fn npc_delete(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm,_npc_name:i32);
    Pal4FunctionState::Completed
}

pub(super) fn npc_pause_beh(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm,_npc_name:i32);
    Pal4FunctionState::Completed
}

pub(super) fn npc_resume_beh(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm,_npc_name:i32);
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
    set_script_player_visible(vm, leader, is_visible as u8 != 0);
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

pub(super) fn all_player_garb2(_: &str, _vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    Pal4FunctionState::Completed
}

pub(super) fn player_garb2(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm,_player_id:i32);
    Pal4FunctionState::Completed
}

pub(super) fn all_player_garb1(_: &str, _vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    Pal4FunctionState::Completed
}

pub(super) fn player_garb1(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm,_player_id:i32);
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
    as_params!(vm, _injured_file_str: i32);
    Pal4FunctionState::Completed
}

pub(super) fn lingsha_legs_healing(
    _: &str,
    _vm: &mut ScriptVm<Pal4VmContext>,
) -> Pal4FunctionState {
    Pal4FunctionState::Completed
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
    as_params!(vm,_show_pet:i32);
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

    let action = get_str(vm, action_str as usize).unwrap();
    let started = vm.vm_context.player_do_action(-1, &action, flag);

    wait_player_do_action(-1, flag, sync, started)
}

pub(super) fn player_current_end_action(
    _: &str,
    vm: &mut ScriptVm<Pal4VmContext>,
) -> Pal4FunctionState {
    // Mirror `player_end_action`'s implicit unhold for the current
    // leader — **once**, before yielding. Re-issuing it from inside
    // the continuation re-`play()`s the armature every frame, so the
    // moment playback reaches `Stopped` it is flipped straight back
    // to `Playing` and `player_act_completed` never observes the end:
    // the script wedges forever (M06's `func7002` lamp puzzle).
    vm.vm_context.player_unhold_act(-1);

    let mut waited = 0.0f32;
    Pal4FunctionState::Yield(Box::new(move |vm, delta_sec| {
        if vm.vm_context.player_act_completed(-1) {
            ContinuationState::Completed
        } else {
            waited += delta_sec;
            if waited > END_ACTION_TIMEOUT_SEC {
                log::warn!(
                    "giPlayerCurrentEndAction: action did not complete within {}s; continuing",
                    END_ACTION_TIMEOUT_SEC
                );
                return ContinuationState::Completed;
            }
            ContinuationState::Loop
        }
    }))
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
    vm.vm_context
        .set_script_player_pos(-1, &Vec3::new(x, y, z));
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

    if sync == 1 && vm.vm_context.player_rotating(player_id) {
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
    if sync == 1 && !completed.get() {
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
    vm.vm_context.player_unhold_act(player_id);
    Pal4FunctionState::Completed
}

pub(super) fn player_end_move(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, player_id:i32);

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
    _vm: &mut ScriptVm<Pal4VmContext>,
) -> Pal4FunctionState {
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
    vm.vm_context.npc_to(&npc_name, &Vec3::new(x, y, z), false);
    wait_npc_move(vm, npc_name, sync)
}

pub(super) fn npc_run_to(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, npc_file_str: i32, x: f32, y: f32, z: f32, sync: i32);

    let npc_name = get_str(vm, npc_file_str as usize).unwrap();
    vm.vm_context.npc_to(&npc_name, &Vec3::new(x, y, z), true);
    wait_npc_move(vm, npc_name, sync)
}

pub(super) fn npc_back_to(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, npc_file_str: i32, x: f32, y: f32, z: f32, sync: i32);

    let npc_name = get_str(vm, npc_file_str as usize).unwrap();
    vm.vm_context.npc_to(&npc_name, &Vec3::new(x, y, z), false);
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
    vm.vm_context.npc_unhold_act(&name);
    Pal4FunctionState::Completed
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
    as_params!(vm, npc_file_str: i32, blend_out_time: f32, sync: i32);
    let name = get_str(vm, npc_file_str as usize).unwrap_or_default();

    // The engine has no per-entity alpha, so a true visual fade isn't
    // possible. Approximate the blend by keeping the NPC visible for the
    // requested duration and then hiding it — the end-state (hidden)
    // matches the original behaviour, which is what scripts rely on.
    // `sync == 1` blocks the script until the blend finishes (mirrors the
    // `flash_*` sync flag); otherwise hide immediately and continue.
    if sync == 1 {
        let mut time = blend_out_time;
        Pal4FunctionState::Yield(Box::new(move |vm, delta_sec| {
            if time <= 0.0 || vm.vm_context().fast_forward() {
                vm.vm_context.enable_npc(&name, false);
                ContinuationState::Completed
            } else {
                time -= delta_sec;
                ContinuationState::Loop
            }
        }))
    } else {
        vm.vm_context.enable_npc(&name, false);
        Pal4FunctionState::Completed
    }
}

pub(super) fn npc_blend_in(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, npc_file_str: i32, blend_in_time: f32, sync: i32);
    let name = get_str(vm, npc_file_str as usize).unwrap_or_default();

    // No per-entity alpha: show the NPC up front so it's present for the
    // whole "fade in", then optionally hold the script for the duration.
    vm.vm_context.enable_npc(&name, true);

    if sync == 1 {
        let mut time = blend_in_time;
        Pal4FunctionState::Yield(Box::new(move |vm, delta_sec| {
            if time <= 0.0 || vm.vm_context().fast_forward() {
                ContinuationState::Completed
            } else {
                time -= delta_sec;
                ContinuationState::Loop
            }
        }))
    } else {
        Pal4FunctionState::Completed
    }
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
    as_params!(vm,_gob_file_str:i32,_face_to_gob :i32);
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
