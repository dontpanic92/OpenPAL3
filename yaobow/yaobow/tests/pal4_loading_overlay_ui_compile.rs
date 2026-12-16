#![cfg(feature = "pal4")]

//! Compile-only smoke for the declarative `openpal4/loading_overlay.p7`,
//! migrated onto the `radiance_scripting.ui` widget framework (its
//! bespoke per-draw compositing lives in a screen-local
//! `Pal4LoadingLayout` `gui.Element`). Mounts the real script asset
//! bundle and loads the script through the production VFS module
//! provider so `import radiance_scripting.ui;` resolves.

use p7::interpreter::context::Data;
use radiance_scripting::ScriptHost;
use yaobow_lib::script_source::install_script_assets;

#[test]
fn pal4_loading_overlay_compiles_on_ui_framework() {
    let host = ScriptHost::new();
    host.set_script_assets(install_script_assets());
    host.load_source_from_path("/yaobow/openpal4/loading_overlay.p7")
        .expect("openpal4/loading_overlay.p7 must compile against radiance_scripting.ui");
}

#[test]
fn pal4_loading_overlay_reports_real_progress_with_zero_hold() {
    let host = ScriptHost::new();
    host.set_script_assets(install_script_assets());
    host.load_source(
        r#"
import yaobow.openpal4.loading_overlay;
import shared.openpal4;

pub fn probe_loading_overlay(svc: &openpal4.IPal4Service) -> int {
    let ov = &loading_overlay.Pal4LoadingOverlayImpl(
        svc, null, 0, 0.0, 0, 0.0, "", "", 0.0, 0.0, 0.0, 0, 1,
    );
    // Start at 0.0 with no synthetic creep during PAINTING.
    ov.phase = 1;
    ov.target_progress = 0.0;
    ov.eased_progress = 0.0;
    let p0 = ov.tick(0.05);
    if ov.target_progress != 0.0 || ov.eased_progress != 0.0 {
        return 1;
    }
    // Headless fallback transitions PAINTING -> READY when layout == null.
    if p0 != 2 {
        return 2;
    }
    // Real milestone updates eased_progress directly without smoothing lag.
    ov.set_progress(0.40);
    if ov.eased_progress < 0.39 || ov.eased_progress > 0.41 {
        return 3;
    }
    // Completion goes straight to LOAD_DONE (4) with progress 1.0 and zero hold.
    ov.notify_load_complete();
    if ov.phase != 4 || ov.eased_progress != 1.0 {
        return 4;
    }
    // Next tick resets to IDLE (0) immediately.
    let p1 = ov.tick(0.016);
    if p1 != 0 {
        return 5;
    }
    0
}
"#,
    )
    .expect("probe must compile");
    let dummy_id = host.intern(radiance::scene::CoreScene::create());
    let rc = host
        .call_returning_data(
            "probe_loading_overlay",
            vec![
                host.foreign_box("shared.openpal4.comdef.IPal4Service", dummy_id)
                    .expect("foreign box"),
            ],
        )
        .expect("probe must run");
    assert_eq!(rc, Data::Int(0), "probe returned unexpected code: {rc:?}");
}
