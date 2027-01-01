//! Verifies welcome.p7 parses and loads against the same
//! module-provider as production, and exercises the typed host services
//! (`IAppService`, `IConfigService`) the welcome flow depends on.
use std::cell::{Cell, RefCell};
use std::rc::Rc;

use crosscom::ComRc;
use p7::interpreter::context::Data;
use radiance::comdef::{IDirector, IDirectorImpl, ISceneManager};
use radiance_scripting::comdef::services::{
    IAppService, IAppServiceImpl, IAudioService, IConfigService, IGameRegistry, IHostContextImpl,
    IInputService, IRandomService, ITextureService, IVfsService,
};
use radiance_scripting::services::RandomService;
use radiance_scripting::services::ui_host_recording::{RecordingUiHost, UiCall};
use yaobow_editor::comdef::editor_services::{
    IEditorHostContext, IEditorHostContextImpl, IImportService, IPreviewerHub, IPreviewerHubImpl,
    IProjectService,
};
use yaobow_editor::script_source::{
    artifact as precompiled_editor_artifact, mount_scripts as mount_editor_scripts,
};

/// Helper: build the dedicated script `AssetManager` used by editor
/// tests (engine bindings + radiance_scripting + shared + this
/// crate's editor ypk). Mirrors the production wiring in
/// `scripted_welcome_page::build_editor_script_assets`.
fn build_test_assets() -> std::rc::Rc<radiance::asset::AssetManager> {
    let assets = radiance::asset::AssetManager::new();
    radiance_scripting::mount_engine_bindings(&assets);
    radiance_scripting::mount_scripts(&assets);
    shared::mount_scripts(&assets);
    mount_editor_scripts(&assets);
    assets
}

mod comdef {
    // `radiance_scripting::comdef` only contains `services`; `yaobow_editor::comdef`
    // already re-exports the same `services` namespace (plus `editor_services`),
    // so taking the editor-side glob alone avoids the `services` ambiguous-import
    // future-incompat warning.
    pub use yaobow_editor::comdef::*;
}

#[test]
fn embedded_editor_bytecode_loads_without_script_assets() {
    let runtime = radiance_scripting::ScriptHost::new();
    runtime
        .load_artifact(precompiled_editor_artifact())
        .expect("embedded editor bytecode should load");
    assert!(runtime.has_function("init"));
}

struct StubDirector;
thread_local! {
    static NATIVE_ACTIVATIONS: Cell<usize> = const { Cell::new(0) };
    static NATIVE_DROPS: Cell<usize> = const { Cell::new(0) };
}
impl Drop for StubDirector {
    fn drop(&mut self) {
        NATIVE_DROPS.with(|count| count.set(count.get() + 1));
    }
}
yaobow_editor::ComObject_StubDirector!(crate::StubDirector);
impl IDirectorImpl for StubDirector {
    fn activate(&self) {
        NATIVE_ACTIVATIONS.with(|count| count.set(count.get() + 1));
    }
    fn update(&self, _delta_sec: f32) -> Option<ComRc<IDirector>> {
        None
    }
    fn deactivate(&self) {}
}

#[test]
fn returned_native_director_uses_a_checked_managed_proxy_and_releases_its_carrier() {
    use radiance_scripting::{RuntimeAccess, with_services, wrap_director};
    let runtime = radiance_scripting::ScriptHost::new();
    runtime
        .load_source("import radiance; import scripting_services;")
        .unwrap();
    NATIVE_ACTIVATIONS.with(|count| count.set(0));
    NATIVE_DROPS.with(|count| count.set(0));
    let app = ComRc::<IAppService>::from_object(RecordingAppService {
        open_calls: Rc::new(RefCell::new(Vec::new())),
    });
    let id = runtime.intern(app);
    let app = runtime
        .foreign_box("radiance_scripting.comdef.services.IAppService", id)
        .unwrap();
    let result = runtime
        .call_method_returning_data(app, "open_game", vec![Data::Int(0)])
        .unwrap();
    let Data::Some(result) = result else {
        panic!("expected nullable native director")
    };
    assert!(matches!(&*result, Data::ManagedReference { .. }));
    let director = wrap_director(&runtime.runtime_handle(), (*result).clone()).unwrap();
    <radiance_scripting::ScriptHost as RuntimeAccess>::with_ctx(&runtime, &mut |ctx| {
        ctx.collect_garbage().unwrap();
    });
    director.activate();
    assert!(director.update(0.016).is_none());
    assert_eq!(NATIVE_ACTIVATIONS.with(Cell::get), 1);
    assert_eq!(NATIVE_DROPS.with(Cell::get), 0);
    drop(director);
    <radiance_scripting::ScriptHost as RuntimeAccess>::with_ctx(&runtime, &mut |ctx| {
        ctx.collect_garbage().unwrap();
        with_services(|services| {
            assert!(services.com_table_mut().release(id));
            assert_eq!(services.com_table_mut().live(), 0);
        })
        .unwrap();
    });
    assert_eq!(NATIVE_DROPS.with(Cell::get), 1);
}

struct RecordingAppService {
    open_calls: Rc<RefCell<Vec<i32>>>,
}

radiance_scripting::ComObject_AppService!(crate::RecordingAppService);

impl IAppServiceImpl for RecordingAppService {
    fn open_game(&self, ordinal: i32) -> Option<ComRc<IDirector>> {
        self.open_calls.borrow_mut().push(ordinal);
        Some(ComRc::from_object(StubDirector))
    }

    fn exit(&self) {}

    fn set_title(&self, _title: &str) {}
}

struct TestHostContext {
    app: ComRc<IAppService>,
    config: ComRc<IConfigService>,
    previewers: ComRc<IPreviewerHub>,
    project: ComRc<IProjectService>,
    imports: ComRc<IImportService>,
}

yaobow_editor::ComObject_EditorHostContext!(crate::TestHostContext);

impl IHostContextImpl for TestHostContext {
    fn scene_manager(&self) -> ComRc<ISceneManager> {
        panic!("scene_manager should not be called while initializing welcome/settings scripts")
    }
    fn audio(&self) -> ComRc<IAudioService> {
        panic!("audio should not be called while initializing welcome/settings scripts")
    }
    fn textures(&self) -> ComRc<ITextureService> {
        panic!("textures should not be called while initializing welcome/settings scripts")
    }
    fn vfs(&self) -> ComRc<IVfsService> {
        panic!("vfs should not be called while initializing welcome/settings scripts")
    }
    fn input(&self) -> ComRc<IInputService> {
        panic!("input should not be called while initializing welcome/settings scripts")
    }
    fn games(&self) -> ComRc<IGameRegistry> {
        shared::game_registry::create_all()
    }
    fn app(&self) -> ComRc<IAppService> {
        self.app.clone()
    }
    fn random(&self) -> ComRc<IRandomService> {
        RandomService::create()
    }
    fn config(&self) -> ComRc<IConfigService> {
        self.config.clone()
    }
}

impl IEditorHostContextImpl for TestHostContext {
    fn previewers(&self) -> ComRc<IPreviewerHub> {
        self.previewers.clone()
    }
    fn project(&self) -> ComRc<IProjectService> {
        self.project.clone()
    }
    fn imports(&self) -> ComRc<IImportService> {
        self.imports.clone()
    }
    fn new_render_target(
        &self,
        _w: i32,
        _h: i32,
    ) -> Option<ComRc<radiance_scripting::comdef::services::IRenderTarget>> {
        panic!("not used by welcome_script_compile")
    }
    fn render_pending_previews(&self) {
        // no-op in the script-compile smoke test.
    }
}

struct StubPreviewerHub {
    last: std::cell::RefCell<String>,
}
yaobow_editor::ComObject_PreviewerHub!(crate::StubPreviewerHub);
impl IPreviewerHubImpl for StubPreviewerHub {
    fn classify(&self, _vfs_path: &str) -> i32 {
        0
    }
    fn open_text(&self, _vfs_path: &str) -> &str {
        *self.last.borrow_mut() = String::new();
        unsafe { (*self.last.as_ptr()).as_str() }
    }
    fn dump_structured(&self, _vfs_path: &str) -> &str {
        *self.last.borrow_mut() = String::new();
        unsafe { (*self.last.as_ptr()).as_str() }
    }
    fn open_image(
        &self,
        _vfs_path: &str,
    ) -> Option<ComRc<yaobow_editor::comdef::editor_services::IImageHandle>> {
        None
    }
    fn open_audio(
        &self,
        _vfs_path: &str,
    ) -> Option<ComRc<yaobow_editor::comdef::editor_services::IAudioHandle>> {
        None
    }
    fn open_video(
        &self,
        _vfs_path: &str,
    ) -> Option<ComRc<yaobow_editor::comdef::services::IVideoHandle>> {
        None
    }
    fn open_model(
        &self,
        _vfs_path: &str,
    ) -> Option<ComRc<yaobow_editor::comdef::editor_services::IModelHandle>> {
        None
    }
    fn open_scene(
        &self,
        _vfs_path: &str,
    ) -> Option<ComRc<yaobow_editor::comdef::editor_services::ISceneHandle>> {
        None
    }
    fn open_ui_layout(
        &self,
        _vfs_path: &str,
    ) -> Option<ComRc<yaobow_editor::comdef::services::IUiLayoutHandle>> {
        None
    }
    fn resources(&self) -> ComRc<yaobow_editor::comdef::editor_services::IResourceManager> {
        // Not exercised by welcome-script tests; create a dummy via the
        // production constructor over an empty VFS.
        use std::rc::Rc as RcStd;
        yaobow_editor::services::ResourceManager::create(RcStd::new(mini_fs::MiniFs::new(false)))
    }
}

/// Dummy `IProjectService` for tests that don't exercise the "File"
/// menu/panel (welcome.p7 has none — it's only wired into
/// main_editor.p7). Built via the production constructor over an empty
/// VFS/catalog/overlay, mirroring `StubPreviewerHub::resources` above.
fn stub_project_service() -> (ComRc<IProjectService>, ComRc<IImportService>) {
    let vfs = Rc::new(mini_fs::MiniFs::new(false));
    let previewers = ComRc::<IPreviewerHub>::from_object(StubPreviewerHub {
        last: std::cell::RefCell::new(String::new()),
    });
    let (handle, project) = yaobow_editor::services::ProjectService::create(
        shared::GameType::PAL3,
        std::path::PathBuf::new(),
        vfs.clone(),
        Rc::new(packfs::AssetCatalog::new(std::path::PathBuf::new())),
        yaobow_editor::services::project_overlay::new_shared_overlay_index(),
        previewers,
    );
    let imports = yaobow_editor::services::ImportService::create(
        vfs,
        Rc::new(packfs::AssetCatalog::new(std::path::PathBuf::new())),
        handle,
    );
    (project, imports)
}

struct TestEnv {
    runtime: Rc<radiance_scripting::ScriptHost>,
    handle: radiance_scripting::ScriptDirectorHandle,
    open_calls: Rc<RefCell<Vec<i32>>>,
    config: Rc<RefCell<shared::config::YaobowConfig>>,
}

fn init_runtime_from_path(root_path: &str) -> Result<TestEnv, crosscom_protosept::HostError> {
    let open_calls = Rc::new(RefCell::new(Vec::new()));
    let app = ComRc::<IAppService>::from_object(RecordingAppService {
        open_calls: open_calls.clone(),
    });
    let config_storage = Rc::new(RefCell::new(shared::config::YaobowConfig::default()));
    let config = shared::config_service::ConfigService::create(config_storage.clone());
    let previewers = ComRc::<IPreviewerHub>::from_object(StubPreviewerHub {
        last: std::cell::RefCell::new(String::new()),
    });

    let runtime = radiance_scripting::ScriptHost::new();
    runtime.set_script_assets(build_test_assets());
    runtime.load_source_from_path(root_path)?;
    let (project, imports) = stub_project_service();
    let host_ctx = ComRc::<IEditorHostContext>::from_object(TestHostContext {
        app,
        config,
        previewers,
        project,
        imports,
    });
    let host_id = runtime.intern(host_ctx);
    let host = runtime.foreign_box(
        "yaobow_editor.comdef.editor_services.IEditorHostContext",
        host_id,
    )?;
    let state = runtime.call_returning_data("init", vec![host])?;
    let handle = runtime.root(state);
    Ok(TestEnv {
        runtime,
        handle,
        open_calls,
        config: config_storage,
    })
}

fn init_runtime() -> Result<TestEnv, crosscom_protosept::HostError> {
    init_runtime_from_path("/yaobow_editor/main.p7")
}

fn init_script() -> Result<(), crosscom_protosept::HostError> {
    init_runtime().map(|_| ())
}

#[test]
fn welcome_script_compiles() {
    let runtime = radiance_scripting::ScriptHost::new();
    runtime.set_script_assets(build_test_assets());
    runtime
        .load_source_from_path("/yaobow_editor/main.p7")
        .expect("editor script should compile");
}

#[test]
fn welcome_script_init_loads_with_imported_bindings() {
    init_script().expect("editor script init should load");
}

#[test]
fn welcome_script_render_emits_window_centered_with_game_table() {
    let env = init_runtime().expect("editor script init should load");
    let director = env
        .runtime
        .deref_handle(env.handle)
        .expect("welcome director should be rooted");
    let (recorder, ui_com) = RecordingUiHost::create();
    let ui_com_id = env.runtime.intern(ui_com);
    let ui_box = env
        .runtime
        .foreign_box("radiance.comdef.IUiHost", ui_com_id)
        .expect("ui_host foreign box");

    env.runtime
        .call_method_void(director, "render", vec![ui_box, Data::Float(0.0)])
        .expect("welcome.p7 render should run");

    let calls = recorder.calls.borrow().clone();
    // The render now starts with a `main_menu_bar` (theme picker); the
    // centred welcome window follows. Find the first `WindowCentered`
    // rather than requiring it be the literal first call.
    let centered = calls
        .iter()
        .find(|c| matches!(c, UiCall::WindowCentered { .. }))
        .expect("welcome render should emit a WindowCentered");
    assert!(
        matches!(
            centered,
            UiCall::WindowCentered { title, w, h }
                if title == "妖弓编辑器" && *w == 720.0 && *h == 480.0
        ),
        "unexpected WindowCentered: {:?}",
        centered
    );
    let table = calls
        .iter()
        .find(|c| matches!(c, UiCall::Table { id, .. } if id == "welcome.games"))
        .expect("welcome render should emit a Table");
    if let UiCall::Table { cols, .. } = table {
        assert_eq!(*cols, 3, "welcome game table should be 3 columns wide");
    }
    let button_count = calls
        .iter()
        .filter(|c| matches!(c, UiCall::Button { .. }))
        .count();
    // 10 game buttons + 1 "设置" button.
    assert_eq!(
        button_count, 11,
        "welcome should emit 10 game buttons + 1 settings button, got {button_count}: {calls:?}"
    );
}

#[test]
fn welcome_script_update_returns_empty_transition_list() {
    let env = init_runtime().expect("welcome.p7 init should load");
    let director = env
        .runtime
        .deref_handle(env.handle)
        .expect("welcome director should be rooted");
    let result = env
        .runtime
        .call_method_returning_data(director, "update", vec![Data::Float(0.0)])
        .expect("welcome.p7 update should return");
    assert_eq!(result, Data::Null);
}

#[test]
fn welcome_script_settings_button_routes_to_settings_director() {
    let env = init_runtime().expect("welcome.p7 init should load");
    let director = env
        .runtime
        .deref_handle(env.handle)
        .expect("welcome director should be rooted");
    let (recorder, ui_com) = RecordingUiHost::create();
    recorder
        .button_results
        .borrow_mut()
        .insert("设置".to_string(), true);
    let ui_com_id = env.runtime.intern(ui_com);
    let ui_box = env
        .runtime
        .foreign_box("radiance.comdef.IUiHost", ui_com_id)
        .expect("ui_host foreign box");

    env.runtime
        .call_method_void(director.clone(), "render", vec![ui_box, Data::Float(0.0)])
        .expect("render should run with the simulated click");

    let next = env
        .runtime
        .call_method_returning_data(director, "update", vec![Data::Float(0.0)])
        .expect("update should return after a settings click");

    match next {
        Data::Some(_)
        | Data::ManagedReference { .. }
        | Data::ProtoBoxRef { .. }
        | Data::BoxRef { .. } => {}
        other => panic!("expected one transition, got {other:?}"),
    }
}

#[test]
fn welcome_script_no_click_yields_no_transition() {
    let env = init_runtime().expect("welcome.p7 init should load");
    let director = env
        .runtime
        .deref_handle(env.handle)
        .expect("welcome director should be rooted");
    let (_recorder, ui_com) = RecordingUiHost::create();
    let ui_com_id = env.runtime.intern(ui_com);
    let ui_box = env
        .runtime
        .foreign_box("radiance.comdef.IUiHost", ui_com_id)
        .expect("ui_host foreign box");

    env.runtime
        .call_method_void(director.clone(), "render", vec![ui_box, Data::Float(0.0)])
        .expect("render should run");
    let result = env
        .runtime
        .call_method_returning_data(director, "update", vec![Data::Float(0.0)])
        .expect("update should return");
    assert_eq!(result, Data::Null);
}

#[test]
fn welcome_script_game_button_with_configured_path_calls_open_game() {
    let env = init_runtime().expect("welcome.p7 init should load");
    env.config
        .borrow_mut()
        .set_asset_path(shared::GameType::PAL3, "/tmp/openpal3".to_string());
    let director = env
        .runtime
        .deref_handle(env.handle)
        .expect("welcome director should be rooted");
    let (recorder, ui_com) = RecordingUiHost::create();
    recorder
        .button_results
        .borrow_mut()
        .insert("运行《仙剑奇侠传三》编辑器".to_string(), true);
    let ui_com_id = env.runtime.intern(ui_com);
    let ui_box = env
        .runtime
        .foreign_box("radiance.comdef.IUiHost", ui_com_id)
        .expect("ui_host foreign box");

    env.runtime
        .call_method_void(director.clone(), "render", vec![ui_box, Data::Float(0.0)])
        .expect("render should run with the simulated click");

    let next = env
        .runtime
        .call_method_returning_data(director, "update", vec![Data::Float(0.0)])
        .expect("update should return after a game click");

    match next {
        Data::Some(_)
        | Data::ManagedReference { .. }
        | Data::ProtoBoxRef { .. }
        | Data::BoxRef { .. } => {}
        other => panic!("expected one wrapped host director, got {other:?}"),
    }
    assert_eq!(*env.open_calls.borrow(), vec![0]);
}

#[test]
fn welcome_script_render_update_survives_repeated_frames() {
    let env = init_runtime().expect("welcome.p7 init should load");
    let (_recorder, ui_com) = RecordingUiHost::create();
    let ui_com_id = env.runtime.intern(ui_com);
    for _ in 0..200 {
        let director = env
            .runtime
            .deref_handle(env.handle)
            .expect("welcome director should be rooted");
        let ui_box = env
            .runtime
            .foreign_box("radiance.comdef.IUiHost", ui_com_id)
            .expect("ui_host foreign box");
        env.runtime
            .call_method_void(director.clone(), "render", vec![ui_box, Data::Float(0.0)])
            .expect("welcome.p7 render should run");
        let result = env
            .runtime
            .call_method_returning_data(director, "update", vec![Data::Float(0.0)])
            .expect("welcome.p7 update should return");
        assert_eq!(result, Data::Null);
    }
}

#[test]
fn welcome_script_game_button_with_configured_path_returns_open_game_director() {
    // Phase 6: welcome.update on a game-pick with a configured path
    // returns the `ComRc<IDirector>` that `open_game` produced. The
    // engine then makes that the active director and the pump fires
    // its `render` via QI (when it conforms to IUiLayer).
    // Here open_game's stub returns a plain `StubDirector`, so we
    // just verify the transition value is the foreign box itself.
    let env = init_runtime().expect("welcome.p7 init should load");
    env.config
        .borrow_mut()
        .set_asset_path(shared::GameType::PAL3, "/tmp/openpal3".to_string());
    let director = env
        .runtime
        .deref_handle(env.handle)
        .expect("welcome director should be rooted");
    let (recorder, ui_com) = RecordingUiHost::create();
    recorder
        .button_results
        .borrow_mut()
        .insert("运行《仙剑奇侠传三》编辑器".to_string(), true);
    let ui_com_id = env.runtime.intern(ui_com);
    let ui_box = env
        .runtime
        .foreign_box("radiance.comdef.IUiHost", ui_com_id)
        .expect("ui_host foreign box");
    env.runtime
        .call_method_void(director.clone(), "render", vec![ui_box, Data::Float(0.0)])
        .expect("render should run with the simulated click");
    let result = env
        .runtime
        .call_method_returning_data(director, "update", vec![Data::Float(0.0)])
        .expect("welcome.p7 update should return");

    match result {
        Data::Some(_)
        | Data::ManagedReference { .. }
        | Data::ProtoBoxRef { .. }
        | Data::BoxRef { .. } => {}
        other => panic!("expected a transition box, got {other:?}"),
    }
    assert_eq!(*env.open_calls.borrow(), vec![0]);
}
