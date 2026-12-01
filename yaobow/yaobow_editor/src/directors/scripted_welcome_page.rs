//! Scripted welcome page bootstrap.
//!
//! Loads the composed editor script, wires the `EditorHostContext`,
//! calls `init(host)`, and reverse-wraps the returned director box
//! via [`wrap_director`] into a `ComRc<IDirector>`. The fat CCW
//! backs both `IDirector` and `IUiLayer` from a single wrap call, so
//! the engine's [`ImguiUiFrameRenderer`] (set up via
//! [`install_imgui_ui_renderer_with_cache`]) can QI the same director
//! to drive its `render` step inside the imgui frame scope.

use std::cell::RefCell;
use std::rc::Rc;

use crosscom::ComRc;
use radiance::comdef::{IApplication, IApplicationExt, IDirector};
use radiance_scripting::services::ImguiTextureCache;
use radiance_scripting::{
    ScriptHost, bootstrap_script_root_from_artifact, install_imgui_ui_renderer_with_cache,
    wrap_director,
};
use shared::config::YaobowConfig;

use crate::directors::app_service::AppService;
use crate::script_source::artifact as editor_script_artifact;
use crate::services::editor_host_context::EditorHostContext;
use shared::config_service::ConfigService;

/// `type_tag` for the editor-specific `IEditorHostContext`. Hard-coded
/// until per-interface tag codegen lands (step 5 of the script-source
/// refactor). Mirrors the generated `<crate>.comdef.<module>.<Iface>`
/// shape that `crosscom_protosept::interface_type_tag` produces.
const EDITOR_HOST_CONTEXT_TYPE_TAG: &str =
    "yaobow_editor.comdef.editor_services.IEditorHostContext";

pub struct ScriptedWelcomePage;

impl ScriptedWelcomePage {
    pub fn create(app: ComRc<IApplication>) -> ComRc<IDirector> {
        let config = Rc::new(RefCell::new(YaobowConfig::load()));

        let host = {
            let engine = app.engine();
            let engine = engine.borrow();
            ScriptHost::install(&engine)
        };

        let textures = build_texture_cache(&app);

        let app_service = AppService::create_with_textures(
            app.clone(),
            config.clone(),
            host.clone(),
            textures.clone(),
        );
        let imgui_ctx = app.engine().borrow().ui_manager().imgui_context();
        let config_service = ConfigService::create_with_imgui(config.clone(), Some(imgui_ctx));

        let host_ctx = {
            let engine = app.engine();
            let engine = engine.borrow();
            EditorHostContext::create_welcome(
                engine.scene_manager(),
                engine.audio_engine(),
                engine.rendering_component_factory(),
                engine.input_engine(),
                app_service,
                config_service,
                textures.clone(),
                engine.rendering_engine(),
            )
        };

        // Production editor scripts are precompiled by build.rs. Loading the
        // artifact restores the complete import graph without a source VFS.
        let director_data = bootstrap_script_root_from_artifact(
            &host,
            editor_script_artifact(),
            host_ctx,
            EDITOR_HOST_CONTEXT_TYPE_TAG,
            "init",
        )
        .expect("welcome script init must succeed");

        // Reverse-wrap the script-side `&radiance.IDirector`
        // through the runtime-typed CCW factory. The fat CCW gives us
        // both `IDirector` (for `SceneManager::set_director`) and
        // `IUiLayer` (for the engine UI renderer) from a single
        // `wrap_director` call, because the script struct's
        // `conforming_to` list backs every advertised interface with
        // its own slot.
        let runtime_handle = host.runtime_handle();
        let director: ComRc<IDirector> =
            wrap_director(&runtime_handle, director_data).expect("wrap_director must succeed");

        // Install the engine-side UI renderer so `CoreRadianceEngine::update`
        // drives the active director's `render` (via its `IUiLayer` slot)
        // inside the imgui frame scope each tick. Sharing the same
        // `textures` cache with subsequent director swaps
        // (`AppService::open_game`) keeps previewer com_ids resolvable
        // across pages.
        install_imgui_ui_renderer_with_cache(&app, textures);

        director
    }
}

fn build_texture_cache(app: &ComRc<IApplication>) -> Rc<RefCell<ImguiTextureCache>> {
    let factory = app.engine().borrow().rendering_component_factory();
    Rc::new(RefCell::new(ImguiTextureCache::new(factory)))
}
