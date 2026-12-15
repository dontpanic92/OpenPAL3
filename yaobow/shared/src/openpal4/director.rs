use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

#[cfg(feature = "agent")]
use agent_server::protocol::{
    AgentCommand, AgentError, AgentResponse, DialogSnapshot, FastForwardParams, FireTriggerParams,
    NameParams, NpcEntry, ObjectEntry, PartyMember, SceneObjectsResponse, SceneTriggersResponse,
    ScriptEvalParams, ScriptGlobalsParams, ScriptGlobalsResponse, StateSnapshot, TeleportParams,
    TriggerEntry,
};
use crosscom::ComRc;
#[cfg(feature = "agent")]
use fileformats::pal4::gob::GobObjectType;
use radiance::comdef::{IEntityExt, ISceneExt, IUiHost, IUiLayerImpl};
use radiance::math::Vec3;
use radiance::{
    audio::AudioEngine,
    comdef::{IDirectorImpl, ISceneManager},
    input::{InputEngine, Key},
    radiance::{TaskManager, UiManager},
    rendering::ComponentFactory,
    scene::CoreScene,
    utils::free_view::FreeViewController,
};

use crate::scripting::angelscript::ScriptVm;

use super::{
    asset_loader::AssetLoader,
    comdef::IPal4LoadingOverlay,
    comdef::pal4_debug::{IPal4DebugContext, IPal4DebugOverlay},
    pal4_debug::Pal4DebugState,
    scene::Pal4Scene,
    scripting::create_script_vm,
    session::{Pal4Session, RuntimeSnapshot},
    vm_context::{
        ActorId, MOTION_FAST_FORWARD_SCALE, MovingEntity, Pal4VmContext, RotatingEntity, wrap_deg,
    },
};
#[cfg(feature = "agent")]
use super::{
    object_component::Pal4ObjectComponent, scene::object_component, vm_context::DialogAvatarSide,
};

#[cfg(feature = "agent")]
use super::agent::Pal4AgentBridge;
use std::collections::HashMap;

/// Bundle of script-side handles the director uses to drive the
/// protosept debug overlay each frame. Set by the application loader
/// after PAL4 debug session creation + the bootstrap script have
/// run; the director only reads from this bundle inside `render`.
pub struct Pal4DebugBundle {
    pub overlay: ComRc<IPal4DebugOverlay>,
    pub overlay_ctx: ComRc<IPal4DebugContext>,
    pub debug_state: Rc<Pal4DebugState>,
}

pub struct OpenPAL4Director {
    rendering_engine: RefCell<Option<Rc<RefCell<dyn radiance::rendering::RenderingEngine>>>>,
    rendered_clean_frame: Cell<bool>,
    can_capture_frame: Cell<bool>,
    menu_was_open: Cell<bool>,
    game_menu: RefCell<
        Option<(
            ComRc<super::comdef::IPal4MenuState>,
            ComRc<super::comdef::IPal4GameMenu>,
        )>,
    >,
    vm: Rc<RefCell<ScriptVm<Pal4VmContext>>>,
    #[allow(dead_code)]
    control: FreeViewController,

    // Debug overlay state. `debug` is `None` when the protosept runtime
    // failed to bootstrap (e.g. on a build target where ScriptHost is
    // unavailable) — `render` no-ops cleanly in that case.
    debug: RefCell<Option<Pal4DebugBundle>>,
    debug_visible: Cell<bool>,
    debug_prev_tilde: Cell<bool>,
    fps_smoothed: Cell<f32>,

    // Perf-metric display throttle: the FPS/dt readouts are republished
    // only every `DEBUG_METRIC_INTERVAL_SEC` so they stay legible. The
    // EMA above keeps updating every frame; these only gate the values
    // copied into the overlay snapshot.
    debug_metric_accum: Cell<f32>,
    fps_display: Cell<f32>,
    dt_display: Cell<f32>,

    /// Agent-surface bridge. `None` when the binary did not pass
    /// `--agent-port`. When `Some`, the director drains the queue
    /// once per `update`, honours pause / step requests, ticks the
    /// synthetic input overlay, and mirrors fps / dt into the bridge
    /// for `GET /v1/state`.
    #[cfg(feature = "agent")]
    agent: RefCell<Option<Rc<Pal4AgentBridge>>>,

    /// In-flight `fire_trigger { wait_until_idle: true }` requests
    /// whose dispatcher took ownership of the [`AgentEnvelope`] and
    /// will reply once the VM settles (or the configured timeout
    /// elapses). Polled once per `update` after the VM has ticked.
    /// Always empty when no agent bridge is installed.
    #[cfg(feature = "agent")]
    pending_fires: RefCell<Vec<PendingFire>>,

    /// Set when `update` hands control to an in-game
    /// [`Pal4TransitionDirector`] (scripted `giArenaLoad` /
    /// `giShowWorldMap`). Such a handoff calls `deactivate` on us even
    /// though the transition returns control to *this same* director,
    /// so `deactivate` must not fail the in-flight `pending_fires` —
    /// they keep waiting and settle normally once we are reactivated.
    /// Cleared by `activate`.
    transition_handoff: Cell<bool>,

    /// Script-built loading overlay template, handed to each
    /// in-game `Pal4TransitionDirector` we mint from `update`. The
    /// overlay's `request()` resets its internal state, so the same
    /// instance is safely reused across many transitions. `None`
    /// when the script project has not installed an overlay yet
    /// (e.g. no-protosept build target / headless test harness); in
    /// that case the in-game transition falls back to a synchronous
    /// `load_scene` (and the player sees the legacy freeze-frame).
    loading_overlay: RefCell<Option<ComRc<IPal4LoadingOverlay>>>,

    /// Scripted `IPal4ActorController` factory template, threaded into
    /// each scene swap (the F-key `load_state` reload, the in-game
    /// `Pal4TransitionDirector`, and `build_in_game_transition`'s
    /// synchronous fallback) so freshly loaded scenes attach the same
    /// scripted controller. `None` until `set_actor_controller_factory`
    /// is called (e.g. before the script project is installed / headless
    /// test harness); in that case scenes load without per-player
    /// controllers.
    actor_controller_factory: RefCell<Option<ComRc<super::comdef::IPal4ScriptFactory>>>,

    /// Authoritative owner of the live `Pal4Scene`. Cloned handles
    /// are shared with `Pal4VmContext` (for script syscalls) and
    /// with each emitted `Pal4TransitionDirector` (for scene swaps).
    scene: Rc<RefCell<Pal4Scene>>,
    /// Authoritative owner of per-actor walk/run targets. The
    /// director's `update` drains this map each frame, advances
    /// each entity, fires `Pal4ActorAnimation::Idle` on completion,
    /// and writes the still-moving entries back. Cloned into
    /// `Pal4VmContext` so syscall setters can register targets.
    moving_entities: Rc<RefCell<HashMap<ActorId, MovingEntity>>>,
    /// Authoritative owner of per-actor yaw-rotation targets. Same
    /// ownership model as [`moving_entities`].
    rotating_entities: Rc<RefCell<HashMap<ActorId, RotatingEntity>>>,
}

/// How often the debug overlay republishes the FPS / frame-time
/// readouts. Tuned so the numbers are readable rather than strobing.
const DEBUG_METRIC_INTERVAL_SEC: f32 = 0.5;

/// Number of consecutive idle frames a deferred fire must observe
/// before the dispatcher declares it "settled". Rides out the
/// momentary blip between two scripted continuations (e.g. talk →
/// camera pan → NPC walk) so the planner sees a truly quiescent VM.
#[cfg(feature = "agent")]
const IDLE_SETTLE_FRAMES: u32 = 2;

/// One in-flight `fire_trigger { wait_until_idle: true }` request.
/// Held in [`OpenPAL4Director::pending_fires`] until the VM settles
/// or the deadline expires.
#[cfg(feature = "agent")]
struct PendingFire {
    env: agent_server::AgentEnvelope,
    name: String,
    collect_trace: bool,
    start_seq: u64,
    waited_frames: u32,
    idle_streak: u32,
    max_frames: u32,
}

ComObject_OpenPAL4Director!(super::OpenPAL4Director);

impl OpenPAL4Director {
    pub fn new(
        component_factory: Rc<dyn ComponentFactory>,
        loader: Rc<AssetLoader>,
        scene_manager: ComRc<ISceneManager>,
        ui: Rc<UiManager>,
        input: Rc<RefCell<dyn InputEngine>>,
        audio: Rc<dyn AudioEngine>,
        _task_manager: Rc<TaskManager>,
        session: Rc<RefCell<Pal4Session>>,
    ) -> Self {
        // The session is the app-lifetime, Rc-shared playthrough state
        // owned by `Pal4Service`; this director just holds a clone of
        // the handle in its context, so the same session is observed by
        // every mode and by app-lifetime code (the agent dispatcher).
        //
        // The director also owns the three "live world" cells (scene +
        // motion / rotation registries). Their handles are cloned into
        // `Pal4VmContext` so script syscalls reach them, and into each
        // `Pal4TransitionDirector` we emit so scene swaps overwrite
        // the same cell.
        let scene = Rc::new(RefCell::new(Pal4Scene::new_empty()));
        let moving_entities = Rc::new(RefCell::new(HashMap::new()));
        let rotating_entities = Rc::new(RefCell::new(HashMap::new()));
        let vm_context = Pal4VmContext::new(
            component_factory,
            loader,
            scene_manager,
            ui,
            input.clone(),
            audio,
            session,
            scene.clone(),
            moving_entities.clone(),
            rotating_entities.clone(),
        );
        Self {
            rendering_engine: RefCell::new(None),
            rendered_clean_frame: Cell::new(false),
            can_capture_frame: Cell::new(false),
            menu_was_open: Cell::new(false),
            game_menu: RefCell::new(None),
            vm: Rc::new(RefCell::new(create_script_vm(vm_context))),
            control: FreeViewController::new(input),
            debug: RefCell::new(None),
            debug_visible: Cell::new(false),
            debug_prev_tilde: Cell::new(false),
            fps_smoothed: Cell::new(0.0),
            debug_metric_accum: Cell::new(0.0),
            fps_display: Cell::new(0.0),
            dt_display: Cell::new(0.0),
            #[cfg(feature = "agent")]
            agent: RefCell::new(None),
            #[cfg(feature = "agent")]
            pending_fires: RefCell::new(Vec::new()),
            transition_handoff: Cell::new(false),
            loading_overlay: RefCell::new(None),
            actor_controller_factory: RefCell::new(None),
            scene,
            moving_entities,
            rotating_entities,
        }
    }

    /// Install the agent-server bridge. Idempotent — passing a new
    /// bridge replaces the previous one. Must be called *before* the
    /// engine starts pumping `update` for the per-frame drain to
    /// pick up any commands the HTTP listener has queued.
    #[cfg(feature = "agent")]
    pub fn set_agent_bridge(&self, bridge: Rc<Pal4AgentBridge>) {
        *self.agent.borrow_mut() = Some(bridge);
    }

    /// Shared `Rc` handle to the underlying `ScriptVm`. Cloned by
    /// [`Pal4TransitionDirector`] so the transition can call
    /// `vm_context_mut().load_scene(...)` while the story director
    /// is suspended (not installed). The story director only borrows
    /// `vm` during its own `update` / `render`, so while the
    /// transition is the active director there are no concurrent
    /// borrows.
    pub fn vm_handle(&self) -> Rc<RefCell<ScriptVm<Pal4VmContext>>> {
        self.vm.clone()
    }

    /// Install the loading overlay template used by every in-game
    /// `Pal4TransitionDirector` this director hands out. Idempotent;
    /// the last call wins. Called by `Pal4Service::build_story_director`
    /// with the overlay minted by
    /// `IPal4ScriptFactory::make_pal4_loading_overlay`.
    pub fn set_loading_overlay(&self, overlay: ComRc<IPal4LoadingOverlay>) {
        *self.loading_overlay.borrow_mut() = Some(overlay);
    }

    /// Clone of the installed overlay template, if any. Consumed by
    /// `transition::build_in_game_transition` so each transition
    /// holds its own `ComRc` to the same overlay object.
    pub fn loading_overlay_template(&self) -> Option<ComRc<IPal4LoadingOverlay>> {
        self.loading_overlay.borrow().clone()
    }

    /// Clone of the installed actor-controller factory template, if
    /// any. Consumed by the scene-swap entry points
    /// (`Pal4TransitionDirector`, `build_in_game_transition`, and the
    /// F-key `load_state` reload) so each freshly loaded `Pal4Scene`
    /// attaches the same scripted controller.
    pub fn actor_controller_factory_template(
        &self,
    ) -> Option<ComRc<super::comdef::IPal4ScriptFactory>> {
        self.actor_controller_factory.borrow().clone()
    }

    /// Borrow the installed agent bridge for read-only inspection.
    #[cfg(feature = "agent")]
    pub fn agent_bridge(&self) -> Option<Rc<Pal4AgentBridge>> {
        self.agent.borrow().clone()
    }

    /// Clone of the live `Pal4Scene` cell. Used by
    /// [`Pal4TransitionDirector`] so scene swaps overwrite the same
    /// cell the syscall surface reads from.
    pub fn scene_cell(&self) -> Rc<RefCell<Pal4Scene>> {
        self.scene.clone()
    }

    /// Per-frame walk/run tween tick. Drains `moving_entities`,
    /// advances each entry, snaps the entity to its target when
    /// within step distance and queues a follow-up
    /// `Pal4ActorAnimation::Idle`, and writes the still-moving
    /// entries back. Called from `update` before `vm.execute` so
    /// continuations observing `player_moving` see this frame's
    /// state.
    fn tick_moving_entities(&self, delta_sec: f32) {
        use crate::openpal4::actor::Pal4ActorAnimation;
        const RUN_SPEED: f32 = 150.;
        const WALK_SPEED: f32 = 75.;

        let mut entities = std::mem::take(&mut *self.moving_entities.borrow_mut());
        let mut to_remove = Vec::new();
        for (id, entity) in entities.iter() {
            let pos = entity.entity.transform().borrow().position();
            let target = entity.target;
            let speed = if entity.run { RUN_SPEED } else { WALK_SPEED };

            let moving_distance = speed * delta_sec;
            let diff = Vec3::sub(&target, &pos);
            let distance = diff.norm();
            if distance < moving_distance {
                entity.entity.transform().borrow_mut().set_position(&target);
                to_remove.push(id.clone());
            } else {
                let direction = Vec3::normalized(&diff);
                let new_pos = Vec3::add(&pos, &Vec3::scalar_mul(moving_distance, &direction));
                let look_at = Vec3::new(pos.x, new_pos.y, pos.z);
                entity
                    .entity
                    .transform()
                    .borrow_mut()
                    .set_position(&new_pos)
                    .look_at(&look_at);
            }
        }

        for id in &to_remove {
            entities.remove(id);
        }
        // Write the still-moving entries back BEFORE calling into the
        // VM context for the completion animation hooks (they
        // observe `moving_entities` via `Pal4VmContext::player_moving`
        // / `npc_moving`).
        *self.moving_entities.borrow_mut() = entities;

        for id in to_remove {
            match id {
                ActorId::Player(player) => {
                    self.vm
                        .borrow_mut()
                        .vm_context_mut()
                        .player_play_animation(player as i32, Pal4ActorAnimation::Idle);
                }
                ActorId::Npc(name) => {
                    self.vm
                        .borrow_mut()
                        .vm_context_mut()
                        .npc_play_animation(&name, Pal4ActorAnimation::Idle);
                }
            }
        }
    }

    /// Per-frame yaw-rotation tween tick. Same structure as
    /// [`tick_moving_entities`].
    fn tick_rotating_entities(&self, delta_sec: f32) {
        use crate::openpal4::actor::Pal4ActorAnimation;
        // PAL4 cutscene turns feel natural at about half a turn per second.
        const ROTATE_DEG_PER_SEC: f32 = 180.0;

        if self.rotating_entities.borrow().is_empty() {
            return;
        }

        let step = ROTATE_DEG_PER_SEC * delta_sec;
        let entities = std::mem::take(&mut *self.rotating_entities.borrow_mut());
        let mut to_finish = Vec::new();
        let mut kept = HashMap::new();

        for (id, mut rot) in entities.into_iter() {
            let delta = wrap_deg(rot.target_deg - rot.current_deg);
            let snap = delta.abs() <= step.max(0.0001);
            rot.current_deg = if snap {
                rot.target_deg
            } else {
                rot.current_deg + step.copysign(delta)
            };

            // `look_at` orients the entity so its forward (matrix column 2)
            // equals `pos - target`. To face direction `(sin yaw, 0, cos yaw)`
            // — matching what `set_player_ang(yaw)` produces via
            // `rotate_axis_angle_local(UP, yaw)` — the look_at target must
            // be `pos - (sin yaw, 0, cos yaw)`.
            let pos = rot.entity.transform().borrow().position();
            let yaw_rad = rot.current_deg.to_radians();
            let target = Vec3::new(pos.x - yaw_rad.sin(), pos.y, pos.z - yaw_rad.cos());
            rot.entity
                .transform()
                .borrow_mut()
                .set_position(&pos)
                .look_at(&target);

            if snap {
                to_finish.push(id);
            } else {
                kept.insert(id, rot);
            }
        }

        *self.rotating_entities.borrow_mut() = kept;

        for id in to_finish {
            match id {
                ActorId::Player(player) => {
                    self.vm
                        .borrow_mut()
                        .vm_context_mut()
                        .player_play_animation(player as i32, Pal4ActorAnimation::Idle);
                }
                ActorId::Npc(name) => {
                    self.vm
                        .borrow_mut()
                        .vm_context_mut()
                        .npc_play_animation(&name, Pal4ActorAnimation::Idle);
                }
            }
        }
    }

    /// Install the protosept-authored debug overlay. Idempotent —
    /// passing a new bundle replaces the previous one. Safe to call
    /// after construction but before the engine starts pumping
    /// `render`.
    pub fn set_debug_bundle(&self, bundle: Pal4DebugBundle) {
        *self.debug.borrow_mut() = Some(bundle);
    }

    /// Install the scripted `IPal4ActorController` factory template.
    /// Threaded into each subsequent scene swap so freshly loaded
    /// scenes attach the same scripted controller. Idempotent; the
    /// last call wins.
    pub fn set_actor_controller_factory(&self, factory: ComRc<super::comdef::IPal4ScriptFactory>) {
        let (session, input, audio_mix) = {
            let vm = self.vm.borrow();
            (
                vm.vm_context.session_handle(),
                vm.vm_context.input.clone(),
                vm.vm_context.loader.audio_mix(),
            )
        };
        let state = super::menu_state::Pal4MenuState::create_with_audio(session.clone(), audio_mix);
        let input = radiance_scripting::services::input::InputService::create(input);
        let menu = factory.make_pal4_game_menu(state.clone(), input);
        session.borrow().set_menu_host_available(true);
        *self.game_menu.borrow_mut() = Some((state, menu));
        *self.actor_controller_factory.borrow_mut() = Some(factory);
    }

    pub(crate) fn set_menu_preview(&self, preview: super::menu_preview::Pal4MenuPreview) {
        if let Some((state, _)) = self.game_menu.borrow().as_ref() {
            state
                .inner::<super::menu_state::Pal4MenuState>()
                .set_preview(preview);
        }
    }

    pub(crate) fn set_save_preview(
        &self,
        engine: Rc<RefCell<dyn radiance::rendering::RenderingEngine>>,
        uploader: Option<radiance_scripting::services::sprite::SpriteUploader>,
    ) {
        *self.rendering_engine.borrow_mut() = Some(engine);
        if let (Some((state, _)), Some(uploader)) = (self.game_menu.borrow().as_ref(), uploader) {
            let menu_state = state.inner::<super::menu_state::Pal4MenuState>();
            menu_state.set_thumbnail_uploader(uploader);
            menu_state.set_loader(self.vm.borrow().vm_context.loader.clone());
        }
    }

    fn capture_save_preview(&self) -> Option<Vec<u8>> {
        if !self.can_capture_frame.get() {
            return None;
        }
        self.rendering_engine
            .borrow()
            .as_ref()?
            .borrow_mut()
            .capture_last_frame()
            .and_then(super::save_slots::encode_thumbnail)
    }

    fn refresh_debug_snapshot(&self, delta_sec: f32) {
        let bundle_ref = self.debug.borrow();
        let Some(bundle) = bundle_ref.as_ref() else {
            return;
        };

        // Exponential moving average so the FPS readout doesn't strobe
        // on jittery frames. alpha tuned to roughly half a second.
        let inst_fps = if delta_sec > 1e-4 {
            1.0 / delta_sec
        } else {
            0.0
        };
        let prev = self.fps_smoothed.get();
        let fps = if prev <= 0.0 {
            inst_fps
        } else {
            prev * 0.9 + inst_fps * 0.1
        };
        self.fps_smoothed.set(fps);

        // Throttle the *displayed* FPS / frame-time. The EMA above runs
        // every frame for accuracy, but we only republish the readout
        // every `DEBUG_METRIC_INTERVAL_SEC` so the numbers are legible.
        // Seed on the first frame so the overlay isn't blank until the
        // first interval elapses.
        if self.fps_display.get() <= 0.0 {
            self.fps_display.set(fps);
            self.dt_display.set(delta_sec);
        }
        let accum = self.debug_metric_accum.get() + delta_sec;
        if accum >= DEBUG_METRIC_INTERVAL_SEC {
            self.fps_display.set(fps);
            self.dt_display.set(delta_sec);
            self.debug_metric_accum
                .set(accum - DEBUG_METRIC_INTERVAL_SEC);
        } else {
            self.debug_metric_accum.set(accum);
        }

        // Fan the script-side overlay toggles out to the live scene
        // before we snapshot, so the next overlay frame sees the
        // result of any button press from the previous frame. Done
        // per-frame so scene reloads pick up the current state with
        // no extra wiring.
        let bsp_visible = bundle.debug_state.bsp_visible();
        let nav_mesh_visible = bundle.debug_state.nav_mesh_visible();
        let fast_forward = bundle.debug_state.fast_forward();

        let mut vm = self.vm.borrow_mut();
        let app = vm.vm_context_mut();
        app.set_bsp_visible(bsp_visible);
        app.set_nav_mesh_visible(nav_mesh_visible);
        app.set_fast_forward(fast_forward);

        let pos = app.leader_pos();
        bundle
            .debug_state
            .set_snapshot(super::pal4_debug::Pal4DebugSnapshot {
                scene_name: app.scene_name().to_string(),
                block_name: app.block_name().to_string(),
                leader_index: app.leader() as i32,
                leader_pos: [pos.x, pos.y, pos.z],
                delta_time: self.dt_display.get(),
                fps: self.fps_display.get(),
            });
    }

    fn poll_tilde(&self) -> bool {
        let vm = self.vm.borrow();
        let input = vm.vm_context.input.borrow();
        let pressed = input.get_key_state(Key::Tilde).pressed();
        let prev = self.debug_prev_tilde.get();
        self.debug_prev_tilde.set(pressed);
        pressed && !prev
    }

    /// Persist the current game state to `slot` as JSON. Snapshots the
    /// shared angelscript globals (story-plot flags) plus the leader's
    /// live position / facing and camera so a later load resumes at the
    /// same point. Scene / block / leader / player-locked already live
    /// in the session (its single source of truth — see
    /// `Pal4VmContext`), so they are persisted automatically. Negative
    /// slots are ignored by `Pal4PersistentState::save`.
    pub fn save_state(&self, slot: i32) {
        if let Err(error) = self.try_save_state(slot) {
            log::error!("Cannot save slot {slot}: {error}");
        }
    }

    pub(crate) fn try_save_state(&self, slot: i32) -> anyhow::Result<()> {
        anyhow::ensure!(
            !self.vm.borrow().vm_context.object_blend_running(),
            "wait for object opacity transitions before saving"
        );
        anyhow::ensure!(
            !self.vm.borrow().item_activation_busy(),
            "wait for the item activation controller and its callback before saving"
        );
        let menu_open = self.vm.borrow().vm_context.session().menu_tab().is_some();
        let thumbnail = if menu_open {
            None
        } else {
            Some(self.capture_save_preview())
        };
        let mut vm = self.vm.borrow_mut();
        let globals = vm.g.borrow().globals_snapshot();

        let app = vm.vm_context_mut();
        for entity in app
            .scene
            .borrow()
            .scene
            .find_entities_by_tag(super::scene::TAG_OBJECT)
        {
            app.persist_object_motion(&entity);
            app.persist_fixed_platform(&entity);
            app.persist_traversal_controller(&entity);
            app.persist_static_activation(&entity);
            app.persist_effect_activation(&entity);
            app.persist_model_activation(&entity);
        }
        let position = Some(app.leader_pos());
        let direction = Some(app.leader_direction());
        let camera = app.camera_transform();
        if let Some(thumbnail) = thumbnail {
            app.session_mut().state_mut().set_thumbnail(thumbnail);
        }

        app.session_mut()
            .try_save_runtime(slot, position, direction, camera, globals)
    }

    pub(crate) fn system_available(&self) -> bool {
        let vm = self.vm.borrow();
        vm.is_idle()
            && !vm.item_activation_busy()
            && !vm.vm_context.object_blend_running()
            && !vm.vm_context.is_player_locked()
            && !vm.vm_context.movie_playing()
            && vm.vm_context.session().menu_tab() == Some(6)
            && vm.vm_context.session().state().menu_enabled(6)
    }

    pub(crate) fn restore_menu_save(
        &self,
        state: super::states::persistent_state::Pal4PersistentState,
        slot: i32,
        next: ComRc<radiance::comdef::IDirector>,
    ) -> Option<ComRc<radiance::comdef::IDirector>> {
        use super::transition::{Pal4TransitionAction, Pal4TransitionDirector};
        if let Some(overlay) = self.loading_overlay_template() {
            self.transition_handoff.set(true);
            return Some(ComRc::from_object(Pal4TransitionDirector::new(
                overlay,
                self.vm_handle(),
                next,
                Pal4TransitionAction::RestoreMenuSave {
                    state: Box::new(state),
                    slot,
                },
                self.actor_controller_factory_template(),
            )));
        }
        let mut swap = super::transition::Pal4SceneSwap::new(
            self.vm_handle(),
            state.scene_name().to_owned(),
            state.block_name().to_owned(),
            state.sub_block_name().to_owned(),
            self.actor_controller_factory_template(),
        );
        while !swap.step().1 {}
        super::transition::finish_menu_restore(&self.vm, state, slot, swap.had_error());
        None
    }

    /// Restore game state from `slot`, reloading the saved scene and
    /// repositioning the leader synchronously. No-ops (with a log)
    /// when the slot file is missing or malformed.
    ///
    /// This is the **synchronous fallback** used by no-protosept
    /// builds (tests, headless harnesses) and the in-game number-key
    /// hotkey loader. The user-facing menu → Load Game path
    /// instead routes through [`Pal4TransitionDirector`] so the
    /// loading layout covers the synchronous `load_scene` blocking
    /// window.
    pub fn load_state(&self, slot: i32) {
        let mut vm = self.vm.borrow_mut();

        let loaded = vm.vm_context_mut().session_mut().load_slot(slot);
        let snapshot = match loaded {
            Ok(snapshot) => snapshot,
            Err(e) => {
                log::error!("Cannot load save slot {}: {}", slot, e);
                return;
            }
        };

        vm.abort_script();
        vm.vm_context_mut().dialog_box.close();
        vm.g.borrow_mut().restore_globals(&snapshot.script_globals);

        if snapshot.scene_name.is_empty() {
            log::info!("Game loaded from slot {} (no scene to restore)", slot);
            return;
        }
        // Release the mutable VM borrow before `swap_pal4_scene` —
        // it re-borrows internally to read handles + apply the
        // leader/lock fan-out.
        drop(vm);

        if let Err(err) = super::transition::swap_pal4_scene(
            &self.vm,
            &snapshot.scene_name,
            &snapshot.block_name,
            &snapshot.sub_block_name,
            self.actor_controller_factory_template(),
        ) {
            log::error!(
                "OpenPAL4Director::load_state: failed to load scene='{}' block='{}': {:?}; \
                 save-load partially restored (globals + leader applied, scene not changed)",
                snapshot.scene_name,
                snapshot.block_name,
                err
            );
            return;
        }
        let mut vm = self.vm.borrow_mut();
        Self::apply_snapshot(vm.vm_context_mut(), &snapshot);
        log::info!("Game loaded from slot {}", slot);
    }

    /// Post-`load_scene` fan-out shared by every save-load path
    /// (synchronous fallback in [`load_state`] and the asynchronous
    /// [`Pal4TransitionDirector::run_load`] path). Restores leader /
    /// position / direction / camera and re-asserts the saved
    /// player-lock state. Caller is responsible for cancelling any
    /// in-flight script via `vm.abort_script()` (it requires a
    /// `&mut ScriptVm`).
    pub(crate) fn apply_snapshot(app: &mut Pal4VmContext, snapshot: &RuntimeSnapshot) {
        app.set_leader(snapshot.leader as i32);
        if let Some(pos) = snapshot.position {
            app.set_player_pos(snapshot.leader as i32, &pos);
        }
        if let Some(dir) = snapshot.direction {
            app.player_set_direction(snapshot.leader as i32, dir);
        }
        // Restore the exact camera view last, after the scene (and
        // its fresh default camera) is in place. Older saves with
        // no camera snapshot keep the scene default.
        if let Some(camera) = &snapshot.camera {
            app.set_camera_transform(camera);
            app.persistent_state_mut()
                .set_camera_target(snapshot.camera_target);
        }
        // Re-apply the saved control-lock state to the new scene's
        // actor controller. Without this the player stays locked at
        // the app-context default (locked), since we cancelled the
        // new-game opening script that would normally unlock it.
        app.lock_player(snapshot.player_locked);
        app.persistent_state_mut()
            .set_camera_quake(snapshot.camera_quake.clone());
    }

    /// Slot-based save/load via number-key hotkeys (mirrors OpenPAL3's
    /// `test_save`): Num1-Num4 load slots 1-4, Num5-Num8 save slots
    /// 1-4. Each `pressed()` is edge-triggered so a held key fires once.
    fn poll_save_load_hotkeys(&self) {
        if self.vm.borrow().vm_context.session().camera_input_blocked() {
            return;
        }
        let (save_slot, load_slot) = {
            let vm = self.vm.borrow();
            let input = vm.vm_context.input.borrow();
            let save_slot = if input.get_key_state(Key::Num5).pressed() {
                1
            } else if input.get_key_state(Key::Num6).pressed() {
                2
            } else if input.get_key_state(Key::Num7).pressed() {
                3
            } else if input.get_key_state(Key::Num8).pressed() {
                4
            } else {
                -1
            };
            let load_slot = if input.get_key_state(Key::Num1).pressed() {
                1
            } else if input.get_key_state(Key::Num2).pressed() {
                2
            } else if input.get_key_state(Key::Num3).pressed() {
                3
            } else if input.get_key_state(Key::Num4).pressed() {
                4
            } else {
                -1
            };
            (save_slot, load_slot)
        };

        if save_slot >= 0 {
            self.save_state(save_slot);
        } else if load_slot >= 0 {
            self.load_state(load_slot);
        }
    }
}

impl IDirectorImpl for OpenPAL4Director {
    fn activate(&self) {
        self.transition_handoff.set(false);

        // Idempotent: only push the placeholder Core scene if the
        // scene stack is empty. When the transition director hands
        // control back after an in-game `giArenaLoad`, the scene
        // stack already carries the freshly loaded `Pal4Scene`
        // (load_scene pops + pushes), so a second push here would
        // shadow it with an empty scene and the world would render
        // black.
        let scene_manager = self.vm.borrow().vm_context.scene_manager.clone();
        if scene_manager.scene().is_none() {
            scene_manager.push_scene(CoreScene::create());
        }

        // Explicit new-game kick. The VM is constructed idle by
        // `create_script_vm`; this director decides at activate-time
        // whether to enqueue the opening script. Conditions:
        //   1. VM has no active context and no suspended callers
        //      (`is_idle`) — never trample a running script.
        //   2. Session reports an empty scene name — i.e. no
        //      save snapshot has populated the scene yet, so this is
        //      a brand-new playthrough rather than a resumed one.
        // The transition director's `EnterStoryFromSave` action
        // restores the snapshot (which writes `scene_name`) BEFORE
        // re-installing this director, so the second condition holds
        // only for fresh new games.
        let mut vm = self.vm.borrow_mut();
        if vm.is_idle() {
            let session_has_scene = !vm.vm_context.session().state().scene_name().is_empty();
            if !session_has_scene {
                let module = vm.vm_context.loader.load_script_module("script").unwrap();
                vm.set_function(module, 0);
            }
        }
    }

    fn update(&self, delta_sec: f32) -> Option<crosscom::ComRc<radiance::comdef::IDirector>> {
        let _timer = radiance::perf::timer("pal4.director.update_total_ns");
        #[cfg(feature = "agent")]
        let (advance, effective_dt) = self.compute_effective_dt(delta_sec);
        #[cfg(not(feature = "agent"))]
        let (advance, effective_dt) = (true, delta_sec);
        {
            let session = self.vm.borrow().vm_context.session_handle();
            let mut session = session.borrow_mut();
            session.advance_menu_input_frame();
            if advance {
                session.advance_play_time(effective_dt);
            }
        }
        let menu = self.game_menu.borrow().clone();
        if let Some((state, menu)) = menu {
            let (session, available) = {
                let vm = self.vm.borrow();
                (
                    vm.vm_context.session_handle(),
                    vm.is_idle()
                        && !vm.item_activation_busy()
                        && !vm.vm_context.is_player_locked()
                        && !vm.vm_context.movie_playing()
                        && !vm.vm_context.session().reward_busy()
                        && !vm.vm_context.session().camera_input_blocked(),
                )
            };
            {
                let mut session = session.borrow_mut();
                if session
                    .menu_tab()
                    .is_some_and(|tab| !session.state().menu_enabled(tab))
                    || (!available && !session.menu_forced() && session.menu_tab().is_some())
                {
                    session.close_menu();
                }
            }
            let menu_state_ref = state.inner::<super::menu_state::Pal4MenuState>();
            menu_state_ref.set_available(available);
            let pos = self.vm.borrow().vm_context().leader_pos();
            menu_state_ref.set_leader_world_pos(pos.x, pos.z);
            menu.tick();
            let open = session.borrow().menu_tab().is_some();
            if open != self.menu_was_open.replace(open) {
                let thumbnail = if open {
                    self.capture_save_preview()
                } else {
                    None
                };
                session.borrow_mut().state_mut().set_thumbnail(thumbnail);
            }
            let menu_state = state.inner::<super::menu_state::Pal4MenuState>();
            if let Some(new_leader) = menu_state.take_pending_leader() {
                self.vm
                    .borrow_mut()
                    .vm_context_mut()
                    .switch_leader_in_scene(new_leader);
            }
            for sound in session.borrow().take_pending_ui_sounds() {
                if let Err(err) = self.vm.borrow_mut().vm_context_mut().play_sound(sound) {
                    log::debug!("PAL4 menu UI sound '{sound}' failed: {err:#}");
                }
            }
            if session.borrow().take_pending_earth_ball() {
                let module = self.vm.borrow().vm_context.scene.borrow().module.clone();
                if let Some(module) = module {
                    if module
                        .borrow()
                        .functions
                        .iter()
                        .any(|f| f.name == "EarthBall")
                    {
                        self.vm
                            .borrow_mut()
                            .set_function_by_name2(module, "EarthBall");
                    } else {
                        log::warn!(
                            "EarthBall requested, but current scene module has no EarthBall()"
                        );
                    }
                }
            }
            menu_state.update_preview(session.borrow().menu_tab());
            if session.borrow().menu_tab().is_some() {
                self.vm.borrow_mut().vm_context_mut().update(delta_sec);
                #[cfg(feature = "agent")]
                self.end_agent_frame();
                return None;
            }
            // Do not feed the closing input into scene interaction or periodic scripts.
            if session.borrow().menu_input_blocked() {
                #[cfg(feature = "agent")]
                self.end_agent_frame();
                return None;
            }
        }
        // Agent commands were already drained this frame by the
        // app-lifetime `Pal4AgentDispatcher` in `on_updating` (which
        // runs before this `update`), so `pause` / `step` / `input` /
        // `fire_trigger` requests are already applied here. This
        // director only owns the post-VM settle (`poll_pending_fires`)
        // and the per-frame agent bookkeeping (`end_agent_frame`).

        // Decide whether this real frame actually advances the
        // simulation. Pause + zero pending steps = full freeze
        // (input bridge still ticks so a held key set just before
        // pause stays sensible; that's handled below).
        if !advance {
            #[cfg(feature = "agent")]
            self.end_agent_frame();
            return None;
        }

        // Tick motion / rotation tweens *before* the VM updates so a
        // continuation that observes `player_moving == false` this
        // frame sees the state the tween produced on the *previous*
        // frame's render. Fast-forward is read from the VM context
        // since it lives on `Pal4VmContext` (it's plot-VM-state,
        // toggled by the debug overlay).
        let motion_dt = if self.vm.borrow().vm_context.fast_forward() {
            effective_dt * MOTION_FAST_FORWARD_SCALE
        } else {
            effective_dt
        };
        self.tick_moving_entities(motion_dt);
        self.tick_rotating_entities(motion_dt);
        self.vm
            .borrow()
            .vm_context
            .scene
            .borrow()
            .advance_world_mechanisms(effective_dt);

        self.vm.borrow_mut().vm_context_mut().update(effective_dt);

        self.poll_save_load_hotkeys();

        if self.vm.borrow().is_idle() {
            // Establish the scene's default ("baseline") BGM before any
            // event/trigger script runs this block, so a cutscene's
            // `giScriptMusicPlay` still overrides it. One-shot per block
            // load; the `<SCENE>_MUSIC` config function is a pure
            // selector (no yields) and runs to completion within this
            // tick, returning the VM to idle.
            let pending_music = self
                .vm
                .borrow_mut()
                .vm_context_mut()
                .take_pending_music_eval();
            if let Some((module, fn_name)) = pending_music {
                self.vm.borrow_mut().set_function_by_name2(module, &fn_name);
            } else {
                let function =
                    radiance::perf::time("pal4.director.event_triggered_total_ns", || {
                        self.vm
                            .borrow_mut()
                            .vm_context_mut()
                            .event_triggered(effective_dt)
                    });
                if let Some(function) = function {
                    let module = self
                        .vm
                        .borrow()
                        .vm_context
                        .scene
                        .borrow()
                        .module
                        .clone()
                        .unwrap();
                    self.vm
                        .borrow_mut()
                        .set_function_by_name2(module, &function);
                }
            }
        }

        radiance::perf::time("pal4.vm.execute_total_ns", || {
            let mut vm = self.vm.borrow_mut();
            vm.tick_platform_scripts(motion_dt);
            vm.tick_timer_tasks(motion_dt);
            vm.tick_item_activations(motion_dt);
            vm.vm_context_mut().tick_object_quakes(effective_dt);
            vm.execute(effective_dt);
            vm.execute_task_scripts(effective_dt);
        });

        // Reply to any deferred `fire_trigger { wait_until_idle }`
        // calls now that the VM has had its tick this frame. Done
        // after `execute` so the settle observation sees the latest
        // VM state.
        #[cfg(feature = "agent")]
        self.poll_pending_fires();

        /*if !self.vm.borrow().vm_context().player_locked {
            self.control
                .update(scene_manager.scene().unwrap(), delta_sec)
        }*/

        #[cfg(feature = "agent")]
        self.end_agent_frame();

        // Scripted scene transition (`giArenaLoad`, `giShowWorldMap`)
        // armed `session.pending_scene_load` during `vm.execute`.
        // Hand control to a `Pal4TransitionDirector` so the loading
        // layout covers the synchronous `load_scene` blocking window;
        // it returns us back here (same ComRc) on Done so the VM
        // continuations watching the load-generation bump observe
        // the result without losing state.
        if self
            .vm
            .borrow()
            .vm_context
            .session()
            .has_pending_scene_load()
        {
            self.transition_handoff.set(true);
            return Some(super::transition::build_in_game_transition(self));
        }

        None
    }

    fn deactivate(&self) {
        self.rendered_clean_frame.set(false);
        self.can_capture_frame.set(false);
        self.menu_was_open.set(false);
        self.vm
            .borrow_mut()
            .vm_context_mut()
            .session_mut()
            .state_mut()
            .set_thumbnail(None);
        // An in-game transition handoff (`giArenaLoad` / world map) also
        // routes through `deactivate`, but the transition director hands
        // control back to *this* director, so the pending fires will still
        // settle. Only a genuine teardown (agent `new_game` / `load`, exit
        // to menu) invalidates them.
        if self.transition_handoff.get() {
            return;
        }

        // Fail any in-flight deferred `fire_trigger { wait_until_idle }`
        // replies: this director is being torn down (e.g. an agent
        // `new_game` / `load`), so their VM will never settle. Reply each
        // with a clear error instead of letting the reply channels drop
        // to a generic "channel disconnected" 500.
        #[cfg(feature = "agent")]
        let pending = std::mem::take(&mut *self.pending_fires.borrow_mut());
        #[cfg(feature = "agent")]
        for pf in pending {
            pf.env.reply(AgentResponse::err(AgentError::conflict(
                "mode changed before trigger settled",
            )));
        }

        // Nothing else to do for the agent surface: the app-lifetime
        // `Pal4AgentDispatcher` looks up the active director from the
        // `SceneManager` each frame, so once this director is no longer
        // installed the dispatcher automatically falls back to the
        // ambient (menu) command set — no flag to clear.
        //
        // Nothing to do for the session either: it is owned at app
        // lifetime by `Pal4Service` via a shared `Rc` handle. Dropping
        // this director just drops its handle clone; the session lives
        // on, so a future mode resumes the same state.
    }
}

impl IUiLayerImpl for OpenPAL4Director {
    fn render(&self, ui: ComRc<IUiHost>, dt: f32) {
        self.can_capture_frame.set(self.rendered_clean_frame.get());
        let clean = {
            let vm = self.vm.borrow();
            vm.is_idle()
                && !vm.vm_context.is_player_locked()
                && !vm.vm_context.movie_playing()
                && vm.vm_context.session().menu_tab().is_none()
                && vm.vm_context.session().reward_notice().is_none()
                && !vm.vm_context.session().reward_busy()
                && vm.vm_context.get_actdrop().current() == 0.
                && !self.debug_visible.get()
        };
        self.rendered_clean_frame.set(clean);
        {
            let vm = self.vm.borrow();
            let session = vm.vm_context.session();
            if session.world_map_open() {
                self.rendered_clean_frame.set(false);
                super::native_dialog::draw_world_map(
                    vm.vm_context.ui.ui(),
                    &vm.vm_context.loader,
                    &session,
                );
            }
            if let Some(text) = session.reward_notice() {
                super::native_dialog::draw_reward_notice(
                    vm.vm_context.ui.ui(),
                    &vm.vm_context.loader,
                    text,
                );
            }
        }
        let menu = self
            .game_menu
            .borrow()
            .as_ref()
            .map(|(_, menu)| menu.clone());
        if let Some(menu) = menu {
            menu.render(ui.clone(), dt);
        }
        if self.vm.borrow().vm_context.session().menu_tab().is_some() {
            self.rendered_clean_frame.set(false);
        }
        // Tilde edge-detect → toggle visibility. Done in Rust (rather
        // than in script) so the script overlay stays oblivious to the
        // input engine: it only needs to know "render me when called".
        if self.poll_tilde() {
            self.debug_visible.set(!self.debug_visible.get());
        }
        {
            let vm = self.vm.borrow();
            vm.vm_context.get_actdrop().draw(vm.vm_context.ui.ui());
        }

        if !self.debug_visible.get() {
            return;
        }

        self.rendered_clean_frame.set(false);
        self.refresh_debug_snapshot(dt);

        // Clone the COM handles out of the RefCell first so we drop the
        // borrow before re-entering script land (the script may call
        // back into host services that touch the director).
        let (overlay, ctx) = {
            let bundle_ref = self.debug.borrow();
            let Some(bundle) = bundle_ref.as_ref() else {
                return;
            };
            (bundle.overlay.clone(), bundle.overlay_ctx.clone())
        };
        overlay.render(ui, dt, ctx);
    }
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
    fn poll_pending_fires(&self) {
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
    fn compute_effective_dt(&self, delta_sec: f32) -> (bool, f32) {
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
    fn end_agent_frame(&self) {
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

/// Compute a `(center, half_size)` bounding pair for an EVF event's
/// trigger volume by AABB-ing the vertex centers. Mirrors the engine's
/// own "skip if not 4 or 8 vertices" rule for ray-caster construction
/// (the bounds are still returned even for `other` shapes so an agent
/// can see the raw data — it just won't be collidable).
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
