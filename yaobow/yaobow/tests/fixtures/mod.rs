use std::{path::Path, rc::Rc};

pub fn assets() -> Rc<radiance::asset::AssetManager> {
    let assets = yaobow_lib::script_source::install_script_assets();
    assets.mount_local(
        "/yaobow/openpal4",
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/openpal4"),
    );
    assets
}
