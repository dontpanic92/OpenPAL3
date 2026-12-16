use std::cell::RefCell;
use std::rc::Rc;

use crosscom::ComRc;
use radiance::comdef::{IApplication, IApplicationExt};
use radiance_scripting::{HOST_CONTEXT_TYPE_TAG, ScriptHost};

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
    let host = ScriptHost::install(&app.engine().borrow());
    host.load_artifact(YAOBOW_P7BC)
        .expect("yaobow script artifact must load");

    #[cfg(feature = "pal3-runtime")]
    {
        let context = host
            .foreign_object(HOST_CONTEXT_TYPE_TAG, services.host.clone())
            .expect("host context must box");
        let service = host
            .foreign_object("shared.openpal3.comdef.IPal3Service", services.pal3())
            .expect("PAL3 service must box");
        let data = host
            .call_module_returning_data("yaobow.openpal3.factory", "init", vec![context, service])
            .expect("PAL3 script factory must initialize");
        let factory = shared::script_bridges::openpal3::wrap_pal3_script_factory(
            &host.runtime_handle(),
            data,
        )
        .expect("PAL3 script factory must wrap");
        services
            .pal3()
            .inner::<crate::openpal3::Pal3Service>()
            .set_script_factory(factory);
    }

    #[cfg(feature = "pal4")]
    {
        let context = host
            .foreign_object(HOST_CONTEXT_TYPE_TAG, services.host.clone())
            .expect("host context must box");
        let service = host
            .foreign_object("shared.openpal4.comdef.IPal4Service", services.pal4())
            .expect("PAL4 service must box");
        let data = host
            .call_module_returning_data("yaobow.openpal4.factory", "init", vec![context, service])
            .expect("PAL4 script factory must initialize");
        let factory = shared::script_bridges::openpal4::wrap_pal4_script_factory(
            &host.runtime_handle(),
            data,
        )
        .expect("PAL4 script factory must wrap");
        services
            .pal4()
            .inner::<shared::openpal4::service::Pal4Service>()
            .set_script_factory(factory);
    }

    #[cfg(any(feature = "swd5", feature = "swdhc", feature = "swdcf"))]
    {
        let context = host
            .foreign_object(HOST_CONTEXT_TYPE_TAG, services.host.clone())
            .expect("host context must box");
        let service = host
            .foreign_object("shared.openswd5.comdef.ISwd5Service", services.swd5())
            .expect("SWD5 service must box");
        let data = host
            .call_module_returning_data("yaobow.openswd5.factory", "init", vec![context, service])
            .expect("SWD5 script factory must initialize");
        let factory = shared::script_bridges::openswd5::wrap_swd5_script_factory(
            &host.runtime_handle(),
            data,
        )
        .expect("SWD5 script factory must wrap");
        services
            .swd5()
            .inner::<shared::openswd5::service::Swd5Service>()
            .set_script_factory(factory);
    }

    let factory: Option<ComRc<IYaobowScriptApp>> = None;
    #[cfg(feature = "launcher")]
    let factory = {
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
