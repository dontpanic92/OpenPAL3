use p7::ModuleProvider;
use radiance_scripting::ScriptVfsProvider;
use yaobow_lib::script_source::{install_script_assets, precompiled_artifact};

#[test]
fn embedded_scripts_exclude_disabled_games_and_launcher() {
    let artifact = p7::artifact::decode_flat(precompiled_artifact()).unwrap();
    let modules: Vec<_> = (0..artifact.modules.len())
        .map(|index| artifact.module_path(index).unwrap())
        .collect();
    let provider = ScriptVfsProvider::new(install_script_assets());
    for (enabled, binding, factory) in [
        (
            cfg!(feature = "pal4"),
            "shared.openpal4",
            None,
        ),
        (cfg!(feature = "pal4"), "shared.pal4_debug", None),
        (cfg!(feature = "pal5-runtime"), "shared.openpal5", None),
        (
            cfg!(any(feature = "swd5", feature = "swdhc", feature = "swdcf")),
            "shared.openswd5",
            None,
        ),
    ] {
        assert_eq!(
            provider.load_module(binding).is_some(),
            enabled,
            "{binding}"
        );
        if !enabled {
            assert!(
                !modules.iter().any(|module| module.starts_with(binding)),
                "{binding}"
            );
        }
        if let Some(factory) = factory {
            assert_eq!(modules.contains(&factory), enabled, "{factory}");
            assert_eq!(
                provider.load_module(factory).is_some(),
                enabled,
                "{factory}"
            );
        }
    }
    assert_eq!(modules.contains(&"yaobow.app"), cfg!(feature = "launcher"));
    assert_eq!(
        provider.load_module("yaobow.app").is_some(),
        cfg!(feature = "launcher")
    );
    assert_eq!(
        provider.load_module("yaobow.title.title").is_some(),
        cfg!(feature = "launcher")
    );
    assert!(!modules.iter().any(|module| {
        module.starts_with("shared.openpal3") || module.starts_with("yaobow.openpal3.")
            || module.starts_with("yaobow.openpal4.")
    }));
    assert!(provider.load_module("yaobow.openpal4.factory").is_none());
    for module in [
        "shared.openpal3",
        "yaobow.openpal3.start_menu",
        "yaobow.openpal3.state_menu",
        "yaobow.openpal3.dlg_box",
        "yaobow.openpal3.save_load",
        "yaobow.openpal3.status_ui",
        "yaobow.openpal3.bbty",
        "yaobow.openpal3.dream",
        "yaobow.openpal3.loading",
        "yaobow.openpal3.factory",
    ] {
        assert!(provider.load_module(module).is_none(), "{module}");
    }
}
