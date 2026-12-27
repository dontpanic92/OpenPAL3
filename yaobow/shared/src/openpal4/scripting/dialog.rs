use crate::{
    as_params,
    scripting::angelscript::{ContinuationState, ScriptVm},
};

use super::{Pal4FunctionState, get_str};
use crate::openpal4::{
    native_dialog::{DialogKind, NativeDialogPresenter},
    poetry::PoetryWindow,
    vm_context::Pal4VmContext,
};

pub(super) fn set_portrait(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, file_str: i32, left: i32);
    let file_name = get_str(vm, file_str as usize).unwrap();
    vm.vm_context.set_portrait(&file_name, left != 0);

    Pal4FunctionState::Completed
}

pub(super) fn get_puzzle_game_result(
    _: &str,
    vm: &mut ScriptVm<Pal4VmContext>,
) -> Pal4FunctionState {
    vm.set_ret_value(1);
    Pal4FunctionState::Completed
}

pub(super) fn show_hint(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm,_hint_file_str:i32,_x:f32,_y:f32);
    Pal4FunctionState::Completed
}

pub(super) fn select_dialog_add_item(
    _: &str,
    vm: &mut ScriptVm<Pal4VmContext>,
) -> Pal4FunctionState {
    as_params!(vm, item_file_str: i32);
    if let Some(item) = get_str(vm, item_file_str as usize) {
        vm.vm_context.session().push_dialog_choice(item);
    }
    Pal4FunctionState::Completed
}

pub(super) fn select_dialog_get_last_select(
    _: &str,
    vm: &mut ScriptVm<Pal4VmContext>,
) -> Pal4FunctionState {
    let choice = vm.vm_context.session().take_select_dialog_choice();
    vm.set_ret_value(choice);
    Pal4FunctionState::Completed
}

pub(super) fn show_inn_dialog(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, show_delegate: i32);
    vm.vm_context.session().set_inn_dialog_result(0);
    begin_dialog(
        vm,
        "客栈",
        DialogKind::Inn {
            show_delegate: show_delegate as u8 != 0,
        },
        [0.5, 0.5],
    )
}

pub(super) fn get_inn_dialog_result(
    _: &str,
    vm: &mut ScriptVm<Pal4VmContext>,
) -> Pal4FunctionState {
    let result = vm.vm_context.session().inn_dialog_result();
    vm.set_ret_value(result);
    Pal4FunctionState::Completed
}

pub(super) fn start_ui_timer(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, _timer_id: i32, _timer_file_str: i32);
    Pal4FunctionState::Completed
}

pub(super) fn select_dialog_set_default_select(
    _: &str,
    vm: &mut ScriptVm<Pal4VmContext>,
) -> Pal4FunctionState {
    as_params!(vm, select_id: i32);
    vm.vm_context.session().set_default_dialog_choice(select_id);
    Pal4FunctionState::Completed
}

pub(super) fn show_quest_dialog(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, quest_file_str: i32);
    let text = get_str(vm, quest_file_str as usize).unwrap_or_default();
    if text.is_empty() {
        return Pal4FunctionState::Completed;
    }
    begin_dialog(vm, &text, DialogKind::Confirmation, [0.5, 0.5])
}

pub(super) fn get_quest_dialog_result(
    _: &str,
    vm: &mut ScriptVm<Pal4VmContext>,
) -> Pal4FunctionState {
    let choice = vm.vm_context.session().take_common_dialog_choice();
    vm.set_ret_value(i32::from(choice == 1));
    Pal4FunctionState::Completed
}

pub(super) fn get_pal_test_result(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, test_id: i32);
    let result = match crate::openpal4::session::Pal4Session::title_quiz_result(test_id) {
        Ok(result) => result,
        Err(error) => {
            log::warn!("giGetPalTestResult({test_id}): {error:#}");
            0
        }
    };
    vm.set_ret_value(result);
    Pal4FunctionState::Completed
}

pub(super) fn common_dialog_get_last_select(
    _: &str,
    vm: &mut ScriptVm<Pal4VmContext>,
) -> Pal4FunctionState {
    let choice = vm.vm_context.session().take_common_dialog_choice();
    vm.set_ret_value(choice);
    Pal4FunctionState::Completed
}

pub(super) fn clear_ui_timer(_: &str, _vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    Pal4FunctionState::Completed
}

pub(super) fn pause_ui_timer(_: &str, _vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    Pal4FunctionState::Completed
}

pub(super) fn resume_ui_timer(_: &str, _vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    Pal4FunctionState::Completed
}

pub(super) fn ui_timer_get_save_data(
    _: &str,
    vm: &mut ScriptVm<Pal4VmContext>,
) -> Pal4FunctionState {
    vm.set_ret_value(1);
    Pal4FunctionState::Completed
}

pub(super) fn talk(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, str: i32);

    // Voice support is distribution-dependent: voiced PAL4 builds push an extra
    // string-handle argument (the voice file name) after the dialog text, while
    // voice-less builds push only the text. The VM keeps no per-call parameter
    // frame (`fp` is a fixed constant, only `sp` moves), so the two layouts
    // cannot be told apart structurally. We detect the voice argument
    // heuristically: peek the next value and only consume it when it is a live
    // string handle on the heap. This keeps the stack balanced on voiced builds
    // (no leak) without over-popping the caller's data on voice-less builds.
    if let Some(voice) = vm.stack_peek::<i32>() {
        let voice_name = vm.heap.get(voice as usize).cloned().flatten();
        if let Some(voice_name) = voice_name {
            if voice_name.len() == 5 && voice_name.starts_with("4") {
                vm.stack_pop::<i32>();
                if let Err(e) = vm.vm_context.play_voice(&voice_name) {
                    log::debug!("Play voice failed: {}", e);
                }
            }
        }
    }

    let text = get_str(vm, str as usize).unwrap();
    begin_dialog(vm, &text, DialogKind::Talk, [0.5, 0.5])
}

fn begin_dialog(
    vm: &mut ScriptVm<Pal4VmContext>,
    text: &str,
    kind: DialogKind,
    position: [f32; 2],
) -> Pal4FunctionState {
    let session = vm.vm_context.session_handle();
    let choices = match kind {
        DialogKind::Selection => {
            let choices = session.borrow().dialog_choices();
            if choices.is_empty() {
                vec!["确定".into()]
            } else {
                choices
            }
        }
        DialogKind::Confirmation => vec!["是".into(), "否".into()],
        DialogKind::Inn { show_delegate } => {
            let mut options = vec!["投宿".into()];
            if show_delegate {
                options.push("委托".into());
            }
            options.push("离开".into());
            options
        }
        _ => Vec::new(),
    };
    session.borrow().show_dialog_choices(choices.clone());
    session.borrow().set_dialog_open(true);
    let default_selection = if kind == DialogKind::Selection {
        session.borrow().default_dialog_choice()
    } else {
        0
    };
    let mut presenter = NativeDialogPresenter::new(
        &vm.vm_context.loader,
        kind,
        choices,
        position,
        default_selection,
    );
    vm.vm_context.dialog_box.set_text_with_color(
        text,
        presenter.text_color(),
        kind == DialogKind::Talk,
    );
    presenter.prime_input(vm.vm_context.ui.ui(), &*vm.vm_context.input.borrow());
    Pal4FunctionState::Yield(Box::new(move |vm, delta_sec| {
        let choice = if presenter.choice_count() > 0 {
            session
                .borrow()
                .poll_dialog_choice(presenter.choice_count())
        } else {
            None
        };
        let fast = vm.vm_context.fast_forward();
        // Fast-forward skips narration, never a decision that changes the plot.
        let answer = if matches!(kind, DialogKind::Inn { .. })
            && vm
                .vm_context
                .input
                .borrow()
                .get_key_state(radiance::input::Key::Escape)
                .pressed()
        {
            Some(0)
        } else {
            choice.or_else(|| {
                if fast && presenter.choice_count() == 0 {
                    Some(1)
                } else {
                    presenter.update(
                        &vm.vm_context.dialog_box,
                        vm.vm_context.ui.ui(),
                        &*vm.vm_context.input.borrow(),
                        delta_sec,
                    )
                }
            })
        };
        if let Some(answer) = answer {
            if matches!(kind, DialogKind::Inn { .. }) {
                let result = if answer > 0 && (answer as usize) < presenter.choice_count() {
                    answer
                } else {
                    0
                };
                session.borrow().set_inn_dialog_result(result);
            } else if presenter.choice_count() > 0 {
                session.borrow().complete_dialog_choice(answer);
            }
            if fast {
                vm.vm_context.stop_voice();
            }
            vm.vm_context.dialog_box.close();
            session.borrow().set_dialog_open(false);
            ContinuationState::Completed
        } else {
            ContinuationState::Loop
        }
    }))
}

pub(super) fn rand_talk_push(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, _talk_file_str: i32);
    Pal4FunctionState::Completed
}

pub(super) fn rand_talk(_: &str, _vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    Pal4FunctionState::Completed
}

pub(super) fn rand_talk_release(_: &str, _vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    Pal4FunctionState::Completed
}

pub(super) fn talk_wait(_: &str, _vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    Pal4FunctionState::Completed
}

pub(super) fn start_trade_system(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm,_trade_file_str1:i32,_trade_file_str2:i32);
    Pal4FunctionState::Completed
}

pub(super) fn start_puzzle_game(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm,_puzzle_id:i32);
    Pal4FunctionState::Completed
}

pub(super) fn start_jigsaw_game(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm,_jigsaw_id:i32);
    Pal4FunctionState::Completed
}

pub(super) fn show_common_dialog(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, text:i32, x:f32, y:f32);
    let text = get_str(vm, text as usize).unwrap_or_default();
    begin_dialog(vm, &text, DialogKind::Message, [x, y])
}

pub(super) fn show_select_dialog(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, text:i32);
    let text = get_str(vm, text as usize).unwrap_or_default();
    begin_dialog(vm, &text, DialogKind::Selection, [0.5, 0.5])
}

pub(super) fn show_tutorial(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, key_id: i32);
    let text = vm
        .vm_context
        .session()
        .catalog()
        .tutorials
        .get(&key_id)
        .cloned();
    match text {
        Some(text) if !text.is_empty() => begin_dialog(vm, &text, DialogKind::Tutorial, [0.0, 0.0]),
        _ => Pal4FunctionState::Completed,
    }
}

pub(super) fn show_poetry(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, poetry_id: i32, sync: i32);
    let window = match PoetryWindow::load(&vm.vm_context().loader, poetry_id) {
        Ok(window) => window,
        Err(error) => {
            vm.vm_context().session_mut().replace_poetry(None);
            log::warn!("giShowPoetry({poetry_id}): {error:#}");
            return Pal4FunctionState::Completed;
        }
    };
    let token = window.token();
    vm.vm_context().session_mut().replace_poetry(Some(window));
    if sync as u8 == 0 {
        Pal4FunctionState::Completed
    } else {
        Pal4FunctionState::WaitNextSlice(Box::new(move |_, _| {
            if token.strong_count() == 0 {
                ContinuationState::Completed
            } else {
                ContinuationState::Loop
            }
        }))
    }
}

pub(super) fn show_common_dialog_in_select_mode(
    _: &str,
    vm: &mut ScriptVm<Pal4VmContext>,
) -> Pal4FunctionState {
    as_params!(vm, text:i32, x:f32, y:f32);
    let text = get_str(vm, text as usize).unwrap_or_default();
    begin_dialog(vm, &text, DialogKind::Confirmation, [x, y])
}
