//! Native CEGUI `.xml` layout loader & renderer for PAL4 combat HUD windows.
//!
//! Drives the combat HUD from original PAL4 `<GUILayout>` files via
//! [`UiLayoutHandle`]:
//! - `CombatMainWindow.xml` (`StaticActionSequence` ATB rail)
//! - `CombatActionConsoleWindow.xml` (radial 6-button action console)
//! - `CombatRoleState.xml` (bottom party bar, frames, HP/Rage/MP fills)
//! - `CombatEndingWindow.xml` (settlement score/money/drops frames)
//! - `CombatMagicSelectWindow.xml` / `CombatStuntSelectWindow.xml` /
//!   `CombatPropertySelectWindow.xml` (spell/stunt/item selector windows)

use std::{cell::RefCell, rc::Rc};

use crosscom::ComRc;
use mini_fs::MiniFs;
use radiance::comdef::IUiHost;
use radiance_scripting::{
    comdef::services::IUiLayoutHandle, services::texture_cache::ImguiTextureCache,
};

use crate::loaders::cegui::ui_layout_handle::UiLayoutHandle;

/// Scaled screen-space rectangle `(x, y, w, h)` in pixels.
#[derive(Debug, Clone, Copy)]
pub struct ScreenRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl ScreenRect {
    pub fn contains(self, mx: f32, my: f32) -> bool {
        mx >= self.x && mx <= self.x + self.w && my >= self.y && my <= self.y + self.h
    }
}

/// Interactive button hit-test result for a CEGUI layout window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CeguiButtonState {
    Normal,
    Hover,
    Pressed,
    Disabled,
}

/// Holds parsed & GPU-uploaded `UiLayoutHandle`s for PAL4 combat windows.
/// Preserved across `CombatUi::reset_transient()` so atlases are only uploaded once.
pub struct CombatCeguiLayouts {
    pub main_window: Option<ComRc<IUiLayoutHandle>>,
    pub action_console: Option<ComRc<IUiLayoutHandle>>,
    pub role_state: Option<ComRc<IUiLayoutHandle>>,
    pub ending_window: Option<ComRc<IUiLayoutHandle>>,
    pub magic_select: Option<ComRc<IUiLayoutHandle>>,
    pub stunt_select: Option<ComRc<IUiLayoutHandle>>,
    pub property_select: Option<ComRc<IUiLayoutHandle>>,
    pub quick_combat: Option<ComRc<IUiLayoutHandle>>,
    pub hint_window: Option<ComRc<IUiLayoutHandle>>,
    pub hint2_window: Option<ComRc<IUiLayoutHandle>>,
}

impl std::fmt::Debug for CombatCeguiLayouts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CombatCeguiLayouts")
            .field("main_window", &self.main_window.is_some())
            .field("action_console", &self.action_console.is_some())
            .field("role_state", &self.role_state.is_some())
            .field("ending_window", &self.ending_window.is_some())
            .field("magic_select", &self.magic_select.is_some())
            .field("stunt_select", &self.stunt_select.is_some())
            .field("property_select", &self.property_select.is_some())
            .field("quick_combat", &self.quick_combat.is_some())
            .field("hint_window", &self.hint_window.is_some())
            .field("hint2_window", &self.hint2_window.is_some())
            .finish()
    }
}

impl CombatCeguiLayouts {
    pub fn load(vfs: &MiniFs, cache: Rc<RefCell<ImguiTextureCache>>) -> Self {
        let load_one = |name: &str| {
            let path = format!("/gamedata/ui/layouts/{name}");
            UiLayoutHandle::try_create(vfs, &path, cache.clone())
        };
        Self {
            main_window: load_one("CombatMainWindow.xml"),
            action_console: load_one("CombatActionConsoleWindow.xml"),
            role_state: load_one("CombatRoleState.xml"),
            ending_window: load_one("CombatEndingWindow.xml"),
            magic_select: load_one("CombatMagicSelectWindow.xml"),
            stunt_select: load_one("CombatStuntSelectWindow.xml"),
            property_select: load_one("CombatPropertySelectWindow.xml"),
            quick_combat: load_one("quickCombat.xml"),
            hint_window: load_one("CombathintWindow.xml"),
            hint2_window: load_one("Combathint2Window.xml"),
        }
    }

    pub fn has_any(&self) -> bool {
        self.main_window.is_some()
            || self.action_console.is_some()
            || self.role_state.is_some()
            || self.ending_window.is_some()
    }
}

/// Scale factors mapping a layout's native coordinate space (typically 800×600)
/// to the current viewport `(vw, vh)`.
#[derive(Debug, Clone, Copy)]
pub struct LayoutScale {
    pub sx: f32,
    pub sy: f32,
}

impl LayoutScale {
    pub fn for_layout(layout: &ComRc<IUiLayoutHandle>, vw: f32, vh: f32) -> Self {
        let nw = (layout.native_width() as f32).max(1.0);
        let nh = (layout.native_height() as f32).max(1.0);
        Self {
            sx: vw / nw,
            sy: vh / nh,
        }
    }

    pub fn rect(self, x: f32, y: f32, w: f32, h: f32) -> ScreenRect {
        ScreenRect {
            x: x * self.sx,
            y: y * self.sy,
            w: w * self.sx,
            h: h * self.sy,
        }
    }
}

/// Finds a window's scaled screen rect by exact CEGUI window name.
pub fn find_window_rect(
    layout: &ComRc<IUiLayoutHandle>,
    name: &str,
    vw: f32,
    vh: f32,
) -> Option<ScreenRect> {
    let scale = LayoutScale::for_layout(layout, vw, vh);
    let count = layout.window_count();
    for wid in 0..count {
        if layout.window_name(wid).eq_ignore_ascii_case(name) {
            let x = layout.window_rect(wid, 0);
            let y = layout.window_rect(wid, 1);
            let w = layout.window_rect(wid, 2);
            let h = layout.window_rect(wid, 3);
            if w > 0.5 && h > 0.5 {
                return Some(scale.rect(x, y, w, h));
            }
        }
    }
    None
}

/// Draws a single named draw command from a CEGUI layout, optionally clipped
/// horizontally to `fill_ratio` (`0.0..=1.0`, useful for HP/MP/Rage bars) and
/// selecting normal/hover/pressed/disabled imagery.
#[allow(clippy::too_many_arguments)]
pub fn draw_named_widget(
    ui: &ComRc<IUiHost>,
    layout: &ComRc<IUiLayoutHandle>,
    name: &str,
    vw: f32,
    vh: f32,
    state: CeguiButtonState,
    fill_ratio: f32,
) -> Option<ScreenRect> {
    let scale = LayoutScale::for_layout(layout, vw, vh);
    let count = layout.draw_count();
    for i in 0..count {
        let wid = layout.draw_window_id(i);
        if !layout.window_name(wid).eq_ignore_ascii_case(name) {
            continue;
        }
        let rect = scale.rect(
            layout.draw_x(i),
            layout.draw_y(i),
            layout.draw_w(i),
            layout.draw_h(i),
        );
        draw_cmd_with_state(ui, layout, i, rect, state, fill_ratio);
        return Some(rect);
    }
    None
}

/// Draws all draw commands in a CEGUI layout except those whose window name
/// matches `skip_predicate`.
pub fn draw_layout_filtered(
    ui: &ComRc<IUiHost>,
    layout: &ComRc<IUiLayoutHandle>,
    vw: f32,
    vh: f32,
    mut skip_predicate: impl FnMut(&str) -> bool,
) {
    let scale = LayoutScale::for_layout(layout, vw, vh);
    let count = layout.draw_count();
    for i in 0..count {
        let wid = layout.draw_window_id(i);
        let name = layout.window_name(wid);
        if skip_predicate(name) {
            continue;
        }
        let rect = scale.rect(
            layout.draw_x(i),
            layout.draw_y(i),
            layout.draw_w(i),
            layout.draw_h(i),
        );
        draw_cmd_with_state(ui, layout, i, rect, CeguiButtonState::Normal, 1.0);
    }
}

fn draw_cmd_with_state(
    ui: &ComRc<IUiHost>,
    layout: &ComRc<IUiLayoutHandle>,
    i: i32,
    rect: ScreenRect,
    state: CeguiButtonState,
    fill_ratio: f32,
) {
    let (tex, u0, v0, u1, v1) = match state {
        CeguiButtonState::Disabled if layout.draw_disabled_texture_com_id(i) != 0 => (
            layout.draw_disabled_texture_com_id(i),
            layout.draw_disabled_u0(i),
            layout.draw_disabled_v0(i),
            layout.draw_disabled_u1(i),
            layout.draw_disabled_v1(i),
        ),
        CeguiButtonState::Pressed if layout.draw_pressed_texture_com_id(i) != 0 => (
            layout.draw_pressed_texture_com_id(i),
            layout.draw_pressed_u0(i),
            layout.draw_pressed_v0(i),
            layout.draw_pressed_u1(i),
            layout.draw_pressed_v1(i),
        ),
        CeguiButtonState::Hover if layout.draw_hover_texture_com_id(i) != 0 => (
            layout.draw_hover_texture_com_id(i),
            layout.draw_hover_u0(i),
            layout.draw_hover_v0(i),
            layout.draw_hover_u1(i),
            layout.draw_hover_v1(i),
        ),
        _ => (
            layout.draw_texture_com_id(i),
            layout.draw_u0(i),
            layout.draw_v0(i),
            layout.draw_u1(i),
            layout.draw_v1(i),
        ),
    };
    if tex == 0 {
        return;
    }
    let ratio = fill_ratio.clamp(0.0, 1.0);
    if ratio <= 0.001 {
        return;
    }
    let clipped_w = rect.w * ratio;
    let clipped_u1 = u0 + (u1 - u0) * ratio;
    ui.image_rect(
        tex as i32,
        rect.x,
        rect.y,
        rect.x + clipped_w,
        rect.y + rect.h,
        u0,
        v0,
        clipped_u1,
        v1,
    );
}

#[cfg(test)]
mod tests {
    use crate::loaders::cegui::layout::parse_layout_bytes;

    #[test]
    fn parses_all_pal4_combat_cegui_xml_layouts() {
        let root = std::env::var("PAL4_ASSET_ROOT").unwrap_or_else(|_| {
            format!(
                "{}/data/PAL4",
                std::env::var("HOME").unwrap_or_else(|_| "/tmp".into())
            )
        });
        let layouts_dir = std::path::Path::new(&root).join("gamedata/ui/layouts");
        if !layouts_dir.exists() {
            return;
        }
        let expected = [
            ("CombatMainWindow.xml", "StaticActionSequence"),
            ("CombatActionConsoleWindow.xml", "BtnAttack"),
            ("CombatRoleState.xml", "PanelRoleState"),
            ("CombatEndingWindow.xml", "PanelScoreMark"),
            ("CombatMagicSelectWindow.xml", "WinSelect1"),
            ("CombatStuntSelectWindow.xml", "WinSelect"),
            ("CombatPropertySelectWindow.xml", "WinSelect2"),
            ("quickCombat.xml", "PanelCombat"),
            ("CombathintWindow.xml", "ImgFrame"),
            ("Combathint2Window.xml", "StaticPanel"),
        ];
        for (file, widget) in expected {
            let bytes = std::fs::read(layouts_dir.join(file))
                .unwrap_or_else(|e| panic!("failed to read {file}: {e}"));
            let parsed = parse_layout_bytes(&bytes)
                .unwrap_or_else(|e| panic!("failed to parse {file}: {e}"));
            let found = parsed
                .windows
                .iter()
                .any(|w| w.name.eq_ignore_ascii_case(widget));
            assert!(found, "{file} did not contain expected widget '{widget}'");
        }
    }
}
