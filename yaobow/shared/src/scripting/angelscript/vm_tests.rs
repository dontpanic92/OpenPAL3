use std::cell::RefCell;
use std::rc::Rc;

use super::super::ScriptGlobalContext;
use super::super::module::{ScriptFunction, ScriptModule};
use super::super::trace::{
    BranchKind, GlobalScope, TraceEventKind, TraceSink, test_support::VecSink,
};
use super::ScriptVm;

#[test]
#[ignore = "requires an unpacked PAL4 install; set PAL4_ASSET_ROOT"]
fn original_q09y_suffix_matches_the_composed_retail_vm_slices() {
    use super::super::{ContinuationState, GlobalFunctionState, ScriptGlobalFunction};
    use std::path::PathBuf;

    let path = PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap())
        .join("gamedata")
        .join("script")
        .join("Q09.csb");
    let module = ScriptModule::read_from_buffer(&std::fs::read(path).unwrap()).unwrap();
    let index = module
        .functions
        .iter()
        .position(|f| f.name == "func2005")
        .unwrap();
    let mut globals = ScriptGlobalContext::<(usize, Vec<(usize, String)>)>::new();
    let builtin_count = globals.functions().len();
    for (i, function) in crate::openpal4::scripting::create_context()
        .functions()
        .iter()
        .enumerate()
        .skip(builtin_count)
    {
        globals.register_function(ScriptGlobalFunction::new(
            &function.name,
            Box::new(move |name, vm| {
                let ordinal = -(i as i32) - 1;
                let mut pop = || vm.stack_pop::<u32>();
                let marker = match ordinal {
                    -76 | -97 | -287 | -288 => {
                        let object = pop();
                        if ordinal != -287 {
                            assert_eq!(pop(), u32::from(ordinal == -288));
                        }
                        vm.get_object(object as usize).unwrap().clone()
                    }
                    -245 => {
                        assert_eq!(pop(), 2);
                        let object = pop();
                        assert_eq!((pop(), pop()), (0, 0));
                        vm.get_object(object as usize).unwrap().clone()
                    }
                    -74 => String::new(),
                    -55 | -56 => {
                        vm.imm = ordinal == -55;
                        String::new()
                    }
                    -120 | -103 | -105 | -113 => {
                        assert_eq!(pop(), 0);
                        String::new()
                    }
                    -249 | -252 | -71 => {
                        for _ in 0..if ordinal == -249 { 4 } else { 2 } {
                            pop();
                        }
                        String::new()
                    }
                    _ => panic!("unexpected Q09Y suffix call {ordinal}: {name}"),
                };
                let tick = vm.vm_context.0;
                let intermediate = marker == "005";
                vm.vm_context.1.push((tick, marker));
                vm.set_ret_value(1);
                if intermediate {
                    // Replay native 005 waiter admission: pending at 4 and 5, release at 6.
                    GlobalFunctionState::Yield(Box::new(|vm, _| {
                        if vm.vm_context.0 < 6 {
                            ContinuationState::Loop
                        } else {
                            ContinuationState::Completed
                        }
                    }))
                } else {
                    GlobalFunctionState::Completed
                }
            }),
        ));
    }
    let mut vm = ScriptVm::new(
        Rc::new(RefCell::new(globals)),
        Rc::new(RefCell::new(module)),
        index,
        (0, Vec::new()),
    );
    vm.context.as_mut().unwrap().pc = 0x1d62;
    for _ in 0..3 {
        vm.stack_push(0u32);
    }
    let retail_pcs = [
        0x1d66, 0x1d7c, 0x1dba, 0x1dba, 0x1dba, 0x1dd6, 0x1de8, 0x1e26, 0x1e38, 0x1e4a, 0x1e88,
        0x1e9a, 0x1eac, 0x1eea, 0x1efc, 0x1f0e, 0x1f4c, 0x1f5e, 0x1f66, 0x1f6a, 0x1f72, 0x2142,
        0x2146, 0x215c, 0x21a2, 0x21b4, 0x21c2, 0x2200, 0x221c, 0x2232, 0x2270,
    ];
    for (i, expected) in retail_pcs.into_iter().enumerate() {
        vm.vm_context.0 = i + 1;
        assert!(vm.execute_script_tick(1.0 / 60.0));
        assert_eq!(vm.context.as_ref().unwrap().pc, expected, "tick {}", i + 1);
    }
    let actual: Vec<_> = vm
        .vm_context
        .1
        .iter()
        .filter_map(|(tick, name)| (!name.is_empty()).then_some((*tick, name.as_str())))
        .collect();
    assert_eq!(
        actual,
        [
            (3, "005"),
            (8, "MN001"),
            (11, "MN002"),
            (14, "MO001"),
            (17, "MO002"),
            (25, "C10"),
            (28, "MC001"),
            (31, "001")
        ]
    );
}

/// Build a 4-byte-aligned opcode header (opcode byte + 3 pad).
fn op(code: u8) -> [u8; 4] {
    [code, 0, 0, 0]
}

/// Concatenate raw-byte instruction fragments into a `Vec<u8>`
/// matching the encoding `ScriptVm::execute` expects.
fn assemble(parts: &[&[u8]]) -> Vec<u8> {
    let mut v = Vec::new();
    for p in parts {
        v.extend_from_slice(p);
    }
    v
}

fn build_vm(inst: Vec<u8>) -> ScriptVm<()> {
    let function = ScriptFunction::test_function("test_main", inst);
    let module = ScriptModule::test_module(vec![function]);
    let g = Rc::new(RefCell::new(ScriptGlobalContext::<()>::new()));
    ScriptVm::new(g, Rc::new(RefCell::new(module)), 0, ())
}

#[test]
fn string_members_consume_both_operands_and_preserve_self_assignment() {
    let mut vm = build_vm(assemble(&[&op(108)]));
    vm.push(1);
    let sp = vm.sp;
    vm.psf(1);
    vm.alloc(0, -14);
    assert_eq!(vm.sp, sp);
    let destination = vm.stack_word_at((vm.fp - 4) as u32).unwrap();
    let source = vm.push_object("wine".into()) as u32;
    let suffix = vm.push_object("00".into()) as u32;
    let mut member = |name: &str, value: u32| {
        let index =
            vm.g.borrow()
                .functions()
                .iter()
                .position(|function| function.name == name)
                .unwrap();
        vm.stack_push(value);
        vm.stack_push(destination);
        assert!(vm.callsys(-(index as i32) - 1).is_none());
        assert_eq!(vm.sp, sp);
        assert_eq!(vm.robj, destination as usize);
        vm.get_object(destination as usize).unwrap().clone()
    };
    assert_eq!(member("string.operator=", source), "wine");
    assert_eq!(member("string.operator+=", suffix), "wine00");
    assert_eq!(member("string.AddAssignIntToString", 7), "wine007");
    assert_eq!(member("string.operator=", destination), "wine007");
    assert_eq!(member("string.operator+=", destination), "wine007wine007");
    assert_eq!(member("string.AssignIntToString", -23i32 as u32), "-23");
}

#[test]
fn q06_sqrt_callsys_returns_through_rret4_without_leaking_stack() {
    let mut vm = build_vm(assemble(&[&op(108)]));
    let sp = vm.sp;
    for (input, expected) in [(6.25_f32, 2.5_f32), (0.0, 0.0)] {
        vm.stack_push(input);
        assert!(vm.callsys(-48).is_none());
        assert_eq!(vm.sp, sp);
        vm.rret4();
        assert_eq!(vm.stack_pop::<f32>(), expected);
        assert_eq!(vm.sp, sp);
    }
}

#[test]
fn m10_concat_callsys_keeps_result_when_operand_temporaries_are_freed() {
    let mut vm = build_vm(assemble(&[&op(108)]));
    vm.push(3);
    let sp = vm.sp;
    let lhs = vm.push_object("left".into()) as u32;
    let rhs = vm.push_object("right".into()) as u32;
    assert!(vm.set_stack_word_at((vm.fp - 4) as u32, lhs));
    assert!(vm.set_stack_word_at((vm.fp - 8) as u32, rhs));
    vm.stack_push(2u32);
    vm.stack_push(1u32);
    vm.getobjref(0);
    vm.getobjref(1);
    assert!(vm.callsys(-26).is_none());
    assert_eq!(vm.sp, sp);
    vm.storeobj(3);
    vm.psf(2);
    vm.free(0);
    vm.psf(1);
    vm.free(0);
    let result = vm.stack_word_at((vm.fp - 12) as u32).unwrap();
    assert!(vm.get_object(lhs as usize).is_none());
    assert!(vm.get_object(rhs as usize).is_none());
    assert_eq!(vm.get_object(result as usize).unwrap(), "leftright");
    assert_eq!(vm.sp, sp);
}

#[test]
fn immediate_mode_skips_instruction_yields_but_preserves_blocking_continuations() {
    check_immediate_waiter(false);
}

#[test]
fn next_slice_waiter_allows_immediate_end_before_polling() {
    check_immediate_waiter(true);
}

fn check_immediate_waiter(next_slice: bool) {
    use super::super::{
        ContinuationState, GlobalFunctionContinuation, GlobalFunctionState, ScriptGlobalFunction,
    };
    let globals = Rc::new(RefCell::new(ScriptGlobalContext::<()>::new()));
    let first = -(globals.borrow().functions().len() as i32) - 1;
    for function in [
        ScriptGlobalFunction::new(
            "begin",
            Box::new(|_, vm| {
                vm.imm = true;
                GlobalFunctionState::Completed
            }),
        ),
        ScriptGlobalFunction::new(
            "wait",
            Box::new(move |_, _| {
                let mut ticks = 0;
                let waiter: GlobalFunctionContinuation<()> = Box::new(move |_, _| {
                    ticks += 1;
                    if ticks == 2 {
                        ContinuationState::Completed
                    } else {
                        ContinuationState::Loop
                    }
                });
                if next_slice {
                    GlobalFunctionState::WaitNextSlice(waiter)
                } else {
                    GlobalFunctionState::Yield(waiter)
                }
            }),
        ),
        ScriptGlobalFunction::new(
            "end",
            Box::new(|_, vm| {
                vm.imm = false;
                GlobalFunctionState::Completed
            }),
        ),
    ] {
        globals.borrow_mut().register_function(function);
    }
    let function = ScriptFunction::test_function(
        "main",
        assemble(&[
            &op(97),
            &first.to_le_bytes(),
            &op(108),
            &op(97),
            &(first - 1).to_le_bytes(),
            &op(2),
            &7u32.to_le_bytes(),
            &op(100),
            &(-1i32).to_le_bytes(),
            &op(97),
            &(first - 2).to_le_bytes(),
            &op(108),
            &op(13),
            &0u16.to_le_bytes(),
        ]),
    );
    let module = Rc::new(RefCell::new(ScriptModule::test_module(vec![function])));
    let mut vm = ScriptVm::new(globals.clone(), module, 0, ());
    vm.execute(0.1);
    assert!(vm.imm);
    assert_eq!(vm.context.as_ref().unwrap().pc, 8);
    assert_eq!(globals.borrow().get_global(0), 0);
    vm.execute(0.1);
    if next_slice {
        assert!(
            !vm.imm,
            "IMMEnd must run in the same slice as the waiter registration"
        );
        assert_eq!(globals.borrow().get_global(0), 7);
        let end_pc = vm.test_pc();
        vm.execute(0.1);
        assert_eq!(vm.test_pc(), end_pc, "first waiter poll must hold the VM");
        vm.execute(0.1);
        assert!(!vm.is_idle(), "normal Suspend must still yield");
        vm.execute(0.1);
        assert!(vm.is_idle());
        return;
    }
    assert_eq!(vm.context.as_ref().unwrap().pc, 20);
    assert_eq!(globals.borrow().get_global(0), 0);
    vm.execute(0.1);
    assert_eq!(globals.borrow().get_global(0), 0);
    vm.execute(0.1);
    assert_eq!(globals.borrow().get_global(0), 7);
    assert!(!vm.imm);
    vm.execute(0.1);
    assert!(!vm.is_idle(), "normal Suspend must still yield");
    vm.execute(0.1);
    assert!(vm.is_idle());
}

#[test]
#[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
fn original_m10_timer_callback_builds_numbered_objects_without_stack_drift() {
    use super::super::{GlobalFunctionState, ScriptGlobalFunction};
    use common::store_ext::StoreExt2;
    let vfs = packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
    let module = Rc::new(RefCell::new(
        ScriptModule::read_from_buffer(&vfs.read_to_end("/gamedata/script/M10.csb").unwrap())
            .unwrap(),
    ));
    let mut globals = ScriptGlobalContext::<Vec<(String, String)>>::new();
    let builtin_count = globals.functions().len();
    for function in crate::openpal4::scripting::create_context()
        .functions()
        .iter()
        .skip(builtin_count)
    {
        globals.register_function(ScriptGlobalFunction::new(
            &function.name,
            Box::new(|name, vm| {
                match name {
                    "giIMMBegin" => vm.imm = true,
                    "giIMMEnd" => vm.imm = false,
                    "giGetVisibleObject" | "giGOBReset" | "giSetObjectVisible" => {
                        let object = vm.stack_pop::<u32>() as usize;
                        let target = vm.get_object(object).unwrap().clone();
                        let number = target
                            .strip_prefix("wine")
                            .and_then(|s| s.parse::<usize>().ok())
                            .expect("original callback must pass a numbered object name");
                        assert_eq!(target, format!("wine{number:03}"));
                        if name == "giGetVisibleObject" {
                            vm.set_ret_value((number % 2) as u32);
                        } else if name == "giSetObjectVisible" {
                            assert_eq!(vm.stack_pop::<u32>(), 1);
                        }
                        vm.vm_context.push((name.into(), target));
                    }
                    _ => panic!("unexpected callback system function: {name}"),
                }
                GlobalFunctionState::Completed
            }),
        ));
    }
    let mut vm = ScriptVm::new_idle(Rc::new(RefCell::new(globals)), Vec::new());
    assert!(vm.start_task_script(module, "func7005"));
    for _ in 0..20 {
        vm.execute_script_tick(0.01);
        for task in &vm.task_scripts {
            assert!(
                task.state.sp >= ScriptVm::<()>::DEFAULT_STACK_SIZE - 64,
                "callback leaks operand words: sp={}",
                task.state.sp
            );
        }
        if !vm.has_task_scripts() {
            break;
        }
    }
    assert!(
        vm.is_idle(),
        "original callback must finish its bounded loop"
    );
    let expected: Vec<_> = (0..120)
        .flat_map(|number| {
            let target = format!("wine{number:03}");
            let mut calls = vec![("giGetVisibleObject".into(), target.clone())];
            if number % 2 == 0 {
                calls.push(("giGOBReset".into(), target.clone()));
                calls.push(("giSetObjectVisible".into(), target));
            }
            calls
        })
        .collect();
    assert_eq!(vm.vm_context, expected);
}

/// `Wrt1` must store into the *variable* addressed by the top
/// stack slot, not fold two stack words together. PAL4 compiles
/// every `bool b = <sysfn>();` to `PshRet4 ; uTOB ; Psf b ;
/// Wrt1 ; Pop 1`, and reads it back later with `Psf b ; Rd1`.
/// With the old arithmetic implementation the variable slot was
/// never written, so the read returned stale stack garbage --
/// which made M06's hole-cover guards (`giGetVisibleObject`)
/// branch at random.
#[test]
fn wrt1_stores_a_byte_into_the_addressed_variable() {
    // Push{4} ; Set4{1} ; uTOB ; Psf{1} ; Wrt1 ; Pop{1} ;
    // Psf{1} ; Rd1 ; Ret{0}
    let inst = assemble(&[
        &op(1),
        &4u16.to_le_bytes(),
        &op(2),
        &1u32.to_le_bytes(),
        &op(55),
        &op(7),
        &1u16.to_le_bytes(),
        &op(57),
        &op(0),
        &1u16.to_le_bytes(),
        &op(7),
        &1u16.to_le_bytes(),
        &op(116),
        &op(13),
        &0u16.to_le_bytes(),
    ]);

    let mut vm = build_vm(inst);
    // Poison the local so a missing store cannot pass by accident.
    let slot = (vm.fp - 4) as u32;
    vm.set_stack_word_at(slot, 0xDEAD_BEEF);
    vm.execute(0.0);

    assert_eq!(
        vm.stack_word_at(vm.sp as u32),
        Some(1),
        "Rd1 must read back the byte Wrt1 stored"
    );
}

/// `rdsf4` (opcode 4) must *push* the local it reads. PAL4
/// compiles `if (local == K)` to `Rdsf4 slot ; Cmpii K ; Jnz`,
/// and the jump pops the comparison result — so a `rdsf4` that
/// writes at `sp` without decrementing leaks +4 bytes per guard.
/// The operand stack then walks *up* into the frame's local slots
/// and later pushes silently overwrite them (`Q04/func5005`'s
/// innkeeper lost its `money` local this way and always claimed
/// the party couldn't afford a room, blocking the day→night flip).
#[test]
fn rdsf4_pushes_the_local_and_keeps_the_stack_balanced() {
    // Push{4} ; Set4 4100 ; Movsf4{3} ;      // local3 = 4100
    // Rdsf4{3} ; Cmpii 300 ; Jns +0 ;        // guard, must balance
    // Rdsf4{3} ; Ret{0}                      // re-read local3
    let inst = assemble(&[
        &op(1),
        &4u16.to_le_bytes(),
        &op(2),
        &4100u32.to_le_bytes(),
        &op(8),
        &3u16.to_le_bytes(),
        &op(4),
        &3u16.to_le_bytes(),
        &op(95),
        &300i32.to_le_bytes(),
        &op(92),
        &0i32.to_le_bytes(),
        &op(4),
        &3u16.to_le_bytes(),
        &op(13),
        &0u16.to_le_bytes(),
    ]);

    let mut vm = build_vm(inst);
    let base_sp = vm.sp;
    vm.execute(0.0);

    // The guard must have left the operand stack where it found
    // it: one live push (the final `Rdsf4`) below the 4 locals.
    assert_eq!(
        vm.sp,
        base_sp - 4 * 4 - 4,
        "rdsf4/cmpi/jcc leaked operand-stack space"
    );
    assert_eq!(
        vm.stack_word_at(vm.sp as u32),
        Some(4100),
        "rdsf4 must push the value of the addressed local"
    );
}

/// switches the active function (what `giArenaLoad` does when it
/// enters `<scene>_<block>_init`) must not leave `execute()`
/// decoding one more instruction out of the *previous* function's
/// byte stream.
///
/// The layout below reproduces the shipped bytecode exactly:
/// `func2005` starts with `Push { 3 }` and `Q03_XN03Y_init` starts
/// with `Suspend ; Rdga4 { -1 }`. Executing `func2005`'s 6-byte
/// `Push` against the new context left `pc = 6`, i.e. inside
/// `Rdga4`'s `0xFFFFFFFF` operand, which decodes as
/// `Pop { 65535 }` and adds 262 140 to `sp`.
#[test]
fn continuation_switching_function_does_not_execute_stale_bytecode() {
    // fn 0 — "test_main": Push{3} ; CallSys{switcher} ; Suspend.
    // fn 1 — "target":  Suspend ; Rdga4{-1} ; Set4 7 ; Movga4 -2 ; Suspend.
    let g = Rc::new(RefCell::new(ScriptGlobalContext::<()>::new()));
    let sysfn_index = g.borrow().functions().len();
    let switcher_operand = -(sysfn_index as i32) - 1;

    let main_inst = assemble(&[
        &op(1),
        &3u16.to_le_bytes(),
        &op(97),
        &switcher_operand.to_le_bytes(),
        &op(13),
        &0u16.to_le_bytes(),
    ]);
    let target_inst = assemble(&[
        &op(108),
        &op(99),
        &(-1i32).to_le_bytes(),
        &op(2),
        &7u32.to_le_bytes(),
        &op(100),
        &(-2i32).to_le_bytes(),
        &op(13),
        &0u16.to_le_bytes(),
    ]);
    // The stale-decode path depends on these exact offsets.
    assert_eq!(main_inst[0], 1, "test_main must start with Push");
    assert_eq!(
        &target_inst[8..12],
        &[0xFF, 0xFF, 0xFF, 0xFF],
        "target's Rdga4 operand must be all-ones for the stray Pop decode"
    );

    let module = Rc::new(RefCell::new(ScriptModule::test_module(vec![
        ScriptFunction::test_function("test_main", main_inst),
        ScriptFunction::test_function("target", target_inst),
    ])));

    g.borrow_mut()
        .register_function(super::super::global_context::ScriptGlobalFunction::new(
            "switcher",
            Box::new(|_name, _vm: &mut ScriptVm<()>| {
                super::super::GlobalFunctionState::Yield(Box::new(|vm: &mut ScriptVm<()>, _| {
                    let module = vm.context.as_ref().unwrap().module.clone();
                    vm.set_function_by_name2(module, "target");
                    super::super::ContinuationState::Completed
                }))
            }),
        ));

    let mut vm = ScriptVm::new(g, module, 0, ());
    let base_sp = vm.sp;
    for _ in 0..16 {
        vm.execute(0.0);
        assert!(
            vm.sp <= base_sp,
            "sp escaped the stack: {} (base {})",
            vm.sp,
            base_sp
        );
    }

    assert_eq!(
        vm.g.borrow().get_global(1),
        7,
        "target's Movga4 must have run; a stale decode aborts it instead"
    );
}

#[test]
fn helper_arguments_and_locals_use_signed_callee_offsets_and_restore_the_caller_frame() {
    let module = Rc::new(RefCell::new(ScriptModule::test_module(vec![
        ScriptFunction::test_function(
            "caller",
            assemble(&[
                &op(1),
                &1u16.to_le_bytes(),
                &op(2),
                &666u32.to_le_bytes(),
                &op(8),
                &1u16.to_le_bytes(),
                &op(2),
                &77u32.to_le_bytes(),
                &op(2),
                &42u32.to_le_bytes(),
                &op(12),
                &1u32.to_le_bytes(),
                &op(4),
                &1u16.to_le_bytes(),
                &op(100),
                &(-3i32).to_le_bytes(),
                &op(13),
                &0u16.to_le_bytes(),
            ]),
        ),
        ScriptFunction::test_function(
            "helper",
            assemble(&[
                &op(1),
                &1u16.to_le_bytes(),
                &op(4),
                &0u16.to_le_bytes(),
                &op(8),
                &1u16.to_le_bytes(),
                &op(108),
                &op(4),
                &1u16.to_le_bytes(),
                &op(100),
                &(-1i32).to_le_bytes(),
                &op(4),
                &u16::MAX.to_le_bytes(),
                &op(100),
                &(-2i32).to_le_bytes(),
                &op(0),
                &1u16.to_le_bytes(),
                &op(13),
                &2u16.to_le_bytes(),
            ]),
        ),
    ])));
    let g = Rc::new(RefCell::new(ScriptGlobalContext::<()>::new()));
    let mut vm = ScriptVm::new(g.clone(), module.clone(), 0, ());
    for _ in 0..3 {
        vm.execute(0.1);
    }
    assert_eq!(g.borrow().globals_snapshot()[..3], [42, 77, 666]);
    assert_eq!(vm.sp, ScriptVm::<()>::DEFAULT_STACK_SIZE - 4);
    assert_eq!(vm.fp, ScriptVm::<()>::DEFAULT_STACK_SIZE);
    assert!(vm.is_idle());
    vm.start_task_script(module, "caller");
    for _ in 0..3 {
        vm.execute_script_tick(0.1);
    }
    vm.execute_script_tick(0.1);
    assert!(vm.is_idle());
    assert!(!vm.faulted.get());
}

#[test]
fn newest_task_runs_first_without_advancing_older_continuations() {
    use super::super::{ContinuationState, GlobalFunctionState, ScriptGlobalFunction};
    let g = Rc::new(RefCell::new(ScriptGlobalContext::<()>::new()));
    let operand = -(g.borrow().functions().len() as i32) - 1;
    g.borrow_mut().register_function(ScriptGlobalFunction::new(
        "wait_and_record",
        Box::new(|_, vm: &mut ScriptVm<()>| {
            let value = vm.stack_pop::<u32>();
            vm.stack_push(value);
            vm.robj = vm.push_object(format!("string-{value}"));
            vm.r1 = value;
            vm.r2 = value * 2;
            vm.imm = false;
            let mut remaining = value;
            GlobalFunctionState::Yield(Box::new(move |vm, _| {
                assert_eq!(vm.r1, value);
                assert_eq!(vm.r2, value * 2);
                assert!(!vm.imm);
                assert_eq!(
                    vm.heap[vm.robj].as_deref(),
                    Some(format!("string-{value}").as_str())
                );
                remaining -= 1;
                if remaining > 0 {
                    return ContinuationState::Loop;
                }
                assert_eq!(vm.stack_pop::<u32>(), value);
                vm.g.borrow_mut().set_global(value as usize, value);
                ContinuationState::Completed
            }))
        }),
    ));
    let function = |name, value: u32| {
        ScriptFunction::test_function(
            name,
            assemble(&[
                &op(2),
                &value.to_le_bytes(),
                &op(97),
                &operand.to_le_bytes(),
                &op(13),
                &0u16.to_le_bytes(),
            ]),
        )
    };
    let module = Rc::new(RefCell::new(ScriptModule::test_module(vec![
        function("main", 3),
        function("short_task", 1),
        function("long_task", 2),
    ])));
    let mut vm = ScriptVm::new(g.clone(), module.clone(), 0, ());
    vm.execute(0.1);
    let main_sp = vm.sp;
    let main_robj = vm.robj;
    assert!(vm.start_task_script(module.clone(), "short_task"));
    assert!(vm.start_task_script(module.clone(), "short_task"));
    assert!(vm.start_task_script(module.clone(), "long_task"));
    assert!(!vm.start_task_script(module.clone(), "missing"));
    assert!(vm.task_script_running(&module, "short_task"));
    assert!(!vm.task_script_running(&module, "missing"));
    let other_module = Rc::new(RefCell::new(ScriptModule::test_module(vec![function(
        "short_task",
        1,
    )])));
    assert!(!vm.task_script_running(&other_module, "short_task"));
    assert_eq!(vm.task_scripts.len(), 2);
    vm.execute_script_tick(0.1);
    assert_eq!(vm.current_function_name().as_deref(), Some("main"));
    assert_eq!((vm.sp, vm.robj, vm.r1, vm.r2), (main_sp, main_robj, 3, 6));
    assert_eq!(vm.yield_func.len(), 1);
    vm.execute_script_tick(0.1);
    assert!(vm.task_script_running(&module, "long_task"));
    assert_eq!(g.borrow().get_global(1), 0);
    assert_eq!(g.borrow().get_global(2), 0);

    vm.execute_script_tick(0.1);
    assert_eq!(g.borrow().get_global(2), 2);
    assert!(!vm.task_script_running(&module, "long_task"));
    assert!(vm.start_task_script(module.clone(), "long_task"));
    assert!(!vm.task_script_running(&module, "long_task"));
    assert!(vm.task_script_running(&module, "short_task"));

    vm.execute_script_tick(0.1);
    assert_eq!(g.borrow().get_global(1), 0);
    vm.execute_script_tick(0.1);
    assert_eq!(g.borrow().get_global(1), 1);
    assert_eq!(g.borrow().get_global(3), 0);
    for _ in 0..3 {
        vm.execute_script_tick(0.1);
    }
    assert_eq!(g.borrow().get_global(3), 3);
    assert!(vm.is_idle());
}

#[test]
fn scene_event_keys_span_block_modules_and_preempt_a_suspended_field_context() {
    use super::super::{ContinuationState, GlobalFunctionState, ScriptGlobalFunction};

    let mut globals = ScriptGlobalContext::<Vec<u32>>::new();
    let operand = -(globals.functions().len() as i32) - 1;
    globals.register_function(ScriptGlobalFunction::new(
        "record",
        Box::new(|_, vm| {
            let value = vm.stack_pop::<u32>();
            vm.vm_context_mut().push(value);
            if value == 0 {
                GlobalFunctionState::Yield(Box::new(|vm, _| {
                    vm.vm_context_mut().push(3);
                    ContinuationState::Completed
                }))
            } else {
                GlobalFunctionState::Completed
            }
        }),
    ));
    let function = |name, value: u32| {
        ScriptFunction::test_function(
            name,
            assemble(&[
                &op(2),
                &value.to_le_bytes(),
                &op(97),
                &operand.to_le_bytes(),
                &op(13),
                &0u16.to_le_bytes(),
            ]),
        )
    };
    let first_module = Rc::new(RefCell::new(ScriptModule::test_module(vec![
        function("main", 0),
        function("entry", 1),
    ])));
    let second_module = Rc::new(RefCell::new(ScriptModule::test_module(vec![
        function("entry", 2),
        function("ENTRY", 99),
    ])));
    let mut vm = ScriptVm::new(
        Rc::new(RefCell::new(globals)),
        first_module.clone(),
        0,
        vec![],
    );
    vm.execute_script_tick(0.1);
    assert!(vm.queue_scene_event("Q05", first_module, "entry"));
    assert!(vm.queue_scene_event("Q05", second_module.clone(), "entry"));
    assert!(vm.queue_scene_event("q05", second_module.clone(), "ENTRY"));
    assert!(vm.queue_scene_event("Q06", second_module.clone(), "entry"));
    assert!(vm.start_task_script(second_module.clone(), "entry"));
    vm.clear_world_task_scripts();
    assert_eq!(vm.active_scene_events("q05"), ["entry"]);
    assert_eq!(vm.active_scene_events("Q06"), ["entry"]);
    assert_eq!(vm.vm_context(), &[0]);
    vm.execute_script_tick(0.1);
    assert_eq!(vm.vm_context(), &[0, 2]);
    vm.execute_script_tick(0.1);
    assert_eq!(vm.active_scene_events("Q06"), ["entry"]);
    assert_eq!(vm.vm_context(), &[0, 2]);
    vm.execute_script_tick(0.1);
    assert_eq!(vm.vm_context(), &[0, 2, 1]);
    vm.execute_script_tick(0.1);
    assert_eq!(vm.vm_context(), &[0, 2, 1]);
    assert!(vm.queue_scene_event("Q06", second_module, "entry"));
    vm.execute_script_tick(0.1);
    vm.execute_script_tick(0.1);
    assert_eq!(vm.vm_context(), &[0, 2, 1, 2]);
    vm.execute_script_tick(0.1);
    assert!(vm.active_scene_events("Q06").is_empty());
    assert_eq!(vm.active_scene_events("Q05"), ["entry"]);
    assert_eq!(vm.vm_context(), &[0, 2, 1, 2]);
    vm.execute_script_tick(0.1);
    assert_eq!(vm.vm_context(), &[0, 2, 1, 2, 3]);
    assert!(vm.is_idle());
}

#[test]
fn generic_examine_reserves_its_scene_key_while_running() {
    use super::super::{GlobalFunctionState, ScriptGlobalFunction};

    let mut globals = ScriptGlobalContext::<u32>::new();
    let operand = -(globals.functions().len() as i32) - 1;
    globals.register_function(ScriptGlobalFunction::new(
        "check_active_key",
        Box::new(|_, vm| {
            assert!(vm.scene_script_key_reserved("q01", "CALLBACK"));
            assert!(!vm.scene_script_key_reserved("Q03", "callback"));
            *vm.vm_context_mut() += 1;
            GlobalFunctionState::Completed
        }),
    ));
    let module = Rc::new(RefCell::new(ScriptModule::test_module(vec![
        ScriptFunction::test_function(
            "callback",
            assemble(&[
                &op(97),
                &operand.to_le_bytes(),
                &op(13),
                &0u16.to_le_bytes(),
            ]),
        ),
    ])));
    let mut vm = ScriptVm::new_idle(Rc::new(RefCell::new(globals)), 0);
    assert!(vm.queue_gob_examine("Q01", module.clone(), "callback"));
    assert!(vm.queue_scene_event("q01", module, "CALLBACK"));
    assert!(vm.execute_script_tick(0.1));
    assert!((0..4).any(|_| !vm.execute_script_tick(0.1)));
    assert!(!vm.scene_script_key_reserved("Q01", "callback"));
    assert_eq!(*vm.vm_context(), 1);
}

#[test]
fn periodic_gob_and_ui_timer_callbacks_have_separate_identities() {
    use super::super::{GlobalFunctionState, ScriptGlobalFunction};

    let mut globals = ScriptGlobalContext::<u32>::new();
    let operand = -(globals.functions().len() as i32) - 1;
    globals.register_function(ScriptGlobalFunction::new(
        "record",
        Box::new(|_, vm| {
            *vm.vm_context_mut() += 1;
            GlobalFunctionState::Completed
        }),
    ));
    let task = |name| {
        ScriptFunction::test_function(
            name,
            assemble(&[
                &op(97),
                &operand.to_le_bytes(),
                &op(13),
                &0u16.to_le_bytes(),
            ]),
        )
    };
    let module = Rc::new(RefCell::new(ScriptModule::test_module(vec![task(
        "callback",
    )])));
    let other = Rc::new(RefCell::new(ScriptModule::test_module(vec![
        task("callback"),
        task("Callback"),
    ])));
    let mut vm = ScriptVm::new_idle(Rc::new(RefCell::new(globals)), 0);
    assert!(!vm.queue_time_script(module.clone(), "missing"));
    assert!(vm.queue_time_script(module.clone(), "callback"));
    assert!(vm.queue_time_script(module.clone(), "callback"));
    assert!(vm.queue_time_script(other.clone(), "callback"));
    assert!(vm.queue_time_script(other, "Callback"));
    assert!(vm.queue_time_script(module.clone(), "Callback"));
    assert!(!vm.task_script_running(&module, "callback"));
    vm.start_task_script(module.clone(), "callback");
    assert!(vm.queue_ui_timer_script(module.clone(), "callback"));
    assert!(vm.queue_ui_timer_script(module.clone(), "callback"));
    assert!((0..16).any(|_| !vm.execute_script_tick(0.1)));
    assert_eq!(*vm.vm_context(), 4);

    vm.set_function(module, 0);
    assert!(vm.execute_script_tick(0.1));
    assert!(vm.execute_script_tick(0.1));
    assert!(vm.is_idle());
    assert!(!vm.execute_script_tick(0.1));
}

#[test]
fn task_clear_except_current_aborts_story_and_siblings_but_keeps_its_own_continuation() {
    use super::super::{GlobalFunctionState, ScriptGlobalFunction};
    let g = Rc::new(RefCell::new(ScriptGlobalContext::<()>::new()));
    let operand = -(g.borrow().functions().len() as i32) - 1;
    g.borrow_mut().register_function(ScriptGlobalFunction::new(
        "clear_except_current",
        Box::new(|_, vm| {
            vm.clear_contexts_but_current();
            GlobalFunctionState::Completed
        }),
    ));
    let module = Rc::new(RefCell::new(ScriptModule::test_module(vec![
        ScriptFunction::test_function(
            "story",
            assemble(&[
                &op(108),
                &op(2),
                &99u32.to_le_bytes(),
                &op(100),
                &(-1i32).to_le_bytes(),
                &op(13),
                &0u16.to_le_bytes(),
            ]),
        ),
        ScriptFunction::test_function(
            "hazard",
            assemble(&[
                &op(97),
                &operand.to_le_bytes(),
                &op(108),
                &op(2),
                &7u32.to_le_bytes(),
                &op(100),
                &(-2i32).to_le_bytes(),
                &op(13),
                &0u16.to_le_bytes(),
            ]),
        ),
    ])));
    let mut vm = ScriptVm::new(g.clone(), module.clone(), 0, ());
    vm.execute(0.1);
    vm.start_task_script(module.clone(), "story");
    vm.start_task_script(module.clone(), "hazard");
    vm.execute_script_tick(0.1);
    assert!(vm.context.is_none());
    assert_eq!(vm.task_scripts.len(), 1);
    vm.execute(0.1);
    for _ in 0..3 {
        vm.execute_script_tick(0.1);
    }
    assert_eq!(g.borrow().get_global(0), 0);
    assert_eq!(g.borrow().get_global(1), 7);
    assert!(vm.is_idle());

    vm.set_function(module.clone(), 0);
    vm.start_task_script(module, "hazard");
    vm.clear_contexts_but_current();
    assert!(vm.context.is_some());
    assert!(!vm.has_task_scripts());
    vm.execute(0.1);
    vm.execute(0.1);
    assert_eq!(g.borrow().get_global(0), 99);
}

#[test]
fn task_stack_fault_is_isolated_and_clearing_tasks_preserves_the_story_script() {
    let module = Rc::new(RefCell::new(ScriptModule::test_module(vec![
        ScriptFunction::test_function("main", assemble(&[&op(108), &op(13), &0u16.to_le_bytes()])),
        ScriptFunction::test_function(
            "bad",
            assemble(&[&op(0), &u16::MAX.to_le_bytes(), &op(2), &0u32.to_le_bytes()]),
        ),
        ScriptFunction::test_function(
            "suspended",
            assemble(&[&op(108), &op(13), &0u16.to_le_bytes()]),
        ),
    ])));
    let mut vm = ScriptVm::new(
        Rc::new(RefCell::new(ScriptGlobalContext::<()>::new())),
        module.clone(),
        0,
        (),
    );
    vm.execute(0.1);
    vm.start_task_script(module.clone(), "suspended");
    vm.start_task_script(module, "bad");
    vm.execute_script_tick(0.1);
    vm.execute_script_tick(0.1);
    assert_eq!(vm.task_scripts.len(), 1);
    assert!(!vm.faulted.get());
    assert_eq!(vm.sp, ScriptVm::<()>::DEFAULT_STACK_SIZE);
    assert_eq!(vm.context.as_ref().unwrap().pc, 4);
    vm.clear_task_scripts();
    assert!(!vm.has_task_scripts());
    vm.execute(0.1);
    assert!(vm.is_idle());
}

/// The operand stack must be re-based when the VM starts a fresh
/// top-level script, so drift left behind by a previous (possibly
/// aborted) script can't accumulate until `sp` walks off the end.
#[test]
fn stack_is_rebased_for_fresh_top_level_entry() {
    let inst = assemble(&[&op(108)]);
    let function = ScriptFunction::test_function("test_main", inst);
    let module = Rc::new(RefCell::new(ScriptModule::test_module(vec![function])));
    let g = Rc::new(RefCell::new(ScriptGlobalContext::<()>::new()));
    let mut vm = ScriptVm::new(g, module.clone(), 0, ());

    // Simulate a script that returned with a leaked operand stack.
    vm.context = None;
    vm.call_stack.clear();
    vm.sp = 12_345;

    vm.set_function(module, 0);
    assert_eq!(vm.sp, ScriptVm::<()>::DEFAULT_STACK_SIZE);
    assert_eq!(vm.fp, ScriptVm::<()>::DEFAULT_STACK_SIZE);
}

/// `abort_script` leaves the VM ready for the next entry, which
/// includes a sane operand stack.
#[test]
fn abort_script_rebases_the_stack() {
    let mut vm = build_vm(assemble(&[&op(108)]));
    vm.sp = 999;
    vm.abort_script();
    assert_eq!(vm.sp, ScriptVm::<()>::DEFAULT_STACK_SIZE);
    assert_eq!(vm.fp, ScriptVm::<()>::DEFAULT_STACK_SIZE);
    assert!(vm.is_idle());
}

#[test]
fn no_sink_records_nothing_observable() {
    // Set4 42; Movga4 -1 (write to shared global 0); Suspend.
    let inst = assemble(&[
        &op(2),
        &42u32.to_le_bytes(),
        &op(100),
        &(-1i32).to_le_bytes(),
        &op(108),
    ]);
    let mut vm = build_vm(inst);
    assert!(!vm.has_trace_sink());
    vm.execute(0.0);
    // Effect on global must still happen even without a sink.
    assert_eq!(vm.g.borrow().get_global(0), 42);
}

#[test]
fn global_write_event_carries_slot_and_value() {
    // Set4 11400; Movga4 -3 (write shared global slot 2); Suspend.
    let inst = assemble(&[
        &op(2),
        &11_400u32.to_le_bytes(),
        &op(100),
        &(-3i32).to_le_bytes(),
        &op(108),
    ]);
    let mut vm = build_vm(inst);
    let sink = Rc::new(VecSink::new());
    vm.set_trace_sink(Some(sink.clone() as Rc<dyn TraceSink>));
    vm.execute(0.0);

    let events = sink.snapshot();
    // Sequence numbers monotonic from 0.
    for (i, ev) in events.iter().enumerate() {
        assert_eq!(ev.seq, i as u64, "seq must be monotonic");
    }

    // Expect at minimum: GlobalWrite{Shared, slot=2, value=11400}
    // and a trailing Suspend, in that order.
    let mut write_seen = false;
    let mut suspend_seen = false;
    for ev in &events {
        match &ev.kind {
            TraceEventKind::GlobalWrite {
                scope: GlobalScope::Shared,
                slot,
                value,
                ..
            } => {
                assert_eq!(*slot, 2);
                assert_eq!(*value, 11_400);
                write_seen = true;
            }
            TraceEventKind::Suspend { .. } => {
                assert!(write_seen, "Suspend must follow the GlobalWrite");
                suspend_seen = true;
            }
            _ => {}
        }
    }
    assert!(write_seen, "missing GlobalWrite event: {:?}", events);
    assert!(suspend_seen, "missing Suspend event: {:?}", events);
}

#[test]
fn global_read_event_carries_observed_value() {
    // Pre-seed shared global 1 with 99.
    // Pga -2 (read global slot 1 -> stack); Suspend.
    let inst = assemble(&[&op(65), &(-2i32).to_le_bytes(), &op(108)]);
    let mut vm = build_vm(inst);
    vm.g.borrow_mut().set_global(1, 99);
    let sink = Rc::new(VecSink::new());
    vm.set_trace_sink(Some(sink.clone() as Rc<dyn TraceSink>));
    vm.execute(0.0);

    let events = sink.snapshot();
    let read = events
        .iter()
        .find_map(|ev| match &ev.kind {
            TraceEventKind::GlobalRead {
                scope: GlobalScope::Shared,
                slot,
                value,
                ..
            } => Some((*slot, *value)),
            _ => None,
        })
        .expect("missing GlobalRead event");
    assert_eq!(read, (1, 99));
}

#[test]
fn jz_branch_records_operand_and_taken() {
    // Two runs of:
    //   Set4 <flag>; Jz <offset>; Suspend; Ret 0;
    // - flag=0 -> taken=true, jumps past Suspend into Ret so
    //   the VM unwinds cleanly to idle.
    // - flag=1 -> taken=false, falls through into Suspend.
    // Either way the sink should record exactly one Jz Branch
    // event with the correct operand and `taken` flag.
    for &(flag, expected_taken) in &[(0u32, true), (1u32, false)] {
        let inst = assemble(&[
            &op(2),
            &flag.to_le_bytes(),
            &op(15),             // Jz
            &4i32.to_le_bytes(), // offset = 4 bytes => skips Suspend
            &op(108),            // Suspend (terminates non-taken path)
            &op(13),             // Ret
            &0u16.to_le_bytes(), // param_size = 0
        ]);
        let mut vm = build_vm(inst);
        let sink = Rc::new(VecSink::new());
        vm.set_trace_sink(Some(sink.clone() as Rc<dyn TraceSink>));
        vm.execute(0.0);

        let branches: Vec<_> = sink
            .snapshot()
            .into_iter()
            .filter_map(|ev| match ev.kind {
                TraceEventKind::Branch {
                    kind,
                    operand,
                    taken,
                    ..
                } => Some((kind, operand, taken)),
                _ => None,
            })
            .collect();
        assert_eq!(branches.len(), 1, "flag={}: {:?}", flag, branches);
        assert_eq!(branches[0].0, BranchKind::Jz);
        assert_eq!(branches[0].1, flag as i32);
        assert_eq!(branches[0].2, expected_taken, "flag={}", flag);
    }
}

/// Boundary-case coverage for the signed conditional jumps
/// (`Js`/`Jns`/`Jp`/`Jnp` — opcodes 91..=94). Each one is fed
/// the three salient operand values (`-1`, `0`, `+1`) and the
/// expected `taken` outcome is asserted against upstream
/// AngelScript semantics (`as_context.cpp`):
///   * `Js`  → taken iff `data < 0`
///   * `Jns` → taken iff `data >= 0`
///   * `Jp`  → taken iff `data > 0`
///   * `Jnp` → taken iff `data <= 0`
/// Regression coverage for the long-latent inversion bug where
/// each helper checked the opposite condition and PAL4
/// `q01/func1001`'s plot-progression chain dead-ended (PLOT
/// BLOCK B unreachable, blocking the "return home with 古玉"
/// scene). Also asserts the sink records exactly one Branch
/// event per jump so the agent-trace consumer stays in sync.
#[test]
fn signed_jumps_match_upstream_angelscript_semantics() {
    let cases: &[(u8, BranchKind, &str, &[(i32, bool)])] = &[
        (
            91,
            BranchKind::JsJgez,
            "Js",
            &[(-1, true), (0, false), (1, false)],
        ),
        (
            92,
            BranchKind::JnsJlz,
            "Jns",
            &[(-1, false), (0, true), (1, true)],
        ),
        (
            93,
            BranchKind::JpJlez,
            "Jp",
            &[(-1, false), (0, false), (1, true)],
        ),
        (
            94,
            BranchKind::JnpJgz,
            "Jnp",
            &[(-1, true), (0, true), (1, false)],
        ),
    ];
    for &(opcode, expected_kind, name, vectors) in cases {
        for &(operand, expected_taken) in vectors {
            let inst = assemble(&[
                &op(2),
                &operand.to_le_bytes(),
                &op(opcode),
                &4i32.to_le_bytes(),
                &op(108),
                &op(13),
                &0u16.to_le_bytes(),
            ]);
            let mut vm = build_vm(inst);
            let sink = Rc::new(VecSink::new());
            vm.set_trace_sink(Some(sink.clone() as Rc<dyn TraceSink>));
            vm.execute(0.0);

            let branches: Vec<_> = sink
                .snapshot()
                .into_iter()
                .filter_map(|ev| match ev.kind {
                    TraceEventKind::Branch {
                        kind,
                        operand,
                        taken,
                        ..
                    } => Some((kind, operand, taken)),
                    _ => None,
                })
                .collect();
            assert_eq!(
                branches.len(),
                1,
                "{} operand={}: {:?}",
                name,
                operand,
                branches
            );
            assert_eq!(branches[0].0, expected_kind, "{} operand={}", name, operand);
            assert_eq!(branches[0].1, operand, "{} operand={}", name, operand);
            assert_eq!(
                branches[0].2, expected_taken,
                "{} operand={} expected taken={}",
                name, operand, expected_taken
            );
        }
    }
}

/// `Jz`/`Jnz` pop their operand off the stack (vm.rs ~770/793)
/// — `Js`/`Jns`/`Jp`/`Jnp` must do the same. Without that
/// `sp += 4` the comparison result accumulates on the operand
/// stack and shifts every subsequent push downwards, corrupting
/// `string@`/`CallSys` arg marshalling. We construct a tiny
/// program that pushes a sentinel before the jump and a `Set4`
/// after; the sentinel must be reachable at the SAME stack
/// slot the post-`Set4` value occupies after the jump consumes
/// its operand. We sample stack depth via `Cmpii` + `Jz`: the
/// second branch's `operand` reads the value at the new `sp`,
/// which equals the sentinel iff the signed jump popped.
#[test]
fn signed_jumps_pop_operand_off_stack() {
    // Layout (operand `1` is `Js`-NOT-taken so the jump is a
    // pure stack-pop):
    //   Set4 sentinel(0x1234abcd)  ; push sentinel
    //   Set4 1                     ; push +1 as jump operand
    //   Js +0                      ; pops +1 (taken=false: data<0)
    //   Cmpii 0x1234abcd           ; pops sentinel; pushes 0 (eq)
    //   Jz +4                      ; pops 0, taken=true -> skips Suspend
    //   Suspend
    //   Ret 0
    const SENTINEL: i32 = 0x1234abcdu32 as i32;
    let inst = assemble(&[
        &op(2),
        &SENTINEL.to_le_bytes(),
        &op(2),
        &1i32.to_le_bytes(),
        &op(91),
        &0i32.to_le_bytes(),
        &op(95),
        &SENTINEL.to_le_bytes(),
        &op(15),
        &4i32.to_le_bytes(),
        &op(108),
        &op(13),
        &0u16.to_le_bytes(),
    ]);
    let mut vm = build_vm(inst);
    let sink = Rc::new(VecSink::new());
    vm.set_trace_sink(Some(sink.clone() as Rc<dyn TraceSink>));
    vm.execute(0.0);

    let branches: Vec<_> = sink
        .snapshot()
        .into_iter()
        .filter_map(|ev| match ev.kind {
            TraceEventKind::Branch {
                kind,
                operand,
                taken,
                ..
            } => Some((kind, operand, taken)),
            _ => None,
        })
        .collect();
    assert_eq!(branches.len(), 2, "{:?}", branches);
    // Js consumed the +1 operand without taking.
    assert_eq!(branches[0], (BranchKind::JsJgez, 1, false));
    // If Js popped, Cmpii then compared the sentinel against
    // itself and pushed 0, so the following Jz fires.
    assert_eq!(branches[1], (BranchKind::Jz, 0, true));
}

/// `Cmpii` (opcode 95 / 96 / 103) must write back `sign(lhs - rhs)`
/// matching upstream AngelScript (`asBC_CMPIi` in
/// `as_context.cpp`) — i.e. `-1` when `lhs < rhs`, `0` on equal,
/// `+1` when `lhs > rhs`. The conditional-jump helpers
/// (`Js<0`/`Jns>=0`/`Jp>0`/`Jnp<=0`, locked by
/// `signed_jumps_match_upstream_angelscript_semantics`) consume
/// that result directly, so a sign inversion here de-syncs every
/// `Cmpii + Jcc` gate in the shipped PAL4 scripts.
///
/// Regression coverage for the Q01/Q01 → Q01/N01 plot-return bug:
/// `q01/func1001`'s entry gate is `Rdga4 -1 ; Cmpii 11400 ; Jns
/// +N`, and with a fresh save (`shared[0] == 0`) it MUST fall
/// through to Path A (`arena_load Q01/N01`). Pre-fix `Cmpii`
/// returned `+1` for `0 < 11400`, the `Jns >= 0` predicate took
/// the wrong leg, and the party landed in `Q01/N02` instead.
#[test]
fn cmpi_matches_upstream_angelscript_semantics() {
    // Run `Set4 lhs ; Cmpii(opcode) rhs ; Js +N ; Suspend ; Ret`
    // and inspect the recorded `Js` Branch event. `Js` is taken
    // iff cmpi pushed `-1`; the trace's `operand` field is the
    // raw value popped, so we get both "taken" and "operand"
    // assertions for free.
    struct Case {
        opcode: u8, // 95 = i32, 96 = u32, 103 = f32
        name: &'static str,
        lhs: [u8; 4],
        rhs: [u8; 4],
        expected_sign: i32,
    }
    let cases = [
        // i32 — the case that broke Q01.
        Case {
            opcode: 95,
            name: "i32 lhs<rhs",
            lhs: 0i32.to_le_bytes(),
            rhs: 11_400i32.to_le_bytes(),
            expected_sign: -1,
        },
        Case {
            opcode: 95,
            name: "i32 lhs==rhs",
            lhs: 11_400i32.to_le_bytes(),
            rhs: 11_400i32.to_le_bytes(),
            expected_sign: 0,
        },
        Case {
            opcode: 95,
            name: "i32 lhs>rhs",
            lhs: 11_500i32.to_le_bytes(),
            rhs: 11_400i32.to_le_bytes(),
            expected_sign: 1,
        },
        // i32 with negative operands — guards against accidental
        // unsigned comparison.
        Case {
            opcode: 95,
            name: "i32 negative lhs<rhs",
            lhs: (-5i32).to_le_bytes(),
            rhs: 3i32.to_le_bytes(),
            expected_sign: -1,
        },
        Case {
            opcode: 95,
            name: "i32 lhs>negative rhs",
            lhs: 3i32.to_le_bytes(),
            rhs: (-5i32).to_le_bytes(),
            expected_sign: 1,
        },
        // u32 — same numeric outcome but exercises the
        // monomorphisation specialised on the unsigned generic.
        Case {
            opcode: 96,
            name: "u32 lhs<rhs",
            lhs: 0u32.to_le_bytes(),
            rhs: 11_400u32.to_le_bytes(),
            expected_sign: -1,
        },
        Case {
            opcode: 96,
            name: "u32 lhs>rhs",
            lhs: 11_500u32.to_le_bytes(),
            rhs: 11_400u32.to_le_bytes(),
            expected_sign: 1,
        },
        // f32 — covers float Cmpi (opcode 103) used by camera /
        // movement scripts.
        Case {
            opcode: 103,
            name: "f32 lhs<rhs",
            lhs: 1.5f32.to_le_bytes(),
            rhs: 2.5f32.to_le_bytes(),
            expected_sign: -1,
        },
        Case {
            opcode: 103,
            name: "f32 lhs==rhs",
            lhs: 2.5f32.to_le_bytes(),
            rhs: 2.5f32.to_le_bytes(),
            expected_sign: 0,
        },
        Case {
            opcode: 103,
            name: "f32 lhs>rhs",
            lhs: 3.0f32.to_le_bytes(),
            rhs: 2.5f32.to_le_bytes(),
            expected_sign: 1,
        },
    ];

    for case in &cases {
        let inst = assemble(&[
            &op(2),
            &case.lhs,
            &op(case.opcode),
            &case.rhs,
            &op(91), // Js
            &4i32.to_le_bytes(),
            &op(108), // Suspend
            &op(13),
            &0u16.to_le_bytes(),
        ]);
        let mut vm = build_vm(inst);
        let sink = Rc::new(VecSink::new());
        vm.set_trace_sink(Some(sink.clone() as Rc<dyn TraceSink>));
        vm.execute(0.0);

        let branches: Vec<_> = sink
            .snapshot()
            .into_iter()
            .filter_map(|ev| match ev.kind {
                TraceEventKind::Branch {
                    kind,
                    operand,
                    taken,
                    ..
                } => Some((kind, operand, taken)),
                _ => None,
            })
            .collect();
        assert_eq!(
            branches.len(),
            1,
            "{}: expected exactly one Js branch, got {:?}",
            case.name,
            branches
        );
        let (kind, operand, taken) = branches[0];
        assert_eq!(kind, BranchKind::JsJgez, "{}", case.name);
        assert_eq!(
            operand, case.expected_sign,
            "{}: cmpi pushed wrong sign",
            case.name
        );
        assert_eq!(
            taken,
            case.expected_sign < 0,
            "{}: Js predicate disagrees with cmpi result",
            case.name
        );
    }
}

/// End-to-end regression for the Q01/Q01 → Q01/N01 plot-return
/// bug. Models the actual entry gate of `q01/func1001`:
///
/// ```text
/// Rdga4 -1            ; push shared[0]
/// Cmpii 11400         ; push sign(shared[0] - 11400)
/// Jns +N              ; if shared[0] >= 11400, jump to PATH_B
/// Set4 PATH_A         ; push PATH_A marker
/// Jmp +M              ; skip past PATH_B Set4
/// Set4 PATH_B         ; Jns target
/// Movga4 -2           ; pop top -> shared[1] (post-execute inspection)
/// Suspend             ; yield with context intact
/// ```
///
/// We assert that with `shared[0] == 0` we land in PATH_A (the
/// "send the party back to Q01/N01" leg), and with
/// `shared[0] == 11400` / `11500` we land in PATH_B (the "advance
/// to Q01/N02" leg). The exact `Rdga4 -1 ; Cmpii 11400 ; Jns +N`
/// triplet is the entry gate of `q01.csb::func1001` as dumped by
/// `pal4_plot_dump --debug-fn func1001`; the same shape guards
/// every Q01 plot transition.
#[test]
fn q01_func1001_gate_routes_low_plot_to_path_a() {
    const PATH_A: u32 = 0xA0A0_A0A0;
    const PATH_B: u32 = 0xB0B0_B0B0;

    // Byte offsets (each Set4 / Cmpii / Jcc / Jmp / Rdga4 / Movga4
    // is 8 bytes; Suspend is 4):
    //   0x00..0x08  Rdga4 -1
    //   0x08..0x10  Cmpii 11400
    //   0x10..0x18  Jns +16   ; post-fetch pc = 0x18, target = 0x28
    //   0x18..0x20  Set4 PATH_A
    //   0x20..0x28  Jmp  +8   ; post-fetch pc = 0x28, target = 0x30
    //   0x28..0x30  Set4 PATH_B           (Jns target)
    //   0x30..0x38  Movga4 -2             (Jmp target / Path A fall-through)
    //   0x38..0x3c  Suspend
    let assemble_program = || -> Vec<u8> {
        assemble(&[
            &op(99),
            &(-1i32).to_le_bytes(),
            &op(95),
            &11_400i32.to_le_bytes(),
            &op(92),
            &16i32.to_le_bytes(),
            &op(2),
            &PATH_A.to_le_bytes(),
            &op(14),
            &8i32.to_le_bytes(),
            &op(2),
            &PATH_B.to_le_bytes(),
            &op(100),
            &(-2i32).to_le_bytes(),
            &op(108),
        ])
    };

    let cases = [(0i32, PATH_A), (11_400, PATH_B), (11_500, PATH_B)];
    for &(plot_state, expected_marker) in &cases {
        let mut vm = build_vm(assemble_program());
        vm.g.borrow_mut().set_global(0, plot_state as u32);
        vm.execute(0.0);

        let chosen = vm.g.borrow().get_global(1);
        assert_eq!(
            chosen, expected_marker,
            "shared[0]={} should route to marker 0x{:08X}, got 0x{:08X}",
            plot_state, expected_marker, chosen
        );
    }
}
