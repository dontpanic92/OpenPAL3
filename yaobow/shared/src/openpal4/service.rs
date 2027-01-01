//! PAL4 launch service — phase-2 replacement for `Pal4LaunchContext`.
//!
//! App-lifetime singleton installed by `YaobowApplicationLoader` and
//! used by the native PAL4 factory. `create_director(path)`
//! returns a fully-wired `IDirector` (= `OpenPAL4Director`) with:
//!  * its AssetLoader bound to the per-launch vfs
//!  * the agent bridge attached (if the loader pre-stocked one via
//!    [`Pal4Service::set_agent_bridge`])
//!  * the native debug overlay and loading overlay
//!  * the native actor controller and in-game menu factory
//!
//! ## Ownership graph
//!
//! The native factory retains a service handle for start-menu routing.
//! `on_unloading` clears it to break that reference cycle at teardown.
//!
//! ## Agent server lifetime
//!
//! `Pal4Service` only holds the [`Pal4AgentBridge`] handle. The
//! companion `AgentServer` HTTP listener lives on
//! `YaobowApplicationLoader` (Rust-side, RefCell<Option<AgentServer>>)
//! for the app lifetime — joined deterministically at process exit.
//! This separation was flagged as load-bearing by phase-1's
//! rubber-duck (finding A).

use std::cell::RefCell;
use std::rc::Rc;

#[cfg(feature = "agent")]
use agent_server::protocol::{AgentCommand, AgentError, AgentResponse, SlotParams, StateSnapshot};
use crosscom::ComRc;
use packfs::init_virtual_fs;
use radiance::audio::{
    AudioChannel, AudioMemorySource, AudioSourceState, Codec, create_mixed_source,
};
use radiance::comdef::{IApplication, IApplicationExt, IDirector, IScene};
use radiance::input::InputEngine;
#[cfg(feature = "agent")]
use radiance::input::SyntheticInputBridge;
use radiance_scripting::comdef::services::{IAudioSource, IUiLayoutHandle, IVideoHandle};
use radiance_scripting::services::ImguiTextureCache;
use radiance_scripting::services::audio::AudioSource as ScriptAudioSource;

use crate::loaders::cegui::layout as cegui_layout;
use crate::loaders::cegui::ui_layout_handle::UiLayoutHandle;
use crate::loaders::video_handle::VideoHandle;
#[cfg(feature = "agent")]
use crate::openpal4::agent::Pal4AgentBridge;
use crate::openpal4::asset_loader::AssetLoader;
use crate::openpal4::comdef::{
    IOpenPAL4Director, IPal4LoadingOverlay, IPal4ScriptFactory, IPal4Service, IPal4ServiceImpl,
};
use crate::openpal4::director::{OpenPAL4Director, Pal4DebugBundle};
use crate::openpal4::loading_overlay::{LAYOUT_PATH as LOADING_LAYOUT, Pal4LoadingOverlay};
use crate::openpal4::modes::{
    self, Pal4ModeFactory, Pal4ModeIntent, Pal4ModeKind, Pal4ModeRegistry,
};
use crate::openpal4::pal4_debug::{Pal4DebugOverlay, create_debug_session};
use crate::openpal4::session::Pal4Session;
use crate::openpal4::start_menu::Pal4StartMenuDirector;
use crate::openpal4::states::persistent_state::{PAL4_APP_NAME, Pal4PersistentState};
use common::store_ext::StoreExt2;

/// PAL4 save namespace lives in
/// `openpal4::states::persistent_state::PAL4_APP_NAME` so the service
/// and `Pal4VmContext` agree on the slot directory.

pub struct Pal4Service {
    app: ComRc<IApplication>,
    #[cfg(feature = "agent")]
    agent_bridge: RefCell<Option<Rc<Pal4AgentBridge>>>,
    /// Native PAL4 factory for the in-game menu and scene controller.
    factory: RefCell<Option<ComRc<IPal4ScriptFactory>>>,

    /// App-lifetime `AssetLoader` for PAL4. Built lazily by
    /// `loader_for` on the first `create_director` (mounting the vfs and
    /// picking the real vs. agent-synthetic input engine), then reused
    /// for the whole process: the single asset front-door for menu-time
    /// loads (`open_layout`, `load_menu_scene`, `load_music`) and handed
    /// straight to the story director by `build_story_director`. The
    /// PAL4 asset path is invariant for a launch (the menu captures it
    /// once and passes the same string to every story-director factory),
    /// and `AssetLoader` is immutable after construction, so a single
    /// instance is mounted once and never remounted.
    launch_loader: RefCell<Option<Rc<AssetLoader>>>,
    title_cue: RefCell<Option<Box<dyn AudioMemorySource>>>,

    /// Imgui texture cache used by `open_layout` to upload imageset
    /// atlases. Set once at boot by `YaobowApplicationLoader` after
    /// `install_imgui_ui_renderer` returns the cache. `open_layout` returns
    /// `None` when this slot is empty (e.g. on a build target with
    /// no imgui pump).
    texture_cache: RefCell<Option<Rc<RefCell<ImguiTextureCache>>>>,
    // UI callbacks request snapshots while the texture cache is mutably borrowed.
    save_preview_uploader: RefCell<Option<radiance_scripting::services::sprite::SpriteUploader>>,

    /// Reusable scratch buffer backing `save_slot_summary`'s `&str`
    /// return. The accessor refreshes it then returns a pointer into
    /// it; codegen copies into a CString immediately.
    summary_scratch: RefCell<String>,

    /// The PAL4 mode-factory registry — the single extension point for
    /// the game-mode graph. Pre-populated with the built-in start-menu
    /// and story factories; `route` dispatches every
    /// [`Pal4ModeIntent`](crate::openpal4::modes::Pal4ModeIntent)
    /// through it. Future modes (e.g. battle) register a factory here
    /// instead of editing the router. Wrapped in `RefCell` so
    /// [`Pal4Service::register_mode`] can extend it after construction.
    mode_registry: RefCell<Pal4ModeRegistry>,

    /// App-lifetime owner of the playthrough [`Pal4Session`], shared by
    /// `Rc` handle. Cloned into every story director's context (so the
    /// session survives mode switches) and reachable from app-lifetime
    /// code such as the agent dispatcher. `reset_session` starts a fresh
    /// playthrough (New Game / return to title).
    session: Rc<RefCell<Pal4Session>>,

    /// The PAL4 asset path captured on the first `loader_for`. Lets the
    /// app-lifetime mode-control commands (`/v1/menu/new_game` etc.)
    /// rebuild the story director without the agent supplying a path.
    launch_asset_path: RefCell<Option<String>>,

    /// App-lifetime cache of the native loading overlay, shared
    /// across every `Pal4TransitionDirector` for the launch. Built
    /// (and **pre-warmed**) by [`prepare_loading_overlay`] the first
    /// time a story director or transition needs it. Pre-warming
    /// matters because opening the layout uploads
    /// two imageset atlases (~3-4 s on first call); doing that
    /// up-front means the very first `Pal4TransitionDirector::activate`
    /// returns immediately and the loading layout paints on the next
    /// frame instead of after a multi-second freeze.
    loading_overlay: RefCell<Option<ComRc<IPal4LoadingOverlay>>>,
}

ComObject_Pal4Service!(super::Pal4Service);

impl Pal4Service {
    pub fn pump_pre_update(&self) {
        if let Some(sound) = self.title_cue.borrow_mut().as_mut() {
            sound.update();
        }
        self.pump_system_menu();
    }

    /// App-lifetime install. All slots are late-bound via setters
    /// because their construction depends on the host context (which
    /// holds this service) existing first, or on the imgui pump
    /// being installed.
    pub fn create(app: ComRc<IApplication>) -> ComRc<IPal4Service> {
        ComRc::from_object(Self {
            app,
            #[cfg(feature = "agent")]
            agent_bridge: RefCell::new(None),
            factory: RefCell::new(None),
            launch_loader: RefCell::new(None),
            title_cue: RefCell::new(None),
            texture_cache: RefCell::new(None),
            save_preview_uploader: RefCell::new(None),
            summary_scratch: RefCell::new(String::new()),
            mode_registry: RefCell::new(Pal4ModeRegistry::with_builtins()),
            session: Rc::new(RefCell::new(Pal4Session::new())),
            launch_asset_path: RefCell::new(None),
            loading_overlay: RefCell::new(None),
        })
    }

    pub(super) fn play_title_cue(&self, name: &str) {
        let mut active = self.title_cue.borrow_mut();
        // Retail's UI sound helper drops non-interrupting requests while its cue is playing.
        if active
            .as_ref()
            .is_some_and(|sound| sound.state() == AudioSourceState::Playing)
        {
            return;
        }
        let Some(loader) = self.launch_loader.borrow().clone() else {
            log::warn!("PAL4 title cue {name}.wav has no mounted asset loader");
            return;
        };
        let data = match loader.load_sound(name, "wav") {
            Ok(data) => data,
            Err(err) => {
                log::warn!("PAL4 title cue {name}.wav: {err:#}");
                return;
            }
        };
        let mut sound = create_mixed_source(
            loader.audio_engine().as_ref(),
            &loader.audio_mix(),
            AudioChannel::Sound,
        );
        sound.set_relative(true);
        sound.set_data(data, Codec::Wav);
        sound.play(false);
        *active = Some(sound);
    }

    /// Clone the shared session handle. Used by `build_story_director`
    /// to seed the director's context, and (Phase 8) by the app-lifetime
    /// agent dispatcher to read/write session state without a director.
    pub fn session_handle(&self) -> Rc<RefCell<Pal4Session>> {
        self.session.clone()
    }

    pub(super) fn title_picture_assets(
        &self,
    ) -> anyhow::Result<(
        Rc<AssetLoader>,
        radiance_scripting::services::sprite::SpriteUploader,
    )> {
        use anyhow::Context;

        Ok((
            self.launch_loader
                .borrow()
                .clone()
                .context("no PAL4 title asset loader")?,
            self.save_preview_uploader
                .borrow()
                .clone()
                .context("no PAL4 UI texture uploader")?,
        ))
    }

    pub(super) fn title_gameplay_catalog(
        &self,
    ) -> anyhow::Result<Rc<super::gameplay::GameplayCatalog>> {
        use anyhow::Context;

        self.launch_loader
            .borrow()
            .as_ref()
            .context("no PAL4 title asset loader")?
            .gameplay_catalog()
    }

    pub(super) fn title_load_input(
        &self,
        physical: &Rc<RefCell<dyn InputEngine>>,
    ) -> Rc<RefCell<dyn InputEngine>> {
        #[cfg(feature = "agent")]
        if let Some(bridge) = self.agent_bridge.borrow().as_ref() {
            return bridge.input_bridge.clone();
        }
        physical.clone()
    }

    pub(super) fn replay_title_movie(&self, file: &str) -> anyhow::Result<ComRc<IVideoHandle>> {
        use anyhow::Context;

        let loader = self.launch_loader.borrow();
        let loader = loader.as_ref().context("no PAL4 title asset loader")?;
        let cache = self
            .texture_cache
            .borrow()
            .clone()
            .context("no PAL4 UI texture cache")?;
        let reader = loader.load_video(file)?;
        let factory = loader.component_factory();
        let mut player = factory.create_video_player();
        let (width, height) = player
            .play(
                factory,
                loader.audio_engine(),
                reader,
                radiance::video::Codec::Bik,
                false,
            )
            .filter(|&(width, height)| width != 0 && height != 0)
            .context("no playable video stream")?;
        Ok(VideoHandle::create(cache, player, width, height))
    }

    /// Start a fresh playthrough — replace the shared session in place
    /// so every existing handle observes the reset. Called when a new
    /// playthrough begins (New Game) or the player returns to title.
    pub fn reset_session(&self) {
        let mut session = self.session.borrow_mut();
        let mut fresh = Pal4Session::new();
        fresh.save_browser = session.save_browser.clone();
        fresh.completed_rounds = session.completed_rounds;
        fresh.loaded_movie_unlocks = session.loaded_movie_unlocks;
        if let Some(cache) = self.texture_cache.borrow().clone() {
            fresh.set_texture_cache(cache);
        }
        *session = fresh;
    }

    /// Install the imgui texture cache so `open_layout` can upload
    /// imageset atlases. Called once at boot by
    /// `YaobowApplicationLoader::on_loading` with the cache returned
    /// by `install_imgui_ui_renderer`. Idempotent — replaces a previous
    /// cache (in tests / hot-reload scenarios).
    pub fn set_texture_cache(&self, cache: Rc<RefCell<ImguiTextureCache>>) {
        *self.save_preview_uploader.borrow_mut() = Some(
            radiance_scripting::services::sprite::SpriteUploader::new(&cache.borrow()),
        );
        self.session.borrow().set_texture_cache(cache.clone());
        *self.texture_cache.borrow_mut() = Some(cache);
    }

    /// Install the agent bridge. Called by `YaobowApplicationLoader`
    /// during `on_loading` when the binary was started with
    /// `--pal4 --agent-port`. Idempotent — re-installation replaces
    /// the previous bridge; a warn is logged when this happens since
    /// double-install would indicate a sequencing bug.
    #[cfg(feature = "agent")]
    pub fn set_agent_bridge(&self, bridge: Rc<Pal4AgentBridge>) {
        let mut slot = self.agent_bridge.borrow_mut();
        if slot.is_some() {
            log::warn!("Pal4Service::set_agent_bridge called twice; replacing previous bridge");
        }
        *slot = Some(bridge);
    }

    /// Install the native factory for the in-game menu and scene controller.
    pub fn set_factory(&self, factory: ComRc<IPal4ScriptFactory>) {
        *self.factory.borrow_mut() = Some(factory);
    }

    /// Drop the factory at teardown to release its service handle.
    pub fn clear_factory(&self) {
        *self.factory.borrow_mut() = None;
        *self.loading_overlay.borrow_mut() = None;
    }

    fn native_factory(&self) -> ComRc<IPal4ScriptFactory> {
        let loader = self.launch_loader.borrow().clone();
        let cache = self.texture_cache.borrow().clone();
        let load = Rc::new(move |path: &str| {
            let loader = loader.as_ref()?;
            let cache = cache.as_ref()?.clone();
            UiLayoutHandle::try_create(loader.vfs(), path, cache)
        });
        let service: ComRc<IPal4Service> = ComRc::from_self(self);
        let app = self.app.clone();
        let engine = app.engine();
        let engine = engine.borrow();
        let scenes = engine.scene_manager().clone();
        let input = engine.input_engine();
        drop(engine);
        super::game_menu::Pal4NativeFactory::create(
            load,
            Rc::new(move |path| {
                Pal4StartMenuDirector::create(
                    service.clone(),
                    app.clone(),
                    scenes.clone(),
                    input.clone(),
                    path,
                )
            }),
        )
    }

    /// App-lifetime, idempotent: build the loading overlay (one
    /// instance per launch) and pre-warm its layout so the first
    /// transition activates immediately. Returns the cached overlay
    /// on every subsequent call. `None` when no texture cache is
    /// installed (e.g. headless test harness) — callers must then
    /// fall back to the synchronous `load_scene` path.
    ///
    /// The pre-warm: `open_layout` parses the layout and uploads its atlases (~3-4 s
    /// of synchronous work on first call). Doing this once at
    /// menu-build time hides the cost behind the menu's own
    /// first-time asset loads (`MainWindow.xml`, `loadWindow.xml`),
    /// rather than blocking the game thread for several seconds on
    /// the first `Pal4TransitionDirector::activate`. `cancel()`
    /// resets the overlay's internal state to IDLE so the warm-up
    /// is invisible.
    pub(crate) fn prepare_loading_overlay(&self) -> Option<ComRc<IPal4LoadingOverlay>> {
        if let Some(overlay) = self.loading_overlay.borrow().clone() {
            return Some(overlay);
        }
        if self.texture_cache.borrow().is_none() {
            return None;
        }
        let overlay = Pal4LoadingOverlay::create(self.open_layout(LOADING_LAYOUT));
        // Leave the pre-warmed overlay IDLE.
        overlay.request("", "");
        overlay.cancel();
        *self.loading_overlay.borrow_mut() = Some(overlay.clone());
        Some(overlay)
    }

    /// Assemble a fresh PAL4 debug bundle: a Rust-side debug session
    /// (context + state) plus the native overlay.
    fn build_debug_bundle(&self) -> Pal4DebugBundle {
        let session = create_debug_session();
        let overlay = Pal4DebugOverlay::create();
        Pal4DebugBundle {
            overlay,
            overlay_ctx: session.context,
            debug_state: session.state,
        }
    }

    /// Returns the app-lifetime PAL4 `AssetLoader`, mounting + caching
    /// it on first use. Every subsequent call returns the same cached
    /// `Rc<AssetLoader>` regardless of `asset_path` (which is invariant
    /// across a PAL4 launch).
    ///
    /// This is the single asset front-door for a PAL4 launch: the
    /// start menu reads through it (`open_layout`, `load_menu_scene`,
    /// `load_music`) and the story director receives the very same
    /// `Rc<AssetLoader>` — no second mount, no ownership handoff.
    ///
    /// The loader's input engine is the agent's `SyntheticInputBridge`
    /// when an agent bridge is installed (so `/v1/input/*` commands are
    /// observable by every consumer), otherwise the real engine input.
    /// The agent bridge is installed at boot, before any
    /// `create_director`, so this choice is stable across a launch.
    fn loader_for(&self, asset_path: &str) -> Rc<AssetLoader> {
        if let Some(loader) = self.launch_loader.borrow().as_ref() {
            return loader.clone();
        }

        let engine_rc = self.app.engine();
        let engine = engine_rc.borrow();
        let component_factory = engine.rendering_component_factory();
        let audio_engine = engine.audio_engine();
        let real_input = engine.input_engine();
        drop(engine);

        #[cfg(feature = "agent")]
        let input_engine: Rc<RefCell<dyn InputEngine>> = match self.agent_bridge.borrow().as_ref() {
            Some(bridge) => bridge.input_bridge.clone(),
            None => real_input,
        };

        #[cfg(not(feature = "agent"))]
        let input_engine = real_input;

        let vfs = init_virtual_fs(asset_path, None);
        let loader = AssetLoader::new(component_factory, audio_engine, input_engine, vfs);
        *self.launch_loader.borrow_mut() = Some(loader.clone());
        // Remember the launch asset path so app-lifetime mode-control
        // commands (`/v1/menu/new_game` etc.) can rebuild the story
        // director without the agent having to supply a path.
        *self.launch_asset_path.borrow_mut() = Some(asset_path.to_string());
        loader
    }

    /// App-lifetime **single agent dispatcher**. Driven once per frame
    /// by `YaobowApplicationLoader::on_updating` (which runs *before*
    /// the active director's `update`), it is the **sole drainer** of
    /// the agent command queue in every mode.
    ///
    /// Routing: it looks up the currently-installed director from the
    /// `SceneManager` and, if it is an `OpenPAL4Director` (story mode,
    /// detected via `query_interface::<IOpenPAL4Director>()`), delegates
    /// each envelope to the director's full, VM-backed
    /// [`OpenPAL4Director::handle_agent_envelope`] — including the
    /// cross-frame `fire_trigger { wait_until_idle }` settle, which the
    /// director still replies to from its post-VM `poll_pending_fires`.
    /// Otherwise (start menu / title / any non-story mode) it answers
    /// the mode-agnostic subset itself (`GetState` with a minimal "no
    /// active playthrough" snapshot, `Screenshot` of the 3D backdrop)
    /// and rejects gameplay commands with a clear `not_implemented`.
    ///
    /// In story mode the director's `end_agent_frame` additionally
    /// retires the synthetic-input edges immediately after its VM tick;
    /// this method retires the *previous* frame's edges up front so
    /// non-story modes (which have no such post-update hook) still
    /// observe taps injected during the drain below.
    #[cfg(feature = "agent")]
    pub fn pump_agent(&self, delta_sec: f32) {
        let bridge = match self.agent_bridge.borrow().as_ref() {
            Some(b) => b.clone(),
            None => return,
        };

        // Retire the *previous* frame's synthetic-input edges before
        // injecting this frame's. Every director's `update` runs during
        // `engine.update`, i.e. *after* this hook, so an edge injected
        // below must survive until the next pump to be observable at
        // all. Clearing at the end of this function instead would wipe
        // every tap before a non-story mode polls it. (Story mode also
        // retires in `end_agent_frame` right after its VM tick, which
        // makes this an idempotent no-op there.)
        bridge.input_bridge.borrow().end_frame();

        // Lazily wire the rendering engine so `/v1/screenshot` works
        // before any story director has set it on the bridge.
        if bridge.rendering_engine.borrow().is_none() {
            let engine = self.app.engine().borrow().rendering_engine();
            bridge.set_rendering_engine(engine);
        }

        // Drain the queue once (single drainer for all modes).
        let mut envelopes = Vec::new();
        if let Some(consumer) = bridge.consumer.borrow().as_ref() {
            consumer.drain(|env| envelopes.push(env));
        }

        let scene_manager = self.app.engine().borrow().scene_manager().clone();

        for env in envelopes {
            if Self::is_bridge_command(&env.command) {
                // App-lifetime / bridge-only commands (input, time
                // control, screenshot, perf, log) are handled here in
                // *both* modes — they never need the VM, so there is one
                // implementation and no menu/story asymmetry.
                let response = self.dispatch_bridge_command(&bridge, env.command.clone());
                env.reply(response);
            } else if Self::is_session_command(&env.command) {
                // Session-only commands (dialog / world-map choice
                // buffering) write straight to the shared session via
                // interior mutability — no director or VM required.
                // This lets an agent pre-stage a choice even if no
                // story director is currently active (e.g. queuing
                // the first dialog reply while the start-menu is up).
                let response = self.dispatch_session_command(env.command.clone());
                env.reply(response);
            } else if Self::is_menu_load_command(&env.command, &scene_manager) {
                // `/v1/load` (LoadSlot) issued at the start menu — i.e.
                // with no active story director. There is nothing to
                // restore in-place, so auto-route to the fresh-boot path:
                // translate to the internal EnterLoadGame intent and let
                // the mode-control dispatcher install a fresh director
                // booted from the slot. When a playthrough *is* active
                // this branch is skipped and LoadSlot falls through to the
                // story director below for an in-place restore.
                let slot = match &env.command {
                    AgentCommand::LoadSlot(p) => p.slot,
                    _ => unreachable!("is_menu_load_command guards LoadSlot"),
                };
                let response = self.dispatch_mode_control(
                    &scene_manager,
                    AgentCommand::EnterLoadGame(SlotParams { slot }),
                );
                env.reply(response);
            } else if Self::is_combat_command(&env.command) {
                let response = self.dispatch_combat_command(&scene_manager, env.command.clone());
                env.reply(response);
            } else if matches!(
                env.command,
                AgentCommand::InspectUi | AgentCommand::HighlightUi(_)
            ) && let Some(battle) = Self::active_battle_director(&scene_manager)
            {
                let response = battle
                    .inner::<super::combat::Pal4BattleDirector>()
                    .inspect_ui(env.command.clone());
                env.reply(response);
            } else if Self::is_mode_control_command(&env.command) {
                // Mode-control commands (new_game / load / exit) install
                // the next director via the `SceneManager`. Handled here
                // because the dispatcher — not any director — owns the
                // mode graph; lets the agent drive transitions directly.
                let response = self.dispatch_mode_control(&scene_manager, env.command.clone());
                env.reply(response);
            } else if let Some(story) = Self::active_story_director(&scene_manager) {
                // VM / scene commands: delegate to the active story
                // director (it owns the reply, including the deferred
                // `fire_trigger { wait_until_idle }` settle). Resolved
                // fresh per command so a preceding mode-control command
                // in the same batch is observed.
                story.inner::<OpenPAL4Director>().handle_agent_envelope(env);
            } else {
                // VM / scene command with no active playthrough: answer
                // the menu subset (`GetState` minimal) or reject.
                let response = Self::dispatch_menu_command(&bridge, env.command.clone());
                env.reply(response);
            }
        }

        // Per-frame agent telemetry (frame counter + dt/fps) is generic
        // and published here once per frame for **every** mode.
        bridge.publish_frame_telemetry(delta_sec);
    }

    fn pump_system_menu(&self) {
        use super::session::SystemAction;
        let action = self.session.borrow().take_system_action();
        let Some(action) = action else { return };
        let scene_manager = self.app.engine().borrow().scene_manager().clone();
        if matches!(
            action,
            SystemAction::GameOverTitle | SystemAction::FinalMovieLogo
        ) {
            if let Some(asset_path) = self.launch_asset_path.borrow().clone() {
                let menu = self.build_start_menu(&asset_path);
                self.reset_session();
                scene_manager.pop_scene();
                scene_manager.set_director(menu);
            } else if action == SystemAction::FinalMovieLogo {
                log::error!("Cannot enter Logo after the PAL4 final movie: no launch asset path");
            }
            return;
        }
        let Some(story) = Self::active_story_director(&scene_manager) else {
            self.session
                .borrow_mut()
                .finish_system_action("当前无法操作。".into());
            return;
        };
        let director = story.inner::<OpenPAL4Director>();
        if !director.system_available() {
            self.session
                .borrow_mut()
                .finish_system_action("剧情进行中，当前无法操作。".into());
            return;
        }
        match action {
            SystemAction::Save(slot) => {
                let message = match director.try_save_state(slot) {
                    Ok(()) => format!("已保存至存档 {slot}。"),
                    Err(error) => {
                        log::error!("Cannot save PAL4 slot {slot}: {error:#}");
                        "保存失败，请检查存档目录权限\n和磁盘空间。".into()
                    }
                };
                self.session.borrow_mut().finish_system_action(message);
            }
            SystemAction::Load(slot) => match Pal4PersistentState::load(PAL4_APP_NAME, slot) {
                Ok(state) if !state.scene_name().is_empty() => {
                    let next = story.query_interface::<IDirector>().unwrap();
                    if let Some(transition) = director.restore_menu_save(state, slot, next) {
                        scene_manager.set_director(transition);
                    }
                }
                result => {
                    log::error!("Cannot load PAL4 slot {slot}: {:?}", result.err());
                    self.session
                        .borrow_mut()
                        .finish_system_action("读取失败，存档不存在或已损坏。".into());
                }
            },
            SystemAction::Title => {
                let asset_path = self.launch_asset_path.borrow().clone();
                if let Some(asset_path) = asset_path {
                    let menu = self.build_start_menu(&asset_path);
                    self.reset_session();
                    scene_manager.pop_scene();
                    scene_manager.set_director(menu);
                } else {
                    self.session
                        .borrow_mut()
                        .finish_system_action("无法返回标题画面。".into());
                }
            }
            SystemAction::GameOverTitle | SystemAction::FinalMovieLogo => {
                unreachable!("handled above")
            }
            SystemAction::Exit => self.app.request_exit(),
        }
    }

    /// Resolve the currently-installed director and downcast to the
    /// concrete story director, or `None` when the active mode is not a
    /// story director (start menu / title / none).
    fn active_story_director(
        scene_manager: &ComRc<radiance::comdef::ISceneManager>,
    ) -> Option<ComRc<IOpenPAL4Director>> {
        scene_manager
            .director()
            .and_then(|d| d.query_interface::<IOpenPAL4Director>())
    }

    #[cfg(feature = "agent")]
    fn active_battle_director(
        scene_manager: &ComRc<radiance::comdef::ISceneManager>,
    ) -> Option<ComRc<super::comdef::IPal4BattleDirector>> {
        scene_manager
            .director()
            .and_then(|d| d.query_interface::<super::comdef::IPal4BattleDirector>())
    }

    #[cfg(feature = "agent")]
    fn is_combat_command(command: &AgentCommand) -> bool {
        matches!(
            command,
            AgentCommand::GetCombatState
                | AgentCommand::StartCombat(_)
                | AgentCommand::CombatAction(_)
        )
    }

    #[cfg(feature = "agent")]
    fn dispatch_combat_command(
        &self,
        scene_manager: &ComRc<radiance::comdef::ISceneManager>,
        command: AgentCommand,
    ) -> AgentResponse {
        use super::combat::{
            BattleConfig, BattlePhase, CombatCommand, CombatSide, CombatTarget, Pal4BattleDirector,
        };
        use super::session::PendingBattleRequest;

        match command {
            AgentCommand::GetCombatState => {
                if let Some(battle_rc) = Self::active_battle_director(scene_manager) {
                    let battle = battle_rc.inner::<Pal4BattleDirector>();
                    let sim = battle.sim();
                    let waiting_actor = match sim.phase {
                        BattlePhase::AwaitingPlayerCommand(id) => Some(id),
                        _ => None,
                    };
                    let combatants: Vec<serde_json::Value> = sim
                        .combatants
                        .iter()
                        .map(|c| {
                            serde_json::json!({
                                "id": c.id,
                                "side": format!("{:?}", c.side),
                                "slot": c.slot,
                                "name": c.name,
                                "level": c.stats.level,
                                "hp": c.hp,
                                "max_hp": c.stats.max_hp,
                                "mp": c.mp,
                                "max_mp": c.stats.max_mp,
                                "rage": c.rage,
                                "atb": c.atb_progress,
                                "alive": c.alive(),
                                "defending": c.defending,
                                "is_boss": c.is_boss,
                            })
                        })
                        .collect();
                    let settlement = battle.settlement().map(|s| {
                        serde_json::json!({
                            "outcome": format!("{:?}", s.outcome),
                            "grade": s.grade.label(),
                            "score": s.score,
                            "money_gained": s.money_gained,
                            "exp_per_role": s.exp_per_role,
                            "items_gained": s.items_gained,
                        })
                    });
                    AgentResponse::CombatState(serde_json::json!({
                        "active": true,
                        "director_phase": format!("{:?}", battle.phase()),
                        "sim_phase": format!("{:?}", sim.phase),
                        "waiting_actor": waiting_actor,
                        "outcome": format!("{:?}", sim.outcome()),
                        "bout_count": sim.bout_count,
                        "scene": sim.config.combat_scene,
                        "auto_fight": sim.config.auto_fight,
                        "combatants": combatants,
                        "settlement": settlement,
                    }))
                } else {
                    let sess = self.session.borrow();
                    let last = sess.last_battle_settlement().map(|s| {
                        serde_json::json!({
                            "outcome": format!("{:?}", s.outcome),
                            "grade": s.grade.label(),
                            "score": s.score,
                            "money_gained": s.money_gained,
                        })
                    });
                    AgentResponse::CombatState(serde_json::json!({
                        "active": false,
                        "combat_generation": sess.combat_generation(),
                        "last_outcome": sess.last_battle_outcome().map(|o| format!("{:?}", o)),
                        "last_settlement": last,
                    }))
                }
            }
            AgentCommand::StartCombat(params) => {
                if Self::active_battle_director(scene_manager).is_some() {
                    return AgentResponse::err(AgentError::conflict("combat already active"));
                }
                let mut config = BattleConfig::default();
                if let Some(scene) = params.scene {
                    if !scene.is_empty() {
                        config.combat_scene = scene;
                    }
                }
                if let Some(bgm) = params.bgm {
                    config.bgm = Some(bgm);
                }
                if let Some(allow_flee) = params.allow_flee {
                    config.allow_flee = allow_flee;
                }
                if let Some(auto_fight) = params.auto_fight {
                    config.auto_fight = auto_fight;
                }
                let monsters = params
                    .monsters
                    .into_iter()
                    .take(6)
                    .enumerate()
                    .map(|(slot, id)| super::combat::EncounterMonster::new(id, slot))
                    .collect();
                self.session.borrow().request_battle(PendingBattleRequest {
                    config,
                    monsters,
                    source_monster_names: Vec::new(),
                    seed: params.seed,
                });
                AgentResponse::Ok
            }
            AgentCommand::CombatAction(params) => {
                let Some(battle_rc) = Self::active_battle_director(scene_manager) else {
                    return AgentResponse::err(AgentError::conflict("no active combat"));
                };
                let battle = battle_rc.inner::<Pal4BattleDirector>();
                let act = params.action.to_ascii_lowercase();
                match act.as_str() {
                    "auto" => {
                        battle.toggle_auto_fight();
                        AgentResponse::Ok
                    }
                    "quick" => {
                        battle.run_quick_combat();
                        AgentResponse::Ok
                    }
                    "dismiss" => {
                        if battle.dismiss_ending() {
                            AgentResponse::Ok
                        } else {
                            AgentResponse::err(AgentError::conflict("no dismissible combat ending"))
                        }
                    }
                    "quick_combat" => {
                        if !battle.sim().can_quick_combat() {
                            return AgentResponse::err(AgentError::conflict(
                                "quick combat is not allowed in this battle",
                            ));
                        }
                        battle.run_quick_combat();
                        AgentResponse::Ok
                    }
                    _ => {
                        let (waiting_actor, default_enemy) = {
                            let sim = battle.sim();
                            let w = match sim.phase {
                                BattlePhase::AwaitingPlayerCommand(id) => Some(id),
                                _ => None,
                            };
                            let e = sim.alive_ids(CombatSide::Enemy).into_iter().next();
                            (w, e)
                        };
                        let Some(actor_id) = params.actor_id.or(waiting_actor) else {
                            return AgentResponse::err(AgentError::conflict(
                                "combat is not awaiting player command",
                            ));
                        };
                        let cmd = match act.as_str() {
                            "attack" => {
                                let Some(target) = params.target_id.or(default_enemy) else {
                                    return AgentResponse::err(AgentError::bad_request(
                                        "no alive enemy target",
                                    ));
                                };
                                CombatCommand::Attack { target }
                            }
                            "magic" => {
                                let Some(magic_id) = params.id else {
                                    return AgentResponse::err(AgentError::bad_request(
                                        "magic action requires 'id'",
                                    ));
                                };
                                let target = params
                                    .target_id
                                    .map(CombatTarget::Single)
                                    .unwrap_or(CombatTarget::AllEnemies);
                                CombatCommand::Magic { magic_id, target }
                            }
                            "stunt" => {
                                let Some(stunt_id) = params.id else {
                                    return AgentResponse::err(AgentError::bad_request(
                                        "stunt action requires 'id'",
                                    ));
                                };
                                let target = params
                                    .target_id
                                    .map(CombatTarget::Single)
                                    .unwrap_or(CombatTarget::AllEnemies);
                                CombatCommand::Stunt { stunt_id, target }
                            }
                            "item" => {
                                let Some(item_id) = params.id else {
                                    return AgentResponse::err(AgentError::bad_request(
                                        "item action requires 'id'",
                                    ));
                                };
                                let target = params
                                    .target_id
                                    .map(CombatTarget::Single)
                                    .unwrap_or(CombatTarget::SelfOnly);
                                CombatCommand::Item { item_id, target }
                            }
                            "defend" => CombatCommand::Defend,
                            "flee" => CombatCommand::Flee,
                            "swap" => {
                                let Some(reserve_role_slot) = params
                                    .target_id
                                    .map(|v| v as usize)
                                    .or_else(|| params.id.and_then(|v| usize::try_from(v).ok()))
                                else {
                                    return AgentResponse::err(AgentError::bad_request(
                                        "swap requires target_id or id (reserve role_slot)",
                                    ));
                                };
                                CombatCommand::Swap {
                                    reserve_role_slot,
                                    out_actor: None,
                                }
                            }
                            _ => {
                                return AgentResponse::err(AgentError::bad_request(format!(
                                    "unknown combat action '{}'",
                                    params.action
                                )));
                            }
                        };
                        if battle.submit_command(actor_id, cmd) {
                            AgentResponse::Ok
                        } else {
                            AgentResponse::err(AgentError::conflict(
                                "combat command rejected by simulation",
                            ))
                        }
                    }
                }
            }
            _ => unreachable!("dispatch_combat_command called with non-combat command"),
        }
    }

    /// Whether `command` is a `/v1/load` (`LoadSlot`) issued with **no**
    /// active story director — i.e. at the start menu. In that case
    /// `pump_agent` auto-routes it to the fresh-boot mode-control path
    /// (translating to `EnterLoadGame`) instead of trying an in-place
    /// restore on a director that doesn't exist.
    #[cfg(feature = "agent")]
    fn is_menu_load_command(
        command: &AgentCommand,
        scene_manager: &ComRc<radiance::comdef::ISceneManager>,
    ) -> bool {
        matches!(command, AgentCommand::LoadSlot(_))
            && Self::active_story_director(scene_manager).is_none()
    }

    /// Whether `command` drives a mode transition (handled by the
    /// dispatcher via the `SceneManager`, in any mode).
    #[cfg(feature = "agent")]
    fn is_mode_control_command(command: &AgentCommand) -> bool {
        matches!(
            command,
            AgentCommand::EnterNewGame | AgentCommand::EnterLoadGame(_) | AgentCommand::ExitGame
        )
    }

    /// Install the next director (or quit) for a mode-control command.
    /// Uses the launch asset path captured by `loader_for`, so the agent
    /// supplies no path. `set_director` runs the outgoing director's
    /// `deactivate` synchronously; the dispatcher holds no engine borrow
    /// here (the `scene_manager` handle was cloned out earlier).
    #[cfg(feature = "agent")]
    fn dispatch_mode_control(
        &self,
        scene_manager: &ComRc<radiance::comdef::ISceneManager>,
        command: AgentCommand,
    ) -> AgentResponse {
        if let AgentCommand::ExitGame = command {
            self.app.request_exit();
            return AgentResponse::Ok;
        }

        let asset_path = match self.launch_asset_path.borrow().clone() {
            Some(p) => p,
            None => {
                return AgentResponse::err(AgentError::internal(
                    "PAL4 launch asset path not set yet (no playthrough has been mounted)",
                ));
            }
        };

        let intent = match command {
            AgentCommand::EnterNewGame => Pal4ModeIntent::Story { asset_path },
            AgentCommand::EnterLoadGame(params) => Pal4ModeIntent::StoryFromSave {
                asset_path,
                slot: params.slot,
            },
            _ => {
                return AgentResponse::err(AgentError::internal(
                    "dispatch_mode_control called with a non-mode-control command",
                ));
            }
        };

        let director = modes::route(self, intent);
        scene_manager.set_director(director);
        AgentResponse::Ok
    }

    /// Commands that need only the app-lifetime [`Pal4AgentBridge`] (or
    /// global state) and never the VM / scene — handled by the
    /// dispatcher itself in every mode.
    #[cfg(feature = "agent")]
    fn is_bridge_command(command: &AgentCommand) -> bool {
        matches!(
            command,
            AgentCommand::KeyInput(_)
                | AgentCommand::AxisInput(_)
                | AgentCommand::MouseInput(_)
                | AgentCommand::PauseTime
                | AgentCommand::ResumeTime
                | AgentCommand::StepTime(_)
                | AgentCommand::Screenshot
                | AgentCommand::LogTail(_)
                | AgentCommand::GetPerfMetrics
        )
    }

    /// Commands that write into the shared playthrough session
    /// (`Pal4SessionTransient`) via interior mutability — no VM or
    /// director needed.
    #[cfg(feature = "agent")]
    fn is_session_command(command: &AgentCommand) -> bool {
        matches!(
            command,
            AgentCommand::ChooseDialog(_) | AgentCommand::ChooseWorldMap(_)
        )
    }

    /// Switchboard for [`Self::is_session_command`]. Writes go
    /// directly to `self.session` (shared `Rc<RefCell>`); the next
    /// active story director observes them through the same handle.
    #[cfg(feature = "agent")]
    fn dispatch_session_command(&self, command: AgentCommand) -> AgentResponse {
        match command {
            AgentCommand::ChooseDialog(params) => {
                self.session.borrow().buffer_dialog_choice(params.index);
                AgentResponse::Ok
            }
            AgentCommand::ChooseWorldMap(params) => {
                self.session
                    .borrow()
                    .buffer_world_map_choice(params.scene, params.block);
                AgentResponse::Ok
            }
            _ => unreachable!("dispatch_session_command called with non-session command"),
        }
    }

    /// Switchboard for the [`Self::is_bridge_command`] set. These all
    /// operate purely on the agent bridge (synthetic input, pause/step
    /// cells, rendering engine) or global `radiance::perf`, so they live
    /// here rather than in the story director.
    #[cfg(feature = "agent")]
    fn dispatch_bridge_command(
        &self,
        bridge: &Pal4AgentBridge,
        command: AgentCommand,
    ) -> AgentResponse {
        use crate::agent_common::handlers;

        match command {
            AgentCommand::KeyInput(params) => handlers::handle_key_input(&bridge.inner, params),
            AgentCommand::AxisInput(params) => handlers::handle_axis_input(&bridge.inner, params),
            AgentCommand::MouseInput(params) => handlers::handle_mouse_input(&bridge.inner, params),
            AgentCommand::PauseTime => handlers::handle_pause(&bridge.inner, true),
            AgentCommand::ResumeTime => handlers::handle_pause(&bridge.inner, false),
            AgentCommand::StepTime(params) => handlers::handle_step(&bridge.inner, params),
            AgentCommand::Screenshot => handlers::handle_screenshot(&bridge.inner),
            AgentCommand::GetPerfMetrics => handlers::handle_perf_metrics(),
            AgentCommand::LogTail(_) => AgentResponse::err(AgentError::internal(
                "log_tail must not be queued; served by transport",
            )),
            _ => AgentResponse::err(AgentError::internal(
                "dispatch_bridge_command called with a non-bridge command",
            )),
        }
    }

    /// Menu / non-story switchboard for VM-needing commands: answers the
    /// mode-agnostic `GetState` with a minimal "no active playthrough"
    /// snapshot and rejects everything else.
    #[cfg(feature = "agent")]
    fn dispatch_menu_command(bridge: &Pal4AgentBridge, command: AgentCommand) -> AgentResponse {
        match command {
            AgentCommand::InspectUi | AgentCommand::HighlightUi(_) => AgentResponse::err(
                AgentError::conflict("PAL4 UI inspection requires an active playthrough"),
            ),
            AgentCommand::GetState => AgentResponse::State(StateSnapshot {
                frame: bridge.frame.get(),
                paused: bridge.paused.get(),
                fps: bridge.fps_display.get(),
                dt: bridge.dt_display.get(),
                script_running: false,
                movie_playing: false,
                ..Default::default()
            }),
            _ => AgentResponse::err(AgentError::not_implemented(
                "command not available outside story mode (no active PAL4 playthrough)",
            )),
        }
    }
}

impl IPal4ServiceImpl for Pal4Service {
    fn create_director(&self, asset_path: &str) -> ComRc<IDirector> {
        // Switch in-game text to the game-shipped font (kai, fallback
        // simsun). No-op if the files are missing; the editor/title
        // selector keep the bundled font. Registered once here; the engine
        // rebuilds the atlas next frame.
        if let Some(bytes) = crate::load_game_font(crate::GameType::PAL4, asset_path) {
            self.app
                .engine()
                .borrow()
                .ui_manager()
                .add_game_font(&bytes, crate::GameType::PAL4.ui_font_scale());
        }
        let loader = self.loader_for(asset_path);
        match loader
            .vfs()
            .read_to_end("/gamedata/ui/fonts/SystemBold.ttf")
        {
            Ok(bytes) => self
                .app
                .engine()
                .borrow()
                .ui_manager()
                .imgui_context()
                .add_native_game_font(&bytes, 13.),
            Err(error) => log::warn!("PAL4 native reward font unavailable: {error:#}"),
        }
        match loader.vfs().read_to_end("/gamedata/ui/fonts/simsun.ttc") {
            Ok(bytes) => self
                .app
                .engine()
                .borrow()
                .ui_manager()
                .imgui_context()
                .add_native_game_font_at(1, &bytes, 13.),
            Err(error) => log::warn!("PAL4 native system font unavailable: {error:#}"),
        }

        modes::route(
            self,
            Pal4ModeIntent::StartMenu {
                asset_path: asset_path.to_string(),
            },
        )
    }

    fn enter_new_game(&self, asset_path: &str) -> ComRc<IDirector> {
        modes::route(
            self,
            Pal4ModeIntent::Story {
                asset_path: asset_path.to_string(),
            },
        )
    }

    fn enter_load_game(&self, asset_path: &str, slot: i32) -> ComRc<IDirector> {
        modes::route(
            self,
            Pal4ModeIntent::StoryFromSave {
                asset_path: asset_path.to_string(),
                slot,
            },
        )
    }

    fn save_slot_count(&self) -> i32 {
        Pal4PersistentState::SLOT_COUNT
    }

    fn save_slot_exists(&self, slot: i32) -> bool {
        Pal4PersistentState::peek(PAL4_APP_NAME, slot).is_some()
    }

    fn save_slot_summary(&self, slot: i32) -> &str {
        // Full, display-ready row label for the load screen's slot
        // list. ASCII only — the PAL4 menu imgui font has no CJK
        // glyphs. Populated slots show their scene/quest summary;
        // empty slots are explicitly marked so the row still renders.
        let label = match Pal4PersistentState::peek(PAL4_APP_NAME, slot) {
            Some(state) => format!("Slot {} - {}", slot, state.summary()),
            None => format!("Slot {} - (empty)", slot),
        };
        *self.summary_scratch.borrow_mut() = label;
        unsafe { (*self.summary_scratch.as_ptr()).as_str() }
    }
    fn save_slots(&self) -> ComRc<super::comdef::IPal4SaveSlots> {
        let uploader = self.save_preview_uploader.borrow().clone();
        let catalog = self
            .launch_loader
            .borrow()
            .as_ref()
            .and_then(|loader| loader.gameplay_catalog().ok());
        super::save_slots::Pal4SaveSlots::snapshot(
            PAL4_APP_NAME,
            catalog.as_deref(),
            uploader.as_ref(),
            self.session.borrow().save_browser.clone(),
        )
    }
    fn open_layout(&self, vfs_path: &str) -> Option<ComRc<IUiLayoutHandle>> {
        let cache = self.texture_cache.borrow().clone()?;
        let loader = self.launch_loader.borrow().as_ref()?.clone();
        let vfs = loader.vfs();
        // Sanity-check: the file should look like a CEGUI layout
        // before we incur the (cheap) parse + atlas upload cost.
        if let Ok(bytes) = vfs.read_to_end(vfs_path) {
            if !cegui_layout::looks_like_gui_layout(&bytes) {
                log::warn!(
                    "Pal4Service::open_layout({vfs_path}): file does not look like <GUILayout>"
                );
                return None;
            }
        }
        UiLayoutHandle::try_create(vfs, vfs_path, cache)
    }

    fn load_menu_scene(&self) -> Option<ComRc<IScene>> {
        let loader = self.launch_loader.borrow().as_ref()?.clone();
        loader.load_menu_scene()
    }

    fn load_music(&self, music_name: &str) -> Option<ComRc<IAudioSource>> {
        // Delegate the `/gamedata/Music/<name>.smp` read + XXTEA
        // decrypt to the single asset front-door so the path / decode
        // lives once (the in-game BGM path uses the same
        // `AssetLoader::load_music`).
        let loader = self.launch_loader.borrow().as_ref()?.clone();
        let decrypted = match loader.load_music(music_name) {
            Ok(d) => d,
            Err(err) => {
                log::warn!("Pal4Service::load_music({music_name}): {err:#}");
                return None;
            }
        };

        let engine_rc = self.app.engine();
        let audio_engine = engine_rc.borrow().audio_engine();
        drop(engine_rc);

        let mut source = radiance::audio::create_mixed_source(
            audio_engine.as_ref(),
            &loader.audio_mix(),
            radiance::audio::AudioChannel::Music,
        );
        source.set_data(decrypted, Codec::Mp3);
        Some(ScriptAudioSource::create(source))
    }
}

impl Pal4Service {
    /// Register (or replace) the director factory for `kind` in the
    /// mode registry. The boot-time extension hook for new PAL4 game
    /// modes (e.g. a future battle director): call this once instead of
    /// editing the router or adding a bespoke service method.
    pub fn register_mode(&self, kind: Pal4ModeKind, factory: Pal4ModeFactory) {
        self.mode_registry.borrow_mut().register(kind, factory);
    }

    /// Dispatch a [`Pal4ModeIntent`] through the mode registry to build
    /// the concrete director. Called by [`modes::route`]. Falls back to
    /// a fresh story director if the intent's kind has no registered
    /// factory — which can only happen if the built-ins were
    /// deliberately replaced, so it is logged loudly.
    pub(crate) fn build_mode(&self, intent: Pal4ModeIntent) -> ComRc<IDirector> {
        let asset_path = match &intent {
            Pal4ModeIntent::StartMenu { asset_path }
            | Pal4ModeIntent::Story { asset_path }
            | Pal4ModeIntent::StoryFromSave { asset_path, .. }
            | Pal4ModeIntent::Battle { asset_path, .. } => asset_path.clone(),
        };
        let kind = intent.kind();
        match self.mode_registry.borrow().build(self, intent) {
            Some(director) => director,
            None => {
                log::warn!(
                    "Pal4Service::build_mode: no factory registered for {:?}; \
                     falling back to a fresh story director",
                    kind
                );
                ComRc::<IDirector>::from_object(self.build_story_director(&asset_path))
            }
        }
    }

    /// Mount the per-launch loader and construct the native start menu.
    /// Missing layouts are handled by the director itself.
    pub(crate) fn build_start_menu(&self, asset_path: &str) -> ComRc<IDirector> {
        let _ = self.loader_for(asset_path);

        let _ = self.prepare_loading_overlay();
        let engine = self.app.engine();
        let engine = engine.borrow();
        let scenes = engine.scene_manager().clone();
        let input = engine.input_engine();
        drop(engine);
        Pal4StartMenuDirector::create(
            ComRc::from_self(self),
            self.app.clone(),
            scenes,
            input,
            asset_path,
        )
    }

    /// Construct (but do not wrap) the full PAL4 story director: asset
    /// loader, AngelScript VM, agent bridge, debug bundle, and actor
    /// controller factory. Called by the mode router for
    /// [`Pal4ModeIntent::Story`] / [`Pal4ModeIntent::StoryFromSave`];
    pub(crate) fn build_battle_director(
        &self,
        asset_path: &str,
        request: crate::openpal4::session::PendingBattleRequest,
        return_director: ComRc<IDirector>,
    ) -> crate::openpal4::combat::Pal4BattleDirector {
        let engine_rc = self.app.engine();
        let engine = engine_rc.borrow();
        let real_input = engine.input_engine();
        let audio_engine = engine.audio_engine();
        let scene_manager = engine.scene_manager().clone();
        drop(engine);

        #[cfg(feature = "agent")]
        let input_engine: Rc<RefCell<dyn InputEngine>> = match &*self.agent_bridge.borrow() {
            Some(bridge) => bridge.input_bridge.clone(),
            None => real_input,
        };
        #[cfg(not(feature = "agent"))]
        let input_engine = real_input;

        let loader = self.loader_for(asset_path);
        crate::openpal4::combat::Pal4BattleDirector::new(
            loader,
            scene_manager,
            input_engine,
            audio_engine,
            self.session.clone(),
            return_director,
            request,
        )
    }

    /// the latter sets a pending load slot on the returned director
    /// before wrapping it.
    pub(crate) fn build_story_director(&self, asset_path: &str) -> OpenPAL4Director {
        // Every menu → story entry begins a fresh playthrough: reset the
        // shared session so a New Game starts clean (and a Load Game then
        // overwrites it via the director's pending-load on first update).
        // Without this, a second playthrough in the same process would
        // inherit the previous one's session state.
        self.reset_session();

        let engine_rc = self.app.engine();
        let engine = engine_rc.borrow();

        let component_factory = engine.rendering_component_factory();
        let real_input = engine.input_engine();
        let task_manager = engine.task_manager();
        let audio_engine = engine.audio_engine();
        let scene_manager = engine.scene_manager().clone();
        let ui = engine.ui_manager();
        let rendering_engine = engine.rendering_engine();
        let frame_render = engine.frame_render_slot();
        drop(engine);

        #[cfg(feature = "agent")]
        let agent_bridge = self.agent_bridge.borrow().clone();

        // Agent mode wraps the engine input so commands posted via
        // `/v1/input/*` are observable by every consumer (scripts,
        // actor controllers, the director's own polls). Without an
        // agent, the real input handle is used unchanged. This mirrors
        // the choice `loader_for` makes for the AssetLoader below.
        #[cfg(feature = "agent")]
        let input_engine: Rc<RefCell<dyn InputEngine>> = match &agent_bridge {
            Some(bridge) => {
                let synth: Rc<RefCell<SyntheticInputBridge>> = bridge.input_bridge.clone();
                synth
            }
            None => real_input,
        };

        #[cfg(not(feature = "agent"))]
        let input_engine = real_input;

        // Reuse the single app-lifetime AssetLoader the start menu (or
        // our own `create_director`) already mounted — the director and
        // the menu share one asset front-door instead of remounting a
        // second `MiniFs`.
        let loader = self.loader_for(asset_path);

        let director = OpenPAL4Director::new(
            component_factory.clone(),
            loader.clone(),
            scene_manager,
            ui,
            input_engine,
            audio_engine,
            task_manager,
            self.session_handle(),
        );
        director.vm.borrow_mut().vm_context.cg_effect =
            super::cg_effect::CgEffect::for_story(frame_render, loader.vfs_rc());

        director.set_debug_bundle(self.build_debug_bundle());
        let factory = self.native_factory();
        self.set_factory(factory.clone());
        director.set_actor_controller_factory(factory);
        let uploader = self.save_preview_uploader.borrow().clone();
        director.set_save_preview(rendering_engine.clone(), uploader);
        if component_factory.supports_preview_targets()
            && let Some(cache) = self.texture_cache.borrow().clone()
        {
            let catalog = loader.gameplay_catalog().expect("PAL4 gameplay catalog");
            director.set_menu_preview(super::menu_preview::Pal4MenuPreview::new(
                loader,
                rendering_engine.clone(),
                cache,
                catalog,
            ));
        }
        // Every story director shares the pre-warmed overlay. Headless
        // callers without a texture cache retain the synchronous fallback.
        if let Some(overlay) = self.prepare_loading_overlay() {
            director.set_loading_overlay(overlay);
        }

        #[cfg(feature = "agent")]
        if let Some(bridge) = agent_bridge {
            bridge.set_rendering_engine(rendering_engine);
            director.set_agent_bridge(bridge);
        }

        director
    }
}
