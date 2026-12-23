//! Startup helpers for registering and picking up the persisted imgui theme.
//!
//! Both the editor and each `yaobow` game runtime entry point call into
//! this module so the `"yaobow"` theme is registered with `radiance` and
//! the on-disk theme choice (see [`crate::config::YaobowConfig::theme_for`])
//! is applied to the live `ImguiContext`.

use crosscom::ComRc;
use radiance::comdef::{IApplication, IApplicationExt};

use crate::config::YaobowConfig;

/// Config key and theme name for the `yaobow` game runtime.
pub const YAOBOW_THEME_KEY: &str = "yaobow";

const YAOBOW_THEME_TOML: &str = include_str!("../themes/yaobow.toml");

/// Register the Yaobow imgui theme with `radiance`. Safe to call multiple
/// times; subsequent calls update the entry in place.
pub fn register_yaobow_theme() {
    radiance::imgui::register_theme(YAOBOW_THEME_KEY, YAOBOW_THEME_TOML);
}

/// Apply the runtime's persisted theme (or the `"yaobow"` default when
/// unconfigured) to the live imgui context.
pub fn apply_runtime_theme(app: &ComRc<IApplication>) {
    register_yaobow_theme();
    let cfg = YaobowConfig::load();
    let name = cfg.theme_for(YAOBOW_THEME_KEY);
    let target = if name.is_empty() {
        YAOBOW_THEME_KEY
    } else {
        name
    };
    app.engine()
        .borrow()
        .ui_manager()
        .imgui_context()
        .apply_theme(target);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn yaobow_theme_parses_and_defines_menu_item_padding() {
        let value: toml::Value = YAOBOW_THEME_TOML
            .parse()
            .expect("yaobow.toml must parse as TOML");
        let pad = value
            .get("menuItemPadding")
            .and_then(|v| v.as_array())
            .expect("menuItemPadding present");
        assert!(pad[0].as_float().unwrap_or(0.0) > 0.0);
    }

    #[test]
    fn register_yaobow_theme_makes_it_available() {
        register_yaobow_theme();
        assert!(radiance::imgui::available_themes().any(|name| name == YAOBOW_THEME_KEY));
    }
}
