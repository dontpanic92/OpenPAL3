//! PAL4 interactive combat HUD, command menu, target selector, and settlement overlay.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use crosscom::ComRc;
use mini_fs::MiniFs;
use radiance::{
    comdef::IUiHost,
    ui::{
        ControlKind, UiEvent, UiNineSlice, UiNode, UiPointer, UiRect, UiSprite, UiTree,
        UiTreeFrame, UiVisual, surface::draw_visual_scaled,
    },
};
use radiance_scripting::services::texture_cache::{ImguiTextureCache, next_handle_com_id};

use super::{
    battle::BattleSimulation,
    cegui_layouts::{
        CeguiButtonState, CombatCeguiLayouts, CombatLayout, PreparedCombatLayout, ScreenRect,
        find_window_rect,
    },
    presentation::{
        CombatPopup, CombatPresentation, PopupKind, is_resource_number, zi0_popup_sprite,
    },
    settlement::{BattleSettlement, CombatGrade},
    state::{
        ActiveStatus, BattleOutcome, BattlePhase, CombatCommand, CombatSide, CombatTarget,
        Combatant, CombatantId, HpState, StatusKind,
    },
};
use crate::loaders::cegui::imageset as cegui_imageset;
use crate::openpal4::native_ui::{ListChrome, NativePainter, Rect, hit_button};
use crate::openpal4::states::persistent_state::Pal4PersistentState;

/// Uploaded PAL4 combat portrait atlas (`zhangdouxiaotouxiang_0.imageset`).
pub struct CombatPortraitAtlas {
    com_id: i64,
    /// Normalized `(u0, v0, u1, v1)` UV rects keyed by lowercase portrait ID.
    uv_rects: HashMap<String, (f32, f32, f32, f32)>,
    pending_forgets: Rc<RefCell<Vec<i64>>>,
}

impl std::fmt::Debug for CombatPortraitAtlas {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CombatPortraitAtlas")
            .field("com_id", &self.com_id)
            .field("entries", &self.uv_rects.len())
            .finish()
    }
}

impl Drop for CombatPortraitAtlas {
    fn drop(&mut self) {
        if self.com_id != 0 {
            self.pending_forgets.borrow_mut().push(self.com_id);
        }
    }
}

impl CombatPortraitAtlas {
    fn load(vfs: &MiniFs, cache: &Rc<RefCell<ImguiTextureCache>>) -> Option<Self> {
        let path = "/gamedata/ui/imagesets/zhangdouxiaotouxiang_0.imageset";
        let (imageset, png_bytes) = match cegui_imageset::load_imageset_with_atlas(vfs, path) {
            Ok(pair) => pair,
            Err(e) => {
                log::warn!("CombatPortraitAtlas: failed to load {}: {}", path, e);
                return None;
            }
        };
        let img = match image::load_from_memory(&png_bytes) {
            Ok(i) => i.to_rgba8(),
            Err(e) => {
                log::warn!("CombatPortraitAtlas: failed to decode PNG {}: {}", path, e);
                return None;
            }
        };
        let (tex_w, tex_h) = img.dimensions();
        if tex_w == 0 || tex_h == 0 {
            return None;
        }
        let com_id = next_handle_com_id();
        let pending_forgets = {
            let mut c = cache.borrow_mut();
            c.upload_pixels(com_id, &img.into_raw(), tex_w, tex_h)?;
            c.pending_forgets_sink()
        };
        let tw = tex_w as f32;
        let th = tex_h as f32;
        let mut uv_rects = HashMap::with_capacity(imageset.images.len());
        for (name, rect) in &imageset.images {
            uv_rects.insert(
                name.to_ascii_lowercase(),
                (
                    rect.x as f32 / tw,
                    rect.y as f32 / th,
                    (rect.x + rect.width) as f32 / tw,
                    (rect.y + rect.height) as f32 / th,
                ),
            );
        }
        log::info!(
            "CombatPortraitAtlas: uploaded zhangdouxiaotouxiang0 ({}x{}, {} portraits) as com_id={}",
            tex_w,
            tex_h,
            uv_rects.len(),
            com_id
        );
        Some(Self {
            com_id,
            uv_rects,
            pending_forgets,
        })
    }

    fn uv_for(&self, c: &Combatant) -> Option<(f32, f32, f32, f32)> {
        if let Some(role) = c.role_slot {
            // PAL4 protagonist portrait IDs in `zhangdouxiaotouxiang_0.imageset`:
            // 0=云天河("101"), 1=韩菱纱("103"), 2=柳梦璃("106"), 3=慕容紫英("105").
            let key = match role {
                0 => "101",
                1 => "103",
                2 => "106",
                3 => "105",
                _ => "101",
            };
            if let Some(&uv) = self.uv_rects.get(key) {
                return Some(uv);
            }
        }
        let model_lc = c.model.trim().to_ascii_lowercase();
        if let Some(&uv) = self.uv_rects.get(&model_lc) {
            return Some(uv);
        }
        // Try stripping leading non-digits/prefix or matching 3-char numeric suffix.
        let trimmed = model_lc.trim_start_matches(|ch: char| ch == 'm' || ch == 'c');
        if let Some(&uv) = self.uv_rects.get(trimmed) {
            return Some(uv);
        }
        None
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandSubmenu {
    Root,
    Magic,
    Stunt,
    Item,
    Swap { out_actor: Option<CombatantId> },
    SelectTarget(PendingTargetAction),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PendingTargetAction {
    Attack,
    Magic(i32),
    Stunt(i32),
    Item(i32),
}

/// Actions emitted by clicking HUD buttons during `render`.
#[derive(Debug, Clone)]
pub enum CombatUiAction {
    SubmitCommand(CombatantId, CombatCommand),
    ToggleAuto,
    RunQuickCombat,
    DismissDialogue,
    DismissEnding,
}

/// Uploaded PAL4 combat HUD chrome atlas (`duihuakuang_0.imageset`).
///
/// Supplies authentic PAL4 combat frames: `jingdutiao` (ATB timeline),
/// `zhangdoukuan` (command/settlement frame), `skillusingblank` (skill banner),
/// `wentikuanganniu*` (buttons), and `dihuawens`/`dihuawenx` (ornaments).
pub struct CombatChromeAtlas {
    com_id: i64,
    uv_rects: HashMap<String, (f32, f32, f32, f32)>,
    pending_forgets: Rc<RefCell<Vec<i64>>>,
}

impl std::fmt::Debug for CombatChromeAtlas {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CombatChromeAtlas")
            .field("com_id", &self.com_id)
            .field("entries", &self.uv_rects.len())
            .finish()
    }
}

impl Drop for CombatChromeAtlas {
    fn drop(&mut self) {
        if self.com_id != 0 {
            self.pending_forgets.borrow_mut().push(self.com_id);
        }
    }
}

impl CombatChromeAtlas {
    pub(in crate::openpal4) fn load_role_damage_font(
        vfs: &MiniFs,
        cache: &Rc<RefCell<ImguiTextureCache>>,
    ) -> Option<Self> {
        Self::load_path(vfs, cache, "/gamedata/ui/fonts/RoleHpDec.imageset")
    }

    pub(in crate::openpal4) fn draw_role_damage_number(
        &self,
        ui: &ComRc<IUiHost>,
        damage: i32,
        center: (f32, f32),
        viewport: (f32, f32),
        scale: f32,
    ) {
        let digits = (-damage).to_string();
        let cell = centered_number_cell(&digits, center, viewport, scale);
        self.draw_bitmap_digits(ui, &digits, cell, cell.w, 1.);
    }

    fn load(vfs: &MiniFs, cache: &Rc<RefCell<ImguiTextureCache>>) -> Option<Self> {
        Self::load_path(vfs, cache, "/gamedata/ui/imagesets/duihuakuang_0.imageset")
    }

    fn load_path(vfs: &MiniFs, cache: &Rc<RefCell<ImguiTextureCache>>, path: &str) -> Option<Self> {
        let (imageset, png_bytes) = match cegui_imageset::load_imageset_with_atlas(vfs, path) {
            Ok(pair) => pair,
            Err(e) => {
                log::warn!("CombatChromeAtlas: failed to load {}: {}", path, e);
                return None;
            }
        };
        let img = image::load_from_memory(&png_bytes).ok()?.to_rgba8();
        let (tex_w, tex_h) = img.dimensions();
        if tex_w == 0 || tex_h == 0 {
            return None;
        }
        let com_id = next_handle_com_id();
        let pending_forgets = {
            let mut c = cache.borrow_mut();
            c.upload_pixels(com_id, &img.into_raw(), tex_w, tex_h)?;
            c.pending_forgets_sink()
        };
        let tw = tex_w as f32;
        let th = tex_h as f32;
        let mut uv_rects = HashMap::with_capacity(imageset.images.len());
        for (name, rect) in &imageset.images {
            let (u0, v0, u1, v1) = if rect.width > 1 && rect.height > 1 {
                (
                    (rect.x as f32 + 0.5) / tw,
                    (rect.y as f32 + 0.5) / th,
                    ((rect.x + rect.width) as f32 - 0.5) / tw,
                    ((rect.y + rect.height) as f32 - 0.5) / th,
                )
            } else {
                (
                    rect.x as f32 / tw,
                    rect.y as f32 / th,
                    (rect.x + rect.width) as f32 / tw,
                    (rect.y + rect.height) as f32 / th,
                )
            };
            uv_rects.insert(name.to_ascii_lowercase(), (u0, v0, u1, v1));
        }
        log::info!(
            "CombatChromeAtlas: uploaded duihuakuang0 ({}x{}, {} sprites) as com_id={}",
            tex_w,
            tex_h,
            uv_rects.len(),
            com_id
        );
        Some(Self {
            com_id,
            uv_rects,
            pending_forgets,
        })
    }

    fn load_single_image(
        vfs: &MiniFs,
        cache: &Rc<RefCell<ImguiTextureCache>>,
        path: &str,
        key: &str,
    ) -> Option<Self> {
        let mut f = mini_fs::StoreExt::open(vfs, path).ok()?;
        let mut bytes = Vec::new();
        std::io::Read::read_to_end(&mut f, &mut bytes).ok()?;
        let img = image::load_from_memory(&bytes).ok()?.to_rgba8();
        let (tex_w, tex_h) = img.dimensions();
        if tex_w == 0 || tex_h == 0 {
            return None;
        }
        let com_id = next_handle_com_id();
        let pending_forgets = {
            let mut c = cache.borrow_mut();
            c.upload_pixels(com_id, &img.into_raw(), tex_w, tex_h)?;
            c.pending_forgets_sink()
        };
        let mut uv_rects = HashMap::with_capacity(1);
        uv_rects.insert(key.to_string(), (0.0, 0.0, 1.0, 1.0));
        Some(Self {
            com_id,
            uv_rects,
            pending_forgets,
        })
    }

    fn draw(&self, ui: &ComRc<IUiHost>, name: &str, x0: f32, y0: f32, x1: f32, y1: f32) -> bool {
        let Some(&(u0, v0, u1, v1)) = self.uv_rects.get(name) else {
            return false;
        };
        ui.image_rect(self.com_id as i32, x0, y0, x1, y1, u0, v0, u1, v1);
        true
    }

    fn sprite(&self, name: &str) -> UiSprite {
        self.uv_rects.get(name).map_or(
            UiSprite {
                texture_id: 0,
                uv: [0.0; 4],
            },
            |&(u0, v0, u1, v1)| UiSprite {
                texture_id: self.com_id as i32,
                uv: [u0, v0, u1, v1],
            },
        )
    }

    fn nine_slice_visual(&self, prefix: &str, rect: UiRect, cw: f32, ch: f32) -> UiVisual {
        let cw = cw.min(rect.width * 0.45);
        let ch = ch.min(rect.height * 0.45);
        let mut center = self.sprite(&format!("{prefix}9"));
        if center.texture_id == 0 {
            // Handle PAL4's native imageset typo `guaiwuxuantingkuan9` (missing trailing 'g').
            if let Some(trimmed) = prefix.strip_suffix('g') {
                center = self.sprite(&format!("{trimmed}9"));
            }
        }
        UiVisual::nine_slice(UiNineSlice {
            slices: [
                self.sprite(&format!("{prefix}1")),
                self.sprite(&format!("{prefix}2")),
                self.sprite(&format!("{prefix}3")),
                self.sprite(&format!("{prefix}8")),
                center,
                self.sprite(&format!("{prefix}4")),
                self.sprite(&format!("{prefix}7")),
                self.sprite(&format!("{prefix}6")),
                self.sprite(&format!("{prefix}5")),
            ],
            edges: [cw, ch, cw, ch],
        })
    }

    /// Render a numeric popup string (e.g. `"-98"`, `"+120"`, `"98"`) using native 19x25
    /// PAL4 bitmap digit glyphs (`MonsterHpDec`, `RoleHpDec`, `HpInc`, `MpInc`).
    /// Returns `true` if at least one bitmap digit glyph was drawn.
    fn draw_bitmap_digits(
        &self,
        ui: &ComRc<IUiHost>,
        digits: &str,
        cell: ScreenRect,
        advance: f32,
        opacity: f32,
    ) -> bool {
        let mut cx = cell.x;
        let mut drew_any = false;
        for sprite in self.bitmap_digit_sprites(digits) {
            paint_popup_sprite(ui, sprite, UiRect::new(cx, cell.y, cell.w, cell.h), opacity);
            cx += advance;
            drew_any = true;
        }
        drew_any
    }

    fn bitmap_digit_sprites<'a>(&'a self, digits: &'a str) -> impl Iterator<Item = UiSprite> + 'a {
        digits
            .chars()
            .filter_map(bitmap_digit_glyph_key)
            .filter_map(|key| self.sprite_if_present(key))
    }

    fn sprite_if_present(&self, key: &str) -> Option<UiSprite> {
        let &(u0, v0, u1, v1) = self.uv_rects.get(key)?;
        Some(UiSprite {
            texture_id: self.com_id as i32,
            uv: [u0, v0, u1, v1],
        })
    }
}

fn centered_number_cell(
    digits: &str,
    center: (f32, f32),
    viewport: (f32, f32),
    scale: f32,
) -> ScreenRect {
    let w = 19.0 * (viewport.0 / 800.0) * scale;
    let h = 25.0 * (viewport.1 / 600.0) * scale;
    let count = digits
        .chars()
        .filter(|&ch| bitmap_digit_glyph_key(ch).is_some())
        .count();
    ScreenRect {
        x: center.0 - w * count as f32 * 0.5,
        y: center.1 - h * 0.5,
        w,
        h,
    }
}

fn calligraphy_rect(center: (f32, f32), viewport: (f32, f32)) -> ScreenRect {
    let w = 86.0 * (viewport.0 / 800.0);
    let h = 54.0 * (viewport.1 / 600.0);
    ScreenRect {
        x: center.0 - w * 0.5,
        y: center.1 - h * 0.5,
        w,
        h,
    }
}

/// Maps a combat popup character to its CEGUI imageset glyph name.
/// Native `HpInc.font` and `MpInc.font` map Codepoint 43 (`'+'`) to `Image="-"`,
/// while `RoleHpDec.font` and `MonsterHpDec.font` map Codepoint 45 (`'-'`) to `Image="-"`.
fn bitmap_digit_glyph_key(ch: char) -> Option<&'static str> {
    match ch {
        '+' | '-' => Some("-"),
        '0' => Some("0"),
        '1' => Some("1"),
        '2' => Some("2"),
        '3' => Some("3"),
        '4' => Some("4"),
        '5' => Some("5"),
        '6' => Some("6"),
        '7' => Some("7"),
        '8' => Some("8"),
        '9' => Some("9"),
        _ => None,
    }
}

fn popup_opacity(kind: PopupKind, age: f32, lifetime: f32) -> f32 {
    let opacity = match kind {
        // Native HP/MP numeric popups (0x4c2370 -> 0x4c2390) hold for 0.5s, then fade linearly.
        PopupKind::Damage | PopupKind::Crit | PopupKind::Heal | PopupKind::MpHeal => {
            (lifetime - age) / (lifetime - 0.5)
        }
        PopupKind::Miss | PopupKind::Immune | PopupKind::Counter => {
            (lifetime - age) / (lifetime - 1.0)
        }
        _ => 1.0 - (age / lifetime).powi(2),
    };
    opacity.clamp(0.0, 1.0)
}

const LIST_BODY: u32 = 0;
const LIST_UP: u32 = 1;
const LIST_DOWN: u32 = 2;
const LIST_THUMB: u32 = 3;

#[derive(Debug)]
struct CombatListCursor {
    hover: usize,
    selected: Option<usize>,
    controls: Rc<UiTree>,
}

impl Default for CombatListCursor {
    fn default() -> Self {
        let mut roots: Vec<_> = [
            (LIST_BODY, "List"),
            (LIST_UP, "Scroll up"),
            (LIST_DOWN, "Scroll down"),
        ]
        .into_iter()
        .map(|(id, name)| {
            let mut button = hit_button(id, name, Rect::default());
            button.report_pointer_press = true;
            button.custom_paint = id != LIST_BODY;
            button.skip_self_paint = id == LIST_BODY;
            button
        })
        .collect();
        let mut thumb = UiNode::new(
            LIST_THUMB,
            "Scroll thumb",
            UiRect::default(),
            ControlKind::Static,
        );
        thumb.custom_paint = true;
        roots.push(thumb);
        Self {
            hover: 0,
            selected: None,
            controls: Rc::new(UiTree::from_roots(roots)),
        }
    }
}

#[derive(Debug)]
struct CombatTabControls(Rc<UiTree>);

impl Default for CombatTabControls {
    fn default() -> Self {
        let mut tree = UiTree::from_roots(
            (0..6)
                .map(|id| hit_button(id, "Combat submenu", Rect::default()))
                .collect(),
        );
        tree.root_hit_first = true;
        Self(Rc::new(tree))
    }
}

enum CombatTabAction<T> {
    Close,
    Select(T),
}

struct PreparedSelectorChrome<'a> {
    base: PreparedCombatLayout<'a>,
    tabs: Option<(Rc<UiTree>, UiTreeFrame)>,
}

impl PreparedSelectorChrome<'_> {
    fn inspect(&self, inspection: &mut CombatInspection<'_>, kind: CombatSelectorKind) {
        self.base.inspect_selector(inspection, kind);
        #[cfg(feature = "agent")]
        if let Some((tree, frame)) = &self.tabs
            && let Some(collector) = &mut inspection.collector
        {
            let mut nodes = tree.inspect_frame(frame);
            nodes.retain(|node| node.visible);
            collector.add_screen_tree(
                "selector_tabs",
                radiance::ui::UiTreeInspection {
                    id: kind.tree_owner(0),
                    nodes,
                },
                |_| None,
            );
        }
    }

    fn paint(&self, ui: &ComRc<IUiHost>) {
        self.base.paint(ui);
        if let Some((tree, frame)) = &self.tabs {
            tree.paint_frame(ui, frame);
        }
    }
}

impl CombatTabControls {
    fn prepare<'a, T: Copy + PartialEq>(
        &mut self,
        ui: &ComRc<IUiHost>,
        layout: &'a CombatLayout,
        kind: CombatSelectorKind,
        [w, h]: [f32; 2],
        pointer: UiPointer,
        tabs: &[(&str, T, bool)],
        active: Option<T>,
    ) -> (PreparedSelectorChrome<'a>, Option<CombatTabAction<T>>) {
        let tree = Rc::make_mut(&mut self.0);
        let scale = layout.scale(w, h);
        let (return_button, tab_nodes) = tree.roots_mut().split_first_mut().unwrap();
        // Return stays in the base chrome to retain its authored paint order.
        let return_rect = layout.window_rect("anniu-shu");
        return_button.visible = return_rect.is_some();
        if let Some(rect) = return_rect {
            return_button.rect = rect;
        }
        for (index, node) in tab_nodes.iter_mut().enumerate() {
            node.visible = false;
            if let Some(&(name, value, enabled)) = tabs.get(index)
                && let Some((rect, visual)) = layout.widget_normal_art(name, [1.; 2])
            {
                node.name = name.into();
                node.rect = rect;
                node.visual = visual;
                node.visible = true;
                node.enabled = enabled;
                node.set_selected(active == Some(value));
                node.set_binding_key(Some(kind.tab_binding(index)));
            }
        }
        let (frame, events) =
            tree.update_frame(ui, [0.; 2], scale, press_activation(pointer), None);
        let action = events.into_iter().find_map(|event| match event {
            UiEvent::Clicked { id: 0, .. } => Some(CombatTabAction::Close),
            UiEvent::Clicked { id, .. } => tabs.get(id as usize - 1).and_then(|&(_, value, _)| {
                (Some(value) != active).then_some(CombatTabAction::Select(value))
            }),
            _ => None,
        });
        let (base, _) = layout.prepare_interactive(ui, w, h, UiPointer::default(), |tree| {
            for node in tree.roots_mut() {
                let name = node.name.as_str();
                node.visible = !name.starts_with("Edit")
                    && name != "List"
                    && !tabs.iter().any(|&(tab, _, _)| name == tab);
            }
        });
        tree.roots_mut()[0].visible = false;
        let show_tabs = !matches!(action, Some(CombatTabAction::Close)) && !tabs.is_empty();
        if show_tabs {
            for node in tree
                .roots_mut()
                .iter_mut()
                .skip(1)
                .filter(|node| node.visible)
            {
                let control = frame.root_control_state(node);
                let art = if !control.enabled {
                    CeguiButtonState::Disabled
                } else if control.selected {
                    CeguiButtonState::Pressed
                } else if control.hovered {
                    CeguiButtonState::Hover
                } else {
                    continue;
                };
                if let Some((_, visual)) = layout.widget_art(&node.name, [1.; 2], art) {
                    node.visual = visual;
                }
            }
        }
        let tabs = show_tabs.then(|| (self.0.clone(), frame));
        (PreparedSelectorChrome { base, tabs }, action)
    }
}

#[derive(Clone, Copy)]
pub(super) enum CombatSelectorKind {
    Magic,
    Stunt,
    Item,
}

impl CombatSelectorKind {
    #[cfg(feature = "agent")]
    fn tree_owner(self, component: u64) -> radiance::ui::UiTreeId {
        radiance::ui::UiTreeId(1 + (self as u64) * 2 + component)
    }

    fn tab_binding(self, index: usize) -> u64 {
        // Each authored selector has its own fixed category order.
        (u64::from(self as u8) << 32) | index as u64
    }

    fn fallback_list(self, x: f32, h: f32) -> ScreenRect {
        let height = match self {
            Self::Magic | Self::Item => 186.,
            Self::Stunt => 166.,
        };
        ScreenRect {
            x: x + 8.,
            y: h - 20. - height,
            w: 234.,
            h: height,
        }
    }
}

struct PreparedFallbackSelector {
    tree: UiTree,
    frame: UiTreeFrame,
    kind: CombatSelectorKind,
}

impl PreparedFallbackSelector {
    fn prepare(kind: CombatSelectorKind, list: ScreenRect, pointer: UiPointer) -> (Self, bool) {
        let panel = UiRect::new(list.x - 8., list.y - 28., 250., list.h + 34.);
        let mut root = UiNode::new(0, "Combat selector panel", panel, ControlKind::Panel);
        root.custom_paint = true;
        let button = UiRect::new(188., 4., 54., 20.);
        let mut back = UiNode::new(1, "Combat selector return", button, ControlKind::Static);
        back.custom_paint = true;
        root.children.push(back);
        let hovered = ScreenRect {
            x: panel.x + button.x,
            y: panel.y + button.y,
            w: button.width,
            h: button.height,
        }
        .contains(pointer.x, pointer.y);
        let tree = UiTree::from_roots(vec![root]);
        let frame = tree.artwork_frame([0.; 2], 1., hovered.then_some(1), None);
        (Self { tree, frame, kind }, hovered && pointer.clicked)
    }

    fn paint(&self, ui: &ComRc<IUiHost>) {
        self.tree.paint_frame_with(ui, &self.frame, &|_, ctx| {
            if ctx.id == 1 {
                paint_flat_button(ui, ctx.bounds, "返回", true, ctx.hovered, false);
            } else {
                let (title, [r, g, b], [tr, tg, tb]) = match self.kind {
                    CombatSelectorKind::Magic => ("选择仙术", [0.05, 0.08, 0.14], [0.65, 0.88, 1.]),
                    CombatSelectorKind::Stunt => ("选择特技", [0.08, 0.07, 0.12], [1., 0.80, 0.45]),
                    CombatSelectorKind::Item => {
                        ("选择物品", [0.06, 0.09, 0.10], [0.65, 0.95, 0.72])
                    }
                };
                let UiRect {
                    x,
                    y,
                    width,
                    height,
                } = ctx.bounds;
                ui.fill_rect(x, y, x + width, y + height, r, g, b, 0.86);
                ui.text_at_small(x + 8., y + 6., tr, tg, tb, 1., title);
            }
        });
    }
}

enum PreparedSelectorHeader<'a> {
    Native(PreparedSelectorChrome<'a>),
    Fallback(PreparedFallbackSelector),
}

impl PreparedSelectorHeader<'_> {
    fn inspect(&self, inspection: &mut CombatInspection<'_>, kind: CombatSelectorKind) {
        match self {
            Self::Native(chrome) => chrome.inspect(inspection, kind),
            Self::Fallback(panel) => {
                inspection.selector_layer("selector_header", kind, &panel.tree, &panel.frame)
            }
        }
    }

    fn paint(&self, ui: &ComRc<IUiHost>) {
        match self {
            Self::Native(chrome) => chrome.paint(ui),
            Self::Fallback(panel) => panel.paint(ui),
        }
    }
}

fn press_activation(pointer: UiPointer) -> UiPointer {
    UiPointer {
        down: pointer.clicked,
        released: pointer.clicked,
        wheel: 0.,
        ..pointer
    }
}

#[derive(Debug, Default)]
pub struct CombatHudState {
    pub(super) input: CombatHudInput,
    pub(super) assets: CombatHudAssets,
}

#[derive(Debug, Default)]
pub(super) struct CombatHudInput {
    pub submenu: CommandSubmenu,
    pub last_turn_actor: Option<CombatantId>,
    pub submenu_scroll: usize,
    pub submenu_selected: usize,
    pub submenu_nav_delta: i32,
    pub submenu_tab_delta: i32,
    pub submenu_confirm: bool,
    list_cursor: CombatListCursor,
    tabs: CombatTabControls,
    last_list_pointer: Option<(f32, f32)>,
    pub magic_element_filter: Option<usize>,
    pub item_category_filter: Option<i32>,
    pub(super) selector_target: Option<CombatantId>,
    last_target_pointer: Option<(f32, f32)>,
}

#[derive(Debug, Default)]
pub(super) struct CombatHudAssets {
    pub portraits: Option<CombatPortraitAtlas>,
    pub chrome: Option<CombatChromeAtlas>,
    pub defeat_banner: Option<CombatChromeAtlas>,
    pub status_icons: Option<CombatChromeAtlas>,
    pub bust_portraits: Option<CombatChromeAtlas>,
    pub monster_hp_dec: Option<CombatChromeAtlas>,
    pub role_hp_dec: Option<CombatChromeAtlas>,
    pub hp_inc: Option<CombatChromeAtlas>,
    pub mp_inc: Option<CombatChromeAtlas>,
    pub youshang: Option<CombatChromeAtlas>,
    pub combat_over: Option<CombatChromeAtlas>,
    pub layouts: Option<CombatCeguiLayouts>,
}

impl Default for CommandSubmenu {
    fn default() -> Self {
        Self::Root
    }
}

impl CombatHudAssets {
    pub fn init_portraits(&mut self, vfs: &MiniFs, cache: &Rc<RefCell<ImguiTextureCache>>) {
        if self.portraits.is_none() {
            self.portraits = CombatPortraitAtlas::load(vfs, cache);
        }
        if self.chrome.is_none() {
            self.chrome = CombatChromeAtlas::load(vfs, cache);
        }
        if self.defeat_banner.is_none() {
            self.defeat_banner =
                CombatChromeAtlas::load_path(vfs, cache, "/gamedata/ui/imagesets/zi_0.imageset");
        }
        if self.status_icons.is_none() {
            self.status_icons =
                CombatChromeAtlas::load_path(vfs, cache, "/gamedata/ui/imagesets/kuang_0.imageset");
        }
        if self.bust_portraits.is_none() {
            self.bust_portraits =
                CombatChromeAtlas::load_path(vfs, cache, "/gamedata/ui/imagesets/gy_0.imageset");
        }
        if self.monster_hp_dec.is_none() {
            self.monster_hp_dec = CombatChromeAtlas::load_path(
                vfs,
                cache,
                "/gamedata/ui/fonts/MonsterHpDec.imageset",
            );
        }
        if self.role_hp_dec.is_none() {
            self.role_hp_dec = CombatChromeAtlas::load_role_damage_font(vfs, cache);
        }
        if self.hp_inc.is_none() {
            self.hp_inc =
                CombatChromeAtlas::load_path(vfs, cache, "/gamedata/ui/fonts/HpInc.imageset");
        }
        if self.mp_inc.is_none() {
            self.mp_inc =
                CombatChromeAtlas::load_path(vfs, cache, "/gamedata/ui/fonts/MpInc.imageset");
        }
        if self.youshang.is_none() {
            self.youshang = CombatChromeAtlas::load_path(
                vfs,
                cache,
                "/gamedata/ui/imagesets/youshang_0.imageset",
            );
        }
        if self.combat_over.is_none() {
            self.combat_over = CombatChromeAtlas::load_single_image(
                vfs,
                cache,
                "/gamedata/ui/CombatOver.PNG",
                "full",
            );
        }
        if self.layouts.is_none() {
            let loaded = CombatCeguiLayouts::load(vfs, cache.clone());
            if loaded.has_any() {
                log::info!("CombatHudState: loaded native CEGUI Combat*.xml layouts");
                self.layouts = Some(loaded);
            }
        }
    }
}

impl CombatHudInput {
    fn reset_for_actor(&mut self, actor: Option<CombatantId>) {
        if self.last_turn_actor != actor {
            self.last_turn_actor = actor;
            self.submenu = CommandSubmenu::Root;
            self.selector_target = None;
            self.submenu_scroll = 0;
            self.list_cursor = CombatListCursor::default();
            self.magic_element_filter = None;
            self.item_category_filter = None;
        }
    }

    pub(crate) fn set_submenu(&mut self, next: CommandSubmenu) {
        if self.submenu != next {
            self.submenu = next;
            self.selector_target = None;
            self.submenu_scroll = 0;
            self.submenu_selected = 0;
            self.list_cursor = CombatListCursor::default();
            self.submenu_nav_delta = 0;
            self.submenu_tab_delta = 0;
            self.submenu_confirm = false;
        }
    }

    fn request_party_swap(
        &mut self,
        reserve: &[super::state::ReserveMember],
        actor_id: CombatantId,
        out_actor: CombatantId,
    ) -> Option<CombatUiAction> {
        let mut living = reserve.iter().filter(|member| member.hp > 0);
        let first = living.next()?;
        if living.next().is_some() {
            self.set_submenu(CommandSubmenu::Swap {
                out_actor: Some(out_actor),
            });
            None
        } else {
            self.set_submenu(CommandSubmenu::Root);
            Some(CombatUiAction::SubmitCommand(
                actor_id,
                CombatCommand::Swap {
                    reserve_role_slot: first.role_slot,
                    out_actor: Some(out_actor),
                },
            ))
        }
    }
}

pub(super) struct CombatInspection<'a> {
    #[cfg(feature = "agent")]
    collector: Option<crate::openpal4::agent_ui_inspection::InspectionCollector<'a>>,
    #[cfg(not(feature = "agent"))]
    _ui: std::marker::PhantomData<&'a ComRc<IUiHost>>,
}

impl<'a> CombatInspection<'a> {
    pub(super) fn new(_ui: &'a ComRc<IUiHost>, _enabled: bool) -> Self {
        Self {
            #[cfg(feature = "agent")]
            collector: _enabled.then(|| {
                use crate::openpal4::agent_ui_inspection::{COMBAT_TAB, InspectionCollector};
                use crate::openpal4::native_ui::MenuFrameContext;
                let context = MenuFrameContext {
                    ui: _ui,
                    origin: [0.; 2],
                    scale: 1.,
                    pointer: UiPointer::disabled(),
                    clock: 0.,
                };
                InspectionCollector::new(context, COMBAT_TAB, false, false)
            }),
            #[cfg(not(feature = "agent"))]
            _ui: std::marker::PhantomData,
        }
    }

    pub(super) fn layer(&mut self, _name: &'static str, _tree: &UiTree, _frame: &UiTreeFrame) {
        #[cfg(feature = "agent")]
        if let Some(collector) = &mut self.collector {
            collector.add_owned_screen_layer(_name, _tree.inspect_frame(_frame));
        }
    }

    pub(super) fn selector_layer(
        &mut self,
        _name: &'static str,
        _kind: CombatSelectorKind,
        _tree: &UiTree,
        _frame: &UiTreeFrame,
    ) {
        #[cfg(feature = "agent")]
        if let Some(collector) = &mut self.collector {
            collector.add_screen_tree(
                _name,
                radiance::ui::UiTreeInspection::from_frame(_kind.tree_owner(0), _tree, _frame),
                |_| None,
            );
        }
    }

    fn begin_modal(&mut self, _layer: &'static str, _modal: CombatModal) {
        #[cfg(feature = "agent")]
        if let Some(collector) = &mut self.collector {
            collector.begin_modal(_layer, _modal.name());
        }
    }

    #[cfg(feature = "agent")]
    pub(super) fn publish(
        self,
        agent: &mut crate::openpal4::agent_ui_inspection::AgentUiInspection,
    ) {
        if let Some(collector) = self.collector {
            collector.publish(agent);
        }
    }
}

#[derive(Clone, Copy)]
enum CombatModal {
    EntryPrompt,
    Target,
    Magic,
    Stunt,
    Item,
    Reserve,
    Dialogue,
    Settlement,
    GameOver,
}

impl CombatModal {
    fn name(self) -> &'static str {
        match self {
            Self::EntryPrompt => "entry_prompt",
            Self::Target => "target_selection",
            Self::Magic => "magic",
            Self::Stunt => "stunt",
            Self::Item => "item",
            Self::Reserve => "reserve",
            Self::Dialogue => "dialogue",
            Self::Settlement => "settlement",
            Self::GameOver => "game_over",
        }
    }

    fn first_layer(self, layer: &CombatLayer<'_>) -> Option<&'static str> {
        match (self, layer) {
            (Self::Target, CombatLayer::Targets(_)) => Some("target_labels"),
            (Self::Magic | Self::Stunt | Self::Item, CombatLayer::SelectorHeader(..)) => {
                Some("selector_header")
            }
            (Self::Magic | Self::Stunt | Self::Item, CombatLayer::SelectorList(..)) => {
                Some("selector_list")
            }
            (Self::Reserve, CombatLayer::Reserve(_)) => Some("reserve"),
            (Self::Settlement, CombatLayer::Settlement(_)) => Some("settlement_backdrop"),
            (Self::Settlement, CombatLayer::Overlay("defeat", _)) => Some("defeat"),
            (
                Self::EntryPrompt | Self::Dialogue | Self::GameOver,
                CombatLayer::Overlay(name, _),
            ) if *name == self.name() => Some(name),
            _ => None,
        }
    }
}

enum CombatLayer<'a> {
    Overlay(&'static str, PreparedCombatOverlay<'a>),
    Timeline(PreparedAtb<'a>),
    Notice(&'static str, PreparedCombatNotices<'a>),
    Targets(PreparedTargetLabels<'a>),
    EnemyStrip(PreparedEnemyStrip<'a>),
    Popups(PreparedCombatPopups<'a>),
    Party(PreparedPartyCards<'a>),
    NativeConsole(PreparedCombatLayout<'a>),
    FallbackConsole(PreparedFallbackConsole<'a>),
    SelectorHeader(CombatSelectorKind, PreparedSelectorHeader<'a>),
    SelectorList(CombatSelectorKind, PreparedCombatList<'a>),
    SelectorDescription(CombatSelectorKind, PreparedCombatDescription),
    Reserve(PreparedReservePicker<'a>),
    Settlement(PreparedSettlement<'a>),
}

#[derive(Default)]
pub(super) struct PreparedCombatFrame<'a> {
    layers: Vec<CombatLayer<'a>>,
    modal: Option<CombatModal>,
}

impl PreparedCombatFrame<'_> {
    pub(super) fn paint(&self, ui: &ComRc<IUiHost>) {
        for layer in &self.layers {
            match layer {
                CombatLayer::Overlay(_, layer) => layer.paint(ui),
                CombatLayer::Timeline(layer) => layer.paint(ui),
                CombatLayer::Notice(_, layer) => layer.paint(ui),
                CombatLayer::Targets(layer) => layer.paint(ui),
                CombatLayer::EnemyStrip(layer) => layer.paint(ui),
                CombatLayer::Popups(layer) => layer.paint(ui),
                CombatLayer::Party(layer) => layer.paint(ui),
                CombatLayer::NativeConsole(layer) => layer.paint(ui),
                CombatLayer::FallbackConsole(layer) => layer.paint(ui),
                CombatLayer::SelectorHeader(_, layer) => layer.paint(ui),
                CombatLayer::SelectorList(_, layer) => layer.paint(ui),
                CombatLayer::SelectorDescription(_, layer) => layer.paint(ui),
                CombatLayer::Reserve(layer) => layer.paint(ui),
                CombatLayer::Settlement(layer) => layer.paint(ui),
            }
        }
    }

    pub(super) fn inspect(&self, inspection: &mut CombatInspection<'_>) {
        let mut pending_modal = self.modal;
        for layer in &self.layers {
            if let Some(modal) = pending_modal
                && let Some(name) = modal.first_layer(layer)
            {
                inspection.begin_modal(name, modal);
                pending_modal = None;
            }
            let (name, tree, frame) = match layer {
                CombatLayer::Overlay(name, layer) => (*name, &layer.tree, &layer.frame),
                CombatLayer::Timeline(layer) => ("atb", &layer.tree, &layer.frame),
                CombatLayer::Notice(name, layer) => (*name, &layer.tree, &layer.frame),
                CombatLayer::Targets(layer) => {
                    layer.inspect(inspection);
                    continue;
                }
                CombatLayer::EnemyStrip(layer) => ("enemy_strip", &layer.tree, &layer.frame),
                CombatLayer::Popups(layer) => ("popups", &layer.tree, &layer.frame),
                CombatLayer::Party(layer) => ("party", &layer.tree, &layer.frame),
                CombatLayer::NativeConsole(layer) => {
                    layer.inspect(inspection, "commands");
                    continue;
                }
                CombatLayer::FallbackConsole(layer) => ("commands", &layer.tree, &layer.frame),
                CombatLayer::SelectorHeader(kind, layer) => {
                    layer.inspect(inspection, *kind);
                    continue;
                }
                CombatLayer::SelectorList(kind, layer) => {
                    layer.inspect(inspection, *kind);
                    continue;
                }
                CombatLayer::SelectorDescription(kind, layer) => {
                    inspection.selector_layer(
                        "selector_description",
                        *kind,
                        &layer.tree,
                        &layer.frame,
                    );
                    continue;
                }
                CombatLayer::Reserve(layer) => ("reserve", &layer.tree, &layer.frame),
                CombatLayer::Settlement(layer) => {
                    layer.inspect(inspection);
                    continue;
                }
            };
            inspection.layer(name, tree, frame);
        }
        if let Some(modal) = pending_modal {
            inspection.begin_modal(modal.name(), modal);
        }
    }
}

#[derive(Default)]
pub(super) struct CombatFrameCommands {
    pub(super) action: Option<CombatUiAction>,
    pub(super) highlighted_target: Option<CombatantId>,
    pub(super) widget_sounds: Vec<u32>,
}

#[derive(Clone, Copy)]
pub(super) struct CombatFrameInput {
    viewport: [f32; 2],
    pointer: UiPointer,
    cancel: bool,
}

impl CombatFrameInput {
    pub(super) fn sample(ui: &ComRc<IUiHost>) -> Self {
        Self {
            viewport: [
                ui.display_size_x().max(640) as f32,
                ui.display_size_y().max(480) as f32,
            ],
            pointer: UiPointer::sample_host(ui),
            cancel: ui.mouse_clicked(1),
        }
    }

    fn route_combat(
        self,
        submenu: CommandSubmenu,
        dialogue: bool,
        ending: bool,
    ) -> CombatPointerRouting {
        let controls = !dialogue && !ending;
        let passive = UiPointer {
            x: self.pointer.x,
            y: self.pointer.y,
            ..Default::default()
        };
        CombatPointerRouting {
            world: if ending {
                UiPointer::disabled()
            } else if controls
                && matches!(
                    submenu,
                    CommandSubmenu::Root | CommandSubmenu::SelectTarget(_)
                )
            {
                self.pointer
            } else {
                passive
            },
            // Native substitution buttons remain available whenever a role is choosing an action.
            party: if controls { self.pointer } else { passive },
            commands: if controls {
                self.pointer
            } else {
                UiPointer::disabled()
            },
            commands_enabled: controls,
            cancel_commands: controls && self.cancel,
            dialogue: if ending {
                UiPointer::disabled()
            } else {
                self.pointer
            },
            settlement: if ending {
                self.pointer
            } else {
                UiPointer::disabled()
            },
        }
    }
}

struct CombatPointerRouting {
    world: UiPointer,
    party: UiPointer,
    commands: UiPointer,
    commands_enabled: bool,
    cancel_commands: bool,
    dialogue: UiPointer,
    settlement: UiPointer,
}

impl CombatPointerRouting {
    fn take_key<T: Default>(&self, pending: &mut T) -> T {
        let value = std::mem::take(pending);
        if self.commands_enabled {
            value
        } else {
            T::default()
        }
    }
}

pub(super) fn prepare_automatic_entry_prompt(
    input: CombatFrameInput,
    text: &str,
) -> (PreparedCombatFrame<'static>, Option<bool>) {
    let (layer, choice) =
        PreparedCombatOverlay::automatic_entry(input.viewport, input.pointer, text);
    (
        PreparedCombatFrame {
            layers: vec![CombatLayer::Overlay("entry_prompt", layer)],
            modal: Some(CombatModal::EntryPrompt),
        },
        choice,
    )
}

pub(super) fn prepare_automatic_battle_hud<'a>(
    ui: &ComRc<IUiHost>,
    sim: &BattleSimulation,
    hud: &'a CombatHudAssets,
    settlement: Option<&BattleSettlement>,
    phase: super::director::BattleDirectorPhase,
    ending_elapsed: f32,
    input: CombatFrameInput,
) -> (PreparedCombatFrame<'a>, Option<CombatUiAction>) {
    use super::director::BattleDirectorPhase;

    let [w, h] = input.viewport;
    let mut frame = PreparedCombatFrame::default();
    match phase {
        BattleDirectorPhase::Fighting => {
            frame
                .layers
                .push(CombatLayer::Timeline(PreparedAtb::prepare(
                    sim,
                    hud.portraits.as_ref(),
                    hud.chrome.as_ref(),
                    hud.role_hp_dec.as_ref(),
                    hud.layouts.as_ref().and_then(|l| l.main_window.as_ref()),
                    w,
                    h,
                )));
            if let Some((speaker, text)) = &sim.active_dialogue {
                let (layer, dismiss) = PreparedCombatOverlay::dialogue(
                    hud.chrome.as_ref(),
                    speaker,
                    text,
                    [w, h],
                    input.pointer,
                );
                frame.layers.push(CombatLayer::Overlay("dialogue", layer));
                frame.modal = Some(CombatModal::Dialogue);
                if dismiss {
                    return (frame, Some(CombatUiAction::DismissDialogue));
                }
            }
        }
        BattleDirectorPhase::Ending => {
            if let Some(sett) = settlement
                && prepare_settlement_layer(
                    ui,
                    sim,
                    sett,
                    ending_elapsed,
                    hud,
                    input.viewport,
                    input.pointer,
                    &mut frame,
                )
            {
                return (frame, Some(CombatUiAction::DismissEnding));
            }
        }
        BattleDirectorPhase::AwaitingEntryChoice
        | BattleDirectorPhase::GameOverScreen
        | BattleDirectorPhase::Done => {}
    }
    (frame, None)
}

pub(super) fn prepare_game_over(
    input: CombatFrameInput,
    hud: &CombatHudAssets,
    alpha: f32,
) -> PreparedCombatFrame<'_> {
    let layer = PreparedCombatOverlay::game_over(hud.combat_over.as_ref(), input.viewport, alpha);
    PreparedCombatFrame {
        layers: vec![CombatLayer::Overlay("game_over", layer)],
        modal: Some(CombatModal::GameOver),
    }
}

pub(super) fn prepare_combat_frame<'a>(
    ui: &ComRc<IUiHost>,
    sim: &BattleSimulation,
    pres: &CombatPresentation,
    state: &Pal4PersistentState,
    settlement: Option<&BattleSettlement>,
    ending: bool,
    ending_elapsed: f32,
    quick_combat_elapsed: Option<f32>,
    assets: &'a CombatHudAssets,
    hud: &mut CombatHudInput,
    input: CombatFrameInput,
) -> (PreparedCombatFrame<'a>, CombatFrameCommands) {
    let [w, h] = input.viewport;
    let aspect = (w / h).max(0.5);

    let waiting_actor = if pres.is_action_busy() {
        None
    } else {
        match sim.phase {
            BattlePhase::AwaitingPlayerCommand(id) => Some(id),
            _ => None,
        }
    };
    hud.reset_for_actor(waiting_actor);

    let routing = input.route_combat(hud.submenu, sim.active_dialogue.is_some(), ending);
    let pointer = routing.world;
    let UiPointer {
        x: mx,
        y: my,
        clicked,
        ..
    } = pointer;
    let mut screen = PreparedCombatFrame::default();
    let mut widget_sounds = Vec::new();
    let mut action: Option<CombatUiAction> = None;

    // Screen flash & spatial VFX bursts (suppressed once `CombatEndingWindow` takes over
    // so fading hit/ring rectangles never bleed onto the Victory/Defeat settlement panels).
    if !ending {
        if let Some((rgba, rem)) = pres.screen_flash {
            let a = (rgba[3] * (rem / 0.25).clamp(0.0, 1.0)).clamp(0.0, 0.5);
            let frame = PreparedCombatOverlay::curtain(
                "Screen flash",
                [w, h],
                [rgba[0], rgba[1], rgba[2], a],
            );
            screen
                .layers
                .push(CombatLayer::Overlay("screen_flash", frame));
        }
        // The depth-tested 3D EFT renderer is independent of the UI frame.
        if !pres.eft_player.renders_3d_quads()
            && let Some(frame) =
                prepare_vfx_bursts(pres.collect_effect_overlay_sprites(), [w, h], |pos| {
                    pres.project_world_to_norm(pos)
                })
        {
            screen
                .layers
                .push(CombatLayer::Overlay("eft_fallback", frame));
        }
    }

    // Battle entry fade-in curtain.
    if pres.entry_fade > 0.001 {
        let frame = PreparedCombatOverlay::curtain(
            "Entry fade",
            [w, h],
            [0., 0., 0., pres.entry_fade.clamp(0., 1.)],
        );
        screen
            .layers
            .push(CombatLayer::Overlay("entry_fade", frame));
    }

    // 1. Top ATB Timeline Bar & Native Monster Counter (`CombatMainWindow.xml`: `guai`, `X`, `guaishuliang`)
    if !ending {
        screen
            .layers
            .push(CombatLayer::Timeline(PreparedAtb::prepare(
                sim,
                assets.portraits.as_ref(),
                assets.chrome.as_ref(),
                assets.role_hp_dec.as_ref(),
                assets.layouts.as_ref().and_then(|l| l.main_window.as_ref()),
                w,
                h,
            )));

        if let Some(badge) = PreparedCombatNotices::encounter(
            sim.current_wave,
            sim.total_waves,
            sim.config.advantage,
            h,
        ) {
            screen.layers.push(CombatLayer::Notice("encounter", badge));
        }
    }

    // 2. Top-Right Enemy Status Strip + World-Space 3D Floating Enemy Labels & Raycast Picking
    // Matches original PAL4 `cbSelectPickActorIt` (`0x53b990..0x53bc90`):
    // side and `alive_only` depend on the pending ability's `TARGET` and revive type (`== 5`).
    let pick_spec = match hud.submenu {
        CommandSubmenu::SelectTarget(pending) => Some(target_pick_spec(pending, &sim.gameplay)),
        _ => None,
    };
    let selecting_enemy = pick_spec.is_some_and(|s| s.side == CombatSide::Enemy);
    let ally_pick_spec = pick_spec.filter(|s| s.side == CombatSide::Player);
    let pointer_changed =
        routing.commands_enabled && hud.last_target_pointer.replace((mx, my)) != Some((mx, my));
    let mut hovered_target: Option<CombatantId> = None;
    let mut picked_target: Option<CombatantId> = None;

    // 3D arena raycast picking (only when cursor is in the 3D playfield, away from bottom HUD & right strip).
    let in_playfield = !ending && my > 64.0 && my < h - 140.0 && mx >= 0.0 && mx < w - 260.0;
    if in_playfield {
        let candidates = sim.combatants.iter().filter(|c| {
            if let Some(spec) = pick_spec {
                is_valid_pick_target(c, spec)
            } else {
                (waiting_actor.is_none() || c.side == CombatSide::Enemy)
                    && !c.fled
                    && if c.side == CombatSide::Enemy {
                        c.is_targetable()
                    } else {
                        c.alive()
                    }
            }
        });
        if let Some(ray_id) =
            pres.pick_actor_at_screen(mx / w, my / h, aspect, candidates.map(|c| c.id))
        {
            hovered_target = Some(ray_id);
            if clicked && waiting_actor.is_some() && hud.submenu == CommandSubmenu::Root {
                picked_target = Some(ray_id);
            }
        }
    }

    // Active target highlighted by mouse hover, keyboard `Left`/`Right`,
    // or default eligible target during `SelectTarget`.
    let active_pick_target = if ending {
        None
    } else if let Some(spec) = pick_spec {
        resolve_pick_target(
            sim,
            spec,
            hud.selector_target,
            hovered_target.filter(|_| pointer_changed),
        )
    } else {
        hovered_target
    };
    // Native mouse confirmation reads the retained selection (0x53b4d7), not a fresh hit.
    if pick_spec.is_some() && in_playfield && clicked {
        picked_target = active_pick_target;
    }

    // World-space floating `PanelMonsterInfo` labels (`pal4_dump.exe` `0x54c5c0..0x54cc4b`):
    // - Monsters: name + inline status icons (no enemy HP bar or numeric HP), shown only
    //   for the single hovered/selected target (never simultaneously above every enemy).
    // - Allies during `SelectTarget`: `cur_hp/max_hp` in `#FFF8C0` above the hovered/selected role.
    if !ending {
        if pick_spec.is_some() {
            screen.modal = Some(CombatModal::Target);
        }
        let (labels, label_click) = PreparedTargetLabels::prepare(
            sim,
            assets.chrome.as_ref(),
            assets.status_icons.as_ref(),
            [w, h],
            pointer,
            selecting_enemy,
            ally_pick_spec.is_some(),
            waiting_actor.is_some() && hud.submenu == CommandSubmenu::Root,
            active_pick_target,
            |id, height| pres.actor_screen_pos(id, height, aspect),
        );
        screen.layers.push(CombatLayer::Targets(labels));
        if label_click.is_some() {
            picked_target = label_click;
        }
    }

    // Original PAL4 has no top-right enemy card stack (which would overlap the command flower);
    // only show the fallback strip during target selection if no alive enemy projects
    // on screen (never while `CA43.eft` is intentionally facing the active hero).
    if !ending
        && picked_target.is_none()
        && selecting_enemy
        && sim
            .alive_ids(CombatSide::Enemy)
            .iter()
            .all(|id| pres.actor_screen_pos(*id, 0.0, aspect).is_none())
    {
        let (strip, target) = PreparedEnemyStrip::prepare(
            sim,
            assets.portraits.as_ref(),
            assets.status_icons.as_ref(),
            [w, h],
            pointer,
        );
        screen.layers.push(CombatLayer::EnemyStrip(strip));
        picked_target = target;
    }

    if pick_spec.is_some() {
        hud.selector_target = active_pick_target;
    }

    if let Some(target_id) = picked_target {
        if let Some(actor_id) = waiting_actor {
            let pending = match hud.submenu {
                CommandSubmenu::SelectTarget(p) => p,
                _ => PendingTargetAction::Attack,
            };
            action = Some(CombatUiAction::SubmitCommand(
                actor_id,
                build_targeted_command(pending, target_id),
            ));
            hud.set_submenu(CommandSubmenu::Root);
        }
    }

    // 3. Combat notices paint above selectors and below floating combat numbers.
    if !ending
        && let Some(notices) = PreparedCombatNotices::actions(
            pres.action_banner.as_ref().map(|(text, _)| text.as_str()),
            pres.hint_toast.as_ref().map(|(text, _)| text.as_str()),
            pres.joint_attack_hint_timer,
            assets.layouts.as_ref(),
            assets.chrome.as_ref(),
            assets.youshang.as_ref(),
            [w, h],
        )
    {
        screen.layers.push(CombatLayer::Notice("notices", notices));
    }

    // 4. Floating Damage / Heal / Status Popups (native bitmap digit fonts + 3D anchor projection;
    //    hidden once `CombatEndingWindow` takes over so stale `-32` popups don't bleed onto settlement)
    if !ending && !pres.popups.is_empty() {
        let frame = PreparedCombatPopups::prepare(
            &pres.popups,
            CombatPopupAtlases {
                calligraphy: assets.defeat_banner.as_ref(),
                role_damage: assets.role_hp_dec.as_ref(),
                monster_damage: assets.monster_hp_dec.as_ref(),
                heal: assets.hp_inc.as_ref(),
                mp_heal: assets.mp_inc.as_ref(),
            },
            [w, h],
            |id| pres.actor_screen_pos(id, 56., aspect),
        );
        screen.layers.push(CombatLayer::Popups(frame));
    }

    // 5. Bottom Party Status Cards (driven by CombatRoleState.xml when loaded)
    if !ending {
        let (cards, picked_ally, swap_out_from_bar) = PreparedPartyCards::prepare(
            sim,
            assets.portraits.as_ref(),
            assets.bust_portraits.as_ref(),
            assets.defeat_banner.as_ref(),
            assets.status_icons.as_ref(),
            assets.layouts.as_ref().and_then(|l| l.role_state.as_ref()),
            w,
            h,
            routing.party,
            waiting_actor,
            ally_pick_spec,
            pres.elapsed,
        );
        screen.layers.push(CombatLayer::Party(cards));
        if let Some(ally_id) = picked_ally {
            if let (Some(actor_id), CommandSubmenu::SelectTarget(pending)) =
                (waiting_actor, hud.submenu)
            {
                if ally_pick_spec.is_some() {
                    action = Some(CombatUiAction::SubmitCommand(
                        actor_id,
                        build_targeted_command(pending, ally_id),
                    ));
                    hud.set_submenu(CommandSubmenu::Root);
                }
            }
        }
        if let (Some(actor_id), Some(out_id)) = (waiting_actor, swap_out_from_bar) {
            if let Some(swap) = hud.request_party_swap(&sim.reserve, actor_id, out_id) {
                action = Some(swap);
            }
        }
    }

    // 6. Command Panel (driven by CombatActionConsoleWindow.xml + Combat*SelectWindow.xml)
    // Original PAL4 has no on-screen Auto/Quick buttons in `CombatMainWindow.xml`; Auto (`A`),
    // Quick (`Q`), and Repeat (`R`) are keyboard hotkeys handled by `Pal4BattleDirector`.
    if !ending
        && let Some(actor_id) = waiting_actor
        && action.is_none()
    {
        action = prepare_command_panel(
            ui,
            sim,
            state,
            actor_id,
            [w, h],
            &routing,
            assets,
            hud,
            &mut screen,
            &mut widget_sounds,
        );
    }
    // Selector exit clears the marker before the next effect update (`0x53b5a0`).
    let highlighted_target =
        if pick_spec.is_some() && matches!(hud.submenu, CommandSubmenu::SelectTarget(_)) {
            active_pick_target
        } else {
            None
        };

    // 6.4 Native Quick Combat overlay (`quickCombat.xml`: `PanelCombat` `kuang0:xiaoyouxikuang`
    //     + `tianhe1` `StaticSequence` alternating `gy0:tianhea` / `gy0:tianheb`).
    if let Some(elapsed) = quick_combat_elapsed {
        let frame = PreparedCombatOverlay::quick_combat(
            assets.status_icons.as_ref(),
            assets.bust_portraits.as_ref(),
            assets.layouts.as_ref(),
            [w, h],
            elapsed,
        );
        screen
            .layers
            .push(CombatLayer::Overlay("quick_combat", frame));
    }

    // 6.5 Mid-battle scripted dialogue overlay (pauses ATB until confirmed)
    if let Some((ref speaker, ref text)) = sim.active_dialogue {
        let (frame, dismiss) = PreparedCombatOverlay::dialogue(
            assets.chrome.as_ref(),
            speaker,
            text,
            [w, h],
            routing.dialogue,
        );
        screen.layers.push(CombatLayer::Overlay("dialogue", frame));
        screen.modal = Some(CombatModal::Dialogue);
        if dismiss {
            action = Some(CombatUiAction::DismissDialogue);
        }
    }

    // 7. Settlement Overlay when battle ended (driven by CombatEndingWindow.xml when loaded)
    if ending {
        if let Some(sett) = settlement {
            if prepare_settlement_layer(
                ui,
                sim,
                sett,
                ending_elapsed,
                assets,
                [w, h],
                routing.settlement,
                &mut screen,
            ) {
                action = Some(CombatUiAction::DismissEnding);
            }
        }
    }

    (
        screen,
        CombatFrameCommands {
            action,
            highlighted_target,
            widget_sounds,
        },
    )
}

pub(super) fn build_targeted_command(
    pending: PendingTargetAction,
    target_id: CombatantId,
) -> CombatCommand {
    match pending {
        PendingTargetAction::Attack => CombatCommand::Attack { target: target_id },
        PendingTargetAction::Magic(magic_id) => CombatCommand::Magic {
            magic_id,
            target: CombatTarget::Single(target_id),
        },
        PendingTargetAction::Stunt(stunt_id) => CombatCommand::Stunt {
            stunt_id,
            target: CombatTarget::Single(target_id),
        },
        PendingTargetAction::Item(item_id) => CombatCommand::Item {
            item_id,
            target: CombatTarget::Single(target_id),
        },
    }
}

const ATB_MONSTER: u32 = 0;
const ATB_MULTIPLIER: u32 = 1;
const ATB_COUNT: u32 = 2;
const ATB_RAIL: u32 = 3;
const ATB_AUTO: u32 = 4;
const ATB_FIRST_MARKER: u32 = 5;

struct PreparedAtb<'a> {
    tree: UiTree,
    frame: UiTreeFrame,
    native_art: [UiVisual; 3],
    native_scale: f32,
    authored_rail: bool,
    enemy_count: String,
    marker_labels: Vec<(CombatSide, Option<char>)>,
    chrome: Option<&'a CombatChromeAtlas>,
    digits: Option<&'a CombatChromeAtlas>,
    _layout: Option<&'a CombatLayout>,
    _portraits: Option<&'a CombatPortraitAtlas>,
}

impl<'a> PreparedAtb<'a> {
    fn prepare(
        sim: &BattleSimulation,
        portraits: Option<&'a CombatPortraitAtlas>,
        chrome: Option<&'a CombatChromeAtlas>,
        digits: Option<&'a CombatChromeAtlas>,
        layout: Option<&'a CombatLayout>,
        w: f32,
        h: f32,
    ) -> Self {
        let scale = layout.map_or([1.; 2], |layout| layout.scale(w, h));
        let mut native_art = std::array::from_fn(|_| UiVisual::None);
        let mut nodes = Vec::with_capacity(sim.combatants.len() + ATB_FIRST_MARKER as usize);
        let custom = |id, name, rect| {
            let mut node = UiNode::new(id, name, rect, ControlKind::Static);
            node.custom_paint = true;
            node
        };
        for (index, id, name) in [(0, ATB_MONSTER, "guai"), (1, ATB_MULTIPLIER, "X")] {
            if let Some((rect, art)) = layout.and_then(|l| l.widget_normal_art(name, scale)) {
                native_art[index] = art;
                nodes.push(custom(id, name, rect));
            }
        }
        let enemy_count =
            if let Some(rect) = layout.and_then(|l| find_window_rect(l, "guaishuliang", w, h)) {
                nodes.push(custom(
                    ATB_COUNT,
                    "guaishuliang",
                    UiRect::new(rect.x, rect.y, rect.w, rect.h),
                ));
                // Both live actors and waiting reserves contribute to the native count.
                remaining_enemy_count(sim).to_string()
            } else {
                String::new()
            };
        let rail_name = "StaticActionSequence";
        let native_rail = layout.and_then(|l| l.widget_normal_art(rail_name, scale));
        let authored_rail = native_rail.is_some();
        let (rail_rect, bar) = if let Some((rect, art)) = native_rail {
            native_art[2] = art;
            (
                rect,
                UiRect::new(rect.x, rect.y - 4.0, rect.width, rect.height + 8.0),
            )
        } else {
            let width = (w * 0.46).clamp(280.0, 560.0);
            let rect = UiRect::new((w - width) * 0.5, 14.0, width, 30.0);
            (rect, rect)
        };
        let mut rail = custom(ATB_RAIL, rail_name, rail_rect);
        let icon_size = (bar.height * 1.45).clamp(32.0, 44.0);
        let mut marker_labels = Vec::new();
        for (index, c) in sim.combatants.iter().filter(|c| c.alive()).enumerate() {
            let x = c.atb_progress.clamp(0.0, 1.0) * (bar.width - icon_size);
            let y = bar.y - rail_rect.y
                + (bar.height - icon_size) * 0.5
                + match c.side {
                    CombatSide::Player => -4.0,
                    CombatSide::Enemy => 6.0,
                };
            let mut marker = custom(
                ATB_FIRST_MARKER + index as u32,
                "AtbMarker",
                UiRect::new(x, y, icon_size, icon_size),
            );
            marker.set_binding_key(Some(u64::from(c.id)));
            let portrait = portraits.and_then(|atlas| {
                let (u0, v0, u1, v1) = atlas.uv_for(c)?;
                Some(UiSprite {
                    texture_id: atlas.com_id as i32,
                    uv: [u0, v0, u1, v1],
                })
            });
            if let Some(sprite) = portrait {
                marker.visual = UiVisual::Sprite(sprite);
                marker.custom_paint = false;
            }
            marker_labels.push((c.side, c.name.chars().next()));
            rail.children.push(marker);
        }
        if sim.config.auto_fight {
            rail.children.push(custom(
                ATB_AUTO,
                "AtbAuto",
                UiRect::new(
                    bar.width - 48.0,
                    bar.y - rail_rect.y + bar.height + 4.0,
                    48.0,
                    16.0,
                ),
            ));
        }
        nodes.push(rail);
        let tree = UiTree::from_roots(nodes);
        let frame = tree.artwork_frame([0.; 2], 1., None, None);
        Self {
            tree,
            frame,
            native_art,
            native_scale: scale[0].min(scale[1]),
            authored_rail,
            enemy_count,
            marker_labels,
            chrome,
            digits,
            _layout: layout,
            _portraits: portraits,
        }
    }

    fn paint(&self, ui: &ComRc<IUiHost>) {
        self.tree
            .paint_frame_with(ui, &self.frame, &|surface, ctx| {
                let UiRect {
                    x,
                    y,
                    width: w,
                    height: h,
                } = ctx.bounds;
                match ctx.id {
                    ATB_MONSTER | ATB_MULTIPLIER => {
                        draw_visual_scaled(
                            surface,
                            &self.native_art[ctx.id as usize],
                            ctx.bounds,
                            self.native_scale,
                        );
                    }
                    ATB_COUNT => {
                        let h = h.min(28.0);
                        let w = h * (19.0 / 25.0);
                        if !self.digits.is_some_and(|atlas| {
                            atlas.draw_bitmap_digits(
                                ui,
                                &self.enemy_count,
                                ScreenRect { x, y, w, h },
                                w * 0.88,
                                1.0,
                            )
                        }) {
                            ui.text_at_size(
                                x,
                                y + 4.0,
                                18.0,
                                0.98,
                                0.95,
                                0.80,
                                1.0,
                                &self.enemy_count,
                            );
                        }
                    }
                    ATB_RAIL => {
                        if self.authored_rail {
                            draw_visual_scaled(
                                surface,
                                &self.native_art[2],
                                ctx.bounds,
                                self.native_scale,
                            );
                        } else {
                            self.paint_fallback_rail(ui, ctx.bounds);
                        }
                    }
                    ATB_AUTO => ui.text_at_small(x, y, 0.96, 0.86, 0.42, 0.95, "[自动]"),
                    id => {
                        let (side, initial) = self.marker_labels[(id - ATB_FIRST_MARKER) as usize];
                        let (r, g, b) = match side {
                            CombatSide::Player => (0.28, 0.78, 0.96),
                            CombatSide::Enemy => (0.92, 0.32, 0.28),
                        };
                        ui.fill_rect(x, y, x + w, y + h, r, g, b, 0.85);
                        let mut utf8 = [0; 4];
                        let label = initial.map_or("", |ch| ch.encode_utf8(&mut utf8));
                        ui.text_at_small(x + 6.0, y + 8.0, 0.05, 0.06, 0.08, 1.0, label);
                    }
                }
            });
    }

    fn paint_fallback_rail(&self, ui: &ComRc<IUiHost>, rect: UiRect) {
        let UiRect {
            x: bx,
            y: by,
            width: bw,
            height: bh,
        } = rect;
        ui.fill_rect(
            bx - 8.0,
            by - 4.0,
            bx + bw + 8.0,
            by + bh + 20.0,
            0.05,
            0.07,
            0.11,
            0.80,
        );
        let drew_track = self.chrome.is_some_and(|ch| {
            ch.draw(
                ui,
                "jingdutiao",
                bx - 4.0,
                by + 5.0,
                bx + bw + 4.0,
                by + 25.0,
            )
        });
        if !drew_track {
            ui.fill_rect(
                bx - 8.0,
                by - 4.0,
                bx + bw + 8.0,
                by - 2.0,
                0.82,
                0.68,
                0.30,
                0.9,
            );
            ui.fill_rect(bx, by + 12.0, bx + bw, by + 18.0, 0.22, 0.26, 0.34, 0.9);
        }
        ui.fill_rect(
            bx + bw - 3.0,
            by + 4.0,
            bx + bw + 1.0,
            by + bh - 4.0,
            1.0,
            0.82,
            0.25,
            1.0,
        );
    }
}

/// Native `CombatMainWindow` `PanelMonsterInfo` content (`pal4_dump.exe` `0x54c5c0..0x54cc4b`):
/// - Monster (`[actor+0x324] == 2`, `0x54c6b0..0x54c887`): name + `<br/>` + active status icons
///   (original PAL4 intentionally hides monster HP).
/// - Player role (`[actor+0x324] == 1`, `0x54c90a..0x54c9e0`) during `SelectTarget`:
///   `<colour red=255 green=248 blue=192>%d/%d</colour>` (`cur_hp/max_hp`).
#[derive(Debug, Clone, PartialEq, Eq)]
enum PanelMonsterInfoContent {
    Monster {
        title: String,
        status_sprites: Vec<&'static str>,
    },
    AllyHp(String),
}

fn panel_monster_info_content(
    c: &Combatant,
    selecting_ally: bool,
) -> Option<PanelMonsterInfoContent> {
    match c.side {
        CombatSide::Enemy => {
            let status_sprites = c
                .statuses
                .iter()
                .filter_map(status_icon_sprite)
                .take(6)
                .collect();
            Some(PanelMonsterInfoContent::Monster {
                title: c.name.clone(),
                status_sprites,
            })
        }
        CombatSide::Player if selecting_ally => Some(PanelMonsterInfoContent::AllyHp(format!(
            "{}/{}",
            c.hp.max(0),
            c.stats.max_hp.max(1)
        ))),
        CombatSide::Player => None,
    }
}

struct TargetLabel {
    text: String,
    text_x: f32,
    color: [f32; 3],
    icons: Vec<Option<UiSprite>>,
}

struct PreparedTargetLabels<'a> {
    tree: UiTree,
    frame: UiTreeFrame,
    labels: Vec<TargetLabel>,
    _atlases: [Option<&'a CombatChromeAtlas>; 2],
}

impl<'a> PreparedTargetLabels<'a> {
    #[allow(clippy::too_many_arguments)]
    fn prepare(
        sim: &BattleSimulation,
        chrome: Option<&'a CombatChromeAtlas>,
        status_icons: Option<&'a CombatChromeAtlas>,
        [w, h]: [f32; 2],
        pointer: UiPointer,
        target_mode: bool,
        selecting_ally: bool,
        label_pick_enabled: bool,
        active: Option<CombatantId>,
        mut project: impl FnMut(CombatantId, f32) -> Option<(f32, f32)>,
    ) -> (Self, Option<CombatantId>) {
        let mut roots = Vec::new();
        let mut labels = Vec::new();
        let mut hovered_label = None;
        let mut selected_label = None;
        let mut push = |id, rect, content, interactive, hovered| {
            let kind = if interactive {
                ControlKind::Button {
                    hover_sound: None,
                    click_sound: None,
                    selected: false,
                }
            } else {
                ControlKind::Static
            };
            let mut node = UiNode::new(roots.len() as u32, "PanelMonsterInfo", rect, kind);
            node.custom_paint = true;
            node.set_binding_key(Some(u64::from(id)));
            if hovered {
                hovered_label = Some(node.id);
            }
            if active == Some(id) {
                selected_label = Some(node.id);
            }
            if let Some(atlas) = chrome {
                node.visual = atlas.nine_slice_visual("guaiwuxuantingkuang", rect, 11., 9.);
            }
            roots.push(node);
            labels.push(match content {
                PanelMonsterInfoContent::Monster {
                    title,
                    status_sprites,
                } => TargetLabel {
                    text: title,
                    text_x: 10.,
                    color: [0.984, 1., 0.847],
                    icons: status_sprites
                        .into_iter()
                        .map(|name| {
                            status_icons
                                .map(|atlas| atlas.sprite(name))
                                .filter(|sprite| sprite.texture_id != 0)
                        })
                        .collect(),
                },
                PanelMonsterInfoContent::AllyHp(text) => TargetLabel {
                    text,
                    text_x: 12.,
                    color: [1., 248. / 255., 192. / 255.],
                    icons: Vec::new(),
                },
            });
        };
        let mut clicked_id = None;
        for c in sim.combatants.iter().filter(|c| {
            c.side == CombatSide::Enemy
                && if target_mode {
                    c.alive()
                } else {
                    c.is_targetable()
                }
        }) {
            let Some((nx, ny)) = project(c.id, 82.) else {
                continue;
            };
            let (cx, cy) = (nx * w, ny * h);
            if cx < 40. || cx > w - 250. || cy < 52. || cy > h - 145. {
                continue;
            }
            let height = if c.statuses.is_empty() { 28. } else { 44. };
            let rect = UiRect::new(cx - 66., cy - height, 132., height);
            // Inside the selector the label reports the retained target, but does not pick it.
            let hovered = !target_mode && !selecting_ally && inclusive_pointer_over(pointer, rect);
            if label_pick_enabled && hovered && pointer.clicked {
                clicked_id = Some(c.id);
            }
            if (hovered || active == Some(c.id))
                && let Some(content) = panel_monster_info_content(c, false)
            {
                push(c.id, rect, content, label_pick_enabled, hovered);
            }
        }
        if selecting_ally
            && let Some(c) = active.and_then(|id| sim.combatant(id))
            && let Some(content @ PanelMonsterInfoContent::AllyHp(_)) =
                panel_monster_info_content(c, true)
            && let Some((nx, ny)) = project(c.id, 86.)
        {
            let (cx, cy) = (nx * w, ny * h);
            if cx >= 40. && cx <= w - 40. && cy >= 52. && cy <= h - 145. {
                push(
                    c.id,
                    UiRect::new(cx - 48., cy - 28., 96., 28.),
                    content,
                    false,
                    false,
                );
            }
        }
        let tree = UiTree::from_roots(roots);
        let frame = tree
            .artwork_frame([0.; 2], 1., hovered_label, None)
            .with_visual_selection(selected_label);
        (
            Self {
                tree,
                frame,
                labels,
                _atlases: [chrome, status_icons],
            },
            clicked_id,
        )
    }

    fn inspect(&self, inspection: &mut CombatInspection<'_>) {
        inspection.layer("target_labels", &self.tree, &self.frame);
    }

    fn paint(&self, ui: &ComRc<IUiHost>) {
        self.tree
            .paint_frame_with(ui, &self.frame, &|surface, ctx| {
                let UiRect {
                    x,
                    y,
                    width,
                    height,
                } = ctx.bounds;
                let label = &self.labels[ctx.id as usize];
                if self._atlases[0].is_none() {
                    ui.fill_rect(x, y, x + width, y + height, 0.05, 0.06, 0.11, 0.84);
                }
                let [r, g, b] = label.color;
                ui.text_at_small(x + label.text_x, y + 7., r, g, b, 1., &label.text);
                for (i, sprite) in label.icons.iter().enumerate() {
                    let ix = x + 10. + i as f32 * 16.;
                    let iy = y + 25.;
                    if let Some(sprite) = sprite {
                        surface.draw_sprite(*sprite, UiRect::new(ix, iy, 14., 14.));
                    } else {
                        ui.fill_rect(ix, iy, ix + 14., iy + 14., 0.45, 0.25, 0.65, 0.85);
                    }
                }
            });
    }
}

struct EnemyStripCard {
    title: String,
    portrait: Option<UiSprite>,
    icons: [Option<UiSprite>; 4],
    badges: Option<String>,
    hp_label: String,
    hp_fraction: f32,
}

struct PreparedEnemyStrip<'a> {
    tree: UiTree,
    frame: UiTreeFrame,
    cards: Vec<EnemyStripCard>,
    scale: f32,
    _portraits: Option<&'a CombatPortraitAtlas>,
    _status_icons: Option<&'a CombatChromeAtlas>,
}

impl<'a> PreparedEnemyStrip<'a> {
    fn prepare(
        sim: &BattleSimulation,
        portraits: Option<&'a CombatPortraitAtlas>,
        status_icons: Option<&'a CombatChromeAtlas>,
        [w, h]: [f32; 2],
        pointer: UiPointer,
    ) -> (Self, Option<CombatantId>) {
        let scale = (h / 600.).clamp(0.75, 1.5);
        let card_w = (216. * scale).min(w * 0.32);
        let card_h = 40. * scale;
        let mut y = 68. * scale;
        let mut hovered = None;
        let mut picked = None;
        let mut nodes = Vec::new();
        let mut cards = Vec::new();
        for c in sim
            .combatants
            .iter()
            .filter(|c| c.side == CombatSide::Enemy && c.alive())
        {
            let id = nodes.len() as u32;
            let mut node = hit_button(
                id,
                "Off-screen enemy",
                Rect {
                    x: w - card_w - 14.,
                    y,
                    w: card_w,
                    h: card_h,
                },
            );
            node.custom_paint = true;
            node.set_binding_key(Some(u64::from(c.id)));
            if inclusive_pointer_over(pointer, node.rect) {
                hovered = Some(id);
                if pointer.clicked {
                    picked = Some(c.id);
                }
            }
            nodes.push(node);
            let mut icons = [None; 4];
            if let Some(atlas) = status_icons {
                for (icon, status) in icons.iter_mut().zip(&c.statuses) {
                    *icon = status_icon_sprite(status)
                        .map(|name| atlas.sprite(name))
                        .filter(|sprite| sprite.texture_id != 0);
                }
            }
            cards.push(EnemyStripCard {
                title: format!(
                    "{}{} Lv.{}",
                    if c.is_boss { "[BOSS] " } else { "" },
                    c.name,
                    c.stats.level
                ),
                portrait: party_portrait(portraits, c),
                icons,
                badges: (!c.statuses.is_empty() && icons.iter().all(Option::is_none)).then(|| {
                    c.statuses
                        .iter()
                        .take(3)
                        .map(|status| short_status(status.kind))
                        .collect::<Vec<_>>()
                        .join(" ")
                }),
                hp_label: format!("{}/{}", c.hp, c.stats.max_hp),
                hp_fraction: if c.stats.max_hp > 0 {
                    (c.hp as f32 / c.stats.max_hp as f32).clamp(0., 1.)
                } else {
                    0.
                },
            });
            y += card_h + 6.;
        }
        let tree = UiTree::from_roots(nodes);
        let frame = tree.artwork_frame([0.; 2], 1., hovered, None);
        (
            Self {
                tree,
                frame,
                cards,
                scale,
                _portraits: portraits,
                _status_icons: status_icons,
            },
            picked,
        )
    }

    fn paint(&self, ui: &ComRc<IUiHost>) {
        self.tree
            .paint_frame_with(ui, &self.frame, &|surface, ctx| {
                let UiRect {
                    x,
                    y,
                    width: w,
                    height: h,
                } = ctx.bounds;
                let card = &self.cards[ctx.id as usize];
                let (bg, border_alpha) = if ctx.hovered {
                    ([0.32, 0.14, 0.12, 0.92], 1.)
                } else {
                    ([0.08, 0.07, 0.11, 0.84], 0.55)
                };
                paint_notice_panel(ui, ctx.bounds, bg, [1., 0.78, 0.25, border_alpha]);
                let text_x = if let Some(sprite) = card.portrait {
                    let size = 32. * self.scale;
                    surface.draw_sprite(
                        sprite,
                        UiRect::new(x + 4., y + (h - size) * 0.5, size, size),
                    );
                    x + size + 8.
                } else {
                    x + 6.
                };
                ui.text_at_small(text_x, y + 3., 0.98, 0.88, 0.85, 1., &card.title);
                let size = 16. * self.scale;
                for (i, sprite) in card.icons.iter().enumerate() {
                    if let Some(sprite) = sprite {
                        let ix = x + w - 6. - (i as f32 + 1.) * (size + 2.);
                        surface.draw_sprite(*sprite, UiRect::new(ix, y + 2., size, size));
                    }
                }
                if let Some(badges) = &card.badges {
                    ui.text_at_small(x + w - 64., y + 3., 1., 0.86, 0.35, 1., badges);
                }
                let by = y + h * 0.55;
                let bw = (x + w - 6. - text_x).max(60.);
                let bottom = by + 11. * self.scale;
                ui.fill_rect(text_x, by, text_x + bw, bottom, 0.18, 0.12, 0.12, 0.9);
                ui.fill_rect(
                    text_x,
                    by,
                    text_x + bw * card.hp_fraction,
                    bottom,
                    0.86,
                    0.22,
                    0.20,
                    0.95,
                );
                ui.text_at_small(text_x + 4., by - 2., 1., 1., 1., 0.95, &card.hp_label);
            });
    }
}

struct CombatPopupAtlases<'a> {
    calligraphy: Option<&'a CombatChromeAtlas>,
    role_damage: Option<&'a CombatChromeAtlas>,
    monster_damage: Option<&'a CombatChromeAtlas>,
    heal: Option<&'a CombatChromeAtlas>,
    mp_heal: Option<&'a CombatChromeAtlas>,
}

enum CombatPopupArt {
    Calligraphy(UiSprite),
    Digits(Vec<UiSprite>),
    Text { text: String, color: [f32; 3] },
}

struct PreparedCombatPopups<'a> {
    tree: UiTree,
    frame: UiTreeFrame,
    artwork: Vec<(CombatPopupArt, f32)>,
    _atlases: CombatPopupAtlases<'a>,
}

impl<'a> PreparedCombatPopups<'a> {
    fn prepare(
        popups: &[CombatPopup],
        atlases: CombatPopupAtlases<'a>,
        [w, h]: [f32; 2],
        mut project: impl FnMut(CombatantId) -> Option<(f32, f32)>,
    ) -> Self {
        let mut nodes = Vec::new();
        let mut artwork = Vec::new();
        for popup in popups {
            let (color, size) = match popup.kind {
                PopupKind::Damage => ([1., 0.35, 0.25], 22.),
                PopupKind::Crit => ([1., 0.85, 0.15], 28.),
                PopupKind::Heal => ([0.35, 1., 0.45], 22.),
                PopupKind::MpHeal => ([0.35, 0.72, 1.], 22.),
                PopupKind::Miss => ([0.8, 0.82, 0.88], 18.),
                PopupKind::Immune => ([0.72, 0.86, 1.], 20.),
                PopupKind::Counter => ([1., 0.76, 0.28], 20.),
                PopupKind::Status => ([0.55, 0.82, 1.], 17.),
                PopupKind::Banner => ([1., 0.95, 0.75], 22.),
            };
            let fallback = || CombatPopupArt::Text {
                text: popup.text.clone(),
                color,
            };
            let (rect, art) = if is_resource_number(popup.kind) {
                let Some(center) = popup.projected_screen_anchor(w, h) else {
                    continue;
                };
                let cell = centered_number_cell(&popup.text, center, (w, h), popup.number_scale());
                let atlas = match popup.kind {
                    PopupKind::Damage | PopupKind::Crit if popup.is_player_target => {
                        atlases.role_damage
                    }
                    PopupKind::Damage | PopupKind::Crit => atlases.monster_damage,
                    PopupKind::Heal => atlases.heal,
                    PopupKind::MpHeal => atlases.mp_heal,
                    _ => None,
                };
                let digits: Vec<_> = atlas
                    .into_iter()
                    .flat_map(|atlas| atlas.bitmap_digit_sprites(&popup.text))
                    .collect();
                let art = if digits.is_empty() {
                    fallback()
                } else {
                    CombatPopupArt::Digits(digits)
                };
                (party_rect(cell), art)
            } else if let Some(name) = zi0_popup_sprite(popup.kind) {
                let Some(center) = popup.projected_screen_anchor(w, h) else {
                    continue;
                };
                let mut rect = party_rect(calligraphy_rect(center, (w, h)));
                let art = match atlases
                    .calligraphy
                    .and_then(|atlas| atlas.sprite_if_present(name))
                {
                    Some(sprite) => CombatPopupArt::Calligraphy(sprite),
                    None => {
                        rect.height = size;
                        fallback()
                    }
                };
                (rect, art)
            } else {
                let (x, y) = popup
                    .target_id
                    .and_then(&mut project)
                    .map(|(nx, ny)| (nx * w - 28., ny * h - popup.age * 42.))
                    .unwrap_or_else(|| (popup.norm_x * w, popup.norm_y * h - popup.age * 32.));
                let rect = UiRect::new(x.clamp(20., w - 120.), y.clamp(60., h - 160.), size, size);
                (rect, fallback())
            };
            let mut node = UiNode::new(
                nodes.len() as u32,
                "Combat popup",
                rect,
                ControlKind::Static,
            );
            node.custom_paint = true;
            nodes.push(node);
            artwork.push((art, popup_opacity(popup.kind, popup.age, popup.lifetime)));
        }
        let tree = UiTree::from_roots(nodes);
        let frame = tree.artwork_frame([0.; 2], 1., None, None);
        Self {
            tree,
            frame,
            artwork,
            _atlases: atlases,
        }
    }

    fn paint(&self, ui: &ComRc<IUiHost>) {
        self.tree.paint_frame_with(ui, &self.frame, &|_, ctx| {
            let (art, alpha) = &self.artwork[ctx.id as usize];
            let mut rect = ctx.bounds;
            match art {
                CombatPopupArt::Calligraphy(sprite) => {
                    paint_popup_sprite(ui, *sprite, rect, *alpha)
                }
                CombatPopupArt::Digits(digits) => {
                    for &sprite in digits {
                        paint_popup_sprite(ui, sprite, rect, *alpha);
                        rect.x += rect.width;
                    }
                }
                CombatPopupArt::Text {
                    text,
                    color: [r, g, b],
                } => {
                    ui.text_at_size(
                        rect.x + 1.,
                        rect.y + 1.,
                        rect.height,
                        0.,
                        0.,
                        0.,
                        alpha * 0.85,
                        text,
                    );
                    ui.text_at_size(rect.x, rect.y, rect.height, *r, *g, *b, *alpha, text);
                }
            }
        });
    }
}

fn paint_popup_sprite(ui: &ComRc<IUiHost>, sprite: UiSprite, rect: UiRect, opacity: f32) {
    let [u0, v0, u1, v1] = sprite.uv;
    ui.image_rect_tinted(
        sprite.texture_id,
        rect.x,
        rect.y,
        rect.x + rect.width,
        rect.y + rect.height,
        u0,
        v0,
        u1,
        v1,
        1.,
        1.,
        1.,
        opacity,
    );
}

/// Estimates rendered width for centered CJK/ASCII combat banner text so short
/// names (e.g. `"冰咒"`) center accurately inside `Combathint2Window` /
/// `CombathintWindow` (`HorzCentred`) rather than shifting left.
enum CombatNoticeContent {
    Encounter(String),
    Banner {
        text: String,
        text_width: f32,
        framed: bool,
    },
    Toast {
        text: String,
        text_width: f32,
        framed: bool,
    },
    JointAttack,
}

struct PreparedCombatNotices<'a> {
    tree: UiTree,
    frame: UiTreeFrame,
    content: Vec<Option<CombatNoticeContent>>,
    // The snapshots can reuse uploaded artwork without consulting the atlas at paint time.
    _atlases: [Option<&'a CombatChromeAtlas>; 2],
}

impl<'a> PreparedCombatNotices<'a> {
    fn new(
        roots: Vec<UiNode>,
        content: Vec<Option<CombatNoticeContent>>,
        atlases: [Option<&'a CombatChromeAtlas>; 2],
    ) -> Self {
        let tree = UiTree::from_roots(roots);
        let frame = tree.artwork_frame([0.; 2], 1., None, None);
        Self {
            tree,
            frame,
            content,
            _atlases: atlases,
        }
    }

    fn encounter(
        current_wave: usize,
        total_waves: usize,
        advantage: super::state::EncounterAdvantage,
        h: f32,
    ) -> Option<Self> {
        use super::state::EncounterAdvantage::{EnemyAmbush, Normal, PlayerSneak};

        if total_waves <= 1 && advantage == Normal {
            return None;
        }
        let mut text = if total_waves > 1 {
            format!("连战 {current_wave}/{total_waves}")
        } else {
            String::new()
        };
        if advantage != Normal {
            if !text.is_empty() {
                text.push_str("  ");
            }
            text.push_str(match advantage {
                PlayerSneak => "偷袭",
                EnemyAmbush => "被偷袭",
                Normal => "",
            });
        }
        // Below the authored top-left monster counter.
        let rect = UiRect::new(14., (52. * (h / 600.)).max(54.), 164., 28.);
        let mut node = UiNode::new(0, "CombatEncounterBadge", rect, ControlKind::Static);
        node.custom_paint = true;
        Some(Self::new(
            vec![node],
            vec![Some(CombatNoticeContent::Encounter(text))],
            [None; 2],
        ))
    }

    fn actions(
        banner: Option<&str>,
        toast: Option<&str>,
        joint_timer: f32,
        layouts: Option<&CombatCeguiLayouts>,
        chrome: Option<&'a CombatChromeAtlas>,
        joint_atlas: Option<&'a CombatChromeAtlas>,
        [w, h]: [f32; 2],
    ) -> Option<Self> {
        use CombatNoticeContent::{Banner, JointAttack, Toast};

        let mut roots = Vec::new();
        let mut content = Vec::new();
        let mut push = |name, rect, visual, paint: Option<CombatNoticeContent>| {
            let mut node = UiNode::new(roots.len() as u32, name, rect, ControlKind::Static);
            node.visual = visual;
            node.custom_paint = paint.is_some();
            roots.push(node);
            content.push(paint);
        };
        let sprite_art = |atlas: Option<&CombatChromeAtlas>, name: &str| {
            atlas
                .map(|atlas| atlas.sprite(name))
                .filter(|sprite| sprite.texture_id != 0)
                .map_or(UiVisual::None, UiVisual::Sprite)
        };
        let sx = w / 800.0;
        let sy = h / 600.0;
        if let Some(text) = banner {
            let (base_w, base_h) = layouts
                .and_then(|l| l.hint2_window.as_ref())
                .and_then(|l| find_window_rect(l, "StaticPanel", w, h))
                .map_or((132.0 * sx, 44.0 * sy), |r| (r.w, r.h));
            let text_width = estimate_banner_text_width(text, 18.0);
            let width = base_w.max(text_width + 40.0).min(w * 0.45);
            let rect = UiRect::new((w - width) * 0.5, 78.0 * sy, width, base_h.max(38.0));
            let art = sprite_art(chrome, "skillusingblank");
            let framed = !art.is_empty();
            push(
                "CombatActionBanner",
                rect,
                art,
                Some(Banner {
                    text: text.to_owned(),
                    text_width,
                    framed,
                }),
            );
        }
        if let Some(text) = toast {
            let frame = layouts
                .and_then(|l| l.hint_window.as_ref())
                .and_then(|l| find_window_rect(l, "ImgFrame", w, h))
                .unwrap_or(ScreenRect {
                    x: 310.0 * sx,
                    y: 100.0 * sy,
                    w: 180.0 * sx,
                    h: 56.0 * sy,
                });
            let text_width = estimate_banner_text_width(text, 18.0);
            let width = frame.w.max(text_width + 56.0).min(w * 0.55);
            let rect = UiRect::new((w - width) * 0.5, frame.y, width, frame.h.max(46.0));
            let art = chrome.map_or(UiVisual::None, |atlas| {
                atlas.nine_slice_visual("zhandoukuanggold", rect, 45.0, 25.0)
            });
            push(
                "CombatHintToast",
                rect,
                art,
                Some(Toast {
                    text: text.to_owned(),
                    text_width,
                    framed: chrome.is_some(),
                }),
            );
        }
        if joint_timer > 0.0 {
            let sprite = if ((joint_timer * 10.0) as i32) % 2 == 0 {
                "combathit1"
            } else {
                "combathit2"
            };
            let rect = layouts
                .and_then(|l| l.main_window.as_ref())
                .and_then(|l| find_window_rect(l, "ImgJointAttackHint", w, h))
                .map_or(
                    UiRect::new(355.0 * sx, 250.0 * sy, 90.0 * sx, 114.0 * sy),
                    |r| UiRect::new(r.x, r.y, r.w, r.h),
                );
            let art = sprite_art(joint_atlas, sprite);
            let fallback = art.is_empty().then_some(JointAttack);
            push("ImgJointAttackHint", rect, art, fallback);
        }
        (!roots.is_empty()).then(|| Self::new(roots, content, [chrome, joint_atlas]))
    }

    fn paint(&self, ui: &ComRc<IUiHost>) {
        use CombatNoticeContent::{Banner, Encounter, JointAttack, Toast};

        self.tree.paint_frame_with(ui, &self.frame, &|_, ctx| {
            let rect @ UiRect {
                x,
                y,
                width: w,
                height: h,
            } = ctx.bounds;
            match self.content[ctx.id as usize].as_ref() {
                Some(Encounter(text)) => {
                    paint_notice_panel(
                        ui,
                        rect,
                        [0.06, 0.08, 0.14, 0.84],
                        [0.88, 0.68, 0.24, 0.95],
                    );
                    ui.text_at_size(x + 10., y + 6., 15., 1., 0.92, 0.65, 1., text);
                }
                Some(Banner {
                    text,
                    text_width,
                    framed,
                }) => {
                    if !framed {
                        paint_notice_panel(
                            ui,
                            rect,
                            [0.06, 0.08, 0.14, 0.85],
                            [0.85, 0.72, 0.32, 0.95],
                        );
                    }
                    let tx = x + ((w - text_width.min(w - 16.0)) * 0.5).max(8.0);
                    ui.text_at_size(tx, y + (h - 18.0) * 0.5, 18., 0.984, 1., 0.847, 1., text);
                }
                Some(Toast {
                    text,
                    text_width,
                    framed,
                }) => {
                    if !framed {
                        paint_notice_panel(
                            ui,
                            rect,
                            [0.08, 0.07, 0.04, 0.88],
                            [0.95, 0.80, 0.32, 0.95],
                        );
                    }
                    let tx = x + ((w - text_width.min(w - 24.0)) * 0.5).max(12.0);
                    ui.text_at_size(tx, y + (h - 18.0) * 0.5, 18., 0.984, 1., 0.847, 1., text);
                }
                Some(JointAttack) => {
                    ui.text_at_size(x, y + h * 0.35, 28., 1., 0.85, 0.2, 1., "合击!")
                }
                None => {}
            }
        });
    }
}

fn paint_notice_panel(ui: &ComRc<IUiHost>, rect: UiRect, fill: [f32; 4], edge: [f32; 4]) {
    let UiRect {
        x,
        y,
        width: w,
        height: h,
    } = rect;
    let [r, g, b, a] = fill;
    ui.fill_rect(x, y, x + w, y + h, r, g, b, a);
    let [r, g, b, a] = edge;
    ui.fill_rect(x, y, x + w, y + 2.0, r, g, b, a);
}

fn estimate_banner_text_width(text: &str, font_size: f32) -> f32 {
    text.chars()
        .map(|ch| {
            if ch.is_ascii() {
                font_size * 0.55
            } else {
                font_size
            }
        })
        .sum()
}

/// Maps a PAL4 combatant actor model ID (with role-slot fallback) to its
/// `zhandou*` bust portrait sprite name in `zhandoukuang_0.imageset`.
///
/// PAL4 protagonist actor model IDs (`scene.rs`, `pal4_dump.exe` `0x8b05c0..0x8b0620`):
/// - `101` / `102`: Yun Tianhe (default / Qionghua costume)
/// - `103` / `104`: Han Lingsha (default / second costume)
/// - `106` / `107`: Liu Mengli (default / second costume)
/// - `105`: Murong Ziying
fn combat_bust_portrait_name(model: &str, role_slot: Option<usize>) -> Option<&'static str> {
    if model.starts_with("102") {
        Some("zhandoutianhe2")
    } else if model.starts_with("101") {
        Some("zhandoutianhe")
    } else if model.starts_with("104") {
        Some("zhandoulinsha2")
    } else if model.starts_with("103") {
        Some("zhandoulinsha")
    } else if model.starts_with("107") {
        Some("zhandoumengli2")
    } else if model.starts_with("106") {
        Some("zhandoumengli")
    } else if model.starts_with("105") {
        Some("zhandouziying")
    } else {
        match role_slot {
            Some(0) => Some("zhandoutianhe"),
            Some(1) => Some("zhandoulinsha"),
            Some(2) => Some("zhandoumengli"),
            Some(3) => Some("zhandouziying"),
            _ => None,
        }
    }
}

enum PartyCardContent {
    Artwork(UiVisual, f32),
    TintedPortrait(UiSprite, [f32; 4]),
    Fill([f32; 4]),
    Text(String, [f32; 4], Option<f32>),
    Gauge(f32, (f32, f32, f32), String),
}

#[derive(Default)]
struct PartyCardTree {
    roots: Vec<UiNode>,
    content: Vec<Option<PartyCardContent>>,
}

impl PartyCardTree {
    fn node(&mut self, name: &str, rect: UiRect, content: Option<PartyCardContent>) -> UiNode {
        let mut node = UiNode::new(self.content.len() as u32, name, rect, ControlKind::Static);
        node.custom_paint = content.is_some();
        self.content.push(content);
        node
    }

    fn child(
        &mut self,
        card: &mut UiNode,
        name: &str,
        rect: UiRect,
        content: Option<PartyCardContent>,
    ) {
        let local = UiRect::new(
            rect.x - card.rect.x,
            rect.y - card.rect.y,
            rect.width,
            rect.height,
        );
        card.children.push(self.node(name, local, content));
    }

    fn widget(
        &mut self,
        card: &mut UiNode,
        layout: &CombatLayout,
        name: &str,
        scale: [f32; 2],
        state: CeguiButtonState,
        fill: f32,
    ) -> Option<UiRect> {
        let (rect, mut visual) = layout.widget_art(name, scale, state)?;
        let mut bounds = rect;
        if fill > 0.001 {
            if fill < 0.9999
                && let UiVisual::Sprite(sprite) = &mut visual
            {
                bounds.width *= fill;
                sprite.uv[2] = sprite.uv[0] + (sprite.uv[2] - sprite.uv[0]) * fill;
            }
            self.child(
                card,
                name,
                bounds,
                Some(PartyCardContent::Artwork(visual, scale[0].min(scale[1]))),
            );
        }
        Some(rect)
    }
}

struct PreparedPartyCards<'a> {
    tree: UiTree,
    frame: UiTreeFrame,
    content: Vec<Option<PartyCardContent>>,
    // Keep uploaded textures alive for replay.
    _layout: Option<&'a CombatLayout>,
    _portraits: Option<&'a CombatPortraitAtlas>,
    _atlases: [Option<&'a CombatChromeAtlas>; 3],
}

fn party_rect(r: ScreenRect) -> UiRect {
    UiRect::new(r.x, r.y, r.w, r.h)
}

fn inclusive_pointer_over(pointer: UiPointer, rect: UiRect) -> bool {
    ScreenRect {
        x: rect.x,
        y: rect.y,
        w: rect.width,
        h: rect.height,
    }
    .contains(pointer.x, pointer.y)
}

fn party_portrait(atlas: Option<&CombatPortraitAtlas>, actor: &Combatant) -> Option<UiSprite> {
    let atlas = atlas?;
    let (u0, v0, u1, v1) = atlas.uv_for(actor)?;
    Some(UiSprite {
        texture_id: atlas.com_id as i32,
        uv: [u0, v0, u1, v1],
    })
}

impl<'a> PreparedPartyCards<'a> {
    #[allow(clippy::too_many_arguments)]
    fn prepare(
        sim: &BattleSimulation,
        portraits: Option<&'a CombatPortraitAtlas>,
        bust_portraits: Option<&'a CombatChromeAtlas>,
        zi_atlas: Option<&'a CombatChromeAtlas>,
        status_icons: Option<&'a CombatChromeAtlas>,
        layout: Option<&'a CombatLayout>,
        w: f32,
        h: f32,
        pointer: UiPointer,
        active_actor: Option<CombatantId>,
        ally_pick_spec: Option<TargetPickSpec>,
        elapsed: f32,
    ) -> (Self, Option<CombatantId>, Option<CombatantId>) {
        use PartyCardContent::{Artwork, Fill, Gauge, Text, TintedPortrait};

        let players = sim
            .combatants
            .iter()
            .filter(|c| c.side == CombatSide::Player);
        let player_count = players.clone().count();
        let mut layer = PartyCardTree::default();
        let mut picked = None;
        let mut swap_out_actor = None;
        if let Some(role_layout) = layout.filter(|_| player_count != 0) {
            let scale = role_layout.scale(w, h);
            if let Some((rect, art)) = role_layout.widget_normal_art("PanelRoleState", scale) {
                let panel = layer.node(
                    "PanelRoleState",
                    rect,
                    Some(Artwork(art, scale[0].min(scale[1]))),
                );
                layer.roots.push(panel);
            }
            let has_alive_reserve = sim.reserve.iter().any(|r| r.hp > 0);
            let pulse_phase = ((elapsed / 0.5).floor().max(0.0) as u64) % 2 == 1;
            let normal = CeguiButtonState::Normal;
            let authored_rect =
                |name: &str| find_window_rect(role_layout, name, w, h).map(party_rect);
            for (idx, c) in players.take(3).enumerate() {
                let slot = idx + 1;
                let frame_name = format!("ImageFrame{slot}");
                // Exact CombatRoleState.xml names: slot 1 = zhangdoukuang, slot 2 = zhangdoukuang2,
                // slot 3 = touxiangkuang3.
                let kuang_name = match slot {
                    1 => "zhangdoukuang".to_string(),
                    2 => "zhangdoukuang2".to_string(),
                    _ => format!("touxiangkuang{slot}"),
                };
                let role_img_name = format!("ImageRole{slot}");
                let name_kuang = format!("mingzikuang{slot}");
                let hp_bar_name = format!("ImageHp{slot}");
                let rage_bar_name = format!("ImageRage{slot}");
                let mp_bar_name = format!("ImageMp{slot}");
                let hp_txt_name = format!("StaticRoleHp{slot}");
                let rage_txt_name = format!("StaticRoleRage{slot}");
                let mp_txt_name = format!("StaticRoleMp{slot}");
                let sub_btn_name = format!("BtnSubstitution{slot}");

                let hit_rect = authored_rect(&frame_name).or_else(|| authored_rect(&kuang_name));
                let mut card = layer.node(&frame_name, hit_rect.unwrap_or_default(), None);
                card.set_binding_key(Some(u64::from(c.id)));

                // Circular jade portrait ring + HP/Rage/MP bar backdrop.
                layer.widget(&mut card, role_layout, &kuang_name, scale, normal, 1.0);
                // Native 119x138 combat bust portrait from `gy_0.imageset` inside `ImageRole{slot}`,
                // left-aligned at native aspect (`HorzFormatting = LeftAligned` in CombatRoleState.xml).
                // Per `pal4_dump.exe` (`0x8b05c0..0x8b0620`), the `*2` variants are costume-change
                // outfits (`102` Qionghua Tianhe, `104` second Lingsha, `107` second Mengli), not
                // injured portraits.
                if let Some(ir) = authored_rect(&role_img_name) {
                    let bust_name = combat_bust_portrait_name(c.model.as_str(), c.role_slot);
                    // Scale bust width in the same 800x600 -> (w, h) horizontal space as
                    // `zhangdoukuang` (`touxiangkuang`, width 119/198 of `ImageRole{slot}`) so
                    // the portrait centers cleanly inside the cyan ring on 16:9 as well as 4:3.
                    let bw = ir.width * (119.0 / 198.0);
                    // Native 0.5s timer (`pal4_dump.exe` `0x54ed56` + `0x5512c0..0x5515be`)
                    // toggles `[0x8f663c]` for Critical HP pulsing and tints for Dead / Poisons.
                    let bust = bust_name
                        .zip(bust_portraits)
                        .map(|(name, atlas)| atlas.sprite(name))
                        .filter(|sprite| sprite.texture_id != 0);
                    if let Some(sprite) = bust {
                        layer.child(
                            &mut card,
                            &role_img_name,
                            UiRect::new(ir.x, ir.y, bw, ir.height),
                            Some(TintedPortrait(sprite, role_portrait_tint(c, pulse_phase))),
                        );
                    } else if let Some(sprite) = party_portrait(portraits, c) {
                        let sz = bw.min(ir.height) * 0.72;
                        layer.child(
                            &mut card,
                            &role_img_name,
                            UiRect::new(
                                ir.x + (bw - sz) * 0.5,
                                ir.y + (ir.height - sz) * 0.55,
                                sz,
                                sz,
                            ),
                            Some(Artwork(UiVisual::Sprite(sprite), 1.)),
                        );
                    }
                }
                // Vertical jade name plaque (`mingzikuang1..3`) + native 17x57 vertical calligraphy
                // name sprite (`tianhezi`/`lingshazi`/`menlizi`/`murongzi` from `zi_0.imageset`).
                layer.widget(&mut card, role_layout, &name_kuang, scale, normal, 1.0);
                let name_img = format!("ImgName{slot}");
                if let Some(nr) = authored_rect(&name_img) {
                    let zi_name = match c.role_slot {
                        Some(0) => Some("tianhezi"),
                        Some(1) => Some("lingshazi"),
                        Some(2) => Some("menlizi"),
                        Some(3) => Some("murongzi"),
                        _ => None,
                    };
                    if let Some(sprite) = zi_name
                        .zip(zi_atlas)
                        .map(|(name, atlas)| atlas.sprite(name))
                        .filter(|sprite| sprite.texture_id != 0)
                    {
                        layer.child(
                            &mut card,
                            &name_img,
                            nr,
                            Some(Artwork(UiVisual::Sprite(sprite), 1.)),
                        );
                    }
                }
                if hit_rect.is_some()
                    && inclusive_pointer_over(pointer, card.rect)
                    && ally_pick_spec.is_some_and(|spec| is_valid_pick_target(c, spec))
                {
                    let hr = card.rect;
                    layer.child(
                        &mut card,
                        "PartyTargetHighlight",
                        UiRect::new(hr.x, hr.y, hr.width, 3.0),
                        Some(Fill([0.35, 0.95, 0.55, 1.0])),
                    );
                    if pointer.clicked {
                        picked = Some(c.id);
                    }
                }

                // Native reserve substitution button (`BtnSubstitution1..3`).
                // Per `pal4_dump.exe` `0x57b930`, shown on all 3 active slots (alive or dead)
                // whenever a player is selecting an action and an alive reserve member exists.
                if active_actor.is_some() && has_alive_reserve {
                    if let Some(sr) = authored_rect(&sub_btn_name) {
                        let hov = inclusive_pointer_over(pointer, sr);
                        let st = if hov && pointer.clicked {
                            CeguiButtonState::Pressed
                        } else if hov {
                            CeguiButtonState::Hover
                        } else {
                            CeguiButtonState::Normal
                        };
                        let mut button = layer.node(
                            &sub_btn_name,
                            UiRect::new(
                                sr.x - card.rect.x,
                                sr.y - card.rect.y,
                                sr.width,
                                sr.height,
                            ),
                            None,
                        );
                        // This input rectangle is authored separately from the artwork.
                        if let Some((art_rect, art)) =
                            role_layout.widget_art(&sub_btn_name, scale, st)
                        {
                            let relative = UiRect::new(
                                art_rect.x - sr.x,
                                art_rect.y - sr.y,
                                art_rect.width,
                                art_rect.height,
                            );
                            button.children.push(layer.node(
                                "SubstitutionArt",
                                relative,
                                Some(Artwork(art, scale[0].min(scale[1]))),
                            ));
                        }
                        card.children.push(button);
                        if hov && pointer.clicked {
                            swap_out_actor = Some(c.id);
                        }
                    }
                }

                // Live proportional HP / Rage / MP bars using native CEGUI bar artwork.
                let hp_frac = if c.stats.max_hp > 0 {
                    (c.hp as f32 / c.stats.max_hp as f32).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let rage_frac = (c.rage as f32 / 100.0).clamp(0.0, 1.0);
                let mp_frac = if c.stats.max_mp > 0 {
                    (c.mp as f32 / c.stats.max_mp as f32).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let hp_rect =
                    layer.widget(&mut card, role_layout, &hp_bar_name, scale, normal, hp_frac);
                let rage_rect = layer.widget(
                    &mut card,
                    role_layout,
                    &rage_bar_name,
                    scale,
                    normal,
                    rage_frac,
                );
                let mp_rect =
                    layer.widget(&mut card, role_layout, &mp_bar_name, scale, normal, mp_frac);

                // Native 22x22 status icons from `kuang_0.imageset` rendered inside
                // `CombatRoleState.xml`'s `ImgStatus{slot}0..9` scaled rects.
                let mut drew_status_icons = false;
                if let Some(atlas) = status_icons {
                    for (si, st) in c.statuses.iter().take(10).enumerate() {
                        let Some(spr) = status_icon_sprite(st) else {
                            continue;
                        };
                        let img_name = format!("ImgStatus{slot}{si}");
                        let sprite = atlas.sprite(spr);
                        if sprite.texture_id != 0
                            && let Some(ir) = authored_rect(&img_name)
                        {
                            layer.child(
                                &mut card,
                                &img_name,
                                ir,
                                Some(Artwork(UiVisual::Sprite(sprite), 1.)),
                            );
                            drew_status_icons = true;
                        }
                    }
                }

                // Numeric HP / Rage / MP labels aligned cleanly to the right of the 精/气/神 orbs.
                if let Some(r) = authored_rect(&hp_txt_name).or(hp_rect) {
                    layer.child(
                        &mut card,
                        &hp_txt_name,
                        UiRect { x: r.x + 6.0, ..r },
                        Some(Text(
                            format!("{}/{}", c.hp, c.stats.max_hp),
                            [1.0, 0.95, 0.90, 1.0],
                            None,
                        )),
                    );
                }
                if let Some(r) = authored_rect(&rage_txt_name).or(rage_rect) {
                    layer.child(
                        &mut card,
                        &rage_txt_name,
                        UiRect { x: r.x + 6.0, ..r },
                        Some(Text(c.rage.to_string(), [1.0, 0.88, 0.55, 1.0], None)),
                    );
                }
                if let Some(r) = authored_rect(&mp_txt_name).or(mp_rect) {
                    let mut line = format!("{}/{}", c.mp, c.stats.max_mp);
                    if !drew_status_icons && !c.statuses.is_empty() {
                        let badges: String = c
                            .statuses
                            .iter()
                            .take(2)
                            .map(|s| short_status(s.kind))
                            .collect::<Vec<_>>()
                            .join(" ");
                        line.push_str("  ");
                        line.push_str(&badges);
                    }
                    layer.child(
                        &mut card,
                        &mp_txt_name,
                        UiRect { x: r.x + 6.0, ..r },
                        Some(Text(line, [0.78, 0.90, 1.0, 1.0], None)),
                    );
                }
                layer.roots.push(card);
            }
        } else {
            let card_w = 218.0;
            let card_h = 104.0;
            let gap = 10.0;
            let total_w =
                player_count as f32 * card_w + player_count.saturating_sub(1) as f32 * gap;
            let start_x = (w - total_w - 16.0).max(240.0);
            let y0 = h - card_h - 14.0;

            for (idx, c) in players.enumerate() {
                let x0 = start_x + idx as f32 * (card_w + gap);
                let is_active = active_actor == Some(c.id);
                let background = if !c.alive() {
                    [0.10, 0.08, 0.09, 0.72]
                } else if is_active {
                    [0.12, 0.16, 0.24, 0.94]
                } else {
                    [0.06, 0.09, 0.14, 0.86]
                };
                let mut card = layer.node(
                    "PartyCard",
                    UiRect::new(x0, y0, card_w, card_h),
                    Some(Fill(background)),
                );
                card.set_binding_key(Some(u64::from(c.id)));
                let hovered = inclusive_pointer_over(pointer, card.rect);
                let eligible = ally_pick_spec.is_some_and(|spec| is_valid_pick_target(c, spec));
                let (line_h, color) = if is_active {
                    (3.0, [1.0, 0.84, 0.28, 1.0])
                } else if eligible && hovered {
                    (3.0, [0.35, 0.95, 0.55, 1.0])
                } else {
                    (1.5, [0.62, 0.52, 0.28, 0.75])
                };
                layer.child(
                    &mut card,
                    "PartyCardEdge",
                    UiRect::new(x0, y0, card_w, line_h),
                    Some(Fill(color)),
                );

                let portrait = party_portrait(portraits, c);
                if let Some(sprite) = portrait {
                    layer.child(
                        &mut card,
                        "PartyPortrait",
                        UiRect::new(x0 + 6.0, y0 + 28.0, 52.0, 52.0),
                        Some(Artwork(UiVisual::Sprite(sprite), 1.)),
                    );
                    let border = if is_active {
                        [1.0, 0.84, 0.28, 1.0]
                    } else {
                        [0.55, 0.48, 0.30, 0.85]
                    };
                    for y in [27.0, 80.0] {
                        layer.child(
                            &mut card,
                            "PartyPortraitEdge",
                            UiRect::new(x0 + 5.0, y0 + y, 54.0, 1.0),
                            Some(Fill(border)),
                        );
                    }
                }

                let name_line = format!(
                    "{} Lv.{}{}",
                    c.name,
                    c.stats.level,
                    if c.defending { " [防]" } else { "" }
                );
                let name_col = if c.alive() {
                    [0.96, 0.96, 1.0, 1.0]
                } else {
                    [0.6, 0.45, 0.45, 1.0]
                };
                layer.child(
                    &mut card,
                    "PartyName",
                    UiRect::new(x0 + 8.0, y0 + 6.0, card_w - 16.0, 20.0),
                    Some(Text(name_line, name_col, Some(15.0))),
                );

                let bx = if portrait.is_some() {
                    x0 + 64.0
                } else {
                    x0 + 8.0
                };
                let bw = (x0 + card_w - 8.0 - bx).max(80.0);

                // HP bar (精)
                let hp_frac = if c.stats.max_hp > 0 {
                    (c.hp as f32 / c.stats.max_hp as f32).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                layer.child(
                    &mut card,
                    "PartyHp",
                    UiRect::new(bx, y0 + 30.0, bw, 13.0),
                    Some(Gauge(
                        hp_frac,
                        (0.22, 0.78, 0.34),
                        format!("精 {}/{}", c.hp, c.stats.max_hp),
                    )),
                );

                // MP bar (神)
                let mp_frac = if c.stats.max_mp > 0 {
                    (c.mp as f32 / c.stats.max_mp as f32).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                layer.child(
                    &mut card,
                    "PartyMp",
                    UiRect::new(bx, y0 + 46.0, bw, 13.0),
                    Some(Gauge(
                        mp_frac,
                        (0.24, 0.56, 0.92),
                        format!("神 {}/{}", c.mp, c.stats.max_mp),
                    )),
                );

                // Rage bar (气)
                let rage_frac = (c.rage as f32 / 100.0).clamp(0.0, 1.0);
                layer.child(
                    &mut card,
                    "PartyRage",
                    UiRect::new(bx, y0 + 64.0, bw, 12.0),
                    Some(Gauge(
                        rage_frac,
                        (0.95, 0.62, 0.16),
                        format!("气 {}/100", c.rage),
                    )),
                );

                // Status badges
                if !c.statuses.is_empty() {
                    let badges: String = c
                        .statuses
                        .iter()
                        .take(3)
                        .map(|s| short_status(s.kind))
                        .collect::<Vec<_>>()
                        .join(" ");
                    layer.child(
                        &mut card,
                        "PartyStatusBadges",
                        UiRect::new(bx, y0 + 82.0, bw, 16.0),
                        Some(Text(badges, [0.95, 0.85, 0.45, 1.0], None)),
                    );
                }

                if eligible && hovered && pointer.clicked {
                    picked = Some(c.id);
                }
                layer.roots.push(card);
            }
        }

        let tree = UiTree::from_roots(layer.roots);
        let frame = tree.artwork_frame([0.; 2], 1., None, None);
        (
            Self {
                tree,
                frame,
                content: layer.content,
                _layout: layout,
                _portraits: portraits,
                _atlases: [bust_portraits, zi_atlas, status_icons],
            },
            picked,
            swap_out_actor,
        )
    }

    fn paint(&self, ui: &ComRc<IUiHost>) {
        self.tree
            .paint_frame_with(ui, &self.frame, &|surface, ctx| {
                let UiRect {
                    x,
                    y,
                    width: w,
                    height: h,
                } = ctx.bounds;
                match &self.content[ctx.id as usize] {
                    Some(PartyCardContent::Artwork(visual, scale)) => {
                        draw_visual_scaled(surface, visual, ctx.bounds, *scale)
                    }
                    Some(PartyCardContent::TintedPortrait(sprite, [r, g, b, a])) => {
                        let [u0, v0, u1, v1] = sprite.uv;
                        ui.image_rect_tinted(
                            sprite.texture_id,
                            x,
                            y,
                            x + w,
                            y + h,
                            u0,
                            v0,
                            u1,
                            v1,
                            *r,
                            *g,
                            *b,
                            *a,
                        );
                    }
                    Some(PartyCardContent::Fill([r, g, b, a])) => {
                        ui.fill_rect(x, y, x + w, y + h, *r, *g, *b, *a)
                    }
                    Some(PartyCardContent::Text(text, [r, g, b, a], size)) => {
                        if let Some(size) = size {
                            ui.text_at_size(x, y, *size, *r, *g, *b, *a, text);
                        } else {
                            ui.text_at_small(x, y, *r, *g, *b, *a, text);
                        }
                    }
                    Some(PartyCardContent::Gauge(fill, color, label)) => {
                        draw_stat_bar(ui, x, y, w, h, *fill, *color, label)
                    }
                    None => {}
                }
            });
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RootCommand {
    Attack,
    Magic,
    Stunt,
    Item,
    Defend,
    Flee,
    Swap,
    Auto,
    Quick,
}

impl RootCommand {
    fn apply(self, hud: &mut CombatHudInput, actor: CombatantId) -> Option<CombatUiAction> {
        match self {
            Self::Attack => {
                hud.set_submenu(CommandSubmenu::SelectTarget(PendingTargetAction::Attack))
            }
            Self::Magic => hud.submenu = CommandSubmenu::Magic,
            Self::Stunt => hud.submenu = CommandSubmenu::Stunt,
            Self::Item => hud.submenu = CommandSubmenu::Item,
            Self::Swap => hud.submenu = CommandSubmenu::Swap { out_actor: None },
            Self::Defend => {
                return Some(CombatUiAction::SubmitCommand(actor, CombatCommand::Defend));
            }
            Self::Flee => return Some(CombatUiAction::SubmitCommand(actor, CombatCommand::Flee)),
            Self::Auto => return Some(CombatUiAction::ToggleAuto),
            Self::Quick => return Some(CombatUiAction::RunQuickCombat),
        }
        None
    }

    fn submits(self) -> bool {
        matches!(self, Self::Defend | Self::Flee | Self::Auto | Self::Quick)
    }
}

const FALLBACK_COMMANDS: [(RootCommand, &str); 9] = [
    (RootCommand::Attack, "攻击 [Space]"),
    (RootCommand::Magic, "仙术"),
    (RootCommand::Stunt, "特技"),
    (RootCommand::Item, "物品"),
    (RootCommand::Defend, "防御 [D]"),
    (RootCommand::Flee, "逃跑 [F]"),
    (RootCommand::Swap, "换人"),
    (RootCommand::Auto, "自动 [A]"),
    (RootCommand::Quick, "速战 [Q]"),
];

struct PreparedFallbackConsole<'a> {
    tree: UiTree,
    frame: UiTreeFrame,
    title: String,
    auto_fight: bool,
    chrome: Option<UiSprite>,
    _atlas: Option<&'a CombatChromeAtlas>,
}

impl<'a> PreparedFallbackConsole<'a> {
    fn prepare(
        sim: &BattleSimulation,
        actor: &Combatant,
        chrome: Option<&'a CombatChromeAtlas>,
        h: f32,
        pointer: UiPointer,
    ) -> (Self, Option<RootCommand>) {
        let panel = UiRect::new(16., h - 184. - 14., 212., 184.);
        let mut root = UiNode::new(0, "CombatCommandConsole", panel, ControlKind::Panel);
        root.custom_paint = true;
        let mut selected = None;
        let mut hovered = None;
        for (i, (command, label)) in FALLBACK_COMMANDS.into_iter().enumerate() {
            let enabled = match command {
                RootCommand::Magic => !actor.magics.is_empty() && actor.can_use_magic(),
                RootCommand::Stunt => !actor.stunts.is_empty() && actor.can_use_stunt(),
                RootCommand::Item => actor.can_use_item(),
                RootCommand::Flee => sim.config.allow_flee,
                RootCommand::Swap => sim.reserve.iter().any(|r| r.hp > 0),
                RootCommand::Quick => sim.can_quick_combat(),
                RootCommand::Attack | RootCommand::Defend | RootCommand::Auto => true,
            };
            let bounds = UiRect::new(
                8. + (i % 2) as f32 * 102.,
                24. + (i / 2) as f32 * 32.,
                if command == RootCommand::Quick {
                    196.
                } else {
                    94.
                },
                26.,
            );
            let id = (i + 1) as u32;
            let mut node = UiNode::new(id, label, bounds, ControlKind::Static);
            node.enabled = enabled;
            node.custom_paint = true;
            root.children.push(node);
            let hit = ScreenRect {
                x: panel.x + bounds.x,
                y: panel.y + bounds.y,
                w: bounds.width,
                h: bounds.height,
            };
            if enabled && hit.contains(pointer.x, pointer.y) {
                hovered = Some(id);
                if pointer.clicked {
                    selected = Some(command);
                    // Immediate commands end the outgoing fallback panel at the pressed button.
                    if command.submits() {
                        break;
                    }
                }
            }
        }
        let tree = UiTree::from_roots(vec![root]);
        let frame = tree.artwork_frame([0.; 2], 1., hovered, None);
        let art = chrome
            .map(|atlas| atlas.sprite("zhangdoukuan"))
            .filter(|sprite| sprite.texture_id != 0);
        (
            Self {
                tree,
                frame,
                title: format!("{} 的行动", actor.name),
                auto_fight: sim.config.auto_fight,
                chrome: art,
                _atlas: chrome,
            },
            selected,
        )
    }

    fn paint(&self, ui: &ComRc<IUiHost>) {
        self.tree
            .paint_frame_with(ui, &self.frame, &|surface, ctx| {
                let UiRect {
                    x,
                    y,
                    width: w,
                    height: h,
                } = ctx.bounds;
                if ctx.id == 0 {
                    if let Some(sprite) = self.chrome {
                        surface.draw_sprite(sprite, UiRect::new(x - 8., y - 8., w + 16., h + 16.));
                    }
                    ui.fill_rect(
                        x + 4.,
                        y + 4.,
                        x + w - 4.,
                        y + h - 4.,
                        0.05,
                        0.08,
                        0.14,
                        if self.chrome.is_some() { 0.76 } else { 0.90 },
                    );
                    if self.chrome.is_none() {
                        ui.fill_rect(x, y, x + w, y + 2., 0.95, 0.78, 0.28, 1.);
                    }
                    ui.text_at_small(x + 8., y + 5., 1., 0.92, 0.65, 1., &self.title);
                } else {
                    let (command, label) = FALLBACK_COMMANDS[ctx.id as usize - 1];
                    paint_flat_button(
                        ui,
                        ctx.bounds,
                        label,
                        ctx.enabled,
                        ctx.hovered,
                        command == RootCommand::Auto && self.auto_fight,
                    );
                }
            });
    }
}

fn prepare_native_console<'a>(
    ui: &ComRc<IUiHost>,
    layout: &'a CombatLayout,
    sim: &BattleSimulation,
    actor: &Combatant,
    [w, h]: [f32; 2],
    pointer: UiPointer,
) -> (PreparedCombatLayout<'a>, Vec<UiEvent>, Option<RootCommand>) {
    let has_combat_magic = actor.magics.iter().any(|id| {
        sim.gameplay
            .magics
            .get(id)
            .is_some_and(|m| is_combat_selectable_ai_cmd_type(m.ai_cmd_type))
    });
    let has_combat_stunt = actor.stunts.iter().any(|id| {
        sim.gameplay
            .stunts
            .get(id)
            .is_some_and(|s| is_combat_selectable_ai_cmd_type(s.ai_cmd_type))
    });
    let buttons = [
        ("BtnAttack", RootCommand::Attack, true),
        (
            "BtnMagic",
            RootCommand::Magic,
            has_combat_magic && actor.can_use_magic(),
        ),
        (
            "BtnStunt",
            RootCommand::Stunt,
            has_combat_stunt && actor.can_use_stunt(),
        ),
        ("BtnArticle", RootCommand::Item, actor.can_use_item()),
        ("BtnDefend", RootCommand::Defend, true),
        ("BtnFlee", RootCommand::Flee, sim.config.allow_flee),
    ];
    let (frame, events) = layout.prepare_interactive(ui, w, h, press_activation(pointer), |tree| {
        for node in tree.roots_mut() {
            if node.name.eq_ignore_ascii_case("StaticControlPanel") {
                node.visible = true;
            } else if let Some(&(_, _, enabled)) = buttons
                .iter()
                .find(|&(name, _, _)| node.name.eq_ignore_ascii_case(name))
            {
                node.visible = true;
                node.enabled = enabled;
            } else {
                node.visible = false;
            }
        }
    });
    let command = events.iter().find_map(|event| {
        let UiEvent::Clicked { name, .. } = event else {
            return None;
        };
        buttons
            .iter()
            .find(|&(button, _, _)| name.eq_ignore_ascii_case(button))
            .map(|&(_, command, _)| command)
    });
    (frame, events, command)
}

#[derive(Debug, PartialEq, Eq)]
enum ReservePickerAction {
    Close,
    Select(usize),
}

struct PreparedReservePicker<'a> {
    tree: UiTree,
    frame: UiTreeFrame,
    labels: Vec<String>,
    _chrome: Option<&'a CombatChromeAtlas>,
}

impl<'a> PreparedReservePicker<'a> {
    fn prepare(
        reserve: &[super::state::ReserveMember],
        chrome: Option<&'a CombatChromeAtlas>,
        x: f32,
        h: f32,
        pointer: UiPointer,
    ) -> (Self, Option<ReservePickerAction>) {
        let panel = UiRect::new(x, h - 184., 250., 170.);
        let mut root = UiNode::new(0, "Combat reserve picker", panel, ControlKind::Panel);
        root.custom_paint = true;
        if let Some(atlas) = chrome {
            root.visual = atlas.nine_slice_visual("zhandoukuang", panel, 45., 17.);
        }
        let mut action = None;
        let mut hovered = None;
        let mut push = |mut node: UiNode| {
            let screen = node.rect.scaled_xy([panel.x, panel.y], [1.; 2]);
            let over = node.enabled && inclusive_pointer_over(pointer, screen);
            if over {
                hovered = Some(node.id);
            }
            node.custom_paint = true;
            root.children.push(node);
            over && pointer.clicked
        };
        let button = |id, name, rect| {
            UiNode::new(
                id,
                name,
                rect,
                ControlKind::Button {
                    hover_sound: None,
                    click_sound: None,
                    selected: false,
                },
            )
        };
        if push(button(1, "Reserve return", UiRect::new(188., 4., 54., 20.))) {
            action = Some(ReservePickerAction::Close);
        }
        let mut labels = Vec::new();
        for (i, member) in reserve.iter().enumerate() {
            labels.push(format!(
                "{}  精:{}/{}",
                member.name, member.hp, member.stats.max_hp
            ));
            let rect = UiRect::new(8., 30. + i as f32 * 30., 234., 26.);
            let mut row = button(i as u32 + 2, "Reserve role", rect);
            row.enabled = member.hp > 0;
            row.set_binding_key(Some(u64::from(member.id)));
            if push(row) {
                action = Some(ReservePickerAction::Select(member.role_slot));
                break;
            }
        }
        if reserve.is_empty() {
            let mut empty = UiNode::new(
                2,
                "Empty reserve list",
                UiRect::new(12., 30., 0., 0.),
                ControlKind::Static,
            );
            empty.enabled = false;
            push(empty);
        }
        let tree = UiTree::from_roots(vec![root]);
        let frame = tree.artwork_frame([0.; 2], 1., hovered, None);
        (
            Self {
                tree,
                frame,
                labels,
                _chrome: chrome,
            },
            action,
        )
    }

    fn paint(&self, ui: &ComRc<IUiHost>) {
        self.tree
            .paint_frame_with(ui, &self.frame, &|_, ctx| match ctx.id {
                0 => {
                    let UiRect {
                        x,
                        y,
                        width,
                        height,
                    } = ctx.bounds;
                    if self._chrome.is_none() {
                        ui.fill_rect(x, y, x + width, y + height, 0.05, 0.08, 0.14, 0.94);
                    }
                    ui.text_at_small(x + 14., y + 10., 0.72, 0.92, 1., 1., "选择替补角色");
                }
                1 => paint_flat_button(ui, ctx.bounds, "返回", true, ctx.hovered, false),
                2 if self.labels.is_empty() => ui.text_at_small(
                    ctx.bounds.x,
                    ctx.bounds.y,
                    0.65,
                    0.68,
                    0.74,
                    1.,
                    "(无替补成员)",
                ),
                id => paint_flat_button(
                    ui,
                    ctx.bounds,
                    &self.labels[id as usize - 2],
                    ctx.enabled,
                    ctx.hovered,
                    false,
                ),
            });
    }
}

#[allow(clippy::too_many_arguments)]
fn prepare_command_panel<'a>(
    ui: &ComRc<IUiHost>,
    sim: &BattleSimulation,
    state: &Pal4PersistentState,
    actor_id: CombatantId,
    [w, h]: [f32; 2],
    routing: &CombatPointerRouting,
    assets: &'a CombatHudAssets,
    hud: &mut CombatHudInput,
    screen: &mut PreparedCombatFrame<'a>,
    widget_sounds: &mut Vec<u32>,
) -> Option<CombatUiAction> {
    let actor = sim.combatant(actor_id)?;
    let x0 = 16.0;
    let pointer = routing.commands;
    let position = (pointer.x, pointer.y);
    let pointer_moved = hud.last_list_pointer.replace(position) != Some(position);

    // Right-click cancels any open combat submenu back to the root action console.
    if hud.submenu != CommandSubmenu::Root && routing.cancel_commands {
        hud.set_submenu(CommandSubmenu::Root);
        return None;
    }

    match hud.submenu {
        CommandSubmenu::Root => {
            if let Some(console_layout) = assets
                .layouts
                .as_ref()
                .and_then(|l| l.action_console.as_ref())
            {
                let (frame, events, command) =
                    prepare_native_console(ui, console_layout, sim, actor, [w, h], pointer);
                for event in events {
                    if let UiEvent::SoundRequested { sound_id } = event {
                        widget_sounds.push(sound_id);
                    }
                }
                screen.layers.push(CombatLayer::NativeConsole(frame));
                return command.and_then(|command| command.apply(hud, actor_id));
            }

            let (frame, command) =
                PreparedFallbackConsole::prepare(sim, actor, assets.chrome.as_ref(), h, pointer);
            screen.layers.push(CombatLayer::FallbackConsole(frame));
            command.and_then(|command| command.apply(hud, actor_id))
        }
        CommandSubmenu::Magic => {
            screen.modal = Some(CombatModal::Magic);
            let has_magic_in_elem = |elem: usize| -> bool {
                actor.magics.iter().any(|&mid| {
                    sim.gameplay.magics.get(&mid).is_some_and(|m| {
                        is_combat_selectable_ai_cmd_type(m.ai_cmd_type) && m.element == elem
                    })
                })
            };
            let mut active_elem =
                resolve_combat_magic_tab(hud.magic_element_filter, has_magic_in_elem);
            let tab_delta = routing.take_key(&mut hud.submenu_tab_delta);
            if tab_delta != 0 {
                let next = cycle_combat_magic_tab(active_elem, tab_delta, has_magic_in_elem);
                if next != active_elem {
                    active_elem = next;
                    hud.submenu_scroll = 0;
                    hud.submenu_selected = 0;
                    hud.list_cursor = CombatListCursor::default();
                }
            }
            hud.magic_element_filter = Some(active_elem);
            let magic_layout = assets
                .layouts
                .as_ref()
                .and_then(|l| l.magic_select.as_ref());
            let kind = CombatSelectorKind::Magic;
            let fallback = kind.fallback_list(x0, h);
            let (header, list_rect, desc_rect) = if let Some(ml) = magic_layout {
                // Native 5-element filter tabs (`BtnWater`..`BtnEarth`); empty tabs are disabled
                // (`CombatMagicSelectWindow::setTab` at `0x552520`).
                let elem_btns = [
                    ("BtnWater", 0usize),
                    ("BtnFire", 1),
                    ("BtnThunder", 2),
                    ("BtnAir", 3),
                    ("BtnEarth", 4),
                ]
                .map(|(name, elem)| (name, elem, has_magic_in_elem(elem)));
                let (chrome, action) =
                    hud.tabs
                        .prepare(ui, ml, kind, [w, h], pointer, &elem_btns, Some(active_elem));
                match action {
                    Some(CombatTabAction::Close) => {
                        screen.layers.push(CombatLayer::SelectorHeader(
                            kind,
                            PreparedSelectorHeader::Native(chrome),
                        ));
                        hud.set_submenu(CommandSubmenu::Root);
                        return None;
                    }
                    Some(CombatTabAction::Select(elem_idx)) => {
                        hud.magic_element_filter = Some(elem_idx);
                        hud.submenu_scroll = 0;
                        hud.list_cursor = CombatListCursor::default();
                    }
                    None => {}
                }
                let r = find_window_rect(ml, "List", w, h)
                    .or_else(|| find_window_rect(ml, "WinSelect1", w, h))
                    .unwrap_or(fallback);
                let dr = find_window_rect(ml, "EditDescription", w, h);
                (PreparedSelectorHeader::Native(chrome), r, dr)
            } else {
                let (panel, close) = PreparedFallbackSelector::prepare(kind, fallback, pointer);
                if close {
                    screen.layers.push(CombatLayer::SelectorHeader(
                        kind,
                        PreparedSelectorHeader::Fallback(panel),
                    ));
                    hud.set_submenu(CommandSubmenu::Root);
                    return None;
                }
                (PreparedSelectorHeader::Fallback(panel), fallback, None)
            };
            let active_elem = hud.magic_element_filter.unwrap_or(active_elem);
            let sealed = actor.has_status(StatusKind::Seal);
            let entries: Vec<(i32, String, String, bool, i32, String)> = actor
                .magics
                .iter()
                .filter_map(|&mid| {
                    let m = sim.gameplay.magics.get(&mid)?;
                    if !is_combat_selectable_ai_cmd_type(m.ai_cmd_type) {
                        return None;
                    }
                    if m.element != active_elem {
                        return None;
                    }
                    let forbidden = sim.is_skill_forbidden(actor_id, mid);
                    let can_cast = !sealed && !forbidden && actor.mp >= m.consumed_mp;
                    let right_col = if forbidden {
                        "封印".to_string()
                    } else {
                        format!("神:{}", m.consumed_mp)
                    };
                    Some((
                        mid,
                        m.name.clone(),
                        right_col,
                        can_cast,
                        m.target,
                        m.description.clone(),
                    ))
                })
                .collect();
            let row_labels: Vec<_> = entries
                .iter()
                .map(|(id, name, right, ok, _, _)| (*id, name.as_str(), right.as_str(), *ok))
                .collect();
            let nav_delta = routing.take_key(&mut hud.submenu_nav_delta);
            let kb_confirm = routing.take_key(&mut hud.submenu_confirm);
            let (list_frame, picked_idx, hovered_idx) = prepare_scrollable_list(
                ui,
                list_rect.x,
                list_rect.y,
                list_rect.w,
                list_rect.h.max(56.0),
                &row_labels,
                actor_id,
                &mut hud.submenu_scroll,
                &mut hud.submenu_selected,
                nav_delta,
                kb_confirm,
                pointer,
                magic_layout.and_then(|layout| layout.list_chrome.as_ref()),
                &mut hud.list_cursor,
                pointer_moved,
                "没有符合条件的仙术",
            );
            let desc_idx = hovered_idx.or_else(|| {
                (!entries.is_empty()).then(|| hud.submenu_selected.min(entries.len() - 1))
            });
            screen.push_selector(
                kind,
                header,
                list_frame,
                desc_rect
                    .zip(desc_idx)
                    .map(|(r, i)| (r, entries[i].5.as_str())),
            );
            if let Some(pi) = picked_idx {
                let (mid, _, _, _, target_code, _) = &entries[pi];
                if let Some(auto_target) = auto_target_for_code(*target_code) {
                    hud.set_submenu(CommandSubmenu::Root);
                    return Some(CombatUiAction::SubmitCommand(
                        actor_id,
                        CombatCommand::Magic {
                            magic_id: *mid,
                            target: auto_target,
                        },
                    ));
                } else {
                    hud.set_submenu(CommandSubmenu::SelectTarget(PendingTargetAction::Magic(
                        *mid,
                    )));
                }
            }
            None
        }
        CommandSubmenu::Stunt => {
            screen.modal = Some(CombatModal::Stunt);
            let stunt_layout = assets
                .layouts
                .as_ref()
                .and_then(|l| l.stunt_select.as_ref());
            let kind = CombatSelectorKind::Stunt;
            let fallback = kind.fallback_list(x0, h);
            let (header, list_rect, desc_rect) = if let Some(sl) = stunt_layout {
                let (chrome, action) =
                    hud.tabs
                        .prepare::<()>(ui, sl, kind, [w, h], pointer, &[], None);
                if matches!(action, Some(CombatTabAction::Close)) {
                    screen.layers.push(CombatLayer::SelectorHeader(
                        kind,
                        PreparedSelectorHeader::Native(chrome),
                    ));
                    hud.set_submenu(CommandSubmenu::Root);
                    return None;
                }
                let r = find_window_rect(sl, "List", w, h)
                    .or_else(|| find_window_rect(sl, "WinSelect", w, h))
                    .unwrap_or(fallback);
                let dr = find_window_rect(sl, "EditDescription", w, h);
                (PreparedSelectorHeader::Native(chrome), r, dr)
            } else {
                let (panel, close) = PreparedFallbackSelector::prepare(kind, fallback, pointer);
                if close {
                    screen.layers.push(CombatLayer::SelectorHeader(
                        kind,
                        PreparedSelectorHeader::Fallback(panel),
                    ));
                    hud.set_submenu(CommandSubmenu::Root);
                    return None;
                }
                (PreparedSelectorHeader::Fallback(panel), fallback, None)
            };
            let forbidden_status = actor.has_status(StatusKind::Forbidden);
            let live_money = state.money() + sim.stolen_money - sim.consumed_money;
            let entries: Vec<(i32, String, String, bool, i32, String)> = actor
                .stunts
                .iter()
                .filter_map(|&sid| {
                    let s = sim.gameplay.stunts.get(&sid)?;
                    if !is_combat_selectable_ai_cmd_type(s.ai_cmd_type) {
                        return None;
                    }
                    let forbidden = sim.is_skill_forbidden(actor_id, sid);
                    let meta = sim.catalog.stunt_meta.get(&sid);
                    let has_money = meta.map_or(true, |m| {
                        m.consumed_money <= 0 || live_money >= m.consumed_money
                    });
                    let live_item_count = |id: i32| -> i32 {
                        let stolen: i32 = sim
                            .stolen_items
                            .iter()
                            .filter(|&&(sid_i, _)| sid_i == id)
                            .map(|&(_, c)| c)
                            .sum();
                        let consumed: i32 = sim
                            .consumed_items
                            .iter()
                            .filter(|&&(cid_i, _)| cid_i == id)
                            .map(|&(_, c)| c)
                            .sum();
                        state.equipment_count(id) + stolen - consumed
                    };
                    // `pal4_dump.exe` `cbRole::canUseStunt` (`0x537ed0..0x537f59`): requires
                    // owning `NEED_PROP_ID` (`+0x7c`, non-consumed) and `>= SCP_ID_i_NUMBER`
                    // for all 5 `SCP_ID_1..5` slots.
                    let has_need_prop = meta.map_or(true, |m| {
                        m.need_prop_id <= 0 || live_item_count(m.need_prop_id) >= 1
                    });
                    let has_items = meta.map_or(true, |m| {
                        m.consumed_items
                            .iter()
                            .all(|&(id, need)| id <= 0 || need <= 0 || live_item_count(id) >= need)
                    });
                    let can_use = !forbidden_status
                        && !forbidden
                        && actor.rage >= s.consumed_rage
                        && has_money
                        && has_need_prop
                        && has_items;
                    let right_col = if forbidden {
                        "封印".to_string()
                    } else {
                        format!("气:{}", s.consumed_rage)
                    };
                    Some((
                        sid,
                        s.name.clone(),
                        right_col,
                        can_use,
                        s.target,
                        s.description.clone(),
                    ))
                })
                .collect();
            let row_labels: Vec<_> = entries
                .iter()
                .map(|(id, name, right, ok, _, _)| (*id, name.as_str(), right.as_str(), *ok))
                .collect();
            hud.submenu_tab_delta = 0;
            let nav_delta = routing.take_key(&mut hud.submenu_nav_delta);
            let kb_confirm = routing.take_key(&mut hud.submenu_confirm);
            let (list_frame, picked_idx, hovered_idx) = prepare_scrollable_list(
                ui,
                list_rect.x,
                list_rect.y,
                list_rect.w,
                list_rect.h.max(56.0),
                &row_labels,
                actor_id,
                &mut hud.submenu_scroll,
                &mut hud.submenu_selected,
                nav_delta,
                kb_confirm,
                pointer,
                stunt_layout.and_then(|layout| layout.list_chrome.as_ref()),
                &mut hud.list_cursor,
                pointer_moved,
                "没有可用特技",
            );
            let desc_idx = hovered_idx.or_else(|| {
                (!entries.is_empty()).then(|| hud.submenu_selected.min(entries.len() - 1))
            });
            screen.push_selector(
                kind,
                header,
                list_frame,
                desc_rect
                    .zip(desc_idx)
                    .map(|(r, i)| (r, entries[i].5.as_str())),
            );
            if let Some(pi) = picked_idx {
                let (sid, _, _, _, target_code, _) = &entries[pi];
                if let Some(auto_target) = auto_target_for_code(*target_code) {
                    hud.set_submenu(CommandSubmenu::Root);
                    return Some(CombatUiAction::SubmitCommand(
                        actor_id,
                        CombatCommand::Stunt {
                            stunt_id: *sid,
                            target: auto_target,
                        },
                    ));
                } else {
                    hud.set_submenu(CommandSubmenu::SelectTarget(PendingTargetAction::Stunt(
                        *sid,
                    )));
                }
            }
            None
        }
        CommandSubmenu::Item => {
            screen.modal = Some(CombatModal::Item);
            let prop_layout = assets
                .layouts
                .as_ref()
                .and_then(|l| l.property_select.as_ref());
            let tab_has_items = |cat: i32| {
                sim.gameplay.properties.iter().any(|(&pid, prop)| {
                    prop.category == cat
                        && prop.can_use_in_combat()
                        && combat_item_count(sim, state, pid) > 0
                })
            };
            let mut active_cat = resolve_combat_item_tab(hud.item_category_filter, tab_has_items);
            let tab_delta = routing.take_key(&mut hud.submenu_tab_delta);
            if tab_delta != 0 {
                let next = cycle_combat_item_tab(active_cat, tab_delta, tab_has_items);
                if next != active_cat {
                    active_cat = next;
                    hud.submenu_scroll = 0;
                    hud.submenu_selected = 0;
                    hud.list_cursor = CombatListCursor::default();
                }
            }
            hud.item_category_filter = Some(active_cat);

            let kind = CombatSelectorKind::Item;
            let fallback = kind.fallback_list(x0, h);
            let (header, list_rect, desc_rect) = if let Some(pl) = prop_layout {
                // Native 3-category filter tabs (`CombatPropertySelectWindow::setTab` `0x553320`
                // and `hasUsableItemsInTab` `0x553610`): tab 0 -> Cure(0), tab 1 -> Auxiliary(2),
                // tab 2 -> Attackable(1). Tabs with zero combat-usable items are disabled.
                let cat_btns = [("BtnCure", 0i32), ("BtnAuxiliary", 2), ("BtnAttackable", 1)]
                    .map(|(name, cat)| (name, cat, tab_has_items(cat)));
                let (chrome, action) =
                    hud.tabs
                        .prepare(ui, pl, kind, [w, h], pointer, &cat_btns, Some(active_cat));
                match action {
                    Some(CombatTabAction::Close) => {
                        screen.layers.push(CombatLayer::SelectorHeader(
                            kind,
                            PreparedSelectorHeader::Native(chrome),
                        ));
                        hud.set_submenu(CommandSubmenu::Root);
                        return None;
                    }
                    Some(CombatTabAction::Select(cat)) => {
                        hud.item_category_filter = Some(cat);
                        hud.submenu_scroll = 0;
                        hud.list_cursor = CombatListCursor::default();
                    }
                    None => {}
                }
                let r = find_window_rect(pl, "List", w, h)
                    .or_else(|| find_window_rect(pl, "WinSelect2", w, h))
                    .unwrap_or(fallback);
                let dr = find_window_rect(pl, "EditDescription", w, h);
                (PreparedSelectorHeader::Native(chrome), r, dr)
            } else {
                let (panel, close) = PreparedFallbackSelector::prepare(kind, fallback, pointer);
                if close {
                    screen.layers.push(CombatLayer::SelectorHeader(
                        kind,
                        PreparedSelectorHeader::Fallback(panel),
                    ));
                    hud.set_submenu(CommandSubmenu::Root);
                    return None;
                }
                (PreparedSelectorHeader::Fallback(panel), fallback, None)
            };
            let role_slot = actor.role_slot.unwrap_or(0);
            let entries = combat_item_entries_for_tab(sim, state, role_slot, active_cat);
            let row_labels: Vec<_> = entries
                .iter()
                .map(|(id, lbl, ok, _, _)| {
                    if let Some((name, count)) = lbl.rsplit_once(" x") {
                        (*id, name, count, *ok)
                    } else {
                        (*id, lbl.as_str(), "", *ok)
                    }
                })
                .collect();
            let nav_delta = routing.take_key(&mut hud.submenu_nav_delta);
            let kb_confirm = routing.take_key(&mut hud.submenu_confirm);
            let (list_frame, picked_idx, hovered_idx) = prepare_scrollable_list(
                ui,
                list_rect.x,
                list_rect.y,
                list_rect.w,
                list_rect.h.max(56.0),
                &row_labels,
                actor_id,
                &mut hud.submenu_scroll,
                &mut hud.submenu_selected,
                nav_delta,
                kb_confirm,
                pointer,
                prop_layout.and_then(|layout| layout.list_chrome.as_ref()),
                &mut hud.list_cursor,
                pointer_moved,
                "没有可用战斗物品",
            );
            let desc_idx = hovered_idx.or_else(|| {
                (!entries.is_empty()).then(|| hud.submenu_selected.min(entries.len() - 1))
            });
            screen.push_selector(
                kind,
                header,
                list_frame,
                desc_rect
                    .zip(desc_idx)
                    .map(|(r, i)| (r, entries[i].4.as_str())),
            );
            if let Some(pi) = picked_idx {
                let (pid, _, _, target_code, _) = &entries[pi];
                if let Some(auto_target) = auto_target_for_code(*target_code) {
                    hud.set_submenu(CommandSubmenu::Root);
                    return Some(CombatUiAction::SubmitCommand(
                        actor_id,
                        CombatCommand::Item {
                            item_id: *pid,
                            target: auto_target,
                        },
                    ));
                } else {
                    hud.set_submenu(CommandSubmenu::SelectTarget(PendingTargetAction::Item(
                        *pid,
                    )));
                }
            }
            None
        }
        CommandSubmenu::Swap { out_actor } => {
            let (frame, action) = PreparedReservePicker::prepare(
                &sim.reserve,
                assets.chrome.as_ref(),
                x0,
                h,
                pointer,
            );
            screen.layers.push(CombatLayer::Reserve(frame));
            screen.modal = Some(CombatModal::Reserve);
            if action.is_some() {
                hud.submenu = CommandSubmenu::Root;
            }
            match action {
                Some(ReservePickerAction::Select(reserve_role_slot)) => {
                    Some(CombatUiAction::SubmitCommand(
                        actor_id,
                        CombatCommand::Swap {
                            reserve_role_slot,
                            out_actor,
                        },
                    ))
                }
                Some(ReservePickerAction::Close) | None => None,
            }
        }
        CommandSubmenu::SelectTarget(_) => {
            // Original PAL4 (`CombatMainWindow.xml`) has no prompt/cancel popup window during
            // target selection: the 3D target cursor (`pick.eft` / `OM03.eft`) and single
            // floating `PanelMonsterInfo` tooltip indicate the active target, and Escape /
            // right-click cancels back to the command wheel.
            None
        }
    }
}

enum CombatOverlayPaint {
    Fill([f32; 4]),
    Text(String, f32, [f32; 4]),
    SmallText(String, [f32; 4]),
    TintedSprite(UiSprite, f32),
    Choice(&'static str),
    Continue {
        label: &'static str,
        highlighted: bool,
    },
}

#[derive(Default)]
struct CombatOverlayNodes(Vec<Option<CombatOverlayPaint>>);

impl CombatOverlayNodes {
    fn node(&mut self, name: &str, rect: UiRect, paint: Option<CombatOverlayPaint>) -> UiNode {
        let mut node = UiNode::new(self.0.len() as u32, name, rect, ControlKind::Static);
        node.custom_paint = paint.is_some();
        self.0.push(paint);
        node
    }

    fn sprite(&mut self, name: &str, rect: UiRect, sprite: UiSprite) -> UiNode {
        let mut node = self.node(name, rect, None);
        node.visual = UiVisual::Sprite(sprite);
        node
    }

    fn text(
        &mut self,
        name: &str,
        [x, y]: [f32; 2],
        text: &str,
        size: f32,
        color: [f32; 4],
    ) -> UiNode {
        self.node(
            name,
            UiRect::new(x, y, 0., 0.),
            Some(CombatOverlayPaint::Text(text.into(), size, color)),
        )
    }

    fn fill(&mut self, name: &str, rect: UiRect, color: [f32; 4]) -> UiNode {
        self.node(name, rect, Some(CombatOverlayPaint::Fill(color)))
    }

    fn small_text(
        &mut self,
        name: &str,
        [x, y]: [f32; 2],
        text: String,
        color: [f32; 4],
    ) -> UiNode {
        self.node(
            name,
            UiRect::new(x, y, 0., 0.),
            Some(CombatOverlayPaint::SmallText(text, color)),
        )
    }

    fn finish<'a>(
        self,
        roots: Vec<UiNode>,
        hovered: Option<u32>,
        atlases: [Option<&'a CombatChromeAtlas>; 2],
    ) -> PreparedCombatOverlay<'a> {
        let tree = UiTree::from_roots(roots);
        let frame = tree.artwork_frame([0.; 2], 1., hovered, None);
        PreparedCombatOverlay {
            tree,
            frame,
            paints: self.0,
            _atlases: atlases,
        }
    }
}

struct PreparedCombatOverlay<'a> {
    tree: UiTree,
    frame: UiTreeFrame,
    paints: Vec<Option<CombatOverlayPaint>>,
    _atlases: [Option<&'a CombatChromeAtlas>; 2],
}

impl<'a> PreparedCombatOverlay<'a> {
    fn curtain(name: &str, [w, h]: [f32; 2], color: [f32; 4]) -> Self {
        let mut nodes = CombatOverlayNodes::default();
        let fill = nodes.fill(name, UiRect::new(0., 0., w, h), color);
        nodes.finish(vec![fill], None, [None; 2])
    }

    fn automatic_entry([w, h]: [f32; 2], pointer: UiPointer, text: &str) -> (Self, Option<bool>) {
        let mut nodes = CombatOverlayNodes::default();
        let (x, y) = (w * 0.3, h * 0.3);
        let mut panel = nodes.node(
            "Automatic battle prompt",
            UiRect::new(x, y, w - x - x, h * 0.7 - y),
            Some(CombatOverlayPaint::Fill([0.08, 0.08, 0.12, 0.95])),
        );
        panel
            .children
            .push(nodes.text("Prompt", [24., 28.], text, 20., [1.; 4]));
        let by = h * 0.7 - 52.;
        let mut hovered = None;
        let mut choice = None;
        for (automatic, label, bx) in [(true, "是", w * 0.4 - 40.), (false, "否", w * 0.6 - 40.)]
        {
            let button = nodes.node(
                "Automatic battle choice",
                UiRect::new(bx - x, by - y, 80., 32.),
                Some(CombatOverlayPaint::Choice(label)),
            );
            let id = button.id;
            panel.children.push(button);
            if pointer.over(UiRect::new(bx, by, 80., 32.)) {
                hovered = Some(id);
                if pointer.clicked {
                    choice = Some(automatic);
                    break;
                }
            }
        }
        (nodes.finish(vec![panel], hovered, [None; 2]), choice)
    }

    /// Sample `quickCombat.xml`'s `PanelCombat` and `tianhe1` sequence before paint.
    fn quick_combat(
        status_icons: Option<&'a CombatChromeAtlas>,
        bust_portraits: Option<&'a CombatChromeAtlas>,
        layouts: Option<&CombatCeguiLayouts>,
        [w, h]: [f32; 2],
        elapsed: f32,
    ) -> Self {
        let layout = layouts.and_then(|layouts| layouts.quick_combat.as_ref());
        let (sx, sy) = (w / 800., h / 600.);
        let rect = layout
            .and_then(|layout| find_window_rect(layout, "PanelCombat", w, h))
            .map(party_rect)
            .unwrap_or(UiRect::new(299. * sx, 172. * sy, 232. * sx, 140. * sy));
        let mut nodes = CombatOverlayNodes::default();
        let dim = nodes.node(
            "Quick Combat backdrop",
            UiRect::new(0., 0., w, h),
            Some(CombatOverlayPaint::Fill([0., 0., 0., 0.35])),
        );
        let mut panel = if let Some(sprite) =
            status_icons.and_then(|atlas| atlas.sprite_if_present("xiaoyouxikuang"))
        {
            nodes.sprite("PanelCombat", rect, sprite)
        } else {
            nodes.node(
                "PanelCombat",
                rect,
                Some(CombatOverlayPaint::Fill([0.06, 0.08, 0.14, 0.92])),
            )
        };
        let frame = if ((elapsed / 0.15) as u32) % 2 == 0 {
            "tianhea"
        } else {
            "tianheb"
        };
        let child =
            if let Some(sprite) = bust_portraits.and_then(|atlas| atlas.sprite_if_present(frame)) {
                let bounds = layout
                    .and_then(|layout| find_window_rect(layout, "tianhe1", w, h))
                    .map_or(UiRect::new(22. * sx, 24. * sy, 185. * sx, 98. * sy), |r| {
                        UiRect::new(r.x - rect.x, r.y - rect.y, r.w, r.h)
                    });
                nodes.sprite("tianhe1", bounds, sprite)
            } else {
                nodes.text(
                    "Quick Combat caption",
                    [rect.width * 0.32, rect.height * 0.44],
                    "速战中...",
                    22.,
                    [0.984, 1., 0.847, 1.],
                )
            };
        panel.children.push(child);
        nodes.finish(vec![dim, panel], None, [status_icons, bust_portraits])
    }

    fn dialogue(
        chrome: Option<&'a CombatChromeAtlas>,
        speaker: &str,
        text: &str,
        [w, h]: [f32; 2],
        pointer: UiPointer,
    ) -> (Self, bool) {
        let mut nodes = CombatOverlayNodes::default();
        let (pw, ph) = (540.0_f32.min(w - 60.), 112.);
        let (x, y) = ((w - pw) * 0.5, h - ph - 140.);
        let mut panel = nodes.node("Scripted dialogue", UiRect::new(x, y, pw, ph), None);
        let chrome_sprite = chrome.and_then(|atlas| atlas.sprite_if_present("zhangdoukuan"));
        if let Some(sprite) = chrome_sprite {
            panel.children.push(nodes.sprite(
                "Dialogue frame",
                UiRect::new(-12., -10., pw + 24., ph + 20.),
                sprite,
            ));
        }
        panel.children.push(nodes.node(
            "Dialogue backing",
            UiRect::new(10., 10., pw - 20., ph - 20.),
            Some(CombatOverlayPaint::Fill([
                0.04,
                0.07,
                0.13,
                if chrome_sprite.is_some() { 0.82 } else { 0.92 },
            ])),
        ));
        if !speaker.is_empty() {
            panel.children.push(nodes.text(
                "Speaker",
                [28., 18.],
                speaker,
                17.,
                [1., 0.88, 0.48, 1.],
            ));
        }
        panel.children.push(nodes.text(
            "Dialogue text",
            [28., 44.],
            text,
            15.,
            [0.95, 0.96, 0.98, 1.],
        ));
        let button = nodes.node(
            "Continue dialogue",
            UiRect::new(pw - 118., ph - 36., 96., 24.),
            Some(CombatOverlayPaint::Continue {
                label: "继续 [Space]",
                highlighted: false,
            }),
        );
        let hovered = inclusive_pointer_over(
            pointer,
            UiRect::new(x + button.rect.x, y + button.rect.y, 96., 24.),
        );
        let id = button.id;
        panel.children.push(button);
        (
            nodes.finish(vec![panel], hovered.then_some(id), [chrome, None]),
            hovered && pointer.clicked,
        )
    }

    fn game_over(atlas: Option<&'a CombatChromeAtlas>, [w, h]: [f32; 2], alpha: f32) -> Self {
        let mut nodes = CombatOverlayNodes::default();
        let rect = UiRect::new(0., 0., w, h);
        let mut root = nodes.node(
            "Game over backing",
            rect,
            Some(CombatOverlayPaint::Fill([0., 0., 0., 1.])),
        );
        if let Some(sprite) = atlas.and_then(|atlas| atlas.sprite_if_present("full")) {
            root.children
                .push(nodes.sprite("Game over artwork", rect, sprite));
        }
        let alpha = alpha.clamp(0., 1.);
        if alpha < 0.999 {
            root.children.push(nodes.node(
                "Game over fade",
                rect,
                Some(CombatOverlayPaint::Fill([0., 0., 0., 1. - alpha])),
            ));
        }
        nodes.finish(vec![root], None, [atlas, None])
    }

    fn paint(&self, ui: &ComRc<IUiHost>) {
        self.tree.paint_frame_with(ui, &self.frame, &|_, ctx| {
            let UiRect {
                x,
                y,
                width,
                height,
            } = ctx.bounds;
            match self.paints[ctx.id as usize].as_ref() {
                Some(CombatOverlayPaint::Fill([r, g, b, a])) => {
                    ui.fill_rect(x, y, x + width, y + height, *r, *g, *b, *a);
                }
                Some(CombatOverlayPaint::Text(text, size, [r, g, b, a])) => {
                    ui.text_at_size(x, y, *size, *r, *g, *b, *a, text);
                }
                Some(CombatOverlayPaint::SmallText(text, [r, g, b, a])) => {
                    ui.text_at_small(x, y, *r, *g, *b, *a, text);
                }
                Some(CombatOverlayPaint::TintedSprite(sprite, alpha)) => {
                    paint_popup_sprite(ui, *sprite, ctx.bounds, *alpha);
                }
                Some(CombatOverlayPaint::Choice(label)) => {
                    let shade = if ctx.hovered { 0.38 } else { 0.23 };
                    ui.fill_rect(x, y, x + width, y + height, shade, shade, shade, 1.);
                    ui.text_at_size(x + 31., y + 5., 18., 1., 1., 1., 1., label);
                }
                Some(CombatOverlayPaint::Continue { label, highlighted }) => {
                    paint_flat_button(ui, ctx.bounds, label, true, ctx.hovered, *highlighted);
                }
                None => {}
            }
        });
    }
}

/// Computes `(display_level, need_exp)` for a role during the `CombatEndingWindow` EXP rollout,
/// matching `pal4_dump.exe` `0x54738e..0x5473d8` + `0x4e97f0`: `getLevelExp(role_id, cur_level + 1)`
/// subtracts 1 (`lea edi, [ecx - 1]`) and returns `UpgradeData[role, cur_level].CA_EXPERIENCE`.
pub fn ending_exp_display(
    gameplay: &crate::openpal4::gameplay::GameplayCatalog,
    role_slot: usize,
    old_level: i32,
    pre_exp: i32,
    shown_exp: i32,
) -> (i32, i32) {
    let cur_exp = pre_exp.saturating_add(shown_exp.max(0));
    let mut cur_level = old_level.max(1);
    while cur_level < 99 {
        let Some(cur_row) = gameplay.levels.get(&(role_slot, cur_level)) else {
            break;
        };
        if !gameplay.levels.contains_key(&(role_slot, cur_level + 1)) {
            break;
        }
        if cur_row.experience > 0 && cur_exp >= cur_row.experience {
            cur_level += 1;
        } else {
            break;
        }
    }
    let next_req = gameplay
        .levels
        .get(&(role_slot, cur_level))
        .map(|r| r.experience)
        .unwrap_or(0);
    let need_exp = (next_req - cur_exp).max(0);
    (cur_level, need_exp)
}

fn prepare_defeat_banner(
    atlas: Option<&CombatChromeAtlas>,
    age: f32,
    [w, h]: [f32; 2],
) -> PreparedCombatOverlay<'_> {
    // The native sprite draw centers the atlas image at (400, 280) in the reference viewport.
    let sx = w / 800.0;
    let sy = h / 600.0;
    let alpha = (2.0 - age).clamp(0.0, 1.0);
    let mut nodes = CombatOverlayNodes::default();
    let dim = nodes.fill(
        "Defeat backdrop",
        UiRect::new(0., 0., w, h),
        [0., 0., 0., 0.65],
    );
    let banner =
        if let Some(sprite) = atlas.and_then(|atlas| atlas.sprite_if_present("zhangdoushibai")) {
            nodes.node(
                "Defeat artwork",
                UiRect::new(
                    324.5 * sx,
                    47.5 * sy,
                    475.5 * sx - 324.5 * sx,
                    512.5 * sy - 47.5 * sy,
                ),
                Some(CombatOverlayPaint::TintedSprite(sprite, alpha)),
            )
        } else {
            nodes.text(
                "Defeat caption",
                [w * 0.5 - 56., 280. * sy - 16.],
                "战斗失败",
                28.,
                [0.95, 0.35, 0.30, alpha],
            )
        };
    nodes.finish(vec![dim, banner], None, [atlas, None])
}

struct PreparedSettlement<'a> {
    backdrop: PreparedCombatOverlay<'a>,
    base: Option<PreparedCombatLayout<'a>>,
    details: PreparedCombatOverlay<'a>,
}

impl PreparedSettlement<'_> {
    fn paint(&self, ui: &ComRc<IUiHost>) {
        self.backdrop.paint(ui);
        if let Some(base) = &self.base {
            base.paint(ui);
        }
        self.details.paint(ui);
    }

    fn inspect(&self, inspection: &mut CombatInspection<'_>) {
        inspection.layer(
            "settlement_backdrop",
            &self.backdrop.tree,
            &self.backdrop.frame,
        );
        if let Some(base) = &self.base {
            base.inspect(inspection, "settlement_layout");
        }
        inspection.layer(
            "settlement_details",
            &self.details.tree,
            &self.details.frame,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn prepare_settlement_layer<'a>(
    ui: &ComRc<IUiHost>,
    sim: &BattleSimulation,
    sett: &BattleSettlement,
    ending_elapsed: f32,
    assets: &'a CombatHudAssets,
    viewport: [f32; 2],
    pointer: UiPointer,
    screen: &mut PreparedCombatFrame<'a>,
) -> bool {
    screen.modal = Some(CombatModal::Settlement);
    if sett.outcome == BattleOutcome::Defeat {
        let frame = prepare_defeat_banner(assets.defeat_banner.as_ref(), ending_elapsed, viewport);
        screen.layers.push(CombatLayer::Overlay("defeat", frame));
        return false;
    }
    let pointer = UiPointer::new([pointer.x, pointer.y], pointer.clicked, pointer.clicked);
    let (frame, dismiss) = prepare_settlement(
        ui,
        sim,
        sett,
        ending_elapsed,
        assets.chrome.as_ref(),
        assets.defeat_banner.as_ref(),
        assets
            .layouts
            .as_ref()
            .and_then(|l| l.ending_window.as_ref()),
        viewport,
        pointer,
    );
    screen.layers.push(CombatLayer::Settlement(frame));
    dismiss
}

#[allow(clippy::too_many_arguments)]
fn prepare_settlement<'a>(
    ui: &ComRc<IUiHost>,
    sim: &BattleSimulation,
    sett: &BattleSettlement,
    ending_elapsed: f32,
    chrome: Option<&'a CombatChromeAtlas>,
    defeat_banner: Option<&'a CombatChromeAtlas>,
    ending_layout: Option<&'a CombatLayout>,
    [w, h]: [f32; 2],
    pointer: UiPointer,
) -> (PreparedSettlement<'a>, bool) {
    let pw = 420.0_f32.min(w - 40.0);
    let ph = 300.0_f32.min(h - 40.0);
    let x0 = (w - pw) * 0.5;
    let y0 = (h - ph) * 0.5;

    let mut background = CombatOverlayNodes::default();
    let dim = background.fill(
        "Settlement backdrop",
        UiRect::new(0., 0., w, h),
        [0., 0., 0., 0.45],
    );
    let backdrop = background.finish(vec![dim], None, [None; 2]);
    let mut nodes = CombatOverlayNodes::default();
    let mut roots = Vec::new();
    // In `CombatEndingWindow.xml`, PanelRole0..3 map to:
    //   0 -> role 0 (云天河), 1 -> role 3 (慕容紫英), 2 -> role 1 (韩菱纱), 3 -> role 2 (柳梦璃).
    let role_for_panel = |panel_idx: usize| -> usize {
        match panel_idx {
            0 => 0,
            1 => 3,
            2 => 1,
            3 => 2,
            _ => panel_idx,
        }
    };
    let panel_for_role = |role_slot: usize| -> Option<usize> {
        match role_slot {
            0 => Some(0),
            3 => Some(1),
            1 => Some(2),
            2 => Some(3),
            _ => None,
        }
    };
    let panel_active = |panel_idx: usize| -> bool {
        let r = role_for_panel(panel_idx);
        sett.exp_per_role.contains_key(&r)
            || sim
                .combatants
                .iter()
                .any(|c| c.side == CombatSide::Player && c.role_slot == Some(r))
            || sim.reserve.iter().any(|res| res.role_slot == r)
    };
    // Synchronized with `director.rs` native `CombatEndingWindow` SFX timeline
    // (`pal4_dump.exe` `0x00547b32`..`0x005488d8`):
    //   0.15s (WA46) -> score + EXP rollup (`uiUpdateExpTask`, 0.15s..0.70s)
    //   0.45s (WA44) -> grade stamp slam (`ImgScoreLv`)
    //   0.75s (WA45) -> money, dropped items, and bonus prize (`PanelMoney`/`PanelProp`/`PanelPrize`)
    //   1.05s (WA47) -> level-up hint (`CombatEndingLevelUpHint`)
    let show_score = ending_elapsed >= 0.15;
    let exp_progress = ((ending_elapsed - 0.15) / 0.55).clamp(0.0, 1.0);
    let show_grade = ending_elapsed >= 0.45;
    let grade_slam = 1.0 + 0.55 * (1.0 - ((ending_elapsed - 0.45) / 0.14).clamp(0.0, 1.0));
    let show_loot = ending_elapsed >= 0.75;
    let show_levelup = ending_elapsed >= 1.05;

    let has_bonus_prize = show_loot && !sett.grade_bonus_items.is_empty();
    let has_items = show_loot && !sett.items_gained.is_empty();
    let has_money = show_loot && sett.money_gained > 0;
    let hide = |name: &str| {
        if name.starts_with("Static") || name.starts_with("Edit") || name == "ImgScoreLv" {
            return true;
        }
        if name == "PanelPrize" && (!has_bonus_prize || chrome.is_some()) {
            return true;
        }
        if name == "PanelProp" && (!has_items || chrome.is_some()) {
            return true;
        }
        if (name == "PanelMoney" || name == "zuo") && (!has_money || chrome.is_some()) {
            return true;
        }
        // Hide role cards (and their child widgets) for heroes not in the current party.
        let panel_idx = match name {
            "PanelRole0" | "ImgRole0" | "ImgName0" | "ImgHp0" | "ImgRage0" | "ImgMp0" | "ZI"
            | "zi2" => Some(0),
            "PanelRole1" | "ImgRole1" | "ImgName1" | "ImgHp1" | "ImgRage1" | "ImgMp1" | "ZI1"
            | "zi21" => Some(1),
            "PanelRole2" | "ImgRole2" | "ImgName2" | "ImgHp2" | "ImgRage2" | "ImgMp2" | "ZI2"
            | "zi25" => Some(2),
            "PanelRole3" | "ImgRole3" | "ImgName3" | "ImgHp3" | "ImgRage3" | "ImgMp3" | "ZI3"
            | "zi26" => Some(3),
            _ => None,
        };
        panel_idx.is_some_and(|idx| !panel_active(idx))
    };
    let base = ending_layout.map(|layout| {
        layout
            .prepare_interactive(ui, w, h, UiPointer::default(), |tree| {
                for node in tree.roots_mut() {
                    node.visible = !hide(&node.name);
                }
            })
            .0
    });
    let drew_cegui = base.is_some();

    // Native Victory grade stamp (`tedeng`/`yideng`/`erdeng`/`sandeng`/`sideng`) from
    // `zi_0.imageset` rendered inside `CombatEndingWindow.xml`'s `ImgScoreLv` rect.
    if sett.outcome == BattleOutcome::Victory {
        let (primary, fallback) = grade_sprite_name(sett.grade);
        if let Some(ew) = ending_layout {
            if show_grade {
                if let Some(gr) = find_window_rect(ew, "ImgScoreLv", w, h)
                    .or_else(|| find_window_rect(ew, "PanelScoreLv", w, h))
                {
                    if let Some(sprite) = defeat_banner.and_then(|atlas| {
                        atlas
                            .sprite_if_present(primary)
                            .or_else(|| atlas.sprite_if_present(fallback))
                    }) {
                        let gw = gr.w * grade_slam;
                        let gh = gr.h * grade_slam;
                        let gx = gr.x + (gr.w - gw) * 0.5;
                        let gy = gr.y + (gr.h - gh) * 0.5;
                        roots.push(nodes.sprite("ImgScoreLv", UiRect::new(gx, gy, gw, gh), sprite));
                    }
                }
            }
            if let Some(ch) = chrome {
                for (visible, name, prefix, cw, chh) in [
                    (has_money, "PanelMoney", "zhandoukuang", 45., 17.),
                    (has_items, "PanelProp", "zhandoukuang", 45., 17.),
                    (
                        has_bonus_prize,
                        "PanelPrize",
                        "zhandoukuanggolden",
                        44.,
                        22.,
                    ),
                ] {
                    if visible && let Some(rect) = find_window_rect(ew, name, w, h).map(party_rect)
                    {
                        let mut node = nodes.node(name, rect, None);
                        node.visual = ch.nine_slice_visual(prefix, rect, cw, chh);
                        roots.push(node);
                    }
                }
            }
            if show_score {
                if let Some(sr) = find_window_rect(ew, "StaticScoreMark", w, h) {
                    let sy = sr.y + ((sr.h - 18.0).max(0.0)) * 0.5;
                    roots.push(nodes.text(
                        "StaticScoreMark",
                        [sr.x, sy],
                        &format!("评分 {}", sett.score),
                        18.,
                        [1., 0.92, 0.62, 1.],
                    ));
                }
            }
            if has_money {
                if let Some(mr) = find_window_rect(ew, "StaticMoney", w, h) {
                    roots.push(nodes.text(
                        "StaticMoney",
                        [mr.x, mr.y],
                        &format!("获得金钱  +{} 文", sett.money_gained),
                        16.,
                        [1., 0.88, 0.48, 1.],
                    ));
                }
            }
        }
    }

    let drew_chrome = drew_cegui
        || chrome.is_some_and(|ch| {
            let ow = 124.0;
            let oh = 26.0;
            let frame = ch.sprite_if_present("zhangdoukuan");
            if let Some(sprite) = frame {
                roots.push(nodes.sprite(
                    "Settlement frame",
                    UiRect::new(x0 - 10., y0 - 10., pw + 20., ph + 20.),
                    sprite,
                ));
            }
            for (name, y) in [("dihuawens", y0 - 20.), ("dihuawenx", y0 + ph - 6.)] {
                if let Some(sprite) = ch.sprite_if_present(name) {
                    roots.push(nodes.sprite(
                        name,
                        UiRect::new(x0 + (pw - ow) * 0.5, y, ow, oh),
                        sprite,
                    ));
                }
            }
            frame.is_some()
        });
    if !drew_chrome {
        roots.push(nodes.fill(
            "Settlement panel",
            UiRect::new(x0, y0, pw, ph),
            [0.06, 0.08, 0.13, 0.94],
        ));
        roots.push(nodes.fill(
            "Settlement edge",
            UiRect::new(x0, y0, pw, 3.),
            [1., 0.82, 0.28, 1.],
        ));
    } else if !drew_cegui {
        roots.push(nodes.fill(
            "Settlement panel",
            UiRect::new(x0 + 18., y0 + 18., pw - 36., ph - 36.),
            [0.04, 0.07, 0.13, 0.80],
        ));
    }
    // If CEGUI `CombatEndingWindow` isn't present, still stamp the native grade sprite in the
    // top-right corner of the victory panel.
    if !drew_cegui && sett.outcome == BattleOutcome::Victory {
        if let Some(atlas) = defeat_banner {
            let (primary, fallback) = grade_sprite_name(sett.grade);
            if let Some(sprite) = atlas
                .sprite_if_present(primary)
                .or_else(|| atlas.sprite_if_present(fallback))
            {
                roots.push(nodes.sprite(
                    "Settlement grade",
                    UiRect::new(x0 + pw - 96., y0 + 14., 78., 74.),
                    sprite,
                ));
            }
        }
    }

    if drew_cegui && sett.outcome == BattleOutcome::Victory {
        if let Some(ew) = ending_layout {
            // Populate per-role EXP, level, HP/Rage/MP, and next-level EXP inside each
            // hero's exact `CombatEndingWindow.xml` card (`PanelRole0..3`).
            for (&role_slot, &exp) in &sett.exp_per_role {
                let Some(panel_idx) = panel_for_role(role_slot) else {
                    continue;
                };
                let combatant = sim
                    .combatants
                    .iter()
                    .find(|c| c.side == CombatSide::Player && c.role_slot == Some(role_slot));
                let reserve = sim.reserve.iter().find(|r| r.role_slot == role_slot);
                let cur_lvl = combatant
                    .map(|c| c.stats.level)
                    .or_else(|| reserve.map(|r| r.stats.level))
                    .unwrap_or(1)
                    .max(1);
                let lvl_up = sett.level_ups.iter().find(|lu| lu.0 == role_slot);
                let old_lvl = lvl_up.map(|lu| lu.1).unwrap_or(cur_lvl);
                let pre_exp = sett
                    .pre_exp_per_role
                    .get(&role_slot)
                    .copied()
                    .unwrap_or_else(|| {
                        sim.gameplay
                            .levels
                            .get(&(role_slot, old_lvl))
                            .map(|r| r.experience)
                            .unwrap_or(0)
                    });
                let shown_exp = ((exp as f32) * exp_progress).round() as i32;
                let (display_lvl, need_exp) =
                    ending_exp_display(&sim.gameplay, role_slot, old_lvl, pre_exp, shown_exp);
                let lvl_text = if let Some(lu) = lvl_up {
                    if show_levelup || display_lvl > lu.1 {
                        format!("{}→{} 升级!", lu.1, display_lvl.max(lu.2))
                    } else {
                        format!("{}", lu.1)
                    }
                } else {
                    format!("{display_lvl}")
                };
                let name_w = format!("StaticName{panel_idx}");
                let hp_w = format!("StaticHp{panel_idx}");
                let rage_w = format!("StaticRage{panel_idx}");
                let mp_w = format!("StaticMp{panel_idx}");
                let exp_w = format!("StaticExp{panel_idx}");
                let need_w = format!("StaticNeedExp{panel_idx}");
                if let Some(nr) = find_window_rect(ew, &name_w, w, h) {
                    let color = if lvl_up.is_some() && show_levelup {
                        [0.92, 0.65, 0.08, 1.]
                    } else {
                        [0.10, 0.14, 0.22, 1.]
                    };
                    roots.push(nodes.small_text(&name_w, [nr.x, nr.y], lvl_text, color));
                }
                let vitals = combatant
                    .map(|c| (c.hp, c.stats.max_hp, c.rage, c.mp, c.stats.max_mp))
                    .or_else(|| {
                        reserve.map(|r| (r.hp, r.stats.max_hp, r.rage, r.mp, r.stats.max_mp))
                    });
                if let Some((hp, max_hp, rage, mp, max_mp)) = vitals {
                    for (name, value) in [
                        (&hp_w, format!("{hp}/{max_hp}")),
                        (&rage_w, rage.to_string()),
                        (&mp_w, format!("{mp}/{max_mp}")),
                    ] {
                        if let Some(rect) = find_window_rect(ew, name, w, h) {
                            roots.push(nodes.small_text(
                                name,
                                [rect.x, rect.y],
                                value,
                                [0.12, 0.16, 0.24, 1.],
                            ));
                        }
                    }
                }
                if let Some(er) = find_window_rect(ew, &exp_w, w, h) {
                    roots.push(nodes.small_text(
                        &exp_w,
                        [er.x, er.y],
                        format!("+{shown_exp}"),
                        [0.08, 0.22, 0.42, 1.],
                    ));
                }
                if let Some(ndr) = find_window_rect(ew, &need_w, w, h) {
                    roots.push(nodes.small_text(
                        &need_w,
                        [ndr.x, ndr.y],
                        need_exp.to_string(),
                        [0.12, 0.20, 0.34, 1.],
                    ));
                }
                // Level-up & newly learned skill hint (`CombatEndingLevelUpHint`,
                // `pal4_dump.exe` `0x542553..0x5426cf`).
                if show_levelup && lvl_up.is_some() {
                    let learned_names: Vec<&str> = sett
                        .learned_skills
                        .iter()
                        .filter(|&&(r, _)| r == role_slot)
                        .filter_map(|&(_, sid)| {
                            sim.gameplay.stunts.get(&sid).map(|s| s.name.as_str())
                        })
                        .collect();
                    if !learned_names.is_empty() {
                        if let Some(nr) = find_window_rect(ew, &name_w, w, h) {
                            let hint = format!("领悟特技: {}", learned_names.join("、"));
                            roots.push(nodes.small_text(
                                "Learned skill",
                                [nr.x, nr.y - 18.],
                                hint,
                                [1., 0.90, 0.38, 1.],
                            ));
                        }
                    }
                }
            }
            // Populate grade bonus prizes (`PanelPrize` -> `EditPrizeLeft` / `EditPrizeRight`).
            if has_bonus_prize {
                let left_rect = find_window_rect(ew, "EditPrizeLeft", w, h);
                let right_rect = find_window_rect(ew, "EditPrizeRight", w, h);
                for (idx, &(bonus_id, count)) in sett.grade_bonus_items.iter().take(6).enumerate() {
                    let bonus_name = sim
                        .gameplay
                        .properties
                        .get(&bonus_id)
                        .map(|p| p.name.as_str())
                        .unwrap_or("评价奖励");
                    let target_rect = if idx < 3 { left_rect } else { right_rect };
                    if let Some(pr) = target_rect {
                        let row = (idx % 3) as f32;
                        roots.push(nodes.small_text(
                            "Grade prize",
                            [pr.x + 4., pr.y + 4. + row * 18.],
                            format!("{bonus_name} x{count}"),
                            [1., 0.92, 0.55, 1.],
                        ));
                    }
                }
            }
            // Populate item drops (`EditPropLeft` / `EditPropRight`).
            if has_items {
                let left_rect = find_window_rect(ew, "EditPropLeft", w, h);
                let right_rect = find_window_rect(ew, "EditPropRight", w, h);
                for (idx, &(item_id, count)) in sett.items_gained.iter().take(8).enumerate() {
                    let item_name = sim
                        .gameplay
                        .properties
                        .get(&item_id)
                        .map(|p| p.name.as_str())
                        .unwrap_or("物品");
                    let target_rect = if idx < 4 { left_rect } else { right_rect };
                    if let Some(ir) = target_rect {
                        let row = (idx % 4) as f32;
                        roots.push(nodes.small_text(
                            "Item drop",
                            [ir.x + 4., ir.y + 4. + row * 18.],
                            format!("{item_name} x{count}"),
                            [0.92, 0.94, 0.98, 1.],
                        ));
                    }
                }
            }
            // Original `CombatEndingWindow.xml` has no "Continue" button; clicking anywhere
            // (or pressing Enter/Space) dismisses the settlement overlay.
            return (
                PreparedSettlement {
                    backdrop,
                    base,
                    details: nodes.finish(roots, None, [chrome, defeat_banner]),
                },
                pointer.clicked,
            );
        }
    }

    let tx = if drew_chrome { x0 + 32.0 } else { x0 + 20.0 };
    let title = match sett.outcome {
        BattleOutcome::Victory => format!("战斗胜利  评价: {}", sett.grade.label()),
        BattleOutcome::Defeat if sim.config.allow_defeat_continue => {
            "虽败犹荣 · 剧情继续".to_string()
        }
        BattleOutcome::Defeat => "战斗失败".to_string(),
        BattleOutcome::Fled => "撤退成功".to_string(),
        BattleOutcome::Ongoing => "战斗结算".to_string(),
    };
    roots.push(nodes.text(
        "Settlement title",
        [tx, y0 + 24.],
        &title,
        20.,
        [1., 0.92, 0.62, 1.],
    ));

    let mut y = y0 + 58.0;
    roots.push(nodes.text(
        "Settlement rewards",
        [tx, y],
        &format!(
            "评价分数: {}   获得金钱: +{} 文",
            sett.score, sett.money_gained
        ),
        16.,
        [0.92, 0.95, 0.98, 1.],
    ));
    y += 28.0;

    for (&role_slot, &exp) in &sett.exp_per_role {
        if exp <= 0 {
            continue;
        }
        let name = sim
            .gameplay
            .roles
            .get(&role_slot)
            .map(|r| r.name.as_str())
            .unwrap_or("队员");
        let lvl_up = sett
            .level_ups
            .iter()
            .find(|lu| lu.0 == role_slot)
            .map(|lu| format!("  升级! Lv.{} -> Lv.{}", lu.1, lu.2))
            .unwrap_or_default();
        let learned = sett
            .learned_skills
            .iter()
            .filter(|&&(r, _)| r == role_slot)
            .filter_map(|&(_, sid)| sim.gameplay.stunts.get(&sid).map(|s| s.name.as_str()))
            .collect::<Vec<_>>();
        let learned_suffix = if learned.is_empty() {
            String::new()
        } else {
            format!("  领悟特技: {}", learned.join("、"))
        };
        roots.push(nodes.small_text(
            "Role EXP",
            [x0 + 24., y],
            format!("{}: +{} EXP{}{}", name, exp, lvl_up, learned_suffix),
            [0.85, 0.96, 0.82, 1.],
        ));
        y += 20.0;
    }

    if !sett.items_gained.is_empty() {
        y += 6.0;
        roots.push(nodes.small_text(
            "Item drops title",
            [x0 + 20., y],
            "获得物品:".into(),
            [0.78, 0.88, 1., 1.],
        ));
        y += 18.0;
        for &(item_id, count) in sett.items_gained.iter().take(4) {
            let item_name = sim
                .gameplay
                .properties
                .get(&item_id)
                .map(|p| p.name.as_str())
                .unwrap_or("物品");
            roots.push(nodes.small_text(
                "Item drop",
                [x0 + 28., y],
                format!("{} x{}", item_name, count),
                [0.92, 0.94, 0.98, 1.],
            ));
            y += 18.0;
        }
    }

    let button = nodes.node(
        "Settlement Continue",
        UiRect::new(x0 + (pw - 140.) * 0.5, y0 + ph - 42., 140., 30.),
        Some(CombatOverlayPaint::Continue {
            label: "继续 [Enter]",
            highlighted: true,
        }),
    );
    let hovered = inclusive_pointer_over(pointer, button.rect).then_some(button.id);
    roots.push(button);
    (
        PreparedSettlement {
            backdrop,
            base,
            details: nodes.finish(roots, hovered, [chrome, defeat_banner]),
        },
        hovered.is_some() && pointer.clicked,
    )
}

fn prepare_vfx_bursts(
    sprites: impl IntoIterator<Item = super::eft_player::EftParticleSprite>,
    [w, h]: [f32; 2],
    mut project: impl FnMut(radiance::math::Vec3) -> Option<(f32, f32)>,
) -> Option<PreparedCombatOverlay<'static>> {
    let mut nodes = CombatOverlayNodes::default();
    let mut roots = Vec::new();
    for s in sprites {
        let [r, g, b, alpha] = s.rgba;
        let alpha = alpha.clamp(0., 0.92);
        if alpha <= 0.02 {
            continue;
        }
        let Some((nx, ny)) = project(s.world_pos) else {
            continue;
        };
        let (cx, cy) = (nx * w, ny * h);
        let bounds = |[hx, hy]: [f32; 2]| {
            UiRect::new(
                cx - hx,
                cy - hy,
                (cx + hx) - (cx - hx),
                (cy + hy) - (cy - hy),
            )
        };
        let half = s.size.map(|size| (size * 0.45).clamp(2.5, 42.));
        roots.push(nodes.fill("EFT halo", bounds(half), [r, g, b, alpha * 0.45]));
        let core = half.map(|half| (half * 0.48).max(1.5));
        roots.push(nodes.fill(
            "EFT core",
            bounds(core),
            [
                (r + 0.25).min(1.),
                (g + 0.25).min(1.),
                (b + 0.25).min(1.),
                alpha * if s.additive { 0.90 } else { 0.72 },
            ],
        ));
    }
    (!roots.is_empty()).then(|| nodes.finish(roots, None, [None; 2]))
}

fn draw_stat_bar(
    ui: &ComRc<IUiHost>,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    frac: f32,
    color: (f32, f32, f32),
    label: &str,
) {
    ui.fill_rect(x, y, x + w, y + h, 0.14, 0.16, 0.20, 0.9);
    ui.fill_rect(x, y, x + w * frac, y + h, color.0, color.1, color.2, 0.95);
    ui.text_at_small(x + 4.0, y - 1.0, 1.0, 1.0, 1.0, 0.96, label);
}

fn paint_flat_button(
    ui: &ComRc<IUiHost>,
    UiRect {
        x,
        y,
        width: w,
        height: h,
    }: UiRect,
    label: &str,
    enabled: bool,
    hovered: bool,
    highlighted: bool,
) {
    let (r, g, b, a) = if !enabled {
        (0.14, 0.15, 0.18, 0.65)
    } else if hovered {
        (0.32, 0.38, 0.52, 0.95)
    } else if highlighted {
        (0.24, 0.30, 0.42, 0.92)
    } else {
        (0.14, 0.18, 0.26, 0.88)
    };
    ui.fill_rect(x, y, x + w, y + h, r, g, b, a);
    let tc = if enabled { 0.96 } else { 0.50 };
    ui.text_at_small(x + 7.0, y + 5.0, tc, tc, tc, 1.0, label);
}

/// Target side and alive/dead filter derived from original PAL4 `cbSelectPickActorIt`
/// (`pal4_dump.exe` `0x53b990..0x53bc90`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TargetPickSpec {
    side: CombatSide,
    alive_only: bool,
}

#[cfg(test)]
fn target_pick_candidates(
    sim: &BattleSimulation,
    pending: PendingTargetAction,
) -> Vec<CombatantId> {
    let spec = target_pick_spec(pending, &sim.gameplay);
    sim.combatants
        .iter()
        .filter(|c| is_valid_pick_target(c, spec))
        .map(|c| c.id)
        .collect()
}

pub(super) enum SelectorDirection {
    Forward,
    Down,
    Right,
}

pub(super) fn cycle_selector_target(
    sim: &BattleSimulation,
    pending: PendingTargetAction,
    selected: Option<CombatantId>,
    direction: SelectorDirection,
) -> Option<CombatantId> {
    let spec = target_pick_spec(pending, &sim.gameplay);
    let current = selected?;
    let mut candidates: Vec<_> = sim
        .combatants
        .iter()
        .filter(|c| {
            if matches!(direction, SelectorDirection::Right) {
                is_selector_roster_member(c, spec.side)
            } else {
                is_valid_pick_target(c, spec)
            }
        })
        .collect();
    // Knocked-out party members keep their assigned slot; removal writes index 6.
    candidates.sort_by_key(|c| c.slot);
    let Some(index) = candidates.iter().position(|c| c.id == current) else {
        return Some(current);
    };
    let len = candidates.len();
    let next = if matches!(direction, SelectorDirection::Forward) {
        (index + 1) % len
    } else {
        (index + len - 1) % len
    };
    Some(candidates[next].id)
}

pub(super) fn command_pick_target(
    sim: &BattleSimulation,
    pending: PendingTargetAction,
    selected: Option<CombatantId>,
) -> Option<CombatantId> {
    resolve_pick_target(
        sim,
        target_pick_spec(pending, &sim.gameplay),
        selected,
        None,
    )
}

fn target_pick_spec(
    pending: PendingTargetAction,
    gameplay: &crate::openpal4::gameplay::GameplayCatalog,
) -> TargetPickSpec {
    match pending {
        PendingTargetAction::Attack => TargetPickSpec {
            side: CombatSide::Enemy,
            alive_only: true,
        },
        PendingTargetAction::Magic(id) => {
            if let Some(m) = gameplay.magics.get(&id) {
                TargetPickSpec {
                    side: if m.target == 1 {
                        CombatSide::Player
                    } else {
                        CombatSide::Enemy
                    },
                    // `0x53ba7b`: `cmp dword [eax+0x8], 0x5; setnz cl; mov [esi+0x50], cl`
                    alive_only: m.ai_cmd_type != 5,
                }
            } else {
                TargetPickSpec {
                    side: CombatSide::Enemy,
                    alive_only: true,
                }
            }
        }
        PendingTargetAction::Stunt(id) => {
            if let Some(s) = gameplay.stunts.get(&id) {
                TargetPickSpec {
                    side: if s.target == 1 {
                        CombatSide::Player
                    } else {
                        CombatSide::Enemy
                    },
                    // `0x53bb7b`: `cmp dword [eax+0x4], 0x5; setnz cl; mov [esi+0x50], cl`
                    alive_only: s.ai_cmd_type != 5,
                }
            } else {
                TargetPickSpec {
                    side: CombatSide::Enemy,
                    alive_only: true,
                }
            }
        }
        PendingTargetAction::Item(id) => {
            if let Some(p) = gameplay.properties.get(&id) {
                TargetPickSpec {
                    side: if p.target == 1 {
                        CombatSide::Player
                    } else {
                        CombatSide::Enemy
                    },
                    // `0x53bafa`: `cmp dword [eax+0x8], 0x5; setnz cl; mov [esi+0x50], cl`
                    // Offset `+0x08` on `Property` is `AI_CMD_TYPE` (`0x4e49a5`), not `TYPE`.
                    alive_only: p.ai_cmd_type != 5,
                }
            } else {
                TargetPickSpec {
                    side: CombatSide::Enemy,
                    alive_only: true,
                }
            }
        }
    }
}

/// Native `CombatMagicSelectWindow::show` (`0x551b1a..0x551b38`) and
/// `setTab` (`0x552520..0x5525d9`): keep the current element tab if it has at
/// least one combat-selectable spell, otherwise pick the first populated
/// element tab in `0..5` (Water/Fire/Thunder/Air/Earth) order, defaulting to 0.
fn resolve_combat_magic_tab(current: Option<usize>, has_magic: impl Fn(usize) -> bool) -> usize {
    if let Some(elem) = current {
        if elem < 5 && has_magic(elem) {
            return elem;
        }
    }
    (0..5).find(|&e| has_magic(e)).unwrap_or(0)
}

/// Native `CombatMagicSelectWindow::onKeyDown` (`pal4_dump.exe` `0x552940..0x552979`):
/// Left (`delta < 0`, `0x553720`) / Right (`delta > 0`, `0x552660`) cycles through
/// populated element tabs `0..5` (Water/Fire/Thunder/Air/Earth), wrapping around.
fn cycle_combat_magic_tab(current: usize, delta: i32, has_magic: impl Fn(usize) -> bool) -> usize {
    if delta == 0 {
        return current.min(4);
    }
    let step: isize = if delta > 0 { 1 } else { -1 };
    let mut idx = (current.min(4)) as isize;
    for _ in 0..5 {
        idx = (idx + step).rem_euclid(5);
        let cand = idx as usize;
        if has_magic(cand) {
            return cand;
        }
    }
    current.min(4)
}

/// Native `CombatMagicSelectWindow::refreshList` (`0x55203d`) and
/// `CombatStuntSelectWindow::refreshList` (`0x553e1d`): skip entries whose
/// `AI_CMD_TYPE` is `3` or `6` (non-combat / passive / field-only).
fn is_combat_selectable_ai_cmd_type(ai_cmd_type: i32) -> bool {
    !matches!(ai_cmd_type, 3 | 6)
}

fn combat_item_count(sim: &BattleSimulation, state: &Pal4PersistentState, pid: i32) -> i32 {
    let stolen: i32 = sim
        .stolen_items
        .iter()
        .filter(|&&(id, _)| id == pid)
        .map(|&(_, c)| c)
        .sum();
    let consumed: i32 = sim
        .consumed_items
        .iter()
        .filter(|&&(id, _)| id == pid)
        .map(|&(_, c)| c)
        .sum();
    state.equipment_count(pid) + stolen - consumed
}

/// Native `CombatPropertySelectWindow` (`0x553320`, `0x553610`): tabs map to
/// `Cure (0)`, `Auxiliary (2)`, `Attackable (1)`. When no tab is explicitly
/// chosen (or the chosen tab is empty), fall back to the first populated tab,
/// defaulting to `Cure (0)`.
fn resolve_combat_item_tab<F: Fn(i32) -> bool>(current: Option<i32>, has_items: F) -> i32 {
    const TABS: [i32; 3] = [0, 2, 1];
    if let Some(cat) = current {
        if TABS.contains(&cat) && has_items(cat) {
            return cat;
        }
    }
    TABS.into_iter().find(|&c| has_items(c)).unwrap_or(0)
}

/// Native `CombatPropertySelectWindow::onKeyDown` (`pal4_dump.exe` `0x5537a1..0x5537d3`):
/// Left (`delta < 0`, `0x553720`) / Right (`delta > 0`, `0x5536e0`) cycles through
/// populated item tabs in native order `[Cure(0), Auxiliary(2), Attackable(1)]`.
fn cycle_combat_item_tab<F: Fn(i32) -> bool>(current: i32, delta: i32, has_items: F) -> i32 {
    const TABS: [i32; 3] = [0, 2, 1];
    let pos = TABS.iter().position(|&c| c == current).unwrap_or(0) as isize;
    if delta == 0 {
        return TABS[pos as usize];
    }
    let step: isize = if delta > 0 { 1 } else { -1 };
    let mut idx = pos;
    for _ in 0..TABS.len() {
        idx = (idx + step).rem_euclid(TABS.len() as isize);
        let cand = TABS[idx as usize];
        if has_items(cand) {
            return cand;
        }
    }
    TABS[pos as usize]
}

/// Advances keyboard list selection by `delta` (`Up`/`Down` in `0x552980`, `0x5537da`, `0x554659`)
/// and keeps `*scroll` tracking `*selected` within the visible viewport.
fn step_submenu_selection(
    selected: &mut usize,
    scroll: &mut usize,
    len: usize,
    visible: usize,
    delta: i32,
) {
    if len == 0 {
        *selected = 0;
        *scroll = 0;
        return;
    }
    if *selected >= len {
        *selected = len - 1;
    }
    if delta > 0 {
        *selected = (*selected + 1) % len;
    } else if delta < 0 {
        *selected = (*selected + len - 1) % len;
    }
    let vis = visible.max(1);
    let max_scroll = len.saturating_sub(vis);
    if *selected < *scroll {
        *scroll = *selected;
    } else if *selected >= *scroll + vis {
        *scroll = (*selected + 1).saturating_sub(vis);
    }
    if *scroll > max_scroll {
        *scroll = max_scroll;
    }
}

/// Native `CombatPropertySelectWindow::refreshList` (`0x552fa5..0x55301f`):
/// iterates the inventory bag for `tab_category` (`0`/`2`/`1`) and keeps items
/// passing `Property::canUseInCombat` (`0x4e4e40`: `AI_CMD_TYPE < 6`).
fn combat_item_entries_for_tab(
    sim: &BattleSimulation,
    state: &Pal4PersistentState,
    role_slot: usize,
    tab_category: i32,
) -> Vec<(i32, String, bool, i32, String)> {
    sim.gameplay
        .properties
        .iter()
        .filter_map(|(&pid, prop)| {
            if prop.category != tab_category || !prop.can_use_in_combat() {
                return None;
            }
            let count = combat_item_count(sim, state, pid);
            if count <= 0 {
                return None;
            }
            let usable = prop.usable_by.get(role_slot).copied().unwrap_or(true);
            let label = format!("{} x{}", prop.name, count);
            let desc = if !prop.detail.is_empty() {
                prop.detail.clone()
            } else {
                prop.description.clone()
            };
            Some((pid, label, usable, prop.target, desc))
        })
        .collect()
}

/// Native PAL4 `CombatMainWindow/guaishuliang` count (`pal4_dump.exe` `0x54c440..0x54c4c3`):
/// counts both active on-field alive monsters (`0x52df90`) and reserve monsters (`0x52df80`).
fn remaining_enemy_count(sim: &BattleSimulation) -> usize {
    sim.combatants
        .iter()
        .filter(|c| c.side == CombatSide::Enemy && c.alive())
        .count()
        + sim.reserve_enemies.len()
}

fn is_valid_pick_target(c: &super::state::Combatant, spec: TargetPickSpec) -> bool {
    // 0x53b810 checks life state, not the action predicate overridden by Conceal.
    is_selector_roster_member(c, spec.side) && (!spec.alive_only || c.alive())
}

fn is_selector_roster_member(c: &Combatant, side: CombatSide) -> bool {
    c.side == side && !c.fled && (side == CombatSide::Player || c.alive())
}

fn resolve_pick_target(
    sim: &BattleSimulation,
    spec: TargetPickSpec,
    selected: Option<CombatantId>,
    moved_pointer_hit: Option<CombatantId>,
) -> Option<CombatantId> {
    moved_pointer_hit
        .filter(|id| {
            sim.combatant(*id)
                .is_some_and(|c| is_valid_pick_target(c, spec))
        })
        .or_else(|| {
            selected.filter(|id| {
                sim.combatant(*id)
                    .is_some_and(|c| is_selector_roster_member(c, spec.side))
            })
        })
        .or_else(|| default_pick_target(sim, spec))
}

fn default_pick_target(sim: &BattleSimulation, spec: TargetPickSpec) -> Option<CombatantId> {
    // 0x53b926 takes the first eligible entry; revive disables the alive filter.
    sim.combatants
        .iter()
        .find(|c| is_valid_pick_target(c, spec))
        .map(|c| c.id)
}

/// Maps `Pal4db.db` `TARGET` enum (`pal4_dump.exe` `0x53bba0` jump table `0x53bc78`):
/// `0` = Self, `1` = Single Ally (pick), `2` = Single Enemy (pick),
/// `3` = All Allies, `4` = All Enemies.
fn auto_target_for_code(target_code: i32) -> Option<CombatTarget> {
    match target_code {
        0 => Some(CombatTarget::SelfOnly),
        3 => Some(CombatTarget::AllAllies),
        4 => Some(CombatTarget::AllEnemies),
        _ => None,
    }
}

/// Exact 28-entry status icon table from `pal4_dump.exe` (`0x54ab80..0x54b600`,
/// `ResetCombatIcon`), indexed by `Pal4db.db::Skill.STATUS_ID - 1` (`1..=28`).
/// All sprites live in `kuang_0.imageset` (22×22). Note PAL4's native pinyin
/// sprite names: `status_id 3` (Forbidden / 禁) is `jing` and `status_id 12`
/// (ReflectMagic / 镜) is `jin`.
const PAL4_STATUS_ICON_TABLE: [&str; 28] = [
    "ding",  // 1: Bound (定)
    "feng",  // 2: Seal (封)
    "jing",  // 3: Forbidden (禁)
    "mian",  // 4: Sleep (眠)
    "luan",  // 5: Disorder (乱)
    "kuang", // 6: Mad (狂)
    "shui",  // 7: WaterPoison (水)
    "huo",   // 8: FirePoison (火)
    "lei",   // 9: ThunderPoison (雷)
    "fen",   // 10: AirPoison (风)
    "tu",    // 11: EarthPoison (土)
    "jin",   // 12: ReflectMagic (镜)
    "bi",    // 13: ImmunePhysical (壁)
    "jie",   // 14: ImmuneMagic (界)
    "ying",  // 15: Stealth / Conceal (隐)
    "ning",  // 16: Calm / MP Regen (宁)
    "bi2",   // 17: Shield (壁2)
    "sheng", // 18: Life / HP Regen (圣)
    "wu1",   // 19: CA_PHYSICAL +
    "fang1", // 20: CA_TOUGHNESS +
    "su1",   // 21: CA_SPEED +
    "yun1",  // 22: CA_LUCKY +
    "ling1", // 23: CA_WILL +
    "wu2",   // 24: CA_PHYSICAL -
    "fang2", // 25: CA_TOUGHNESS -
    "su2",   // 26: CA_SPEED -
    "yun2",  // 27: CA_LUCKY -
    "ling2", // 28: CA_WILL -
];

/// Native PAL4 status icon sprite names in `kuang_0.imageset` (all 22×22).
fn status_icon_sprite(status: &ActiveStatus) -> Option<&'static str> {
    if (1..=28).contains(&status.status_id) {
        return Some(PAL4_STATUS_ICON_TABLE[(status.status_id - 1) as usize]);
    }
    match status.kind {
        StatusKind::Bound => Some("ding"),
        StatusKind::Seal => Some("feng"),
        StatusKind::Forbidden => Some("jing"),
        StatusKind::Sleep => Some("mian"),
        StatusKind::Mad => Some("kuang"),
        StatusKind::Disorder => Some("luan"),
        StatusKind::WaterPoison => Some("shui"),
        StatusKind::FirePoison => Some("huo"),
        StatusKind::ThunderPoison => Some("lei"),
        StatusKind::AirPoison => Some("fen"),
        StatusKind::EarthPoison => Some("tu"),
        StatusKind::ImmunePhysical => Some("bi"),
        StatusKind::ImmuneMagic => Some("jie"),
        StatusKind::ReflectMagic => Some("jin"),
        StatusKind::Conceal => Some("ying"),
        StatusKind::MagicAbsorb => Some("ning"),
        StatusKind::ImmunePoison => Some("bi2"),
        StatusKind::StatMod => {
            let first_modifier = status
                .stat_deltas
                .iter()
                .map(|(key, &val)| (key.as_str(), val))
                .chain(
                    status
                        .stat_ops
                        .iter()
                        .flatten()
                        .map(|op| (op.key, op.amount)),
                )
                .min_by_key(|&(key, _)| key);
            if let Some((key, val)) = first_modifier {
                let up = val >= 0.0;
                match key {
                    "CA_PHYSICAL" => Some(if up { "wu1" } else { "wu2" }),
                    "CA_TOUGHNESS" => Some(if up { "fang1" } else { "fang2" }),
                    "CA_SPEED" => Some(if up { "su1" } else { "su2" }),
                    "CA_LUCKY" => Some(if up { "yun1" } else { "yun2" }),
                    "CA_WILL" => Some(if up { "ling1" } else { "ling2" }),
                    _ => None,
                }
            } else if (status.phys_atk_mult - 1.0).abs() > 0.01 {
                Some(if status.phys_atk_mult >= 1.0 {
                    "wu1"
                } else {
                    "wu2"
                })
            } else if (status.magic_atk_mult - 1.0).abs() > 0.01 {
                Some(if status.magic_atk_mult >= 1.0 {
                    "ling1"
                } else {
                    "ling2"
                })
            } else {
                None
            }
        }
    }
}

/// Native PAL4 role portrait tint (`pal4_dump.exe` `CombatMainWindow::updateRolePortraitTint`,
/// `0x5512c0..0x5515be`, invoked on a 0.5s timer at `0x54ed56`):
/// 1. Dead -> pure black `(0, 0, 0, 1)`.
/// 2. Elemental poison (`Water`/`Fire`/`Thunder`/`Air`/`Earth`, checked via status kind and
///    status icon `shui`/`huo`/`lei`/`fen`/`tu`) -> exact native RGB tint.
/// 3. Critical HP (`hp / max_hp <= 0.20`, `hp_state == 2`) -> 0.5s pulse alternating between
///    `(147, 145, 202)` and `(209, 206, 233)`.
/// 4. Otherwise -> untinted white `(1, 1, 1, 1)`.
fn role_portrait_tint(c: &Combatant, pulse_phase: bool) -> [f32; 4] {
    if !c.alive() {
        return [0.0, 0.0, 0.0, 1.0];
    }
    let poison_kind = c.statuses.iter().find_map(|st| match st.kind {
        StatusKind::WaterPoison => Some(1),
        StatusKind::FirePoison => Some(2),
        StatusKind::ThunderPoison => Some(3),
        StatusKind::AirPoison => Some(4),
        StatusKind::EarthPoison => Some(5),
        _ => match status_icon_sprite(st) {
            Some("shui") => Some(1),
            Some("huo") => Some(2),
            Some("lei") => Some(3),
            Some("fen") => Some(4),
            Some("tu") => Some(5),
            _ => None,
        },
    });
    if let Some(poison) = poison_kind {
        return match poison {
            1 => [107.0 / 255.0, 145.0 / 255.0, 235.0 / 255.0, 1.0],
            2 => [230.0 / 255.0, 130.0 / 255.0, 100.0 / 255.0, 1.0],
            3 => [205.0 / 255.0, 150.0 / 255.0, 230.0 / 255.0, 1.0],
            4 => [161.0 / 255.0, 210.0 / 255.0, 144.0 / 255.0, 1.0],
            _ => [200.0 / 255.0, 144.0 / 255.0, 64.0 / 255.0, 1.0],
        };
    }
    if c.hp_state() == HpState::Critical {
        return if pulse_phase {
            [209.0 / 255.0, 206.0 / 255.0, 233.0 / 255.0, 1.0]
        } else {
            [147.0 / 255.0, 145.0 / 255.0, 202.0 / 255.0, 1.0]
        };
    }
    [1.0, 1.0, 1.0, 1.0]
}

/// Native PAL4 victory grade stamp sprites in `zi_0.imageset`.
fn grade_sprite_name(grade: CombatGrade) -> (&'static str, &'static str) {
    match grade {
        CombatGrade::Special => ("tedeng", "tedeng2"),
        CombatGrade::First => ("yideng", "yideng2"),
        CombatGrade::Second => ("erdeng", "erdeng2"),
        CombatGrade::Third => ("sandeng", "sandeng2"),
        CombatGrade::Fourth => ("sideng", "sideng"),
    }
}

impl<'a> PreparedCombatFrame<'a> {
    fn push_selector(
        &mut self,
        kind: CombatSelectorKind,
        header: PreparedSelectorHeader<'a>,
        list: PreparedCombatList<'a>,
        description: Option<(ScreenRect, &str)>,
    ) {
        self.layers.push(CombatLayer::SelectorHeader(kind, header));
        self.layers.push(CombatLayer::SelectorList(kind, list));
        if let Some(description) =
            description.and_then(|(rect, text)| PreparedCombatDescription::prepare(rect, text))
        {
            self.layers
                .push(CombatLayer::SelectorDescription(kind, description));
        }
    }
}

struct PreparedCombatDescription {
    tree: UiTree,
    frame: UiTreeFrame,
    lines: Vec<String>,
}

impl PreparedCombatDescription {
    const LINE_HEIGHT: f32 = 16.;

    fn prepare(rect: ScreenRect, text: &str) -> Option<Self> {
        let max_w = (rect.w - 12.).max(40.);
        let max_h = (rect.h - 6.).max(Self::LINE_HEIGHT);
        let max_lines = (max_h / Self::LINE_HEIGHT).floor() as usize;
        let mut lines = Vec::new();
        for raw_line in text.split('\n') {
            let mut line = String::new();
            let mut width = 0.;
            for ch in raw_line.chars() {
                let advance = small_text_advance(ch);
                if !line.is_empty() && width + advance > max_w {
                    lines.push(std::mem::take(&mut line));
                    width = 0.;
                    if lines.len() >= max_lines {
                        break;
                    }
                }
                line.push(ch);
                width += advance;
            }
            if !line.is_empty() && lines.len() < max_lines {
                lines.push(line);
            }
            if lines.len() >= max_lines {
                break;
            }
        }
        if lines.is_empty() {
            return None;
        }
        let mut node = UiNode::new(
            0,
            "EditDescription",
            UiRect::new(rect.x, rect.y, rect.w, rect.h),
            ControlKind::Static,
        );
        node.custom_paint = true;
        let tree = UiTree::from_roots(vec![node]);
        let frame = tree.artwork_frame([0.; 2], 1., None, None);
        Some(Self { tree, frame, lines })
    }

    fn paint(&self, ui: &ComRc<IUiHost>) {
        self.tree.paint_frame_with(ui, &self.frame, &|_, ctx| {
            for (i, line) in self.lines.iter().enumerate() {
                ui.text_at_small(
                    ctx.bounds.x + 6.,
                    ctx.bounds.y + 4. + i as f32 * Self::LINE_HEIGHT,
                    0.10,
                    0.16,
                    0.24,
                    0.95,
                    line,
                );
            }
        });
    }
}

fn small_text_advance(ch: char) -> f32 {
    if ch.is_ascii() { 7.2 } else { 13.5 }
}

fn estimate_small_text_width(text: &str) -> f32 {
    text.chars().map(small_text_advance).sum()
}

enum CombatListPaint<'a> {
    Empty(&'a str),
    Separator,
    NativeRow {
        left: String,
        right: String,
        right_width: f32,
    },
    FlatRow(String),
    FlatButton {
        label: std::borrow::Cow<'a, str>,
        enabled: bool,
        hovered: bool,
        selected: bool,
    },
    NativeTrack,
    Fill([f32; 4]),
}

struct PreparedNativeListControls {
    tree: Rc<UiTree>,
    frame: UiTreeFrame,
}

impl PreparedNativeListControls {
    fn paint(&self, ui: &ComRc<IUiHost>, chrome: &ListChrome) {
        self.tree.paint_frame_with(ui, &self.frame, &|_, ctx| {
            let rect = Rect {
                x: ctx.bounds.x,
                y: ctx.bounds.y,
                w: ctx.bounds.width,
                h: ctx.bounds.height,
            };
            if ctx.id == LIST_THUMB {
                chrome.draw_thumb(ui, rect, 4., ctx.hovered, 0., 0., 1.);
            } else {
                let art = if ctx.id == LIST_DOWN {
                    &chrome.down
                } else {
                    &chrome.up
                };
                let state = if ctx.hovered && ctx.pressed {
                    2
                } else {
                    usize::from(ctx.hovered)
                };
                art[state].draw(ui, rect, 0., 0., 1.);
            }
        });
    }
}

struct PreparedCombatList<'a> {
    tree: UiTree,
    frame: UiTreeFrame,
    paints: Vec<CombatListPaint<'a>>,
    chrome: Option<&'a ListChrome>,
    native_controls: Option<PreparedNativeListControls>,
    #[cfg(feature = "agent")]
    first_row: usize,
}

impl PreparedCombatList<'_> {
    fn inspect(&self, _inspection: &mut CombatInspection<'_>, _kind: CombatSelectorKind) {
        #[cfg(feature = "agent")]
        if let Some(collector) = &mut _inspection.collector {
            use radiance::ui::UiTreeInspection;

            let mut rows = self.first_row..;
            collector.add_screen_tree(
                "selector_list",
                UiTreeInspection::from_frame(_kind.tree_owner(0), &self.tree, &self.frame),
                |node| node.binding_key.map(|_| rows.next().unwrap() as i32),
            );
            if let Some(controls) = &self.native_controls {
                collector.add_screen_tree(
                    "selector_list",
                    UiTreeInspection::from_frame(
                        _kind.tree_owner(1),
                        &controls.tree,
                        &controls.frame,
                    ),
                    |_| None,
                );
            }
        }
    }

    fn paint(&self, ui: &ComRc<IUiHost>) {
        let painter = NativePainter::new(ui, [0.; 2], 1.);
        self.tree.paint_frame_with(ui, &self.frame, &|_, ctx| {
            let UiRect {
                x,
                y,
                width: w,
                height: h,
            } = ctx.bounds;
            let rect = Rect { x, y, w, h };
            match &self.paints[ctx.id as usize] {
                CombatListPaint::Empty(label) => {
                    ui.text_at_small(x + 6., y + 14., 0.12, 0.18, 0.26, 0.95, label);
                }
                CombatListPaint::Separator => painter.sprite(&self.chrome.unwrap().row_sep, rect),
                CombatListPaint::NativeRow {
                    left,
                    right,
                    right_width,
                } => {
                    let state = self
                        .frame
                        .root_control_state(&self.tree.roots()[ctx.id as usize]);
                    self.chrome.unwrap().paint_brushes(
                        painter,
                        rect,
                        state.selected,
                        ctx.hovered,
                        false,
                    );
                    let [r, g, b, a] = if ctx.enabled {
                        [0.06, 0.11, 0.18, 1.]
                    } else {
                        [0.42, 0.48, 0.55, 0.88]
                    };
                    ui.text_at_small(x + 8., y + 4., r, g, b, a, left);
                    if !right.is_empty() {
                        let rx = (x + w - right_width - 10.).max(x + w * 0.56);
                        ui.text_at_small(rx, y + 4., r, g, b, a, right);
                    }
                }
                CombatListPaint::FlatRow(label) => {
                    let state = self
                        .frame
                        .root_control_state(&self.tree.roots()[ctx.id as usize]);
                    paint_flat_button(
                        ui,
                        ctx.bounds,
                        label,
                        ctx.enabled,
                        ctx.hovered,
                        state.selected,
                    );
                }
                CombatListPaint::FlatButton {
                    label,
                    enabled,
                    hovered,
                    selected,
                } => {
                    paint_flat_button(ui, ctx.bounds, label, *enabled, *hovered, *selected);
                }
                CombatListPaint::NativeTrack => {
                    self.chrome.unwrap().track.draw(ui, rect, 0., 0., 1.)
                }
                CombatListPaint::Fill([r, g, b, a]) => {
                    ui.fill_rect(x, y, x + w, y + h, *r, *g, *b, *a);
                }
            }
        });
        if let (Some(controls), Some(chrome)) = (&self.native_controls, self.chrome) {
            controls.paint(ui, chrome);
        }
    }
}

fn build_combat_list<'a>(
    chrome: Option<&'a ListChrome>,
    _first_row: usize,
    compose: impl FnOnce(&mut Vec<UiNode>, &mut Vec<CombatListPaint<'a>>) -> Option<u32>,
) -> PreparedCombatList<'a> {
    let mut nodes = Vec::new();
    let mut paints = Vec::new();
    let hover_row = compose(&mut nodes, &mut paints);
    let tree = UiTree::from_roots(nodes);
    let mut frame = tree.artwork_frame([0.; 2], 1., hover_row, None);
    if let Some(id) = hover_row {
        // The native cursor can rest on a disabled row without activating it.
        frame = frame.with_visual_hover(id, true);
    }
    PreparedCombatList {
        tree,
        frame,
        paints,
        chrome,
        native_controls: None,
        #[cfg(feature = "agent")]
        first_row: _first_row,
    }
}

fn combat_list_node(index: usize, rect: Rect) -> UiNode {
    let mut node = UiNode::new(
        index as u32,
        "Combat list artwork",
        UiRect::new(rect.x, rect.y, rect.w, rect.h),
        ControlKind::Static,
    );
    node.custom_paint = true;
    node
}

#[allow(clippy::too_many_arguments)]
fn prepare_scrollable_list<'a>(
    ui: &ComRc<IUiHost>,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    items: &[(i32, &str, &str, bool)],
    actor_id: CombatantId,
    scroll: &mut usize,
    selected: &mut usize,
    nav_delta: i32,
    kb_confirm: bool,
    pointer: UiPointer,
    chrome: Option<&'a ListChrome>,
    cursor: &mut CombatListCursor,
    pointer_moved: bool,
    empty_label: &'a str,
) -> (PreparedCombatList<'a>, Option<usize>, Option<usize>) {
    if items.is_empty() {
        *scroll = 0;
        *selected = 0;
        *cursor = CombatListCursor::default();
        let frame = build_combat_list(chrome, 0, |nodes, paints| {
            nodes.push(combat_list_node(0, Rect { x, y, w, h }));
            paints.push(CombatListPaint::Empty(empty_label));
            None
        });
        return (frame, None, None);
    }
    let row_h = 22.0;
    let row_step = 24.0;
    let visible = ((h / row_step).floor() as usize).max(1);
    let max_scroll = items.len().saturating_sub(visible);
    if *scroll > max_scroll {
        *scroll = max_scroll;
    }
    if chrome.is_some() {
        cursor.hover = cursor.hover.min(items.len() - 1);
        cursor.selected = cursor.selected.filter(|&idx| idx < items.len());
        let next = cursor
            .hover
            .saturating_add_signed(nav_delta as isize)
            .min(items.len() - 1);
        if next != cursor.hover {
            cursor.hover = next;
            *scroll = (*scroll).clamp((next + 1).saturating_sub(visible), next);
        }
    } else {
        step_submenu_selection(selected, scroll, items.len(), visible, nav_delta);
    }

    let UiPointer {
        x: mx,
        y: my,
        clicked,
        wheel,
        ..
    } = pointer;
    // Mouse-wheel scrolling when pointer is over the list region.
    let over_list = mx >= x && mx <= x + w && my >= y && my <= y + h;
    if over_list && max_scroll > 0 {
        if wheel > 0.1 {
            *scroll = scroll.saturating_sub(1);
        } else if wheel < -0.1 {
            *scroll = (*scroll + 1).min(max_scroll);
        }
    }

    let need_bar = max_scroll > 0;
    let bar_w = if need_bar { 18.0 } else { 0.0 };
    let item_w = (w - bar_w - if need_bar { 4.0 } else { 0.0 }).max(40.0);

    let mut picked = None;
    let mut hovered = None;
    let first = *scroll;
    let end = (first + visible).min(items.len());
    let up = Rect {
        x: x + w - bar_w,
        y,
        w: bar_w,
        h: 18.0,
    };
    let down_button = Rect {
        y: y + h - up.h,
        ..up
    };
    let thumb_rect = |track: Rect, scroll| {
        let thumb_h = (track.h * (visible as f32 / items.len() as f32)).clamp(12., track.h);
        Rect {
            y: track.y + (track.h - thumb_h) * (scroll as f32 / max_scroll as f32),
            h: thumb_h,
            ..track
        }
    };
    let native_track = Rect {
        y: y + up.h,
        h: h - 2. * up.h,
        ..up
    };
    let native_controls = if chrome.is_some() {
        let body = Rect { x, y, w: item_w, h };
        let tree = Rc::make_mut(&mut cursor.controls);
        for (node, (rect, visible)) in tree.roots_mut().iter_mut().zip([
            (body, true),
            (up, need_bar),
            (down_button, need_bar),
            (Rect::default(), false),
        ]) {
            node.rect = UiRect::new(rect.x, rect.y, rect.w, rect.h);
            node.visible = visible;
        }
        let hit = tree.roots()[0]
            .rect
            .contains(mx, my)
            .then(|| first + ((my - y) / row_step) as usize)
            .filter(|&idx| idx < end);
        if pointer_moved && let Some(idx) = hit {
            cursor.hover = idx;
        }
        let (frame, events) = tree.update_frame(ui, [0.; 2], [1.; 2], pointer, None);
        let mut released = false;
        for event in events {
            match event {
                UiEvent::Pressed { id: LIST_BODY, .. } => cursor.selected = hit,
                UiEvent::Pressed { id: LIST_UP, .. } => *scroll = scroll.saturating_sub(1),
                UiEvent::Pressed { id: LIST_DOWN, .. } => *scroll = (*scroll + 1).min(max_scroll),
                UiEvent::Clicked { id: LIST_BODY, .. } => released = true,
                _ => {}
            }
        }
        hovered = Some(cursor.hover);
        // The native click confirms the hover cursor, not the selected row on mouse-down.
        if (kb_confirm || released) && items[cursor.hover].3 {
            picked = hovered;
        }
        // An arrow press updates the thumb now; row bindings still use `first`.
        let thumb_hovered = if need_bar {
            let rect = thumb_rect(native_track, *scroll);
            let thumb = &mut tree.roots_mut()[LIST_THUMB as usize];
            thumb.rect = UiRect::new(rect.x, rect.y, rect.w, rect.h);
            thumb.visible = true;
            rect.contains(mx, my)
        } else {
            false
        };
        Some(PreparedNativeListControls {
            tree: cursor.controls.clone(),
            frame: frame.with_visual_hover(LIST_THUMB, thumb_hovered),
        })
    } else {
        None
    };
    let row_rect = |idx| Rect {
        x,
        y: y + (idx - first) as f32 * row_step,
        w: item_w,
        h: row_h,
    };
    let fallback_hit = |Rect { x, y, w, h }| ScreenRect { x, y, w, h }.contains(mx, my);
    let mut frame = build_combat_list(chrome, first, |nodes, paints| {
        fn push<'a>(
            nodes: &mut Vec<UiNode>,
            paints: &mut Vec<CombatListPaint<'a>>,
            rect: Rect,
            paint: CombatListPaint<'a>,
        ) {
            nodes.push(combat_list_node(nodes.len(), rect));
            paints.push(paint);
        }
        if chrome.is_some() {
            for idx in first..end {
                let row = row_rect(idx);
                push(
                    nodes,
                    paints,
                    Rect {
                        y: row.y + row_h,
                        h: row_step - row_h,
                        ..row
                    },
                    CombatListPaint::Separator,
                );
            }
        }
        let mut hover_row = None;
        for idx in first..end {
            let (id, left, right, enabled) = items[idx];
            let mut row = combat_list_node(nodes.len(), row_rect(idx));
            row.name = left.into();
            row.enabled = enabled;
            row.set_binding_key(Some((u64::from(actor_id) << 32) | u64::from(id as u32)));
            let (over, is_selected);
            let paint = if chrome.is_some() {
                over = cursor.hover == idx;
                is_selected = cursor.selected == Some(idx);
                CombatListPaint::NativeRow {
                    left: left.to_owned(),
                    right: right.to_owned(),
                    right_width: estimate_small_text_width(right),
                }
            } else {
                let hit = inclusive_pointer_over(pointer, row.rect);
                if hit {
                    hovered = Some(idx);
                    *selected = idx;
                    if clicked && enabled {
                        picked = Some(idx);
                    }
                }
                over = hit;
                is_selected = *selected == idx;
                CombatListPaint::FlatRow(if right.is_empty() {
                    left.to_owned()
                } else {
                    format!("{left} ({right})")
                })
            };
            row.kind = ControlKind::Button {
                hover_sound: None,
                click_sound: None,
                selected: is_selected,
            };
            if over {
                hover_row = Some(row.id);
            }
            nodes.push(row);
            paints.push(paint);
        }
        if chrome.is_none()
            && picked.is_none()
            && kb_confirm
            && items.get(*selected).is_some_and(|row| row.3)
        {
            picked = Some(*selected);
        }
        if need_bar {
            if chrome.is_some() {
                push(nodes, paints, native_track, CombatListPaint::NativeTrack);
            } else {
                let track = Rect {
                    x: up.x + 3.,
                    y: y + up.h + 2.,
                    w: bar_w - 6.,
                    h: (h - 2. * up.h - 4.).max(12.),
                };
                for (down, rect) in [(false, up), (true, down_button)] {
                    let enabled = if down {
                        *scroll < max_scroll
                    } else {
                        *scroll > 0
                    };
                    let hovered = enabled && fallback_hit(rect);
                    if clicked && hovered {
                        *scroll = if down {
                            (*scroll + 1).min(max_scroll)
                        } else {
                            scroll.saturating_sub(1)
                        };
                    }
                    push(
                        nodes,
                        paints,
                        rect,
                        CombatListPaint::FlatButton {
                            label: if down { "▼" } else { "▲" }.into(),
                            enabled,
                            hovered,
                            selected: false,
                        },
                    );
                }
                push(
                    nodes,
                    paints,
                    track,
                    CombatListPaint::Fill([0.12, 0.15, 0.22, 0.85]),
                );
                push(
                    nodes,
                    paints,
                    Rect {
                        x: up.x + 2.,
                        w: bar_w - 4.,
                        ..thumb_rect(track, *scroll)
                    },
                    CombatListPaint::Fill([0.56, 0.72, 0.88, 0.92]),
                );
            }
        }
        hover_row
    });
    frame.native_controls = native_controls;
    (frame, picked, hovered)
}

fn short_status(kind: StatusKind) -> &'static str {
    match kind {
        StatusKind::Bound => "[定]",
        StatusKind::Seal => "[封]",
        StatusKind::Forbidden => "[禁]",
        StatusKind::Sleep => "[眠]",
        StatusKind::Mad => "[狂]",
        StatusKind::Disorder => "[乱]",
        StatusKind::WaterPoison => "[水毒]",
        StatusKind::FirePoison => "[火毒]",
        StatusKind::ThunderPoison => "[雷毒]",
        StatusKind::AirPoison => "[风毒]",
        StatusKind::EarthPoison => "[土毒]",
        StatusKind::ImmunePhysical => "[物免]",
        StatusKind::ImmuneMagic => "[法免]",
        StatusKind::ReflectMagic => "[反弹]",
        StatusKind::Conceal => "[隐]",
        StatusKind::MagicAbsorb => "[宁]",
        StatusKind::ImmunePoison => "[辟]",
        StatusKind::StatMod => "[增减]",
    }
}

#[cfg(test)]
mod tests {
    use super::super::cegui_layouts::{draw_layout_filtered, draw_named_widget};

    #[test]
    fn retained_ui_acceptance_pal4_replays_the_outgoing_command_after_battle_changes() {
        use crate::openpal4::object_blend::tests::eft_fixture_loader;
        use radiance_scripting::services::ui_host_recording::{RecordingUiHost, UiCall};

        let (recording, ui) = RecordingUiHost::create();
        let take = || std::mem::take(&mut *recording.calls.borrow_mut());
        let mut sim = party_test_sim();
        sim.phase = BattlePhase::AwaitingPlayerCommand(0);
        let loader = eft_fixture_loader(MiniFs::new(false));
        let mut pres = CombatPresentation::build(&sim, loader.clone(), loader.audio_engine());
        pres.screen_flash = Some(([1., 0., 0., 1.], 0.125));
        pres.entry_fade = 0.03;
        pres.action_banner = Some(("Before".into(), 1.));
        let state = Pal4PersistentState::new("combat-frame-test".into());
        let mut hud = CombatHudInput::default();
        let assets = CombatHudAssets::default();
        let input = CombatFrameInput {
            viewport: [800., 600.],
            pointer: UiPointer::new([118., 516.], true, true),
            cancel: false,
        };
        let (frame, commands) = prepare_combat_frame(
            &ui,
            &sim,
            &pres,
            &state,
            None,
            false,
            0.,
            Some(0.),
            &assets,
            &mut hud,
            input,
        );
        assert!(matches!(
            commands.action,
            Some(CombatUiAction::SubmitCommand(0, CombatCommand::Defend))
        ));
        assert!(commands.widget_sounds.is_empty());
        assert!(
            take().is_empty(),
            "preparation must not submit any draw calls"
        );
        frame.paint(&ui);
        let recorded = take();
        let text = |calls: &[UiCall], label| {
            calls
                .iter()
                .position(|call| matches!(call, UiCall::TextAt { s, .. } if s == label))
        };
        let banner = text(&recorded, "Before").unwrap();
        let title = text(&recorded, "Raven 的行动").unwrap();
        let defend = text(&recorded, "防御 [D]").unwrap();
        assert!(banner < title && title < defend);
        assert!(text(&recorded, "速战 [Q]").is_none());
        assert!(matches!(recorded.first(), Some(UiCall::FillRect { .. })));

        hud.set_submenu(CommandSubmenu::Stunt);
        let (outgoing, commands) = prepare_combat_frame(
            &ui,
            &sim,
            &pres,
            &state,
            None,
            false,
            0.,
            None,
            &assets,
            &mut hud,
            CombatFrameInput {
                pointer: UiPointer::new([210., 396.], true, true),
                ..input
            },
        );
        assert!(commands.action.is_none());
        assert_eq!(hud.submenu, CommandSubmenu::Root);
        assert!(matches!(outgoing.modal, Some(CombatModal::Stunt)));
        outgoing.paint(&ui);
        let outgoing_calls = take();
        assert!(text(&outgoing_calls, "选择特技").is_some());
        assert!(text(&outgoing_calls, "返回").is_some());
        assert!(text(&outgoing_calls, "没有可用特技").is_none());
        assert!(text(&outgoing_calls, "Raven 的行动").is_none());

        sim.combatants[0].name = "After".into();
        sim.phase = BattlePhase::AtbRunning;
        pres.elapsed = 5.;
        pres.screen_flash = None;
        pres.entry_fade = 0.;
        pres.action_banner = None;
        let settlement = settlement_fixture();
        let (next, commands) = prepare_combat_frame(
            &ui,
            &sim,
            &pres,
            &state,
            Some(&settlement),
            true,
            1.,
            None,
            &assets,
            &mut hud,
            CombatFrameInput {
                viewport: [1024., 768.],
                pointer: UiPointer::disabled(),
                cancel: false,
            },
        );
        assert!(commands.action.is_none());
        next.paint(&ui);
        assert_ne!(take(), recorded);
        frame.paint(&ui);
        assert_eq!(take(), recorded);
        assert_eq!(pres.elapsed, 5.);
        assert!(matches!(sim.phase, BattlePhase::AtbRunning));
    }

    #[test]
    fn retained_ui_acceptance_pal4_dialogue_owns_activation_over_the_console() {
        use crate::openpal4::object_blend::tests::eft_fixture_loader;
        use radiance_scripting::services::ui_host_recording::RecordingUiHost;

        let (_, ui) = RecordingUiHost::create();
        let mut sim = party_test_sim();
        sim.phase = BattlePhase::AwaitingPlayerCommand(0);
        sim.active_dialogue = Some(("Speaker".into(), "Sample".into()));
        let loader = eft_fixture_loader(MiniFs::new(false));
        let mut pres = CombatPresentation::build(&sim, loader.clone(), loader.audio_engine());
        pres.entry_fade = 0.;
        let state = Pal4PersistentState::new("combat-modal-test".into());
        let mut hud = CombatHudInput::default();
        let assets = CombatHudAssets::default();

        for (pos, dismisses) in [([118., 516.], false), ([560., 430.], true)] {
            let input = CombatFrameInput {
                viewport: [800., 600.],
                pointer: UiPointer::new(pos, true, true),
                cancel: false,
            };
            let (frame, commands) = prepare_combat_frame(
                &ui, &sim, &pres, &state, None, false, 0., None, &assets, &mut hud, input,
            );
            assert!(matches!(frame.modal, Some(CombatModal::Dialogue)));
            assert!(
                frame
                    .layers
                    .iter()
                    .any(|layer| matches!(layer, CombatLayer::FallbackConsole(_)))
            );
            assert!(matches!(
                frame.layers.last(),
                Some(CombatLayer::Overlay("dialogue", _))
            ));
            if dismisses {
                assert!(matches!(
                    commands.action,
                    Some(CombatUiAction::DismissDialogue)
                ));
            } else {
                assert!(
                    commands.action.is_none(),
                    "Defend must not receive the click behind dialogue"
                );
            }
            assert_eq!(hud.submenu, CommandSubmenu::Root);
        }
    }

    #[cfg(feature = "agent")]
    #[test]
    #[ignore = "requires original PAL4 UI assets; set PAL4_ASSET_ROOT"]
    fn retained_ui_acceptance_pal4_stock_selector_replays_and_inspects_across_turns() {
        use crate::openpal4::agent_ui_inspection::{AgentUiInspection, COMBAT_TAB};
        use crate::openpal4::object_blend::tests::eft_fixture_loader;
        use crate::openpal4::platforms::tests::UnrenderedFactory;
        use agent_server::{AgentCommand, AgentResponse, protocol::UiHighlightParams};
        use radiance_scripting::services::ui_host_recording::{RecordingUiHost, UiCall};

        let vfs = packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
        let cache = Rc::new(RefCell::new(ImguiTextureCache::new(Rc::new(
            UnrenderedFactory(false),
        ))));
        let layouts = CombatCeguiLayouts::load(&vfs, cache);
        let magic = layouts.magic_select.as_ref().unwrap();
        let list = find_window_rect(magic, "List", 800., 600.).expect("stock Magic list");
        let return_button = find_window_rect(magic, "anniu-shu", 800., 600.).unwrap();
        let assets = CombatHudAssets {
            layouts: Some(layouts),
            ..Default::default()
        };
        let mut sim = party_test_sim();
        sim.phase = BattlePhase::AwaitingPlayerCommand(0);
        let spells = 100..132;
        let mut gameplay = GameplayCatalog::default();
        for id in spells.clone() {
            gameplay.magics.insert(
                id,
                MagicDefinition {
                    id,
                    name: format!("Spell {id}"),
                    description: format!("Description {id}"),
                    prop: String::new(),
                    element: 0,
                    need_total_used_point: 0,
                    need_point: 0,
                    parent_magic: 0,
                    attached_skill: 0,
                    consumed_mp: 10,
                    target: 0,
                    ai_cmd_type: 1,
                },
            );
        }
        sim.gameplay = Rc::new(gameplay);
        sim.combatants[0].magics = spells.collect();
        sim.combatants[0].mp = 0;
        let mut next = sim.combatants[0].clone();
        next.id = 1;
        next.role_slot = Some(1);
        next.name = "Next actor".into();
        next.mp = 50;
        sim.combatants.push(next);

        let loader = eft_fixture_loader(MiniFs::new(false));
        let mut pres = CombatPresentation::build(&sim, loader.clone(), loader.audio_engine());
        pres.entry_fade = 0.;
        assert!(!pres.is_action_busy());
        let state = Pal4PersistentState::new("stock-combat-selector-acceptance".into());
        let (recording, ui) = RecordingUiHost::create();
        let take = || std::mem::take(&mut *recording.calls.borrow_mut());
        let mut agent = AgentUiInspection::default();
        let mut hud = CombatHudInput::default();
        let prepare = |sim: &BattleSimulation, hud: &mut CombatHudInput, pointer| {
            let (frame, commands) = prepare_combat_frame(
                &ui,
                sim,
                &pres,
                &state,
                None,
                false,
                0.,
                None,
                &assets,
                hud,
                CombatFrameInput {
                    viewport: [800., 600.],
                    pointer,
                    cancel: false,
                },
            );
            assert!(commands.action.is_none());
            assert!(commands.widget_sounds.is_empty());
            frame
        };
        let collect = |frame: &PreparedCombatFrame<'_>, agent: &mut AgentUiInspection, enabled| {
            let mut inspection = CombatInspection::new(&ui, enabled);
            if enabled {
                frame.inspect(&mut inspection);
            }
            inspection.publish(agent);
        };
        let publish = |frame: &PreparedCombatFrame<'_>, agent: &mut AgentUiInspection| {
            collect(frame, agent, true);
            let AgentResponse::UiInspection(snapshot) =
                agent.dispatch(AgentCommand::InspectUi, COMBAT_TAB, false, false)
            else {
                panic!("expected combat inspection");
            };
            snapshot
        };
        let first_row = |snapshot: &serde_json::Value| {
            snapshot["nodes"]
                .as_array()
                .unwrap()
                .iter()
                .find(|node| node["layer"] == "selector_list" && !node["row_index"].is_null())
                .expect("visible selector row")
                .clone()
        };
        let highlight = |node: &serde_json::Value, agent: &mut AgentUiInspection| {
            assert!(matches!(
                agent.dispatch(
                    AgentCommand::HighlightUi(UiHighlightParams::Set {
                        layer: node["layer"].as_str().unwrap().into(),
                        id: node["id"].as_u64().unwrap() as u32,
                        tree_index: Some(node["tree_index"].as_u64().unwrap() as usize),
                    }),
                    COMBAT_TAB,
                    false,
                    false,
                ),
                AgentResponse::Ok
            ));
        };

        hud.reset_for_actor(Some(0));
        hud.set_submenu(CommandSubmenu::Magic);
        let body = [list.x + list.w / 2., list.y + 8.];
        assert!(
            !return_button.contains(body[0], body[1]),
            "{return_button:?}"
        );
        prepare(&sim, &mut hud, UiPointer::new(body, true, true));
        assert_eq!(hud.submenu, CommandSubmenu::Magic, "press at {body:?}");
        let held = prepare(&sim, &mut hud, UiPointer::new(body, false, false));
        assert_eq!(hud.submenu, CommandSubmenu::Magic);
        assert!(take().is_empty());
        held.paint(&ui);
        let expected = take();
        assert!(
            expected
                .iter()
                .any(|call| matches!(call, UiCall::TextAt { s, .. } if s == "Spell 100"))
        );
        let snapshot = publish(&held, &mut agent);
        assert_eq!(snapshot["active_modal"], "magic");
        held.paint(&ui);
        collect(&held, &mut agent, true);
        assert_eq!(
            take(),
            expected,
            "inspection alone must not change submissions"
        );
        let first = first_row(&snapshot);
        assert_eq!(first["row_index"], 0);
        assert_eq!(first["enabled"], false);
        assert_eq!(first["hovered"], true);
        assert_eq!(first["selected"], true);
        highlight(&first, &mut agent);
        held.paint(&ui);
        collect(&held, &mut agent, true);
        let outlined = take();
        assert_eq!(&outlined[..expected.len()], expected);
        let [x, y, w, h] = std::array::from_fn(|i| first["bounds"][i].as_f64().unwrap() as f32);
        let (right, bottom) = (x + w, y + h);
        let t = 3.0_f32.min(w.min(h) * 0.5);
        let outline = [
            [x, y, right, y + t],
            [x, bottom - t, right, bottom],
            [x, y + t, x + t, bottom - t],
            [right - t, y + t, right, bottom - t],
        ]
        .map(|[x0, y0, x1, y1]| UiCall::FillRect {
            x0,
            y0,
            x1,
            y1,
            r: 1.,
            g: 0.2,
            b: 0.8,
            a: 1.,
        });
        assert_eq!(&outlined[expected.len()..], &outline);

        if std::env::var_os("PAL4_UI_PROFILE").is_some_and(|v| v == "1") {
            use std::{hint::black_box, time::Instant};

            let measure = |label: &str, work: &mut dyn FnMut()| {
                const FRAMES: u128 = 256;
                let mut batches = std::array::from_fn::<_, 7, _>(|_| {
                    let start = Instant::now();
                    for _ in 0..FRAMES {
                        work();
                    }
                    start.elapsed().as_nanos() / FRAMES
                });
                batches.sort_unstable();
                println!("PAL4_UI_PROFILE,{label},{} ns/frame", batches[3]);
            };
            let mut idle_hud = CombatHudInput::default();
            idle_hud.reset_for_actor(Some(0));
            idle_hud.set_submenu(CommandSubmenu::Magic);
            for _ in 0..64 {
                black_box(prepare(&sim, &mut idle_hud, UiPointer::disabled()));
            }
            measure("magic_prepare", &mut || {
                black_box(prepare(&sim, &mut idle_hud, UiPointer::disabled()));
            });
            for (label, enabled, highlighted) in [
                ("magic_paint_off", false, false),
                ("magic_paint_on", true, false),
                ("magic_paint_highlight", true, true),
            ] {
                let mut probe = AgentUiInspection::default();
                if highlighted {
                    collect(&held, &mut probe, true);
                    highlight(&first, &mut probe);
                }
                let mut work = || {
                    held.paint(&ui);
                    collect(&held, &mut probe, enabled);
                    recording.calls.borrow_mut().clear();
                };
                for _ in 0..64 {
                    work();
                }
                measure(label, &mut work);
            }
            recording.calls.borrow_mut().clear();
        }

        let scrolled = prepare(
            &sim,
            &mut hud,
            UiPointer {
                wheel: -1.,
                ..UiPointer::new(body, false, false)
            },
        );
        let scrolled_row = first_row(&publish(&scrolled, &mut agent));
        assert_eq!(scrolled_row["row_index"], 1);
        assert_eq!(scrolled_row["bounds"], first["bounds"]);
        assert_ne!(scrolled_row["binding_key_text"], first["binding_key_text"]);
        assert!(
            take().is_empty(),
            "a rebound row must not inherit the highlight"
        );
        highlight(&scrolled_row, &mut agent);
        publish(&scrolled, &mut agent);
        assert!(!take().is_empty());

        sim.phase = BattlePhase::AwaitingPlayerCommand(1);
        let handoff = prepare(&sim, &mut hud, UiPointer::disabled());
        let snapshot = publish(&handoff, &mut agent);
        assert!(snapshot["active_modal"].is_null());
        assert!(
            !snapshot["nodes"]
                .as_array()
                .unwrap()
                .iter()
                .any(|node| node["layer"] == "selector_list")
        );
        assert_eq!(hud.submenu, CommandSubmenu::Root);
        assert!(take().is_empty());

        hud.set_submenu(CommandSubmenu::Magic);
        let reopened = prepare(&sim, &mut hud, UiPointer::disabled());
        let replacement = first_row(&publish(&reopened, &mut agent));
        assert_eq!(replacement["row_index"], 0);
        assert_eq!(replacement["enabled"], true);
        assert_ne!(replacement["binding_key_text"], first["binding_key_text"]);
        assert!(take().is_empty());

        let overlap = [list.x + 10., list.y + 8.];
        assert!(return_button.contains(overlap[0], overlap[1]));
        let closing = prepare(&sim, &mut hud, UiPointer::new(overlap, true, true));
        assert_eq!(hud.submenu, CommandSubmenu::Root);
        let snapshot = publish(&closing, &mut agent);
        assert_eq!(snapshot["active_modal"], "magic");
        assert!(
            !snapshot["nodes"].as_array().unwrap().iter().any(|node| {
                matches!(
                    node["layer"].as_str(),
                    Some("selector_list" | "selector_tabs" | "commands")
                )
            }),
            "Return owns the overlapping click and paints only the outgoing selector chrome"
        );
        assert!(take().is_empty());

        held.paint(&ui);
        assert_eq!(take(), expected);
        assert_eq!(first_row(&publish(&held, &mut agent)), first);
        assert!(
            take().is_empty(),
            "replaying the old frame must not restore a cleared highlight"
        );

        let tab = |snapshot: &serde_json::Value, name| {
            snapshot["nodes"]
                .as_array()
                .unwrap()
                .iter()
                .find(|node| node["layer"] == "selector_tabs" && node["name"] == name)
                .unwrap()
                .clone()
        };
        hud.set_submenu(CommandSubmenu::Magic);
        let magic = prepare(&sim, &mut hud, UiPointer::disabled());
        let water = tab(&publish(&magic, &mut agent), "BtnWater");
        highlight(&water, &mut agent);
        publish(&magic, &mut agent);
        assert!(!take().is_empty(), "the same tab keeps its highlight");

        hud.set_submenu(CommandSubmenu::Item);
        let item = prepare(&sim, &mut hud, UiPointer::disabled());
        let snapshot = publish(&item, &mut agent);
        assert_eq!(snapshot["active_modal"], "item");
        let cure = tab(&snapshot, "BtnCure");
        assert_eq!(water["id"], cure["id"]);
        assert_eq!(water["tree_index"], cure["tree_index"]);
        assert_ne!(water["binding_key_text"], cure["binding_key_text"]);
        assert!(take().is_empty(), "Item must not inherit Magic's highlight");
        publish(&magic, &mut agent);
        assert!(take().is_empty(), "the old highlight must not reappear");
    }

    #[cfg(feature = "agent")]
    #[test]
    fn combat_inspection_publishes_painted_layers_and_drops_stale_highlights() {
        use crate::openpal4::agent_ui_inspection::{AgentUiInspection, COMBAT_TAB};
        use crate::openpal4::combat::BattleDirectorPhase;
        use agent_server::{AgentCommand, AgentResponse, protocol::UiHighlightParams};
        use radiance_scripting::services::ui_host_recording::RecordingUiHost;

        let (_, ui) = RecordingUiHost::create();
        let mut sim = atb_test_sim();
        sim.active_dialogue = Some(("Speaker".into(), "Sample".into()));
        let hud = CombatHudAssets::default();
        let mut agent = AgentUiInspection::default();
        let render = |phase, settlement, agent: &mut AgentUiInspection| {
            let mut inspection = CombatInspection::new(&ui, true);
            let (frame, _) = prepare_automatic_battle_hud(
                &ui,
                &sim,
                &hud,
                settlement,
                phase,
                1.,
                CombatFrameInput::sample(&ui),
            );
            frame.paint(&ui);
            frame.inspect(&mut inspection);
            inspection.publish(agent);
            agent.dispatch(AgentCommand::InspectUi, COMBAT_TAB, false, false)
        };
        let AgentResponse::UiInspection(frame) =
            render(BattleDirectorPhase::Fighting, None, &mut agent)
        else {
            panic!("expected the automatic combat HUD");
        };
        assert_eq!(frame["tab"], COMBAT_TAB);
        assert_eq!(frame["active_modal"], "dialogue");
        let generic = agent.frame().unwrap();
        assert_eq!(
            generic
                .layers
                .iter()
                .map(|layer| (layer.name.as_str(), layer.modal))
                .collect::<Vec<_>>(),
            [("atb", false), ("dialogue", true)]
        );
        let nodes = frame["nodes"].as_array().unwrap();
        let dialogue = nodes
            .iter()
            .position(|node| node["layer"] == "dialogue")
            .unwrap();
        assert!(dialogue > 0);
        assert!(nodes[..dialogue].iter().all(|node| node["layer"] == "atb"));
        let node = &nodes[dialogue];
        let highlight = || {
            AgentCommand::HighlightUi(UiHighlightParams::Set {
                layer: "dialogue".into(),
                id: node["id"].as_u64().unwrap() as u32,
                tree_index: Some(node["tree_index"].as_u64().unwrap() as usize),
            })
        };
        assert!(matches!(
            agent.dispatch(highlight(), COMBAT_TAB, false, false),
            AgentResponse::Ok
        ));

        let settlement = settlement_fixture();
        let AgentResponse::UiInspection(frame) =
            render(BattleDirectorPhase::Ending, Some(&settlement), &mut agent)
        else {
            panic!("expected the settlement snapshot");
        };
        assert_eq!(frame["active_modal"], "settlement");
        let generic = agent.frame().unwrap();
        assert_eq!(
            generic
                .layers
                .iter()
                .map(|layer| (layer.name.as_str(), layer.modal))
                .collect::<Vec<_>>(),
            [("settlement_backdrop", true), ("settlement_details", false)]
        );
        let nodes = frame["nodes"].as_array().unwrap();
        assert_eq!(nodes[0]["layer"], "settlement_backdrop");
        assert!(
            nodes[1..]
                .iter()
                .all(|node| node["layer"] == "settlement_details")
        );
        assert!(matches!(
            agent.dispatch(highlight(), COMBAT_TAB, false, false),
            AgentResponse::Error(_)
        ));
        assert!(matches!(
            render(BattleDirectorPhase::Done, None, &mut agent),
            AgentResponse::Error(_)
        ));
    }

    #[cfg(feature = "agent")]
    #[test]
    fn replacing_a_selector_clears_the_unbound_description_highlight() {
        use crate::openpal4::agent_ui_inspection::{AgentUiInspection, COMBAT_TAB};
        use agent_server::{AgentCommand, AgentResponse, protocol::UiHighlightParams};
        use radiance_scripting::services::ui_host_recording::RecordingUiHost;

        let (recording, ui) = RecordingUiHost::create();
        recording.set_display_size(800, 600);
        let mut agent = AgentUiInspection::default();
        let publish = |agent: &mut AgentUiInspection, kind, modal, text| {
            let rect = ScreenRect {
                x: 20.,
                y: 40.,
                w: 200.,
                h: 80.,
            };
            let (header, _) = PreparedFallbackSelector::prepare(kind, rect, UiPointer::disabled());
            let mut frame = PreparedCombatFrame {
                modal: Some(modal),
                ..Default::default()
            };
            frame.push_selector(
                kind,
                PreparedSelectorHeader::Fallback(header),
                build_combat_list(None, 0, |_, _| None),
                Some((rect, text)),
            );
            let mut inspection = CombatInspection::new(&ui, true);
            frame.inspect(&mut inspection);
            inspection.publish(agent);
        };
        let magic = |agent: &mut _| {
            publish(
                agent,
                CombatSelectorKind::Magic,
                CombatModal::Magic,
                "Spell",
            )
        };
        let take = || std::mem::take(&mut *recording.calls.borrow_mut());
        magic(&mut agent);
        let generic = agent.frame().unwrap();
        assert!(generic.layers[0].modal);
        let picked = generic
            .pick([30., 50.], radiance::ui::UiInspectionSpace::Screen)
            .expect("the modal's description remains pickable above its header boundary");
        assert_eq!(picked.layer, generic.layers.last().unwrap().id);
        assert!(matches!(
            agent.dispatch(
                AgentCommand::HighlightUi(UiHighlightParams::Set {
                    layer: "selector_description".into(),
                    id: 0,
                    tree_index: Some(0),
                }),
                COMBAT_TAB,
                false,
                false,
            ),
            AgentResponse::Ok
        ));
        magic(&mut agent);
        assert!(!take().is_empty());
        publish(
            &mut agent,
            CombatSelectorKind::Item,
            CombatModal::Item,
            "Item",
        );
        assert!(take().is_empty(), "Item must not inherit Magic's highlight");
        magic(&mut agent);
        assert!(take().is_empty(), "the old highlight must not reappear");
    }

    #[test]
    fn prepared_combat_notices_replay_in_order_and_follow_retained_bounds() {
        use super::super::state::EncounterAdvantage;
        use radiance_scripting::services::ui_host_recording::{RecordingUiHost, UiCall};

        let (recording, ui) = RecordingUiHost::create();
        let take = || std::mem::take(&mut *recording.calls.borrow_mut());
        assert!(PreparedCombatNotices::encounter(1, 1, EncounterAdvantage::Normal, 600.).is_none());
        let badge =
            PreparedCombatNotices::encounter(2, 3, EncounterAdvantage::EnemyAmbush, 600.).unwrap();
        badge.paint(&ui);
        assert!(
            matches!(take().last(), Some(UiCall::TextAt { x: 24., y: 60., s, .. }) if s == "连战 2/3  被偷袭")
        );

        let mut banner = String::from("Cast");
        let mut layer = PreparedCombatNotices::actions(
            Some(&banner),
            Some("Swap"),
            0.21,
            None,
            None,
            None,
            [800., 600.],
        )
        .unwrap();
        layer.paint(&ui);
        let original = take();
        let labels = |calls: &[UiCall]| {
            calls
                .iter()
                .filter_map(|call| match call {
                    UiCall::TextAt { x, y, s, .. } => Some((*x, *y, s.clone())),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let before = labels(&original);
        assert_eq!(
            before,
            vec![
                (380.2, 91., "Cast".into()),
                (380.2, 119., "Swap".into()),
                (355., 250. + 114. * 0.35, "合击!".into()),
            ]
        );
        assert!(matches!(
            original.as_slice(),
            [
                UiCall::FillRect { .. },
                UiCall::FillRect { .. },
                UiCall::TextAt { .. },
                UiCall::FillRect { .. },
                UiCall::FillRect { .. },
                UiCall::TextAt { .. },
                UiCall::TextAt { .. },
            ]
        ));
        banner.clear();
        assert!(
            PreparedCombatNotices::actions(None, None, 0., None, None, None, [1024., 768.])
                .is_none()
        );
        layer.paint(&ui);
        assert_eq!(take(), original);

        layer.tree.roots_mut()[0].rect.y += 32.;
        layer.tree.roots_mut()[1].visible = false;
        layer.frame = layer.tree.artwork_frame([0.; 2], 1., None, None);
        layer.paint(&ui);
        assert_eq!(
            labels(&take()),
            vec![
                (before[0].0, before[0].1 + 32., before[0].2.clone()),
                before[2].clone(),
            ]
        );
    }

    #[test]
    #[ignore = "requires the owned retail PAL4 combat layouts"]
    fn stock_combat_notice_art_replays_the_sampled_joint_attack_frame() {
        use crate::openpal4::platforms::tests::UnrenderedFactory;
        use radiance_scripting::services::ui_host_recording::{RecordingUiHost, UiCall};

        let vfs = packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
        let cache = Rc::new(RefCell::new(ImguiTextureCache::new(Rc::new(
            UnrenderedFactory(false),
        ))));
        let layouts = CombatCeguiLayouts::load(&vfs, cache);
        let chrome = CombatChromeAtlas {
            com_id: 17,
            uv_rects: HashMap::from([
                ("skillusingblank".into(), (0., 0., 1., 1.)),
                ("combathit1".into(), (0., 0., 0.5, 1.)),
                ("combathit2".into(), (0.5, 0., 1., 1.)),
            ]),
            pending_forgets: Rc::default(),
        };
        let [w, h] = [1440., 900.];
        let (recording, ui) = RecordingUiHost::create();
        let take = || std::mem::take(&mut *recording.calls.borrow_mut());
        let prepare = |timer| {
            PreparedCombatNotices::actions(
                Some("Cast"),
                None,
                timer,
                Some(&layouts),
                Some(&chrome),
                Some(&chrome),
                [w, h],
            )
            .unwrap()
        };
        let authored = find_window_rect(
            layouts.main_window.as_ref().unwrap(),
            "ImgJointAttackHint",
            w,
            h,
        )
        .unwrap();
        let old = prepare(0.21);
        old.paint(&ui);
        let original = take();
        assert!(matches!(original.as_slice(), [
            UiCall::ImageRect { texture_com_id: 17, .. },
            UiCall::TextAt { s, .. },
            UiCall::ImageRect { texture_com_id: 17, x0, y0, x1, y1, u0: 0., u1: 0.5, .. },
        ] if s == "Cast" && (*x0, *y0, *x1, *y1) == (authored.x, authored.y, authored.x + authored.w, authored.y + authored.h)));
        prepare(0.31).paint(&ui);
        assert!(matches!(
            take().last(),
            Some(UiCall::ImageRect {
                u0: 0.5,
                u1: 1.,
                ..
            })
        ));
        old.paint(&ui);
        assert_eq!(take(), original);
    }

    fn party_test_sim() -> BattleSimulation {
        let mut sim = atb_test_sim();
        let actor = &mut sim.combatants[0];
        actor.side = CombatSide::Player;
        actor.role_slot = Some(0);
        actor.stats.max_hp = 100;
        actor.hp = 15;
        actor.statuses.push(ActiveStatus {
            kind: StatusKind::Bound,
            ..Default::default()
        });
        sim
    }

    fn reserve_test_member() -> super::super::state::ReserveMember {
        super::super::state::ReserveMember {
            id: 1,
            last_active_slot: None,
            action_count: 0,
            acted_count: 0,
            took_damage: false,
            role_slot: 1,
            name: "Reserve".into(),
            model: String::new(),
            stats: Default::default(),
            hp: 100,
            mp: 0,
            rage: 0,
            magics: vec![],
            stunts: vec![],
            equip_skills: vec![],
            equipped_weapon: None,
            physical_atk_target: 0,
            physical_atk_range: 0,
        }
    }

    #[test]
    fn reserve_picker_keeps_the_outgoing_rows_for_select_and_return() {
        use radiance_scripting::services::ui_host_recording::{RecordingUiHost, UiCall};

        let mut reserve = vec![
            reserve_test_member(),
            reserve_test_member(),
            reserve_test_member(),
        ];
        reserve[0].hp = 0;
        reserve[0].name = "Downed".into();
        reserve[1].id = 2;
        reserve[1].role_slot = 3;
        reserve[2].id = 3;
        reserve[2].name = "Later".into();
        let (recording, ui) = RecordingUiHost::create();
        let take = || std::mem::take(&mut *recording.calls.borrow_mut());
        let prepare = |reserve: &[_], xy, h| {
            PreparedReservePicker::prepare(reserve, None, 16., h, UiPointer::new(xy, true, true))
        };
        assert_eq!(prepare(&reserve, [258., 472.], 600.).1, None);
        let (selected, action) = prepare(&reserve, [258., 502.], 600.);
        assert_eq!(action, Some(ReservePickerAction::Select(3)));
        let nodes = selected.tree.inspect_frame(&selected.frame);
        assert!(
            nodes
                .iter()
                .any(|row| row.binding_key == Some(1) && row.interactive && !row.enabled)
        );
        assert!(nodes.iter().any(|row| row.binding_key == Some(2)
            && row.interactive
            && row.enabled
            && row.hovered));
        assert!(take().is_empty());
        selected.paint(&ui);
        let expected = take();
        let has_later = |calls: &[UiCall]| {
            calls
                .iter()
                .any(|call| matches!(call, UiCall::TextAt { s, .. } if s.starts_with("Later")))
        };
        assert!(!has_later(&expected));
        reserve[1].name = "Changed".into();
        let (closed, action) = prepare(&reserve, [258., 608.], 768.);
        assert_eq!(action, Some(ReservePickerAction::Close));
        closed.paint(&ui);
        assert!(has_later(&take()));
        selected.paint(&ui);
        assert_eq!(take(), expected);
    }

    #[test]
    fn reserve_picker_submits_the_party_card_actor_not_the_turn_actor() {
        use radiance_scripting::services::ui_host_recording::RecordingUiHost;

        let (_, ui) = RecordingUiHost::create();
        let mut sim = party_test_sim();
        let mut outgoing = sim.combatants[0].clone();
        outgoing.id = 4;
        outgoing.role_slot = Some(2);
        sim.combatants.push(outgoing);
        sim.reserve = vec![
            reserve_test_member(),
            super::super::state::ReserveMember {
                id: 2,
                role_slot: 3,
                ..reserve_test_member()
            },
        ];
        let state = Pal4PersistentState::new("reserve-picker-test".into());
        let assets = CombatHudAssets::default();
        let mut hud = CombatHudInput::default();
        hud.reset_for_actor(Some(0));
        let pick = |hud: &mut CombatHudInput, pos| {
            let input = CombatFrameInput {
                viewport: [800., 600.],
                pointer: UiPointer::new(pos, true, true),
                cancel: false,
            };
            let mut frame = PreparedCombatFrame::default();
            prepare_command_panel(
                &ui,
                &sim,
                &state,
                0,
                input.viewport,
                &input.route_combat(hud.submenu, false, false),
                &assets,
                hud,
                &mut frame,
                &mut Vec::new(),
            )
        };

        assert!(hud.request_party_swap(&sim.reserve, 0, 4).is_none());
        assert!(matches!(
            pick(&mut hud, [30., 490.]),
            Some(CombatUiAction::SubmitCommand(
                0,
                CombatCommand::Swap {
                    reserve_role_slot: 3,
                    out_actor: Some(4)
                }
            ))
        ));
        assert_eq!(hud.submenu, CommandSubmenu::Root);
        assert!(matches!(
            hud.request_party_swap(&sim.reserve[1..], 0, 4),
            Some(CombatUiAction::SubmitCommand(
                0,
                CombatCommand::Swap {
                    reserve_role_slot: 3,
                    out_actor: Some(4)
                }
            ))
        ));

        assert!(hud.request_party_swap(&sim.reserve, 0, 4).is_none());
        assert!(pick(&mut hud, [220., 425.]).is_none());
        assert_eq!(hud.submenu, CommandSubmenu::Root);
        assert!(RootCommand::Swap.apply(&mut hud, 0).is_none());
        assert!(matches!(
            pick(&mut hud, [30., 490.]),
            Some(CombatUiAction::SubmitCommand(
                0,
                CombatCommand::Swap {
                    reserve_role_slot: 3,
                    out_actor: None
                }
            ))
        ));

        assert!(hud.request_party_swap(&sim.reserve, 0, 4).is_none());
        hud.reset_for_actor(Some(4));
        assert_eq!(hud.submenu, CommandSubmenu::Root);
    }

    #[cfg(feature = "agent")]
    #[test]
    fn reserve_inspection_drops_a_highlight_when_the_row_is_rebound() {
        use crate::openpal4::agent_ui_inspection::{AgentUiInspection, COMBAT_TAB};
        use agent_server::{AgentCommand, AgentResponse, protocol::UiHighlightParams};
        use radiance_scripting::services::ui_host_recording::RecordingUiHost;

        let (recording, ui) = RecordingUiHost::create();
        let mut agent = AgentUiInspection::default();
        let publish_row = |reserve: &[_], agent: &mut AgentUiInspection| {
            let (row, _) =
                PreparedReservePicker::prepare(reserve, None, 16., 600., UiPointer::disabled());
            let screen = PreparedCombatFrame {
                layers: vec![CombatLayer::Reserve(row)],
                modal: Some(CombatModal::Reserve),
            };
            let mut inspection = CombatInspection::new(&ui, true);
            screen.inspect(&mut inspection);
            inspection.publish(agent);
        };
        let mut member = reserve_test_member();
        publish_row(std::slice::from_ref(&member), &mut agent);
        assert!(matches!(
            agent.dispatch(
                AgentCommand::HighlightUi(UiHighlightParams::Set {
                    layer: "reserve".into(),
                    id: 2,
                    tree_index: Some(0),
                }),
                COMBAT_TAB,
                false,
                false,
            ),
            AgentResponse::Ok
        ));
        publish_row(std::slice::from_ref(&member), &mut agent);
        assert!(!std::mem::take(&mut *recording.calls.borrow_mut()).is_empty());

        member.id += 1;
        publish_row(std::slice::from_ref(&member), &mut agent);
        assert!(recording.calls.borrow().is_empty());
        member.id -= 1;
        publish_row(std::slice::from_ref(&member), &mut agent);
        assert!(
            recording.calls.borrow().is_empty(),
            "a cleared highlight must not reappear"
        );
    }

    #[test]
    fn target_labels_replay_projection_and_keep_overlap_pick_precedence() {
        use radiance_scripting::services::ui_host_recording::{RecordingUiHost, UiCall};

        let mut sim = atb_test_sim();
        sim.combatants[0].statuses.push(ActiveStatus {
            kind: StatusKind::Bound,
            ..Default::default()
        });
        let mut other = atb_test_sim().combatants.remove(0);
        other.id = 1;
        other.name = "Other".into();
        sim.combatants.push(other);
        let (recording, ui) = RecordingUiHost::create();
        let take = || std::mem::take(&mut *recording.calls.borrow_mut());
        let press = UiPointer::new([386., 300.], true, true);
        let (before, picked) = PreparedTargetLabels::prepare(
            &sim,
            None,
            None,
            [800., 600.],
            press,
            false,
            false,
            true,
            None,
            |_, _| Some((0.4, 0.5)),
        );
        assert_eq!(picked, Some(1));
        let nodes = before.tree.inspect_frame(&before.frame);
        assert_eq!(nodes[0].binding_key, Some(0));
        assert_eq!(nodes[1].binding_key, Some(1));
        assert!(nodes[1].interactive && nodes[1].hovered);
        assert!(!nodes[0].hovered);
        assert!(take().is_empty());
        before.paint(&ui);
        let expected = take();
        let text = |calls: &[UiCall]| {
            calls
                .iter()
                .filter_map(|call| match call {
                    UiCall::TextAt { s, .. } => Some(s.clone()),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(text(&expected), ["Raven", "Other"]);
        let (target, picked) = PreparedTargetLabels::prepare(
            &sim,
            None,
            None,
            [800., 600.],
            press,
            true,
            false,
            false,
            Some(0),
            |_, _| Some((0.4, 0.5)),
        );
        assert_eq!(picked, None);
        let nodes = target.tree.inspect_frame(&target.frame);
        assert_eq!(nodes[0].binding_key, Some(0));
        assert!(!nodes[0].interactive);
        #[cfg(feature = "agent")]
        {
            use crate::openpal4::agent_ui_inspection::{AgentUiInspection, COMBAT_TAB};
            use agent_server::{AgentCommand, AgentResponse};

            let mut agent = AgentUiInspection::default();
            let mut inspection = CombatInspection::new(&ui, true);
            target.inspect(&mut inspection);
            inspection.publish(&mut agent);
            let AgentResponse::UiInspection(frame) =
                agent.dispatch(AgentCommand::InspectUi, COMBAT_TAB, false, false)
            else {
                panic!("expected target inspection");
            };
            assert_eq!(frame["nodes"][0]["selected"], true);
            assert_eq!(frame["nodes"][0]["interactive"], false);
        }
        target.paint(&ui);
        assert_eq!(text(&take()), ["Raven"]);

        sim.combatants[0].side = CombatSide::Player;
        sim.combatants[0].hp = 15;
        sim.combatants[0].stats.max_hp = 100;
        let (ally, picked) = PreparedTargetLabels::prepare(
            &sim,
            None,
            None,
            [1440., 900.],
            press,
            false,
            true,
            false,
            Some(0),
            |id, height| (id == 0 && height == 86.).then_some((0.5, 0.5)),
        );
        assert_eq!(picked, None);
        ally.paint(&ui);
        assert_eq!(text(&take()), ["15/100"]);
        before.paint(&ui);
        assert_eq!(take(), expected);
    }

    #[test]
    fn fallback_console_replays_the_outgoing_press_frame() {
        use radiance_scripting::services::ui_host_recording::{RecordingUiHost, UiCall};

        let mut sim = party_test_sim();
        let (recording, ui) = RecordingUiHost::create();
        let take = || std::mem::take(&mut *recording.calls.borrow_mut());
        let edge = [118., 516.];
        let (before, command) = PreparedFallbackConsole::prepare(
            &sim,
            &sim.combatants[0],
            None,
            600.,
            UiPointer::new(edge, true, true),
        );
        assert_eq!(command, Some(RootCommand::Defend));
        assert!(take().is_empty());
        before.paint(&ui);
        let expected = take();
        let labels = |calls: &[UiCall]| {
            calls
                .iter()
                .filter_map(|call| match call {
                    UiCall::TextAt { s, .. } => Some(s.clone()),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(
            labels(&expected),
            [
                "Raven 的行动",
                "攻击 [Space]",
                "仙术",
                "特技",
                "物品",
                "防御 [D]",
            ]
        );
        let release = UiPointer {
            x: edge[0],
            y: edge[1] + 168.,
            released: true,
            ..UiPointer::default()
        };
        sim.combatants[0].name = "Changed".into();
        let (after, command) =
            PreparedFallbackConsole::prepare(&sim, &sim.combatants[0], None, 768., release);
        assert_eq!(command, None);
        after.paint(&ui);
        let next = labels(&take());
        assert_eq!(next.first().unwrap(), "Changed 的行动");
        assert_eq!(next.last().unwrap(), "速战 [Q]");
        before.paint(&ui);
        assert_eq!(take(), expected);
    }

    #[test]
    #[ignore = "requires the owned retail PAL4 combat layouts and atlases"]
    fn stock_console_replays_an_enabled_press_after_disabling_and_resizing() {
        use crate::loaders::cegui::ui_layout_handle::UiLayoutHandle;
        use crate::openpal4::platforms::tests::UnrenderedFactory;
        use radiance_scripting::services::ui_host_recording::RecordingUiHost;

        let vfs = packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
        let cache = Rc::new(RefCell::new(ImguiTextureCache::new(Rc::new(
            UnrenderedFactory(false),
        ))));
        let layout = CombatLayout::from_handle(
            UiLayoutHandle::try_create(
                &vfs,
                "/gamedata/ui/layouts/CombatActionConsoleWindow.xml",
                cache,
            )
            .unwrap(),
        );
        let (recording, ui) = RecordingUiHost::create();
        let take = || std::mem::take(&mut *recording.calls.borrow_mut());
        let mut sim = party_test_sim();
        sim.config.allow_flee = true;
        let center = |[w, h]: [f32; 2]| {
            let rect = find_window_rect(&layout, "BtnFlee", w, h).unwrap();
            [rect.x + rect.w / 2., rect.y + rect.h / 2.]
        };
        let prepare = |sim: &BattleSimulation, size, pointer| {
            prepare_native_console(&ui, &layout, sim, &sim.combatants[0], size, pointer)
        };
        let size = [800., 600.];
        let press = UiPointer::new(center(size), true, true);
        let (before, _, command) = prepare(&sim, size, press);
        assert_eq!(command, Some(RootCommand::Flee));
        assert!(take().is_empty());
        before.paint(&ui);
        let expected = take();
        assert!(!expected.is_empty());
        assert_eq!(
            prepare(
                &sim,
                size,
                UiPointer {
                    clicked: false,
                    down: false,
                    released: true,
                    ..press
                }
            )
            .2,
            None
        );

        sim.config.allow_flee = false;
        let larger = [1440., 900.];
        let (after, _, command) = prepare(&sim, larger, UiPointer::new(center(larger), true, true));
        assert_eq!(command, None);
        after.paint(&ui);
        assert_ne!(take(), expected);
        before.paint(&ui);
        assert_eq!(take(), expected);
    }

    #[test]
    fn prepared_party_fallback_replays_and_keeps_ally_mouse_down_policy() {
        use radiance_scripting::services::ui_host_recording::{RecordingUiHost, UiCall};

        let mut sim = party_test_sim();
        let (recording, ui) = RecordingUiHost::create();
        let spec = TargetPickSpec {
            side: CombatSide::Player,
            alive_only: true,
        };
        let prepare = |sim: &BattleSimulation, (w, h), pointer| {
            PreparedPartyCards::prepare(
                sim,
                None,
                None,
                None,
                None,
                None,
                w,
                h,
                pointer,
                Some(0),
                Some(spec),
                0.,
            )
        };
        // The lower right edge is included by native hit geometry.
        let edge = [784., 586.];
        let (before, picked, swap) = prepare(&sim, (800., 600.), UiPointer::new(edge, true, true));
        assert_eq!((picked, swap), (Some(0), None));
        before.paint(&ui);
        let take = || std::mem::take(&mut *recording.calls.borrow_mut());
        let expected = take();
        assert!(
            expected
                .iter()
                .any(|call| matches!(call, UiCall::TextAt { s, .. } if s == "精 15/100"))
        );
        assert!(
            expected
                .iter()
                .any(|call| matches!(call, UiCall::TextAt { s, .. } if s == "[定]"))
        );

        let release = UiPointer {
            x: edge[0],
            y: edge[1],
            released: true,
            ..UiPointer::default()
        };
        assert_eq!(prepare(&sim, (800., 600.), release).1, None);
        sim.combatants[0].hp = 0;
        sim.combatants[0].statuses.clear();
        assert_eq!(
            prepare(&sim, (800., 600.), UiPointer::new(edge, true, true)).1,
            None
        );
        prepare(&sim, (1024., 768.), UiPointer::disabled())
            .0
            .paint(&ui);
        let next = take();
        assert!(
            next.iter()
                .any(|call| matches!(call, UiCall::TextAt { s, .. } if s == "精 0/100"))
        );
        assert!(
            !next
                .iter()
                .any(|call| matches!(call, UiCall::TextAt { s, .. } if s == "[定]"))
        );
        before.paint(&ui);
        assert_eq!(take(), expected);
    }

    #[test]
    #[ignore = "requires the owned retail PAL4 combat layouts and atlases"]
    fn stock_party_card_moves_its_art_and_preserves_reserve_mouse_down() {
        use crate::loaders::cegui::ui_layout_handle::UiLayoutHandle;
        use crate::openpal4::platforms::tests::UnrenderedFactory;
        use radiance_scripting::services::ui_host_recording::{RecordingUiHost, UiCall};

        let vfs = packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
        let cache = Rc::new(RefCell::new(ImguiTextureCache::new(Rc::new(
            UnrenderedFactory(false),
        ))));
        let layout = CombatLayout::from_handle(
            UiLayoutHandle::try_create(&vfs, "/gamedata/ui/layouts/CombatRoleState.xml", cache)
                .unwrap(),
        );
        let bust = CombatChromeAtlas {
            com_id: 17,
            uv_rects: HashMap::from([("zhandoutianhe".into(), (0., 0., 1., 1.))]),
            pending_forgets: Rc::default(),
        };
        let mut sim = party_test_sim();
        sim.combatants[0].statuses.clear();
        sim.reserve.push(reserve_test_member());
        let (w, h) = (1440., 900.);
        let button = find_window_rect(&layout, "BtnSubstitution1", w, h).unwrap();
        let edge = [button.x + button.w, button.y + button.h];
        let press = UiPointer::new(edge, true, true);
        let prepare = |sim: &BattleSimulation, pointer, elapsed| {
            PreparedPartyCards::prepare(
                sim,
                None,
                Some(&bust),
                None,
                None,
                Some(&layout),
                w,
                h,
                pointer,
                Some(0),
                None,
                elapsed,
            )
        };
        let (mut cards, target, swap) = prepare(&sim, press, 0.5);
        assert_eq!((target, swap), (None, Some(0)));
        assert!(
            cards
                .tree
                .inspect_frame(&cards.frame)
                .iter()
                .any(|node| node.name == "BtnSubstitution1")
        );
        assert_eq!(
            prepare(
                &sim,
                UiPointer {
                    clicked: false,
                    released: true,
                    ..press
                },
                0.5
            )
            .2,
            None
        );

        let (recording, ui) = RecordingUiHost::create();
        let take = || std::mem::take(&mut *recording.calls.borrow_mut());
        cards.paint(&ui);
        let original = take();
        let portrait = |calls: &[UiCall]| {
            calls
                .iter()
                .find_map(|call| match call {
                    UiCall::TintedImageRect {
                        texture_com_id: 17,
                        rect,
                        color,
                        ..
                    } => Some((*rect, *color)),
                    _ => None,
                })
                .unwrap()
        };
        let label = |calls: &[UiCall]| {
            calls
                .iter()
                .find_map(|call| match call {
                    UiCall::TextAt { x, y, s, .. } if s == "15/100" => Some((*x, *y)),
                    _ => None,
                })
                .unwrap()
        };
        let ([px, py, _, _], tint) = portrait(&original);
        let source = find_window_rect(&layout, "ImageRole1", w, h).unwrap();
        assert!((px - source.x).abs() < 0.001 && (py - source.y).abs() < 0.001);
        assert_eq!(tint, [209.0 / 255.0, 206.0 / 255.0, 233.0 / 255.0, 1.0]);
        let (lx, ly) = label(&original);
        let card = cards
            .tree
            .roots_mut()
            .iter_mut()
            .find(|r| r.name == "ImageFrame1")
            .unwrap();
        card.rect.x += 64.0;
        card.rect.y += 32.0;
        cards.frame = cards.tree.artwork_frame([0.; 2], 1., None, None);
        cards.paint(&ui);
        let moved = take();
        let ([x, y, _, _], moved_tint) = portrait(&moved);
        let (tlx, tly) = label(&moved);
        assert!((x - px - 64.0).abs() < 0.001 && (y - py - 32.0).abs() < 0.001);
        assert!((tlx - lx - 64.0).abs() < 0.001 && (tly - ly - 32.0).abs() < 0.001);
        assert_eq!(moved_tint, tint);

        sim.reserve[0].hp = 0;
        let (next, _, swap) = prepare(&sim, press, 0.);
        assert_eq!(swap, None);
        assert!(
            !next
                .tree
                .inspect_frame(&next.frame)
                .iter()
                .any(|node| node.name == "BtnSubstitution1")
        );
        next.paint(&ui);
        assert_eq!(
            portrait(&take()).1,
            [147.0 / 255.0, 145.0 / 255.0, 202.0 / 255.0, 1.0]
        );
    }

    fn atb_test_sim() -> super::BattleSimulation {
        use super::super::{
            catalog::{CombatCatalog, MonsterDefinition},
            state::BattleConfig,
        };

        let monster = MonsterDefinition {
            name: "Raven".into(),
            ..Default::default()
        };
        let mut enemy = Combatant::from_monster(0, 0, &monster, 0.25);
        enemy.hp = 100;
        let mut sim = BattleSimulation::from_combatants(
            Rc::new(Default::default()),
            Rc::new(CombatCatalog::default()),
            vec![enemy],
            BattleConfig::default(),
        );
        sim.combatants[0].atb_progress = 0.25;
        sim.config.auto_fight = true;
        sim
    }

    #[test]
    fn prepared_atb_replays_after_progress_roster_auto_and_viewport_change() {
        use radiance_scripting::services::ui_host_recording::{RecordingUiHost, UiCall};

        let mut sim = atb_test_sim();
        let (recording, ui) = RecordingUiHost::create();
        let take = || std::mem::take(&mut *recording.calls.borrow_mut());
        let before = PreparedAtb::prepare(&sim, None, None, None, None, 800., 600.);
        before.paint(&ui);
        let expected = take();
        assert!(matches!(expected.first(), Some(UiCall::FillRect { .. })));
        assert!(matches!(expected.last(), Some(UiCall::TextAt { s, .. }) if s == "[自动]"));
        let marker = |calls: &[UiCall]| {
            calls
                .iter()
                .find_map(|call| match call {
                    UiCall::TextAt { x, y, s, .. } if s == "R" => Some((*x, *y)),
                    _ => None,
                })
                .unwrap()
        };
        assert_eq!(marker(&expected), (303.125, 21.25));

        sim.combatants[0].atb_progress = 0.75;
        sim.config.auto_fight = false;
        let moving = PreparedAtb::prepare(&sim, None, None, None, None, 800., 600.);
        moving.paint(&ui);
        assert_eq!(marker(&take()), (465.375, 21.25));
        sim.combatants[0].hp = 0;
        let next = PreparedAtb::prepare(&sim, None, None, None, None, 1024., 768.);
        next.paint(&ui);
        assert!(!take().iter().any(|call| matches!(
            call, UiCall::TextAt { s, .. } if s == "R" || s == "[自动]"
        )));
        before.paint(&ui);
        assert_eq!(take(), expected);
    }

    #[test]
    #[ignore = "requires the owned retail PAL4 combat layouts and atlases"]
    fn stock_atb_keeps_authored_count_and_moves_markers_with_the_retained_rail() {
        use crate::loaders::cegui::ui_layout_handle::UiLayoutHandle;
        use crate::openpal4::platforms::tests::UnrenderedFactory;
        use radiance_scripting::services::ui_host_recording::{RecordingUiHost, UiCall};

        let vfs = packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
        let cache = Rc::new(RefCell::new(ImguiTextureCache::new(Rc::new(
            UnrenderedFactory(false),
        ))));
        let layout = CombatLayout::from_handle(
            UiLayoutHandle::try_create(&vfs, "/gamedata/ui/layouts/CombatMainWindow.xml", cache)
                .unwrap(),
        );
        let sim = atb_test_sim();
        let (recording, ui) = RecordingUiHost::create();
        let take = || std::mem::take(&mut *recording.calls.borrow_mut());
        let [w, h] = [1440., 900.];
        for name in ["guai", "X"] {
            draw_named_widget(&ui, &layout, name, w, h, CeguiButtonState::Normal, 1.0).unwrap();
        }
        let count = find_window_rect(&layout, "guaishuliang", w, h).unwrap();
        ui.text_at_size(count.x, count.y + 4.0, 18.0, 0.98, 0.95, 0.80, 1.0, "1");
        let count_calls = recording.calls.borrow().len();
        let rail = draw_named_widget(
            &ui,
            &layout,
            "StaticActionSequence",
            w,
            h,
            CeguiButtonState::Normal,
            1.0,
        )
        .unwrap();
        let authored = take();
        let mut prepared = PreparedAtb::prepare(&sim, None, None, None, Some(&layout), w, h);
        prepared.paint(&ui);
        let original = take();
        assert_eq!(&original[..authored.len()], authored.as_slice());
        let marker = |calls: &[UiCall]| {
            calls
                .iter()
                .find_map(|call| match call {
                    UiCall::TextAt { x, y, s, .. } if s == "R" => Some((*x, *y)),
                    _ => None,
                })
                .unwrap()
        };
        let (x, y) = marker(&original);
        let bar_height = rail.h + 8.0;
        let size = (bar_height * 1.45).clamp(32.0, 44.0);
        assert!((x - (rail.x + 0.25 * (rail.w - size) + 6.0)).abs() < 0.001);
        assert!((y - (rail.y - 4.0 + (bar_height - size) * 0.5 + 6.0 + 8.0)).abs() < 0.001);
        let rail_node = prepared.tree.node_mut(ATB_RAIL).unwrap();
        rail_node.rect.x += 64.0;
        rail_node.rect.y += 32.0;
        prepared.frame = prepared.tree.artwork_frame([0.; 2], 1., None, None);
        prepared.paint(&ui);
        assert_eq!(marker(&take()), (x + 64.0, y + 32.0));

        prepared.tree.node_mut(ATB_RAIL).unwrap().visible = false;
        prepared.frame = prepared.tree.artwork_frame([0.; 2], 1., None, None);
        prepared.paint(&ui);
        assert_eq!(take(), authored[..count_calls]);
    }

    #[test]
    #[ignore = "requires the owned retail PAL4 combat layouts and atlases"]
    fn stock_combat_lists_keep_hover_separate_and_paint_rows_before_scrollbar() {
        use crate::loaders::cegui::ui_layout_handle::UiLayoutHandle;
        use crate::openpal4::native_ui::NativeLayout;
        use crate::openpal4::platforms::tests::UnrenderedFactory;
        use radiance_scripting::services::ui_host_recording::{RecordingUiHost, UiCall};

        let vfs = packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
        let cache = Rc::new(RefCell::new(ImguiTextureCache::new(Rc::new(
            UnrenderedFactory(false),
        ))));
        let (recording, ui) = RecordingUiHost::create();
        for (name, selection_set, selection_image) in [
            ("Magic", "gy0", "xuanzhekuang"),
            ("Stunt", "OiramLook", "MultiListSelectionBrush"),
            ("Property", "OiramLook", "MultiListSelectionBrush"),
        ] {
            let kind = match name {
                "Magic" => CombatSelectorKind::Magic,
                "Property" => CombatSelectorKind::Item,
                _ => CombatSelectorKind::Stunt,
            };
            let handle = UiLayoutHandle::try_create(
                &vfs,
                &format!("/gamedata/ui/layouts/Combat{name}SelectWindow.xml"),
                cache.clone(),
            )
            .unwrap();
            let art = NativeLayout(Some(handle.clone()));
            let layout = super::super::cegui_layouts::CombatLayout::from_handle(handle);
            let chrome = layout.list_chrome.as_ref().unwrap();
            let texture = |set, image| {
                let id = art.sprite(set, image).texture();
                assert_ne!(id, 0, "{name}: {set}:{image}");
                id
            };
            let selection = texture(selection_set, selection_image);
            let hover = texture("gy0", "xuanzhekuang");
            let dividers = texture("MultiList0", "xian");
            let track = texture("MultiList0", "tiao");

            for (width, height) in [(800.0, 600.0), (1440.0, 900.0)] {
                let mut tabs = CombatTabControls::default();
                let positions = [width, height];
                let click = |name| {
                    let rect = find_window_rect(&layout, name, width, height).unwrap();
                    UiPointer::new([rect.x + rect.w / 2., rect.y + rect.h / 2.], true, true)
                };
                let names = match name {
                    "Magic" => Some(["BtnWater", "BtnFire"]),
                    "Property" => Some(["BtnCure", "BtnAuxiliary"]),
                    _ => None,
                };
                if let Some([first, second]) = names {
                    let choices = [(first, 0, true), (second, 1, false)];
                    let take = || std::mem::take(&mut *recording.calls.borrow_mut());
                    take();
                    draw_layout_filtered(&ui, &layout, width, height, |n| {
                        n.starts_with("Edit") || n == "List" || n == first || n == second
                    });
                    for (tab, art) in [
                        (first, CeguiButtonState::Pressed),
                        (second, CeguiButtonState::Disabled),
                    ] {
                        draw_named_widget(&ui, &layout, tab, width, height, art, 1.).unwrap();
                    }
                    let expected = take();
                    let (old, action) = tabs.prepare(
                        &ui,
                        &layout,
                        kind,
                        positions,
                        click(second),
                        &choices,
                        Some(0),
                    );
                    assert!(action.is_none());
                    assert!(take().is_empty());
                    let (tree, frame) = old.tabs.as_ref().unwrap();
                    let nodes = tree.inspect_frame(frame);
                    for (tab, selected, enabled) in [(first, true, true), (second, false, false)] {
                        let node = nodes.iter().find(|node| node.name == tab).unwrap();
                        assert!(node.visible && node.interactive);
                        assert_eq!((node.selected, node.enabled), (selected, enabled));
                        let rect = find_window_rect(&layout, tab, width, height).unwrap();
                        assert_eq!(node.bounds, UiRect::new(rect.x, rect.y, rect.w, rect.h));
                    }
                    old.paint(&ui);
                    assert_eq!(take(), expected);
                    let choices = [(first, 0, true), (second, 1, true)];
                    let (outgoing, action) = tabs.prepare(
                        &ui,
                        &layout,
                        kind,
                        positions,
                        click(second),
                        &choices,
                        Some(0),
                    );
                    assert!(matches!(action, Some(CombatTabAction::Select(1))));
                    let (tree, frame) = outgoing.tabs.as_ref().unwrap();
                    let nodes = tree.inspect_frame(frame);
                    assert!(nodes.iter().any(|node| node.name == first && node.selected));
                    assert!(
                        nodes
                            .iter()
                            .any(|node| node.name == second && node.hovered && !node.selected)
                    );
                    let (_, action) = tabs.prepare(
                        &ui,
                        &layout,
                        kind,
                        positions,
                        click(second),
                        &choices,
                        Some(1),
                    );
                    assert!(action.is_none());
                    let (closing, action) = tabs.prepare(
                        &ui,
                        &layout,
                        kind,
                        positions,
                        click("anniu-shu"),
                        &choices,
                        Some(1),
                    );
                    assert!(matches!(action, Some(CombatTabAction::Close)));
                    assert!(closing.tabs.is_none());
                    old.paint(&ui);
                    assert_eq!(take(), expected);
                } else {
                    let (_, action) = tabs.prepare::<()>(
                        &ui,
                        &layout,
                        kind,
                        positions,
                        click("anniu-shu"),
                        &[],
                        None,
                    );
                    assert!(matches!(action, Some(CombatTabAction::Close)));
                }

                let list = find_window_rect(&layout, "List", width, height).unwrap();
                let mut cursor = CombatListCursor::default();
                let (mut scroll, mut selected) = (0, 0);
                let mut rows: Vec<_> = (0..32).map(|id| (id, "other row", "", true)).collect();
                rows[..3].copy_from_slice(&[
                    (0, "first", "", true),
                    (1, "second", "", true),
                    (2, "disabled", "", false),
                ]);
                let mut frame = |nav, confirm, moved, pressed, held| {
                    let (frame, picked, hovered) = prepare_scrollable_list(
                        &ui,
                        list.x,
                        list.y,
                        list.w,
                        list.h,
                        &rows,
                        1,
                        &mut scroll,
                        &mut selected,
                        nav,
                        confirm,
                        UiPointer::new([list.x + 10.0, list.y + 8.0], held, pressed),
                        Some(chrome),
                        &mut cursor,
                        moved,
                        "",
                    );
                    frame.paint(&ui);
                    (picked, hovered)
                };
                assert_eq!(frame(-1, false, true, false, false), (None, Some(0)));
                assert_eq!(frame(1, false, false, false, false), (None, Some(1)));
                recording.calls.borrow_mut().clear();
                assert_eq!(frame(0, false, false, true, true), (None, Some(1)));
                {
                    let calls = recording.calls.borrow();
                    let find = |predicate: &dyn Fn(&UiCall) -> bool| {
                        calls.iter().position(predicate).unwrap()
                    };
                    let image = |id, y: f32| {
                        find(&|call| {
                            matches!(call, UiCall::ImageRect { texture_com_id, y0, .. }
                                if *texture_com_id == id && (*y0 - y).abs() < 0.01)
                        })
                    };
                    let text = |label| {
                        find(&|call| matches!(call, UiCall::TextAt { s, .. } if s == label))
                    };
                    let first_brush = image(selection, list.y);
                    let second_brush = image(hover, list.y + 24.0);
                    let last_divider = image(dividers, list.y + 46.0);
                    let scroll_track = image(track, list.y + 18.0);
                    assert!(last_divider < first_brush && first_brush < text("first"));
                    assert!(text("first") < second_brush && second_brush < text("second"));
                    assert!(text("other row") < scroll_track);
                }
                assert_eq!(frame(0, false, false, false, false), (Some(1), Some(1)));
                assert_eq!(frame(1, true, false, false, false), (None, Some(2)));
                assert_eq!(frame(-1, true, false, false, false), (Some(1), Some(1)));
                assert_eq!(frame(1, false, true, false, false), (None, Some(0)));

                let mut frame = |pointer| {
                    prepare_scrollable_list(
                        &ui,
                        list.x,
                        list.y,
                        list.w,
                        list.h,
                        &rows,
                        1,
                        &mut scroll,
                        &mut selected,
                        0,
                        false,
                        pointer,
                        Some(chrome),
                        &mut cursor,
                        true,
                        "",
                    )
                };
                let body = [list.x + 10., list.y + 8.];
                let down_arrow = [list.x + list.w - 8., list.y + list.h - 8.];
                let arrow_painted = |state: usize| {
                    let radiance::ui::UiVisual::Sprite(sprite) = chrome.down[state].to_ui_visual()
                    else {
                        panic!("missing down arrow artwork")
                    };
                    recording.calls.borrow().iter().any(|call| matches!(
                        call, UiCall::ImageRect { texture_com_id, x0, y0, x1, y1, u0, v0, u1, v1 }
                            if *texture_com_id == sprite.texture_id && [*u0, *v0, *u1, *v1] == sprite.uv
                                && down_arrow[0] > *x0 && down_arrow[0] < *x1
                                && down_arrow[1] > *y0 && down_arrow[1] < *y1
                    ))
                };
                assert_eq!(frame(UiPointer::new(body, true, true)).1, None);
                recording.calls.borrow_mut().clear();
                let (held, picked, _) = frame(UiPointer::new(down_arrow, true, false));
                assert_eq!(picked, None);
                let controls = held.native_controls.as_ref().unwrap();
                let nodes = controls.tree.inspect_frame(&controls.frame);
                assert!(nodes.iter().any(|node| node.id == LIST_BODY
                    && node.captured
                    && node.paint_order.is_none()));
                assert!(
                    nodes
                        .iter()
                        .any(|node| node.id == LIST_DOWN && !node.captured)
                );
                let old_thumb = nodes
                    .iter()
                    .find(|node| node.id == LIST_THUMB)
                    .unwrap()
                    .bounds;
                held.paint(&ui);
                assert!(arrow_painted(0) && !arrow_painted(2));
                assert_eq!(frame(UiPointer::new(down_arrow, false, false)).1, None);
                recording.calls.borrow_mut().clear();
                let (outgoing, picked, _) = frame(UiPointer::new(down_arrow, true, true));
                assert_eq!(picked, None);
                let controls = outgoing.native_controls.as_ref().unwrap();
                let nodes = controls.tree.inspect_frame(&controls.frame);
                let arrow = nodes.iter().find(|node| node.id == LIST_DOWN).unwrap();
                assert!(arrow.interactive && arrow.hovered && arrow.captured && arrow.custom_paint);
                assert!(arrow.paint_order.is_some());
                assert!(arrow.bounds.contains(down_arrow[0], down_arrow[1]));
                let thumb = nodes
                    .iter()
                    .find(|node| node.id == LIST_THUMB)
                    .unwrap()
                    .bounds;
                assert!(
                    thumb.y > old_thumb.y,
                    "the thumb advances on the outgoing frame"
                );
                assert!(recording.calls.borrow().is_empty());
                outgoing.paint(&ui);
                assert!(arrow_painted(2));
                let expected = std::mem::take(&mut *recording.calls.borrow_mut());
                assert!(
                    expected
                        .iter()
                        .any(|call| matches!(call, UiCall::TextAt { s, .. } if s == "first"))
                );
                let (next, picked, hovered) = frame(UiPointer::new(body, false, false));
                assert_eq!((picked, hovered), (None, Some(1)));
                next.paint(&ui);
                assert!(
                    !recording
                        .calls
                        .borrow()
                        .iter()
                        .any(|call| matches!(call, UiCall::TextAt { s, .. } if s == "first"))
                );
                recording.calls.borrow_mut().clear();
                outgoing.paint(&ui);
                assert_eq!(*recording.calls.borrow(), expected);
                assert_eq!(scroll, 1);
            }
        }
    }

    #[test]
    fn prepared_combat_selector_replays_return_art_and_wrapped_description() {
        use radiance_scripting::services::ui_host_recording::{RecordingUiHost, UiCall};

        let (recording, ui) = RecordingUiHost::create();
        let take = || std::mem::take(&mut *recording.calls.borrow_mut());
        let kind = CombatSelectorKind::Stunt;
        let list = kind.fallback_list(16., 600.);
        let edge = [258., 410.];
        let (header, close) =
            PreparedFallbackSelector::prepare(kind, list, UiPointer::new(edge, true, true));
        assert!(close);
        assert!(take().is_empty());
        header.paint(&ui);
        let old_header = take();
        let release = UiPointer {
            x: edge[0],
            y: edge[1],
            released: true,
            ..UiPointer::default()
        };
        assert!(!PreparedFallbackSelector::prepare(kind, list, release).1);
        header.paint(&ui);
        assert_eq!(take(), old_header);

        let rect = ScreenRect {
            x: 90.,
            y: 120.,
            w: 52.,
            h: 38.,
        };
        let mut description =
            PreparedCombatDescription::prepare(rect, "ABCDE FX\nthird line").unwrap();
        description.paint(&ui);
        let labels = |calls: &[UiCall]| {
            calls
                .iter()
                .filter_map(|call| match call {
                    UiCall::TextAt { s, x, y, .. } => Some((s.clone(), *x, *y)),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(
            labels(&take()),
            [("ABCDE".into(), 96., 124.), (" FX".into(), 96., 140.)]
        );
        description.tree.roots_mut()[0].rect.x += 40.;
        description.frame = description.tree.artwork_frame([0.; 2], 1., None, None);
        description.paint(&ui);
        assert_eq!(
            labels(&take()),
            [("ABCDE".into(), 136., 124.), (" FX".into(), 136., 140.)]
        );
    }

    #[test]
    fn fallback_combat_list_replays_after_rows_and_scroll_change() {
        use radiance_scripting::services::ui_host_recording::{RecordingUiHost, UiCall};

        let (recording, ui) = RecordingUiHost::create();
        let take = || std::mem::take(&mut *recording.calls.borrow_mut());
        let mut cursor = CombatListCursor::default();
        let (mut scroll, mut selected) = (0, 0);
        let mut prepare = |rows: &[(i32, &str, &str, bool)], pointer| {
            prepare_scrollable_list(
                &ui,
                24.,
                100.,
                160.,
                72.,
                rows,
                1,
                &mut scroll,
                &mut selected,
                0,
                false,
                pointer,
                None,
                &mut cursor,
                true,
                "Empty",
            )
        };
        let rows = [
            (10, "One", "1", true),
            (20, "Two", "", false),
            (30, "Three", "", true),
            (40, "Four", "", true),
        ];
        let (before, picked, hovered) = prepare(&rows, UiPointer::new([162., 122.], true, true));
        assert_eq!((picked, hovered), (Some(0), Some(0)));
        assert!(take().is_empty());
        before.paint(&ui);
        let expected = take();
        assert!(
            expected
                .iter()
                .any(|call| matches!(call, UiCall::TextAt { s, .. } if s == "One (1)"))
        );
        let (scrolled, picked, _) = prepare(&rows, UiPointer::new([175., 165.], true, true));
        assert_eq!(picked, None);
        scrolled.paint(&ui);
        let pressed = take();
        assert!(
            pressed
                .iter()
                .any(|call| matches!(call, UiCall::TextAt { s, .. } if s == "One (1)"))
        );
        let (after, picked, hovered) = prepare(&[], UiPointer::disabled());
        assert_eq!((picked, hovered), (None, None));
        after.paint(&ui);
        assert!(
            take()
                .iter()
                .any(|call| matches!(call, UiCall::TextAt { s, .. } if s == "Empty"))
        );
        before.paint(&ui);
        assert_eq!(take(), expected);
    }

    #[cfg(feature = "agent")]
    #[test]
    fn combat_selector_inspection_clears_highlights_on_scroll_category_and_actor_rebind() {
        use crate::openpal4::agent_ui_inspection::{AgentUiInspection, COMBAT_TAB};
        use agent_server::{AgentCommand, AgentResponse, protocol::UiHighlightParams};
        use radiance_scripting::services::ui_host_recording::RecordingUiHost;

        let (recording, ui) = RecordingUiHost::create();
        let mut agent = AgentUiInspection::default();
        let rows = [
            (10, "First", "", false),
            (20, "Second", "", true),
            (30, "Third", "", true),
        ];
        let another_category = [(40, "First", "", false), rows[1], rows[2]];
        let publish = |agent: &mut AgentUiInspection, entries: &[_], actor, wheel| {
            let (list, picked, _) = prepare_scrollable_list(
                &ui,
                24.,
                100.,
                160.,
                56.,
                entries,
                actor,
                &mut 0,
                &mut 0,
                0,
                false,
                UiPointer {
                    wheel,
                    ..UiPointer::new([30., 110.], true, true)
                },
                None,
                &mut CombatListCursor::default(),
                true,
                "",
            );
            let screen = PreparedCombatFrame {
                layers: vec![CombatLayer::SelectorList(CombatSelectorKind::Magic, list)],
                modal: Some(CombatModal::Magic),
            };
            let mut inspection = CombatInspection::new(&ui, true);
            screen.inspect(&mut inspection);
            inspection.publish(agent);
            let AgentResponse::UiInspection(frame) =
                agent.dispatch(AgentCommand::InspectUi, COMBAT_TAB, false, false)
            else {
                panic!("expected selector inspection");
            };
            (frame["nodes"][0].clone(), picked)
        };
        let take = || std::mem::take(&mut *recording.calls.borrow_mut());
        for (replacement, actor, scroll) in [
            (&rows[..], 1, 1),
            (&another_category[..], 1, 0),
            (&rows[..], 2, 0),
        ] {
            let (first, picked) = publish(&mut agent, &rows, 1, 0.);
            assert_eq!(picked, None);
            assert_eq!(first["row_index"], 0);
            assert_eq!(first["interactive"], true);
            assert_eq!(first["enabled"], false);
            assert_eq!(first["hovered"], true);
            assert_eq!(first["selected"], true);
            assert!(matches!(
                agent.dispatch(
                    AgentCommand::HighlightUi(UiHighlightParams::Set {
                        layer: "selector_list".into(),
                        id: 0,
                        tree_index: Some(0),
                    }),
                    COMBAT_TAB,
                    false,
                    false,
                ),
                AgentResponse::Ok
            ));
            publish(&mut agent, &rows, 1, 0.);
            assert!(!take().is_empty());

            let (rebound, _) = publish(&mut agent, replacement, actor, -(scroll as f32));
            assert_eq!(rebound["id"], first["id"]);
            assert_eq!(rebound["bounds"], first["bounds"]);
            assert_eq!(rebound["row_index"], scroll);
            assert_ne!(rebound["binding_key_text"], first["binding_key_text"]);
            assert!(take().is_empty());
            publish(&mut agent, &rows, 1, 0.);
            assert!(take().is_empty());
        }
    }

    use super::*;
    use crate::openpal4::gameplay::{
        GameplayCatalog, MagicDefinition, PropertyDefinition, StuntDefinition,
    };

    #[test]
    fn popup_bitmap_run_centers_the_sign_and_all_digits_at_the_current_scale() {
        let short = centered_number_cell("-7", (400.0, 300.0), (800.0, 600.0), 1.0);
        assert_eq!(
            (short.x, short.y, short.w, short.h),
            (381.0, 287.5, 19.0, 25.0)
        );
        let long = centered_number_cell("+123", (800.0, 450.0), (1600.0, 900.0), 1.5);
        assert_eq!(
            (long.x, long.y, long.w, long.h),
            (686.0, 421.875, 57.0, 56.25)
        );
    }

    #[test]
    fn prepared_quick_combat_replays_the_sampled_sequence_frame() {
        use radiance_scripting::services::ui_host_recording::{RecordingUiHost, UiCall};

        let frame = CombatChromeAtlas {
            com_id: 17,
            uv_rects: HashMap::from([("xiaoyouxikuang".into(), (0., 0., 1., 1.))]),
            pending_forgets: Default::default(),
        };
        let sequence = CombatChromeAtlas {
            com_id: 18,
            uv_rects: HashMap::from([
                ("tianhea".into(), (0., 0., 0.5, 1.)),
                ("tianheb".into(), (0.5, 0., 1., 1.)),
            ]),
            pending_forgets: Default::default(),
        };
        let (recording, ui) = RecordingUiHost::create();
        let take = || std::mem::take(&mut *recording.calls.borrow_mut());
        let old = PreparedCombatOverlay::quick_combat(
            Some(&frame),
            Some(&sequence),
            None,
            [800., 600.],
            0.,
        );
        assert!(take().is_empty());
        old.paint(&ui);
        let expected = take();
        assert!(matches!(expected.as_slice(), [
            UiCall::FillRect { .. },
            UiCall::ImageRect { texture_com_id: 17, x0, y0, .. },
            UiCall::ImageRect { texture_com_id: 18, x0: tx, y0: ty, u0, .. },
        ] if (*x0, *y0, *tx, *ty, *u0) == (299., 172., 321., 196., 0.)));

        PreparedCombatOverlay::quick_combat(
            Some(&frame),
            Some(&sequence),
            None,
            [1440., 900.],
            0.16,
        )
        .paint(&ui);
        assert!(take().iter().any(
            |call| matches!(call, UiCall::ImageRect { texture_com_id: 18, u0, .. } if *u0 == 0.5)
        ));
        old.paint(&ui);
        assert_eq!(take(), expected);
    }

    #[test]
    fn prepared_combat_prompts_preserve_press_edges_and_the_outgoing_draws() {
        use radiance_scripting::services::ui_host_recording::{RecordingUiHost, UiCall};

        let (recording, ui) = RecordingUiHost::create();
        let take = || std::mem::take(&mut *recording.calls.borrow_mut());
        let labels = |calls: &[UiCall]| {
            calls
                .iter()
                .filter_map(|call| match call {
                    UiCall::TextAt { s, .. } => Some(s.clone()),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let size = [800., 600.];
        let yes = UiPointer::new([280., 368.], true, true);
        let (prompt, choice) = PreparedCombatOverlay::automatic_entry(size, yes, "Enter?");
        assert_eq!(choice, Some(true));
        prompt.paint(&ui);
        let pressed_yes = take();
        assert_eq!(labels(&pressed_yes), ["Enter?", "是"]);
        let no = UiPointer::new([480., 380.], true, true);
        let (prompt_no, choice) = PreparedCombatOverlay::automatic_entry(size, no, "New prompt");
        assert_eq!(choice, Some(false));
        prompt_no.paint(&ui);
        assert_eq!(labels(&take()), ["New prompt", "是", "否"]);
        let right_edge = UiPointer::new([360., 368.], true, true);
        assert_eq!(
            PreparedCombatOverlay::automatic_entry(size, right_edge, "Enter?").1,
            None
        );
        prompt.paint(&ui);
        assert_eq!(take(), pressed_yes);

        let edge = UiPointer::new([648., 448.], true, true);
        let (dialogue, dismiss) =
            PreparedCombatOverlay::dialogue(None, "Speaker", "First line", size, edge);
        assert!(dismiss);
        dialogue.paint(&ui);
        let old = take();
        assert_eq!(labels(&old), ["Speaker", "First line", "继续 [Space]"]);
        let release = UiPointer {
            x: edge.x,
            y: edge.y,
            released: true,
            ..UiPointer::default()
        };
        let (after, dismiss) =
            PreparedCombatOverlay::dialogue(None, "", "Next line", size, release);
        assert!(!dismiss);
        after.paint(&ui);
        assert_eq!(labels(&take()), ["Next line", "继续 [Space]"]);
        dialogue.paint(&ui);
        assert_eq!(take(), old);
    }

    #[test]
    fn prepared_popups_replay_projected_art_and_skip_unprojectable_numbers() {
        use radiance_scripting::services::ui_host_recording::{RecordingUiHost, UiCall};

        let digits = CombatChromeAtlas {
            com_id: 17,
            uv_rects: HashMap::from([
                ("-".into(), (0., 0., 0.5, 1.)),
                ("7".into(), (0.5, 0., 1., 1.)),
            ]),
            pending_forgets: Default::default(),
        };
        let calligraphy = CombatChromeAtlas {
            com_id: 18,
            uv_rects: HashMap::from([("luokong".into(), (0., 0., 1., 1.))]),
            pending_forgets: Default::default(),
        };
        let atlases = || CombatPopupAtlases {
            calligraphy: Some(&calligraphy),
            role_damage: None,
            monster_damage: Some(&digits),
            heal: None,
            mp_heal: None,
        };
        let mut popups = [
            CombatPopup::for_ui_test(PopupKind::Damage, "-27", Some((0.5, 0.5))),
            CombatPopup::for_ui_test(PopupKind::Miss, "Miss", Some((0.5, 0.5))),
            CombatPopup::for_ui_test(PopupKind::Heal, "Unprojectable", None),
            CombatPopup::for_ui_test(PopupKind::Status, "Status", None),
        ];
        popups[0].age = 0.75;
        popups[1].age = 1.5;
        popups[1].lifetime = 2.;
        let (recording, ui) = RecordingUiHost::create();
        let take = || std::mem::take(&mut *recording.calls.borrow_mut());
        let old = PreparedCombatPopups::prepare(&popups, atlases(), [800., 600.], |_| None);
        assert!(take().is_empty());
        old.paint(&ui);
        let expected = take();
        assert!(
            matches!(expected.as_slice(), [
            UiCall::TintedImageRect { texture_com_id: 17, rect: first, color: fade, .. },
            UiCall::TintedImageRect { texture_com_id: 17, rect: second, .. },
            UiCall::TintedImageRect { texture_com_id: 18, color: miss, .. },
            UiCall::TextAt { s: shadow, .. }, UiCall::TextAt { s: label, .. },
        ] if first.iter().zip([371.5, 227.5, 390.5, 252.5]).all(|(got, want)| (got - want).abs() < 0.001)
            && second[0] == first[2] && fade[3] == 0.75 && miss[3] == 0.5
            && shadow == "Status" && label == "Status"),
            "{expected:?}"
        );
        popups[0].age = 1.;
        popups[3].text = "Changed".into();
        PreparedCombatPopups::prepare(&popups, atlases(), [1440., 900.], |_| None).paint(&ui);
        assert_ne!(take(), expected);
        old.paint(&ui);
        assert_eq!(take(), expected);
    }

    #[test]
    fn prepared_offscreen_enemy_strip_replays_the_pressed_card() {
        use radiance_scripting::services::ui_host_recording::{RecordingUiHost, UiCall};

        let mut sim = atb_test_sim();
        sim.combatants[0].hp = 25;
        sim.combatants[0].stats.max_hp = 100;
        sim.combatants[0].statuses.push(ActiveStatus {
            kind: StatusKind::Bound,
            ..Default::default()
        });
        let edge = [786., 108.];
        let (old, picked) = PreparedEnemyStrip::prepare(
            &sim,
            None,
            None,
            [800., 600.],
            UiPointer::new(edge, true, true),
        );
        assert_eq!(picked, Some(0));
        let nodes = old.tree.inspect_frame(&old.frame);
        assert_eq!(nodes[0].binding_key, Some(0));
        assert!(nodes[0].interactive && nodes[0].hovered);
        let (recording, ui) = RecordingUiHost::create();
        let take = || std::mem::take(&mut *recording.calls.borrow_mut());
        old.paint(&ui);
        let expected = take();
        assert!(
            expected
                .iter()
                .any(|call| matches!(call, UiCall::TextAt { s, .. } if s == "25/100"))
        );
        assert!(
            expected
                .iter()
                .any(|call| matches!(call, UiCall::TextAt { s, .. } if s == "[定]"))
        );
        let release = UiPointer {
            x: edge[0],
            y: edge[1],
            released: true,
            ..UiPointer::default()
        };
        assert_eq!(
            PreparedEnemyStrip::prepare(&sim, None, None, [800., 600.], release).1,
            None
        );
        sim.combatants[0].hp = 0;
        let (empty, picked) = PreparedEnemyStrip::prepare(&sim, None, None, [1440., 900.], release);
        assert_eq!(picked, None);
        empty.paint(&ui);
        assert!(take().is_empty());
        old.paint(&ui);
        assert_eq!(take(), expected);
    }

    #[test]
    fn calligraphy_centers_its_sprite_and_holds_before_fading() {
        let rect = calligraphy_rect((400.0, 300.0), (800.0, 600.0));
        assert_eq!((rect.x, rect.y, rect.w, rect.h), (357.0, 273.0, 86.0, 54.0));
        for kind in [PopupKind::Miss, PopupKind::Immune, PopupKind::Counter] {
            for (age, alpha) in [(0.5, 1.0), (1.0, 1.0), (1.5, 0.5), (2.0, 0.0)] {
                assert_eq!(popup_opacity(kind, age, 2.0), alpha);
            }
        }
    }

    #[test]
    fn defeat_banner_submits_the_authored_sprite_bounds_and_fade() {
        use radiance_scripting::services::ui_host_recording::{RecordingUiHost, UiCall};

        let atlas = CombatChromeAtlas {
            com_id: 17,
            uv_rects: HashMap::from([("zhangdoushibai".into(), (0.0, 0.0, 0.5, 1.0))]),
            pending_forgets: Default::default(),
        };
        for (w, h, age, expected_rect, expected_alpha) in [
            (800.0, 600.0, 1.0, [324.5, 47.5, 475.5, 512.5], 1.0),
            (1600.0, 900.0, 1.5, [649.0, 71.25, 951.0, 768.75], 0.5),
        ] {
            let (recorder, ui) = RecordingUiHost::create();
            prepare_defeat_banner(Some(&atlas), age, [w, h]).paint(&ui);
            assert!(recorder.calls.borrow().iter().any(|call| matches!(
                call,
                UiCall::TintedImageRect { texture_com_id: 17, rect, color, .. }
                    if *rect == expected_rect && *color == [1.0, 1.0, 1.0, expected_alpha]
            )));
        }
    }

    #[test]
    fn prepared_game_over_replays_backing_artwork_and_sampled_fade_in_order() {
        use radiance_scripting::services::ui_host_recording::{RecordingUiHost, UiCall};

        let assets = CombatHudAssets {
            combat_over: Some(CombatChromeAtlas {
                com_id: 17,
                uv_rects: HashMap::from([("full".into(), (0., 0., 1., 1.))]),
                pending_forgets: Default::default(),
            }),
            ..Default::default()
        };
        let input = CombatFrameInput {
            viewport: [800., 600.],
            pointer: UiPointer::disabled(),
            cancel: false,
        };
        let (recording, ui) = RecordingUiHost::create();
        let take = || std::mem::take(&mut *recording.calls.borrow_mut());
        let early = prepare_game_over(input, &assets, 0.75);
        assert!(matches!(early.modal, Some(CombatModal::GameOver)));
        assert!(take().is_empty());
        early.paint(&ui);
        let expected = take();
        let black = |a| UiCall::FillRect {
            x0: 0.,
            y0: 0.,
            x1: 800.,
            y1: 600.,
            r: 0.,
            g: 0.,
            b: 0.,
            a,
        };
        assert_eq!(
            expected,
            [
                black(1.),
                UiCall::ImageRect {
                    texture_com_id: 17,
                    x0: 0.,
                    y0: 0.,
                    x1: 800.,
                    y1: 600.,
                    u0: 0.,
                    v0: 0.,
                    u1: 1.,
                    v1: 1.,
                },
                black(0.25),
            ]
        );
        prepare_game_over(input, &assets, 0.25).paint(&ui);
        assert_eq!(take().last(), Some(&black(0.75)));
        early.paint(&ui);
        assert_eq!(take(), expected);
    }

    fn settlement_fixture() -> BattleSettlement {
        BattleSettlement {
            outcome: BattleOutcome::Victory,
            score: 235,
            grade: CombatGrade::Special,
            total_base_exp: 100,
            exp_per_role: [(0, 100)].into(),
            pre_exp_per_role: [(0, 0)].into(),
            level_ups: vec![(0, 1, 2)],
            learned_skills: vec![],
            money_gained: 42,
            items_gained: vec![(1, 2)],
            grade_bonus_items: vec![(2, 3)],
            grade_bonus_item: Some(2),
            defeated_monster_ids: vec![],
        }
    }

    #[test]
    #[ignore = "requires the owned retail PAL4 combat ending layout"]
    fn stock_settlement_replays_previous_rewards_and_respects_reveal_boundaries() {
        use crate::loaders::cegui::ui_layout_handle::UiLayoutHandle;
        use crate::openpal4::platforms::tests::UnrenderedFactory;
        use radiance_scripting::services::ui_host_recording::{RecordingUiHost, UiCall};

        let vfs = packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
        let cache = Rc::new(RefCell::new(ImguiTextureCache::new(Rc::new(
            UnrenderedFactory(false),
        ))));
        let layout = CombatLayout::from_handle(
            UiLayoutHandle::try_create(&vfs, "/gamedata/ui/layouts/CombatEndingWindow.xml", cache)
                .unwrap(),
        );
        let stamp = CombatChromeAtlas {
            com_id: 987,
            uv_rects: HashMap::from([("tedeng2".into(), (0., 0., 1., 1.))]),
            pending_forgets: Default::default(),
        };
        let sim = party_test_sim();
        let mut settlement = settlement_fixture();
        let (recorder, ui) = RecordingUiHost::create();
        let take = || std::mem::take(&mut *recorder.calls.borrow_mut());
        let prepare = |settlement: &BattleSettlement, age, size, pointer| {
            prepare_settlement(
                &ui,
                &sim,
                settlement,
                age,
                None,
                Some(&stamp),
                Some(&layout),
                size,
                pointer,
            )
        };
        for (age, score, grade, loot, level_up) in [
            (0.149, false, false, false, false),
            (0.15, true, false, false, false),
            (0.449, true, false, false, false),
            (0.45, true, true, false, false),
            (0.749, true, true, false, false),
            (0.75, true, true, true, false),
            (1.049, true, true, true, false),
            (1.05, true, true, true, true),
        ] {
            let (frame, dismiss) = prepare(&settlement, age, [800., 600.], UiPointer::disabled());
            assert!(!dismiss);
            frame.paint(&ui);
            let calls = take();
            let text = |value: &str| {
                calls
                    .iter()
                    .position(|call| matches!(call, UiCall::TextAt { s, .. } if s == value))
            };
            let stamp = calls.iter().position(|call| {
                matches!(
                    call,
                    UiCall::ImageRect {
                        texture_com_id: 987,
                        ..
                    }
                )
            });
            assert!(matches!(
                calls.first(),
                Some(UiCall::FillRect { a: 0.45, .. })
            ));
            assert_eq!(text("评分 235").is_some(), score);
            assert_eq!(stamp.is_some(), grade);
            assert_eq!(text("获得金钱  +42 文").is_some(), loot);
            assert_eq!(text("评价奖励 x3").is_some(), loot);
            assert_eq!(text("物品 x2").is_some(), loot);
            assert_eq!(
                calls.iter().any(|call| matches!(call,
                    UiCall::TextAt { s, r: 0.92, g: 0.65, .. } if s.contains("升级!"))),
                level_up
            );
            if loot {
                assert!(stamp.unwrap() < text("评分 235").unwrap());
                assert!(text("评价奖励 x3").unwrap() < text("物品 x2").unwrap());
            }
        }
        let (old, dismiss) = prepare(
            &settlement,
            0.45,
            [800., 600.],
            UiPointer::new([1., 1.], true, true),
        );
        assert!(dismiss);
        old.paint(&ui);
        let expected = take();
        settlement.score = 7;
        settlement.money_gained = 0;
        settlement.items_gained.clear();
        let (next, _) = prepare(&settlement, 1.05, [1440., 900.], UiPointer::disabled());
        next.paint(&ui);
        assert_ne!(take(), expected);
        old.paint(&ui);
        assert_eq!(take(), expected);
    }

    #[test]
    fn fallback_settlement_requires_continue_but_does_not_delay_rewards() {
        use radiance_scripting::services::ui_host_recording::{RecordingUiHost, UiCall};

        let (recorder, ui) = RecordingUiHost::create();
        let sim = party_test_sim();
        let settlement = settlement_fixture();
        let prepare = |pos| {
            prepare_settlement(
                &ui,
                &sim,
                &settlement,
                0.,
                None,
                None,
                None,
                [800., 600.],
                UiPointer::new(pos, true, true),
            )
        };
        assert!(!prepare([1., 1.]).1);
        assert!(!prepare([470.01, 438.]).1);
        let (frame, dismiss) = prepare([470., 438.]);
        assert!(dismiss);
        frame.paint(&ui);
        let calls = recorder.calls.borrow();
        assert!(
            calls
                .iter()
                .any(|call| matches!(call, UiCall::TextAt { s, .. } if s == "物品 x2"))
        );
        assert!(matches!(calls.last(), Some(UiCall::TextAt { s, .. }) if s == "继续 [Enter]"));
    }

    #[test]
    fn eft_fallback_filters_before_paint_and_replays_halo_then_core() {
        use super::super::eft_player::EftParticleSprite;
        use radiance::math::Vec3;
        use radiance_scripting::services::ui_host_recording::{RecordingUiHost, UiCall};

        let sprite = |x, alpha, additive| EftParticleSprite {
            world_pos: Vec3::new(x, 0., 0.),
            size: [1., 1000.],
            rgba: [0.9, 0.2, 0.3, alpha],
            additive,
        };
        let frame = prepare_vfx_bursts(
            [
                sprite(0.25, 1., true),
                sprite(0., 0.02, false),
                sprite(-1., 1., true),
                sprite(0.75, 0.5, false),
            ],
            [800., 600.],
            |pos| {
                assert_ne!(pos.x, 0., "transparent particles must not be projected");
                (pos.x > 0.).then_some((pos.x, 0.5))
            },
        )
        .unwrap();
        let (recorder, ui) = RecordingUiHost::create();
        let take = || std::mem::take(&mut *recorder.calls.borrow_mut());
        frame.paint(&ui);
        let expected = take();
        assert!(matches!(expected.as_slice(), [
                UiCall::FillRect { x0: 197.5, x1: 202.5, y0: 258., y1: 342., r: 0.9, a: first, .. },
                UiCall::FillRect { x0: 198.5, x1: 201.5, r: 1., a: second, .. },
                UiCall::FillRect { x0: 597.5, x1: 602.5, r: 0.9, a: third, .. },
                UiCall::FillRect { x0: 598.5, x1: 601.5, r: 1., a: fourth, .. },
            ] if [*first, *second, *third, *fourth] == [0.92 * 0.45, 0.92 * 0.90, 0.5 * 0.45, 0.5 * 0.72]));
        assert!(prepare_vfx_bursts([sprite(0.5, 1., true)], [1440., 900.], |_| None).is_none());
        frame.paint(&ui);
        assert_eq!(take(), expected);
    }
    #[test]
    fn numeric_popups_hold_then_fade_like_the_native_update() {
        for kind in [
            PopupKind::Damage,
            PopupKind::Crit,
            PopupKind::Heal,
            PopupKind::MpHeal,
        ] {
            for (age, opacity) in [
                (0.25, 1.0),
                (0.5, 1.0),
                (0.75, 0.75),
                (1.25, 0.25),
                (1.5, 0.0),
            ] {
                assert_eq!(popup_opacity(kind, age, 1.5), opacity);
            }
        }
    }

    #[test]
    fn bitmap_digit_glyph_key_maps_plus_and_minus_per_native_fonts() {
        // `HpInc.font` / `MpInc.font` map Codepoint 43 ('+') -> Image="-".
        assert_eq!(bitmap_digit_glyph_key('+'), Some("-"));
        // `RoleHpDec.font` / `MonsterHpDec.font` map Codepoint 45 ('-') -> Image="-".
        assert_eq!(bitmap_digit_glyph_key('-'), Some("-"));
        assert_eq!(bitmap_digit_glyph_key('0'), Some("0"));
        assert_eq!(bitmap_digit_glyph_key('9'), Some("9"));
        assert_eq!(bitmap_digit_glyph_key(' '), None);
    }

    #[test]
    fn auto_target_matches_pal4_db_target_enum() {
        // `pal4_dump.exe` `0x53bba0` jump table `0x53bc78`:
        // 0 = Self, 1 = Single Ally (pick), 2 = Single Enemy (pick), 3 = All Allies, 4 = All Enemies
        assert_eq!(auto_target_for_code(0), Some(CombatTarget::SelfOnly));
        assert_eq!(auto_target_for_code(1), None);
        assert_eq!(auto_target_for_code(2), None);
        assert_eq!(auto_target_for_code(3), Some(CombatTarget::AllAllies));
        assert_eq!(auto_target_for_code(4), Some(CombatTarget::AllEnemies));
    }

    #[test]
    fn target_pick_spec_matches_cb_select_pick_actor_it() {
        let mut gp = GameplayCatalog::default();
        gp.magics.insert(
            101,
            MagicDefinition {
                id: 101,
                name: "冰咒".into(),
                description: String::new(),
                prop: String::new(),
                element: 0,
                need_total_used_point: 0,
                need_point: 0,
                parent_magic: 0,
                attached_skill: 0,
                consumed_mp: 10,
                target: 2,
                ai_cmd_type: 1,
            },
        );
        gp.magics.insert(
            102,
            MagicDefinition {
                id: 102,
                name: "烟水还魂".into(),
                description: String::new(),
                prop: String::new(),
                element: 0,
                need_total_used_point: 0,
                need_point: 0,
                parent_magic: 0,
                attached_skill: 0,
                consumed_mp: 25,
                target: 1,
                ai_cmd_type: 5,
            },
        );
        gp.properties.insert(
            201,
            PropertyDefinition {
                id: 201,
                name: "还魂香".into(),
                description: String::new(),
                detail: String::new(),
                category: 0,
                ai_cmd_type: 5,
                target: 1,
                model: String::new(),
                texture: String::new(),
                usable_by: [true; 4],
                usable_in_menu: true,
                droppable: true,
                price: 100,
                skill_id: 0,
            },
        );
        gp.stunts.insert(
            301,
            StuntDefinition {
                id: 301,
                name: "复活特技".into(),
                description: String::new(),
                prop: String::new(),
                level_limits: [0; 4],
                consumed_rage: 30,
                ai_cmd_type: 5,
                target: 1,
            },
        );

        assert_eq!(
            target_pick_spec(PendingTargetAction::Attack, &gp),
            TargetPickSpec {
                side: CombatSide::Enemy,
                alive_only: true
            }
        );
        assert_eq!(
            target_pick_spec(PendingTargetAction::Magic(101), &gp),
            TargetPickSpec {
                side: CombatSide::Enemy,
                alive_only: true
            }
        );
        assert_eq!(
            target_pick_spec(PendingTargetAction::Magic(102), &gp),
            TargetPickSpec {
                side: CombatSide::Player,
                alive_only: false
            }
        );
        assert_eq!(
            target_pick_spec(PendingTargetAction::Item(201), &gp),
            TargetPickSpec {
                side: CombatSide::Player,
                alive_only: false
            }
        );
        assert_eq!(
            target_pick_spec(PendingTargetAction::Stunt(301), &gp),
            TargetPickSpec {
                side: CombatSide::Player,
                alive_only: false
            }
        );
    }

    #[test]
    fn combat_item_tabs_and_can_use_in_combat_match_native() {
        // `Property::canUseInCombat` (`0x4e4e40`): `AI_CMD_TYPE < 6`.
        let mk_prop = |id: i32, category: i32, ai_cmd_type: i32| PropertyDefinition {
            id,
            name: format!("P{id}"),
            description: String::new(),
            detail: String::new(),
            category,
            ai_cmd_type,
            target: 1,
            model: String::new(),
            texture: String::new(),
            usable_by: [true; 4],
            usable_in_menu: true,
            droppable: true,
            price: 10,
            skill_id: 1,
        };
        assert!(mk_prop(1, 0, 0).can_use_in_combat());
        assert!(mk_prop(2, 0, 5).can_use_in_combat());
        assert!(!mk_prop(3, 2, 6).can_use_in_combat());
        assert!(!mk_prop(4, 3, 7).can_use_in_combat());

        // `CombatPropertySelectWindow::setTab` (`0x553320`) / `hasUsableItemsInTab` (`0x553610`):
        // tab order is Cure (0), Auxiliary (2), Attackable (1).
        assert_eq!(resolve_combat_item_tab(None, |c| c == 2 || c == 1), 2);
        assert_eq!(resolve_combat_item_tab(None, |c| c == 1), 1);
        assert_eq!(resolve_combat_item_tab(None, |_| false), 0);
        assert_eq!(resolve_combat_item_tab(Some(1), |c| c == 1 || c == 0), 1);
        // If the selected tab becomes empty, fall back to the first populated tab.
        assert_eq!(resolve_combat_item_tab(Some(1), |c| c == 0), 0);

        // `CombatMagicSelectWindow` (`0x55203d`) & `CombatStuntSelectWindow` (`0x553e1d`):
        // skip `AI_CMD_TYPE` 3 and 6.
        assert!(is_combat_selectable_ai_cmd_type(0));
        assert!(is_combat_selectable_ai_cmd_type(1));
        assert!(is_combat_selectable_ai_cmd_type(2));
        assert!(!is_combat_selectable_ai_cmd_type(3));
        assert!(is_combat_selectable_ai_cmd_type(4));
        assert!(is_combat_selectable_ai_cmd_type(5));
        assert!(!is_combat_selectable_ai_cmd_type(6));

        // `CombatMagicSelectWindow::show` (`0x551b1a`) & `setTab` (`0x552520`):
        // always pick the first populated element tab in 0..5 order.
        assert_eq!(resolve_combat_magic_tab(None, |e| e == 2 || e == 4), 2);
        assert_eq!(resolve_combat_magic_tab(Some(4), |e| e == 2 || e == 4), 4);
        assert_eq!(resolve_combat_magic_tab(Some(3), |e| e == 2 || e == 4), 2);
        assert_eq!(resolve_combat_magic_tab(None, |_| false), 0);

        // Native Left/Right tab cycling (`0x552940`/`0x5537a1`) skips empty tabs & wraps.
        assert_eq!(cycle_combat_magic_tab(2, 1, |e| e == 2 || e == 4), 4);
        assert_eq!(cycle_combat_magic_tab(4, 1, |e| e == 2 || e == 4), 2);
        assert_eq!(cycle_combat_magic_tab(2, -1, |e| e == 2 || e == 4), 4);
        assert_eq!(cycle_combat_item_tab(0, 1, |c| c == 0 || c == 1), 1);
        assert_eq!(cycle_combat_item_tab(1, 1, |c| c == 0 || c == 1), 0);
        assert_eq!(cycle_combat_item_tab(0, -1, |c| c == 0 || c == 2), 2);

        // Native Up/Down list cursor (`0x552980`/`0x5537da`/`0x554659`) tracks viewport scroll.
        let mut sel = 0usize;
        let mut scroll = 0usize;
        step_submenu_selection(&mut sel, &mut scroll, 6, 3, -1);
        assert_eq!((sel, scroll), (5, 3));
        step_submenu_selection(&mut sel, &mut scroll, 6, 3, 1);
        assert_eq!((sel, scroll), (0, 0));
    }

    #[test]
    fn status_icon_sprite_matches_pal4_28_entry_table() {
        // `pal4_dump.exe` (`0x54ab80..0x54b600`, `ResetCombatIcon`, lookup at `0x54c742`):
        // 1-based `STATUS_ID` indexes directly into the 28 `kuang_0.imageset` icons.
        let mk = |status_id: i32, kind: StatusKind| ActiveStatus {
            status_id,
            kind,
            ..Default::default()
        };
        assert_eq!(status_icon_sprite(&mk(1, StatusKind::Bound)), Some("ding"));
        assert_eq!(status_icon_sprite(&mk(2, StatusKind::Seal)), Some("feng"));
        assert_eq!(
            status_icon_sprite(&mk(3, StatusKind::Forbidden)),
            Some("jing")
        );
        assert_eq!(
            status_icon_sprite(&mk(12, StatusKind::ReflectMagic)),
            Some("jin")
        );
        assert_eq!(
            status_icon_sprite(&mk(15, StatusKind::StatMod)),
            Some("ying")
        );
        assert_eq!(
            status_icon_sprite(&mk(16, StatusKind::StatMod)),
            Some("ning")
        );
        assert_eq!(
            status_icon_sprite(&mk(17, StatusKind::StatMod)),
            Some("bi2")
        );
        assert_eq!(
            status_icon_sprite(&mk(18, StatusKind::StatMod)),
            Some("sheng")
        );
        assert_eq!(
            status_icon_sprite(&mk(19, StatusKind::StatMod)),
            Some("wu1")
        );
        assert_eq!(
            status_icon_sprite(&mk(28, StatusKind::StatMod)),
            Some("ling2")
        );
        // Fallback when status_id == 0 matches the same Forbidden/ReflectMagic sprites.
        assert_eq!(
            status_icon_sprite(&mk(0, StatusKind::Forbidden)),
            Some("jing")
        );
        assert_eq!(
            status_icon_sprite(&mk(0, StatusKind::ReflectMagic)),
            Some("jin")
        );
    }

    #[test]
    fn role_portrait_tint_matches_binary_colors_and_priority() {
        use super::super::state::CombatantStats;
        let mut c = Combatant {
            id: 0,
            side: CombatSide::Player,
            slot: 0,
            role_slot: Some(0),
            monster_id: None,
            name: "云天河".to_string(),
            model: "101".to_string(),
            is_boss: false,
            ai_type: 0,
            stats: CombatantStats {
                max_hp: 500,
                max_mp: 100,
                ..Default::default()
            },
            hp: 500,
            mp: 100,
            rage: 0,
            atb_progress: 0.0,
            defending: false,
            fled: false,
            action_count: 0,
            pending_extra_attacks: 0,
            statuses: Vec::new(),
            magics: Vec::new(),
            stunts: Vec::new(),
            equip_skills: Vec::new(),
            equipped_weapon: None,
            physical_atk_target: 0,
            physical_atk_range: 0,
            experience_reward: 0,
            atk_added_rage: 0,
            stealable_item_id: 0,
            stealable_item_count: 0,
            stealable_money: 0,
            acted_count: 0,
            took_damage: false,
        };

        // Normal full HP -> untinted white.
        assert_eq!(role_portrait_tint(&c, false), [1.0, 1.0, 1.0, 1.0]);

        // Wounded (30% > 20%) -> still untinted white.
        c.hp = 150;
        assert_eq!(role_portrait_tint(&c, false), [1.0, 1.0, 1.0, 1.0]);

        // Critical HP (<= 20%) -> 0.5s pulse between (147,145,202) and (209,206,233).
        c.hp = 100;
        assert_eq!(
            role_portrait_tint(&c, false),
            [147.0 / 255.0, 145.0 / 255.0, 202.0 / 255.0, 1.0]
        );
        assert_eq!(
            role_portrait_tint(&c, true),
            [209.0 / 255.0, 206.0 / 255.0, 233.0 / 255.0, 1.0]
        );
        c.stats.max_hp = 50_000_004;
        c.hp = 10_000_001;
        assert_eq!(role_portrait_tint(&c, false), [1.0, 1.0, 1.0, 1.0]);

        // Poison overrides Critical HP tint, matching all 5 native RGB values.
        c.stats.max_hp = 500;
        c.hp = 100;
        for (kind, expected) in [
            (
                StatusKind::WaterPoison,
                [107.0 / 255.0, 145.0 / 255.0, 235.0 / 255.0, 1.0],
            ),
            (
                StatusKind::FirePoison,
                [230.0 / 255.0, 130.0 / 255.0, 100.0 / 255.0, 1.0],
            ),
            (
                StatusKind::ThunderPoison,
                [205.0 / 255.0, 150.0 / 255.0, 230.0 / 255.0, 1.0],
            ),
            (
                StatusKind::AirPoison,
                [161.0 / 255.0, 210.0 / 255.0, 144.0 / 255.0, 1.0],
            ),
            (
                StatusKind::EarthPoison,
                [200.0 / 255.0, 144.0 / 255.0, 64.0 / 255.0, 1.0],
            ),
        ] {
            c.statuses = vec![ActiveStatus {
                kind,
                ..Default::default()
            }];
            assert_eq!(role_portrait_tint(&c, true), expected);
        }

        // Dead overrides Poison and Critical HP -> pure black (0, 0, 0, 1).
        c.hp = 0;
        assert_eq!(role_portrait_tint(&c, true), [0.0, 0.0, 0.0, 1.0]);
    }

    #[test]
    fn target_pick_candidates_and_build_command_cover_allies_revive_and_enemies() {
        use super::super::catalog::CombatCatalog;
        use super::super::state::{BattleConfig, CombatantStats};
        use crate::openpal4::gameplay::{GameplayCatalog, MagicDefinition};
        use std::rc::Rc;

        let mut gp = GameplayCatalog::default();
        gp.magics.insert(
            101,
            MagicDefinition {
                id: 101,
                name: "Heal".to_string(),
                description: String::new(),
                prop: String::new(),
                element: 0,
                need_total_used_point: 0,
                need_point: 0,
                parent_magic: 0,
                attached_skill: 0,
                consumed_mp: 0,
                target: 1,      // Single Ally
                ai_cmd_type: 2, // Cure (alive_only = true)
            },
        );
        gp.magics.insert(
            102,
            MagicDefinition {
                id: 102,
                name: "Revive".to_string(),
                description: String::new(),
                prop: String::new(),
                element: 0,
                need_total_used_point: 0,
                need_point: 0,
                parent_magic: 0,
                attached_skill: 0,
                consumed_mp: 0,
                target: 1,      // Single Ally
                ai_cmd_type: 5, // Revive (alive_only = false)
            },
        );

        let mk = |id: CombatantId, side: CombatSide, hp: i32| Combatant {
            id,
            side,
            slot: id as usize,
            role_slot: (side == CombatSide::Player).then_some(id as usize),
            monster_id: (side == CombatSide::Enemy).then_some(1000 + id as i32),
            name: format!("C{id}"),
            model: "101".to_string(),
            is_boss: false,
            ai_type: 0,
            stats: CombatantStats {
                max_hp: 100,
                max_mp: 50,
                ..Default::default()
            },
            hp,
            mp: 50,
            rage: 0,
            atb_progress: 0.0,
            defending: false,
            fled: false,
            action_count: 0,
            pending_extra_attacks: 0,
            statuses: Vec::new(),
            magics: Vec::new(),
            stunts: Vec::new(),
            equip_skills: Vec::new(),
            equipped_weapon: None,
            physical_atk_target: 0,
            physical_atk_range: 0,
            experience_reward: 0,
            atk_added_rage: 0,
            stealable_item_id: 0,
            stealable_item_count: 0,
            stealable_money: 0,
            acted_count: 0,
            took_damage: false,
        };

        let sim = BattleSimulation::from_combatants(
            Rc::new(gp),
            Rc::new(CombatCatalog::default()),
            vec![
                mk(0, CombatSide::Player, 100),
                mk(1, CombatSide::Player, 0), // dead ally
                mk(2, CombatSide::Enemy, 100),
                mk(3, CombatSide::Enemy, 0), // dead enemy
            ],
            BattleConfig::default(),
        );

        assert_eq!(
            target_pick_candidates(&sim, PendingTargetAction::Attack),
            vec![2]
        );
        assert_eq!(
            target_pick_candidates(&sim, PendingTargetAction::Magic(101)),
            vec![0]
        );
        assert_eq!(
            target_pick_candidates(&sim, PendingTargetAction::Magic(102)),
            vec![0, 1]
        );
        let revive = target_pick_spec(PendingTargetAction::Magic(102), &sim.gameplay);
        assert_eq!(resolve_pick_target(&sim, revive, None, None), Some(0));
        assert_eq!(resolve_pick_target(&sim, revive, Some(0), None), Some(0));
        assert_eq!(resolve_pick_target(&sim, revive, Some(0), Some(1)), Some(1));
        let heal = target_pick_spec(PendingTargetAction::Magic(101), &sim.gameplay);
        assert_eq!(resolve_pick_target(&sim, heal, None, None), Some(0));
        let mut hud = CombatHudInput::default();
        let revive_menu = CommandSubmenu::SelectTarget(PendingTargetAction::Magic(102));
        hud.set_submenu(revive_menu);
        hud.selector_target = Some(1);
        hud.set_submenu(CommandSubmenu::Root);
        hud.set_submenu(revive_menu);
        assert_eq!(
            resolve_pick_target(&sim, revive, hud.selector_target, None),
            Some(0)
        );
        assert_eq!(
            build_targeted_command(PendingTargetAction::Magic(102), 1),
            CombatCommand::Magic {
                magic_id: 102,
                target: CombatTarget::Single(1),
            }
        );
        assert_eq!(
            build_targeted_command(PendingTargetAction::Stunt(301), 2),
            CombatCommand::Stunt {
                stunt_id: 301,
                target: CombatTarget::Single(2),
            }
        );
        assert_eq!(
            build_targeted_command(PendingTargetAction::Item(201), 1),
            CombatCommand::Item {
                item_id: 201,
                target: CombatTarget::Single(1),
            }
        );

        // guaishuliang counts both active alive enemies and reserve_enemies (0x54c440).
        let mut sim2 = sim;
        sim2.reserve_enemies
            .push_back(mk(2009, CombatSide::Enemy, 100));
        sim2.reserve_enemies
            .push_back(mk(2010, CombatSide::Enemy, 100));
        assert_eq!(remaining_enemy_count(&sim2), 3);

        sim2.combatant_mut(2).unwrap().statuses.push(ActiveStatus {
            kind: StatusKind::Conceal,
            remaining_turns: 2,
            ..Default::default()
        });
        sim2.combatants.push(mk(5, CombatSide::Enemy, 100));
        let attack = PendingTargetAction::Attack;
        let attack_spec = target_pick_spec(attack, &sim2.gameplay);
        assert_eq!(target_pick_candidates(&sim2, attack), vec![2, 5]);
        assert_eq!(resolve_pick_target(&sim2, attack_spec, None, None), Some(2));
        assert_eq!(
            cycle_selector_target(&sim2, attack, Some(5), SelectorDirection::Forward),
            Some(2)
        );

        sim2.combatant_mut(1).unwrap().fled = true;
        assert_eq!(
            target_pick_candidates(&sim2, PendingTargetAction::Magic(102)),
            vec![0]
        );
        sim2.combatant_mut(1).unwrap().fled = false;
        let mut third_ally = mk(4, CombatSide::Player, 100);
        third_ally.slot = 2;
        third_ally.role_slot = Some(2);
        sim2.combatants.push(third_ally);
        let revive = PendingTargetAction::Magic(102);
        for (start, direction, expected) in [
            (0, SelectorDirection::Forward, 1),
            (0, SelectorDirection::Down, 4),
            (1, SelectorDirection::Forward, 4),
        ] {
            assert_eq!(
                cycle_selector_target(&sim2, revive, Some(start), direction),
                Some(expected)
            );
        }
        let healing = PendingTargetAction::Magic(101);
        assert_eq!(
            cycle_selector_target(&sim2, healing, None, SelectorDirection::Right),
            None
        );
        assert_eq!(resolve_pick_target(&sim2, heal, Some(4), Some(1)), Some(4));
        assert_eq!(
            cycle_selector_target(&sim2, healing, Some(4), SelectorDirection::Down),
            Some(0)
        );
        let selected = cycle_selector_target(&sim2, healing, Some(4), SelectorDirection::Right);
        assert_eq!(
            selected,
            Some(1),
            "Right includes the fallen ally in slot 1"
        );
        assert_eq!(command_pick_target(&sim2, healing, selected), Some(1));
        assert_eq!(resolve_pick_target(&sim2, heal, selected, None), Some(1));
        assert_eq!(
            cycle_selector_target(&sim2, healing, selected, SelectorDirection::Forward),
            selected,
            "filtered arrows leave the current selection unchanged if absent from their list"
        );
        assert_eq!(resolve_pick_target(&sim2, heal, selected, Some(4)), Some(4));
        sim2.combatant_mut(1).unwrap().fled = true;
        assert_eq!(
            cycle_selector_target(&sim2, healing, Some(4), SelectorDirection::Right),
            Some(0)
        );
        sim2.combatant_mut(2).unwrap().hp = 0;
        assert_eq!(
            cycle_selector_target(&sim2, attack, Some(5), SelectorDirection::Right),
            Some(5)
        );
    }

    #[test]
    fn panel_monster_info_matches_pal4_dump() {
        let mut monster = Combatant {
            id: 10,
            side: CombatSide::Enemy,
            slot: 0,
            role_slot: None,
            monster_id: Some(2001),
            name: "山猪".to_string(),
            model: String::new(),
            is_boss: false,
            ai_type: 0,
            stats: super::super::state::CombatantStats {
                max_hp: 250,
                max_mp: 40,
                ..Default::default()
            },
            hp: 123,
            mp: 40,
            rage: 0,
            atb_progress: 0.0,
            defending: false,
            fled: false,
            action_count: 0,
            pending_extra_attacks: 0,
            statuses: vec![ActiveStatus {
                kind: StatusKind::FirePoison,
                remaining_turns: 3,
                ..Default::default()
            }],
            magics: Vec::new(),
            stunts: Vec::new(),
            equip_skills: Vec::new(),
            equipped_weapon: None,
            physical_atk_target: 0,
            physical_atk_range: 0,
            experience_reward: 0,
            atk_added_rage: 0,
            stealable_item_id: 0,
            stealable_item_count: 0,
            stealable_money: 0,
            acted_count: 0,
            took_damage: false,
        };
        // Monster hover (`0x54c6b0..0x54c887`): name + status icons only, no HP readout.
        assert_eq!(
            panel_monster_info_content(&monster, false),
            Some(PanelMonsterInfoContent::Monster {
                title: "山猪".to_string(),
                status_sprites: vec!["huo"],
            })
        );

        // Player role (`0x54c90a..0x54c9e0`): hidden outside ally target selection,
        // and shows `cur_hp/max_hp` when selecting an ally target.
        monster.side = CombatSide::Player;
        assert_eq!(panel_monster_info_content(&monster, false), None);
        assert_eq!(
            panel_monster_info_content(&monster, true),
            Some(PanelMonsterInfoContent::AllyHp("123/250".to_string()))
        );
    }

    #[test]
    fn combat_bust_portrait_name_matches_pal4_actor_models() {
        assert_eq!(
            combat_bust_portrait_name("101", Some(0)),
            Some("zhandoutianhe")
        );
        assert_eq!(
            combat_bust_portrait_name("102", Some(0)),
            Some("zhandoutianhe2")
        );
        assert_eq!(
            combat_bust_portrait_name("103", Some(1)),
            Some("zhandoulinsha")
        );
        assert_eq!(
            combat_bust_portrait_name("104", Some(1)),
            Some("zhandoulinsha2")
        );
        // PAL4: Mengli is 106/107 (role 2), Ziying is 105 (role 3).
        assert_eq!(
            combat_bust_portrait_name("106", Some(2)),
            Some("zhandoumengli")
        );
        assert_eq!(
            combat_bust_portrait_name("107", Some(2)),
            Some("zhandoumengli2")
        );
        assert_eq!(
            combat_bust_portrait_name("105", Some(3)),
            Some("zhandouziying")
        );
        assert_eq!(
            combat_bust_portrait_name("", Some(2)),
            Some("zhandoumengli")
        );
        assert_eq!(
            combat_bust_portrait_name("", Some(3)),
            Some("zhandouziying")
        );
    }

    #[test]
    fn estimate_banner_text_width_preserves_short_cjk_centering() {
        assert!((estimate_banner_text_width("冰咒", 18.0) - 36.0).abs() < 0.01);
        assert!((estimate_banner_text_width("HP 50", 18.0) - (5.0 * 18.0 * 0.55)).abs() < 0.01);
    }
}
