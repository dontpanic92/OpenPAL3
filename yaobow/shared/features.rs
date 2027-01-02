use cfg_aliases::cfg_aliases;

pub fn enable_features() {
    cfg_aliases! {
        // Platforms
        // windows: { target_os = "windows" },
        linux: { all(target_os = "linux", not(target_env = "ohos")) },
        ohos: { target_env = "ohos" },
        macos: { target_os = "macos" },
        ios: { target_os = "ios" },
        android: { target_os = "android" },
        vita: { target_os= "vita" },

        // Graphic Backends
        wgpu_web: { all(target_arch = "wasm32", target_os = "unknown") },
        vulkan: { any(windows, linux, macos, ios, android, ohos) },
        vitagl: { vita },

        // Scripting
        enable_debug: { any(windows, linux, macos) },
    }
}
