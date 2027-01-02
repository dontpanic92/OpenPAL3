//! PAL3/PAL3A launch service. Native menu directors call back into
//! this service to construct adventures, play media, and exit the app.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;

#[cfg(feature = "agent")]
use agent_server::{AgentCommand, AgentError, AgentResponse};
use crosscom::ComRc;
use packfs::init_virtual_fs;
use radiance::audio::Codec as AudioCodec;
use radiance::comdef::{IApplication, IApplicationExt, IDirector, ISceneManager, IUiLayer};
use radiance::input::InputEngine;
#[cfg(feature = "agent")]
use radiance::input::SyntheticInputBridge;
use radiance::radiance::{UiLayerBand, UiLayerHandle};
use radiance::video::Codec as VideoCodec;
use radiance_scripting::comdef::services::IAudioSource;
use radiance_scripting::comdef::services::ISpriteService;
use radiance_scripting::comdef::services::IVideoHandle;
use radiance_scripting::services::AudioSource;
use radiance_scripting::services::ImguiTextureCache;
use radiance_scripting::services::SpriteService;
use shared::GameType;
#[cfg(feature = "agent")]
use shared::agent_common::AgentBridge;
use shared::loaders::video_handle::VideoHandle;
#[cfg(feature = "agent")]
use shared::openpal3::agent::{Pal3DispatchCtx, dispatch_pal3_command};
use shared::openpal3::asset_manager::AssetManager;
use shared::openpal3::comdef::{
    IAdventureDirector, IPal3DialogRenderer, IPal3Service, IPal3ServiceImpl, IPal3StatusRenderer,
    IPal3UiAtlas,
};
use shared::openpal3::dialog::Pal3DialogRenderer;
use shared::openpal3::directors::AdventureDirector;
use shared::openpal3::movie_gallery::{MovieUnlocks, Pal3MovieGallery, record_movie};
use shared::openpal3::save_slots::{Pal3SaveSlots, record_selected_slot, slot_count_for};
use shared::openpal3::states::persistent_state::PersistentState;
use shared::openpal3::ui::{
    Pal3StartMenuDirector, Pal3StatusRenderer, Pal3TitleSounds, SaveBrowserSound, SaveFont,
};
use shared::openpal3::ui_atlas::{AtlasManifest, Pal3UiAtlas};
use shared::scripting::sce::fade::FadeController;
use shared::scripting::sce::vm::SceExecutionOptions;

use crate::openpal3::debug_layer::OpenPal3DebugLayer;
use crate::openpal3::sce_proc_hooks::SceRestHooks;

/// Map a script/registry game ordinal to the PAL3-family `GameType`.
/// PAL3 and PAL3A share `Pal3Service`; anything else defaults to PAL3.
fn game_from_ordinal(ordinal: i32) -> GameType {
    match GameType::from_ordinal(ordinal) {
        Some(GameType::PAL3A) => GameType::PAL3A,
        _ => GameType::PAL3,
    }
}

pub struct Pal3Service {
    app: ComRc<IApplication>,
    /// App-lifetime `AssetManager` cache, keyed by asset path. The
    /// start menu and the adventure director both go through the same
    /// instance so a `New Game` after browsing the menu doesn't
    /// re-mount the vfs or re-decode assets.
    asset_managers: RefCell<HashMap<String, Rc<AssetManager>>>,
    fades: Rc<RefCell<FadeController>>,
    // Keep the accepted click alive when New Game replaces the title director.
    title_sounds: RefCell<Option<Pal3TitleSounds>>,
    /// Imgui texture cache shared by the generic sprite/atlas loaders
    /// (`create_sprite_service` / `create_ui_atlas`) and the dialog
    /// renderer to upload + frame-gate UI textures. Installed once at
    /// boot by `YaobowApplicationLoader::on_loading`; the loaders return
    /// `None` when this slot is empty.
    texture_cache: RefCell<Option<Rc<RefCell<ImguiTextureCache>>>>,
    thumbnail_uploader: RefCell<Option<radiance_scripting::services::sprite::SpriteUploader>>,
    /// Set once on `create_director` so `request_exit` doesn't need
    /// to re-look-up the install path. Not strictly required; useful
    /// for diagnostics.
    last_asset_path: RefCell<Option<String>>,
    /// Game variant for the active launch, set on `create_director`.
    /// PAL3 and PAL3A share this service; this selects per-game assets
    /// such as the start-menu BGM track. Defaults to PAL3.
    last_game: Cell<GameType>,
    /// True when `create_director` has been called at least once and
    /// the debug layer install is pending. Drained by `pump_pre_update`
    /// before the next engine tick (i.e. outside any `engine.borrow()`
    /// scope) so we can register the debug-overlay UI layer on the
    /// `UiManager` without aliasing the title director's update path.
    pending_debug_install: Cell<bool>,
    debug_layer_installed: Cell<bool>,
    /// RAII handle for the registered PAL3 debug overlay UI layer. Held
    /// for the service lifetime so the layer stays registered; dropping
    /// it unregisters the overlay.
    debug_layer_handle: RefCell<Option<UiLayerHandle>>,
    /// Once-per-process latch for the LOGO.bik intro. Set to true on
    /// the first successful `play_intro_movie` call; subsequent calls
    /// return `None` so re-entry into the start menu (e.g. exit-to-menu
    /// from a future Adventure flow) skips the intro.
    intro_played: Cell<bool>,
    /// Agent-server bridge. `None` when no `--agent-port` flag was
    /// passed; `Some(_)` enables [`Self::pump_agent`] and makes
    /// every fresh `AdventureDirector` honor pause/step + see
    /// synthetic input.
    #[cfg(feature = "agent")]
    agent_bridge: RefCell<Option<Rc<AgentBridge>>>,
}

ComObject_Pal3Service!(super::Pal3Service);

impl Pal3Service {
    pub fn create(app: ComRc<IApplication>) -> ComRc<IPal3Service> {
        ComRc::from_object(Self {
            app,
            asset_managers: RefCell::new(HashMap::new()),
            fades: Rc::new(RefCell::new(FadeController::default())),
            title_sounds: RefCell::new(None),
            texture_cache: RefCell::new(None),
            thumbnail_uploader: RefCell::new(None),
            last_asset_path: RefCell::new(None),
            last_game: Cell::new(GameType::PAL3),
            pending_debug_install: Cell::new(false),
            debug_layer_installed: Cell::new(false),
            debug_layer_handle: RefCell::new(None),
            intro_played: Cell::new(false),
            #[cfg(feature = "agent")]
            agent_bridge: RefCell::new(None),
        })
    }

    /// Install the imgui texture cache so the sprite/atlas loaders and
    /// dialog renderer can upload UI textures. Called once at boot.
    pub fn set_texture_cache(&self, cache: Rc<RefCell<ImguiTextureCache>>) {
        *self.thumbnail_uploader.borrow_mut() = Some(
            radiance_scripting::services::sprite::SpriteUploader::new(&cache.borrow()),
        );
        *self.texture_cache.borrow_mut() = Some(cache);
    }

    fn build_start_menu(&self, asset_path: &str) -> ComRc<IDirector> {
        #[cfg(wgpu_web)]
        log::info!("Web boot: loading PAL3 menu resources");
        let assets = self.asset_manager_for(asset_path);
        let font = self.build_save_font(&assets);
        let engine = self.app.engine().borrow().audio_engine();
        let sounds = SaveBrowserSound::ALL.map(|cue| {
            let name = cue.asset();
            match assets.load_snd_data(name) {
                Ok(data) => {
                    let mut source =
                        engine.create_source_for_channel(radiance::audio::AudioChannel::Sound);
                    source.set_data(data, AudioCodec::Wav);
                    Some(source)
                }
                Err(error) => {
                    log::warn!("Cannot load PAL3 title UI sound {name}: {error}");
                    None
                }
            }
        });
        let sounds = Rc::new(RefCell::new(sounds));
        self.title_sounds.replace(Some(sounds.clone()));
        Pal3StartMenuDirector::create_with_save_assets(
            ComRc::from_self(self),
            radiance_scripting::services::InputService::create(self.input_engine_for_director()),
            asset_path,
            font,
            sounds,
            (assets.game() == GameType::PAL3A).then(|| {
                shared::openpal3::completion::prompt(&assets, "Lang444", "是否继承通关存档？")
            }),
            Some(assets),
        )
    }

    fn build_save_font(&self, assets: &AssetManager) -> Option<Rc<SaveFont>> {
        let uploader = self.thumbnail_uploader.borrow().clone()?;
        match SaveFont::load(assets.vfs(), uploader) {
            Ok(font) => Some(Rc::new(font)),
            Err(error) => {
                log::warn!("Cannot load PAL3 UI bitmap font: {error}");
                None
            }
        }
    }

    /// Build the shared native PAL3/PAL3A dialog renderer outside UI drawing,
    /// so its initial sprite uploads can borrow the texture cache.
    fn build_dialog_renderer(&self, asset_mgr: Rc<AssetManager>) -> ComRc<IPal3DialogRenderer> {
        let texture_cache = self.texture_cache.borrow().clone().expect(
            "Pal3Service::build_dialog_renderer called before the texture cache was installed. \
             YaobowApplicationLoader must call Pal3Service::set_texture_cache at boot.",
        );
        let sprites = SpriteService::create_with_options(
            asset_mgr.vfs_rc(),
            texture_cache,
            radiance_scripting::SpriteImportOptions {
                flip_dds_vertically: true,
            },
        );
        Pal3DialogRenderer::create_for_game(sprites, asset_mgr.game())
    }

    fn build_status_renderer(&self, asset_mgr: Rc<AssetManager>) -> ComRc<IPal3StatusRenderer> {
        let texture_cache = self.texture_cache.borrow().clone().expect(
            "Pal3Service::build_status_renderer called before the texture cache was installed. \
             YaobowApplicationLoader must call Pal3Service::set_texture_cache at boot.",
        );
        let sprites = SpriteService::create_with_options(
            asset_mgr.vfs_rc(),
            texture_cache,
            radiance_scripting::SpriteImportOptions {
                flip_dds_vertically: true,
            },
        );
        let font = self.build_save_font(&asset_mgr);
        let atlas = self
            .build_ui_atlas(asset_mgr)
            .expect("Pal3Service::build_status_renderer: failed to build UI atlas");
        Pal3StatusRenderer::create_with_save_font(
            sprites,
            atlas,
            Some(radiance_scripting::services::InputService::create(
                self.input_engine_for_director(),
            )),
            font,
        )
    }

    /// Build the PAL3 `UI_opt.tli` atlas adapter for a given adventure
    /// asset_mgr (shared with `create_ui_atlas`, but threaded directly
    /// into the status renderer so the in-game menu screen can resolve
    /// `ui/GameMainUI/*` sprites). Requires the texture cache.
    fn build_ui_atlas(&self, asset_mgr: Rc<AssetManager>) -> Option<ComRc<IPal3UiAtlas>> {
        let cache = self.texture_cache.borrow().clone()?;
        let sprites = SpriteService::create_with_options(
            asset_mgr.vfs_rc(),
            cache,
            radiance_scripting::SpriteImportOptions {
                flip_dds_vertically: true,
            },
        );
        let kind = match self.last_game.get() {
            GameType::PAL3A => AtlasManifest::Plug,
            _ => AtlasManifest::Tli,
        };
        let manifest = common::store_ext::StoreExt2::read_to_end(
            asset_mgr.vfs(),
            Pal3UiAtlas::manifest_path(kind),
        )
        .ok()?;
        let positions = Pal3UiAtlas::positions_path(kind)
            .and_then(|path| common::store_ext::StoreExt2::read_to_end(asset_mgr.vfs(), path).ok());
        Some(Pal3UiAtlas::create_with_positions(
            sprites,
            &manifest,
            positions.as_deref(),
            kind,
        ))
    }

    /// Returns the cached `AssetManager` for `asset_path`, mounting
    /// the vfs + building one on first use.
    fn asset_manager_for(&self, asset_path: &str) -> Rc<AssetManager> {
        if let Some(am) = self.asset_managers.borrow().get(asset_path) {
            return am.clone();
        }

        let engine_rc = self.app.engine();
        let engine = engine_rc.borrow();
        let component_factory = engine.rendering_component_factory();
        drop(engine);

        #[cfg(wgpu_web)]
        log::info!("Web boot: indexing local game CPK tables");
        let vfs = init_virtual_fs(&PathBuf::from(asset_path), None);
        #[cfg(wgpu_web)]
        log::info!("Web boot: local VFS mounted");
        let am = Rc::new(AssetManager::new_for_game(
            component_factory,
            Rc::new(vfs),
            self.last_game.get(),
        ));
        self.asset_managers
            .borrow_mut()
            .insert(asset_path.to_string(), am.clone());
        am
    }

    fn install_debug_layer_once(&self) {
        // Called by `pump_pre_update` *outside* any outstanding engine
        // borrow. Calling `borrow_mut()` from inside `create_director`
        // would alias the title director's update path
        // (`engine.borrow().update() -> scene_manager.update() ->
        // title_director.update() -> host.pal3().create_director`)
        // and panic at runtime. The pending-flag indirection makes the
        // install deterministic AND safe.
        if self.debug_layer_installed.get() {
            return;
        }
        let engine_rc = self.app.engine();
        let engine = engine_rc.borrow();
        let input_engine = engine.input_engine();
        let scene_manager = engine.scene_manager().clone();
        let ui = engine.ui_manager();
        let layer: ComRc<IUiLayer> = ComRc::from_object(OpenPal3DebugLayer::new(
            input_engine,
            scene_manager,
            ui.clone(),
        ));
        // Register in the DebugOverlay band so the overlay draws on top
        // of game UI. Keep the handle alive for the service lifetime;
        // dropping it would unregister the layer.
        let handle = ui.register_ui_layer(UiLayerBand::DebugOverlay, layer);
        *self.debug_layer_handle.borrow_mut() = Some(handle);
        drop(engine);
        self.debug_layer_installed.set(true);
    }

    /// App-lifetime pre-update hook driven by
    /// `YaobowApplicationLoader::on_updating` (which runs *before*
    /// `engine.borrow().update()` each frame). Installs the PAL3 debug
    /// layer when a previous `create_director` queued it. No-op
    /// otherwise.
    pub fn pump_pre_update(&self) {
        if self.pending_debug_install.get() {
            self.pending_debug_install.set(false);
            self.install_debug_layer_once();
        }
        let Some(current) = self.active_adventure_director_owned() else {
            return;
        };
        let return_to_menu = current
            .inner::<AdventureDirector>()
            .sce_vm_mut()
            .state_mut()
            .take_menu_exit()
            || current
                .inner::<AdventureDirector>()
                .take_minigame_return_to_cover();
        if return_to_menu {
            let path = self.last_asset_path.borrow().clone();
            if let Some(path) = path {
                let menu = self.build_start_menu(&path);
                current
                    .inner::<AdventureDirector>()
                    .sce_vm_mut()
                    .global_state_mut()
                    .bgm_source()
                    .stop();
                let scene_manager = self.app.engine().borrow().scene_manager().clone();
                scene_manager.unload_all_scenes();
                scene_manager.set_director(menu);
            } else {
                log::error!("Cannot return to the PAL3 menu: launch context is unavailable");
            }
            return;
        }
        let slot = current
            .inner::<AdventureDirector>()
            .sce_vm()
            .state()
            .take_menu_load();
        let Some(slot) = slot else {
            let rendering_engine = self.app.engine().borrow().rendering_engine();
            current
                .inner::<AdventureDirector>()
                .sce_vm()
                .state()
                .render_menu_preview(&mut *rendering_engine.borrow_mut());
            return;
        };
        let path = self.last_asset_path.borrow().clone();
        if let Some(director) = path.and_then(|path| self.load_adventure_director(&path, slot)) {
            self.app
                .engine()
                .borrow()
                .scene_manager()
                .set_director(director);
        } else {
            current
                .inner::<AdventureDirector>()
                .sce_vm()
                .state()
                .report_menu_load_failed();
        }
    }

    /// Install the agent bridge so the next `create_adventure_director`
    /// / `load_adventure_director` plumbs synthetic input + pause/step
    /// gating into the new director. Called once at boot by
    /// `YaobowApplicationLoader` when `--pal3 --agent-port` is in
    /// effect.
    #[cfg(feature = "agent")]
    pub fn set_agent_bridge(&self, bridge: Rc<AgentBridge>) {
        // Forward to any director already installed so a bridge
        // attached mid-session takes effect immediately.
        if let Some(adv) = self.active_adventure_director_owned() {
            adv.inner::<AdventureDirector>()
                .set_agent_bridge(bridge.clone());
        }
        *self.agent_bridge.borrow_mut() = Some(bridge);
    }

    /// Retire the previous frame's synthetic-input edges, drain the
    /// agent-server command queue, dispatch each command against PAL3
    /// state, then publish frame telemetry. Called once per frame by
    /// `YaobowApplicationLoader::on_updating` (before the engine
    /// tick), so commands land before the active director runs.
    #[cfg(feature = "agent")]
    pub fn pump_agent(&self, delta_sec: f32) {
        let bridge = match self.agent_bridge.borrow().as_ref() {
            Some(b) => b.clone(),
            None => return,
        };

        // Retire the *previous* frame's synthetic-input edges before
        // injecting this frame's. `AdventureDirector::update` runs
        // during `engine.update`, i.e. *after* this hook, so an edge
        // injected below must survive until the next pump to be
        // observable at all. Clearing at the end of this function
        // instead would wipe every tap before the director polls it.
        bridge.input_bridge.borrow().end_frame();

        // Lazily wire the rendering engine so `/v1/screenshot` works
        // before any director has set it on the bridge.
        if bridge.rendering_engine.borrow().is_none() {
            let engine = self.app.engine().borrow().rendering_engine();
            bridge.set_rendering_engine(engine);
        }

        // Drain the queue once (single drainer for this game).
        let mut envelopes = Vec::new();
        if let Some(consumer) = bridge.consumer.borrow().as_ref() {
            consumer.drain(|env| envelopes.push(env));
        }

        let scene_manager = self.app.engine().borrow().scene_manager().clone();

        for env in envelopes {
            // Mode-control commands install the next director on the
            // scene manager; routed here because the dispatcher (not
            // any director) owns the mode graph.
            if Self::is_mode_control_command(&env.command) {
                let response = self.dispatch_mode_control(&scene_manager, env.command.clone());
                env.reply(response);
                continue;
            }

            let active = Self::active_adventure_director(&scene_manager);
            let director_ref = active.as_ref().map(|c| c.inner::<AdventureDirector>());
            let ctx = Pal3DispatchCtx {
                bridge: &bridge,
                director: director_ref.as_deref(),
                scene_manager: scene_manager.clone(),
            };
            let response = dispatch_pal3_command(&ctx, env.command.clone());
            env.reply(response);
        }

        // Telemetry: always advance frame counter + publish dt/fps.
        bridge.publish_frame_telemetry(delta_sec);
    }

    #[cfg(feature = "agent")]
    fn is_mode_control_command(command: &AgentCommand) -> bool {
        matches!(
            command,
            AgentCommand::EnterNewGame
                | AgentCommand::EnterLoadGame(_)
                | AgentCommand::LoadSlot(_)
                | AgentCommand::ExitGame
        )
    }

    #[cfg(feature = "agent")]
    fn dispatch_mode_control(
        &self,
        scene_manager: &ComRc<ISceneManager>,
        command: AgentCommand,
    ) -> AgentResponse {
        if let AgentCommand::ExitGame = command {
            self.app.request_exit();
            return AgentResponse::Ok;
        }

        let asset_path = match self.last_asset_path.borrow().clone() {
            Some(p) => p,
            None => {
                return AgentResponse::err(AgentError::internal(
                    "PAL3 launch asset path not set yet (no playthrough has been mounted)",
                ));
            }
        };

        let director = match command {
            AgentCommand::EnterNewGame => self.create_adventure_director(&asset_path),
            AgentCommand::EnterLoadGame(params) | AgentCommand::LoadSlot(params) => {
                // PAL3 has no in-place state reload (PAL4-style); both
                // EnterLoadGame and LoadSlot rebuild the adventure
                // director from the slot file, mirroring what the menu
                // does when the player picks a save.
                match self.load_adventure_director(&asset_path, params.slot) {
                    Some(d) => d,
                    None => {
                        return AgentResponse::err(AgentError::conflict(format!(
                            "save slot {} is missing or could not be loaded",
                            params.slot
                        )));
                    }
                }
            }
            _ => {
                return AgentResponse::err(AgentError::internal(
                    "dispatch_mode_control called with a non-mode-control command",
                ));
            }
        };
        scene_manager.set_director(director);
        AgentResponse::Ok
    }

    fn active_adventure_director(
        scene_manager: &ComRc<ISceneManager>,
    ) -> Option<ComRc<IAdventureDirector>> {
        scene_manager
            .director()
            .and_then(|d| d.query_interface::<IAdventureDirector>())
    }

    fn active_adventure_director_owned(&self) -> Option<ComRc<IAdventureDirector>> {
        let sm = self.app.engine().borrow().scene_manager().clone();
        Self::active_adventure_director(&sm)
    }

    /// Resolve the `Rc<RefCell<dyn InputEngine>>` we should hand to
    /// the next `AdventureDirector`: the agent's synthetic-input
    /// bridge when present (so `/v1/input/*` reaches the director),
    /// otherwise the real engine input.
    fn input_engine_for_director(&self) -> Rc<RefCell<dyn InputEngine>> {
        #[cfg(feature = "agent")]
        if let Some(bridge) = self.agent_bridge.borrow().as_ref() {
            // Rc<RefCell<SyntheticInputBridge>> coerces to
            // Rc<RefCell<dyn InputEngine>> at the binding site.
            let synth: Rc<RefCell<SyntheticInputBridge>> = bridge.input_bridge.clone();
            return synth;
        }
        self.app.engine().borrow().input_engine()
    }

    fn sce_options() -> SceExecutionOptions {
        SceExecutionOptions {
            proc_hooks: vec![Box::new(SceRestHooks::new())],
        }
    }

    fn new_adventure(
        &self,
        asset_path: &str,
        completion: Option<shared::openpal3::completion::CompletionSave>,
    ) -> ComRc<IDirector> {
        if self.last_game.get() == GameType::PAL3 {
            record_movie("Pal3op");
        }
        let asset_mgr = self.asset_manager_for(asset_path);
        let dialog_renderer = self.build_dialog_renderer(asset_mgr.clone());
        let status_renderer = self.build_status_renderer(asset_mgr.clone());
        let engine_rc = self.app.engine();
        let engine = engine_rc.borrow();
        let audio_engine = engine.audio_engine();
        let scene_manager = engine.scene_manager().clone();
        let ui = engine.ui_manager();
        let rendering_engine = engine.rendering_engine();
        drop(engine);
        let input_engine = self.input_engine_for_director();

        let adv = AdventureDirector::new(
            self.last_game.get().app_name(),
            asset_mgr,
            audio_engine,
            input_engine,
            ui,
            scene_manager,
            Some(Self::sce_options()),
            dialog_renderer,
            status_renderer,
            self.fades.clone(),
            completion,
        );
        adv.set_rendering_engine(rendering_engine);
        #[cfg(feature = "agent")]
        if let Some(bridge) = self.agent_bridge.borrow().as_ref() {
            adv.set_agent_bridge(bridge.clone());
        }
        if let Some(uploader) = self.thumbnail_uploader.borrow().as_ref() {
            adv.install_adventure_ui(uploader);
        }
        #[cfg(not(target_os = "vita"))]
        if let Some(cache) = self.texture_cache.borrow().as_ref() {
            adv.sce_vm().state().install_menu_preview(cache.clone());
        }
        ComRc::<IDirector>::from_object(adv)
    }
}

impl IPal3ServiceImpl for Pal3Service {
    fn create_director(&self, asset_path: &str, game_ordinal: i32) -> ComRc<IDirector> {
        *self.last_asset_path.borrow_mut() = Some(asset_path.to_string());
        let game = game_from_ordinal(game_ordinal);
        self.last_game.set(game);

        // Switch in-game text to the game-shipped font (simsun). No-op if
        // the file is missing; the editor/title selector keep the bundled
        // font. Registered once here; the engine rebuilds the atlas next
        // frame.
        #[cfg(wgpu_web)]
        log::info!("Web boot: loading local PAL3 font");
        if let Some(bytes) = shared::load_game_font(shared::GameType::PAL3, asset_path) {
            self.app
                .engine()
                .borrow()
                .ui_manager()
                .add_game_font(&bytes, shared::GameType::PAL3.ui_font_scale());
        }

        // Warm the AssetManager up front so the menu + adventure
        // director see a consistent VFS. The debug layer install needs
        // an exclusive engine borrow, which is not safe to take from
        // inside the title director's update path that called us; we
        // queue it for the next `pump_pre_update`.
        #[cfg(wgpu_web)]
        log::info!("Web boot: local font checked");
        let _ = self.asset_manager_for(asset_path);
        self.pending_debug_install.set(true);

        self.build_start_menu(asset_path)
    }

    fn create_adventure_director(&self, asset_path: &str) -> ComRc<IDirector> {
        self.new_adventure(asset_path, None)
    }

    fn has_completion_save(&self) -> bool {
        if self.last_game.get() != GameType::PAL3A {
            return false;
        }
        match shared::openpal3::completion::CompletionSave::load() {
            Ok(save) => save.is_some(),
            Err(error) => {
                log::error!("Cannot open PAL3A completion slot: {error:#}");
                false
            }
        }
    }

    fn create_adventure_with_completion(&self, asset_path: &str) -> Option<ComRc<IDirector>> {
        if self.last_game.get() != GameType::PAL3A {
            return None;
        }
        match shared::openpal3::completion::CompletionSave::load() {
            Ok(Some(save)) => Some(self.new_adventure(asset_path, Some(save))),
            Ok(None) => None,
            Err(error) => {
                log::error!("Cannot load PAL3A completion slot: {error:#}");
                None
            }
        }
    }

    fn load_adventure_director(&self, asset_path: &str, slot: i32) -> Option<ComRc<IDirector>> {
        if !(1..=self.save_slot_count()).contains(&slot) {
            return None;
        }
        let asset_mgr = self.asset_manager_for(asset_path);
        let dialog_renderer = self.build_dialog_renderer(asset_mgr.clone());
        let status_renderer = self.build_status_renderer(asset_mgr.clone());
        let engine_rc = self.app.engine();
        let engine = engine_rc.borrow();
        let audio_engine = engine.audio_engine();
        let scene_manager = engine.scene_manager().clone();
        let ui = engine.ui_manager();
        let rendering_engine = engine.rendering_engine();
        drop(engine);
        let input_engine = self.input_engine_for_director();

        let adv = AdventureDirector::load(
            self.last_game.get().app_name(),
            asset_mgr,
            audio_engine,
            input_engine,
            ui,
            scene_manager,
            Some(Self::sce_options()),
            slot,
            dialog_renderer,
            status_renderer,
            self.fades.clone(),
        )?;
        adv.set_rendering_engine(rendering_engine);
        #[cfg(feature = "agent")]
        if let Some(bridge) = self.agent_bridge.borrow().as_ref() {
            adv.set_agent_bridge(bridge.clone());
        }
        if let Some(uploader) = self.thumbnail_uploader.borrow().as_ref() {
            adv.install_adventure_ui(uploader);
        }
        #[cfg(not(target_os = "vita"))]
        if let Some(cache) = self.texture_cache.borrow().as_ref() {
            adv.sce_vm().state().install_menu_preview(cache.clone());
        }
        if let Err(error) = record_selected_slot(self.last_game.get().app_name(), slot) {
            log::warn!("Failed to remember loaded save slot: {error}");
        }
        Some(ComRc::<IDirector>::from_object(adv))
    }

    fn save_slot_exists(&self, slot: i32) -> bool {
        if slot < 1 || slot > self.save_slot_count() {
            return false;
        }
        PersistentState::try_load(self.last_game.get().app_name(), slot).is_ok()
    }

    fn save_slot_count(&self) -> i32 {
        slot_count_for(self.last_game.get().app_name())
    }

    fn save_slots(&self) -> ComRc<shared::openpal3::comdef::IPal3SaveSlots> {
        let scene_names = self
            .last_asset_path
            .borrow()
            .as_ref()
            .map(|path| self.asset_manager_for(path).scene_names());
        Pal3SaveSlots::snapshot_with_thumbnails(
            self.last_game.get().app_name(),
            self.thumbnail_uploader.borrow().as_ref(),
            scene_names.as_deref(),
        )
    }

    fn delete_save_slot(&self, slot: i32) -> bool {
        match shared::openpal3::save_slots::delete_slot(self.last_game.get().app_name(), slot) {
            Ok(()) => true,
            Err(error) => {
                log::warn!("Failed to delete save slot {slot}: {error}");
                false
            }
        }
    }

    fn load_menu_bgm(&self, asset_path: &str) -> Option<ComRc<IAudioSource>> {
        let asset_mgr = self.asset_manager_for(asset_path);
        let engine_rc = self.app.engine();
        let audio_engine = engine_rc.borrow().audio_engine();
        drop(engine_rc);
        // PAL3A's menu BGM track differs from PAL3's. Both share this
        // service; pick by the game variant captured in create_director.
        let track = match self.last_game.get() {
            GameType::PAL3A => "P01",
            _ => "PI01",
        };
        // Missing optional menu music should not abort a browser build
        // that cannot recover from a panic.
        let data = asset_mgr.try_load_music_data(track).ok()?;
        let mut source =
            audio_engine.create_source_for_channel(radiance::audio::AudioChannel::Music);
        source.set_data(data, AudioCodec::Mp3);
        Some(AudioSource::create(source))
    }

    fn create_sprite_service(&self, asset_path: &str) -> Option<ComRc<ISpriteService>> {
        let cache = self.texture_cache.borrow().clone()?;
        let asset_mgr = self.asset_manager_for(asset_path);
        Some(SpriteService::create_with_options(
            asset_mgr.vfs_rc(),
            cache,
            radiance_scripting::SpriteImportOptions {
                flip_dds_vertically: true,
            },
        ))
    }

    fn create_ui_atlas(&self, asset_path: &str) -> Option<ComRc<IPal3UiAtlas>> {
        let sprites = self.create_sprite_service(asset_path)?;
        let asset_mgr = self.asset_manager_for(asset_path);
        // PAL3A replaces PAL3's text UI_opt.tli with the UIArtist.plug
        // manifest. Pick the format by the active game variant.
        let kind = match self.last_game.get() {
            GameType::PAL3A => AtlasManifest::Plug,
            _ => AtlasManifest::Tli,
        };
        let manifest = common::store_ext::StoreExt2::read_to_end(
            asset_mgr.vfs(),
            Pal3UiAtlas::manifest_path(kind),
        )
        .ok()?;
        let positions = Pal3UiAtlas::positions_path(kind)
            .and_then(|path| common::store_ext::StoreExt2::read_to_end(asset_mgr.vfs(), path).ok());
        Some(Pal3UiAtlas::create_with_positions(
            sprites,
            &manifest,
            positions.as_deref(),
            kind,
        ))
    }

    fn exit_app(&self) {
        self.app.request_exit();
    }

    fn movie_gallery(
        &self,
        asset_path: &str,
    ) -> Option<ComRc<shared::openpal3::comdef::IPal3MovieGallery>> {
        let game = self.last_game.get();
        matches!(game, GameType::PAL3 | GameType::PAL3A).then(|| {
            Pal3MovieGallery::snapshot_for_game(game, self.asset_manager_for(asset_path).vfs())
        })
    }

    fn minigame_gallery(
        &self,
        asset_path: &str,
    ) -> Option<ComRc<shared::openpal3::comdef::IPal3MinigameGallery>> {
        (self.last_game.get() == GameType::PAL3).then(|| {
            shared::openpal3::minigames::Pal3MinigameGallery::snapshot(
                self.asset_manager_for(asset_path).vfs(),
            )
        })
    }

    fn start_cover_minigame(&self, asset_path: &str, index: i32) -> Option<ComRc<IDirector>> {
        use shared::openpal3::minigames::{MinigameKind, MinigameUnlocks};

        if self.last_game.get() != GameType::PAL3 {
            return None;
        }
        let kind = usize::try_from(index)
            .ok()
            .and_then(MinigameKind::from_index)?;
        if !MinigameUnlocks::load(&MinigameUnlocks::path())
            .ok()?
            .is_unlocked(kind)
        {
            return None;
        }

        let asset_mgr = self.asset_manager_for(asset_path);
        let dialog_renderer = self.build_dialog_renderer(asset_mgr.clone());
        let status_renderer = self.build_status_renderer(asset_mgr.clone());
        let engine_rc = self.app.engine();
        let engine = engine_rc.borrow();
        let audio_engine = engine.audio_engine();
        let scene_manager = engine.scene_manager().clone();
        let ui = engine.ui_manager();
        let rendering_engine = engine.rendering_engine();
        drop(engine);
        let input_engine = self.input_engine_for_director();

        let adv = AdventureDirector::new_for_cover_minigame(
            self.last_game.get().app_name(),
            asset_mgr,
            audio_engine,
            input_engine,
            ui,
            scene_manager,
            Some(Self::sce_options()),
            dialog_renderer,
            status_renderer,
            self.fades.clone(),
        );
        adv.set_rendering_engine(rendering_engine);
        #[cfg(feature = "agent")]
        if let Some(bridge) = self.agent_bridge.borrow().as_ref() {
            adv.set_agent_bridge(bridge.clone());
        }
        if let Some(uploader) = self.thumbnail_uploader.borrow().as_ref() {
            adv.install_adventure_ui(uploader);
        }
        #[cfg(not(target_os = "vita"))]
        if let Some(cache) = self.texture_cache.borrow().as_ref() {
            adv.sce_vm().state().install_menu_preview(cache.clone());
        }
        match kind {
            MinigameKind::Mountain => adv.start_hide_and_seek(true),
            MinigameKind::Appraisal => adv.start_appraisal(true),
            MinigameKind::Skiing => adv.start_skiing(true),
        }
        Some(ComRc::<IDirector>::from_object(adv))
    }

    fn replay_movie(&self, asset_path: &str, index: i32) -> Option<ComRc<IVideoHandle>> {
        let game = self.last_game.get();
        let catalog = shared::openpal3::movie_gallery::movies_for_game(game);
        if catalog.is_empty()
            || !MovieUnlocks::load(&MovieUnlocks::path_for_game(game))
                .ok()?
                .unlocked_in(index, catalog.len())
        {
            return None;
        }
        let movie = catalog.get(usize::try_from(index).ok()?)?;
        let cache = self.texture_cache.borrow().clone()?;
        let asset_mgr = self.asset_manager_for(asset_path);
        let reader = asset_mgr
            .try_load_movie_data(movie)
            .map_err(|error| {
                log::warn!("Cannot replay {} movie {movie}: {error}", game.app_name());
            })
            .ok()?;
        let engine_rc = self.app.engine();
        let engine = engine_rc.borrow();
        let factory = engine.rendering_component_factory();
        let audio = engine.audio_engine();
        drop(engine);
        let mut player = factory.create_video_player();
        let (width, height) =
            player.play(factory.clone(), audio, reader, VideoCodec::Bik, false)?;
        Some(VideoHandle::create(cache, player, width, height))
    }

    fn play_intro_movie(&self, asset_path: &str) -> Option<ComRc<IVideoHandle>> {
        // PAL3A ships no intro movie; skip straight to the menu.
        if self.last_game.get() == GameType::PAL3A {
            return None;
        }
        // Once-per-process: re-entry into the menu must skip the intro.
        if self.intro_played.get() {
            return None;
        }
        let cache = self.texture_cache.borrow().clone()?;
        let asset_mgr = self.asset_manager_for(asset_path);
        let engine_rc = self.app.engine();
        let engine = engine_rc.borrow();
        let component_factory = engine.rendering_component_factory();
        let audio_engine = engine.audio_engine();
        drop(engine);

        let reader = asset_mgr.try_load_movie_data("LOGO").ok()?;
        let mut player = component_factory.create_video_player();
        let size = player.play(
            component_factory.clone(),
            audio_engine,
            reader,
            VideoCodec::Bik,
            false,
        )?;
        self.intro_played.set(true);
        Some(VideoHandle::create(cache, player, size.0, size.1))
    }
}
