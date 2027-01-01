//! Canonical `IConfigService` exposed to p7 scripts.
//!
//! Both `yaobow` and `yaobow_editor` use this one impl — the IDL class
//! is declared in `crosscom/idl/shared_services.idl`, so the
//! `ComObject_ConfigService!` macro is generated in `shared` and the
//! orphan rule is satisfied here.
//!
//! The interface is keyed by `&str config_key` (matching
//! `GameType::config_key()`); ordinal axes belong to `IGameRegistry`,
//! not to the config surface.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;

use crosscom::ComRc;

use radiance::imgui::{ImguiContext, available_themes};
use radiance_scripting::comdef::services::{IConfigService, IConfigServiceImpl};

use crate::GameType;
use crate::config::YaobowConfig;

pub struct ConfigService {
    config: Rc<RefCell<YaobowConfig>>,
    /// Optional handle to the live imgui context so script-driven theme
    /// changes can be applied immediately. Headless tests pass `None`.
    imgui: Option<Rc<ImguiContext>>,
    last_string: RefCell<String>,
    folder_picker_failed: Cell<bool>,
}

ComObject_ConfigService!(super::ConfigService);

impl ConfigService {
    pub fn create(config: Rc<RefCell<YaobowConfig>>) -> ComRc<IConfigService> {
        Self::create_with_imgui(config, None)
    }

    /// Variant that also wires the live `ImguiContext`, enabling
    /// `apply_theme` to push a theme to the running UI. Pass `None` from
    /// headless tests.
    pub fn create_with_imgui(
        config: Rc<RefCell<YaobowConfig>>,
        imgui: Option<Rc<ImguiContext>>,
    ) -> ComRc<IConfigService> {
        ComRc::from_object(Self {
            config,
            imgui,
            last_string: RefCell::new(String::new()),
            folder_picker_failed: Cell::new(false),
        })
    }

    fn store_folder_pick(&self, result: Result<Option<PathBuf>, ()>) -> &str {
        self.folder_picker_failed.set(result.is_err());
        *self.last_string.borrow_mut() = result
            .ok()
            .flatten()
            .map(|path| path.to_string_lossy().into_owned())
            .unwrap_or_default();
        // SAFETY: see ConfigService::get_asset_path.
        unsafe { (*self.last_string.as_ptr()).as_str() }
    }
}

impl IConfigServiceImpl for ConfigService {
    fn get_asset_path(&self, config_key: &str) -> &str {
        let value = match GameType::from_config_key(config_key) {
            Some(g) => self.config.borrow().asset_path_for(g).to_string(),
            None => String::new(),
        };
        *self.last_string.borrow_mut() = value;
        // SAFETY: the returned slice points at `last_string`. The
        // dispatcher copies it into a CString synchronously before any
        // subsequent call can mutate `last_string`, and the runtime is
        // single-threaded.
        unsafe { (*self.last_string.as_ptr()).as_str() }
    }

    fn set_asset_path(&self, config_key: &str, path: &str) {
        if let Some(g) = GameType::from_config_key(config_key) {
            self.config.borrow_mut().set_asset_path(g, path.to_string());
        }
    }

    fn save(&self) -> bool {
        match self.config.borrow().save() {
            Ok(()) => true,
            Err(e) => {
                log::warn!("failed to save yaobow config: {}", e);
                false
            }
        }
    }

    fn reload(&self) {
        *self.config.borrow_mut() = YaobowConfig::load();
    }

    fn pick_folder(&self, initial: &str) -> &str {
        self.store_folder_pick(pick_folder_native(initial))
    }

    fn folder_picker_failed(&self) -> bool {
        self.folder_picker_failed.get()
    }

    fn pick_save_file(&self, initial: &str, default_name: &str, ext_filter: &str) -> &str {
        let picked = pick_save_file_native(initial, default_name, ext_filter);
        *self.last_string.borrow_mut() = picked;
        // SAFETY: see ConfigService::get_asset_path.
        unsafe { (*self.last_string.as_ptr()).as_str() }
    }

    fn pick_open_file(&self, initial: &str, ext_filter: &str) -> &str {
        let picked = pick_open_file_native(initial, ext_filter);
        *self.last_string.borrow_mut() = picked;
        // SAFETY: see ConfigService::get_asset_path.
        unsafe { (*self.last_string.as_ptr()).as_str() }
    }

    fn get_theme(&self, config_key: &str) -> &str {
        let value = self.config.borrow().theme_for(config_key).to_string();
        *self.last_string.borrow_mut() = value;
        // SAFETY: see ConfigService::get_asset_path.
        unsafe { (*self.last_string.as_ptr()).as_str() }
    }

    fn set_theme(&self, config_key: &str, name: &str) {
        self.config
            .borrow_mut()
            .set_theme(config_key, name.to_string());
    }

    fn apply_theme(&self, name: &str) {
        match &self.imgui {
            Some(ctx) => {
                ctx.apply_theme(name);
            }
            None => log::debug!(
                "apply_theme('{}') ignored: ConfigService has no ImguiContext",
                name
            ),
        }
    }

    fn available_theme_count(&self) -> i32 {
        available_themes().count() as i32
    }

    fn available_theme_at(&self, index: i32) -> &str {
        let value = if index < 0 {
            String::new()
        } else {
            available_themes()
                .nth(index as usize)
                .map(|s| s.to_string())
                .unwrap_or_default()
        };
        *self.last_string.borrow_mut() = value;
        // SAFETY: see ConfigService::get_asset_path.
        unsafe { (*self.last_string.as_ptr()).as_str() }
    }

    fn get_scene_scale_mode(&self) -> &str {
        let value = self.config.borrow().scene_scale_mode().as_str().to_string();
        *self.last_string.borrow_mut() = value;
        // SAFETY: see ConfigService::get_asset_path.
        unsafe { (*self.last_string.as_ptr()).as_str() }
    }

    fn set_scene_scale_mode(&self, mode: &str) {
        let parsed = crate::config::SceneScaleMode::from_str(mode);
        self.config.borrow_mut().set_scene_scale_mode(parsed);
    }
}

#[cfg(all(
    feature = "desktop-dialogs",
    any(target_os = "windows", target_os = "linux", target_os = "macos")
))]
fn pick_folder_native(initial: &str) -> Result<Option<PathBuf>, ()> {
    use native_dialog::FileDialogBuilder;
    let mut dialog = FileDialogBuilder::default();
    if !initial.is_empty() {
        dialog = dialog.set_location(initial);
    }
    match dialog.open_single_dir().show() {
        Ok(path) => Ok(path),
        Err(e) => {
            log::warn!("folder picker failed: {}", e);
            Err(())
        }
    }
}

#[cfg(not(all(
    feature = "desktop-dialogs",
    any(target_os = "windows", target_os = "linux", target_os = "macos")
)))]
fn pick_folder_native(_initial: &str) -> Result<Option<PathBuf>, ()> {
    Err(())
}

#[cfg(all(
    feature = "desktop-dialogs",
    any(target_os = "windows", target_os = "linux", target_os = "macos")
))]
fn pick_save_file_native(initial: &str, default_name: &str, ext_filter: &str) -> String {
    use native_dialog::FileDialogBuilder;
    let mut dialog = FileDialogBuilder::default();
    if !initial.is_empty() {
        dialog = dialog.set_location(initial);
    }
    if !default_name.is_empty() {
        dialog = dialog.set_filename(default_name);
    }
    if !ext_filter.is_empty() {
        // Single-extension filter matches the editor's only caller
        // today ("glb"); the description doubles as the dropdown
        // label and is harmless when it duplicates the extension.
        dialog = dialog.add_filter(ext_filter, &[ext_filter]);
    }
    let result = match dialog.save_single_file().show() {
        Ok(Some(path)) => path.to_string_lossy().to_string(),
        Ok(None) => String::new(),
        Err(e) => {
            log::warn!("save-file picker failed: {}", e);
            String::new()
        }
    };
    // Some platforms / desktop environments do not append the
    // selected extension automatically. Always normalize so callers
    // get a deterministic suffix.
    if !result.is_empty() && !ext_filter.is_empty() {
        let needs_ext = std::path::Path::new(&result)
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| !e.eq_ignore_ascii_case(ext_filter))
            .unwrap_or(true);
        if needs_ext {
            return format!("{}.{}", result, ext_filter);
        }
    }
    result
}

#[cfg(not(all(
    feature = "desktop-dialogs",
    any(target_os = "windows", target_os = "linux", target_os = "macos")
)))]
fn pick_save_file_native(_initial: &str, _default_name: &str, _ext_filter: &str) -> String {
    String::new()
}

#[cfg(all(
    feature = "desktop-dialogs",
    any(target_os = "windows", target_os = "linux", target_os = "macos")
))]
fn pick_open_file_native(initial: &str, ext_filter: &str) -> String {
    use native_dialog::FileDialogBuilder;
    let mut dialog = FileDialogBuilder::default();
    if !initial.is_empty() {
        dialog = dialog.set_location(initial);
    }
    if !ext_filter.is_empty() {
        dialog = dialog.add_filter(ext_filter, &[ext_filter]);
    }
    match dialog.open_single_file().show() {
        Ok(Some(path)) => path.to_string_lossy().to_string(),
        Ok(None) => String::new(),
        Err(e) => {
            log::warn!("open-file picker failed: {}", e);
            String::new()
        }
    }
}

#[cfg(not(all(
    feature = "desktop-dialogs",
    any(target_os = "windows", target_os = "linux", target_os = "macos")
)))]
fn pick_open_file_native(_initial: &str, _ext_filter: &str) -> String {
    String::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folder_picker_distinguishes_failure_from_cancellation_and_resets_status() {
        let service = ConfigService {
            config: Rc::default(),
            imgui: None,
            last_string: RefCell::default(),
            folder_picker_failed: Cell::new(false),
        };
        assert_eq!(service.store_folder_pick(Err(())), "");
        assert!(service.folder_picker_failed());
        assert_eq!(service.store_folder_pick(Ok(None)), "");
        assert!(!service.folder_picker_failed());
        assert_eq!(service.store_folder_pick(Err(())), "");
        assert_eq!(
            service.store_folder_pick(Ok(Some(PathBuf::from("/games/仙剑三 assets")))),
            "/games/仙剑三 assets"
        );
        assert!(!service.folder_picker_failed());
    }
}
