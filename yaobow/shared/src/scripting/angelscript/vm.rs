use std::{cell::RefCell, rc::Rc};

#[cfg(enable_debug)]
use super::debug::{DebugIpcClient, Notification, Request};

use super::{
    global_context::{GlobalFunctionContinuation, ScriptGlobalContext},
    module::{ScriptFunction, ScriptModule},
    trace::{BranchKind, GlobalScope, TraceEvent, TraceEventKind, TraceSink},
};

#[derive(Clone)]
pub(crate) struct ScriptFunctionContext {
    pub(crate) module: Rc<RefCell<ScriptModule>>,
    function_index: usize,
    pc: usize,
}

impl ScriptFunctionContext {
    pub fn new(module: Rc<RefCell<ScriptModule>>, function_index: usize) -> Self {
        Self {
            module,
            function_index,
            pc: 0,
        }
    }
}

struct TaskScriptState<T: 'static> {
    context: Option<ScriptFunctionContext>,
    call_stack: Vec<ScriptCallFrame>,
    robj: usize,
    stack: Vec<u8>,
    sp: usize,
    fp: usize,
    r1: u32,
    r2: u32,
    faulted: bool,
    yield_func: Vec<GlobalFunctionContinuation<T>>,
    imm: bool,
}

impl<T: 'static> TaskScriptState<T> {
    fn finished(&self) -> bool {
        self.context.is_none() && self.call_stack.is_empty()
    }
}

struct ScriptCallFrame {
    context: ScriptFunctionContext,
    fp: usize,
}

// Native lookup prefixes the function name with its source.
#[derive(Clone, PartialEq, Eq)]
enum QueuedScriptKind {
    GobTask,
    Periodic,
    UiTimer,
    SceneEvent(String),
    GobExamine(String),
}

impl QueuedScriptKind {
    fn scene_key(&self) -> Option<&str> {
        match self {
            Self::SceneEvent(scene) | Self::GobExamine(scene) => Some(scene),
            _ => None,
        }
    }
}

struct TaskScript<T: 'static> {
    kind: QueuedScriptKind,
    module: Rc<RefCell<ScriptModule>>,
    function_index: usize,
    state: TaskScriptState<T>,
}

pub struct ScriptVm<TAppContext: 'static> {
    pub(crate) vm_context: TAppContext,
    pub(crate) g: Rc<RefCell<ScriptGlobalContext<TAppContext>>>,
    pub(crate) context: Option<ScriptFunctionContext>,

    #[cfg(enable_debug)]
    debug_client: DebugIpcClient,

    call_stack: Vec<ScriptCallFrame>,
    task_scripts: Vec<TaskScript<TAppContext>>,
    executing_task: bool,
    executing_scene_key: Option<(String, String)>,
    clear_other_scripts: bool,

    pub(crate) heap: Vec<Option<String>>,
    pub(crate) robj: usize,

    stack: Vec<u8>,
    sp: usize,
    fp: usize,
    r1: u32,
    r2: u32,

    /// Set when a stack access goes out of bounds. The execution loop
    /// checks this and aborts the current script gracefully instead of
    /// letting an out-of-bounds index panic and crash the whole game.
    faulted: std::cell::Cell<bool>,

    yield_func: Vec<GlobalFunctionContinuation<TAppContext>>,
    pub(crate) imm: bool,

    /// Optional execution-trace sink. `None` is the unobserved (zero-
    /// overhead) default. When set, the VM emits a [`TraceEvent`] for
    /// every branch / sysfn call / global read or write — see
    /// `super::trace` for the event reference and the agent-server
    /// integration.
    trace_sink: Option<Rc<dyn TraceSink>>,
    /// Monotonic counter for [`TraceEvent::seq`]. Allocated only
    /// when a sink is installed; held in a `Cell` so the read-only
    /// emit path doesn't need `&mut self`.
    trace_seq: std::cell::Cell<u64>,
}

impl<TAppContext: 'static> ScriptVm<TAppContext> {
    /// Per-VM stack capacity in bytes. The legacy default was 1024,
    /// but PAL4 scripts genuinely allocate large local-variable
    /// frames in late-game cutscenes (Q04 onward) and the operand
    /// stack regularly approaches a few KB during deep call chains.
    /// Underrunning panics with `attempt to subtract with overflow`
    /// in `str()`/`set4()`/etc. when `sp` is already at 0.
    ///
    /// 64 KB matches upstream AngelScript's default initial stack
    /// per context and gives substantial headroom for the planner's
    /// long-running fire-many-triggers sessions. Memory cost is
    /// trivial (one Vec<u8> per VM, and PAL4 only ever has one VM
    /// alive at a time).
    const DEFAULT_STACK_SIZE: usize = 64 * 1024;

    pub fn new(
        g: Rc<RefCell<ScriptGlobalContext<TAppContext>>>,
        module: Rc<RefCell<ScriptModule>>,
        function_index: usize,
        vm_context: TAppContext,
    ) -> Self {
        Self::new_inner(g, Some((module, function_index)), vm_context)
    }

    /// Construct a VM whose execution context starts out empty
    /// (`context: None`, empty call stack). Callers install the
    /// initial entry function later via [`set_function`] /
    /// [`set_function_by_name2`] / [`set_function_by_index`].
    ///
    /// This is the right constructor for hosts that want to decide
    /// whether to kick the new-game opening (e.g. on first activate)
    /// versus stay idle (e.g. after restoring a saved game). Pairs
    /// with [`is_idle`] for the "should I kick?" check.
    pub fn new_idle(
        g: Rc<RefCell<ScriptGlobalContext<TAppContext>>>,
        vm_context: TAppContext,
    ) -> Self {
        Self::new_inner(g, None, vm_context)
    }

    fn new_inner(
        g: Rc<RefCell<ScriptGlobalContext<TAppContext>>>,
        entry: Option<(Rc<RefCell<ScriptModule>>, usize)>,
        vm_context: TAppContext,
    ) -> Self {
        let mut vm = Self {
            vm_context,
            g,
            context: entry.map(|(module, index)| ScriptFunctionContext::new(module, index)),
            call_stack: vec![],
            task_scripts: vec![],
            executing_task: false,
            executing_scene_key: None,
            clear_other_scripts: false,
            heap: vec![],
            r1: 0,
            r2: 0,
            robj: 0,
            yield_func: vec![],

            #[cfg(enable_debug)]
            debug_client: DebugIpcClient::new(),

            stack: vec![0; Self::DEFAULT_STACK_SIZE],
            sp: Self::DEFAULT_STACK_SIZE,
            fp: Self::DEFAULT_STACK_SIZE,

            faulted: std::cell::Cell::new(false),

            imm: false,

            trace_sink: None,
            trace_seq: std::cell::Cell::new(0),
        };

        vm.debug_update_module();
        vm
    }

    pub fn vm_context(&self) -> &TAppContext {
        &self.vm_context
    }

    pub fn vm_context_mut(&mut self) -> &mut TAppContext {
        &mut self.vm_context
    }

    /// True iff the VM has no active execution context and no
    /// suspended callers — i.e. it has either never been kicked or
    /// the most recent script has fully completed. Hosts use this to
    /// gate "install the new-game opening" logic so they don't
    /// trample a running script.
    pub fn is_idle(&self) -> bool {
        self.context.is_none() && self.call_stack.is_empty() && !self.has_task_scripts()
    }

    pub fn has_task_scripts(&self) -> bool {
        self.executing_task || !self.task_scripts.is_empty()
    }

    pub(crate) fn task_script_running(
        &self,
        module: &Rc<RefCell<ScriptModule>>,
        name: &str,
    ) -> bool {
        self.task_scripts.iter().any(|task| {
            task.kind == QueuedScriptKind::GobTask
                && Rc::ptr_eq(&task.module, module)
                && module.borrow().functions[task.function_index].name == name
                && !task.state.finished()
        })
    }

    pub fn clear_task_scripts(&mut self) {
        self.task_scripts.clear();
    }

    pub(crate) fn clear_world_task_scripts(&mut self) {
        self.task_scripts
            .retain(|task| matches!(task.kind, QueuedScriptKind::SceneEvent(_)));
    }

    pub fn clear_contexts_but_current(&mut self) {
        self.clear_task_scripts();
        if self.executing_task {
            self.clear_other_scripts = true;
        }
    }

    /// Independent contexts share engine services, globals and string handles,
    /// but never operand stacks, registers, callers or suspended continuations.
    pub fn start_task_script(&mut self, module: Rc<RefCell<ScriptModule>>, name: &str) -> bool {
        self.queue_script(QueuedScriptKind::GobTask, module, name)
    }

    pub(crate) fn queue_time_script(
        &mut self,
        module: Rc<RefCell<ScriptModule>>,
        name: &str,
    ) -> bool {
        self.queue_script(QueuedScriptKind::Periodic, module, name)
    }

    pub(crate) fn queue_ui_timer_script(
        &mut self,
        module: Rc<RefCell<ScriptModule>>,
        name: &str,
    ) -> bool {
        self.queue_script(QueuedScriptKind::UiTimer, module, name)
    }

    pub(crate) fn queue_scene_event(
        &mut self,
        scene: &str,
        module: Rc<RefCell<ScriptModule>>,
        name: &str,
    ) -> bool {
        self.queue_script(QueuedScriptKind::SceneEvent(scene.into()), module, name)
    }

    pub(crate) fn scene_script_key_reserved(&self, scene: &str, name: &str) -> bool {
        let matches = |owner: &str, function: &str| {
            owner.eq_ignore_ascii_case(scene) && function.eq_ignore_ascii_case(name)
        };
        self.executing_scene_key
            .as_ref()
            .is_some_and(|(owner, function)| matches(owner, function))
            || self.task_scripts.iter().any(|task| {
                task.kind.scene_key().is_some_and(|owner| {
                    matches(
                        owner,
                        &task.module.borrow().functions[task.function_index].name,
                    )
                })
            })
    }

    pub(crate) fn queue_gob_examine(
        &mut self,
        scene: &str,
        module: Rc<RefCell<ScriptModule>>,
        name: &str,
    ) -> bool {
        self.queue_script(QueuedScriptKind::GobExamine(scene.into()), module, name)
    }

    pub(crate) fn active_scene_events(&self, scene: &str) -> Vec<String> {
        self.task_scripts
            .iter()
            .filter_map(|task| {
                let QueuedScriptKind::SceneEvent(key) = &task.kind else {
                    return None;
                };
                key.eq_ignore_ascii_case(scene).then(|| {
                    task.module.borrow().functions[task.function_index]
                        .name
                        .clone()
                })
            })
            .collect()
    }

    fn queue_script(
        &mut self,
        kind: QueuedScriptKind,
        module: Rc<RefCell<ScriptModule>>,
        name: &str,
    ) -> bool {
        if let Some(scene) = kind.scene_key()
            && self.scene_script_key_reserved(scene, name)
        {
            return true;
        }
        let function_index = module
            .borrow()
            .functions
            .iter()
            .position(|f| f.name == name);
        let duplicate = self
            .task_scripts
            .iter()
            .any(|task| match (&task.kind, &kind) {
                (QueuedScriptKind::Periodic, QueuedScriptKind::Periodic) => {
                    task.module.borrow().functions[task.function_index].name == name
                }
                _ if function_index.is_none() => false,
                (QueuedScriptKind::UiTimer, QueuedScriptKind::UiTimer) => true,
                _ => {
                    task.kind == kind
                        && Rc::ptr_eq(&module, &task.module)
                        && Some(task.function_index) == function_index
                }
            });
        if duplicate {
            return true;
        }
        let Some(function_index) = function_index else {
            return false;
        };
        self.task_scripts.push(TaskScript {
            kind,
            module: module.clone(),
            function_index,
            state: TaskScriptState {
                context: Some(ScriptFunctionContext::new(module, function_index)),
                call_stack: vec![],
                robj: 0,
                stack: vec![0; Self::DEFAULT_STACK_SIZE],
                sp: Self::DEFAULT_STACK_SIZE,
                fp: Self::DEFAULT_STACK_SIZE,
                r1: 0,
                r2: 0,
                faulted: false,
                yield_func: vec![],
                imm: false,
            },
        });
        true
    }

    /// Returns whether a context was selected, even if it returned this tick.
    pub fn execute_script_tick(&mut self, delta_sec: f32) -> bool {
        // palScriptExe retires at most one finished entry per tick.
        if self
            .task_scripts
            .last()
            .is_some_and(|task| task.state.finished())
        {
            self.task_scripts.pop();
        }
        let Some(mut task) = self.task_scripts.pop() else {
            let selected = self.context.is_some();
            self.execute(delta_sec);
            return selected;
        };
        if task.state.finished() {
            self.task_scripts.push(task);
            return true;
        }
        let index = self.task_scripts.len();
        self.executing_task = true;
        self.executing_scene_key = task.kind.scene_key().map(|scene| {
            (
                scene.to_owned(),
                task.module.borrow().functions[task.function_index]
                    .name
                    .clone(),
            )
        });
        self.swap_task_state(&mut task.state);
        self.debug_update_module();
        self.execute(delta_sec);
        self.swap_task_state(&mut task.state);
        if self.clear_other_scripts {
            self.context = None;
            self.call_stack.clear();
            self.yield_func.clear();
            self.rebase_stack("clear_contexts_but_current");
            self.clear_task_scripts();
        }
        self.task_scripts
            .insert(index.min(self.task_scripts.len()), task);
        self.executing_task = false;
        self.executing_scene_key = None;
        self.clear_other_scripts = false;
        self.debug_update_module();
        true
    }

    fn swap_task_state(&mut self, state: &mut TaskScriptState<TAppContext>) {
        use std::mem::swap;
        swap(&mut self.context, &mut state.context);
        swap(&mut self.call_stack, &mut state.call_stack);
        swap(&mut self.robj, &mut state.robj);
        swap(&mut self.stack, &mut state.stack);
        swap(&mut self.sp, &mut state.sp);
        swap(&mut self.fp, &mut state.fp);
        swap(&mut self.r1, &mut state.r1);
        swap(&mut self.r2, &mut state.r2);
        state.faulted = self.faulted.replace(state.faulted);
        swap(&mut self.yield_func, &mut state.yield_func);
        swap(&mut self.imm, &mut state.imm);
    }

    pub fn set_function(&mut self, module: Rc<RefCell<ScriptModule>>, index: usize) {
        if self.context.is_some() {
            self.call_stack.push(ScriptCallFrame {
                context: self.context.clone().unwrap(),
                fp: self.fp,
            });
        } else if self.call_stack.is_empty() {
            // Fresh top-level entry: nothing can still be live on the
            // operand stack, so re-base it. See `rebase_stack`.
            self.rebase_stack("set_function");
        }

        self.context = Some(ScriptFunctionContext::new(module, index));
        self.fp = self.sp;

        self.debug_update_module();
    }

    pub fn set_function_by_name2(&mut self, module: Rc<RefCell<ScriptModule>>, name: &str) {
        for (i, f) in module.borrow().functions.iter().enumerate() {
            if f.name.as_str() == name {
                self.set_function(module.clone(), i)
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn set_test_pc(&mut self, pc: usize) {
        self.context.as_mut().unwrap().pc = pc;
    }

    #[cfg(test)]
    pub(crate) fn test_pc(&self) -> Option<usize> {
        self.context.as_ref().map(|context| context.pc)
    }

    /// Name of the function the VM is currently executing, if any.
    /// `None` when the VM is idle between scripts (e.g. waiting for
    /// the director to load the next entry).
    pub fn current_function_name(&self) -> Option<String> {
        let scene_event = (!self.executing_task)
            .then(|| {
                self.task_scripts.iter().rev().find_map(|task| {
                    if matches!(task.kind, QueuedScriptKind::SceneEvent(_)) {
                        task.state.context.as_ref()
                    } else {
                        None
                    }
                })
            })
            .flatten();
        let ctx = scene_event.or(self.context.as_ref())?;
        let module = ctx.module.borrow();
        module
            .functions
            .get(ctx.function_index)
            .map(|f| f.name.clone())
    }

    /// Install (or replace) the execution-trace sink.
    ///
    /// The hot-path cost while a sink is active is one indirect call
    /// per recorded event plus one `Cell` increment for the
    /// monotonic sequence number. Pass `None` to disable tracing —
    /// the interpreter loop short-circuits on the [`Option`] check.
    pub fn set_trace_sink(&mut self, sink: Option<Rc<dyn TraceSink>>) {
        self.trace_sink = sink;
    }

    /// True once a sink has been installed via
    /// [`Self::set_trace_sink`]. Useful for assertions in tests.
    pub fn has_trace_sink(&self) -> bool {
        self.trace_sink.is_some()
    }

    /// Emit a trace event. Inlined and self-no-op when the sink is
    /// absent so the unobserved path is a single `Option::is_none`.
    #[inline]
    pub(crate) fn trace(&self, kind: TraceEventKind) {
        if let Some(sink) = self.trace_sink.as_ref() {
            let seq = self.trace_seq.get();
            self.trace_seq.set(seq.wrapping_add(1));
            sink.record(TraceEvent { seq, kind });
        }
    }

    /// True when a trace sink is active. Lets opcode handlers skip
    /// the auxiliary work needed to assemble an event (e.g. looking
    /// up sysfn names) when nobody will read it.
    #[inline]
    pub(crate) fn trace_enabled(&self) -> bool {
        self.trace_sink.is_some()
    }

    pub fn stack_peek<T: std::marker::Copy>(&mut self) -> Option<T> {
        if self.sp < self.stack.len() - std::mem::size_of::<T>() {
            let ret: T = unsafe { self.read_stack(self.sp) };
            Some(ret)
        } else {
            None
        }
    }

    /// Reads the 4-byte word at an absolute operand-stack address.
    /// `None` when the address is out of range.
    ///
    /// AngelScript passes object arguments as *stack addresses*: the
    /// slot at that address holds the object's heap index. Sysfn
    /// handlers that implement object methods (see the `string.*`
    /// operators in `global_context`) need to follow that indirection.
    pub fn stack_word_at(&self, addr: u32) -> Option<u32> {
        let addr = addr as usize;
        if addr + 4 <= self.stack.len() {
            Some(unsafe { self.read_stack(addr) })
        } else {
            None
        }
    }

    /// Writes the 4-byte word at an absolute operand-stack address.
    /// Returns `false` when the address is out of range.
    pub fn set_stack_word_at(&mut self, addr: u32, value: u32) -> bool {
        let addr = addr as usize;
        if addr + 4 <= self.stack.len() {
            unsafe { self.write_stack(addr, value) };
            true
        } else {
            false
        }
    }

    /// True when `addr` looks like a live operand-stack address (used
    /// to tell an object argument apart from an immediate value).
    pub fn is_stack_address(&self, addr: u32) -> bool {
        let addr = addr as usize;
        addr >= self.sp.min(self.fp) && addr + 4 <= self.stack.len()
    }

    /// The heap slot backing a `string` object, given the raw word the
    /// script pushed for it — either the heap index itself or the
    /// address of a stack slot holding it.
    pub fn resolve_object_index(&self, word: u32) -> Option<usize> {
        if self.is_stack_address(word) {
            let index = self.stack_word_at(word)? as usize;
            if index < self.heap.len() {
                return Some(index);
            }
        }

        if (word as usize) < self.heap.len() {
            return Some(word as usize);
        }

        None
    }

    /// Reads a heap-resident string object.
    pub fn get_object(&self, index: usize) -> Option<&String> {
        self.heap.get(index).and_then(|o| o.as_ref())
    }

    /// Overwrites a heap-resident string object.
    pub fn set_object(&mut self, index: usize, value: String) {
        if let Some(slot) = self.heap.get_mut(index) {
            *slot = Some(value);
        }
    }

    pub fn stack_pop<T: std::marker::Copy>(&mut self) -> T {
        let ret: T = unsafe { self.read_stack(self.sp) };
        self.sp += std::mem::size_of::<T>();
        ret
    }

    pub fn stack_push<T: std::marker::Copy>(&mut self, ret: T) {
        self.sp -= std::mem::size_of::<T>();
        unsafe { self.write_stack(self.sp, ret) };
    }

    /// Set the AS "return register" (`r1`) to a value of any
    /// 4-byte-or-less `Copy` type (`i32`, `u32`, `f32`, `u8`, …).
    ///
    /// PAL4's bytecode emits sysfn returns as `CallSys ; Rret4`
    /// (or eventually `Rret8`, though no PAL4 module uses the
    /// 8-byte form). `Rret4` pushes `r1` onto the operand stack
    /// — so a sysfn that wants its return value to be readable
    /// by the script must write `r1` here. **Pushing onto the
    /// operand stack directly (`stack_push`) does not work for
    /// PAL4: the script never reads the stack after a sysfn
    /// call, and the stale push leaks the operand stack until
    /// it eventually underflows.** See AS calling-convention
    /// notes in CLAUDE.md.
    ///
    /// We tile the supplied bytes into the low end of `r1`
    /// (little-endian on every Rust target we support), zero-
    /// extending if `T` is smaller than 4 bytes. The `Sret8` /
    /// `Rret8` pair is unused by PAL4 so we don't provide an
    /// `r2` setter.
    pub fn set_ret_value<T: std::marker::Copy>(&mut self, value: T) {
        let size = std::mem::size_of::<T>();
        assert!(
            size <= std::mem::size_of::<u32>(),
            "set_ret_value: T must fit in the 4-byte AS r1 register"
        );
        let mut buf: u32 = 0;
        unsafe {
            std::ptr::copy_nonoverlapping(
                &value as *const T as *const u8,
                &mut buf as *mut u32 as *mut u8,
                size,
            );
        }
        self.r1 = buf;
    }

    /// Restore `sp` / `fp` to the empty-stack base.
    ///
    /// PAL4's bytecode plus our sysfn table are not perfectly
    /// stack-balanced: a handful of `gi*` handlers and the odd
    /// `Ret`/`Pop` pairing leave `sp` a few slots off where it
    /// started. Nothing resets it, so the drift is *cumulative* —
    /// over a long session `sp` walks out of `stack` entirely and
    /// every subsequent script dies with
    /// "stack out-of-bounds during read_stack" (observed at
    /// `Q03/XN03Y` with `sp=327404` against a 65536-byte stack,
    /// which then poisoned `Q03_MUSIC` and every later script too).
    ///
    /// Re-basing is only safe when no frame is live, i.e. when the
    /// VM is idle or has just been reset by a fault. Callers must
    /// establish that; this only performs the write (and logs, so a
    /// genuinely leaking sysfn is still discoverable).
    fn rebase_stack(&mut self, reason: &str) {
        if self.sp != Self::DEFAULT_STACK_SIZE || self.fp != Self::DEFAULT_STACK_SIZE {
            log::debug!(
                "AngelScript VM re-basing operand stack at {reason}: sp {} -> {}, fp {} -> {} \
                 (drift {} bytes)",
                self.sp,
                Self::DEFAULT_STACK_SIZE,
                self.fp,
                Self::DEFAULT_STACK_SIZE,
                self.sp as i64 - Self::DEFAULT_STACK_SIZE as i64,
            );
        }
        self.sp = Self::DEFAULT_STACK_SIZE;
        self.fp = Self::DEFAULT_STACK_SIZE;
    }

    /// Aborts the currently-executing script by clearing the
    /// execution context and call stack, the same way the stack-fault
    /// recovery path does in `execute()`. Use this from a sysfn
    /// handler when continuing would cascade into a panic — e.g.
    /// `giArenaLoad` failing means the surrounding cutscene's
    /// follow-up `giPlayer*` calls would dereference actors in a
    /// scene that was never loaded. Leaves the VM ready to accept a
    /// fresh `set_function*` call (the agent server / trigger
    /// dispatch / next `giArenaLoad` will re-enter naturally).
    pub fn abort_script(&mut self) {
        log::warn!(
            "AngelScript VM script aborted from sysfn handler (fn={} sp={} fp={})",
            self.current_fn_name(),
            self.sp,
            self.fp,
        );
        self.context = None;
        self.call_stack.clear();
        self.yield_func.clear();
        self.clear_task_scripts();
        self.rebase_stack("abort_script");
    }

    pub fn push_object(&mut self, object: String) -> usize {
        for i in 0..self.heap.len() {
            if self.heap[i].is_none() {
                self.heap[i] = Some(object);
                return i;
            }
        }

        self.heap.push(Some(object));
        return self.heap.len() - 1;
    }

    pub fn execute(&mut self, delta_sec: f32) {
        let mut next_slice = Vec::new();
        self.execute_slice(delta_sec, &mut next_slice);
        if self.context.is_some() {
            self.yield_func.append(&mut next_slice);
        }
    }

    fn execute_slice(
        &mut self,
        delta_sec: f32,
        next_slice: &mut Vec<GlobalFunctionContinuation<TAppContext>>,
    ) {
        loop {
            if self.context.is_none() {
                return;
            }

            if self.faulted.get() {
                log::error!(
                    "AngelScript VM aborting script after stack fault in fn={} (sp={} fp={}); \
                     clearing execution context to keep the game running.",
                    self.current_fn_name(),
                    self.sp,
                    self.fp,
                );
                self.faulted.set(false);
                self.context = None;
                self.call_stack.clear();
                self.yield_func.clear();
                self.rebase_stack("stack fault recovery");
                return;
            }

            let module = self.context.as_ref().unwrap().module.clone();
            let module_ref = module.borrow();
            let function_index = self.context.as_ref().unwrap().function_index;
            let function = module_ref.functions[function_index].clone();
            let mut reg: u32 = 0;

            self.debug_update_context();
            self.wait_for_action();

            let mut wait = false;
            let mut new_funcs = vec![];
            while let Some(mut cont) = self.yield_func.pop() {
                match cont(self, delta_sec) {
                    crate::scripting::angelscript::ContinuationState::Loop => {
                        new_funcs.push(cont);
                        wait = true;
                    }
                    crate::scripting::angelscript::ContinuationState::Concurrent => {
                        new_funcs.push(cont);
                    }
                    crate::scripting::angelscript::ContinuationState::Completed => {}
                }
            }

            self.yield_func = new_funcs;

            if wait {
                return;
            }

            // A continuation may have switched the active function
            // out from under us — `giArenaLoad`'s deferred
            // continuation enters `<scene>_<block>_init` (and
            // `abort_script` clears the context entirely). `function`
            // was cloned *before* the continuations ran, so decoding
            // the next instruction from it would read the previous
            // function's bytes at the new function's `pc`. That
            // silently executes a garbage opcode: at Q03/XN03Y the
            // stray decode produced `Pop { 65535 }`, adding 262140 to
            // `sp` and killing the scene's `_init` script (and, before
            // the stack re-base below, every script after it). Restart
            // the loop so the fresh context is re-read instead.
            let context_switched = match self.context.as_ref() {
                None => true,
                Some(ctx) => {
                    ctx.function_index != function_index || !Rc::ptr_eq(&ctx.module, &module)
                }
            };
            if context_switched {
                continue;
            }

            let inst = self.read_inst(&function);
            macro_rules! command {
                ($cmd_name: ident $(, $param_name: ident : $param_type: ident)*) => {{
                    $(let $param_name = data_read::$param_type(&function.inst, &mut self.context.as_mut().unwrap().pc);)*
                    self.$cmd_name($($param_name ,)*);
                }};

                ($cmd_name: ident : $g_type: ident $(, $param_name: ident : $param_type: ident)*) => {{
                    $(let $param_name = data_read::$param_type(&function.inst, &mut self.context.as_mut().unwrap().pc);)*
                    self.$cmd_name::<$g_type>($($param_name)*);
                }};
            }

            match inst {
                0 => command!(pop, size: u16),
                1 => command!(push, size: u16),
                2 => command!(set4, size: u32),
                3 => self.rd4(),
                4 => command!(rdsf4, index: u16),
                5 => self.wrt4(),
                6 => self.mov4(),
                7 => command!(psf, index: u16),
                8 => command!(movsf4, index: u16),
                9 => self.swap::<u32>(),
                10 => self.store4(&mut reg),
                11 => self.recall4(reg),
                12 => command!(call, function: u32),
                13 => {
                    command!(ret, param_size: u16);
                    return;
                }
                14 => command!(jmp, offset: i32),
                15 => command!(jz, offset: i32),
                16 => command!(jnz, offset: i32),
                17 => self.tz(),
                18 => self.tnz(),
                19 => self.ts_ltz(),
                20 => self.tns_gez(),
                21 => self.tp_gtz(),
                22 => self.tnp_lez(),
                23 => self.add::<i32>(),
                24 => self.sub::<i32>(),
                25 => self.mul::<i32>(),
                26 => self.div::<i32>(0),
                27 => self.xmod::<i32>(0),
                28 => self.neg::<i32>(),
                29 => self.cmp::<i32>(),
                30 => self.inc::<i32>(1),
                31 => self.dec::<i32>(1),
                32 => self.i2f(),
                33 => self.add::<f32>(),
                34 => self.sub::<f32>(),
                35 => self.mul::<f32>(),
                36 => self.div::<f32>(0.),
                37 => self.xmod::<f32>(0.),
                38 => self.neg::<f32>(),
                39 => self.cmp::<f32>(),
                40 => self.inc::<f32>(1.),
                41 => self.dec::<f32>(1.),
                42 => self.f2i(),
                43 => self.bnot(),
                44 => self.band(),
                45 => self.bor(),
                46 => self.bxor(),
                47 => self.bsll(),
                48 => self.bsrl(),
                49 => self.bsra(),
                50 => self.ui2f(),
                51 => self.f2ui(),
                52 => self.cmp::<u32>(),
                53 => self.sb(),
                54 => self.sw(),
                55 => self.ub(),
                56 => self.uw(),
                57 => self.wrt1(),
                58 => self.wrt2(),
                59 => self.inc::<i16>(1),
                60 => self.inc::<i8>(1),
                61 => self.dec::<i16>(1),
                62 => self.dec::<i8>(1),
                63 => self.push_zero(),
                64 => command!(copy, count: u16),
                65 => command!(pga, index: i32),
                66 => command!(set8, data: u64),
                67 => self.wrt8(),
                68 => self.rd8(),
                69 => self.neg::<f64>(),
                70 => self.inc::<f64>(1.),
                71 => self.dec::<f64>(1.),
                72 => self.add::<f64>(),
                73 => self.sub::<f64>(),
                74 => self.mul::<f64>(),
                75 => self.div::<f64>(0.),
                76 => self.xmod::<f64>(0.),
                77 => self.swap::<f64>(),
                78 => self.cmp::<f64>(),
                79 => self.d2i(),
                80 => self.d2ui(),
                81 => self.d2f(),
                82 => self.x2d::<i32>(),
                83 => self.x2d::<u32>(),
                84 => self.x2d::<f32>(),
                85 => self.jmpp(),
                86 => self.sret4(),
                87 => self.sret8(),
                88 => self.rret4(),
                89 => self.rret8(),
                90 => command!(str, index: u16),
                91 => command!(js_jgez, offset: i32),
                92 => command!(jns_jlz, offset: i32),
                93 => command!(jp_jlez, offset: i32),
                94 => command!(jnp_jgz, offset: i32),
                95 => command!(cmpi: i32, rhs: i32),
                96 => command!(cmpi: u32, rhs: u32),
                97 => {
                    let was_immediate = self.imm;
                    let function_index =
                        data_read::i32(&function.inst, &mut self.context.as_mut().unwrap().pc);
                    if let Some(waiter) = self.callsys(function_index) {
                        next_slice.push(waiter);
                    }
                    // Entering immediate mode does not extend an already ordinary tick.
                    if !was_immediate || !self.imm || !self.yield_func.is_empty() {
                        return;
                    }
                }
                98 => command!(callbnd, function_index: u32),
                99 => command!(rdga4, index: i32),
                100 => command!(movga4, index: i32),
                101 => command!(addi: i32, rhs: i32),
                102 => command!(subi: i32, rhs: i32),
                103 => command!(cmpi: f32, rhs: f32),
                104 => command!(addi: f32, rhs: f32),
                105 => command!(subi: f32, rhs: f32),
                106 => command!(muli: i32, rhs: i32),
                107 => command!(muli: f32, rhs: f32),
                108 => {
                    if !self.imm {
                        if self.trace_enabled() {
                            let fn_name = self.current_fn_name();
                            let pc = self.context.as_ref().map(|c| c.pc).unwrap_or(0);
                            self.trace(TraceEventKind::Suspend { fn_name, pc });
                        }
                        return;
                    }
                }
                109 => command!(alloc, this: i32, index: i32),
                110 => command!(free, obj_type: u32),
                111 => unimplemented!("byte code 111 - loadobj"),
                112 => command!(storeobj, param_index: i16),
                113 => unimplemented!("byte code 113 - getobj"),
                114 => unimplemented!("byte code 114 - refcpy"),
                115 => self.checkref(),
                116 => self.rd1(),
                117 => self.rd2(),
                118 => command!(getobjref, offset: i16),
                119 => unimplemented!("byte code 119 - getref"),
                120 => unimplemented!("byte code 120 - swap48"),
                121 => unimplemented!("byte code 121 - swap84"),
                122 => unimplemented!("byte code 122 - objtype"),
                i => unimplemented!("byte code {}", i),
            }
        }
    }

    fn as_trace_enabled() -> bool {
        static FLAG: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *FLAG.get_or_init(|| {
            std::env::var("YAOBOW_AS_TRACE")
                .map(|v| !v.is_empty() && v != "0")
                .unwrap_or(false)
        })
    }

    fn current_fn_name(&self) -> String {
        match self.context.as_ref() {
            Some(ctx) => {
                let module = ctx.module.borrow();
                module
                    .functions
                    .get(ctx.function_index)
                    .map(|f| f.name.clone())
                    .unwrap_or_else(|| format!("#<{}>", ctx.function_index))
            }
            None => "<none>".to_string(),
        }
    }

    #[cold]
    fn dump_stack_context(&self, op: &str, pos: usize, size: usize) {
        log::error!(
            "AngelScript VM stack out-of-bounds during {op}: pos={pos} size={size} \
             stack_len={} sp={} fp={} fn={} pc={} call_depth={}",
            self.stack.len(),
            self.sp,
            self.fp,
            self.current_fn_name(),
            self.context.as_ref().map(|c| c.pc).unwrap_or(0),
            self.call_stack.len(),
        );
    }

    fn read_inst(&mut self, function: &ScriptFunction) -> u8 {
        let inst = function.inst[self.context.as_ref().unwrap().pc];
        self.context.as_mut().unwrap().pc += 4;
        inst
    }

    fn pop(&mut self, size: u16) {
        self.sp += size as usize * 4;
    }

    fn push(&mut self, size: u16) {
        self.sp -= size as usize * 4;
    }

    fn set4(&mut self, data: u32) {
        self.sp -= 4;
        unsafe {
            self.write_stack(self.sp, data);
        }
    }

    fn rd4(&mut self) {
        unsafe {
            let pos: u32 = self.read_stack(self.sp);
            let data: u32 = self.read_stack(pos as usize);
            self.write_stack(self.sp, data);
        }
    }

    /// `Rd1` / `Rd2` — variable-width reads matching `Rd4`'s pattern.
    /// Reads a 1/2-byte value from the address held in stack[sp]
    /// and overwrites that stack slot with the zero-extended u32.
    /// PAL4 emits `Rd1` after `giGetVisibleObject` and similar
    /// sysfns that return a single-byte bool / count; without an
    /// implementation the VM panics with "byte code 116 - rd1"
    /// the moment any script tries to inspect such a return value
    /// (first observed when the planner reached M07/1).
    fn rd1(&mut self) {
        unsafe {
            let pos: u32 = self.read_stack(self.sp);
            let data: u8 = self.read_stack(pos as usize);
            self.write_stack::<u32>(self.sp, data as u32);
        }
    }

    fn rd2(&mut self) {
        unsafe {
            let pos: u32 = self.read_stack(self.sp);
            let data: u16 = self.read_stack(pos as usize);
            self.write_stack::<u32>(self.sp, data as u32);
        }
    }

    /// Opcode 4 — push the 4-byte local variable at frame slot `index`
    /// onto the operand stack (upstream AngelScript's `asBC_PshV4`).
    ///
    /// This *pushes*: `sp` has to move down before the write. It used
    /// to write at `sp` without decrementing, which meant the value
    /// never became a real stack entry while the consumer of that
    /// value (`Cmpii` + `Jz`/`Jnz`/`Js`/…, or `CallSys` arg popping)
    /// still advanced `sp` past it. Every `rdsf4; cmpi; jcc` therefore
    /// leaked +4 bytes, walking the operand stack *up* into the local
    /// slots until pushes started overwriting locals — e.g. `Q04`'s
    /// innkeeper (`func5005`) had its `money` local clobbered with the
    /// dialog-selection result and always answered "您身上的钱不够",
    /// making the inn rest (and therefore the day→night flip) unreachable.
    ///
    /// The slot address is relative to `fp`, matching `psf` / `movsf4`.
    fn rdsf4(&mut self, index: u16) {
        unsafe {
            let data: u32 =
                self.read_stack((self.fp as isize - index as i16 as isize * 4) as usize);
            self.sp -= 4;
            self.write_stack(self.sp, data);
        }
    }

    fn wrt4(&mut self) {
        unsafe {
            let pos: u32 = self.read_stack(self.sp);
            self.sp += 4;
            let data: u32 = self.read_stack(self.sp);
            self.write_stack(pos as usize, data);
        }
    }

    fn mov4(&mut self) {
        self.wrt4();
        self.sp += 4;
    }

    fn psf(&mut self, index: u16) {
        unsafe {
            let pos = (self.fp as isize - index as i16 as isize * 4) as usize;
            self.sp -= 4;
            self.write_stack(self.sp, pos as u32);
        }
    }

    fn movsf4(&mut self, index: u16) {
        unsafe {
            let pos = (self.fp as isize - index as i16 as isize * 4) as usize;
            let data: u32 = self.read_stack(self.sp);
            self.write_stack(pos, data);
            self.sp += 4;
        }
    }

    fn swap<T: Copy>(&mut self) {
        unsafe {
            let size = std::mem::size_of::<T>();
            let data: T = self.read_stack(self.sp);
            let data2: T = self.read_stack(self.sp + size);
            self.write_stack(self.sp, data2);
            self.write_stack(self.sp + size, data);
        }
    }

    fn store4(&mut self, reg: &mut u32) {
        unsafe {
            let data = self.read_stack(self.sp);
            *reg = data;
        }
    }

    fn recall4(&mut self, reg: u32) {
        unsafe {
            self.sp -= 4;
            self.write_stack(self.sp, reg);
        }
    }

    fn call(&mut self, function: u32) {
        if Self::as_trace_enabled() {
            log::info!(
                "[as] call fn#{} from {} sp={} fp={} depth={}",
                function,
                self.current_fn_name(),
                self.sp,
                self.fp,
                self.call_stack.len(),
            );
        }
        let module = self.context.as_ref().unwrap().module.clone();
        self.set_function(module, function as usize);
        if self.trace_enabled() {
            let name = self.current_fn_name();
            self.trace(TraceEventKind::FnEnter {
                name,
                function_index: function as usize,
                depth: self.call_stack.len(),
            });
        }
    }

    fn callbnd(&mut self, function: u32) {
        println!("Unimplemented: call: {}", function);
    }

    fn rdga4(&mut self, offset: i32) {
        // See `pga` for the index encoding. Tolerant fallback so that
        // unrecognised module globals evaluate to 0 instead of
        // crashing the engine.
        let (data, scope, slot) = if offset < 0 {
            let index = -offset - 1;
            let context = self.g.clone();
            let value = context
                .borrow()
                .vars
                .get(index as usize)
                .copied()
                .unwrap_or(0);
            (value, GlobalScope::Shared, index as u32)
        } else {
            let context = self.context.as_ref().unwrap();
            let module = context.module.borrow();
            let value = module.globals.get(offset as usize).copied().unwrap_or(0);
            (value, GlobalScope::Module, offset as u32)
        };
        if self.trace_enabled() {
            let fn_name = self.current_fn_name();
            let pc = self.context.as_ref().map(|c| c.pc).unwrap_or(0);
            self.trace(TraceEventKind::GlobalRead {
                fn_name,
                pc,
                scope,
                slot,
                value: data,
            });
        }
        self.set4(data);
    }

    fn callsys(&mut self, function: i32) -> Option<GlobalFunctionContinuation<TAppContext>> {
        let index = -function - 1;
        let trace_log = Self::as_trace_enabled();
        let trace_sink = self.trace_enabled();
        let pc = self.context.as_ref().map(|c| c.pc).unwrap_or(0);
        let (name, sp_before) = if trace_log || trace_sink {
            let name = self
                .g
                .borrow()
                .functions()
                .get(index as usize)
                .map(|f| f.name.clone())
                .unwrap_or_else(|| format!("#<{}>", index));
            (name, self.sp)
        } else {
            (String::new(), 0)
        };
        let caller_fn = if trace_sink {
            self.current_fn_name()
        } else {
            String::new()
        };
        let context = self.g.clone();
        let context = context.borrow();
        let waiter = match context.call_function(self, index as usize) {
            super::GlobalFunctionState::Yield(cont) => {
                self.yield_func.push(cont);
                None
            }
            super::GlobalFunctionState::WaitNextSlice(cont) => Some(cont),
            super::GlobalFunctionState::Completed => None,
        };
        drop(context);
        if trace_log {
            log::info!(
                "[as] callsys {} idx={} sp {}->{} delta={} fp={} robj={}",
                name,
                index,
                sp_before,
                self.sp,
                self.sp as i64 - sp_before as i64,
                self.fp,
                self.robj,
            );
        }
        if trace_sink {
            let sp_after = self.sp;
            let r1_after = self.r1;
            self.trace(TraceEventKind::CallSys {
                fn_name: caller_fn,
                pc,
                sysfn_index: index as usize,
                sysfn_name: name,
                sp_before,
                sp_after,
                r1_after,
            });
        }
        waiter
    }

    /// `ALLOC` — constructs a heap object and stores its handle in the
    /// variable whose address is on top of the operand stack (the
    /// stack pointer is left alone; AngelScript keeps that pointer for
    /// the constructor call that may follow).
    ///
    /// The only object type PAL4's bytecode allocates is `string`, so
    /// this creates an empty string. Without it, a script-local
    /// `string` never gets an object and every later `string.operator=`
    /// silently writes into whatever heap slot the uninitialised
    /// variable happened to name — which is how `M06`'s periodic
    /// `func9001` ended up querying garbage object names instead of
    /// `"item<N>"`.
    fn alloc(&mut self, _this: i32, _function: i32) {
        let Some(dest) = self.stack_word_at(self.sp as u32) else {
            log::debug!(
                "[as] alloc: operand stack empty in {}",
                self.current_fn_name()
            );
            return;
        };
        self.sp += 4;

        let index = self.push_object(String::new());
        if !self.set_stack_word_at(dest, index as u32) {
            log::debug!(
                "[as] alloc: destination {:#x} out of range in {}",
                dest,
                self.current_fn_name()
            );
        }
    }

    fn storeobj(&mut self, param_index: i16) {
        unsafe {
            self.write_stack(
                (self.fp as isize - param_index as isize * 4) as usize,
                self.robj as u32,
            );
        }
    }

    /// `FREE` — releases the heap object referenced by the top stack
    /// slot. The slot holds the *address* of the variable that holds
    /// the heap index.
    ///
    /// Defensive on both indirections: PAL4's bytecode plus our
    /// partially-implemented sysfn table occasionally leave a slot
    /// holding something that isn't a live object reference, and an
    /// out-of-bounds index here used to abort the whole process.
    fn free(&mut self, _obj_type: u32) {
        let obj_ref: u32 = unsafe { self.read_stack(self.sp) };
        self.sp += 4;

        let Some(obj_index) = self.stack_word_at(obj_ref) else {
            log::debug!(
                "[as] free: stale object reference {:#x} in {} (sp={:#x})",
                obj_ref,
                self.current_fn_name(),
                self.sp
            );
            return;
        };

        match self.heap.get_mut(obj_index as usize) {
            Some(slot) => *slot = None,
            None => log::debug!(
                "[as] free: object index {} out of range (heap len {}) in {}",
                obj_index,
                self.heap.len(),
                self.current_fn_name()
            ),
        }
    }

    fn checkref(&mut self) {}

    fn getobjref(&mut self, offset: i16) {
        unsafe {
            let addr = (self.sp as isize + offset as isize * 4) as usize;
            let index: u32 = self.read_stack(addr);
            let objref: u32 =
                self.read_stack((self.fp as isize - index as i32 as isize * 4) as usize);
            self.write_stack(addr, objref);
        }
    }

    fn ret(&mut self, param_size: u16) {
        if Self::as_trace_enabled() {
            log::info!(
                "[as] ret from {} param_size={} sp={} fp={} depth={}",
                self.current_fn_name(),
                param_size,
                self.sp,
                self.fp,
                self.call_stack.len(),
            );
        }
        if self.trace_enabled() {
            let name = self.current_fn_name();
            // `call_stack` holds parent frames only; the active
            // frame about to be popped lives in `self.context`.
            // Reporting `call_stack.len()` therefore gives the
            // depth of the frame that's leaving.
            let depth = self.call_stack.len();
            self.trace(TraceEventKind::FnExit { name, depth });
        }
        if let Some(frame) = self.call_stack.pop() {
            // RET's operand is argument words, not bytes. Locals belong
            // to the callee; its caller's frame and arguments are separate.
            self.sp = self.fp + param_size as usize * 4;
            self.fp = frame.fp;
            self.context = Some(frame.context);
        } else {
            self.context = None;
        }
    }

    fn jz(&mut self, offset: i32) {
        unsafe {
            let data: i32 = self.read_stack(self.sp);
            self.sp += 4;
            let taken = data == 0;
            if self.trace_enabled() {
                let fn_name = self.current_fn_name();
                let pc = self.context.as_ref().map(|c| c.pc).unwrap_or(0);
                self.trace(TraceEventKind::Branch {
                    fn_name,
                    pc,
                    kind: BranchKind::Jz,
                    operand: data,
                    offset,
                    taken,
                });
            }
            if taken {
                self.jmp(offset);
            }
        }
    }

    fn jnz(&mut self, offset: i32) {
        unsafe {
            let data: i32 = self.read_stack(self.sp);
            self.sp += 4;
            let taken = data != 0;
            if self.trace_enabled() {
                let fn_name = self.current_fn_name();
                let pc = self.context.as_ref().map(|c| c.pc).unwrap_or(0);
                self.trace(TraceEventKind::Branch {
                    fn_name,
                    pc,
                    kind: BranchKind::Jnz,
                    operand: data,
                    offset,
                    taken,
                });
            }
            if taken {
                self.jmp(offset);
            }
        }
    }

    fn jmp(&mut self, offset: i32) {
        if offset < 0 && Self::as_trace_enabled() {
            let target = self
                .context
                .as_ref()
                .unwrap()
                .pc
                .wrapping_add(offset as usize);
            log::info!(
                "[as] backjmp fn={} target_pc={} sp={} fp={}",
                self.current_fn_name(),
                target,
                self.sp,
                self.fp,
            );
        }
        // `offset` is a signed byte-offset relative to the
        // post-fetch pc. Use `wrapping_add` after casting through
        // `usize` so backward jumps (negative offsets) don't
        // overflow the unsigned pc — sufficient because pc is
        // bounded by the instruction-buffer length and the AS
        // assembler emits in-bounds offsets.
        let ctx = self.context.as_mut().unwrap();
        ctx.pc = ctx.pc.wrapping_add(offset as usize);
    }

    fn tz(&mut self) {
        self.unary_op::<i32, _, _>(|a| (a == 0) as i32);
    }

    fn tnz(&mut self) {
        self.unary_op::<i32, _, _>(|a| (a != 0) as i32);
    }

    fn ts_ltz(&mut self) {
        self.unary_op::<i32, _, _>(|a| (a < 0) as i32);
    }

    fn tns_gez(&mut self) {
        self.unary_op::<i32, _, _>(|a| (a >= 0) as i32);
    }

    fn tp_gtz(&mut self) {
        self.unary_op::<i32, _, _>(|a| (a > 0) as i32);
    }

    fn tnp_lez(&mut self) {
        self.unary_op::<i32, _, _>(|a| (a <= 0) as i32);
    }

    fn add<T: Copy + std::ops::Add>(&mut self) {
        self.binary_op::<T, _, _>(|a, b| b + a)
    }

    fn sub<T: Copy + std::ops::Sub>(&mut self) {
        self.binary_op::<T, _, _>(|a, b| b - a)
    }

    fn mul<T: Copy + std::ops::Mul>(&mut self) {
        self.binary_op::<T, _, _>(|a, b| b * a)
    }

    fn div<T: Copy + std::ops::Div + PartialEq>(&mut self, zero: T) {
        unsafe {
            let data1: T = self.read_stack(self.sp);
            if data1 == zero {
                panic!("divided by zero");
            }

            self.sp += 4;
            let data2: T = self.read_stack(self.sp);
            self.write_stack(self.sp, data2 / data1);
        }
    }

    fn xmod<T: Copy + std::ops::Rem + PartialEq>(&mut self, zero: T) {
        unsafe {
            let data1: T = self.read_stack(self.sp);
            if data1 == zero {
                panic!("divided by zero");
            }

            self.sp += 4;
            let data2: T = self.read_stack(self.sp);
            self.write_stack(self.sp, data2 % data1);
        }
    }

    fn neg<T: Copy + std::ops::Neg>(&mut self) {
        self.unary_op::<T, _, _>(|a| -a);
    }

    fn cmp<T: Copy + PartialOrd>(&mut self) {
        self.binary_op::<T, _, _>(|a, b| {
            if b.gt(&a) {
                1
            } else if a.gt(&b) {
                -1
            } else {
                0
            }
        })
    }

    fn inc<T: Copy + std::ops::Add>(&mut self, one: T) {
        unsafe {
            let pos: u32 = self.read_stack(self.sp);
            let data: T = self.read_stack(pos as usize);
            self.write_stack(pos as usize, data + one);
        }
    }

    fn dec<T: Copy + std::ops::Sub>(&mut self, one: T) {
        unsafe {
            let pos: u32 = self.read_stack(self.sp);
            let data: T = self.read_stack(pos as usize);
            self.write_stack(pos as usize, data - one);
        }
    }

    fn i2f(&mut self) {
        self.unary_op::<i32, _, _>(|a| a as f32);
    }

    fn f2i(&mut self) {
        self.unary_op::<f32, _, _>(|a| a as i32);
    }

    fn bnot(&mut self) {
        self.unary_op::<u32, _, _>(|a| !a);
    }

    fn band(&mut self) {
        self.binary_op::<u32, _, _>(|a, b| b & a)
    }

    fn bor(&mut self) {
        self.binary_op::<u32, _, _>(|a, b| b | a)
    }

    fn bxor(&mut self) {
        self.binary_op::<u32, _, _>(|a, b| b ^ a)
    }

    fn bsll(&mut self) {
        self.binary_op::<u32, _, _>(|a, b| b << (a & 0xff))
    }

    fn bsrl(&mut self) {
        self.binary_op::<u32, _, _>(|a, b| b >> (a & 0xff))
    }

    fn bsra(&mut self) {
        self.binary_op::<i32, _, _>(|a, b| b >> (a & 0xff))
    }

    fn ui2f(&mut self) {
        self.unary_op::<u32, _, _>(|a| a as f32);
    }

    fn f2ui(&mut self) {
        self.unary_op::<f32, _, _>(|a| a as u32);
    }

    fn sb(&mut self) {
        self.unary_op::<i32, _, _>(|a| (a as i8) as i32);
    }

    fn sw(&mut self) {
        self.unary_op::<i32, _, _>(|a| (a as i16) as i32);
    }

    fn ub(&mut self) {
        self.unary_op::<u32, _, _>(|a| (a as u8) as u32);
    }

    fn uw(&mut self) {
        self.unary_op::<u32, _, _>(|a| (a as u16) as u32);
    }

    /// `Wrt1` / `Wrt2` — the 1/2-byte counterparts of `Wrt4`: the top
    /// stack slot holds the destination *address*, the slot below holds
    /// the value. The address is popped, the value stays (a following
    /// `Pop` discards it), exactly like `Wrt4`.
    ///
    /// These used to be implemented as pure value-stack arithmetic,
    /// which never touched the destination variable at all. PAL4 stores
    /// every `bool` that way — e.g. `bool b = giGetVisibleObject(...)`
    /// compiles to `psf b; Wrt1; Pop` — so the subsequent `Rd1` read
    /// back whatever stale garbage the slot happened to hold and the
    /// M06 hole-cover guards branched at random.
    fn wrt1(&mut self) {
        unsafe {
            let pos: u32 = self.read_stack(self.sp);
            self.sp += 4;
            let data: u32 = self.read_stack(self.sp);
            self.write_stack(pos as usize, data as u8);
        }
    }

    fn wrt2(&mut self) {
        unsafe {
            let pos: u32 = self.read_stack(self.sp);
            self.sp += 4;
            let data: u32 = self.read_stack(self.sp);
            self.write_stack(pos as usize, data as u16);
        }
    }

    fn push_zero(&mut self) {
        self.sp -= 4;
        unsafe {
            self.write_stack(self.sp, 0u32);
        }
    }

    fn copy(&mut self, count: u16) {
        unsafe {
            let dst: u32 = self.read_stack(self.sp);
            self.sp += 4;
            let src: u32 = self.read_stack(self.sp);

            for i in 0..count {
                let data: u32 = self.read_stack(src as usize + i as usize);
                self.write_stack(dst as usize + i as usize, data);
            }
        }
    }

    fn set8(&mut self, data: u64) {
        unsafe {
            self.sp -= 8;
            self.write_stack(self.sp, data);
        }
    }

    /// `Rd8` — dereferences the address on top of the stack and
    /// replaces it with the 8-byte value read from there.
    fn rd8(&mut self) {
        unsafe {
            let pos: u32 = self.read_stack(self.sp);
            self.sp -= 4;
            let data: u64 = self.read_stack(pos as usize);
            self.write_stack(self.sp, data);
        }
    }

    /// `Wrt8` — writes the 8-byte value below the top of the stack to
    /// the address on top of it (`Wrt4`'s 8-byte counterpart).
    fn wrt8(&mut self) {
        unsafe {
            let pos: u32 = self.read_stack(self.sp);
            self.sp += 4;
            let data: u64 = self.read_stack(self.sp);
            self.write_stack(pos as usize, data);
        }
    }

    fn d2i(&mut self) {
        unsafe {
            let data: f64 = self.read_stack(self.sp);
            self.sp += 4;
            self.write_stack(self.sp, data as i32);
        }
    }

    fn d2ui(&mut self) {
        unsafe {
            let data: f64 = self.read_stack(self.sp);
            self.sp += 4;
            self.write_stack(self.sp, data as u32);
        }
    }

    fn d2f(&mut self) {
        unsafe {
            let data: f64 = self.read_stack(self.sp);
            self.sp += 4;
            self.write_stack(self.sp, data as f32);
        }
    }

    fn x2d<T: Copy + std::convert::Into<f64>>(&mut self) {
        unsafe {
            let data: i32 = self.read_stack(self.sp);
            self.sp += 8;
            self.sp -= std::mem::size_of::<T>();
            self.write_stack(self.sp, data as f64);
        }
    }

    fn jmpp(&mut self) {
        unsafe {
            let data: i32 = self.read_stack(self.sp);
            self.sp += 4;
            self.context.as_mut().unwrap().pc += (8 * data) as usize;
        }
    }

    fn sret4(&mut self) {
        unsafe {
            let data: u32 = self.read_stack(self.sp);
            self.sp += 4;
            self.r1 = data;
        }
    }

    fn sret8(&mut self) {
        unsafe {
            self.r1 = self.read_stack(self.sp);
            self.sp += 4;
            self.r2 = self.read_stack(self.sp);
            self.sp += 4;
        }
    }

    fn rret4(&mut self) {
        unsafe {
            self.sp -= 4;
            self.write_stack(self.sp, self.r1);
        }
    }

    fn rret8(&mut self) {
        unsafe {
            self.sp -= 4;
            self.write_stack(self.sp, self.r2);
            self.sp -= 4;
            self.write_stack(self.sp, self.r1);
        }
    }

    fn js_jgez(&mut self, offset: i32) {
        // Opcode 91 is `Js` (AngelScript "jump if signed"): fire the
        // branch when the comparison result on top of stack is `< 0`.
        // The pair-name `js_jgez` is preserved for backwards-compat
        // with the externalised trace `BranchKind` (`docs/agent_interface.md`)
        // — the predicate matches upstream AngelScript's `asBC_JS`
        // (`l_bc` advances on `value < 0`).
        self.j_traced(offset, BranchKind::JsJgez, |data| data < 0);
    }

    fn jns_jlz(&mut self, offset: i32) {
        // Opcode 92 is `Jns` (AngelScript "jump if not signed"):
        // fire the branch when the comparison result is `>= 0`. Pair
        // name retained for trace compatibility — see `js_jgez`.
        self.j_traced(offset, BranchKind::JnsJlz, |data| data >= 0);
    }

    fn jp_jlez(&mut self, offset: i32) {
        // Opcode 93 is `Jp` (AngelScript "jump if positive"): fire
        // the branch when the comparison result is `> 0`. Pair name
        // retained for trace compatibility.
        self.j_traced(offset, BranchKind::JpJlez, |data| data > 0);
    }

    fn jnp_jgz(&mut self, offset: i32) {
        // Opcode 94 is `Jnp` (AngelScript "jump if not positive"):
        // fire the branch when the comparison result is `<= 0`. Pair
        // name retained for trace compatibility.
        self.j_traced(offset, BranchKind::JnpJgz, |data| data <= 0);
    }

    fn cmpi<T: Copy + PartialOrd>(&mut self, rhs: T) {
        // PAL4's `Cmpii` / `Cmpi` (opcodes 95/96/103) pops `lhs` from
        // the operand stack and writes back `sign(lhs - rhs)`. The
        // result is then consumed by a following `Js`/`Jns`/`Jp`/`Jnp`
        // (or `Jz`/`Jnz`), so the arithmetic semantics here must
        // match upstream AngelScript's `asBC_CMPIi` (`as_context.cpp`)
        // and our own `js_jgez/jns_jlz/jp_jlez/jnp_jgz` predicates:
        //
        //   * `lhs <  rhs` → `-1`
        //   * `lhs == rhs` →  `0`
        //   * `lhs >  rhs` → `+1`
        //
        // This used to be sign-inverted (`rhs > data → +1`). At the
        // time the conditional-jump helpers were *also* inverted, so
        // the two errors cancelled out for `Cmpii + Jcc` chains. When
        // commit a5e694f restored the jumps to the upstream predicates
        // (locked by `signed_jumps_match_upstream_angelscript_semantics`),
        // `Cmpii` was left upside-down and gates like
        // `q01/func1001`'s "shared[0] < 11400" plot guard started
        // taking the wrong leg — sending the party from Q01/Q01 to
        // Q01/N02 immediately after the first plot instead of back to
        // Q01/N01 on the fresh-save plot path.
        unsafe {
            let data: T = self.read_stack(self.sp);
            self.write_stack(
                self.sp,
                if data.gt(&rhs) {
                    1
                } else if rhs.gt(&data) {
                    -1
                } else {
                    0
                },
            );
        }
    }

    fn addi<T: Copy + std::ops::Add>(&mut self, rhs: T) {
        unsafe {
            let data: T = self.read_stack(self.sp);
            self.write_stack(self.sp, data + rhs);
        }
    }

    fn subi<T: Copy + std::ops::Sub>(&mut self, rhs: T) {
        unsafe {
            let data: T = self.read_stack(self.sp);
            self.write_stack(self.sp, data - rhs);
        }
    }

    fn muli<T: Copy + std::ops::Mul>(&mut self, rhs: T) {
        unsafe {
            let data: T = self.read_stack(self.sp);
            self.write_stack(self.sp, data * rhs);
        }
    }

    fn pga(&mut self, index: i32) {
        // PAL4's bytecode encodes shared engine globals as **negative**
        // indices (`-(slot + 1)` so that slot 0 ↔ -1, slot 1 ↔ -2, …)
        // and module-local globals as **positive** indices. `index ==
        // 0` is ambiguous in this scheme: if treated as the negative
        // branch it underflows to `-1 as u32 == u32::MAX` and the
        // shared-global Vec (capacity 48) panics with an OOB. We
        // observed this at M07/8 where some scripted `Pga(0)` reached
        // get_global with u32::MAX. Treat `index == 0` as "module
        // slot 0" (the most common interpretation; if the module
        // didn't ship any globals we just read 0 / write into a
        // freshly-grown slot — the failure mode for an unrecognised
        // global is "evaluate to 0", not "crash the engine").
        let (data, scope, slot) = if index > 0 {
            let context = self.context.as_ref().unwrap();
            let module = context.module.borrow();
            let idx = index as usize;
            let value = module.globals.get(idx).copied().unwrap_or(0);
            (value, GlobalScope::Module, index as u32)
        } else if index == 0 {
            let context = self.context.as_ref().unwrap();
            let module = context.module.borrow();
            let value = module.globals.first().copied().unwrap_or(0);
            (value, GlobalScope::Module, 0)
        } else {
            let context = self.g.borrow();
            let slot = (-index - 1) as u32;
            let value = context.vars.get(slot as usize).copied().unwrap_or(0);
            (value, GlobalScope::Shared, slot)
        };

        if self.trace_enabled() {
            let fn_name = self.current_fn_name();
            let pc = self.context.as_ref().map(|c| c.pc).unwrap_or(0);
            self.trace(TraceEventKind::GlobalRead {
                fn_name,
                pc,
                scope,
                slot,
                value: data,
            });
        }

        self.sp -= 4;

        unsafe {
            self.write_stack(self.sp, data);
        }
    }

    fn movga4(&mut self, index: i32) {
        let data: u32 = unsafe { self.read_stack(self.sp) };

        // See `pga` for the index encoding. We mirror its tolerance:
        // `index == 0` writes to module slot 0 (growing the Vec if
        // necessary), not to shared slot u32::MAX (which would OOB
        // the 48-slot vars Vec and crash the engine).
        let (scope, slot) = if index > 0 {
            let context = self.context.as_mut().unwrap();
            let mut module = context.module.borrow_mut();
            let idx = index as usize;
            if module.globals.len() <= idx {
                module.globals.resize(idx + 1, 0);
            }
            module.globals[idx] = data;
            (GlobalScope::Module, index as u32)
        } else if index == 0 {
            let context = self.context.as_mut().unwrap();
            let mut module = context.module.borrow_mut();
            if module.globals.is_empty() {
                module.globals.push(0);
            }
            module.globals[0] = data;
            (GlobalScope::Module, 0)
        } else {
            let mut context = self.g.borrow_mut();
            let slot = (-index - 1) as u32;
            context.set_global(slot as usize, data);
            (GlobalScope::Shared, slot)
        };

        if self.trace_enabled() {
            let fn_name = self.current_fn_name();
            let pc = self.context.as_ref().map(|c| c.pc).unwrap_or(0);
            self.trace(TraceEventKind::GlobalWrite {
                fn_name,
                pc,
                scope,
                slot,
                value: data,
            });
        }

        self.sp += 4;
    }

    fn str(&mut self, index: u16) {
        let module = self.context.as_ref().unwrap().module.clone();
        let module_ref = module.borrow();
        let string = &module_ref.strings[index as usize];
        unsafe {
            self.sp -= 4;
            self.write_stack(self.sp, index as u32);
            self.sp -= 4;
            self.write_stack(self.sp, string.len() as u32);
        }
    }

    #[inline]
    fn j_traced<F: Fn(i32) -> bool>(&mut self, offset: i32, kind: BranchKind, f: F) {
        unsafe {
            // PAL4's AngelScript variant places the result of the
            // preceding `Cmpii` / `Cmpi` / `Subi` on the operand
            // stack (upstream AS uses `m_regs.valueRegister`
            // instead). The conditional jump consumes that result,
            // so `sp` has to advance past it the same way `jz` /
            // `jnz` do above (line ~772, ~795). Forgetting the
            // advance leaks 4 bytes per `Js`/`Jns`/`Jp`/`Jnp` and
            // shifts every subsequent push downwards on the operand
            // stack — eventually causing arg-marshalling mismatches
            // in `string@` / `CallSys` and bizarre underflow
            // panics in long-running scripts.
            let data: i32 = self.read_stack(self.sp);
            self.sp += 4;
            let taken = f(data);
            if self.trace_enabled() {
                let fn_name = self.current_fn_name();
                let pc = self.context.as_ref().map(|c| c.pc).unwrap_or(0);
                self.trace(TraceEventKind::Branch {
                    fn_name,
                    pc,
                    kind,
                    operand: data,
                    offset,
                    taken,
                });
            }
            if taken {
                self.context.as_mut().unwrap().pc += offset as usize;
            }
        }
    }

    #[inline]
    fn unary_op<T: Copy, U, F: Fn(T) -> U>(&mut self, f: F) {
        unsafe {
            let data: T = self.read_stack(self.sp);
            self.write_stack(self.sp, f(data));
        }
    }

    #[inline]
    fn binary_op<T: Copy, U, F: Fn(T, T) -> U>(&mut self, f: F) {
        unsafe {
            let data: T = self.read_stack(self.sp);
            self.sp += std::mem::size_of::<T>();
            let data2: T = self.read_stack(self.sp);
            self.sp += std::mem::size_of::<T>();
            self.sp -= std::mem::size_of::<U>();
            self.write_stack(self.sp, f(data, data2));
        }
    }

    #[inline]
    unsafe fn write_stack<T>(&mut self, pos: usize, data: T) {
        unsafe {
            let size = std::mem::size_of::<T>();
            if pos >= self.stack.len() || size > self.stack.len() - pos {
                self.dump_stack_context("write_stack", pos, size);
                self.faulted.set(true);
                return;
            }
            // Use `ptr::write_unaligned` rather than `*ptr = data` because
            // `self.stack` is a `Vec<u8>` and `pos` may land at any
            // alignment. Rust ≥1.87 enforces alignment preconditions on
            // raw-pointer deref, which previously silently worked but now
            // panics with "misaligned pointer dereference" (e.g. an i32
            // store at sp=0x...f). Same fix applies in `read_stack`.
            std::ptr::write_unaligned(self.stack.as_mut_ptr().add(pos) as *mut T, data);
        }
    }

    #[inline]
    unsafe fn read_stack<T: Copy>(&self, pos: usize) -> T {
        unsafe {
            let size = std::mem::size_of::<T>();
            if pos >= self.stack.len() || size > self.stack.len() - pos {
                self.dump_stack_context("read_stack", pos, size);
                self.faulted.set(true);
                return std::mem::zeroed();
            }
            std::ptr::read_unaligned(self.stack.as_ptr().add(pos) as *const T)
        }
    }

    fn debug_update_module(&mut self) {
        #[cfg(enable_debug)]
        {
            let _ = self.debug_client.notify(Notification::ModuleChanged {
                module: self
                    .context
                    .as_ref()
                    .and_then(|f| Some(f.module.borrow().clone())),
                function: self
                    .context
                    .as_ref()
                    .and_then(|f| Some(f.function_index as u32))
                    .unwrap_or(0),
            });

            let _ = self
                .debug_client
                .notify(Notification::GlobalFunctionsChanged(
                    self.g
                        .borrow()
                        .functions
                        .iter()
                        .map(|f| f.name.clone())
                        .collect(),
                ));
        }
    }

    fn debug_update_context(&mut self) {
        #[cfg(enable_debug)]
        {
            let _ = self
                .debug_client
                .notify(Notification::ObjectsChanged(self.heap.clone()));
            let _ = self.debug_client.notify(Notification::RegisterChanged {
                pc: self.context.as_ref().and_then(|f| Some(f.pc)).unwrap_or(0),
                sp: self.sp,
                fp: self.fp,
                r1: self.r1,
                r2: self.r2,
                object_register: self.robj,
            });

            let _ = self
                .debug_client
                .notify(Notification::StackChanged(self.stack.clone()));
        }
    }

    fn wait_for_action(&mut self) {
        #[cfg(enable_debug)]
        {
            let _ = self.debug_client.call(Request::WaitForAction);
        }
    }
}

pub(crate) mod data_read {
    use byteorder::{LittleEndian, ReadBytesExt};

    pub(crate) fn u16(inst: &[u8], pc: &mut usize) -> u16 {
        *pc += 2;
        (&inst[*pc - 2..*pc]).read_u16::<LittleEndian>().unwrap()
    }

    pub(crate) fn i16(inst: &[u8], pc: &mut usize) -> i16 {
        *pc += 2;
        (&inst[*pc - 2..*pc]).read_i16::<LittleEndian>().unwrap()
    }

    pub(crate) fn i32(inst: &[u8], pc: &mut usize) -> i32 {
        *pc += 4;
        (&inst[*pc - 4..*pc]).read_i32::<LittleEndian>().unwrap()
    }

    pub(crate) fn u32(inst: &[u8], pc: &mut usize) -> u32 {
        *pc += 4;
        (&inst[*pc - 4..*pc]).read_u32::<LittleEndian>().unwrap()
    }

    pub(crate) fn f32(inst: &[u8], pc: &mut usize) -> f32 {
        *pc += 4;
        (&inst[*pc - 4..*pc]).read_f32::<LittleEndian>().unwrap()
    }

    pub(crate) fn u64(inst: &[u8], pc: &mut usize) -> u64 {
        *pc += 8;
        (&inst[*pc - 8..*pc]).read_u64::<LittleEndian>().unwrap()
    }
}

#[cfg(test)]
#[path = "vm_tests.rs"]
mod tests;
