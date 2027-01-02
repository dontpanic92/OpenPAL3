use std::cell::RefCell;
use std::rc::Rc;

use crosscom::ComRc;
use radiance::comdef::{IApplication, IApplicationExt, IDirector};
use radiance_scripting::comdef::services::{IAppService, IAppServiceImpl};
use radiance_scripting::services::ImguiTextureCache;
use radiance_scripting::{ScriptHost, install_imgui_ui_renderer_with_cache, wrap_director};
use shared::config::YaobowConfig;

use crate::GameType;
use crate::directors::DevToolsAssetLoader;
use crate::services::editor_host_context::EditorHostContext;
use shared::config_service::ConfigService;

pub struct AppService {
    app: ComRc<IApplication>,
    config: Rc<RefCell<YaobowConfig>>,
    script_host: Rc<ScriptHost>,
    textures: Rc<RefCell<ImguiTextureCache>>,
}

radiance_scripting::ComObject_AppService!(super::AppService);

impl AppService {
    pub fn create(
        app: ComRc<IApplication>,
        config: Rc<RefCell<YaobowConfig>>,
        script_host: Rc<ScriptHost>,
    ) -> ComRc<IAppService> {
        let factory = app.engine().borrow().rendering_component_factory();
        let textures = Rc::new(RefCell::new(ImguiTextureCache::new(factory)));
        ComRc::from_object(Self {
            app,
            config,
            script_host,
            textures,
        })
    }

    /// Variant used by the welcome bootstrap so the welcome page and the
    /// later main editor share the same imgui texture cache (otherwise
    /// previewer com_ids registered by `IPreviewerHub` would not resolve).
    pub fn create_with_textures(
        app: ComRc<IApplication>,
        config: Rc<RefCell<YaobowConfig>>,
        script_host: Rc<ScriptHost>,
        textures: Rc<RefCell<ImguiTextureCache>>,
    ) -> ComRc<IAppService> {
        ComRc::from_object(Self {
            app,
            config,
            script_host,
            textures,
        })
    }
}

impl IAppServiceImpl for AppService {
    fn open_game(&self, ordinal: i32) -> Option<ComRc<IDirector>> {
        let game = game_from_ordinal(ordinal)?;
        let asset_path = self.config.borrow().asset_path_for(game).to_string();
        if asset_path.is_empty() {
            log::warn!(
                "no asset path configured for {}; script should route to settings",
                game.full_name()
            );
            return None;
        }

        // Build a per-game vfs and asset loader.
        let factory = self.app.engine().borrow().rendering_component_factory();
        let packfs::MountedAssets {
            vfs: raw_vfs,
            catalog,
            warnings,
        } = match editor_core::installation::mount_configured(asset_path.as_ref(), game) {
            Ok(mounts) => mounts,
            Err(error) => {
                log::error!("Could not open {}: {error:#}", game.config_key());
                return None;
            }
        };
        for warning in warnings {
            log::warn!("{warning}");
        }
        let overlay = crate::services::project_overlay::new_shared_overlay_index();
        // Mount the project preview overlay now, while the VFS is still
        // owned (pre-`Rc`), at the highest priority so a later-opened
        // project's staged changes are served ahead of the base
        // packages just mounted above. See `services::project_overlay`
        // for why this sidesteps `MiniFs::mount`'s by-value signature
        // once the VFS is shared behind an `Rc` (as it is immediately
        // below and in every asset loader variant).
        let raw_vfs = raw_vfs.mount(
            "/",
            crate::services::project_overlay::ProjectOverlayStore::new(overlay.clone()),
        );
        let asset_loader = match game {
            GameType::PAL4 => {
                DevToolsAssetLoader::Pal4(shared::openpal4::asset_loader::AssetLoader::new(
                    factory.clone(),
                    self.app.engine().borrow().audio_engine(),
                    self.app.engine().borrow().input_engine(),
                    raw_vfs,
                ))
            }
            GameType::PAL5 => {
                DevToolsAssetLoader::Pal5(shared::openpal5::asset_loader::AssetLoader::new(
                    factory.clone(),
                    Rc::new(raw_vfs),
                    game,
                    &asset_path,
                ))
            }
            GameType::SWD5 | GameType::SWDHC | GameType::SWDCF => {
                DevToolsAssetLoader::Swd5(shared::openswd5::asset_loader::AssetLoader::new(
                    factory.clone(),
                    Rc::new(raw_vfs),
                    game,
                ))
            }
            _ => DevToolsAssetLoader::Pal3(Rc::new(
                shared::openpal3::asset_manager::AssetManager::new(
                    factory.clone(),
                    Rc::new(raw_vfs),
                ),
            )),
        };
        let vfs_rc = asset_loader.vfs_rc();

        self.app
            .set_title(&format!("妖弓编辑器 - {}", game.app_name()));

        let engine = self.app.engine();
        let engine = engine.borrow();

        // Build a fresh editor host context bound to the opened game's vfs
        // and assets.
        let editor_app_service = AppService::create_with_textures(
            self.app.clone(),
            self.config.clone(),
            self.script_host.clone(),
            self.textures.clone(),
        );
        let cfg_service =
            ConfigService::create_with_ui(self.config.clone(), Some(engine.ui_manager()));

        let host_ctx = EditorHostContext::create_for_game(
            engine.scene_manager(),
            engine.audio_engine(),
            factory.clone(),
            engine.input_engine(),
            editor_app_service,
            cfg_service,
            self.textures.clone(),
            vfs_rc,
            asset_loader,
            game,
            engine.rendering_engine(),
            Rc::new(catalog),
            overlay,
            std::path::PathBuf::from(&asset_path),
        );

        let host_id = self.script_host.intern(host_ctx);
        let host_box = self
            .script_host
            .foreign_box(
                "yaobow_editor.comdef.editor_services.IEditorHostContext",
                host_id,
            )
            .ok()?;
        let director_data = self
            .script_host
            .call_returning_data("init_main_editor", vec![host_box])
            .ok()?;

        // Reverse-wrap via the runtime-typed CCW factory. The fat
        // CCW gives both `IDirector` (for `SceneManager`) and
        // `IUiLayer` (for the engine UI renderer) from a single
        // wrap, so we don't need a follow-up QI.
        let runtime_handle = self.script_host.runtime_handle();
        let director: ComRc<IDirector> = wrap_director(&runtime_handle, director_data).ok()?;

        drop(engine);
        install_imgui_ui_renderer_with_cache(&self.app, self.textures.clone());

        Some(director)
    }

    fn exit(&self) {
        self.app.request_exit();
    }

    fn set_title(&self, title: &str) {
        self.app.set_title(title);
    }
}

fn game_from_ordinal(ordinal: i32) -> Option<GameType> {
    GameType::from_ordinal(ordinal)
}
