pub mod yaobow_host_context;

use std::cell::RefCell;
#[cfg(feature = "gujian")]
use std::io::Cursor;
use std::rc::Rc;

#[cfg(feature = "gujian")]
use fileformats::{binrw::BinRead, npc::NpcInfoFile};

#[cfg(feature = "agent")]
use agent_server::AgentServer;
use crosscom::ComRc;
#[cfg(feature = "agent")]
use radiance::input::SyntheticInputBridge;
use radiance::{
    application::Application,
    comdef::{
        IApplication, IApplicationExt, IApplicationLoaderComponent, IComponentImpl, ISceneManager,
    },
};
use radiance_scripting::install_imgui_ui_renderer;
#[cfg(feature = "agent")]
use shared::agent_common::{
    AgentBootOptions, AgentBridge, install_global_log_sink, start_agent_server,
};
#[cfg(all(feature = "agent", feature = "pal4"))]
use shared::openpal4::agent::Pal4AgentBridge;
use shared::{GameType, config::YaobowConfig};

use crate::comdef::yaobow_services::IYaobowScriptApp;
use crate::script_source::install_script_factory;
use yaobow_host_context::YaobowHostContext;

/// Single boot-option bundle for the yaobow application. Replaces
/// the previous family of `create_application_*` / `run_*` variants
/// with a single parameter object + builder methods.
///
/// Construct via [`BootOptions::title_page`] for the title director
/// or [`BootOptions::for_game`] / [`boot_for`] for direct-boot. Chain
/// `.with_asset_path(...)` and `.with_agent_opts(...)` as needed.
#[derive(Default)]
pub struct BootOptions {
    /// `None` → title page; `Some(game)` → direct boot into `game`.
    pub initial_game: Option<GameType>,
    /// Asset path override. `None` falls back to
    /// `config.asset_path_for(initial_game)` inside
    /// `YaobowApplicationLoader::on_loading`.
    pub asset_path: Option<String>,
    /// PAL4 agent-server boot options. Only meaningful when
    /// `initial_game == Some(GameType::PAL4)`.
    #[cfg(feature = "agent")]
    pub agent_opts: Option<AgentBootOptions>,
}

impl BootOptions {
    /// No initial game → title director is installed at boot.
    pub fn title_page() -> Self {
        Self::default()
    }

    /// Direct boot into `game` with default asset path (resolved by
    /// the loader via `YaobowConfig`). Use
    /// `.with_asset_path(...)` to override.
    pub fn for_game(game: GameType) -> Self {
        Self {
            initial_game: Some(game),
            asset_path: None,
            #[cfg(feature = "agent")]
            agent_opts: None,
        }
    }

    pub fn with_asset_path(mut self, asset_path: String) -> Self {
        self.asset_path = Some(asset_path);
        self
    }

    /// Variant that accepts an `Option<String>` so call-sites that
    /// pipe through [`resolve_asset_path`] don't need a `match`.
    pub fn with_asset_path_opt(mut self, asset_path: Option<String>) -> Self {
        if let Some(p) = asset_path {
            self.asset_path = Some(p);
        }
        self
    }

    #[cfg(feature = "agent")]
    pub fn with_agent_opts(mut self, opts: AgentBootOptions) -> Self {
        self.agent_opts = Some(opts);
        self
    }

    /// Variant that accepts `Option<AgentBootOptions>` so call-sites
    /// with optional agent boot don't need a `match`.
    #[cfg(feature = "agent")]
    pub fn with_agent_opts_opt(mut self, opts: Option<AgentBootOptions>) -> Self {
        if let Some(o) = opts {
            self.agent_opts = Some(o);
        }
        self
    }
}

/// Installs the selected game services and independent script factories,
/// then launches a title directly or displays the optional selector.
pub struct YaobowApplicationLoader {
    app: ComRc<IApplication>,
    config: Rc<RefCell<YaobowConfig>>,
    /// The reverse-wrapped script app factory (`make_title_director`).
    /// Held for the loader lifetime so the script
    /// box stays rooted. Set in `on_loading`.
    factory: RefCell<Option<ComRc<IYaobowScriptApp>>>,
    /// The canonical host context, used to reach the per-game services.
    /// Set in `on_loading`.
    host_context: RefCell<Option<Rc<YaobowHostContext>>>,
    initial_game: Option<GameType>,
    initial_asset_path: RefCell<Option<String>>,
    #[cfg(feature = "agent")]
    initial_agent_opts: RefCell<Option<AgentBootOptions>>,
    /// Live PAL4 agent-server HTTP listener. Held for the loader
    /// lifetime so the listener thread is joined exactly once at
    /// process exit.
    #[cfg(feature = "agent")]
    agent_server: RefCell<Option<AgentServer>>,
}

ComObject_YaobowApplicationLoader!(super::YaobowApplicationLoader);

impl IComponentImpl for YaobowApplicationLoader {
    fn on_loading(&self) {
        self.app.set_title("妖弓 - Project Yaobow");

        // Bootstrap the script root. This also QIs the script's PAL4
        // factory surface and installs it on `Pal4Service`.
        let (factory, host_context) = install_script_factory(&self.app, self.config.clone());
        self.factory.replace(factory.clone());
        self.host_context.replace(Some(host_context.clone()));

        // Hook the imgui texture cache into Pal3Service + Pal4Service.
        let texture_cache = install_imgui_ui_renderer(&self.app);
        #[cfg(feature = "pal3-runtime")]
        host_context
            .pal3()
            .inner::<crate::openpal3::Pal3Service>()
            .set_texture_cache(texture_cache.clone());
        #[cfg(feature = "pal4")]
        host_context
            .pal4()
            .inner::<shared::openpal4::service::Pal4Service>()
            .set_texture_cache(texture_cache.clone());
        #[cfg(any(feature = "swd5", feature = "swdhc", feature = "swdcf"))]
        host_context
            .swd5()
            .inner::<shared::openswd5::service::Swd5Service>()
            .set_texture_cache(texture_cache.clone());

        let scene_manager = self.app.engine().borrow().scene_manager().clone();

        match self.initial_game {
            // CLI direct boot — skip the title director entirely and
            // route through the per-game service directly so there's
            // no one-frame title flicker before the swap.
            Some(game) => {
                #[cfg(feature = "agent")]
                let agent_requested = self.initial_agent_opts.borrow().is_some();
                let asset_path = self
                    .initial_asset_path
                    .borrow()
                    .clone()
                    .unwrap_or_else(|| self.config.borrow().asset_path_for(game).to_string());
                if let Err(err) = self.direct_boot(game, asset_path, &host_context, &scene_manager)
                {
                    log::warn!("direct-boot launch for {} failed: {err}", game.app_name());
                    #[cfg(feature = "agent")]
                    if agent_requested {
                        log::error!(
                            "agent mode requires a ready listener; refusing to continue in the title selector: {err}"
                        );
                        self.app.request_exit();
                        return;
                    }
                    self.install_title_director(&scene_manager, factory.as_ref());
                }
            }
            None => self.install_title_director(&scene_manager, factory.as_ref()),
        }
    }

    fn on_unloading(&self) {
        // Break the strong reference cycle (Pal{3,4}Service → script factory
        // → script box → host context → Pal{3,4}Service) at teardown, then
        // drop the loader's own handles so the whole graph releases.
        if let Some(host_context) = self.host_context.borrow().as_ref() {
            #[cfg(feature = "pal3-runtime")]
            host_context
                .pal3()
                .inner::<crate::openpal3::Pal3Service>()
                .clear_script_factory();
            #[cfg(feature = "pal4")]
            host_context
                .pal4()
                .inner::<shared::openpal4::service::Pal4Service>()
                .clear_script_factory();
            #[cfg(any(feature = "swd5", feature = "swdhc", feature = "swdcf"))]
            host_context
                .swd5()
                .inner::<shared::openswd5::service::Swd5Service>()
                .clear_script_factory();
        }
        self.factory.replace(None);
        self.host_context.replace(None);
    }

    /// Drives the PAL4 app-lifetime **single agent dispatcher** each
    /// frame: it is the sole drainer of the agent command queue in every
    /// mode, delegating to the active `OpenPAL4Director` in story mode
    /// (resolved from the `SceneManager`) and answering the mode-agnostic
    /// subset otherwise. No-op unless a PAL4 agent bridge was installed
    /// (`--pal4 --agent-port`). Runs before `engine.update` so commands
    /// land before the active director ticks its VM this frame.
    fn on_updating(&self, delta_sec: f32) {
        if let Some(host_context) = self.host_context.borrow().as_ref() {
            #[cfg(feature = "pal3-runtime")]
            host_context
                .pal3()
                .inner::<crate::openpal3::Pal3Service>()
                .pump_pre_update();
            #[cfg(all(feature = "pal3-runtime", feature = "agent"))]
            host_context
                .pal3()
                .inner::<crate::openpal3::Pal3Service>()
                .pump_agent(delta_sec);
            #[cfg(feature = "pal4")]
            host_context
                .pal4()
                .inner::<shared::openpal4::service::Pal4Service>()
                .pump_pre_update();
            #[cfg(all(feature = "pal4", feature = "agent"))]
            host_context
                .pal4()
                .inner::<shared::openpal4::service::Pal4Service>()
                .pump_agent(delta_sec);
            #[cfg(all(
                feature = "agent",
                any(feature = "swd5", feature = "swdhc", feature = "swdcf")
            ))]
            host_context
                .swd5()
                .inner::<shared::openswd5::service::Swd5Service>()
                .pump_agent(delta_sec);
            #[cfg(all(feature = "pal5-runtime", feature = "agent"))]
            host_context
                .pal5()
                .inner::<crate::openpal5::Pal5Service>()
                .pump_agent(delta_sec);
        }
    }
}

impl YaobowApplicationLoader {
    pub fn new(app: ComRc<IApplication>) -> Self {
        Self {
            app,
            config: Rc::new(RefCell::new(YaobowConfig::load())),
            factory: RefCell::new(None),
            host_context: RefCell::new(None),
            initial_game: None,
            initial_asset_path: RefCell::new(None),
            #[cfg(feature = "agent")]
            initial_agent_opts: RefCell::new(None),
            #[cfg(feature = "agent")]
            agent_server: RefCell::new(None),
        }
    }

    pub fn new_with_initial_game(app: ComRc<IApplication>, game: GameType) -> Self {
        let mut loader = Self::new(app);
        loader.initial_game = Some(game);
        loader
    }

    fn install_title_director(
        &self,
        scene_manager: &ComRc<ISceneManager>,
        factory: Option<&ComRc<IYaobowScriptApp>>,
    ) {
        if let Some(factory) = factory {
            scene_manager.set_director(factory.make_title_director());
        } else if let Some(game) = GameType::enabled()
            .next()
            .filter(|_| GameType::enabled().count() == 1 && self.initial_game.is_none())
        {
            let path = resolve_asset_path(game)
                .unwrap_or_else(|| self.config.borrow().asset_path_for(game).to_owned());
            let services = self.host_context.borrow();
            if let Err(error) =
                self.direct_boot(game, path, services.as_ref().unwrap(), scene_manager)
            {
                log::error!("{error}");
                self.app.request_exit();
            }
        } else {
            log::error!("No launcher available; select an enabled game explicitly");
            self.app.request_exit();
        }
    }

    /// Direct-boot path for CLI flags. Calls into the matching
    /// per-game service (or, for PAL5, the script-side factory) and
    /// installs the returned director from `on_loading` — safe
    /// because no director update is in progress here.
    fn direct_boot(
        &self,
        game: GameType,
        asset_path: String,
        host_ctx: &Rc<YaobowHostContext>,
        scene_manager: &ComRc<ISceneManager>,
    ) -> Result<(), String> {
        if !game.is_enabled() {
            return Err(format!(
                "{} support is not enabled in this build",
                game.config_key()
            ));
        }
        #[cfg(feature = "agent")]
        match game {
            #[cfg(feature = "pal3-runtime")]
            GameType::PAL3 | GameType::PAL3A => {
                self.boot_pal3_agent_if_requested(host_ctx, game)?;
            }
            #[cfg(feature = "pal4")]
            GameType::PAL4 => {
                self.boot_pal4_agent_if_requested(host_ctx)?;
            }
            #[cfg(feature = "pal5-runtime")]
            GameType::PAL5 | GameType::PAL5Q => {
                self.boot_pal5_agent_if_requested(host_ctx, game)?;
            }
            #[cfg(any(feature = "swd5", feature = "swdhc", feature = "swdcf"))]
            GameType::SWD5 | GameType::SWDHC | GameType::SWDCF => {
                self.boot_swd5_agent_if_requested(host_ctx, game)?;
            }
            _ => {}
        }
        let director = host_ctx.launch(game, &asset_path)?;

        scene_manager.set_director(director);
        self.app
            .set_title(&format!("{} - Project Yaobow", game.app_name()));
        Ok(())
    }

    /// Boot the agent server for PAL3 (mirrors
    /// [`Self::boot_pal4_agent_if_requested`]). Builds a fresh
    /// `AgentBridge`, starts the HTTP listener, and installs the
    /// bridge on `Pal3Service` so the next
    /// `create_adventure_director` plumbs synthetic input + pause
    /// gating.
    #[cfg(all(feature = "agent", feature = "pal3-runtime"))]
    fn boot_pal3_agent_if_requested(
        &self,
        host_ctx: &Rc<YaobowHostContext>,
        game: GameType,
    ) -> Result<(), String> {
        let opts = match self.initial_agent_opts.borrow_mut().take() {
            Some(opts) => opts,
            None => return Ok(()),
        };

        let bridge = Self::build_agent_bridge_and_start(
            &self.app,
            &opts,
            self.agent_server.borrow_mut(),
            &game.config_key().to_uppercase(),
        )?;

        host_ctx
            .pal3()
            .inner::<crate::openpal3::Pal3Service>()
            .set_agent_bridge(bridge);
        Ok(())
    }

    /// Boot the agent server for the SWD5 family (mirrors
    /// [`Self::boot_pal3_agent_if_requested`]). Installs the bridge on
    /// `Swd5Service` so the next `create_director` plumbs synthetic
    /// input + pause gating.
    ///
    /// `game` is only used for the listener log line, so `--swdhc` and
    /// `--swdcf` are distinguishable from `--swd5` at a glance; all
    /// three share one service and one dispatcher.
    #[cfg(all(
        feature = "agent",
        any(feature = "swd5", feature = "swdhc", feature = "swdcf")
    ))]
    fn boot_swd5_agent_if_requested(
        &self,
        host_ctx: &Rc<YaobowHostContext>,
        game: GameType,
    ) -> Result<(), String> {
        let opts = match self.initial_agent_opts.borrow_mut().take() {
            Some(opts) => opts,
            None => return Ok(()),
        };

        let bridge = Self::build_agent_bridge_and_start(
            &self.app,
            &opts,
            self.agent_server.borrow_mut(),
            &game.config_key().to_uppercase(),
        )?;

        host_ctx
            .swd5()
            .inner::<shared::openswd5::service::Swd5Service>()
            .set_agent_bridge(bridge);
        Ok(())
    }

    /// Boot the agent server for PAL5 (mirrors
    /// [`Self::boot_pal3_agent_if_requested`]). Installs the bridge on
    /// the yaobow-crate `Pal5Service` so the next `create_director`
    /// plumbs synthetic input + pause gating into the story director.
    #[cfg(all(feature = "agent", feature = "pal5-runtime"))]
    fn boot_pal5_agent_if_requested(
        &self,
        host_ctx: &Rc<YaobowHostContext>,
        game: GameType,
    ) -> Result<(), String> {
        let opts = match self.initial_agent_opts.borrow_mut().take() {
            Some(opts) => opts,
            None => return Ok(()),
        };

        let bridge = Self::build_agent_bridge_and_start(
            &self.app,
            &opts,
            self.agent_server.borrow_mut(),
            &game.config_key().to_uppercase(),
        )?;

        host_ctx
            .pal5()
            .inner::<crate::openpal5::Pal5Service>()
            .set_agent_bridge(bridge);
        Ok(())
    }

    /// Boot the PAL4 agent server (if `initial_agent_opts` is set)
    /// and install the bridge on `Pal4Service`. Called once at
    /// `on_loading` time when `--pal4 --agent-port` is in effect.
    #[cfg(all(feature = "agent", feature = "pal4"))]
    fn boot_pal4_agent_if_requested(&self, host_ctx: &Rc<YaobowHostContext>) -> Result<(), String> {
        let opts = match self.initial_agent_opts.borrow_mut().take() {
            Some(opts) => opts,
            None => return Ok(()),
        };

        let real_input = self.app.engine().borrow().input_engine();
        let synth = Rc::new(RefCell::new(SyntheticInputBridge::new(real_input)));
        let pal4_bridge = Rc::new(Pal4AgentBridge::new(synth));
        pal4_bridge.inner.set_mouse_input(
            self.app
                .engine()
                .borrow()
                .ui_manager()
                .imgui_context()
                .mouse_input(),
        );

        let log_sink = install_global_log_sink();
        let server = start_agent_server(&opts, &pal4_bridge.inner, log_sink, "PAL4")?;
        log::info!(
            "agent_server: listening on http://{} (PAL4)",
            server.local_addr()
        );
        *self.agent_server.borrow_mut() = Some(server);

        host_ctx
            .pal4()
            .inner::<shared::openpal4::service::Pal4Service>()
            .set_agent_bridge(pal4_bridge);
        Ok(())
    }

    /// Construct a generic `AgentBridge` (game-agnostic) from the
    /// real engine input, boot the HTTP listener against it, and
    /// stash the listener handle in `self.agent_server`. Returns
    /// the bridge so the caller can install it on the per-game
    /// service. Used by [`Self::boot_pal3_agent_if_requested`].
    #[cfg(feature = "agent")]
    fn build_agent_bridge_and_start(
        app: &ComRc<IApplication>,
        opts: &AgentBootOptions,
        mut server_slot: std::cell::RefMut<'_, Option<AgentServer>>,
        game_label: &str,
    ) -> Result<Rc<AgentBridge>, String> {
        let real_input = app.engine().borrow().input_engine();
        let synth = Rc::new(RefCell::new(SyntheticInputBridge::new(real_input)));
        let bridge = Rc::new(AgentBridge::new(synth));
        bridge.set_mouse_input(
            app.engine()
                .borrow()
                .ui_manager()
                .imgui_context()
                .mouse_input(),
        );

        let log_sink = install_global_log_sink();
        let server = start_agent_server(opts, &bridge, log_sink, game_label)?;
        log::info!(
            "agent_server: listening on http://{} ({})",
            server.local_addr(),
            game_label
        );
        *server_slot = Some(server);
        Ok(bridge)
    }
}

/// Convert a `GameType` to the same ordinal the script side uses
/// (via `radiance_scripting::services::game_registry`).
fn ordinal_for_game(game: GameType) -> i32 {
    for ord in 0..32 {
        if radiance_scripting::services::game_registry::ordinal_to_config_key(ord)
            == Some(game.config_key())
        {
            return ord;
        }
    }
    -1
}

/// Dev-workflow default asset path for `game`, taken from the
/// script-facing game registry so the CLI direct-boot path and the p7
/// title selector agree on where each title's assets live.
#[allow(dead_code)]
fn registry_default_asset_path(game: GameType) -> Option<String> {
    radiance_scripting::services::game_registry::default_asset_path_for_config_key(
        game.config_key(),
    )
    .filter(|path| !path.is_empty())
    .map(|path| path.to_string())
}

pub fn create_application(opts: BootOptions) -> ComRc<IApplication> {
    // Read the user's persisted SceneScaleMode preference at boot and
    // translate it into the radiance-side options. The actual logical
    // extent is derived from the live window inside
    // `create_radiance_engine` so the host doesn't have to plumb it.
    let cfg = YaobowConfig::load();
    let engine_options = radiance::rendering::RenderingEngineOptions {
        scene_scale_mode: match cfg.scene_scale_mode() {
            shared::config::SceneScaleMode::Native => radiance::rendering::SceneScaleMode::Native,
            shared::config::SceneScaleMode::Logical => radiance::rendering::SceneScaleMode::Logical,
        },
        logical_extent: None,
    };
    let app = ComRc::<IApplication>::from_object(Application::with_options(engine_options));
    let mut loader = match opts.initial_game {
        Some(game) => YaobowApplicationLoader::new_with_initial_game(app.clone(), game),
        None => YaobowApplicationLoader::new(app.clone()),
    };
    if let Some(p) = opts.asset_path {
        loader.initial_asset_path = RefCell::new(Some(p));
    }
    #[cfg(feature = "agent")]
    if let Some(a) = opts.agent_opts {
        loader.initial_agent_opts = RefCell::new(Some(a));
    }
    app.add_component(
        IApplicationLoaderComponent::uuid(),
        ComRc::from_object(loader),
    );
    app
}

/// One-shot helper: build the application from `opts`, initialize the
/// engine, apply the runtime theme, and run the main loop. Every
/// per-game CLI entry (`run_openpal3`, `run_openpal4_with_agent`, …)
/// boils down to a single call to this with a populated
/// [`BootOptions`].
pub fn run_app(opts: BootOptions) {
    let app = create_application(opts);
    app.initialize();

    // The runtime theme reads the engine's imgui context, so it can't
    // run until first-resumed has bootstrapped the engine. Register
    // as an engine-ready callback — it fires on the first run-loop
    // tick after the bootstrap, before any component on_loading
    // (and hence before any rendering).
    {
        let app2 = app.clone();
        app.add_engine_ready_callback(Box::new(move || {
            // Apply the persisted master volume to the now-bootstrapped
            // audio engine (OpenAL listener gain). Loaded fresh here so
            // it reflects any edits since process start.
            let volume = YaobowConfig::load().master_volume();
            app2.engine()
                .borrow()
                .audio_engine()
                .set_master_volume(volume);

            shared::theme_runtime::apply_runtime_theme(&app2);
        }));
    }

    app.run();
}

/// Resolve the asset path for `game`, honouring per-platform
/// fallbacks: desktop reads `YaobowConfig` and falls back to a
/// hardcoded dev path when the config slot is empty; Android / Vita
/// use platform-specific roots. Returns `None` when no asset path is
/// applicable (in which case the loader falls back to
/// `config.asset_path_for(game)` empty-string behaviour, which most
/// games accept by erroring at load time).
pub fn resolve_asset_path(game: GameType) -> Option<String> {
    #[cfg(any(target_os = "windows", target_os = "linux", target_os = "macos"))]
    {
        let configured = YaobowConfig::load().asset_path_for(game).to_string();
        if !configured.is_empty() {
            return Some(configured);
        }
        // Per-game hardcoded fallback for dev workflows — preserves
        // the legacy `OpenPalXApplicationLoader::new` defaults.
        if let GameType::PAL4 = game {
            return Some("F:\\PAL4_test".to_string());
        }
        // The SWD family defers to the script-facing game registry,
        // which already carries a distinct dev path per title. Sharing
        // it keeps the CLI direct-boot path and the p7 title selector
        // from disagreeing about where a game's assets live — the
        // previous hardcoded arm pointed SWD5 and SWDCF at the SWDHC
        // install.
        if matches!(game, GameType::SWD5 | GameType::SWDHC | GameType::SWDCF) {
            return registry_default_asset_path(game);
        }
        return None;
    }
    #[cfg(target_os = "android")]
    {
        return match game {
            GameType::PAL3 => Some("/sdcard/Games/PAL3".to_string()),
            GameType::PAL4 => Some("/sdcard/Games/PAL4".to_string()),
            _ => None,
        };
    }
    #[cfg(target_os = "ios")]
    {
        let configured = YaobowConfig::load().asset_path_for(game).to_string();
        if !configured.is_empty() {
            return Some(configured);
        }
        let docs = std::path::PathBuf::from(std::env::var_os("HOME").unwrap_or_default())
            .join("Documents");
        return Some(docs.join(game.config_key()).to_string_lossy().into_owned());
    }
    #[cfg(vita)]
    {
        return match game {
            GameType::PAL3 => Some("ux0:games/PAL3".to_string()),
            GameType::PAL4 => Some("ux0:games/PAL4".to_string()),
            _ => None,
        };
    }
    #[cfg(not(any(
        target_os = "windows",
        target_os = "linux",
        target_os = "macos",
        target_os = "ios",
        target_os = "android",
        vita
    )))]
    {
        let _ = game;
        None
    }
}

/// Convenience: a [`BootOptions`] for `game` with the asset path
/// resolved via [`resolve_asset_path`]. Used by every CLI direct-boot
/// helper so they stay one-liners.
pub fn boot_for(game: GameType) -> BootOptions {
    BootOptions::for_game(game).with_asset_path_opt(resolve_asset_path(game))
}

#[cfg(feature = "launcher")]
pub fn run_title_selection() {
    run_app(BootOptions::title_page());
}

#[cfg(feature = "pal5")]
pub fn run_openpal5() {
    run_app(boot_for(GameType::PAL5));
}

#[cfg(all(feature = "pal5", feature = "agent"))]
pub fn run_openpal5_with_agent(agent: Option<AgentBootOptions>) {
    run_app(boot_for(GameType::PAL5).with_agent_opts_opt(agent));
}

#[cfg(feature = "pal5q")]
pub fn run_openpal5q() {
    run_app(boot_for(GameType::PAL5Q));
}

#[cfg(all(feature = "pal5q", feature = "agent"))]
pub fn run_openpal5q_with_agent(agent: Option<AgentBootOptions>) {
    run_app(boot_for(GameType::PAL5Q).with_agent_opts_opt(agent));
}

#[cfg(feature = "pal4")]
pub fn run_openpal4() {
    run_app(boot_for(GameType::PAL4));
}

#[cfg(all(feature = "pal4", feature = "agent"))]
pub fn run_openpal4_with_agent(agent: Option<AgentBootOptions>) {
    run_app(boot_for(GameType::PAL4).with_agent_opts_opt(agent));
}

#[cfg(feature = "swd5")]
pub fn run_openswd5() {
    run_app(boot_for(GameType::SWD5));
}

#[cfg(all(feature = "swd5", feature = "agent"))]
pub fn run_openswd5_with_agent(agent: Option<AgentBootOptions>) {
    run_app(boot_for(GameType::SWD5).with_agent_opts_opt(agent));
}

#[cfg(feature = "swdhc")]
pub fn run_openswdhc() {
    run_app(boot_for(GameType::SWDHC));
}

#[cfg(all(feature = "swdhc", feature = "agent"))]
pub fn run_openswdhc_with_agent(agent: Option<AgentBootOptions>) {
    run_app(boot_for(GameType::SWDHC).with_agent_opts_opt(agent));
}

#[cfg(feature = "swdcf")]
pub fn run_openswdcf() {
    run_app(boot_for(GameType::SWDCF));
}

#[cfg(all(feature = "swdcf", feature = "agent"))]
pub fn run_openswdcf_with_agent(agent: Option<AgentBootOptions>) {
    run_app(boot_for(GameType::SWDCF).with_agent_opts_opt(agent));
}

#[cfg(feature = "gujian")]
pub fn run_opengujian() {
    let data = std::fs::read("F:\\PAL4\\gamedata\\scenedata\\scenedata\\q01\\N01\\npcInfo.npc")
        .expect("Gujian NPC info path must exist on this machine");
    let cam = NpcInfoFile::read(&mut Cursor::new(data));
    println!("cam: {:?}", cam);
}
