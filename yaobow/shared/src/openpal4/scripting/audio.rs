use crate::{as_params, scripting::angelscript::ScriptVm};

use super::{Pal4FunctionState, get_str};
use crate::openpal4::vm_context::Pal4VmContext;

pub(super) fn bgm_config_set_music(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, file_str: i32);
    if let Some(name) = get_str(vm, file_str as usize) {
        vm.vm_context.set_default_bgm(&name);
    }
    Pal4FunctionState::Completed
}

pub(super) fn bgm_config_is_in_area(
    _: &str,
    vm: &mut ScriptVm<Pal4VmContext>,
) -> Pal4FunctionState {
    as_params!(vm, area_str: i32);
    let in_area = get_str(vm, area_str as usize)
        .map(|area| vm.vm_context.bgm_is_in_area(&area))
        .unwrap_or(false);
    vm.set_ret_value(in_area as i32);
    Pal4FunctionState::Completed
}

pub(super) fn script_music_mute(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, _mute: i32);
    Pal4FunctionState::Completed
}

pub(super) fn script_music_play(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, str: i32, _mode: i32, _fade_in: f32, _fade_out: f32);

    let name = get_str(vm, str as usize).unwrap();
    if let Err(e) = vm.vm_context.play_script_bgm(&name) {
        log::error!("Failed to play bgm: {}", e);
    }

    Pal4FunctionState::Completed
}

pub(super) fn script_music_stop(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, flag: i32, fade_in: f32);
    vm.vm_context.stop_script_bgm(flag, fade_in);
    Pal4FunctionState::Completed
}

pub(super) fn arena_music_stop(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    // Retail (`pal4_dump.exe` `0x513f80`) is a no-op while script music
    // (`mode == 2`) owns the BGM channel; otherwise it stops arena BGM.
    // _fade_out ignored (audio backend lacks per-source fade).
    as_params!(vm, _fade_out: f32);
    vm.vm_context.stop_arena_bgm();
    Pal4FunctionState::Completed
}

pub(super) fn sound_2d_play(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, name_str: i32, _times: i32);

    let name = get_str(vm, name_str as usize).unwrap();
    match vm.vm_context.play_sound(&name) {
        Ok(id) => vm.set_ret_value(id),
        Err(e) => log::error!("Failed to play sound: {}", e),
    }

    Pal4FunctionState::Completed
}

pub(super) fn sound_2d_stop(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    vm.vm_context.stop_all_sounds();
    Pal4FunctionState::Completed
}

pub(super) fn sound_2d_stop_id(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, sound_id: i32);
    vm.vm_context.stop_sound(sound_id);

    Pal4FunctionState::Completed
}

pub(super) fn script_music_pause(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    vm.vm_context.pause_bgm();
    Pal4FunctionState::Completed
}

pub(super) fn script_music_resume(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    vm.vm_context.resume_bgm();
    Pal4FunctionState::Completed
}
