//! Native CEGUI `.xml` layout loader & renderer for PAL4 combat HUD windows.
//!
//! Drives the combat HUD from original PAL4 `<GUILayout>` files via
//! `radiance::ui::UiTree` (adapted at load time from [`UiLayoutHandle`]):
//! - `CombatMainWindow.xml` (`StaticActionSequence` ATB rail)
//! - `CombatActionConsoleWindow.xml` (radial 6-button action console)
//! - `CombatRoleState.xml` (bottom party bar, frames, HP/Rage/MP fills)
//! - `CombatEndingWindow.xml` (settlement score/money/drops frames)
//! - `CombatMagicSelectWindow.xml` / `CombatStuntSelectWindow.xml` /
//!   `CombatPropertySelectWindow.xml` (spell/stunt/item selector windows)

use std::{cell::RefCell, collections::HashMap, rc::Rc};

use crosscom::ComRc;
use mini_fs::MiniFs;
#[cfg(test)]
use radiance::ui::{UiSprite, surface::draw_visual_scaled};
use radiance::{
    comdef::IUiHost,
    ui::{UiEvent, UiNode, UiPointer, UiRect, UiTree, UiVisual},
};
use radiance_scripting::{
    comdef::services::IUiLayoutHandle, services::texture_cache::ImguiTextureCache,
};

use crate::loaders::cegui::{ui_layout_handle::UiLayoutHandle, ui_tree::build_ui_tree};

use super::super::native_ui::{ListChrome, NativeLayout};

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

/// Retained `radiance::ui::UiTree` backing a single PAL4 combat CEGUI layout.
///
/// The `IUiLayoutHandle` is only kept alive to own the uploaded GPU atlas
/// textures in `ImguiTextureCache`; all runtime rendering and hit-testing go
/// directly through `tree` and the cached `window_rects` map.
pub struct CombatLayout {
    tree: RefCell<Rc<UiTree>>,
    native_size: [f32; 2],
    window_rects: HashMap<String, UiRect>,
    name_to_id: HashMap<String, u32>,
    pub(super) list_chrome: Option<ListChrome>,
    _atlas_owner: ComRc<IUiLayoutHandle>,
}

impl CombatLayout {
    pub fn from_handle(handle: ComRc<IUiLayoutHandle>) -> Self {
        let tree = build_ui_tree(&handle);
        let native_size = [
            (handle.native_width() as f32).max(1.0),
            (handle.native_height() as f32).max(1.0),
        ];
        let mut window_rects = HashMap::new();
        for wid in 0..handle.window_count() {
            let w = handle.window_rect(wid, 2);
            let h = handle.window_rect(wid, 3);
            if w > 0.5 && h > 0.5 {
                let key = handle.window_name(wid).to_ascii_lowercase();
                window_rects.entry(key).or_insert(UiRect {
                    x: handle.window_rect(wid, 0),
                    y: handle.window_rect(wid, 1),
                    width: w,
                    height: h,
                });
            }
        }
        let mut name_to_id = HashMap::new();
        collect_node_ids(tree.roots(), &mut name_to_id);
        let art = NativeLayout(Some(handle.clone()));
        let list_chrome = art
            .find("List")
            .map(|_| ListChrome::from_window(&art, "List"));
        Self {
            tree: RefCell::new(Rc::new(tree)),
            native_size,
            window_rects,
            name_to_id,
            list_chrome,
            _atlas_owner: handle,
        }
    }

    pub fn scale(&self, vw: f32, vh: f32) -> [f32; 2] {
        [vw / self.native_size[0], vh / self.native_size[1]]
    }

    pub(super) fn window_rect(&self, name: &str) -> Option<UiRect> {
        self.window_rects.get(&name.to_ascii_lowercase()).copied()
    }

    pub(super) fn widget_normal_art(
        &self,
        name: &str,
        scale: [f32; 2],
    ) -> Option<(UiRect, UiVisual)> {
        self.widget_art(name, scale, CeguiButtonState::Normal)
    }

    pub(super) fn widget_art(
        &self,
        name: &str,
        scale: [f32; 2],
        state: CeguiButtonState,
    ) -> Option<(UiRect, UiVisual)> {
        let id = self.name_to_id.get(&name.to_ascii_lowercase())?;
        let tree = self.tree.borrow();
        let node = tree.node(*id)?;
        Some((
            node.rect.scaled_xy([0.; 2], scale),
            select_state_visual(node, state).clone(),
        ))
    }

    pub(super) fn prepare_interactive(
        &self,
        ui: &ComRc<IUiHost>,
        vw: f32,
        vh: f32,
        pointer: UiPointer,
        configure: impl FnOnce(&mut UiTree),
    ) -> (PreparedCombatLayout<'_>, Vec<UiEvent>) {
        let mut installed = self.tree.borrow_mut();
        let tree = Rc::make_mut(&mut installed);
        for node in tree.roots_mut() {
            node.visible = true;
        }
        configure(tree);
        let (frame, events) = tree.update_frame(ui, [0.; 2], self.scale(vw, vh), pointer, None);
        (
            PreparedCombatLayout {
                tree: installed.clone(),
                frame,
                _layout: self,
            },
            events,
        )
    }
}

pub(super) struct PreparedCombatLayout<'a> {
    tree: Rc<UiTree>,
    frame: radiance::ui::UiTreeFrame,
    _layout: &'a CombatLayout,
}

impl PreparedCombatLayout<'_> {
    pub(super) fn paint(&self, ui: &ComRc<IUiHost>) {
        self.tree.paint_frame(ui, &self.frame);
    }

    pub(super) fn inspect(
        &self,
        inspection: &mut super::ui::CombatInspection<'_>,
        layer: &'static str,
    ) {
        inspection.layer(layer, &self.tree, &self.frame);
    }

    pub(super) fn inspect_selector(
        &self,
        inspection: &mut super::ui::CombatInspection<'_>,
        kind: super::ui::CombatSelectorKind,
    ) {
        inspection.selector_layer("selector_header", kind, &self.tree, &self.frame);
    }
}

fn collect_node_ids(nodes: &[UiNode], out: &mut HashMap<String, u32>) {
    for node in nodes {
        out.entry(node.name.to_ascii_lowercase()).or_insert(node.id);
        collect_node_ids(&node.children, out);
    }
}

/// Holds retained `CombatLayout` trees for PAL4 combat windows.
/// Preserved across `CombatUi::reset_transient()` so atlases are only uploaded once.
pub struct CombatCeguiLayouts {
    pub main_window: Option<CombatLayout>,
    pub action_console: Option<CombatLayout>,
    pub role_state: Option<CombatLayout>,
    pub ending_window: Option<CombatLayout>,
    pub magic_select: Option<CombatLayout>,
    pub stunt_select: Option<CombatLayout>,
    pub property_select: Option<CombatLayout>,
    pub quick_combat: Option<CombatLayout>,
    pub hint_window: Option<CombatLayout>,
    pub hint2_window: Option<CombatLayout>,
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
            UiLayoutHandle::try_create(vfs, &path, cache.clone()).map(CombatLayout::from_handle)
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

/// Finds a window's scaled screen rect by exact CEGUI window name.
pub fn find_window_rect(layout: &CombatLayout, name: &str, vw: f32, vh: f32) -> Option<ScreenRect> {
    let rect = layout.window_rect(name)?;
    let [sx, sy] = layout.scale(vw, vh);
    Some(ScreenRect {
        x: rect.x * sx,
        y: rect.y * sy,
        w: rect.width * sx,
        h: rect.height * sy,
    })
}

/// Draws a single named widget from a combat `UiTree`, optionally clipped
/// horizontally to `fill_ratio` (`0.0..=1.0`, useful for HP/MP/Rage bars) and
/// selecting normal/hover/pressed/disabled imagery.
#[allow(clippy::too_many_arguments)]
#[cfg(test)]
pub fn draw_named_widget(
    ui: &ComRc<IUiHost>,
    layout: &CombatLayout,
    name: &str,
    vw: f32,
    vh: f32,
    state: CeguiButtonState,
    fill_ratio: f32,
) -> Option<ScreenRect> {
    let &node_id = layout.name_to_id.get(&name.to_ascii_lowercase())?;
    let tree = layout.tree.borrow();
    let node = tree.node(node_id)?;
    let scale = layout.scale(vw, vh);
    let ui_rect = node.rect.scaled_xy([0.0, 0.0], scale);
    let visual = select_state_visual(node, state);
    let ratio = fill_ratio.clamp(0.0, 1.0);
    if ratio > 0.001 {
        let uniform_scale = scale[0].min(scale[1]);
        if ratio < 0.9999 {
            if let UiVisual::Sprite(s) = visual {
                let clipped_rect = UiRect {
                    width: ui_rect.width * ratio,
                    ..ui_rect
                };
                let clipped = UiSprite {
                    texture_id: s.texture_id,
                    uv: [
                        s.uv[0],
                        s.uv[1],
                        s.uv[0] + (s.uv[2] - s.uv[0]) * ratio,
                        s.uv[3],
                    ],
                };
                draw_visual_scaled(ui, &UiVisual::Sprite(clipped), clipped_rect, uniform_scale);
            } else {
                draw_visual_scaled(ui, visual, ui_rect, uniform_scale);
            }
        } else {
            draw_visual_scaled(ui, visual, ui_rect, uniform_scale);
        }
    }
    Some(ScreenRect {
        x: ui_rect.x,
        y: ui_rect.y,
        w: ui_rect.width,
        h: ui_rect.height,
    })
}

/// Draws all nodes in a combat `UiTree` except those whose window name
/// matches `skip_predicate`.
#[cfg(test)]
pub fn draw_layout_filtered(
    ui: &ComRc<IUiHost>,
    layout: &CombatLayout,
    vw: f32,
    vh: f32,
    mut skip_predicate: impl FnMut(&str) -> bool,
) {
    let mut installed = layout.tree.borrow_mut();
    let tree = Rc::make_mut(&mut installed);
    for node in tree.roots_mut() {
        node.visible = !skip_predicate(&node.name);
    }
    let _ = tree.render_scaled(ui, [0.0, 0.0], layout.scale(vw, vh), UiPointer::default());
    for node in tree.roots_mut() {
        node.visible = true;
    }
}

fn select_state_visual(node: &UiNode, state: CeguiButtonState) -> &UiVisual {
    let Some(states) = node.state_visuals.as_ref() else {
        return &node.visual;
    };
    let picked = match state {
        CeguiButtonState::Normal => states.pick(true, false, false, false),
        CeguiButtonState::Hover => states.pick(true, false, true, false),
        CeguiButtonState::Pressed => states.pick(true, true, true, false),
        CeguiButtonState::Disabled => states.pick(false, false, false, false),
    };
    if picked.is_empty() {
        &node.visual
    } else {
        picked
    }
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
