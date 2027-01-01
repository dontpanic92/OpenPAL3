use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

#[cfg(feature = "agent")]
use agent_server::protocol::{AgentError, AgentResponse};
use crosscom::ComRc;
use radiance::comdef::{IEntityExt, ISceneExt, IUiHost, IUiLayerImpl};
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

#[cfg(feature = "agent")]
use super::agent::{Pal4AgentBridge, PendingFire};
use super::{
    asset_loader::AssetLoader,
    comdef::IPal4LoadingOverlay,
    comdef::pal4_debug::{IPal4DebugContext, IPal4DebugOverlay},
    menu_preview::PreviewSource,
    pal4_debug::Pal4DebugState,
    scene::Pal4Scene,
    scripting::create_script_vm,
    session::{Pal4Session, RuntimeSnapshot},
    vm_context::{
        ActorId, MOTION_FAST_FORWARD_SCALE, MovingEntity, Pal4VmContext, RotatingEntity,
        RotationKey,
    },
};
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
    pub(super) vm: Rc<RefCell<ScriptVm<Pal4VmContext>>>,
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
    pub(super) agent: RefCell<Option<Rc<Pal4AgentBridge>>>,

    /// In-flight `fire_trigger { wait_until_idle: true }` requests
    /// whose dispatcher took ownership of the [`AgentEnvelope`] and
    /// will reply once the VM settles (or the configured timeout
    /// elapses). Polled once per `update` after the VM has ticked.
    /// Always empty when no agent bridge is installed.
    #[cfg(feature = "agent")]
    pub(super) pending_fires: RefCell<Vec<PendingFire>>,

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
    rotating_entities: Rc<RefCell<HashMap<RotationKey, RotatingEntity>>>,
}

/// How often the debug overlay republishes the FPS / frame-time
/// readouts. Tuned so the numbers are readable rather than strobing.
const DEBUG_METRIC_INTERVAL_SEC: f32 = 0.5;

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
        if let Some((state, _)) = self.game_menu.borrow().as_ref() {
            state
                .inner::<super::menu_state::Pal4MenuState>()
                .ui_inspection
                .borrow_mut()
                .get_or_insert_default();
        }
    }

    #[cfg(feature = "agent")]
    pub(super) fn agent_ui_command(
        &self,
        command: agent_server::AgentCommand,
    ) -> agent_server::AgentResponse {
        use agent_server::{AgentError, AgentResponse};
        if let Some(window) = self
            .vm
            .borrow_mut()
            .vm_context
            .trade
            .as_mut()
            .filter(|window| !window.closed())
        {
            return window.inspect_command(command);
        }
        let menu = self.game_menu.borrow();
        let Some((state, _)) = menu.as_ref() else {
            return AgentResponse::err(AgentError::conflict("PAL4 menu is not available"));
        };
        let mut inspection = state
            .inner::<super::menu_state::Pal4MenuState>()
            .ui_inspection
            .borrow_mut();
        let Some(inspection) = inspection.as_mut() else {
            return AgentResponse::err(AgentError::conflict("PAL4 UI inspection is unavailable"));
        };
        inspection.dispatch(
            command,
            state.active_tab(),
            state.portable_save_active(),
            state.field_save_active(),
        )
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

    /// Advances player routes and fallback tweens, then publishes idle
    /// for completed movements. Called before `vm.execute` so
    /// movement waiters see this frame's completion.
    fn tick_moving_entities(&self, delta_sec: f32) {
        use super::{actor::Pal4ActorAnimationController, scene::actor_animation_controller};
        let mut entities = std::mem::take(&mut *self.moving_entities.borrow_mut());
        let mut to_remove = Vec::new();
        {
            let scene = self.scene.borrow();
            for (id, entity) in &mut entities {
                if !entity.ticks_in_world() && entity.advance_director_move(delta_sec, &scene) {
                    to_remove.push(id.clone());
                }
            }
        }

        let finished: Vec<_> = to_remove
            .into_iter()
            .filter_map(|id| entities.remove(&id).map(|movement| (id, movement)))
            .collect();
        // Write the still-moving entries back BEFORE calling into the
        // VM context for the completion animation hooks (they
        // can inspect the updated movement registry).
        *self.moving_entities.borrow_mut() = entities;

        for (id, movement) in finished {
            if self
                .vm
                .borrow()
                .vm_context()
                .has_end_move_waiter(&id, &movement.entity)
            {
                continue;
            }
            match id {
                ActorId::Player(player) => {
                    if let Some(controller) = actor_animation_controller(&movement.entity)
                        && let Err(error) = controller
                            .inner::<Pal4ActorAnimationController>()
                            .play_script_ground_idle()
                    {
                        log::warn!(
                            "PAL4 scripted party move: slot {player} has no usable C01 or Z01: {error:#}"
                        );
                    }
                }
                ActorId::Npc(name) => {
                    self.vm
                        .borrow_mut()
                        .vm_context_mut()
                        .npc_play_animation(&name, super::actor::Pal4ActorAnimation::Idle);
                }
            }
        }
    }

    /// Per-frame yaw-rotation tween tick. Same structure as
    /// [`tick_moving_entities`].
    fn tick_rotating_entities(&self, delta_sec: f32) {
        if self.rotating_entities.borrow().is_empty() {
            return;
        }

        let entities = std::mem::take(&mut *self.rotating_entities.borrow_mut());
        let mut kept = HashMap::new();

        for (id, mut rot) in entities.into_iter() {
            if rot
                .tick_yaw_arc(delta_sec)
                .or_else(|| rot.tick_facing(delta_sec))
                == Some(false)
            {
                kept.insert(id, rot);
            }
        }

        *self.rotating_entities.borrow_mut() = kept;
    }

    /// Install the native debug overlay. Idempotent —
    /// passing a new bundle replaces the previous one. Safe to call
    /// after construction but before the engine starts pumping
    /// `render`.
    pub fn set_debug_bundle(&self, bundle: Pal4DebugBundle) {
        *self.debug.borrow_mut() = Some(bundle);
    }

    /// Install the native `IPal4ActorController` factory template.
    /// Threaded into each subsequent scene swap so freshly loaded
    /// scenes attach the same native controller. Idempotent; the
    /// last call wins.
    pub fn set_actor_controller_factory(&self, factory: ComRc<super::comdef::IPal4ScriptFactory>) {
        let (session, input, random, audio_mix) = {
            let vm = self.vm.borrow();
            (
                vm.vm_context.session_handle(),
                vm.vm_context.input.clone(),
                vm.vm_context.loader.crt_random(),
                vm.vm_context.loader.audio_mix(),
            )
        };
        let state =
            super::menu_state::Pal4MenuState::create_with_audio(session.clone(), random, audio_mix);
        state
            .inner::<super::menu_state::Pal4MenuState>()
            .bind_minimap_scene(Rc::downgrade(&self.scene));
        let input = radiance_scripting::services::input::InputService::create(input);
        let menu = factory.make_pal4_game_menu(state.clone(), input);
        #[cfg(feature = "agent")]
        if self.agent.borrow().is_some() || super::agent_ui_inspection::local_inspector_enabled() {
            state
                .inner::<super::menu_state::Pal4MenuState>()
                .ui_inspection
                .borrow_mut()
                .get_or_insert_default();
        }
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
        bundle.debug_state.publish_control_mode(app.control_mode());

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
            app.persist_flag_activation(&entity);
            app.persist_timer_activation(&entity);
            app.persist_model_activation(&entity);
        }
        let position = app.leader_pos();
        if slot >= 0
            && let Some((state, _)) = self.game_menu.borrow().as_ref()
        {
            state
                .inner::<super::menu_state::Pal4MenuState>()
                .set_leader_world_pos(position.x, position.z);
        }
        let direction = Some(app.leader_direction());
        let camera = app.camera_transform();
        if let Some(thumbnail) = thumbnail {
            app.session_mut().state_mut().set_thumbnail(thumbnail);
        }

        app.session_mut()
            .try_save_runtime(slot, Some(position), direction, camera, globals)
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
        vm.vm_context_mut().reset_script_music_state();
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
            false,
            false,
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
        app.session().setup_field_minimap(app.loader.vfs());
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
            // Scene components still tick on the restore frame. Let the
            // story director resume follow on its next update.
            if let Some(game) = app.scene.borrow().game_context.as_ref() {
                game.inner::<super::game_context::Pal4GameContext>()
                    .set_camera_tick_delta(0.);
            }
        }
        // Re-apply the saved control-lock state to the new scene's
        // actor controller. Without this the player stays locked at
        // the app-context default (locked), since we cancelled the
        // new-game opening script that would normally unlock it.
        app.lock_player(snapshot.player_locked);
        app.scene.borrow().reset_keyboard_walk();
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
        let was_handoff = self.transition_handoff.replace(false);

        // Restore or silence pre-combat adventure BGM when returning from a
        // director handoff (`pal4_dump.exe` `0x0050f792`). On a non-story
        // defeat heading to the Start Menu, stop BGM instead of resuming it.
        if was_handoff {
            let mut vm = self.vm.borrow_mut();
            if vm.vm_context.session().has_pending_game_over_title() {
                vm.vm_context.stop_bgm();
            } else {
                vm.vm_context.resume_bgm();
            }
        }

        // Apply post-battle field monster hide / flee-cooldown when
        // returning from a field monster encounter (including chained groups).
        let completed_monsters = self
            .vm
            .borrow()
            .vm_context
            .session()
            .take_completed_encounter_monsters();
        if let Some((monster_names, outcome)) = completed_monsters {
            let mut scene = self.scene.borrow_mut();
            for name in &monster_names {
                scene.apply_encounter_result(name, outcome);
            }
        }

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
        let field_skill_requested = advance
            && self
                .vm
                .borrow()
                .vm_context
                .session()
                .take_pending_field_skill();
        let field_signpost_requested = advance
            && self
                .vm
                .borrow()
                .vm_context
                .session()
                .take_pending_field_signpost();
        if advance && self.vm.borrow_mut().vm_context.poll_final_movie() {
            #[cfg(feature = "agent")]
            self.end_agent_frame();
            return None;
        }
        // Scene components still get a render tick when the story clock is paused.
        // Leaps and cameras use the step clock; a camera run owns only the camera.
        {
            let vm = self.vm.borrow();
            let context = vm.vm_context();
            if let Some(game) = context.scene.borrow().game_context.as_ref() {
                let game = game.inner::<super::game_context::Pal4GameContext>();
                let field_advance = advance && !context.puzzle_open();
                let dt = if field_advance { effective_dt } else { 0. };
                game.set_field_tick_delta(field_advance, effective_dt);
                game.set_camera_tick_delta(if context.camera_running() { 0. } else { dt });
            }
        }
        {
            let session = self.vm.borrow().vm_context.session_handle();
            let mut session = session.borrow_mut();
            session.advance_menu_input_frame();
            if advance {
                session.advance_play_time(effective_dt);
            }
        }
        self.vm.borrow().vm_context.sync_camera_render_settings();
        let puzzle_owned_frame = {
            let mut vm = self.vm.borrow_mut();
            if let Some(board) = vm
                .vm_context
                .puzzle
                .as_mut()
                .filter(|board| !board.closed())
            {
                if advance {
                    board.tick(effective_dt);
                }
                true
            } else {
                false
            }
        };
        if puzzle_owned_frame {
            #[cfg(feature = "agent")]
            self.end_agent_frame();
            return None;
        }
        let trade_preview = self
            .vm
            .borrow()
            .vm_context
            .trade
            .as_ref()
            .filter(|window| !window.closed())
            .map(|window| window.smith_active().then_some(PreviewSource::ShopSmith));
        if let Some(preview) = trade_preview {
            // Trade bypasses main-menu update but still owns the render target lifecycle.
            if let Some((state, _)) = self.game_menu.borrow().as_ref() {
                state
                    .inner::<super::menu_state::Pal4MenuState>()
                    .update_preview(preview);
            }
            #[cfg(feature = "agent")]
            self.end_agent_frame();
            return None;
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
                        && !vm.vm_context.session().repeat_touch_open()
                        && !vm.vm_context.session().camera_input_blocked(),
                )
            };
            {
                let mut session = session.borrow_mut();
                if (!session.field_save_active()
                    && session
                        .menu_tab()
                        .is_some_and(|tab| !session.open_menu_grant_allows(tab)))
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
            if session.borrow().take_field_save_cue() {
                let vm = self.vm.borrow();
                let context = vm.vm_context();
                context.scene.borrow().play_script_effect(
                    &context.loader,
                    "H_XS027",
                    1,
                    context.leader_pos(),
                );
            }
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
            menu_state.update_preview(session.borrow().menu_tab().map(PreviewSource::MenuTab));
            if session.borrow().menu_tab().is_some() {
                self.vm
                    .borrow_mut()
                    .update_world(delta_sec, delta_sec, false);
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
        // continuation that observes movement completion this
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
            .borrow_mut()
            .vm_context_mut()
            .tick_timed_actor_positions(motion_dt);

        self.poll_save_load_hotkeys();

        // palScriptExe resumes existing scripts before the scene's GOB and
        // EFT updates. GOB task callbacks queued below wait for the next tick.
        let (can_start_scene_script, script_present) = {
            let mut vm = self.vm.borrow_mut();
            vm.vm_context_mut().poll_npc_ground_moves();
            vm.vm_context_mut().tick_end_move_waiters();
            vm.vm_context_mut().poll_retained_object_cycle_tasks();
            vm.queue_pending_scene_events();
            let was_idle = vm.is_idle();
            let selected = !was_idle
                && radiance::perf::time("pal4.vm.execute_total_ns", || {
                    vm.execute_script_tick(effective_dt)
                });
            if vm.vm_context.final_movie_pending() {
                drop(vm);
                #[cfg(feature = "agent")]
                self.end_agent_frame();
                return None;
            }
            if vm.vm_context.puzzle_open() {
                if let Some(game) = vm.vm_context.scene.borrow().game_context.as_ref() {
                    let context = game.inner::<super::game_context::Pal4GameContext>();
                    context.set_field_tick_delta(false, 0.);
                    context.set_camera_tick_delta(0.);
                }
                drop(vm);
                #[cfg(feature = "agent")]
                self.end_agent_frame();
                return None;
            }

            let script_present = selected || !vm.is_idle();
            let expired = vm
                .vm_context
                .session()
                .ui_timer()
                .tick(effective_dt)
                .map(str::to_owned);
            if let Some(function) = expired {
                super::scripting::queue_ui_timer_callback(&mut vm, &function);
            }
            // TimeScript runs after the VM tick and queues its function for
            // the next tick, rather than executing it in this frame.
            if let Some(function) = vm
                .vm_context_mut()
                .poll_time_script(effective_dt, script_present)
            {
                let module = vm.vm_context.scene.borrow().module.clone();
                if !module.is_some_and(|module| vm.queue_time_script(module, &function)) {
                    log::warn!("PAL4 TimeScript: callback {function:?} not found in current scene");
                }
            }
            (was_idle && vm.is_idle(), script_present)
        };

        self.vm
            .borrow()
            .vm_context
            .scene
            .borrow()
            .advance_world_mechanisms(effective_dt);

        // GOB-to-party boundary (0x00519941): run PAL4's cursor-claim and
        // Ctrl-peek arbitration using the renderer-confirmed scene raster
        // and the live camera pose at GOB-pass exit, before NPC/EFT/party updates.
        let mut gob_boundary_claimed = false;
        if can_start_scene_script && !script_present {
            let confirmed_raster = self
                .rendering_engine
                .borrow()
                .as_ref()
                .and_then(|re| re.borrow().confirmed_scene_extent());
            let boundary_function = {
                let mut vm = self.vm.borrow_mut();
                let ctx = vm.vm_context_mut();
                if let Some(action) =
                    ctx.run_gob_to_party_field_claim(confirmed_raster, effective_dt)
                {
                    gob_boundary_claimed = true;
                    vm.execute_field_interaction(action)
                } else {
                    None
                }
            };
            if let Some(function) = boundary_function {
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

        self.vm
            .borrow_mut()
            .update_world(effective_dt, motion_dt, script_present);

        if can_start_scene_script && !gob_boundary_claimed {
            let function = radiance::perf::time("pal4.director.event_triggered_total_ns", || {
                let mut vm = self.vm.borrow_mut();
                vm.vm_context()
                    .select_scene_interaction()
                    .and_then(|action| vm.execute_field_interaction(action))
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

        radiance::perf::time("pal4.vm.execute_total_ns", || {
            let mut vm = self.vm.borrow_mut();
            let pending_scripts = vm.vm_context_mut().take_pending_task_scripts();
            if !pending_scripts.is_empty() {
                let module = vm.vm_context().scene.borrow().module.clone();
                if let Some(module) = module {
                    for script in pending_scripts {
                        vm.start_task_script(module.clone(), &script);
                    }
                }
            }
            vm.vm_context_mut().tick_object_quakes(effective_dt);
            if can_start_scene_script {
                vm.execute(effective_dt);
            }
            vm.publish_active_scene_events();
        });

        {
            let vm = self.vm.borrow();
            let context = vm.vm_context();
            if context.camera_running()
                && let Some(game) = context.scene.borrow().game_context.as_ref()
            {
                game.inner::<super::game_context::Pal4GameContext>()
                    .set_camera_tick_delta(0.);
            }
        }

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

        // Arena monster updates do not wait for the script executor to go idle.
        if advance {
            let (can_pursue, can_use_field_action, leader_pos, leader_forward, catalog) = {
                let vm = self.vm.borrow();
                let ctx = &vm.vm_context;
                let session = ctx.session();
                let free_control = !session.player_input_blocked()
                    && !session.state().player_locked()
                    && !session.has_pending_scene_load()
                    && !session.has_pending_battle();
                let scene = self.scene.borrow();
                let leader = session.state().leader();
                let leader_tf = scene.get_player(leader).transform();
                let leader_tf_ref = leader_tf.borrow();
                let leader_pos = leader_tf_ref.position();
                let leader_mat = leader_tf_ref.matrix();
                let leader_forward = Some(super::scene::actor_forward(leader_mat));
                let catalog = ctx.loader.combat_catalog().ok();
                (
                    free_control && !scene.waiting_for_arena_ready,
                    free_control && vm.is_idle(),
                    leader_pos,
                    leader_forward,
                    catalog,
                )
            };
            let mut scene = self.scene.borrow_mut();
            if field_skill_requested && can_use_field_action {
                let mut vm = self.vm.borrow_mut();
                let ctx = &mut vm.vm_context;
                let sound = {
                    let mut session = ctx.session_mut();
                    scene.use_field_skill_with_presentation(&mut session, &ctx.loader, leader_pos)
                };
                if let Some(sound) = sound
                    && let Err(error) = ctx.play_sound(sound)
                {
                    log::warn!("PAL4 field skill: could not play {sound}: {error:#}");
                }
            }
            if field_signpost_requested && can_use_field_action {
                let vm = self.vm.borrow();
                let ctx = &vm.vm_context;
                scene.place_field_signpost(&ctx.session(), &ctx.loader, leader_pos);
            }
            if let Some(req) = scene.update_field_monsters(
                effective_dt,
                leader_pos,
                leader_forward,
                can_pursue,
                catalog.as_deref(),
            ) {
                self.vm.borrow().vm_context.session().request_battle(req);
            }
        }

        // Scripted `giStartCombat`, field monster encounter, or agent
        // `/v1/combat/start` armed `session.pending_battle`. Hand control
        // to `Pal4BattleDirector`, keeping `self` alive as its return
        // director and keeping the world scene on `scene_manager`'s stack.
        let pending_battle = self.vm.borrow().vm_context.session().take_pending_battle();
        if let Some(request) = pending_battle {
            self.transition_handoff.set(true);
            // Hide exploration HUD (minimap + portrait) immediately so it cannot bleed
            // through on the first frame of combat before the next UI tick.
            if let Some((state, _)) = self.game_menu.borrow().as_ref() {
                state
                    .inner::<super::menu_state::Pal4MenuState>()
                    .set_available(false);
            }
            let (loader, scene_manager, input, audio, session, ui) = {
                let vm = self.vm.borrow();
                let ctx = &vm.vm_context;
                (
                    ctx.loader.clone(),
                    ctx.scene_manager.clone(),
                    ctx.input.clone(),
                    ctx.audio_engine.clone(),
                    ctx.session_handle(),
                    ctx.ui.clone(),
                )
            };
            let return_director = ComRc::<radiance::comdef::IDirector>::from_self(self);
            let vm = self.vm.clone();
            let battle = super::combat::Pal4BattleDirector::new(
                loader,
                scene_manager,
                input,
                audio,
                session,
                return_director,
                request,
            )
            .with_field_entry(self.scene.clone(), Some(ui), move || {
                vm.borrow_mut().vm_context_mut().pause_bgm();
            });
            #[cfg(feature = "agent")]
            if self.agent.borrow().is_some()
                || super::agent_ui_inspection::local_inspector_enabled()
            {
                battle.enable_ui_inspection();
            }
            return Some(ComRc::<radiance::comdef::IDirector>::from_object(battle));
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

#[cfg(all(test, target_os = "windows"))]
mod tests {
    use super::*;
    use crate::compat::rw::deferred::{
        RwDeferredEntityExt, RwDeferredSceneExt, deferred_atomic_geometry,
        deferred_atomic_order_readback,
    };
    use crate::openpal4::object_blend::tests::Factory;
    use crate::scripting::angelscript::{ContinuationState, GlobalFunctionState};
    use radiance::{
        application::Platform,
        audio::SoftwareAudioEngine,
        input::CoreInputEngine,
        math::Vec3,
        scene::{CoreEntity, DefaultSceneManager},
    };

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn original_q09y_headless_story_reaches_the_night_shot() {
        q09y_headless_night_shot(false);
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn original_q09y_headless_routed_story_reaches_the_night_shot() {
        q09y_headless_night_shot(true);
    }

    fn q09y_headless_night_shot(routed: bool) {
        let root = std::env::var("PAL4_ASSET_ROOT").unwrap();
        let mut platform = Platform::new();
        let input = CoreInputEngine::new(&mut platform);
        let factory = Rc::new(Factory::default());
        let audio = Rc::new(SoftwareAudioEngine::new_headless(44100));
        let loader = AssetLoader::new(
            factory.clone(),
            audio.clone(),
            input.clone(),
            packfs::init_virtual_fs(&root, None),
        );
        let controller_factory = routed.then(|| {
            super::super::game_menu::Pal4NativeFactory::create(
                Rc::new(|_| None),
                Rc::new(|path| panic!("unexpected title transition to {path}")),
            )
        });
        let mut field = Pal4Scene::load(
            &loader,
            input.clone(),
            "Q09",
            "Q09Y",
            "Q09Y",
            controller_factory.as_ref(),
        )
        .unwrap();
        assert_eq!(field.npc_floor.is_some(), routed);
        field.waiting_for_arena_ready = true;
        super::super::scene::FieldCameraClip::default().project(&field);
        field.scene.camera_mut().set_aspect(4. / 3.);
        let module = field.module.clone().unwrap();
        let scene_manager = ComRc::<ISceneManager>::from_object(DefaultSceneManager::new());
        scene_manager.push_scene(field.scene.clone());
        let session = Rc::new(RefCell::new(Pal4Session::new()));
        session
            .borrow_mut()
            .state_mut()
            .set_scene("Q09".into(), "Q09Y".into());
        let director = OpenPAL4Director::new(
            factory.clone(),
            loader,
            scene_manager.clone(),
            Rc::new(UiManager::new(&mut platform)),
            input,
            audio,
            Rc::new(TaskManager::new()),
            session,
        );
        *director.scene.borrow_mut() = field;
        let after_movie = Rc::new(Cell::new(false));
        let launched = Rc::new(Cell::new(false));
        let frame = Rc::new(Cell::new(0));
        let movie_start = Rc::new(Cell::new(None));

        fn string(vm: &ScriptVm<Pal4VmContext>, handle: u32) -> String {
            vm.get_object(vm.resolve_object_index(handle).unwrap())
                .unwrap()
                .clone()
        }

        {
            let mut vm = director.vm.borrow_mut();
            let mut globals = vm.g.borrow_mut();
            for binding in &mut globals.functions {
                match binding.name.as_str() {
                    "giTalk" => {
                        binding.func = Box::new(|_, vm| {
                            let text = vm.stack_pop::<u32>();
                            assert!(!string(vm, text).is_empty());
                            if vm.stack_peek::<u32>().is_some_and(|handle| {
                                vm.get_object(handle as usize)
                                    .is_some_and(|name| name.len() == 5 && name.starts_with('4'))
                            }) {
                                vm.stack_pop::<u32>();
                            }
                            let mut polls = 0;
                            GlobalFunctionState::Yield(Box::new(move |_, _| {
                                polls += 1;
                                if polls == 3 {
                                    ContinuationState::Completed
                                } else {
                                    ContinuationState::Loop
                                }
                            }))
                        });
                    }
                    "giPlayMovie" => {
                        let after_movie = after_movie.clone();
                        let frame = frame.clone();
                        let movie_start = movie_start.clone();
                        binding.func = Box::new(move |_, vm| {
                            let movie = vm.stack_pop::<u32>();
                            assert_eq!(string(vm, movie).to_ascii_lowercase(), "9k.bik");
                            movie_start.set(Some(frame.get()));
                            let mut polls = 0;
                            let after_movie = after_movie.clone();
                            GlobalFunctionState::Yield(Box::new(move |_, _| {
                                polls += 1;
                                if polls == 3098 {
                                    after_movie.set(true);
                                    ContinuationState::Completed
                                } else {
                                    ContinuationState::Loop
                                }
                            }))
                        });
                    }
                    "giCameraRunSingle" => {
                        let after_movie = after_movie.clone();
                        let launched = launched.clone();
                        let original =
                            std::mem::replace(&mut binding.func, Box::new(|_, _| unreachable!()));
                        binding.func = Box::new(move |name, vm| {
                            if after_movie.get()
                                && vm
                                    .stack_peek::<u32>()
                                    .is_some_and(|id| string(vm, id) == "001")
                            {
                                launched.set(true);
                            }
                            original(name, vm)
                        });
                    }
                    _ => {}
                }
            }
            drop(globals);
            vm.set_function_by_name2(module, "func2005");
            // Same post-arena-load entry and operand-stack depth as the retail trace.
            vm.set_test_pc(0x22);
            for _ in 0..3 {
                vm.stack_push(0u32);
            }
        }

        let dt = 1. / 60.;
        let mut launch_tick = None;
        let trace_prefix = std::env::var_os("PAL4_TRACE_Q09Y_PREFIX").is_some();
        let trace_walk = std::env::var_os("PAL4_TRACE_Q09Y_WALK").is_some();
        let mut previously_moving = [false; 2];
        let mut previous_pc = None;
        let mut npc_end_action_ticks = [0_u32; 2];
        let mut walk_wait_start = None;
        let mut walk_arrival = None;
        let mut walk_wait_end = None;
        let mut turn_wait_ticks = [0_u32; 2];
        let mut immediate_end_ticks = [0_u32; 2];
        let mut immediate_camera_stop_ticks = [0_u32; 2];
        for tick in 1..=12_000 {
            frame.set(tick);
            director.tick_moving_entities(dt);
            director.tick_rotating_entities(dt);
            let mut vm = director.vm.borrow_mut();
            vm.vm_context_mut().tick_end_move_waiters();
            vm.queue_pending_scene_events();
            assert!(
                vm.execute_script_tick(dt),
                "script ended before shot 001 at tick {tick}"
            );
            let pc = vm.test_pc();
            match pc {
                Some(0x088c) => npc_end_action_ticks[0] += 1,
                Some(0x108a) => npc_end_action_ticks[1] += 1,
                Some(0x05e6) => turn_wait_ticks[0] += 1,
                Some(0x06b2) => turn_wait_ticks[1] += 1,
                Some(0x1408) => immediate_end_ticks[0] += 1,
                Some(0x1a06) => immediate_end_ticks[1] += 1,
                Some(0x13e4) => immediate_camera_stop_ticks[0] += 1,
                Some(0x19e2) => immediate_camera_stop_ticks[1] += 1,
                _ => {}
            }
            if trace_prefix && movie_start.get().is_none() && pc != previous_pc {
                if let Some(pc) = pc {
                    eprintln!("Q09Y PREFIX {tick} {pc}");
                }
                previous_pc = pc;
            }
            director.scene.borrow().advance_world_mechanisms(dt);
            let started = trace_walk
                .then(|| ["MN001", "MN002"].map(|name| vm.vm_context_mut().npc_moving(name)));
            vm.update_world(dt, dt, true);
            if let Some(started) = started
                && (started.into_iter().any(|active| active)
                    || previously_moving.into_iter().any(|active| active))
            {
                for (i, name) in ["MN001", "MN002"].into_iter().enumerate() {
                    let active = vm.vm_context_mut().npc_moving(name);
                    if started[i] || previously_moving[i] {
                        let npc = director.scene.borrow().get_npc(name).unwrap();
                        let p = npc.transform().borrow().position();
                        eprintln!(
                            "Q09Y ROUTE {tick} {pc:?} {name} {} {} {} {} {} {}",
                            previously_moving[i] as u8,
                            started[i] as u8,
                            active as u8,
                            p.x,
                            p.y,
                            p.z
                        );
                    }
                    previously_moving[i] = active;
                }
            }
            if pc == Some(0x0578) {
                walk_wait_start.get_or_insert(tick);
            } else if pc == Some(0x058a) {
                walk_wait_end.get_or_insert(tick);
            }
            if (trace_walk && (17..=230).contains(&tick))
                || (walk_wait_start.is_some() && walk_arrival.is_none())
            {
                let npc = director.scene.borrow().get_npc("MN001").unwrap();
                let pos = npc.transform().borrow().position();
                if trace_walk {
                    eprintln!("Q09Y WALK {tick} {pc:?} {pos:?}");
                }
                if pos.x == -49.6717 && pos.z == -1424.1523 {
                    walk_arrival.get_or_insert(tick);
                }
            }
            scene_manager.update(dt);
            if launched.get() {
                launch_tick = Some(tick);
                break;
            }
        }
        let tick = launch_tick.expect("Q09Y did not reach shot 001");
        if trace_walk {
            eprintln!(
                "Q09Y BOUNDARIES {:?} {tick} {:?} {turn_wait_ticks:?} {npc_end_action_ticks:?} {immediate_end_ticks:?}",
                movie_start.get(),
                (walk_wait_start, walk_arrival, walk_wait_end)
            );
        }
        assert_eq!(movie_start.get(), Some(2346));
        assert_eq!(tick, 5484);
        assert_eq!(turn_wait_ticks, [2, 3]);
        assert_eq!(immediate_end_ticks, [3, 3]);
        assert_eq!(immediate_camera_stop_ticks, [0, 0]);
        let walk_wait = walk_wait_end.unwrap() - walk_wait_start.unwrap();
        if routed {
            assert_eq!(walk_arrival, Some(211), "MN001 routed arrival");
            assert_eq!(walk_wait, 187, "MN001 routed wait");
        }
        assert!(
            (186..=187).contains(&walk_wait),
            "MN001 walk wait: {walk_wait}"
        );
        assert_eq!(walk_wait_end.unwrap() - walk_arrival.unwrap(), 2);
        for (port, retail) in npc_end_action_ticks.into_iter().zip([170, 113]) {
            assert!(
                port.abs_diff(retail) <= 1,
                "NPC action wait: {port} vs {retail}"
            );
        }
        let field = director.scene.borrow();
        let eye = director.vm.borrow().vm_context.camera_position();
        assert!(Vec3::sub(&eye, &Vec3::new(2036.9358, 698.8828, -1311.958)).norm() < 0.01);
        for name in ["MN001", "MN002"] {
            assert!(!field.get_npc(name).unwrap().visible(), "{name}");
        }
        for slot in 0..4 {
            assert!(field.get_player(slot).visible(), "party slot {slot}");
        }
        let mut npcs: Vec<_> = field
            .npcs()
            .into_iter()
            .filter(|npc| npc.visible())
            .map(|npc| npc.name())
            .collect();
        npcs.sort();
        let scene = &field.scene;
        let camera = scene.camera();
        assert_eq!(camera.near_clip(), 5.);
        assert!((camera.far_clip() - 11278.177).abs() < 0.01);
        let core = scene.inner::<CoreScene>();
        let projection = camera.projection_matrix();
        assert!((projection[0][0].recip() - 0.5).abs() < 1e-6);
        assert!((projection[1][1].recip() - 0.375).abs() < 1e-6);
        core.sync_deferred_frames();
        let trace_atomics = std::env::var_os("PAL4_TRACE_Q09Y_ATOMICS").is_some();
        let mut atomics = 0;
        let mut geometric = 0;
        let mut admitted = 0;
        let mut keyed = 0;
        let mut groups = std::collections::BTreeMap::new();
        let mut queue = Vec::new();
        let trace_procedural = std::env::var_os("PAL4_TRACE_Q09Y_PROCEDURAL").is_some();
        let mut procedural = Vec::new();
        for entity in core.visible_entities() {
            let Some(rendering) = entity.get_rendering_component() else {
                continue;
            };
            let Some(((pass, order), local)) = entity.inner::<CoreEntity>().deferred_atomic()
            else {
                if trace_procedural {
                    for (i, object) in rendering.render_objects().iter().enumerate() {
                        if let Some(material) = factory.eft_material(object) {
                            procedural.push((
                                rendering.transparent_order(i),
                                entity.name(),
                                material,
                            ));
                        }
                    }
                }
                continue;
            };
            atomics += 1;
            let world = entity.world_transform();
            let (sphere, in_frustum, in_range, sector, distance) = deferred_atomic_geometry(
                core,
                &camera,
                world.matrix(),
                local,
                entity.inner::<CoreEntity>().deferred_clip_distance(),
            )
            .expect("invalid world atomic sphere");
            let visible = in_frustum && in_range;
            geometric += usize::from(in_frustum);
            let sync = entity.inner::<CoreEntity>().deferred_atomic_sync_key();
            if trace_atomics {
                eprintln!(
                    "Q09Y atomic {pass} {order} {visible} {sector:?} {sync:?} {:08x} {:?} {} {:?}",
                    distance.to_bits(),
                    sphere.center,
                    sphere.radius,
                    entity.name()
                );
            }
            if visible {
                admitted += 1;
                if sector.is_some()
                    && sync.is_some()
                    && entity
                        .inner::<CoreEntity>()
                        .deferred_queue_owner()
                        .is_some()
                {
                    keyed += 1;
                }
                *groups.entry(pass).or_insert(0) += 1;
                queue.push((entity, sector, distance));
            }
        }
        procedural.sort_by_key(|row| row.0);
        for (order, entity, material) in procedural {
            eprintln!(
                "Q09Y procedural {order:?} {entity} {:?} {:?} {:?} {:?} {} {:?}",
                material.program(),
                material.blend(),
                material.depth(),
                material.cull(),
                material.params().alpha_ref,
                material
                    .textures()
                    .iter()
                    .map(|t| t.name())
                    .collect::<Vec<_>>(),
            );
        }
        assert_eq!((atomics, geometric, admitted), (1065, 688, 80));
        assert_eq!(
            npcs,
            [
                "4001", "4006", "4008", "4009", "4010", "4013", "4014", "40161", "4018", "4019",
                "4021", "4022", "4023", "4024", "4027", "4031", "4032", "4033", "4034", "4035",
                "4036", "4100", "4101", "4102", "4103", "4104", "4105", "5001", "5002", "5004",
            ]
        );
        assert_eq!(groups.len(), 1);
        assert!(queue.iter().all(|(entity, sector, _)| {
            sector.is_some()
                && entity
                    .inner::<CoreEntity>()
                    .deferred_atomic_sync_key()
                    .is_some()
        }));
        let [live, control] = deferred_atomic_order_readback(&queue);
        assert_eq!(keyed, 80);
        let mut enqueue: Vec<_> = (0..queue.len()).collect();
        enqueue.sort_by_key(|&index| {
            let (entity, sector, _) = &queue[index];
            (
                sector.unwrap(),
                std::cmp::Reverse(
                    entity
                        .inner::<CoreEntity>()
                        .deferred_atomic_sync_key()
                        .unwrap(),
                ),
            )
        });
        if routed {
            let sources = field.test_field_deferred_atomic_sources();
            let expected: Vec<_> = [
                "effect058",
                "effect055",
                "effect056",
                "effect092",
                "effect095",
            ]
            .into_iter()
            .flat_map(|tag| (0..16).rev().map(move |ordinal| (tag, "mx", ordinal)))
            .collect();
            let identity = |row: usize| {
                let entity = &queue[row].0;
                let (tag, object) = &sources[&entity.ptr_value()];
                let (_, _, ordinal) = entity
                    .inner::<CoreEntity>()
                    .deferred_atomic_sync_key()
                    .unwrap();
                (tag.as_str(), object.as_str(), ordinal)
            };
            if trace_atomics {
                for (rank, row) in enqueue.iter().copied().enumerate() {
                    let (tag, object, ordinal) = identity(row);
                    eprintln!(
                        "Q09Y EFT identity {} {row} {tag} {object} {ordinal}",
                        rank + 1
                    );
                }
            }
            assert_eq!(
                enqueue.iter().copied().map(identity).collect::<Vec<_>>(),
                expected
            );
        }
        let mut enqueue_rank = [0; 80];
        for (index, row) in enqueue.into_iter().enumerate() {
            enqueue_rank[row] = index + 1;
        }
        let retail = [
            8, 9, 7, 10, 6, 5, 4, 3, 15, 11, 1, 2, 16, 14, 12, 13, 25, 24, 26, 23, 22, 21, 20, 19,
            27, 31, 18, 17, 32, 28, 30, 29, 41, 40, 42, 39, 38, 37, 43, 36, 35, 34, 33, 47, 48, 44,
            46, 45, 74, 73, 75, 72, 70, 69, 68, 76, 67, 71, 66, 65, 80, 77, 79, 78, 57, 56, 58, 55,
            54, 53, 59, 52, 51, 63, 49, 50, 64, 60, 62, 61,
        ];
        let ranks = |order: &[usize]| {
            order
                .iter()
                .map(|&row| enqueue_rank[row])
                .collect::<Vec<_>>()
        };
        assert_eq!(ranks(&control), retail);
        assert_eq!(ranks(&live), retail);
        if trace_atomics {
            eprintln!("Q09Y live order {live:?}");
            eprintln!("Q09Y control order {control:?}");
        }
        eprintln!(
            "Q09Y port movie start {:?}, shot tick {tick}, clips {:?}, visible NPCs {npcs:?}, deferred atomics {atomics}, BSP/frustum {geometric}, including distance gate {admitted}, native-keyed {keyed}, by pass {groups:?}",
            movie_start.get(),
            (camera.near_clip(), camera.far_clip())
        );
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
                && vm.vm_context.session().hint_notice().is_none()
                && !vm.vm_context.session().reward_busy()
                && vm.vm_context.session().poetry().is_none()
                && vm.vm_context.get_actdrop().current() == 0.
                && !self.debug_visible.get()
        };
        self.rendered_clean_frame.set(clean);
        {
            let vm = self.vm.borrow();
            let session = vm.vm_context.session();
            if let Some(window) = session.poetry() {
                window.draw(vm.vm_context.ui.ui());
            }
            if session.menu_tab().is_none() {
                vm.vm_context.draw_obstacle_damage_labels(&ui);
            }
            if session.world_map_open() {
                self.rendered_clean_frame.set(false);
                super::native_dialog::draw_world_map(
                    vm.vm_context.ui.ui(),
                    &vm.vm_context.loader,
                    &session,
                );
            }
            if let Some((text, center)) = session.hint_notice() {
                super::native_dialog::draw_hint_notice(
                    vm.vm_context.ui.ui(),
                    &vm.vm_context.loader,
                    text,
                    center,
                );
            }
        }
        let menu = self.game_menu.borrow().clone();
        if let Some((state, menu)) = &menu {
            let leap_hud = if state.available() {
                self.vm.borrow().vm_context.leap_hud_state()
            } else {
                Default::default()
            };
            state
                .inner::<super::menu_state::Pal4MenuState>()
                .leap_hud
                .set(leap_hud);
            menu.render(ui.clone(), dt);
        }
        {
            let vm = self.vm.borrow();
            let session = vm.vm_context.session();
            let touch = session.repeat_touch().borrow();
            if touch.mode().is_some() {
                self.rendered_clean_frame.set(false);
                touch.draw(&ui);
            }
        }
        {
            let mut vm = self.vm.borrow_mut();
            if vm
                .vm_context
                .trade
                .as_ref()
                .is_some_and(|window| !window.closed())
            {
                self.rendered_clean_frame.set(false);
                let globals = vm.g.borrow().globals_snapshot();
                let session = vm.vm_context.session_handle();
                let ui_manager = vm.vm_context.ui.clone();
                if let Some(window) = vm.vm_context.trade.as_mut() {
                    #[cfg(feature = "agent")]
                    if self.agent.borrow().is_some()
                        || super::agent_ui_inspection::local_inspector_enabled()
                    {
                        window.enable_inspection();
                    }
                    let preview = menu
                        .as_ref()
                        .map(|(state, _)| state.inner::<super::menu_state::Pal4MenuState>());
                    let callback = window
                        .paint_screen(
                            &ui,
                            ui_manager.ui(),
                            &session,
                            &globals,
                            |id, width, height, yaw| {
                                preview.map_or(0, |state| {
                                    state.request_preview(
                                        PreviewSource::ShopSmith,
                                        id,
                                        width,
                                        height,
                                        yaw,
                                    )
                                })
                            },
                        )
                        .and_then(|command| window.commit(command, &session, &globals));
                    if let Some((module, name)) = callback
                        && !vm.start_task_script(module, &name)
                    {
                        log::warn!("PAL4 shop task {name} could not be queued");
                    }
                }
            }
        }
        {
            let mut vm = self.vm.borrow_mut();
            let ui_manager = vm.vm_context.ui.clone();
            if let Some(board) = vm
                .vm_context
                .puzzle
                .as_mut()
                .filter(|board| !board.closed())
            {
                self.rendered_clean_frame.set(false);
                board.draw(&ui, ui_manager.ui());
            }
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
        #[cfg(feature = "agent")]
        if super::agent_ui_inspection::local_inspector_enabled() {
            let vm = self.vm.borrow();
            if let Some(trade) = vm
                .vm_context
                .trade
                .as_ref()
                .filter(|window| !window.closed())
            {
                trade.draw_local_inspector();
            } else if let Some((state, _)) = &menu {
                let inspection = state
                    .inner::<super::menu_state::Pal4MenuState>()
                    .ui_inspection
                    .borrow();
                if let Some(inspection) = inspection.as_ref() {
                    inspection.draw_local_inspector();
                }
            }
        }

        if !self.debug_visible.get() {
            return;
        }

        self.rendered_clean_frame.set(false);
        self.refresh_debug_snapshot(dt);

        // Clone the COM handles out of the RefCell first so we drop the
        // borrow before re-entering script land (the script may call
        // back into host services that touch the director).
        let (overlay, ctx, state) = {
            let bundle_ref = self.debug.borrow();
            let Some(bundle) = bundle_ref.as_ref() else {
                return;
            };
            (
                bundle.overlay.clone(),
                bundle.overlay_ctx.clone(),
                bundle.debug_state.clone(),
            )
        };
        overlay.render(ui, dt, ctx);
        if let Some(mode) = state.take_control_mode_request() {
            self.vm.borrow_mut().vm_context_mut().set_control_mode(mode);
        }
    }
}
