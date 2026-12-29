//! PAL5-specific [`agent_server`] adapter (hosted in `yaobow_lib`,
//! since the PAL5 story runtime lives here rather than in `shared`).
//!
//! The shared, game-agnostic plumbing (queue, synthetic input,
//! pause/step cells, fast-forward, rendering engine) lives in
//! [`shared::agent_common::AgentBridge`]; the generic command handlers
//! live in [`shared::agent_common::handlers`]. This module:
//!
//! * Builds [`StateSnapshot`]s from PAL5 state ([`Pal5ScriptContext`]).
//! * Dispatches [`AgentCommand`]s to the generic bridge surface and
//!   returns `NotImplemented` for the per-game gameplay endpoints PAL5
//!   has no clean mapping for yet.
//!
//! The dispatcher is invoked from `Pal5Service::pump_agent` (the single
//! per-frame drainer); it never crosses the HTTP↔game thread boundary
//! directly (everything goes through the shared command queue).

use std::cell::RefCell;
use std::rc::Rc;

use agent_server::protocol::{
    AgentCommand, AgentError, AgentResponse, NamedGlobal, SceneTriggersResponse,
    ScriptGlobalsResponse, StateSnapshot, TriggerEntry,
};
use radiance::input::Key;
use shared::agent_common::AgentBridge;
use shared::agent_common::handlers;

use super::context::Pal5ScriptContext;

/// Stitched together once per command by `Pal5Service::pump_agent`.
///
/// The `context` is `None` only in the brief window before the first
/// `Pal5StoryDirector` is installed; once present it stays for the rest
/// of the launch (PAL5 has no start-menu / title mode).
pub struct Pal5DispatchCtx<'a> {
    pub bridge: &'a Rc<AgentBridge>,
    pub context: Option<Rc<RefCell<Pal5ScriptContext>>>,
}

/// Dispatch a single [`AgentCommand`] against the supplied PAL5
/// context. The reply is wired straight back to the HTTP client by
/// the surrounding [`pump_agent`] loop.
pub fn dispatch_pal5_command(ctx: &Pal5DispatchCtx, command: AgentCommand) -> AgentResponse {
    use AgentCommand as C;

    match command {
        // --- generic bridge / observability -------------------------------
        C::GetState => AgentResponse::State(build_snapshot(ctx)),
        C::SetCaptureProducerIndex(p) => {
            let state = build_snapshot(ctx);
            if !state.paused
                || state.pending_steps != Some(0)
                || state.fast_forward
                || state.script_running
                || state.scene.is_empty()
            {
                return AgentResponse::err(AgentError::bad_request(
                    "PAL5 producer capture requires a paused, initialized scene with no pending steps",
                ));
            }
            if ctx
                .context
                .as_ref()
                .is_some_and(|context| context.borrow().set_capture_producer_index(p.enabled))
            {
                AgentResponse::Ok
            } else {
                AgentResponse::err(AgentError::bad_request("PAL5 scene not ready"))
            }
        }
        C::GetActorPoses => {
            let state = build_snapshot(ctx);
            if !state.paused
                || state.pending_steps != Some(0)
                || state.fast_forward
                || state.script_running
                || state.scene.is_empty()
            {
                return AgentResponse::err(AgentError::bad_request(
                    "PAL5 actor capture requires a paused, initialized scene with no pending steps",
                ));
            }
            let Some(context) = &ctx.context else {
                return AgentResponse::err(AgentError::bad_request("PAL5 scene not ready"));
            };
            let context = context.borrow();
            let (actors, shushan_recovery_replay, shushan_map_rigids, shushan_skin_packets) =
                context.capture_actor_poses();
            AgentResponse::ActorPoses(agent_server::protocol::ActorPosesSnapshot {
                frame: state.frame,
                scene: state.scene,
                actors,
                shushan_recovery_replay,
                shushan_recovery_particles: context.capture_recovery_particles(),
                shushan_map_sprites: context.capture_map_sprites(),
                shushan_map_rigids,
                shushan_skin_packets,
            })
        }
        C::KeyInput(p) => handlers::handle_key_input(ctx.bridge, p),
        C::AxisInput(p) => handlers::handle_axis_input(ctx.bridge, p),
        C::MouseInput(p) => handlers::handle_mouse_input(ctx.bridge, p),
        C::PauseTime => handlers::handle_pause(ctx.bridge, true),
        C::ResumeTime => handlers::handle_pause(ctx.bridge, false),
        C::StepTime(p) => {
            if p.dt.is_some_and(|dt| {
                !dt.is_finite() || (dt > 0.0 && std::time::Duration::try_from_secs_f32(dt).is_err())
            }) {
                return AgentResponse::err(AgentError::bad_request("invalid PAL5 step duration"));
            }
            handlers::handle_step(ctx.bridge, p)
        }
        C::FastForward(p) => {
            ctx.bridge.fast_forward.set(p.on);
            AgentResponse::Ok
        }
        C::Screenshot => handlers::handle_screenshot(ctx.bridge),
        C::SetDebugCamera(p) => {
            ctx.bridge.debug_cam.set(p.enabled);
            AgentResponse::Ok
        }
        C::SetCamera(p) => match ctx.context.as_ref() {
            Some(context) => {
                use radiance::math::Vec3;
                let eye = Vec3::new(p.eye[0], p.eye[1], p.eye[2]);
                let target = Vec3::new(p.target[0], p.target[1], p.target[2]);
                context.borrow_mut().set_camera_pose(eye, target);
                AgentResponse::Ok
            }
            None => AgentResponse::err(AgentError::bad_request(
                "PAL5 scene not ready: no camera to pose yet",
            )),
        },
        C::LogTail(_) => AgentResponse::err(AgentError::internal(
            "log_tail must not be queued; served by transport",
        )),
        C::GetPerfMetrics => handlers::handle_perf_metrics(),

        // PAL5 advances Wait / dialog on any key (Space / Escape /
        // GamePadSouth); synthesise the Space tap the player presses.
        C::AdvanceDialog => {
            ctx.bridge.input_bridge.borrow().tap(Key::Space);
            AgentResponse::Ok
        }

        C::TeleportPlayer(p) => match ctx.context.as_ref() {
            Some(context) => {
                context
                    .borrow_mut()
                    .player_set_pos(p.pos[0] as f64, p.pos[2] as f64);
                AgentResponse::Ok
            }
            None => AgentResponse::err(AgentError::bad_request(
                "PAL5 scene not ready: no player to teleport yet",
            )),
        },
        C::GetSceneTriggers => match ctx.context.as_ref() {
            Some(context) => {
                let c = context.borrow();
                let triggers = c
                    .map_events()
                    .iter()
                    .enumerate()
                    .map(|(i, ev)| TriggerEntry {
                        name: format!("ev_{i}_{}", ev.script_id),
                        function: ev.script_id.to_string(),
                        center: [ev.x, 0.0, ev.z],
                        half_size: [ev.radius, 100.0, ev.radius],
                        shape: "cylinder".to_string(),
                    })
                    .collect();
                AgentResponse::SceneTriggers(SceneTriggersResponse {
                    scene: c.current_scene_name(),
                    block: String::new(),
                    triggers,
                })
            }
            None => AgentResponse::SceneTriggers(SceneTriggersResponse::default()),
        },
        C::FireSceneTrigger(p) => match ctx.context.as_ref() {
            Some(context) => {
                let mut c = context.borrow_mut();
                let target_id = p.name.parse::<u32>().ok().or_else(|| {
                    c.map_events()
                        .iter()
                        .enumerate()
                        .find(|(i, ev)| format!("ev_{i}_{}", ev.script_id) == p.name)
                        .map(|(_, ev)| ev.script_id)
                });
                match target_id {
                    Some(id) => {
                        c.queue_script(id);
                        AgentResponse::Ok
                    }
                    None => AgentResponse::err(AgentError::bad_request(format!(
                        "PAL5 trigger '{}' not found",
                        p.name
                    ))),
                }
            }
            None => AgentResponse::err(AgentError::bad_request("PAL5 scene not ready")),
        },
        C::GetScriptGlobals(p) => match ctx.context.as_ref() {
            Some(context) => {
                let c = context.borrow();
                let mut pairs: Vec<(i32, i32)> = c.flags().iter().map(|(&k, &v)| (k, v)).collect();
                pairs.sort_by_key(|(k, _)| *k);
                let total = pairs.len();
                let iter = pairs.into_iter().skip(p.start);
                let named: Vec<NamedGlobal> = match p.limit {
                    Some(lim) => iter.take(lim).collect::<Vec<_>>(),
                    None => iter.collect(),
                }
                .into_iter()
                .map(|(k, v)| NamedGlobal {
                    name: format!("flag_{k}"),
                    value: serde_json::json!(v),
                })
                .collect();
                AgentResponse::ScriptGlobals(ScriptGlobalsResponse {
                    len: total,
                    start: p.start,
                    globals: Vec::new(),
                    named,
                })
            }
            None => AgentResponse::ScriptGlobals(ScriptGlobalsResponse {
                len: 0,
                start: p.start,
                globals: Vec::new(),
                named: Vec::new(),
            }),
        },

        C::SaveSlot(p) => match ctx.context.as_ref() {
            Some(context) => match context.borrow().save_to_slot(p.slot) {
                Ok(_) => AgentResponse::Ok,
                Err(e) => AgentResponse::err(AgentError::internal(format!(
                    "PAL5 save slot {} failed: {}",
                    p.slot, e
                ))),
            },
            None => AgentResponse::err(AgentError::bad_request("PAL5 scene not ready")),
        },
        C::LoadSlot(p) | C::EnterLoadGame(p) => match ctx.context.as_ref() {
            Some(context) => match context.borrow_mut().load_from_slot(p.slot) {
                Ok(_) => AgentResponse::Ok,
                Err(e) => AgentResponse::err(AgentError::bad_request(format!(
                    "PAL5 load slot {} failed: {}",
                    p.slot, e
                ))),
            },
            None => AgentResponse::err(AgentError::bad_request("PAL5 scene not ready")),
        },
        C::ChooseDialog(p) => match ctx.context.as_ref() {
            Some(context) => {
                let mut c = context.borrow_mut();
                if c.is_choice_active() {
                    c.finish_choice(p.index.max(1) as usize);
                    AgentResponse::Ok
                } else {
                    AgentResponse::err(AgentError::bad_request("no PAL5 choice dialog open"))
                }
            }
            None => AgentResponse::err(AgentError::bad_request("PAL5 scene not ready")),
        },

        // --- not yet implemented for PAL5 ---------------------------------
        C::EnterNewGame => AgentResponse::err(AgentError::not_implemented(
            "PAL5 restart-new-game is not implemented (single bootstrap script)",
        )),
        C::ExitGame => AgentResponse::err(AgentError::not_implemented(
            "PAL5 exit-to-menu is not implemented (no menu mode)",
        )),
        C::ChooseWorldMap(_) => {
            AgentResponse::err(AgentError::not_implemented("PAL5 has no world-map prompt"))
        }
        C::GetSceneObjects | C::InteractObject(_) => AgentResponse::err(
            AgentError::not_implemented("PAL5 scene-object enumeration deferred"),
        ),
        C::ScriptEval(_) => AgentResponse::err(AgentError::not_implemented(
            "PAL5 script_eval is not supported",
        )),
        C::TraceStart(_) | C::TraceStop | C::TraceDrain(_) => AgentResponse::err(
            AgentError::not_implemented("PAL5 Lua VM has no trace adapter yet"),
        ),

        // AgentCommand is `#[non_exhaustive]` — surface any future
        // variants as `not_implemented` rather than panicking.
        other => AgentResponse::err(AgentError::not_implemented(format!(
            "PAL5 agent dispatcher does not yet implement {other:?}",
        ))),
    }
}

/// Build a [`StateSnapshot`] from whatever PAL5 state is reachable.
pub fn build_snapshot(ctx: &Pal5DispatchCtx) -> StateSnapshot {
    let mut snap = StateSnapshot {
        frame: ctx.bridge.frame.get(),
        paused: ctx.bridge.paused.get(),
        pending_steps: Some(ctx.bridge.requested_steps.get()),
        fast_forward: ctx.bridge.fast_forward.get(),
        fps: ctx.bridge.fps_display.get(),
        dt: ctx.bridge.dt_display.get(),
        debug_camera: ctx.bridge.debug_cam.get(),
        ..Default::default()
    };

    if let Some(context) = ctx.context.as_ref() {
        let context = context.borrow();
        snap.scene = context.current_scene_name();
        if let Some(pos) = context.leader_position() {
            snap.leader_pos = pos;
        }
        snap.money = context.money();
        snap.party = context
            .party()
            .iter()
            .map(|&id| agent_server::protocol::PartyMember {
                slot: id.max(0) as usize,
                level: 1,
                hp: 100,
                max_hp: 100,
                mp: 50,
                max_mp: 50,
                in_team: true,
            })
            .collect();
        snap.script_running = !context.is_finished()
            && (context.is_script_active()
                || context.has_pending_script()
                || context.is_movie_playing()
                || context.is_battle_active()
                || context.is_choice_active());
        snap.movie_playing = context.is_movie_playing();
        snap.menu_tab = context.is_pause_menu_open().then_some(1);
        if let Some((speaker, text)) = context.dialog_text() {
            snap.dialog.open = true;
            snap.dialog.text = text.to_string();
            snap.dialog.avatar = speaker.map_or(String::new(), |id| id.to_string());
        } else if let Some((prompt, options)) = context.choice_state() {
            snap.dialog.open = true;
            snap.dialog.text = prompt.to_string();
            snap.dialog.choices = options.to_vec();
        }
        let (eye, look) = context.camera_pose();
        snap.camera_eye = [eye.x, eye.y, eye.z];
        snap.camera_target = [look.x, look.y, look.z];
    }

    snap
}

#[cfg(test)]
mod tests {
    use super::*;
    use radiance::input::{Axis, AxisState, InputEngine, KeyState, SyntheticInputBridge};
    use std::{cell::RefCell, rc::Rc};

    struct IdleInput;

    impl InputEngine for IdleInput {
        fn get_key_state(&self, _: Key) -> KeyState {
            KeyState::default()
        }

        fn get_axis_state(&self, _: Axis) -> AxisState {
            AxisState::default()
        }
    }

    #[test]
    fn snapshot_reports_step_queue_independently_of_frame_telemetry() {
        let input = SyntheticInputBridge::new(Rc::new(RefCell::new(IdleInput)));
        let bridge = Rc::new(AgentBridge::new(Rc::new(RefCell::new(input))));
        let ctx = Pal5DispatchCtx {
            bridge: &bridge,
            context: None,
        };
        bridge.paused.set(true);
        bridge.requested_steps.set(1);

        bridge.publish_frame_telemetry(0.02);
        let queued = build_snapshot(&ctx);
        assert_eq!(queued.frame, 1);
        assert_eq!(queued.pending_steps, Some(1));

        assert!(bridge.effective_dt(0.02).0);
        let consumed = build_snapshot(&ctx);
        assert!(consumed.paused);
        assert_eq!(consumed.frame, queued.frame);
        assert_eq!(consumed.pending_steps, Some(0));
    }
}
