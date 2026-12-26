use radiance::{input::Key, utils::interp_value::InterpValue, video::VideoStreamState};

use crate::{
    as_params,
    scripting::angelscript::{ContinuationState, GlobalFunctionContinuation, ScriptVm},
    utils,
};

use super::{Pal4FunctionState, get_str};
use crate::openpal4::vm_context::Pal4VmContext;

pub(super) fn camera_ctrl_ypr(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, yaw: f32, pitch: f32, roll: f32, keep_target: i32);
    vm.vm_context
        .adjust_camera_ypr(yaw, pitch, roll, keep_target & 0xff != 0);
    Pal4FunctionState::Completed
}

pub(super) fn camera_ctrl_dist(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, delta: f32, keep_target: i32);
    vm.vm_context
        .adjust_camera_distance(delta, keep_target & 0xff != 0);
    Pal4FunctionState::Completed
}

pub(super) fn camera_ctrl_yprd(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, yaw: f32, pitch: f32, roll: f32, delta_dist: f32, keep_target: i32);
    vm.vm_context
        .adjust_camera_yprd(yaw, pitch, roll, delta_dist, keep_target & 0xff != 0);
    Pal4FunctionState::Completed
}

pub(super) fn camera_get_dist(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    let dist = vm.vm_context.camera_distance();
    vm.set_ret_value(dist);
    Pal4FunctionState::Completed
}

pub(super) fn camera_get_yaw(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    let e = vm.vm_context.camera_euler_deg();
    vm.set_ret_value(e.y);
    Pal4FunctionState::Completed
}

pub(super) fn camera_get_pitch(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    let e = vm.vm_context.camera_euler_deg();
    vm.set_ret_value(e.x);
    Pal4FunctionState::Completed
}

pub(super) fn camera_get_roll(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    let e = vm.vm_context.camera_euler_deg();
    vm.set_ret_value(e.z);
    Pal4FunctionState::Completed
}

pub(super) fn camera_set_mode(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, camera_mode: i32, auto_seek: i32);
    vm.vm_context
        .set_camera_mode(camera_mode, auto_seek & 0xff != 0);
    Pal4FunctionState::Completed
}

pub(super) fn camera_set_collide(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, collide: i32);
    vm.vm_context
        .session_handle()
        .borrow()
        .set_camera_collide_enabled(collide & 0xff == 1);
    Pal4FunctionState::Completed
}

pub(super) fn camera_seek_to_player(
    _: &str,
    vm: &mut ScriptVm<Pal4VmContext>,
) -> Pal4FunctionState {
    vm.vm_context.seek_camera_to_leader();
    Pal4FunctionState::Completed
}

pub(super) fn camera_auto_seek(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, auto_seek: i32);
    vm.vm_context
        .persistent_state_mut()
        .set_camera_auto_seek(auto_seek & 0xff != 0);
    Pal4FunctionState::Completed
}

pub(super) fn camera_set_dist_opt_enable(
    _: &str,
    vm: &mut ScriptVm<Pal4VmContext>,
) -> Pal4FunctionState {
    as_params!(vm, enable_dist_opt: i32);
    vm.vm_context
        .set_camera_dist_opt_enabled(enable_dist_opt & 0xff != 0);
    Pal4FunctionState::Completed
}

pub(super) fn cg_eff_play(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, eff_id: i32);
    vm.vm_context.cg_effect.play(eff_id);
    Pal4FunctionState::Completed
}

pub(super) fn cg_eff_stop(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    vm.vm_context.cg_effect.stop();
    Pal4FunctionState::Completed
}

pub(super) fn camera_prepare(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, file_str: i32);
    let file_name = get_str(vm, file_str as usize).unwrap();

    match vm.vm_context.prepare_camera(&file_name) {
        Err(e) => {
            log::error!("camera prepare failed: {}", e);
            vm.set_ret_value(0);
        }
        _ => {
            vm.set_ret_value(1);
        }
    }

    Pal4FunctionState::Completed
}

pub(super) fn camera_run_single(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, camera_data: i32, sync: i32);
    let Some(name) = get_str(vm, camera_data as usize) else {
        log::warn!("giCameraRunSingle: invalid camera name argument");
        vm.set_ret_value(0);
        return Pal4FunctionState::Completed;
    };

    if !vm.vm_context.start_camera_run(&name) {
        vm.set_ret_value(0);
        return Pal4FunctionState::Completed;
    }

    vm.set_ret_value(1);

    if sync & 0xff != 0 {
        // The native camera task blocks the next scheduler slice, not the current immediate slice.
        camera_playback_waiter(vm.vm_context()).map_or(
            Pal4FunctionState::Completed,
            Pal4FunctionState::WaitNextSlice,
        )
    } else {
        Pal4FunctionState::Completed
    }
}

pub(super) fn camera_run_circle(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, sync: i32);
    let started = vm.vm_context.start_camera_circle();
    vm.set_ret_value(if started { 1 } else { 0 });
    if sync & 0xff != 0 && started {
        wait_for_camera_playback(vm.vm_context())
    } else {
        Pal4FunctionState::Completed
    }
}

pub(super) fn camera_wait(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    wait_for_camera_playback(vm.vm_context())
}

fn wait_for_camera_playback(context: &Pal4VmContext) -> Pal4FunctionState {
    camera_playback_waiter(context).map_or(Pal4FunctionState::Completed, Pal4FunctionState::Yield)
}

fn camera_playback_waiter(
    context: &Pal4VmContext,
) -> Option<GlobalFunctionContinuation<Pal4VmContext>> {
    context.camera_running().then(|| {
        let waiter: GlobalFunctionContinuation<Pal4VmContext> = Box::new(|vm, _| {
            if vm.vm_context().camera_running() && !vm.vm_context().fast_forward() {
                ContinuationState::Loop
            } else {
                ContinuationState::Completed
            }
        });
        waiter
    })
}

pub(super) fn flash_out_black(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, duration: f32, _keep: i32, sync: i32);
    if !vm.vm_context.red_flash_finished() {
        return Pal4FunctionState::Completed;
    }

    vm.vm_context
        .set_actdrop(InterpValue::new(0., 1., duration));

    if sync == 1 {
        Pal4FunctionState::Yield(Box::new(move |vm, _| {
            if vm.vm_context().fast_forward() {
                vm.vm_context.set_actdrop(InterpValue::new(1., 1., 0.));
                return ContinuationState::Completed;
            }
            if vm.vm_context.get_actdrop().current() == 1. {
                ContinuationState::Completed
            } else {
                ContinuationState::Loop
            }
        }))
    } else {
        Pal4FunctionState::Completed
    }
}

pub(super) fn flash_in_black(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, duration: f32, sync: i32);
    if !vm.vm_context.red_flash_finished() {
        return Pal4FunctionState::Completed;
    }

    vm.vm_context
        .set_actdrop(InterpValue::new(1., 0., duration));

    if sync == 1 {
        Pal4FunctionState::Yield(Box::new(move |vm, _| {
            if vm.vm_context().fast_forward() {
                vm.vm_context.set_actdrop(InterpValue::new(0., 0., 0.));
                return ContinuationState::Completed;
            }
            if vm.vm_context.get_actdrop().current() == 0. {
                ContinuationState::Completed
            } else {
                ContinuationState::Loop
            }
        }))
    } else {
        Pal4FunctionState::Completed
    }
}

pub(super) fn flash_out_white(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, duration:f32,_keep:i32,sync:i32);
    flash_white(vm, duration, sync, 1.)
}

pub(super) fn flash_in_white(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, duration:f32,sync:i32);
    flash_white(vm, duration, sync, 0.)
}

fn flash_white(
    vm: &mut ScriptVm<Pal4VmContext>,
    duration: f32,
    sync: i32,
    target: f32,
) -> Pal4FunctionState {
    if !vm.vm_context.red_flash_finished() {
        return Pal4FunctionState::Completed;
    }
    vm.vm_context
        .set_white_actdrop(InterpValue::new(1. - target, target, duration));
    if sync == 1 {
        Pal4FunctionState::Yield(Box::new(move |vm, _| {
            if vm.vm_context().fast_forward() {
                vm.vm_context
                    .set_white_actdrop(InterpValue::new(target, target, 0.));
                ContinuationState::Completed
            } else if vm.vm_context.get_actdrop().current() == target {
                ContinuationState::Completed
            } else {
                ContinuationState::Loop
            }
        }))
    } else {
        Pal4FunctionState::Completed
    }
}

pub(super) fn flash_out_red(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, duration: f32, keep: i32, sync: i32);
    flash_red(vm, duration, true, keep, sync)
}

pub(super) fn flash_in_red(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, duration: f32, _keep: i32, sync: i32);
    flash_red(vm, duration, false, 0, sync)
}

fn flash_red(
    vm: &mut ScriptVm<Pal4VmContext>,
    duration: f32,
    out: bool,
    keep: i32,
    sync: i32,
) -> Pal4FunctionState {
    if vm.vm_context.start_red_flash(duration, out, keep) && sync as u8 != 0 {
        Pal4FunctionState::WaitNextSlice(Box::new(|vm, _| {
            if vm.vm_context.red_flash_finished() {
                ContinuationState::Completed
            } else {
                ContinuationState::Loop
            }
        }))
    } else {
        Pal4FunctionState::Completed
    }
}

const MOVIES_CONTAIN_BLACK_BARS: &[&str; 1] = &["pal4a.bik"];

pub(super) fn play_movie(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, movie_file_str:i32);

    let movie_name = get_str(vm, movie_file_str as usize).unwrap();
    let source_size = match vm.vm_context.start_play_movie(&movie_name) {
        Some(size) => size,
        None => {
            log::warn!("Skip movie '{}'", movie_name);
            return Pal4FunctionState::Completed;
        }
    };
    let mut texture_id = None;
    let remove_black_bars = MOVIES_CONTAIN_BLACK_BARS
        .iter()
        .any(|&name| movie_name.to_lowercase().as_str() == name);

    Pal4FunctionState::Yield(Box::new(move |vm, _| {
        let ui = vm.vm_context.ui.clone();

        let fast = vm.vm_context().fast_forward();
        let movie_skipped = {
            let input = vm.vm_context().input.borrow();
            input.get_key_state(Key::Escape).pressed()
                || input.get_key_state(Key::GamePadSouth).pressed()
        };

        let video_player = vm.vm_context.video_player();
        if movie_skipped || fast {
            video_player.stop();
            return ContinuationState::Completed;
        }
        if video_player.get_state() == VideoStreamState::Stopped {
            return ContinuationState::Completed;
        }

        texture_id = utils::play_movie(
            ui.ui(),
            video_player,
            texture_id,
            source_size,
            remove_black_bars,
        );

        ContinuationState::Loop
    }))
}

pub(super) fn play_movie_final(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, movie_file_str:i32);
    let movie_name = get_str(vm, movie_file_str as usize).unwrap();
    let wait = vm.vm_context.start_final_movie(&movie_name);
    Pal4FunctionState::Yield(Box::new(move |_, _| {
        // Logo takes ownership before the outgoing script may execute again.
        let _keep_waiter_alive = &wait;
        ContinuationState::Loop
    }))
}
