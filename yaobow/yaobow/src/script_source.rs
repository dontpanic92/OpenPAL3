use std::cell::RefCell;
use std::rc::Rc;

use crosscom::ComRc;
use radiance::comdef::IApplication;
#[cfg(feature = "launcher")]
use radiance::comdef::IApplicationExt;
#[cfg(feature = "launcher")]
use radiance_scripting::HOST_CONTEXT_TYPE_TAG;
#[cfg(feature = "launcher")]
use radiance_scripting::ScriptHost;

use crate::application::yaobow_host_context::YaobowHostContext;
use crate::comdef::yaobow_services::IYaobowScriptApp;

const YAOBOW_YPK: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/yaobow.ypk"));
const YAOBOW_P7BC: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/yaobow.p7bc"));

pub fn precompiled_artifact() -> &'static [u8] {
    YAOBOW_P7BC
}

pub fn mount_scripts(assets: &radiance::asset::AssetManager) {
    assets
        .mount_ypk_bytes("/yaobow", YAOBOW_YPK)
        .expect("yaobow.ypk must mount");
}

pub fn install_script_assets() -> Rc<radiance::asset::AssetManager> {
    let assets = radiance::asset::AssetManager::new();
    radiance_scripting::mount_engine_bindings(&assets);
    radiance_scripting::mount_scripts(&assets);
    shared::mount_scripts(&assets);
    mount_scripts(&assets);
    assets
}

pub fn install_script_factory(
    app: &ComRc<IApplication>,
    config: Rc<RefCell<shared::config::YaobowConfig>>,
) -> (Option<ComRc<IYaobowScriptApp>>, Rc<YaobowHostContext>) {
    let services = YaobowHostContext::create(app.clone(), config);
    let factory: Option<ComRc<IYaobowScriptApp>> = None;
    #[cfg(feature = "launcher")]
    let factory = {
        let host = ScriptHost::install(&app.engine().borrow());
        host.load_artifact(YAOBOW_P7BC)
            .expect("yaobow script artifact must load");
        let context = host
            .foreign_object(HOST_CONTEXT_TYPE_TAG, services.host.clone())
            .expect("host context must box");
        let data = host
            .call_module_returning_data("yaobow.app", "init", vec![context])
            .expect("title script factory must initialize");
        Some(
            crate::script_bridges::yaobow_services::wrap_yaobow_script_app(
                &host.runtime_handle(),
                data,
            )
            .expect("title script factory must wrap"),
        )
    };
    (factory, services)
}
