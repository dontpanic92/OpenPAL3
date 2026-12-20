//! PAL4-specific [`agent_server`] adapter.
//!
//! Combines the shared, game-agnostic [`AgentBridge`] (queue,
//! synthetic input, frame counters, pause/step cells, trace sink,
//! rendering engine slot) with the PAL4-specific
//! [`AgentTraceAdapter`] that forwards AngelScript-VM
//! [`TraceEvent`]s into the shared `AgentTraceSink` ring buffer.
//!
//! `Pal4AgentBridge` exists purely to bolt the PAL4 trace adapter
//! onto the shared bridge; it transparently delegates every other
//! field via [`Deref`](std::ops::Deref).
//!
//! Construct one via [`Pal4AgentBridge::new`] from the application
//! loader; install it on `Pal4Service` via `set_agent_bridge`.

use std::ops::Deref;
use std::rc::Rc;

use agent_server::AgentTraceSink;
use agent_server::protocol::{
    TraceBranchKind, TraceEventKindPayload, TraceEventPayload, TraceGlobalScope,
};
use radiance::input::SyntheticInputBridge;

use crate::agent_common::bridge::AgentBridge;
use crate::scripting::angelscript::{
    BranchKind, GlobalScope, TraceEvent, TraceEventKind, TraceSink,
};

// Re-export the shared default so existing call-sites importing it
// from this module keep compiling.
pub use crate::agent_common::bridge::DEFAULT_STEP_DT;

/// PAL4-flavoured [`AgentBridge`]: the shared bridge plus the
/// AngelScript [`AgentTraceAdapter`]. Held by the director and
/// `Pal4Service` as `Option<Rc<Pal4AgentBridge>>`.
pub struct Pal4AgentBridge {
    /// Shared, game-agnostic bridge state. Cloned freely; the
    /// listener thread and the dispatcher both reach the queue /
    /// trace sink through this.
    pub inner: Rc<AgentBridge>,
    /// VM-side trace adapter installed on `ScriptVm` whenever
    /// `trace_sink` is actively capturing. Held in an `Rc` because
    /// installation happens at most a handful of times per session
    /// (start/stop), not in the hot path.
    pub trace_adapter: Rc<AgentTraceAdapter>,
}

impl Pal4AgentBridge {
    /// Construct a fresh bridge wrapping `input_bridge`. The caller
    /// is responsible for sharing the same `Rc<RefCell<...>>` with
    /// `Pal4VmContext` so injected input actually reaches script
    /// consumers.
    pub fn new(input_bridge: Rc<std::cell::RefCell<SyntheticInputBridge>>) -> Self {
        let inner = Rc::new(AgentBridge::new(input_bridge));
        let trace_adapter = Rc::new(AgentTraceAdapter::new(inner.trace_sink.clone()));
        Self {
            inner,
            trace_adapter,
        }
    }
}

impl Deref for Pal4AgentBridge {
    type Target = AgentBridge;
    fn deref(&self) -> &AgentBridge {
        &self.inner
    }
}

/// VM-side trace sink that forwards every [`TraceEvent`] into the
/// agent-server's [`AgentTraceSink`] ring buffer.
///
/// Construct one via [`AgentTraceAdapter::new`] and install it on
/// `ScriptVm::set_trace_sink` via a `Rc<dyn TraceSink>` coercion.
/// The conversion is a straight one-to-one mapping; field renames
/// (e.g. `usize` → `u32` for the JSON wire form) happen here so the
/// VM-side enum stays free of agent-server concerns.
pub struct AgentTraceAdapter {
    sink: Rc<AgentTraceSink>,
}

impl AgentTraceAdapter {
    pub fn new(sink: Rc<AgentTraceSink>) -> Self {
        Self { sink }
    }

    pub fn sink(&self) -> &AgentTraceSink {
        &self.sink
    }
}

impl TraceSink for AgentTraceAdapter {
    fn record(&self, event: TraceEvent) {
        // The ring buffer assigns its own monotonic seq; the
        // VM-side seq is ignored on the wire. The payload's `seq`
        // field is overwritten by `AgentTraceSink::push`.
        self.sink.push(TraceEventPayload {
            seq: event.seq,
            kind: convert_kind(event.kind),
        });
    }
}

fn convert_kind(kind: TraceEventKind) -> TraceEventKindPayload {
    match kind {
        TraceEventKind::FnEnter {
            name,
            function_index,
            depth,
        } => TraceEventKindPayload::FnEnter {
            name,
            function_index: function_index as u32,
            depth: depth as u32,
        },
        TraceEventKind::FnExit { name, depth } => TraceEventKindPayload::FnExit {
            name,
            depth: depth as u32,
        },
        TraceEventKind::Branch {
            fn_name,
            pc,
            kind,
            operand,
            offset,
            taken,
        } => TraceEventKindPayload::Branch {
            fn_name,
            pc: pc as u32,
            branch: convert_branch(kind),
            operand,
            offset,
            taken,
        },
        TraceEventKind::CallSys {
            fn_name,
            pc,
            sysfn_index,
            sysfn_name,
            sp_before,
            sp_after,
            r1_after,
        } => TraceEventKindPayload::CallSys {
            fn_name,
            pc: pc as u32,
            sysfn_index: sysfn_index as u32,
            sysfn_name,
            sp_before: sp_before as u32,
            sp_after: sp_after as u32,
            r1_after,
        },
        TraceEventKind::GlobalRead {
            fn_name,
            pc,
            scope,
            slot,
            value,
        } => TraceEventKindPayload::GlobalRead {
            fn_name,
            pc: pc as u32,
            scope: convert_scope(scope),
            slot,
            value,
        },
        TraceEventKind::GlobalWrite {
            fn_name,
            pc,
            scope,
            slot,
            value,
        } => TraceEventKindPayload::GlobalWrite {
            fn_name,
            pc: pc as u32,
            scope: convert_scope(scope),
            slot,
            value,
        },
        TraceEventKind::Suspend { fn_name, pc } => TraceEventKindPayload::Suspend {
            fn_name,
            pc: pc as u32,
        },
    }
}

fn convert_branch(kind: BranchKind) -> TraceBranchKind {
    match kind {
        BranchKind::Jz => TraceBranchKind::Jz,
        BranchKind::Jnz => TraceBranchKind::Jnz,
        BranchKind::JsJgez => TraceBranchKind::JsJgez,
        BranchKind::JnsJlz => TraceBranchKind::JnsJlz,
        BranchKind::JpJlez => TraceBranchKind::JpJlez,
        BranchKind::JnpJgz => TraceBranchKind::JnpJgz,
    }
}

fn convert_scope(scope: GlobalScope) -> TraceGlobalScope {
    match scope {
        GlobalScope::Shared => TraceGlobalScope::Shared,
        GlobalScope::Module => TraceGlobalScope::Module,
    }
}

use agent_server::protocol::{
    AgentCommand, AgentError, AgentResponse, DialogSnapshot, FastForwardParams, FireTriggerParams,
    NameParams, NpcEntry, ObjectEntry, PartyMember, SceneObjectsResponse, SceneTriggersResponse,
    ScriptEvalParams, ScriptGlobalsParams, ScriptGlobalsResponse, StateSnapshot, TeleportParams,
    TriggerEntry,
};
use fileformats::pal4::gob::GobObjectType;
use radiance::comdef::IEntityExt;
use radiance::input::Key;
use radiance::math::Vec3;

use super::{
    director::OpenPAL4Director, object_component::Pal4ObjectComponent, scene::object_component,
    vm_context::DialogAvatarSide,
};

/// Number of consecutive idle frames a deferred fire must observe
/// before the dispatcher declares it "settled". Rides out the
/// momentary blip between two scripted continuations (e.g. talk ->
/// camera pan -> NPC walk) so the planner sees a truly quiescent VM.
const IDLE_SETTLE_FRAMES: u32 = 2;

/// One in-flight `fire_trigger { wait_until_idle: true }` request.
/// Held in [`OpenPAL4Director::pending_fires`] until the VM settles
/// or the deadline expires.
pub(super) struct PendingFire {
    pub(super) env: agent_server::AgentEnvelope,
    name: String,
    collect_trace: bool,
    start_seq: u64,
    waited_frames: u32,
    idle_streak: u32,
    max_frames: u32,
}

// === Agent-server integration ============================================
//
// Everything below this line is only exercised when `--agent-port` is
// set at boot. The plain windowed flow ignores the bridge (it stays
// `None`) and runs exactly as before.

#[cfg(feature = "agent")]
impl OpenPAL4Director {
    /// Handle one agent command envelope with full story-mode
    /// capabilities (VM, scene, app_context). The app-lifetime
    /// [`Pal4AgentDispatcher`](crate::openpal4::service::Pal4Service::pump_agent)
    /// drains the queue once per frame (in `on_updating`, before this
    /// director's `update`) and calls this for each envelope when the
    /// active director is a story director. `FireSceneTrigger` with
    /// `wait_until_idle` is special-cased into the cross-frame settle
    /// queue (replied by [`Self::poll_pending_fires`] after the VM
    /// ticks); every other command replies synchronously here.
    pub fn handle_agent_envelope(&self, env: agent_server::AgentEnvelope) {
        if let agent_server::protocol::AgentCommand::FireSceneTrigger(params) = &env.command {
            if params.wait_until_idle {
                self.begin_pending_fire(params.clone(), env);
                return;
            }
        }
        let cmd = env.command.clone();
        let response = self.dispatch_agent_command(cmd);
        env.reply(response);
    }

    /// Poll the deferred-reply queue and ship responses for any
    /// fires that have settled or timed out. Called once per
    /// `update` *after* the VM tick so the latest VM state is
    /// observable here.
    pub(super) fn poll_pending_fires(&self) {
        let bridge = match self.agent.borrow().clone() {
            Some(b) => b,
            None => return,
        };
        let mut keep: Vec<PendingFire> = Vec::new();
        let drained = std::mem::take(&mut *self.pending_fires.borrow_mut());
        let vm = self.vm.borrow();
        let now_seq = bridge.trace_sink.drain(u64::MAX, 0).next_seq;
        let script_idle = vm.is_idle();
        drop(vm);
        for mut pf in drained {
            pf.waited_frames = pf.waited_frames.saturating_add(1);
            // Require `idle_settle_frames` consecutive idle frames
            // before declaring "settled". This rides out the racy
            // window between two scripted continuations (e.g. talk
            // -> camera pan -> NPC walk) so the planner observes a
            // truly quiescent state, not a momentary blip.
            if script_idle {
                pf.idle_streak = pf.idle_streak.saturating_add(1);
            } else {
                pf.idle_streak = 0;
            }
            let timed_out = pf.waited_frames >= pf.max_frames;
            let settled = pf.idle_streak >= IDLE_SETTLE_FRAMES;
            if settled || timed_out {
                let trace_seq_start = if pf.collect_trace {
                    Some(pf.start_seq)
                } else {
                    None
                };
                let trace_seq_end = if pf.collect_trace {
                    Some(now_seq)
                } else {
                    None
                };
                let current_fn = self.vm.borrow().current_function_name();
                let response =
                    AgentResponse::FireTrigger(agent_server::protocol::FireTriggerResponse {
                        name: pf.name,
                        settled,
                        trace_seq_start,
                        trace_seq_end,
                        waited_frames: pf.waited_frames,
                        current_script_fn: current_fn,
                    });
                pf.env.reply(response);
            } else {
                keep.push(pf);
            }
        }
        *self.pending_fires.borrow_mut() = keep;
    }

    /// Kick off the script and stash the envelope for the
    /// deferred-reply poll. Failure modes (no scene, unknown
    /// trigger, currently-running script) short-circuit with an
    /// immediate reply.
    fn begin_pending_fire(
        &self,
        params: agent_server::protocol::FireTriggerParams,
        env: agent_server::AgentEnvelope,
    ) {
        let bridge = match self.agent.borrow().clone() {
            Some(b) => b,
            None => {
                env.reply(AgentResponse::err(AgentError::internal(
                    "agent bridge unset while firing trigger",
                )));
                return;
            }
        };
        // Snapshot the trace cursor *before* dispatch so the planner
        // can drain just this fire's events.
        let start_seq = bridge.trace_sink.drain(u64::MAX, 0).next_seq;
        let immediate = self.handle_fire_scene_trigger(params.clone());
        // If the fire failed synchronously (unknown trigger, etc.)
        // bail with that error rather than queueing a settle.
        match &immediate {
            AgentResponse::Ok => {}
            _ => {
                env.reply(immediate);
                return;
            }
        }
        let timeout = params
            .settle_timeout_ms()
            .unwrap_or(agent_server::protocol::DEFAULT_FIRE_TIMEOUT_MS);
        // Convert ms to frames at the engine's nominal tick rate so
        // the deadline travels in lockstep with `update`. Round up.
        let max_frames = (timeout.saturating_mul(60) + 999) / 1000;
        self.pending_fires.borrow_mut().push(PendingFire {
            env,
            name: params.name,
            collect_trace: params.collect_trace,
            start_seq,
            waited_frames: 0,
            idle_streak: 0,
            max_frames: max_frames as u32,
        });
    }

    /// Compute `(should_advance, effective_dt)` honouring the agent
    /// pause / step machinery. The policy itself lives on
    /// [`Pal4AgentBridge::effective_dt`] (generic, mode-agnostic); this
    /// just applies it, or runs at the real rate when no agent bridge
    /// is installed.
    pub(super) fn compute_effective_dt(&self, delta_sec: f32) -> (bool, f32) {
        self.agent
            .borrow()
            .as_ref()
            .map_or((true, delta_sec), |bridge| bridge.effective_dt(delta_sec))
    }

    /// Tail-end of every story `update` tick: clear the synthetic-input
    /// edges now that the VM / scripts / actor controllers have polled
    /// input for the frame. The frame-counter / fps / dt **telemetry**
    /// is published separately (once per frame, for every mode) by the
    /// app-lifetime dispatcher via
    /// [`Pal4AgentBridge::publish_frame_telemetry`] — only the
    /// input-edge clear has to stay here, because it must run *after*
    /// this director ticks its VM.
    pub(super) fn end_agent_frame(&self) {
        if let Some(bridge) = self.agent.borrow().as_ref() {
            bridge.input_bridge.borrow().end_frame();
        }
    }

    /// Switchboard for the **VM / scene** agent commands — the ones that
    /// need the running script VM, the live scene, or `Pal4VmContext`.
    /// Bridge-only commands (input, time control, screenshot, perf, log)
    /// are handled upstream by the app-lifetime `Pal4AgentDispatcher`
    /// (`Pal4Service::dispatch_bridge_command`) and never reach here.
    /// Runs on the game thread; safe to borrow `self.vm` / `self.agent`.
    fn dispatch_agent_command(&self, command: AgentCommand) -> AgentResponse {
        match command {
            AgentCommand::GetState => AgentResponse::State(self.build_state_snapshot()),
            AgentCommand::TeleportPlayer(params) => self.handle_teleport(params),
            AgentCommand::AdvanceDialog => self.handle_advance_dialog(),
            AgentCommand::FastForward(params) => self.handle_fast_forward(params),
            AgentCommand::SaveSlot(params) => {
                if self.vm.borrow().vm_context.object_blend_running() {
                    return AgentResponse::err(AgentError::conflict(
                        "wait for object opacity transitions before saving",
                    ));
                }
                if self.vm.borrow().item_activation_busy() {
                    return AgentResponse::err(AgentError::conflict(
                        "wait for the item activation controller and its callback before saving",
                    ));
                }
                self.save_state(params.slot);
                AgentResponse::Ok
            }
            AgentCommand::LoadSlot(params) => {
                self.load_state(params.slot);
                AgentResponse::Ok
            }
            AgentCommand::ScriptEval(params) => self.handle_script_eval(params),
            AgentCommand::GetSceneTriggers => self.handle_get_scene_triggers(),
            AgentCommand::GetSceneObjects => self.handle_get_scene_objects(),
            AgentCommand::GetScriptGlobals(params) => self.handle_get_script_globals(params),
            AgentCommand::FireSceneTrigger(params) => self.handle_fire_scene_trigger(params),
            AgentCommand::InteractObject(params) => self.handle_interact_object(params),
            AgentCommand::TraceStart(params) => self.handle_trace_start(params),
            AgentCommand::TraceStop => self.handle_trace_stop(),
            AgentCommand::TraceDrain(params) => self.handle_trace_drain(params),
            AgentCommand::ChooseDialog(_) | AgentCommand::ChooseWorldMap(_) => {
                // Session-only commands are now dispatched by
                // `Pal4Service::pump_agent` directly to the shared
                // session via interior mutability — no director hop.
                // If one reaches the director it means the dispatcher
                // classified incorrectly; reply with a clear error
                // rather than silently dropping.
                AgentResponse::err(AgentError::internal(
                    "session command unexpectedly routed to story director",
                ))
            }
            // Bridge-only commands (input / time / screenshot / perf /
            // log) are handled by the dispatcher and never routed here;
            // `AgentCommand` is also `#[non_exhaustive]`. Either way we
            // fail closed with a clear error.
            _ => AgentResponse::err(AgentError::not_implemented(
                "command not implemented by the PAL4 session",
            )),
        }
    }

    fn handle_teleport(&self, params: TeleportParams) -> AgentResponse {
        let mut vm = self.vm.borrow_mut();
        vm.vm_context_mut().set_player_pos(
            params.player,
            &Vec3::new(params.pos[0], params.pos[1], params.pos[2]),
        );
        AgentResponse::Ok
    }

    fn handle_advance_dialog(&self) -> AgentResponse {
        // Emulate the user pressing the dialog-advance key (Space) by
        // synthesizing a one-frame tap on the synthetic input bridge.
        // Falls through cleanly when no agent bridge is wired.
        if let Some(bridge) = self.agent.borrow().clone() {
            bridge.input_bridge.borrow().tap(Key::Space);
        }
        AgentResponse::Ok
    }

    fn handle_fast_forward(&self, params: FastForwardParams) -> AgentResponse {
        self.vm
            .borrow_mut()
            .vm_context_mut()
            .set_fast_forward(params.on);
        AgentResponse::Ok
    }

    fn handle_script_eval(&self, params: ScriptEvalParams) -> AgentResponse {
        // Script eval is a thin shim that returns a "not implemented"
        // until the per-function whitelist is wired in a follow-up:
        // implementing it requires marshalling JSON args back to the
        // AngelScript stack types, which is best done as a separate
        // patch with its own tests.
        AgentResponse::err(AgentError::not_implemented(format!(
            "script_eval for {} not yet implemented",
            params.function
        )))
        .also_record(&params)
    }

    /// Snapshot the EVF event triggers for the currently loaded
    /// block. Returns an empty list with `scene`/`block` = `""` while
    /// the placeholder scene is active.
    fn handle_get_scene_triggers(&self) -> AgentResponse {
        let vm = self.vm.borrow();
        let app = vm.vm_context();
        let scene = app.scene.borrow();

        let triggers = scene
            .events
            .iter()
            .map(|event| {
                let (center, half_size) = trigger_bounds(event);
                let shape = match event.vertex_count {
                    4 => "plane",
                    8 => "box",
                    _ => "other",
                };
                TriggerEntry {
                    name: event.name.to_string().unwrap_or_default(),
                    function: event.function.function.to_string().unwrap_or_default(),
                    center,
                    half_size,
                    shape: shape.to_string(),
                }
            })
            .collect();
        drop(scene);

        AgentResponse::SceneTriggers(SceneTriggersResponse {
            scene: app.scene_name().to_string(),
            block: app.block_name().to_string(),
            triggers,
        })
    }

    /// Snapshot the GOB objects + NPCs for the currently loaded
    /// block, with each entry's live world-space position.
    fn handle_get_scene_objects(&self) -> AgentResponse {
        let vm = self.vm.borrow();
        let app = vm.vm_context();
        let scene = app.scene.borrow();

        let npcs = scene
            .npcs()
            .iter()
            .map(|entity| {
                let pos = entity.world_transform().position();
                NpcEntry {
                    name: entity.name(),
                    position: [pos.x, pos.y, pos.z],
                    visible: entity.visible(),
                    talk_function: scene
                        .npc_script_function(&entity.name())
                        .unwrap_or_default()
                        .to_string(),
                }
            })
            .collect::<Vec<_>>();

        // Walk the loaded object *entities* (tagged `TAG_OBJECT`) and
        // read each one's authoring `GobEntry` back off its
        // `Pal4ObjectComponent`. Entity-less GOB entries (EFFECT
        // placeholders, SOUND emitters) are not listed — the parsed
        // `GobFile` is no longer retained after load.
        let objects = scene
            .object_entities()
            .into_iter()
            .filter_map(|entity| {
                let component = object_component(&entity)?;
                let component = component.inner::<Pal4ObjectComponent>();
                let entry = component.entry();
                let name = entry.name.to_string().unwrap_or_default();
                let kind = GobObjectType::name(component.object_type())
                    .unwrap_or("unknown")
                    .to_string();
                let research_function = component.research_function();
                let p = entity.world_transform().position();
                Some(ObjectEntry {
                    name,
                    kind,
                    position: [p.x, p.y, p.z],
                    visible: entity.visible(),
                    active: component.active.get(),
                    research_function,
                })
            })
            .collect();
        drop(scene);

        AgentResponse::SceneObjects(SceneObjectsResponse {
            scene: app.scene_name().to_string(),
            block: app.block_name().to_string(),
            npcs,
            objects,
        })
    }

    /// Return a window over the shared AngelScript globals. The
    /// underlying array doesn't change size at runtime, so `len` is
    /// stable per module load; clients diff `globals[]` to detect
    /// plot progression.
    fn handle_get_script_globals(&self, params: ScriptGlobalsParams) -> AgentResponse {
        let vm = self.vm.borrow();
        let snap = vm.g.borrow().globals_snapshot();
        let len = snap.len();
        let start = params.start.min(len);
        let end = match params.limit {
            Some(limit) => start.saturating_add(limit).min(len),
            None => len,
        };
        AgentResponse::ScriptGlobals(ScriptGlobalsResponse {
            len,
            start,
            globals: snap[start..end].to_vec(),
            ..Default::default()
        })
    }

    /// Fire an EVF trigger by name. Reuses the engine's own
    /// `set_function_by_name2` path so the script side is identical
    /// to a real collision.
    fn handle_fire_scene_trigger(&self, params: FireTriggerParams) -> AgentResponse {
        if self.vm.borrow().vm_context.session().menu_tab().is_some() {
            return AgentResponse::err(AgentError::conflict(
                "close the gameplay menu before firing a trigger",
            ));
        }
        if self.vm.borrow().current_function_name().is_some()
            || self.vm.borrow().vm_context.session().reward_busy()
            || self.vm.borrow().vm_context.object_camera_running()
        {
            return AgentResponse::err(AgentError::conflict(
                "a script is currently running; wait for it to finish before firing a trigger",
            ));
        }

        let (module, fn_name) = {
            let vm = self.vm.borrow();
            let app = vm.vm_context();
            let scene = app.scene.borrow();
            let Some(module) = scene.module.clone() else {
                return AgentResponse::err(AgentError::conflict(
                    "no scene is loaded; load a block before firing triggers",
                ));
            };
            let Some(event) = scene
                .events
                .iter()
                .find(|e| e.name.to_string().ok().as_deref() == Some(params.name.as_str()))
            else {
                return AgentResponse::err(AgentError::bad_request(format!(
                    "unknown trigger name: {}",
                    params.name
                )));
            };
            let fn_name = event.function.function.to_string().unwrap_or_default();
            if fn_name.is_empty() {
                return AgentResponse::err(AgentError::bad_request(format!(
                    "trigger {} has no script function bound",
                    params.name
                )));
            }
            (module, fn_name)
        };
        self.vm.borrow_mut().set_function_by_name2(module, &fn_name);
        AgentResponse::Ok
    }

    /// Fire a GOB entry's `research_function` — or an NPC's
    /// `npcInfo.npc` talk handler — as if the player had pressed
    /// "Examine" / talked to it.
    fn handle_interact_object(&self, params: NameParams) -> AgentResponse {
        if self.vm.borrow().item_activation_busy() {
            return AgentResponse::err(AgentError::conflict(
                "wait for the item activation controller and its callback to finish",
            ));
        }
        if self.vm.borrow().vm_context.session().menu_tab().is_some() {
            return AgentResponse::err(AgentError::conflict(
                "close the gameplay menu before interacting",
            ));
        }
        if self.vm.borrow().current_function_name().is_some() {
            return AgentResponse::err(AgentError::conflict(
                "a script is currently running; wait for it to finish before interacting",
            ));
        }

        if self.vm.borrow().vm_context.session().reward_busy() {
            return AgentResponse::err(AgentError::conflict(
                "wait for the chest to finish opening",
            ));
        }
        let camera = {
            let vm = self.vm.borrow();
            vm.vm_context
                .scene
                .borrow()
                .get_object(&params.name)
                .filter(|entity| {
                    object_component(entity).is_some_and(|component| {
                        let component = component.inner::<Pal4ObjectComponent>();
                        component.camera.is_some()
                            || component.traversal.is_some()
                            || component.item_activation.is_some()
                            || component.quake.is_some()
                            || component
                                .motion
                                .as_ref()
                                .is_some_and(|motion| motion.borrow().is_quake_motion())
                    })
                })
        };
        if let Some(entity) = camera {
            return if entity.visible()
                && self
                    .vm
                    .borrow_mut()
                    .vm_context_mut()
                    .touch_object_motion(&params.name)
            {
                AgentResponse::Ok
            } else {
                AgentResponse::err(AgentError::conflict(
                    "object controller busy, unavailable, unsupported or missing required items",
                ))
            };
        }
        if self.vm.borrow().vm_context.session().camera_input_blocked() {
            return AgentResponse::err(AgentError::conflict(
                "wait for the camera controller to finish",
            ));
        }
        let switch = {
            let vm = self.vm.borrow();
            vm.vm_context
                .scene
                .borrow()
                .get_object(&params.name)
                .filter(|entity| {
                    object_component(entity).is_some_and(|component| {
                        component.inner::<Pal4ObjectComponent>().switch.is_some()
                    })
                })
        };
        if let Some(entity) = switch {
            let Some(module) = self.vm.borrow().vm_context.scene.borrow().module.clone() else {
                return AgentResponse::err(AgentError::conflict(
                    "no scene script module is loaded",
                ));
            };
            let Some(function) = self
                .vm
                .borrow_mut()
                .vm_context_mut()
                .start_object_switch(&entity)
            else {
                return AgentResponse::err(AgentError::conflict(
                    "switch is unavailable or its linked program is unsupported",
                ));
            };
            self.vm
                .borrow_mut()
                .set_function_by_name2(module, &function);
            return AgentResponse::Ok;
        }
        let native_object = {
            let vm = self.vm.borrow();
            vm.vm_context
                .scene
                .borrow()
                .get_object(&params.name)
                .filter(|entity| {
                    object_component(entity).is_some_and(|component| {
                        component.inner::<Pal4ObjectComponent>().rewards.is_some()
                    })
                })
        };
        if let Some(entity) = native_object {
            return if self
                .vm
                .borrow_mut()
                .vm_context_mut()
                .start_object_reward(entity)
            {
                AgentResponse::Ok
            } else {
                AgentResponse::err(AgentError::conflict(
                    "object reward is unavailable for the current leader or already collected",
                ))
            };
        }
        let resolved = {
            let vm = self.vm.borrow();
            let app = vm.vm_context();
            let scene = app.scene.borrow();
            let Some(module) = scene.module.clone() else {
                return AgentResponse::err(AgentError::conflict(
                    "no scene is loaded; load a block before interacting with objects",
                ));
            };

            if let Some(entity) = scene.get_object(&params.name) {
                let fn_name = object_component(&entity)
                    .map(|c| c.inner::<Pal4ObjectComponent>().research_function())
                    .unwrap_or_default();
                if fn_name.is_empty() {
                    return AgentResponse::err(AgentError::bad_request(format!(
                        "object {} has no examine handler (research_function is empty)",
                        params.name
                    )));
                }
                (module, fn_name)
            } else if scene.get_npc(&params.name).is_some() {
                // NPC talk handlers come from `npcInfo.npc`'s
                // `script_function` and are dispatched through the same
                // proximity + "F" path as GOB examine handlers.
                match scene.npc_script_function(&params.name) {
                    Some(fn_name) if !fn_name.is_empty() => (module, fn_name.to_string()),
                    _ => {
                        return AgentResponse::err(AgentError::bad_request(format!(
                            "npc {} has no talk handler",
                            params.name
                        )));
                    }
                }
            } else {
                return AgentResponse::err(AgentError::bad_request(format!(
                    "unknown object or npc name: {}",
                    params.name
                )));
            }
        };

        let (module, fn_name) = resolved;
        self.vm.borrow_mut().set_function_by_name2(module, &fn_name);
        AgentResponse::Ok
    }

    /// Begin capturing the VM execution trace. Installs the agent
    /// bridge's [`AgentTraceAdapter`] on the script VM (idempotent —
    /// re-installation replaces the previous sink with the same one)
    /// and arms the underlying ring buffer.
    fn handle_trace_start(
        &self,
        params: agent_server::protocol::TraceStartParams,
    ) -> AgentResponse {
        let Some(bridge) = self.agent.borrow().clone() else {
            return AgentResponse::err(AgentError::internal(
                "agent bridge unset while starting trace",
            ));
        };
        bridge.trace_sink.start(params.reset, params.capacity);
        // Install the adapter as the VM's trace sink. Cheap, but only
        // needed once per session — subsequent starts only need to
        // re-arm the ring buffer.
        let adapter: std::rc::Rc<dyn crate::scripting::angelscript::TraceSink> =
            bridge.trace_adapter.clone();
        self.vm.borrow_mut().set_trace_sink(Some(adapter));
        AgentResponse::Ok
    }

    /// Stop capturing. The buffered events remain drainable until
    /// the ring evicts them or a subsequent [`Self::handle_trace_start`]
    /// resets the buffer.
    fn handle_trace_stop(&self) -> AgentResponse {
        let Some(bridge) = self.agent.borrow().clone() else {
            return AgentResponse::err(AgentError::internal(
                "agent bridge unset while stopping trace",
            ));
        };
        bridge.trace_sink.stop();
        AgentResponse::Ok
    }

    /// Drain buffered trace events with `seq > after_seq`.
    fn handle_trace_drain(
        &self,
        params: agent_server::protocol::TraceDrainParams,
    ) -> AgentResponse {
        let Some(bridge) = self.agent.borrow().clone() else {
            return AgentResponse::err(AgentError::internal(
                "agent bridge unset while draining trace",
            ));
        };
        let n = params.n.unwrap_or(1024);
        let result = bridge.trace_sink.drain(params.after_seq, n);
        AgentResponse::TraceDrain(agent_server::protocol::TraceDrainResponse {
            next_seq: result.next_seq,
            dropped: result.dropped,
            capturing: bridge.trace_sink.is_capturing(),
            events: result.events,
        })
    }

    fn build_state_snapshot(&self) -> StateSnapshot {
        let bridge = self.agent.borrow().clone();
        let vm = self.vm.borrow();
        let app = vm.vm_context();
        let dialog = app.dialog_snapshot();

        let avatar_str = match dialog.avatar {
            DialogAvatarSide::Left => "left",
            DialogAvatarSide::Right => "right",
        };

        let leader_pos = app.leader_pos();
        let leap_zone_contact = app.scene.borrow().game_context.as_ref().map(|game| {
            game.inner::<super::game_context::Pal4GameContext>()
                .leap_zone_contact(app.leader())
        });
        let (camera_eye, camera_target) = app.camera_transform().map_or_else(
            || ([0.; 3], [0.; 3]),
            |transform| {
                let eye = transform.position();
                let target = app.persistent_state().camera_target().unwrap_or_else(|| {
                    // A restored transform need not have an authored aim point.
                    let basis = transform.matrix();
                    let back = Vec3::new(basis[0][2], basis[1][2], basis[2][2]);
                    Vec3::sub(&eye, &Vec3::normalized(&back))
                });
                ([eye.x, eye.y, eye.z], [target.x, target.y, target.z])
            },
        );
        let party = app
            .party_snapshot()
            .into_iter()
            .map(|p| PartyMember {
                slot: p.slot,
                level: p.level,
                hp: p.hp,
                max_hp: p.max_hp,
                mp: p.mp,
                max_mp: p.max_mp,
                in_team: p.in_team,
            })
            .collect();

        let paused = bridge.as_ref().map(|b| b.paused.get()).unwrap_or(false);
        let fps = bridge.as_ref().map(|b| b.fps_display.get()).unwrap_or(0.0);
        let dt = bridge.as_ref().map(|b| b.dt_display.get()).unwrap_or(0.0);
        let frame = bridge.as_ref().map(|b| b.frame.get()).unwrap_or(0);

        let current_script_fn = vm.current_function_name();
        let script_running = !vm.is_idle()
            || app.object_blend_running()
            || app.session().reward_busy()
            || app.object_camera_running()
            || vm.item_activation_busy();
        let movie_playing = app.movie_playing();
        let inventory = app
            .inventory_snapshot()
            .into_iter()
            .filter(|(_, count)| *count > 0)
            .map(|(id, count)| agent_server::protocol::InventoryEntry { id, count })
            .collect();

        StateSnapshot {
            frame,
            scene: app.scene_name().to_string(),
            block: app.block_name().to_string(),
            leader: app.leader() as i32,
            leader_pos: [leader_pos.x, leader_pos.y, leader_pos.z],
            party,
            money: app.persistent_state().money(),
            quest_percentage: app.persistent_state().quest_percentage(),
            dialog: DialogSnapshot {
                open: dialog.open,
                text: dialog.text,
                avatar: avatar_str.to_string(),
                choices: app.session().dialog_choices(),
            },
            fast_forward: app.fast_forward(),
            paused,
            current_script_fn,
            script_running,
            movie_playing,
            fps,
            dt,
            inventory,
            world_map_open: app.session().world_map_open(),
            menu_tab: app.session().menu_tab(),
            camera_eye,
            camera_target,
            leap_zone_contact,
            ..Default::default()
        }
    }
}

/// Tiny `AgentResponse` extension that lets `handle_script_eval` log
/// without disrupting its `match`-arm composition. Kept local to the
/// director so it doesn't leak as public API.
#[cfg(feature = "agent")]
trait AgentResponseExt {
    fn also_record(self, params: &ScriptEvalParams) -> Self;
}

#[cfg(feature = "agent")]
impl AgentResponseExt for AgentResponse {
    fn also_record(self, params: &ScriptEvalParams) -> Self {
        log::debug!("agent: script_eval unsupported for {}", params.function);
        self
    }
}

/// Bound the authored EVF vertex centers for inspection. These bounds
/// need not match the transformed collision mesh.
#[cfg(feature = "agent")]
fn trigger_bounds(event: &fileformats::pal4::evf::EvfEvent) -> ([f32; 3], [f32; 3]) {
    if event.vertices.is_empty() {
        return ([0.0; 3], [0.0; 3]);
    }
    let first = &event.vertices[0];
    let mut min = [
        first.center.x as f32,
        first.center.y as f32,
        first.center.z as f32,
    ];
    let mut max = min;
    for v in event.vertices.iter().skip(1) {
        let p = [v.center.x as f32, v.center.y as f32, v.center.z as f32];
        for i in 0..3 {
            if p[i] < min[i] {
                min[i] = p[i];
            }
            if p[i] > max[i] {
                max[i] = p[i];
            }
        }
    }
    let center = [
        (min[0] + max[0]) * 0.5,
        (min[1] + max[1]) * 0.5,
        (min[2] + max[2]) * 0.5,
    ];
    let half_size = [
        (max[0] - min[0]) * 0.5,
        (max[1] - min[1]) * 0.5,
        (max[2] - min[2]) * 0.5,
    ];
    (center, half_size)
}
