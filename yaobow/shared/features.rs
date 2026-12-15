use cfg_aliases::cfg_aliases;

pub fn enable_features() {
    cfg_aliases! {
        // Platforms
        // windows: { target_os = "windows" },
        linux: { target_os = "linux" },
        macos: { target_os = "macos" },
        ios: { target_os = "ios" },
        android: { target_os = "android" },
        vita: { target_os= "vita" },

        // Graphic Backends
        vulkan: { any(windows, linux, macos, ios, android) },
        vitagl: { vita },

        // Scripting
        enable_debug: { any(windows, linux, macos) },
    }
}
