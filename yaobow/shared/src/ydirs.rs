use std::path::PathBuf;

/// Root of the writable per-app data directory on OHOS.
///
/// HarmonyOS apps are sandboxed: the only writable location is the
/// app-private files dir (`UIAbilityContext.filesDir`) and its children.
/// The NAPI host passes the unpacked asset dir `<filesDir>/pal3` as
/// `PAL3_ASSET_PATH`, so the writable root is its parent. `PAL3_DATA_DIR`
/// can override the base when a host wants to point elsewhere.
///
/// Falling through to `dirs::data_dir()` (the desktop branch) on OHOS
/// resolves to `$HOME/.local/share/yaobow`, which is not writable inside
/// the sandbox — saves and movie collection then fail with
/// `Operation not permitted (os error 1)`.
#[cfg(ohos)]
fn ohos_data_root() -> PathBuf {
    if let Some(dir) = std::env::var_os("PAL3_DATA_DIR")
        && !dir.is_empty()
    {
        return PathBuf::from(dir);
    }
    if let Some(asset) = std::env::var_os("PAL3_ASSET_PATH") {
        let asset = PathBuf::from(asset);
        if let Some(parent) = asset.parent()
            && !parent.as_os_str().is_empty()
        {
            return parent.to_path_buf();
        }
    }
    // Last resort: default files dir for a stage-model app.
    PathBuf::from("/data/storage/el2/base/haps/entry/files")
}

pub fn save_dir() -> PathBuf {
    #[cfg(wgpu_web)]
    {
        PathBuf::from("/save/yaobow")
    }
    #[cfg(ohos)]
    {
        ohos_data_root().join("yaobow")
    }

    #[cfg(all(
        any(target_os = "windows", target_os = "linux", target_os = "macos"),
        not(ohos)
    ))]
    {
        dirs::data_dir().unwrap().join("yaobow")
    }

    #[cfg(target_os = "android")]
    {
        radiance::application::android_app()
            .external_data_path()
            .expect("Android external data directory unavailable")
            .join("yaobow")
    }

    #[cfg(target_os = "ios")]
    {
        PathBuf::from(std::env::var_os("HOME").unwrap_or_default())
            .join("Documents")
            .join("yaobow")
    }

    #[cfg(vita)]
    {
        PathBuf::from("ux0:yaobow")
    }
}

pub fn config_dir() -> PathBuf {
    #[cfg(wgpu_web)]
    {
        PathBuf::from("/save/yaobow/config")
    }
    #[cfg(ohos)]
    {
        ohos_data_root().join("yaobow").join("config")
    }

    #[cfg(all(
        any(
            target_os = "windows",
            target_os = "linux",
            target_os = "macos",
            target_os = "android"
        ),
        not(ohos)
    ))]
    {
        dirs::config_dir().unwrap().join("yaobow")
    }

    #[cfg(target_os = "ios")]
    {
        PathBuf::from(std::env::var_os("HOME").unwrap_or_default())
            .join("Library")
            .join("Application Support")
            .join("yaobow")
    }

    #[cfg(vita)]
    {
        PathBuf::from("ux0:yaobow")
    }
}
