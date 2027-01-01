use crate::{
    as_params,
    scripting::angelscript::{ContinuationState, GlobalFunctionContinuation, ScriptVm},
};

use super::{Pal4FunctionState, get_str};
use crate::openpal4::{
    native_dialog::{DialogKind, NativeDialogPresenter},
    poetry::PoetryWindow,
    puzzle::{Kind, PuzzleWindow},
    vm_context::Pal4VmContext,
};

pub(super) fn set_portrait(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, file_str: i32, left: i32);
    if vm.vm_context.dialog_box.is_active() {
        return Pal4FunctionState::Completed;
    }
    let file_name = get_str(vm, file_str as usize).unwrap_or_else(|| {
        log::debug!("PAL4 giSetPortrait: missing portrait string at {file_str:#x}");
        String::new()
    });
    vm.vm_context.set_portrait(&file_name, left as u8 != 0);

    Pal4FunctionState::Completed
}

pub(super) fn get_puzzle_game_result(
    _: &str,
    vm: &mut ScriptVm<Pal4VmContext>,
) -> Pal4FunctionState {
    let context = &vm.vm_context;
    let won = context
        .puzzle
        .as_ref()
        .map_or(context.puzzle_result, PuzzleWindow::result);
    vm.set_ret_value(u32::from(won));
    Pal4FunctionState::Completed
}

pub(super) fn show_hint(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, text: i32, x: f32, y: f32);
    let message = get_str(vm, text as usize).unwrap_or_else(|| {
        log::debug!("PAL4 giShowHint: missing string at {text:#x}; showing an empty hint");
        String::new()
    });
    vm.vm_context
        .session_mut()
        .show_script_hint(message, [x, y]);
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
    let choice = vm.vm_context.session().last_select_dialog_choice();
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
    as_params!(vm, seconds: i32, function: i32);
    let Some(function) = get_str(vm, function as usize) else {
        log::warn!("giStartUiTimer: invalid callback string handle {function}");
        return Pal4FunctionState::Completed;
    };
    let expired = vm
        .vm_context
        .session()
        .ui_timer()
        .start(seconds, function)
        .map(str::to_owned);
    if let Some(function) = expired {
        queue_ui_timer_callback(vm, &function);
    }
    Pal4FunctionState::Completed
}

pub(in crate::openpal4) fn queue_ui_timer_callback(
    vm: &mut ScriptVm<Pal4VmContext>,
    function: &str,
) {
    let module = vm.vm_context.scene.borrow().module.clone();
    if !module.is_some_and(|module| vm.queue_ui_timer_script(module, function)) {
        log::warn!("PAL4 UI timer: current scene has no callback '{function}'");
    }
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
    begin_dialog(vm, &text, DialogKind::Quest, [0.5, 0.5])
}

pub(super) fn get_quest_dialog_result(
    _: &str,
    vm: &mut ScriptVm<Pal4VmContext>,
) -> Pal4FunctionState {
    let accepted = vm.vm_context.session().quest_dialog_accepted();
    vm.set_ret_value(i32::from(accepted));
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
    let accepted = vm.vm_context.session().common_dialog_accepted();
    vm.set_ret_value(i32::from(accepted));
    Pal4FunctionState::Completed
}

pub(super) fn clear_ui_timer(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    vm.vm_context.session().ui_timer().clear();
    Pal4FunctionState::Completed
}

pub(super) fn pause_ui_timer(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    vm.vm_context.session().ui_timer().pause();
    Pal4FunctionState::Completed
}

pub(super) fn resume_ui_timer(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    vm.vm_context.session().ui_timer().resume();
    Pal4FunctionState::Completed
}

pub(super) fn ui_timer_get_save_data(
    _: &str,
    vm: &mut ScriptVm<Pal4VmContext>,
) -> Pal4FunctionState {
    let saved = vm.vm_context.session().state().ui_timer_save_data;
    vm.set_ret_value(saved);
    Pal4FunctionState::Completed
}

pub(super) fn talk(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, str: i32);
    let dialog_active = vm.vm_context.dialog_box.is_active();

    // Voice support is distribution-dependent: voiced PAL4 builds push an extra
    // string-handle argument (the voice file name) after the dialog text, while
    // voice-less builds push only the text. The VM keeps no per-call parameter
    // frame (`fp` is a fixed constant, only `sp` moves), so the two layouts
    // cannot be told apart structurally. We detect the voice argument
    // heuristically: peek the next value and only consume it when it is a live
    // string handle on the heap. This keeps the stack balanced on voiced builds
    // (no leak) without over-popping the caller's data on voice-less builds.
    if let Some(voice) = vm.stack_peek::<i32>()
        && let Some(voice_name) = vm.heap.get(voice as usize).cloned().flatten()
        && voice_name.len() == 5
        && voice_name.starts_with("4")
    {
        vm.stack_pop::<i32>();
        if !dialog_active && let Err(e) = vm.vm_context.play_voice(&voice_name) {
            log::debug!("Play voice failed: {}", e);
        }
    }

    if dialog_active {
        return Pal4FunctionState::Yield(Box::new(poll_active_dialog));
    }
    let text = get_str(vm, str as usize).unwrap();
    begin_dialog(vm, &text, DialogKind::Talk, [0.5, 0.5])
}

fn poll_active_dialog(vm: &mut ScriptVm<Pal4VmContext>, _: f32) -> ContinuationState {
    if vm.vm_context.dialog_box.is_active() {
        ContinuationState::Loop
    } else {
        ContinuationState::Completed
    }
}

fn begin_dialog(
    vm: &mut ScriptVm<Pal4VmContext>,
    text: &str,
    kind: DialogKind,
    position: [f32; 2],
) -> Pal4FunctionState {
    Pal4FunctionState::Yield(open_dialog(vm, text, kind, position))
}

fn open_dialog(
    vm: &mut ScriptVm<Pal4VmContext>,
    text: &str,
    kind: DialogKind,
    position: [f32; 2],
) -> GlobalFunctionContinuation<Pal4VmContext> {
    let session = vm.vm_context.session_handle();
    let choices = match kind {
        DialogKind::Selection => {
            session.borrow().begin_select_dialog();
            let choices = session.borrow().dialog_choices();
            if choices.is_empty() {
                vec!["确定".into()]
            } else {
                choices
            }
        }
        DialogKind::Confirmation | DialogKind::Quest => vec!["是".into(), "否".into()],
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
    match kind {
        DialogKind::Message | DialogKind::Confirmation => {
            session.borrow().set_common_dialog_button(2);
        }
        DialogKind::Quest => session.borrow().set_quest_dialog_accepted(false),
        _ => {}
    }
    session.borrow().show_dialog_choices(choices.clone());
    session.borrow().set_dialog_open(true);
    let mut presenter =
        NativeDialogPresenter::new_scripted(&vm.vm_context.loader, kind, choices, position);
    vm.vm_context.dialog_box.set_text_with_color(
        text,
        presenter.text_color(),
        kind == DialogKind::Talk,
    );
    presenter.prime_input(vm.vm_context.ui.ui(), &*vm.vm_context.input.borrow());
    Box::new(move |vm, delta_sec| {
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
            match kind {
                DialogKind::Inn { .. } => {
                    let result = if answer > 0 && (answer as usize) < presenter.choice_count() {
                        answer
                    } else {
                        0
                    };
                    session.borrow().set_inn_dialog_result(result);
                }
                DialogKind::Selection => session.borrow().complete_select_dialog(answer - 1),
                DialogKind::Confirmation => session.borrow().set_common_dialog_button(answer),
                DialogKind::Message => session.borrow().set_common_dialog_button(4),
                DialogKind::Quest => session.borrow().set_quest_dialog_accepted(answer == 1),
                _ => {}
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
    })
}

pub(super) fn rand_talk_push(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, text: u32);
    if let Some(text) = get_str(vm, text as usize) {
        vm.vm_context.session_mut().push_random_talk(text);
    } else {
        log::warn!("giRandTalkPush: invalid dialog string {text:#x}");
    }
    Pal4FunctionState::Completed
}

pub(super) fn rand_talk(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    let random = vm.vm_context.loader.crt_random();
    let text = vm.vm_context.session().select_random_talk(&random);
    let Some(text) = text else {
        log::warn!("giRandTalk: no dialog candidates");
        return Pal4FunctionState::Completed;
    };
    if vm.vm_context.dialog_box.is_active() {
        return Pal4FunctionState::WaitNextSlice(Box::new(poll_active_dialog));
    }
    Pal4FunctionState::WaitNextSlice(open_dialog(vm, &text, DialogKind::Talk, [0.5, 0.5]))
}

pub(super) fn rand_talk_release(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    vm.vm_context.session_mut().release_random_talk();
    Pal4FunctionState::Completed
}

pub(super) fn talk_wait(_: &str, _: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    Pal4FunctionState::Yield(Box::new(poll_active_dialog))
}

pub(super) fn start_trade_system(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, shop_ref:i32, task_ref:i32);
    let (Some(shop), Some(task)) = (
        get_str(vm, shop_ref as usize),
        get_str(vm, task_ref as usize),
    ) else {
        log::warn!("PAL4 giStartTradeSystem received an invalid string handle");
        return Pal4FunctionState::Completed;
    };
    let callback = if task.is_empty() {
        None
    } else if let Some(module) = vm.vm_context.scene.borrow().module.clone() {
        Some((module, task))
    } else {
        log::warn!("PAL4 shop task {task} has no active scene module");
        None
    };
    match crate::openpal4::trade::TradeWindow::open(&vm.vm_context, shop, callback) {
        Ok(window) => vm.vm_context.trade = Some(window),
        Err(err) => {
            log::warn!("could not open PAL4 trade selector: {err:#}");
            return Pal4FunctionState::Completed;
        }
    }
    Pal4FunctionState::WaitNextSlice(Box::new(|vm, _| {
        crate::openpal4::trade::TradeWindow::poll(&mut vm.vm_context.trade)
    }))
}

pub(super) fn start_puzzle_game(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, id: i32);
    start_board(vm, Kind::Puzzle, id)
}

pub(super) fn start_jigsaw_game(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, id: i32);
    start_board(vm, Kind::Jigsaw, id)
}

fn start_board(vm: &mut ScriptVm<Pal4VmContext>, kind: Kind, id: i32) -> Pal4FunctionState {
    if vm.vm_context.puzzle_open() {
        log::warn!("cannot start PAL4 board {id} while another board is active");
        return Pal4FunctionState::Completed;
    }
    match PuzzleWindow::open(&vm.vm_context, kind, id) {
        Ok(window) => {
            vm.vm_context.puzzle = Some(window);
            vm.vm_context.puzzle_result = false;
        }
        Err(error) => {
            log::warn!("PAL4 board {id} unavailable; keeping the script fallback: {error:#}");
            vm.vm_context.puzzle = None;
            vm.vm_context.puzzle_result = true;
            return Pal4FunctionState::Completed;
        }
    }
    Pal4FunctionState::WaitNextSlice(Box::new(|vm, _| {
        let context = &mut vm.vm_context;
        PuzzleWindow::poll(&mut context.puzzle, &mut context.puzzle_result)
    }))
}

pub(super) fn show_common_dialog(_: &str, vm: &mut ScriptVm<Pal4VmContext>) -> Pal4FunctionState {
    as_params!(vm, text: i32, _x: f32, _y: f32);
    let text = get_str(vm, text as usize).unwrap_or_default();
    begin_dialog(vm, &text, DialogKind::Message, [0.5, 0.5])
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
    as_params!(vm, text: i32, _x: f32, _y: f32);
    let text = get_str(vm, text as usize).unwrap_or_default();
    begin_dialog(vm, &text, DialogKind::Confirmation, [0.5, 0.5])
}
