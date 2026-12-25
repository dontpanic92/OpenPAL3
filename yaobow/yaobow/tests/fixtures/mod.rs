use std::{path::Path, rc::Rc};

pub fn assets() -> Rc<radiance::asset::AssetManager> {
    let assets = radiance::asset::AssetManager::new();
    radiance_scripting::mount_engine_bindings(&assets);
    radiance_scripting::mount_scripts(&assets);
    shared::mount_scripts(&assets);
    assets.mount_local(
        "/yaobow/openpal4",
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/openpal4"),
    );
    assets
}
