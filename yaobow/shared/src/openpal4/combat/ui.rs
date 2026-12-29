//! PAL4 interactive combat HUD, command menu, target selector, and settlement overlay.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use crosscom::ComRc;
use mini_fs::MiniFs;
use radiance::{
    comdef::IUiHost,
    ui::{
        UiEvent, UiNineSlice, UiPointer, UiRect, UiSprite, UiTree, UiVisual,
        surface::draw_visual_scaled,
    },
};
use radiance_scripting::services::texture_cache::{ImguiTextureCache, next_handle_com_id};

use super::{
    battle::BattleSimulation,
    cegui_layouts::{
        CeguiButtonState, CombatCeguiLayouts, CombatLayout, ScreenRect, draw_layout_filtered,
        draw_named_widget, find_window_rect,
    },
    presentation::{CombatPresentation, PopupKind},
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

    fn draw_portrait(
        &self,
        ui: &ComRc<IUiHost>,
        c: &Combatant,
        x0: f32,
        y0: f32,
        size: f32,
    ) -> bool {
        let Some((u0, v0, u1, v1)) = self.uv_for(c) else {
            return false;
        };
        ui.image_rect(
            self.com_id as i32,
            x0,
            y0,
            x0 + size,
            y0 + size,
            u0,
            v0,
            u1,
            v1,
        );
        true
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandSubmenu {
    Root,
    Magic,
    Stunt,
    Item,
    Swap,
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

    #[allow(clippy::too_many_arguments)]
    fn draw_tinted(
        &self,
        ui: &ComRc<IUiHost>,
        name: &str,
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        rgba: [f32; 4],
    ) -> bool {
        let Some(&(u0, v0, u1, v1)) = self.uv_rects.get(name) else {
            return false;
        };
        ui.image_rect_tinted(
            self.com_id as i32,
            x0,
            y0,
            x1,
            y1,
            u0,
            v0,
            u1,
            v1,
            rgba[0],
            rgba[1],
            rgba[2],
            rgba[3],
        );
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

    /// Draw a complete non-overlapping PAL4 CEGUI 9-slice panel (`{prefix}1`..`{prefix}9`:
    /// TL, T, TR, R, BR, B, BL, L, Center) filling `(x0, y0, x1, y1)` without double-alpha seams.
    fn draw_nine_slice(
        &self,
        ui: &ComRc<IUiHost>,
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        prefix: &str,
        cw: f32,
        ch: f32,
    ) {
        let cw = cw.min((x1 - x0) * 0.45);
        let ch = ch.min((y1 - y0) * 0.45);
        let mut center = self.sprite(&format!("{prefix}9"));
        if center.texture_id == 0 {
            // Handle PAL4's native imageset typo `guaiwuxuantingkuan9` (missing trailing 'g').
            if let Some(trimmed) = prefix.strip_suffix('g') {
                center = self.sprite(&format!("{trimmed}9"));
            }
        }
        let visual = UiVisual::NineSlice(UiNineSlice {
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
        });
        draw_visual_scaled(
            ui,
            &visual,
            UiRect {
                x: x0,
                y: y0,
                width: x1 - x0,
                height: y1 - y0,
            },
            1.0,
        );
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
        for ch in digits.chars() {
            let Some(key) = bitmap_digit_glyph_key(ch) else {
                continue;
            };
            if self.draw_tinted(
                ui,
                key,
                cx,
                cell.y,
                cx + cell.w,
                cell.y + cell.h,
                [1.0, 1.0, 1.0, opacity],
            ) {
                cx += advance;
                drew_any = true;
            }
        }
        drew_any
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

#[derive(Debug)]
struct CombatListCursor {
    hover: usize,
    selected: Option<usize>,
    controls: UiTree,
}

impl Default for CombatListCursor {
    fn default() -> Self {
        let controls = UiTree::from_roots(
            [(LIST_BODY, "List"), (LIST_UP, "Up"), (LIST_DOWN, "Down")]
                .into_iter()
                .map(|(id, name)| {
                    let mut button = hit_button(id, name, Rect::default());
                    button.report_pointer_press = true;
                    button
                })
                .collect(),
        );
        Self {
            hover: 0,
            selected: None,
            controls,
        }
    }
}

#[derive(Debug)]
struct CombatTabControls(UiTree);

impl Default for CombatTabControls {
    fn default() -> Self {
        let mut tree = UiTree::from_roots(
            (0..6)
                .map(|id| hit_button(id, "Combat submenu", Rect::default()))
                .collect(),
        );
        tree.root_hit_first = true;
        Self(tree)
    }
}

enum CombatTabAction<T> {
    Close,
    Select(T),
}

impl CombatTabControls {
    fn paint<T: Copy + PartialEq>(
        &mut self,
        ui: &ComRc<IUiHost>,
        layout: &CombatLayout,
        [w, h]: [f32; 2],
        pointer: UiPointer,
        tabs: &[(&str, T, bool)],
        active: Option<T>,
    ) -> Option<CombatTabAction<T>> {
        let tree = &mut self.0;
        let controls = std::iter::once(("anniu-shu", true))
            .chain(tabs.iter().map(|&(name, _, enabled)| (name, enabled)))
            .map(Some)
            .chain(std::iter::repeat(None));
        for (node, control) in tree.roots_mut().iter_mut().zip(controls) {
            node.visible = false;
            if let Some((name, enabled)) = control
                && let Some(rect) = find_window_rect(layout, name, w, h)
            {
                node.rect = UiRect::new(rect.x, rect.y, rect.w, rect.h);
                node.visible = true;
                node.enabled = enabled;
            }
        }
        let (frame, events) =
            tree.update_frame(ui, [0.; 2], [1.; 2], press_activation(pointer), None);
        let action = events.into_iter().find_map(|event| match event {
            UiEvent::Clicked { id: 0, .. } => Some(CombatTabAction::Close),
            UiEvent::Clicked { id, .. } => tabs.get(id as usize - 1).and_then(|&(_, value, _)| {
                (Some(value) != active).then_some(CombatTabAction::Select(value))
            }),
            _ => None,
        });
        if matches!(action, Some(CombatTabAction::Close)) {
            return action;
        }
        for ((name, value, enabled), node) in tabs.iter().zip(tree.roots().iter().skip(1)) {
            let control = frame.root_control_state(node);
            let art = if !enabled {
                CeguiButtonState::Disabled
            } else if active == Some(*value) {
                CeguiButtonState::Pressed
            } else if control.hovered {
                CeguiButtonState::Hover
            } else {
                CeguiButtonState::Normal
            };
            draw_named_widget(ui, layout, name, w, h, art, 1.0);
        }
        action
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

impl CombatHudState {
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

    pub fn reset_for_actor(&mut self, actor: Option<CombatantId>) {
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
}

/// Renders the full PAL4 combat HUD onto `ui` and returns any player-triggered action.
#[allow(clippy::too_many_arguments)]
pub(super) fn render_automatic_entry_prompt(ui: &ComRc<IUiHost>, text: &str) -> Option<bool> {
    let w = ui.display_size_x().max(640) as f32;
    let h = ui.display_size_y().max(480) as f32;
    let x = w * 0.3;
    let y = h * 0.3;
    ui.fill_rect(x, y, w - x, h * 0.7, 0.08, 0.08, 0.12, 0.95);
    ui.text_at_size(x + 24.0, y + 28.0, 20.0, 1.0, 1.0, 1.0, 1.0, text);
    let pointer = UiPointer::sample_host(ui);
    let by = h * 0.7 - 52.0;
    for (automatic, label, bx) in [(true, "是", w * 0.4 - 40.0), (false, "否", w * 0.6 - 40.0)] {
        let hovered = pointer.over(UiRect::new(bx, by, 80., 32.));
        let shade = if hovered { 0.38 } else { 0.23 };
        ui.fill_rect(bx, by, bx + 80.0, by + 32.0, shade, shade, shade, 1.0);
        ui.text_at_size(bx + 31.0, by + 5.0, 18.0, 1.0, 1.0, 1.0, 1.0, label);
        if hovered && pointer.clicked {
            return Some(automatic);
        }
    }
    None
}

pub(super) fn render_automatic_battle_hud(
    ui: &ComRc<IUiHost>,
    sim: &BattleSimulation,
    hud: &CombatHudState,
    settlement: Option<&BattleSettlement>,
    phase: super::director::BattleDirectorPhase,
    ending_elapsed: f32,
) -> Option<CombatUiAction> {
    use super::director::BattleDirectorPhase;

    let w = ui.display_size_x().max(640) as f32;
    let h = ui.display_size_y().max(480) as f32;
    let UiPointer {
        x: mx,
        y: my,
        clicked,
        ..
    } = UiPointer::sample_host(ui);
    match phase {
        BattleDirectorPhase::Fighting => {
            render_atb_bar(
                ui,
                sim,
                hud.portraits.as_ref(),
                hud.chrome.as_ref(),
                hud.role_hp_dec.as_ref(),
                hud.layouts.as_ref(),
                w,
                h,
            );
            if let Some((speaker, text)) = &sim.active_dialogue
                && render_mid_battle_dialogue(
                    ui,
                    hud.chrome.as_ref(),
                    speaker,
                    text,
                    w,
                    h,
                    mx,
                    my,
                    clicked,
                )
            {
                return Some(CombatUiAction::DismissDialogue);
            }
        }
        BattleDirectorPhase::Ending => {
            if let Some(sett) = settlement
                && render_settlement_overlay(
                    ui,
                    sim,
                    sett,
                    ending_elapsed,
                    hud.chrome.as_ref(),
                    hud.defeat_banner.as_ref(),
                    hud.layouts.as_ref(),
                    w,
                    h,
                    mx,
                    my,
                    clicked,
                )
            {
                return Some(CombatUiAction::DismissEnding);
            }
        }
        BattleDirectorPhase::AwaitingEntryChoice
        | BattleDirectorPhase::GameOverScreen
        | BattleDirectorPhase::Done => {}
    }
    None
}

pub(super) fn render_game_over(ui: &ComRc<IUiHost>, hud: &CombatHudState, alpha: f32) {
    let w = ui.display_size_x().max(640) as f32;
    let h = ui.display_size_y().max(480) as f32;
    let a = alpha.clamp(0.0, 1.0);
    ui.fill_rect(0.0, 0.0, w, h, 0.0, 0.0, 0.0, 1.0);
    if let Some(co) = hud.combat_over.as_ref() {
        co.draw(ui, "full", 0.0, 0.0, w, h);
    }
    if a < 0.999 {
        ui.fill_rect(0.0, 0.0, w, h, 0.0, 0.0, 0.0, 1.0 - a);
    }
}

pub fn render_combat_hud(
    ui: &ComRc<IUiHost>,
    sim: &BattleSimulation,
    pres: &mut CombatPresentation,
    state: &Pal4PersistentState,
    settlement: Option<&BattleSettlement>,
    ending: bool,
    ending_elapsed: f32,
    quick_combat_elapsed: Option<f32>,
    hud: &mut CombatHudState,
) -> Option<CombatUiAction> {
    let w = (ui.display_size_x().max(640)) as f32;
    let h = (ui.display_size_y().max(480)) as f32;
    let aspect = (w / h).max(0.5);
    let pointer = UiPointer::sample_host(ui);
    let UiPointer {
        x: mx,
        y: my,
        clicked,
        ..
    } = pointer;
    let cancel = ui.mouse_clicked(1);

    let waiting_actor = if pres.is_action_busy() {
        None
    } else {
        match sim.phase {
            BattlePhase::AwaitingPlayerCommand(id) => Some(id),
            _ => None,
        }
    };
    hud.reset_for_actor(waiting_actor);

    let mut action: Option<CombatUiAction> = None;

    // Screen flash & spatial VFX bursts (suppressed once `CombatEndingWindow` takes over
    // so fading hit/ring rectangles never bleed onto the Victory/Defeat settlement panels).
    if !ending {
        if let Some((rgba, rem)) = pres.screen_flash {
            let a = (rgba[3] * (rem / 0.25).clamp(0.0, 1.0)).clamp(0.0, 0.5);
            ui.fill_rect(0.0, 0.0, w, h, rgba[0], rgba[1], rgba[2], a);
        }
        render_vfx_bursts(ui, pres, w, h);
    }

    // Battle entry fade-in curtain.
    if pres.entry_fade > 0.001 {
        ui.fill_rect(
            0.0,
            0.0,
            w,
            h,
            0.0,
            0.0,
            0.0,
            pres.entry_fade.clamp(0.0, 1.0),
        );
    }

    // 1. Top ATB Timeline Bar & Native Monster Counter (`CombatMainWindow.xml`: `guai`, `X`, `guaishuliang`)
    if !ending {
        render_atb_bar(
            ui,
            sim,
            hud.portraits.as_ref(),
            hud.chrome.as_ref(),
            hud.role_hp_dec.as_ref(),
            hud.layouts.as_ref(),
            w,
            h,
        );

        // 1b. Top-Left Encounter Status Badge (Chain Wave / Sneak / Ambush)
        if sim.total_waves > 1 || sim.config.advantage != super::state::EncounterAdvantage::Normal {
            let mut badge = String::new();
            if sim.total_waves > 1 {
                badge.push_str(&format!("连战 {}/{}", sim.current_wave, sim.total_waves));
            }
            match sim.config.advantage {
                super::state::EncounterAdvantage::PlayerSneak => {
                    if !badge.is_empty() {
                        badge.push_str("  ");
                    }
                    badge.push_str("偷袭");
                }
                super::state::EncounterAdvantage::EnemyAmbush => {
                    if !badge.is_empty() {
                        badge.push_str("  ");
                    }
                    badge.push_str("被偷袭");
                }
                super::state::EncounterAdvantage::Normal => {}
            }
            // Position below `CombatMainWindow.xml`'s top-left `guai × N` monster counter
            // so the encounter advantage / chain wave badge never overlaps it.
            let bx = 14.0;
            let by = (52.0 * (h / 600.0)).max(54.0);
            ui.fill_rect(bx, by, bx + 164.0, by + 28.0, 0.06, 0.08, 0.14, 0.84);
            ui.fill_rect(bx, by, bx + 164.0, by + 2.0, 0.88, 0.68, 0.24, 0.95);
            ui.text_at_size(bx + 10.0, by + 6.0, 15.0, 1.0, 0.92, 0.65, 1.0, &badge);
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
    let pointer_changed = hud.last_target_pointer.replace((mx, my)) != Some((mx, my));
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
        let label_click = render_world_enemy_labels(
            ui,
            sim,
            pres,
            hud.chrome.as_ref(),
            hud.status_icons.as_ref(),
            w,
            h,
            aspect,
            mx,
            my,
            clicked,
            selecting_enemy,
            ally_pick_spec.is_some(),
            active_pick_target,
        );
        if label_click.is_some() && waiting_actor.is_some() && hud.submenu == CommandSubmenu::Root {
            picked_target = label_click;
        }
    }

    // Original PAL4 has no top-right enemy card stack (which would overlap the command flower);
    // only fall back to `render_enemy_strip` during target selection if no alive enemy projects
    // on screen (never while `CA43.eft` is intentionally facing the active hero).
    if !ending
        && picked_target.is_none()
        && selecting_enemy
        && sim
            .alive_ids(CombatSide::Enemy)
            .iter()
            .all(|id| pres.actor_screen_pos(*id, 0.0, aspect).is_none())
    {
        if let Some(target_id) = render_enemy_strip(
            ui,
            sim,
            hud.portraits.as_ref(),
            hud.status_icons.as_ref(),
            w,
            h,
            mx,
            my,
            clicked,
        ) {
            picked_target = Some(target_id);
        }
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

    // 3. Action Banner (`Combathint2Window.xml` `skillusingblank` for skill/stunt/item cast),
    //    Hint Toast (`CombathintWindow.xml` `zhandoukuanggold` 9-slice for sneak/flee/swap/summon),
    //    and Joint Attack Splash (`CombatMainWindow/ImgJointAttackHint` `combathit1..2`).
    if !ending {
        if let Some((ref banner, _)) = pres.action_banner {
            // Native `Combathint2Window.xml` (`StaticPanel`: 132x44 in 800x600).
            let (base_bw, base_bh) = hud
                .layouts
                .as_ref()
                .and_then(|l| l.hint2_window.as_ref())
                .and_then(|hw| find_window_rect(hw, "StaticPanel", w, h))
                .map(|r| (r.w, r.h))
                .unwrap_or((132.0 * (w / 800.0), 44.0 * (h / 600.0)));
            let text_w = estimate_banner_text_width(banner, 18.0);
            let bw = base_bw.max(text_w + 40.0).min(w * 0.45);
            let bh = base_bh.max(38.0);
            let bx = (w - bw) * 0.5;
            let by = 78.0 * (h / 600.0);
            let drew_chrome = hud
                .chrome
                .as_ref()
                .is_some_and(|ch| ch.draw(ui, "skillusingblank", bx, by, bx + bw, by + bh));
            if !drew_chrome {
                ui.fill_rect(bx, by, bx + bw, by + bh, 0.06, 0.08, 0.14, 0.85);
                ui.fill_rect(bx, by, bx + bw, by + 2.0, 0.85, 0.72, 0.32, 0.95);
            }
            let tx = bx + ((bw - text_w.min(bw - 16.0)) * 0.5).max(8.0);
            let ty = by + (bh - 18.0) * 0.5;
            ui.text_at_size(tx, ty, 18.0, 0.984, 1.0, 0.847, 1.0, banner);
        }
        if let Some((ref toast, _)) = pres.hint_toast {
            // Native `CombathintWindow.xml` (`ImgFrame`: `310..490, 100..156` in 800x600).
            let sx = w / 800.0;
            let sy = h / 600.0;
            let frame_rect = hud
                .layouts
                .as_ref()
                .and_then(|l| l.hint_window.as_ref())
                .and_then(|hw| find_window_rect(hw, "ImgFrame", w, h));
            let text_w = estimate_banner_text_width(toast, 18.0);
            let tw = frame_rect
                .map(|r| r.w)
                .unwrap_or(180.0 * sx)
                .max(text_w + 56.0)
                .min(w * 0.55);
            let th = frame_rect.map(|r| r.h).unwrap_or(56.0 * sy).max(46.0);
            let tx0 = (w - tw) * 0.5;
            // Native `CombathintWindow` and `Combathint2Window` are mutually exclusive and both
            // center at `(0.5, 0.15)` (`pal4_dump.exe` `0x53f6a0..0x540328`).
            let ty0 = frame_rect.map(|r| r.y).unwrap_or(100.0 * sy);
            if let Some(ch) = hud.chrome.as_ref() {
                ch.draw_nine_slice(
                    ui,
                    tx0,
                    ty0,
                    tx0 + tw,
                    ty0 + th,
                    "zhandoukuanggold",
                    45.0,
                    25.0,
                );
            } else {
                ui.fill_rect(tx0, ty0, tx0 + tw, ty0 + th, 0.08, 0.07, 0.04, 0.88);
                ui.fill_rect(tx0, ty0, tx0 + tw, ty0 + 2.0, 0.95, 0.80, 0.32, 0.95);
            }
            let text_x = tx0 + ((tw - text_w.min(tw - 24.0)) * 0.5).max(12.0);
            let text_y = ty0 + (th - 18.0) * 0.5;
            ui.text_at_size(text_x, text_y, 18.0, 0.984, 1.0, 0.847, 1.0, toast);
        }
        if pres.joint_attack_hint_timer > 0.0 {
            // Native `CombatMainWindow.xml` `ImgJointAttackHint` (`355..445, 250..364`),
            // `StaticSequence` alternating `youshang0:combathit1` and `combathit2`.
            let frame_spr = if ((pres.joint_attack_hint_timer * 10.0) as i32) % 2 == 0 {
                "combathit1"
            } else {
                "combathit2"
            };
            let rect = hud
                .layouts
                .as_ref()
                .and_then(|l| l.main_window.as_ref())
                .and_then(|ml| find_window_rect(ml, "ImgJointAttackHint", w, h))
                .unwrap_or(ScreenRect {
                    x: 355.0 * (w / 800.0),
                    y: 250.0 * (h / 600.0),
                    w: 90.0 * (w / 800.0),
                    h: 114.0 * (h / 600.0),
                });
            let drew_joint = hud.youshang.as_ref().is_some_and(|ys| {
                ys.draw(
                    ui,
                    frame_spr,
                    rect.x,
                    rect.y,
                    rect.x + rect.w,
                    rect.y + rect.h,
                )
            });
            if !drew_joint {
                ui.text_at_size(
                    rect.x,
                    rect.y + rect.h * 0.35,
                    28.0,
                    1.0,
                    0.85,
                    0.2,
                    1.0,
                    "合击!",
                );
            }
        }
    }

    // 4. Floating Damage / Heal / Status Popups (native bitmap digit fonts + 3D anchor projection;
    //    hidden once `CombatEndingWindow` takes over so stale `-32` popups don't bleed onto settlement)
    for p in if ending { &[][..] } else { &pres.popups[..] } {
        let alpha = popup_opacity(p.kind, p.age, p.lifetime);
        let (r, g, b, size) = match p.kind {
            PopupKind::Damage => (1.0, 0.35, 0.25, 22.0),
            PopupKind::Crit => (1.0, 0.85, 0.15, 28.0),
            PopupKind::Heal => (0.35, 1.0, 0.45, 22.0),
            PopupKind::MpHeal => (0.35, 0.72, 1.0, 22.0),
            PopupKind::Miss => (0.8, 0.82, 0.88, 18.0),
            PopupKind::Immune => (0.72, 0.86, 1.0, 20.0),
            PopupKind::Counter => (1.0, 0.76, 0.28, 20.0),
            PopupKind::Status => (0.55, 0.82, 1.0, 17.0),
            PopupKind::Banner => (1.0, 0.95, 0.75, 22.0),
        };
        let sprite = super::presentation::zi0_popup_sprite(p.kind);
        let is_number = super::presentation::is_resource_number(p.kind);
        let projected_rect = if is_number || sprite.is_some() {
            let Some(center) = p.projected_screen_anchor(w, h) else {
                continue;
            };
            Some(if is_number {
                centered_number_cell(&p.text, center, (w, h), p.number_scale())
            } else {
                calligraphy_rect(center, (w, h))
            })
        } else {
            None
        };
        let (px, py, size) = if let Some(rect) = projected_rect {
            (rect.x, rect.y, if is_number { rect.h } else { size })
        } else {
            let (x, y) = p
                .target_id
                .and_then(|tid| pres.actor_screen_pos(tid, 56.0, aspect))
                .map(|(nx, ny)| (nx * w - 28.0, ny * h - p.age * 42.0))
                .unwrap_or_else(|| (p.norm_x * w, p.norm_y * h - p.age * 32.0));
            (x.clamp(20.0, w - 120.0), y.clamp(60.0, h - 160.0), size)
        };

        // Native `zi_0.imageset` floating calligraphy sprites (`pal4_dump.exe` `0x53f649`
        // `luokong`, `0x53f89f` `mianyi`, `0x53fedf` `fangji`; 86×54 at 800×600).
        if let Some(sprite_name) = sprite
            && let Some(zi0) = hud.defeat_banner.as_ref()
            && let Some(rect) = projected_rect
            && zi0.draw_tinted(
                ui,
                sprite_name,
                rect.x,
                rect.y,
                rect.x + rect.w,
                rect.y + rect.h,
                [1.0, 1.0, 1.0, alpha],
            )
        {
            continue;
        }

        // Select native PAL4 bitmap digit font (`MonsterHpDec`, `RoleHpDec`, `HpInc`, `MpInc`).
        let bitmap_atlas = match p.kind {
            PopupKind::Damage | PopupKind::Crit => {
                if p.is_player_target {
                    hud.role_hp_dec.as_ref()
                } else {
                    hud.monster_hp_dec.as_ref()
                }
            }
            PopupKind::Heal => hud.hp_inc.as_ref(),
            PopupKind::MpHeal => hud.mp_inc.as_ref(),
            _ => None,
        };
        let drew_bitmap = bitmap_atlas
            .zip(projected_rect)
            .is_some_and(|(atlas, cell)| {
                atlas.draw_bitmap_digits(ui, &p.text, cell, cell.w, alpha)
            });
        if !drew_bitmap {
            ui.text_at_size(
                px + 1.0,
                py + 1.0,
                size,
                0.0,
                0.0,
                0.0,
                alpha * 0.85,
                &p.text,
            );
            ui.text_at_size(px, py, size, r, g, b, alpha, &p.text);
        }
    }

    // 5. Bottom Party Status Cards (driven by CombatRoleState.xml when loaded)
    let mut swap_out_from_bar: Option<CombatantId> = None;
    if !ending {
        if let Some(ally_id) = render_party_cards(
            ui,
            sim,
            hud.portraits.as_ref(),
            hud.bust_portraits.as_ref(),
            hud.defeat_banner.as_ref(),
            hud.status_icons.as_ref(),
            hud.layouts.as_ref(),
            w,
            h,
            mx,
            my,
            clicked,
            waiting_actor,
            ally_pick_spec,
            pres.elapsed,
            &mut swap_out_from_bar,
        ) {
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
            let alive_reserves: Vec<_> = sim.reserve.iter().filter(|r| r.hp > 0).collect();
            if alive_reserves.len() == 1 {
                action = Some(CombatUiAction::SubmitCommand(
                    actor_id,
                    CombatCommand::Swap {
                        reserve_role_slot: alive_reserves[0].role_slot,
                        out_actor: Some(out_id),
                    },
                ));
                hud.set_submenu(CommandSubmenu::Root);
            } else if !alive_reserves.is_empty() {
                hud.set_submenu(CommandSubmenu::Swap);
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
        action = render_command_panel(ui, sim, state, actor_id, w, h, pointer, cancel, hud);
    }
    // Selector exit clears the marker before the next effect update (`0x53b5a0`).
    pres.set_highlighted_target(
        if pick_spec.is_some() && matches!(hud.submenu, CommandSubmenu::SelectTarget(_)) {
            active_pick_target
        } else {
            None
        },
    );

    // 6.4 Native Quick Combat overlay (`quickCombat.xml`: `PanelCombat` `kuang0:xiaoyouxikuang`
    //     + `tianhe1` `StaticSequence` alternating `gy0:tianhea` / `gy0:tianheb`).
    if let Some(elapsed) = quick_combat_elapsed {
        render_quick_combat_overlay(
            ui,
            hud.status_icons.as_ref(),
            hud.bust_portraits.as_ref(),
            hud.layouts.as_ref(),
            w,
            h,
            elapsed,
        );
    }

    // 6.5 Mid-battle scripted dialogue overlay (pauses ATB until confirmed)
    if let Some((ref speaker, ref text)) = sim.active_dialogue {
        if render_mid_battle_dialogue(
            ui,
            hud.chrome.as_ref(),
            speaker,
            text,
            w,
            h,
            mx,
            my,
            clicked,
        ) {
            action = Some(CombatUiAction::DismissDialogue);
        }
    }

    // 7. Settlement Overlay when battle ended (driven by CombatEndingWindow.xml when loaded)
    if ending {
        if let Some(sett) = settlement {
            if render_settlement_overlay(
                ui,
                sim,
                sett,
                ending_elapsed,
                hud.chrome.as_ref(),
                hud.defeat_banner.as_ref(),
                hud.layouts.as_ref(),
                w,
                h,
                mx,
                my,
                clicked,
            ) {
                action = Some(CombatUiAction::DismissEnding);
            }
        }
    }

    action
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

fn render_atb_bar(
    ui: &ComRc<IUiHost>,
    sim: &BattleSimulation,
    portraits: Option<&CombatPortraitAtlas>,
    chrome: Option<&CombatChromeAtlas>,
    role_hp_dec: Option<&CombatChromeAtlas>,
    layouts: Option<&CombatCeguiLayouts>,
    w: f32,
    h: f32,
) {
    // Native top-left monster count badge (`CombatMainWindow.xml`: `guai`, `X`, `guaishuliang`).
    // Verified in `pal4_dump.exe` (`0x54c440..0x54c4c3`): counts both on-field alive (`0x52df90`)
    // and reserve waiting (`0x52df80`) monsters.
    let remaining_enemies = remaining_enemy_count(sim);
    if let Some(mw) = layouts.and_then(|l| l.main_window.as_ref()) {
        draw_named_widget(ui, mw, "guai", w, h, CeguiButtonState::Normal, 1.0);
        draw_named_widget(ui, mw, "X", w, h, CeguiButtonState::Normal, 1.0);
        if let Some(cr) = find_window_rect(mw, "guaishuliang", w, h) {
            let count_str = remaining_enemies.to_string();
            let drew_digits = role_hp_dec.is_some_and(|atlas| {
                let h = cr.h.min(28.0);
                let w = h * (19.0 / 25.0);
                let cell = ScreenRect {
                    x: cr.x,
                    y: cr.y,
                    w,
                    h,
                };
                atlas.draw_bitmap_digits(ui, &count_str, cell, w * 0.88, 1.0)
            });
            if !drew_digits {
                ui.text_at_size(cr.x, cr.y + 4.0, 18.0, 0.98, 0.95, 0.80, 1.0, &count_str);
            }
        }
    }

    let layout_rail = layouts.and_then(|l| l.main_window.as_ref()).and_then(|mw| {
        draw_named_widget(
            ui,
            mw,
            "StaticActionSequence",
            w,
            h,
            CeguiButtonState::Normal,
            1.0,
        )
    });

    let (bar_x, bar_y, bar_w, bar_h) = if let Some(r) = layout_rail {
        (r.x, r.y - 4.0, r.w, r.h + 8.0)
    } else {
        let bw = (w * 0.46).clamp(280.0, 560.0);
        let bx = (w - bw) * 0.5;
        let by = 14.0;
        let bh = 30.0;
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
        let drew_track = chrome.is_some_and(|ch| {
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
        (bx, by, bw, bh)
    };
    // Ready marker on the right end (only when using fallback rail without CEGUI track)
    if layout_rail.is_none() {
        ui.fill_rect(
            bar_x + bar_w - 3.0,
            bar_y + 4.0,
            bar_x + bar_w + 1.0,
            bar_y + bar_h - 4.0,
            1.0,
            0.82,
            0.25,
            1.0,
        );
    }

    let icon_sz = (bar_h * 1.45).clamp(32.0, 44.0);
    for c in sim.combatants.iter().filter(|c| c.alive()) {
        let p = c.atb_progress.clamp(0.0, 1.0);
        let cx = bar_x + p * (bar_w - icon_sz);
        let cy = match c.side {
            CombatSide::Player => bar_y + (bar_h - icon_sz) * 0.5 - 4.0,
            CombatSide::Enemy => bar_y + (bar_h - icon_sz) * 0.5 + 6.0,
        };
        let drew = portraits.is_some_and(|atlas| atlas.draw_portrait(ui, c, cx, cy, icon_sz));
        if !drew {
            let (r, g, b) = match c.side {
                CombatSide::Player => (0.28, 0.78, 0.96),
                CombatSide::Enemy => (0.92, 0.32, 0.28),
            };
            ui.fill_rect(cx, cy, cx + icon_sz, cy + icon_sz, r, g, b, 0.85);
            let short_name: String = c.name.chars().take(1).collect();
            ui.text_at_small(cx + 6.0, cy + 8.0, 0.05, 0.06, 0.08, 1.0, &short_name);
        }
    }

    if sim.config.auto_fight {
        ui.text_at_small(
            bar_x + bar_w - 48.0,
            bar_y + bar_h + 4.0,
            0.96,
            0.86,
            0.42,
            0.95,
            "[自动]",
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

/// Renders world-space floating `PanelMonsterInfo` projected above hovered/targeted
/// enemies (name + status icons, no HP) and hovered allies during ally target selection
/// (`cur_hp/max_hp` in `#FFF8C0`). Returns the clicked enemy outside target selection.
#[allow(clippy::too_many_arguments)]
fn render_world_enemy_labels(
    ui: &ComRc<IUiHost>,
    sim: &BattleSimulation,
    pres: &CombatPresentation,
    chrome: Option<&CombatChromeAtlas>,
    status_icons: Option<&CombatChromeAtlas>,
    w: f32,
    h: f32,
    aspect: f32,
    mx: f32,
    my: f32,
    clicked: bool,
    target_mode: bool,
    selecting_ally: bool,
    ray_hovered: Option<CombatantId>,
) -> Option<CombatantId> {
    let mut clicked_id = None;
    let label_w = 132.0_f32;

    for c in sim.combatants.iter().filter(|c| {
        c.side == CombatSide::Enemy
            && if target_mode {
                c.alive()
            } else {
                c.is_targetable()
            }
    }) {
        let Some((nx, ny)) = pres.actor_screen_pos(c.id, 82.0, aspect) else {
            continue;
        };
        let cx = nx * w;
        let cy = ny * h;
        // Skip if projected off-screen or into top/bottom HUD chrome.
        if cx < 40.0 || cx > w - 250.0 || cy < 52.0 || cy > h - 145.0 {
            continue;
        }
        let has_statuses = !c.statuses.is_empty();
        let label_h = if has_statuses { 44.0_f32 } else { 28.0_f32 };
        let x0 = cx - label_w * 0.5;
        let y0 = cy - label_h;
        let x1 = x0 + label_w;
        let y1 = cy;
        // In the native selector this panel reports the target; it does not pick it.
        let box_hover =
            !target_mode && !selecting_ally && mx >= x0 && mx <= x1 && my >= y0 && my <= y1;
        let is_highlighted = box_hover || ray_hovered == Some(c.id);
        if box_hover && clicked {
            clicked_id = Some(c.id);
        }

        // Original PAL4 (`CombatMainWindow.xml` `PanelMonsterInfo` / `guaiwuxuantingkuang1..8`
        // + `guaiwuxuantingkuan9`, `0x54c6b0..0x54c887`): single floating tooltip shown only
        // above the currently hovered/selected monster (never simultaneously over all enemies),
        // with NO monster HP bar or numeric HP.
        if is_highlighted {
            if let Some(ch) = chrome {
                ch.draw_nine_slice(ui, x0, y0, x1, y1, "guaiwuxuantingkuang", 11.0, 9.0);
            } else {
                ui.fill_rect(x0, y0, x1, y1, 0.05, 0.06, 0.11, 0.84);
            }

            if let Some(PanelMonsterInfoContent::Monster {
                title,
                status_sprites,
            }) = panel_monster_info_content(c, false)
            {
                // `EditMonsterInfo` NormalTextColour = #FBFFD8.
                ui.text_at_small(x0 + 10.0, y0 + 7.0, 0.984, 1.0, 0.847, 1.0, &title);

                // Inline status icons (`kuang_0.imageset`) on the second line inside `PanelMonsterInfo`.
                if !status_sprites.is_empty() {
                    let mut sx = x0 + 10.0;
                    let sy = y0 + 25.0;
                    for sprite in status_sprites {
                        let drawn = status_icons.is_some_and(|atlas| {
                            atlas.draw(ui, sprite, sx, sy, sx + 14.0, sy + 14.0)
                        });
                        if !drawn {
                            ui.fill_rect(sx, sy, sx + 14.0, sy + 14.0, 0.45, 0.25, 0.65, 0.85);
                        }
                        sx += 16.0;
                    }
                }
            }
        }
    }

    // Original PAL4 (`0x54c90a..0x54c9e0`): when hovering a player role during ally
    // target selection, display `PanelMonsterInfo` above the role with `cur_hp/max_hp`
    // in `#FFF8C0` (`red=255 green=248 blue=192`).
    if selecting_ally {
        if let Some(cid) = ray_hovered {
            if let Some(c) = sim.combatant(cid) {
                if let Some(PanelMonsterInfoContent::AllyHp(hp_text)) =
                    panel_monster_info_content(c, true)
                {
                    if let Some((nx, ny)) = pres.actor_screen_pos(c.id, 86.0, aspect) {
                        let cx = nx * w;
                        let cy = ny * h;
                        if cx >= 40.0 && cx <= w - 40.0 && cy >= 52.0 && cy <= h - 145.0 {
                            let pw = 96.0_f32;
                            let ph = 28.0_f32;
                            let x0 = cx - pw * 0.5;
                            let y0 = cy - ph;
                            let x1 = x0 + pw;
                            let y1 = cy;
                            if let Some(ch) = chrome {
                                ch.draw_nine_slice(
                                    ui,
                                    x0,
                                    y0,
                                    x1,
                                    y1,
                                    "guaiwuxuantingkuang",
                                    11.0,
                                    9.0,
                                );
                            } else {
                                ui.fill_rect(x0, y0, x1, y1, 0.05, 0.06, 0.11, 0.84);
                            }
                            ui.text_at_small(
                                x0 + 12.0,
                                y0 + 7.0,
                                1.0,
                                248.0 / 255.0,
                                192.0 / 255.0,
                                1.0,
                                &hp_text,
                            );
                        }
                    }
                }
            }
        }
    }

    clicked_id
}

#[allow(clippy::too_many_arguments)]
fn render_enemy_strip(
    ui: &ComRc<IUiHost>,
    sim: &BattleSimulation,
    portraits: Option<&CombatPortraitAtlas>,
    status_icons: Option<&CombatChromeAtlas>,
    w: f32,
    h: f32,
    mx: f32,
    my: f32,
    clicked: bool,
) -> Option<CombatantId> {
    let ui_scale = (h / 600.0).clamp(0.75, 1.5);
    let card_w = (216.0 * ui_scale).min(w * 0.32);
    let card_h = 40.0 * ui_scale;
    let x0 = w - card_w - 14.0;
    let mut y = 68.0 * ui_scale;
    let mut picked = None;

    for c in sim
        .combatants
        .iter()
        .filter(|c| c.side == CombatSide::Enemy && c.alive())
    {
        let hovered = mx >= x0 && mx <= x0 + card_w && my >= y && my <= y + card_h;
        let bg = if hovered {
            (0.32, 0.14, 0.12, 0.92)
        } else {
            (0.08, 0.07, 0.11, 0.84)
        };
        ui.fill_rect(x0, y, x0 + card_w, y + card_h, bg.0, bg.1, bg.2, bg.3);
        let border_a = if hovered { 1.0 } else { 0.55 };
        ui.fill_rect(x0, y, x0 + card_w, y + 2.0, 1.0, 0.78, 0.25, border_a);

        let portrait_sz = 32.0 * ui_scale;
        let drew_portrait = portraits.is_some_and(|atlas| {
            atlas.draw_portrait(
                ui,
                c,
                x0 + 4.0,
                y + (card_h - portrait_sz) * 0.5,
                portrait_sz,
            )
        });
        let text_x = if drew_portrait {
            x0 + portrait_sz + 8.0
        } else {
            x0 + 6.0
        };

        let title = if c.is_boss {
            format!("[BOSS] {} Lv.{}", c.name, c.stats.level)
        } else {
            format!("{} Lv.{}", c.name, c.stats.level)
        };
        ui.text_at_small(text_x, y + 3.0, 0.98, 0.88, 0.85, 1.0, &title);

        if !c.statuses.is_empty() {
            let icon_sz = 16.0 * ui_scale;
            let mut drew_any_icon = false;
            if let Some(atlas) = status_icons {
                for (i, st) in c.statuses.iter().take(4).enumerate() {
                    let Some(spr) = status_icon_sprite(st) else {
                        continue;
                    };
                    let ix = x0 + card_w - 6.0 - (i as f32 + 1.0) * (icon_sz + 2.0);
                    let iy = y + 2.0;
                    if atlas.draw(ui, spr, ix, iy, ix + icon_sz, iy + icon_sz) {
                        drew_any_icon = true;
                    }
                }
            }
            if !drew_any_icon {
                let badges: String = c
                    .statuses
                    .iter()
                    .take(3)
                    .map(|s| short_status(s.kind))
                    .collect::<Vec<_>>()
                    .join(" ");
                ui.text_at_small(x0 + card_w - 64.0, y + 3.0, 1.0, 0.86, 0.35, 1.0, &badges);
            }
        }

        let hp_frac = if c.stats.max_hp > 0 {
            (c.hp as f32 / c.stats.max_hp as f32).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let bx = text_x;
        let by = y + card_h * 0.55;
        let bw = (x0 + card_w - 6.0 - bx).max(60.0);
        let bh = 11.0 * ui_scale;
        ui.fill_rect(bx, by, bx + bw, by + bh, 0.18, 0.12, 0.12, 0.9);
        ui.fill_rect(bx, by, bx + bw * hp_frac, by + bh, 0.86, 0.22, 0.20, 0.95);
        let hp_txt = format!("{}/{}", c.hp, c.stats.max_hp);
        ui.text_at_small(bx + 4.0, by - 2.0, 1.0, 1.0, 1.0, 0.95, &hp_txt);

        if hovered && clicked {
            picked = Some(c.id);
        }
        y += card_h + 6.0;
    }
    picked
}

/// Estimates rendered width for centered CJK/ASCII combat banner text so short
/// names (e.g. `"冰咒"`) center accurately inside `Combathint2Window` /
/// `CombathintWindow` (`HorzCentred`) rather than shifting left.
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

#[allow(clippy::too_many_arguments)]
fn render_party_cards(
    ui: &ComRc<IUiHost>,
    sim: &BattleSimulation,
    portraits: Option<&CombatPortraitAtlas>,
    bust_portraits: Option<&CombatChromeAtlas>,
    zi_atlas: Option<&CombatChromeAtlas>,
    status_icons: Option<&CombatChromeAtlas>,
    layouts: Option<&CombatCeguiLayouts>,
    w: f32,
    h: f32,
    mx: f32,
    my: f32,
    clicked: bool,
    active_actor: Option<CombatantId>,
    ally_pick_spec: Option<TargetPickSpec>,
    elapsed: f32,
    swap_out_actor: &mut Option<CombatantId>,
) -> Option<CombatantId> {
    let players: Vec<_> = sim
        .combatants
        .iter()
        .filter(|c| c.side == CombatSide::Player)
        .collect();
    if players.is_empty() {
        return None;
    }

    // Native CEGUI CombatRoleState.xml bottom party bar when loaded.
    if let Some(role_layout) = layouts.and_then(|l| l.role_state.as_ref()) {
        draw_named_widget(
            ui,
            role_layout,
            "PanelRoleState",
            w,
            h,
            CeguiButtonState::Normal,
            1.0,
        );
        let has_alive_reserve = sim.reserve.iter().any(|r| r.hp > 0);
        let mut picked = None;
        for (idx, c) in players.iter().take(3).enumerate() {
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

            let portrait_rect = find_window_rect(role_layout, &kuang_name, w, h)
                .or_else(|| find_window_rect(role_layout, &frame_name, w, h));
            let hit_rect = find_window_rect(role_layout, &frame_name, w, h).or(portrait_rect);

            // Circular jade portrait ring + HP/Rage/MP bar backdrop.
            draw_named_widget(
                ui,
                role_layout,
                &kuang_name,
                w,
                h,
                CeguiButtonState::Normal,
                1.0,
            );
            // Native 119x138 combat bust portrait from `gy_0.imageset` inside `ImageRole{slot}`,
            // left-aligned at native aspect (`HorzFormatting = LeftAligned` in CombatRoleState.xml).
            // Per `pal4_dump.exe` (`0x8b05c0..0x8b0620`), the `*2` variants are costume-change
            // outfits (`102` Qionghua Tianhe, `104` second Lingsha, `107` second Mengli), not
            // injured portraits.
            if let Some(ir) = find_window_rect(role_layout, &role_img_name, w, h) {
                let bust_name = combat_bust_portrait_name(c.model.as_str(), c.role_slot);
                // Scale bust width in the same 800x600 -> (w, h) horizontal space as
                // `zhangdoukuang` (`touxiangkuang`, width 119/198 of `ImageRole{slot}`) so
                // the portrait centers cleanly inside the cyan ring on 16:9 as well as 4:3.
                let bw = ir.w * (119.0 / 198.0);
                // Native 0.5s timer (`pal4_dump.exe` `0x54ed56` + `0x5512c0..0x5515be`)
                // toggles `[0x8f663c]` for Critical HP pulsing and tints for Dead / Poisons.
                let pulse_phase = ((elapsed / 0.5).floor().max(0.0) as u64) % 2 == 1;
                let tint = role_portrait_tint(c, pulse_phase);
                let drew_bust = bust_name.zip(bust_portraits).is_some_and(|(name, atlas)| {
                    atlas.draw_tinted(ui, name, ir.x, ir.y, ir.x + bw, ir.y + ir.h, tint)
                });
                if !drew_bust {
                    if let Some(atlas) = portraits {
                        let sz = bw.min(ir.h) * 0.72;
                        atlas.draw_portrait(
                            ui,
                            c,
                            ir.x + (bw - sz) * 0.5,
                            ir.y + (ir.h - sz) * 0.55,
                            sz,
                        );
                    }
                }
            }
            // Vertical jade name plaque (`mingzikuang1..3`) + native 17x57 vertical calligraphy
            // name sprite (`tianhezi`/`lingshazi`/`menlizi`/`murongzi` from `zi_0.imageset`).
            draw_named_widget(
                ui,
                role_layout,
                &name_kuang,
                w,
                h,
                CeguiButtonState::Normal,
                1.0,
            );
            let name_img = format!("ImgName{slot}");
            if let Some(nr) = find_window_rect(role_layout, &name_img, w, h) {
                let zi_name = match c.role_slot {
                    Some(0) => Some("tianhezi"),
                    Some(1) => Some("lingshazi"),
                    Some(2) => Some("menlizi"),
                    Some(3) => Some("murongzi"),
                    _ => None,
                };
                if let (Some(spr), Some(atlas)) = (zi_name, zi_atlas) {
                    atlas.draw(ui, spr, nr.x, nr.y, nr.x + nr.w, nr.y + nr.h);
                }
            }
            if let Some(hr) = hit_rect {
                let hovered = hr.contains(mx, my);
                let eligible = ally_pick_spec.is_some_and(|spec| is_valid_pick_target(c, spec));
                if eligible && hovered {
                    ui.fill_rect(hr.x, hr.y, hr.x + hr.w, hr.y + 3.0, 0.35, 0.95, 0.55, 1.0);
                    if clicked {
                        picked = Some(c.id);
                    }
                }
            }

            // Native reserve substitution button (`BtnSubstitution1..3`).
            // Per `pal4_dump.exe` `0x57b930`, shown on all 3 active slots (alive or dead)
            // whenever a player is selecting an action and an alive reserve member exists.
            if active_actor.is_some() && has_alive_reserve {
                if let Some(sr) = find_window_rect(role_layout, &sub_btn_name, w, h) {
                    let hov = sr.contains(mx, my);
                    let st = if hov && clicked {
                        CeguiButtonState::Pressed
                    } else if hov {
                        CeguiButtonState::Hover
                    } else {
                        CeguiButtonState::Normal
                    };
                    draw_named_widget(ui, role_layout, &sub_btn_name, w, h, st, 1.0);
                    if hov && clicked {
                        *swap_out_actor = Some(c.id);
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
            let hp_rect = draw_named_widget(
                ui,
                role_layout,
                &hp_bar_name,
                w,
                h,
                CeguiButtonState::Normal,
                hp_frac,
            );
            let rage_rect = draw_named_widget(
                ui,
                role_layout,
                &rage_bar_name,
                w,
                h,
                CeguiButtonState::Normal,
                rage_frac,
            );
            let mp_rect = draw_named_widget(
                ui,
                role_layout,
                &mp_bar_name,
                w,
                h,
                CeguiButtonState::Normal,
                mp_frac,
            );

            // Native 22x22 status icons from `kuang_0.imageset` rendered inside
            // `CombatRoleState.xml`'s `ImgStatus{slot}0..9` scaled rects.
            let mut drew_status_icons = false;
            if let Some(atlas) = status_icons {
                for (si, st) in c.statuses.iter().take(10).enumerate() {
                    let Some(spr) = status_icon_sprite(st) else {
                        continue;
                    };
                    let img_name = format!("ImgStatus{slot}{si}");
                    if let Some(ir) = find_window_rect(role_layout, &img_name, w, h) {
                        if atlas.draw(ui, spr, ir.x, ir.y, ir.x + ir.w, ir.y + ir.h) {
                            drew_status_icons = true;
                        }
                    }
                }
            }

            // Numeric HP / Rage / MP labels aligned cleanly to the right of the 精/气/神 orbs.
            if let Some(r) = find_window_rect(role_layout, &hp_txt_name, w, h).or(hp_rect) {
                ui.text_at_small(
                    r.x + 6.0,
                    r.y,
                    1.0,
                    0.95,
                    0.90,
                    1.0,
                    &format!("{}/{}", c.hp, c.stats.max_hp),
                );
            }
            if let Some(r) = find_window_rect(role_layout, &rage_txt_name, w, h).or(rage_rect) {
                ui.text_at_small(r.x + 6.0, r.y, 1.0, 0.88, 0.55, 1.0, &format!("{}", c.rage));
            }
            if let Some(r) = find_window_rect(role_layout, &mp_txt_name, w, h).or(mp_rect) {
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
                ui.text_at_small(r.x + 6.0, r.y, 0.78, 0.90, 1.0, 1.0, &line);
            }
        }
        return picked;
    }

    let card_w = 218.0;
    let card_h = 104.0;
    let gap = 10.0;
    let total_w = players.len() as f32 * card_w + (players.len().saturating_sub(1)) as f32 * gap;
    let start_x = (w - total_w - 16.0).max(240.0);
    let y0 = h - card_h - 14.0;
    let mut picked = None;

    for (idx, c) in players.iter().enumerate() {
        let x0 = start_x + idx as f32 * (card_w + gap);
        let is_active = active_actor == Some(c.id);
        let hovered = mx >= x0 && mx <= x0 + card_w && my >= y0 && my <= y0 + card_h;

        let (br, bg, bb, ba) = if !c.alive() {
            (0.10, 0.08, 0.09, 0.72)
        } else if is_active {
            (0.12, 0.16, 0.24, 0.94)
        } else {
            (0.06, 0.09, 0.14, 0.86)
        };
        ui.fill_rect(x0, y0, x0 + card_w, y0 + card_h, br, bg, bb, ba);
        let eligible = ally_pick_spec.is_some_and(|spec| is_valid_pick_target(c, spec));
        if is_active {
            ui.fill_rect(x0, y0, x0 + card_w, y0 + 3.0, 1.0, 0.84, 0.28, 1.0);
        } else if eligible && hovered {
            ui.fill_rect(x0, y0, x0 + card_w, y0 + 3.0, 0.35, 0.95, 0.55, 1.0);
        } else {
            ui.fill_rect(x0, y0, x0 + card_w, y0 + 1.5, 0.62, 0.52, 0.28, 0.75);
        }

        let drew_portrait =
            portraits.is_some_and(|atlas| atlas.draw_portrait(ui, c, x0 + 6.0, y0 + 28.0, 52.0));
        if drew_portrait {
            let border = if is_active {
                (1.0, 0.84, 0.28, 1.0)
            } else {
                (0.55, 0.48, 0.30, 0.85)
            };
            ui.fill_rect(
                x0 + 5.0,
                y0 + 27.0,
                x0 + 59.0,
                y0 + 28.0,
                border.0,
                border.1,
                border.2,
                border.3,
            );
            ui.fill_rect(
                x0 + 5.0,
                y0 + 80.0,
                x0 + 59.0,
                y0 + 81.0,
                border.0,
                border.1,
                border.2,
                border.3,
            );
        }

        let name_line = format!(
            "{} Lv.{}{}",
            c.name,
            c.stats.level,
            if c.defending { " [防]" } else { "" }
        );
        let name_col = if c.alive() {
            (0.96, 0.96, 1.0)
        } else {
            (0.6, 0.45, 0.45)
        };
        ui.text_at_size(
            x0 + 8.0,
            y0 + 6.0,
            15.0,
            name_col.0,
            name_col.1,
            name_col.2,
            1.0,
            &name_line,
        );

        let bx = if drew_portrait { x0 + 64.0 } else { x0 + 8.0 };
        let bw = (x0 + card_w - 8.0 - bx).max(80.0);

        // HP bar (精)
        let hp_frac = if c.stats.max_hp > 0 {
            (c.hp as f32 / c.stats.max_hp as f32).clamp(0.0, 1.0)
        } else {
            0.0
        };
        draw_stat_bar(
            ui,
            bx,
            y0 + 30.0,
            bw,
            13.0,
            hp_frac,
            (0.22, 0.78, 0.34),
            &format!("精 {}/{}", c.hp, c.stats.max_hp),
        );

        // MP bar (神)
        let mp_frac = if c.stats.max_mp > 0 {
            (c.mp as f32 / c.stats.max_mp as f32).clamp(0.0, 1.0)
        } else {
            0.0
        };
        draw_stat_bar(
            ui,
            bx,
            y0 + 46.0,
            bw,
            13.0,
            mp_frac,
            (0.24, 0.56, 0.92),
            &format!("神 {}/{}", c.mp, c.stats.max_mp),
        );

        // Rage bar (气)
        let rage_frac = (c.rage as f32 / 100.0).clamp(0.0, 1.0);
        draw_stat_bar(
            ui,
            bx,
            y0 + 64.0,
            bw,
            12.0,
            rage_frac,
            (0.95, 0.62, 0.16),
            &format!("气 {}/100", c.rage),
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
            ui.text_at_small(bx, y0 + 82.0, 0.95, 0.85, 0.45, 1.0, &badges);
        }

        if eligible && hovered && clicked {
            picked = Some(c.id);
        }
    }

    picked
}

#[allow(clippy::too_many_arguments)]
fn render_command_panel(
    ui: &ComRc<IUiHost>,
    sim: &BattleSimulation,
    state: &Pal4PersistentState,
    actor_id: CombatantId,
    w: f32,
    h: f32,
    pointer: UiPointer,
    cancel: bool,
    hud: &mut CombatHudState,
) -> Option<CombatUiAction> {
    let actor = sim.combatant(actor_id)?;
    let x0 = 16.0;
    let panel_w = 212.0;
    let UiPointer {
        x: mx,
        y: my,
        clicked,
        ..
    } = pointer;
    let pointer_moved = hud.last_list_pointer.replace((mx, my)) != Some((mx, my));

    // Right-click cancels any open combat submenu back to the root action console.
    if hud.submenu != CommandSubmenu::Root && cancel {
        hud.set_submenu(CommandSubmenu::Root);
        return None;
    }

    match hud.submenu {
        CommandSubmenu::Root => {
            // Native CEGUI CombatActionConsoleWindow.xml radial 6-button console when loaded.
            if let Some(console_layout) =
                hud.layouts.as_ref().and_then(|l| l.action_console.as_ref())
            {
                let has_combat_magic = actor.magics.iter().any(|&mid| {
                    sim.gameplay
                        .magics
                        .get(&mid)
                        .is_some_and(|m| is_combat_selectable_ai_cmd_type(m.ai_cmd_type))
                });
                let has_combat_stunt = actor.stunts.iter().any(|&sid| {
                    sim.gameplay
                        .stunts
                        .get(&sid)
                        .is_some_and(|s| is_combat_selectable_ai_cmd_type(s.ai_cmd_type))
                });
                let btns: [(&str, bool); 6] = [
                    ("BtnAttack", true),
                    ("BtnMagic", has_combat_magic && actor.can_use_magic()),
                    ("BtnStunt", has_combat_stunt && actor.can_use_stunt()),
                    ("BtnArticle", actor.can_use_item()),
                    ("BtnDefend", true),
                    ("BtnFlee", sim.config.allow_flee),
                ];
                let events = console_layout.render_interactive(
                    ui,
                    w,
                    h,
                    press_activation(pointer),
                    |tree| {
                        for node in tree.roots_mut() {
                            if node.name.eq_ignore_ascii_case("StaticControlPanel") {
                                node.visible = true;
                            } else if let Some(&(_, enabled)) = btns
                                .iter()
                                .find(|&&(n, _)| node.name.eq_ignore_ascii_case(n))
                            {
                                node.visible = true;
                                node.enabled = enabled;
                            } else {
                                node.visible = false;
                            }
                        }
                    },
                );
                for ev in events {
                    let UiEvent::Clicked { name, .. } = ev else {
                        continue;
                    };
                    if name.eq_ignore_ascii_case("BtnAttack") {
                        hud.set_submenu(CommandSubmenu::SelectTarget(PendingTargetAction::Attack));
                    } else if name.eq_ignore_ascii_case("BtnMagic") {
                        hud.submenu = CommandSubmenu::Magic;
                    } else if name.eq_ignore_ascii_case("BtnStunt") {
                        hud.submenu = CommandSubmenu::Stunt;
                    } else if name.eq_ignore_ascii_case("BtnArticle") {
                        hud.submenu = CommandSubmenu::Item;
                    } else if name.eq_ignore_ascii_case("BtnDefend") {
                        return Some(CombatUiAction::SubmitCommand(
                            actor_id,
                            CombatCommand::Defend,
                        ));
                    } else if name.eq_ignore_ascii_case("BtnFlee") {
                        return Some(CombatUiAction::SubmitCommand(actor_id, CombatCommand::Flee));
                    }
                }

                // Native `CombatActionConsoleWindow.xml` has no text header or extra imgui
                // buttons around the radial petal wheel (`BtnSubstitution1..3` in
                // `CombatRoleState.xml` handles Swap; `A`/`R`/`Q` keys handle Auto/Quick).
                return None;
            }

            let panel_h = 184.0;
            let y0 = h - panel_h - 14.0;
            let drew_chrome = hud.chrome.as_ref().is_some_and(|ch| {
                ch.draw(
                    ui,
                    "zhangdoukuan",
                    x0 - 8.0,
                    y0 - 8.0,
                    x0 + panel_w + 8.0,
                    y0 + panel_h + 8.0,
                )
            });
            ui.fill_rect(
                x0 + 4.0,
                y0 + 4.0,
                x0 + panel_w - 4.0,
                y0 + panel_h - 4.0,
                0.05,
                0.08,
                0.14,
                if drew_chrome { 0.76 } else { 0.90 },
            );
            if !drew_chrome {
                ui.fill_rect(x0, y0, x0 + panel_w, y0 + 2.0, 0.95, 0.78, 0.28, 1.0);
            }
            ui.text_at_small(
                x0 + 8.0,
                y0 + 5.0,
                1.0,
                0.92,
                0.65,
                1.0,
                &format!("{} 的行动", actor.name),
            );

            let bw = 94.0;
            let bh = 26.0;
            let gx = 8.0;
            let gy = 6.0;
            let bx0 = x0 + 8.0;
            let bx1 = bx0 + bw + gx;
            let by0 = y0 + 24.0;

            if draw_button(
                ui,
                bx0,
                by0,
                bw,
                bh,
                "攻击 [Space]",
                mx,
                my,
                clicked,
                true,
                false,
            ) {
                hud.set_submenu(CommandSubmenu::SelectTarget(PendingTargetAction::Attack));
            }
            if draw_button(
                ui,
                bx1,
                by0,
                bw,
                bh,
                "仙术",
                mx,
                my,
                clicked,
                !actor.magics.is_empty() && actor.can_use_magic(),
                false,
            ) {
                hud.submenu = CommandSubmenu::Magic;
            }
            if draw_button(
                ui,
                bx0,
                by0 + bh + gy,
                bw,
                bh,
                "特技",
                mx,
                my,
                clicked,
                !actor.stunts.is_empty() && actor.can_use_stunt(),
                false,
            ) {
                hud.submenu = CommandSubmenu::Stunt;
            }
            if draw_button(
                ui,
                bx1,
                by0 + bh + gy,
                bw,
                bh,
                "物品",
                mx,
                my,
                clicked,
                actor.can_use_item(),
                false,
            ) {
                hud.submenu = CommandSubmenu::Item;
            }
            if draw_button(
                ui,
                bx0,
                by0 + (bh + gy) * 2.0,
                bw,
                bh,
                "防御 [D]",
                mx,
                my,
                clicked,
                true,
                false,
            ) {
                return Some(CombatUiAction::SubmitCommand(
                    actor_id,
                    CombatCommand::Defend,
                ));
            }
            if draw_button(
                ui,
                bx1,
                by0 + (bh + gy) * 2.0,
                bw,
                bh,
                "逃跑 [F]",
                mx,
                my,
                clicked,
                sim.config.allow_flee,
                false,
            ) {
                return Some(CombatUiAction::SubmitCommand(actor_id, CombatCommand::Flee));
            }
            let has_alive_reserve = sim.reserve.iter().any(|r| r.hp > 0);
            if draw_button(
                ui,
                bx0,
                by0 + (bh + gy) * 3.0,
                bw,
                bh,
                "换人",
                mx,
                my,
                clicked,
                has_alive_reserve,
                false,
            ) {
                hud.submenu = CommandSubmenu::Swap;
            }
            if draw_button(
                ui,
                bx1,
                by0 + (bh + gy) * 3.0,
                bw,
                bh,
                "自动 [A]",
                mx,
                my,
                clicked,
                true,
                sim.config.auto_fight,
            ) {
                return Some(CombatUiAction::ToggleAuto);
            }
            if draw_button(
                ui,
                bx0,
                by0 + (bh + gy) * 4.0,
                bw * 2.0 + gx,
                bh,
                "速战 [Q]",
                mx,
                my,
                clicked,
                sim.can_quick_combat(),
                false,
            ) {
                return Some(CombatUiAction::RunQuickCombat);
            }
            None
        }
        CommandSubmenu::Magic => {
            let has_magic_in_elem = |elem: usize| -> bool {
                actor.magics.iter().any(|&mid| {
                    sim.gameplay.magics.get(&mid).is_some_and(|m| {
                        is_combat_selectable_ai_cmd_type(m.ai_cmd_type) && m.element == elem
                    })
                })
            };
            let mut active_elem =
                resolve_combat_magic_tab(hud.magic_element_filter, has_magic_in_elem);
            let tab_delta = std::mem::take(&mut hud.submenu_tab_delta);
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
            let magic_layout = hud.layouts.as_ref().and_then(|l| l.magic_select.as_ref());
            let (list_rect, desc_rect, using_cegui) = if let Some(ml) = magic_layout {
                draw_layout_filtered(ui, ml, w, h, |n| {
                    n.starts_with("Edit")
                        || n == "List"
                        || matches!(
                            n,
                            "BtnWater" | "BtnFire" | "BtnThunder" | "BtnAir" | "BtnEarth"
                        )
                });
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
                match hud
                    .tabs
                    .paint(ui, ml, [w, h], pointer, &elem_btns, Some(active_elem))
                {
                    Some(CombatTabAction::Close) => {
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
                    .unwrap_or(ScreenRect {
                        x: x0 + 8.0,
                        y: h - 206.0,
                        w: 234.0,
                        h: 186.0,
                    });
                let dr = find_window_rect(ml, "EditDescription", w, h);
                (r, dr, true)
            } else {
                let r = ScreenRect {
                    x: x0 + 8.0,
                    y: h - 206.0,
                    w: 234.0,
                    h: 186.0,
                };
                ui.fill_rect(x0, h - 234.0, x0 + 250.0, h - 14.0, 0.05, 0.08, 0.14, 0.86);
                ui.text_at_small(x0 + 8.0, h - 228.0, 0.65, 0.88, 1.0, 1.0, "选择仙术");
                if draw_button(
                    ui,
                    x0 + 188.0,
                    h - 230.0,
                    54.0,
                    20.0,
                    "返回",
                    mx,
                    my,
                    clicked,
                    true,
                    false,
                ) {
                    hud.set_submenu(CommandSubmenu::Root);
                    return None;
                }
                (r, None, false)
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
            let row_labels: Vec<(&str, &str, bool)> = entries
                .iter()
                .map(|(_, name, right, ok, _, _)| (name.as_str(), right.as_str(), *ok))
                .collect();
            let nav_delta = std::mem::take(&mut hud.submenu_nav_delta);
            let kb_confirm = std::mem::take(&mut hud.submenu_confirm);
            let (picked_idx, hovered_idx) = render_scrollable_list(
                ui,
                list_rect.x,
                list_rect.y,
                list_rect.w,
                list_rect.h.max(56.0),
                &row_labels,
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
            if let (Some(dr), Some(hi)) = (desc_rect, desc_idx) {
                let desc = &entries[hi].5;
                if !desc.is_empty() {
                    if !using_cegui {
                        ui.fill_rect(dr.x, dr.y, dr.x + dr.w, dr.y + dr.h, 0.04, 0.07, 0.12, 0.82);
                        draw_wrapped_description(
                            ui,
                            dr.x + 6.0,
                            dr.y + 4.0,
                            (dr.w - 12.0).max(40.0),
                            (dr.h - 6.0).max(16.0),
                            0.90,
                            0.94,
                            0.98,
                            1.0,
                            desc,
                        );
                    } else {
                        draw_wrapped_description(
                            ui,
                            dr.x + 6.0,
                            dr.y + 4.0,
                            (dr.w - 12.0).max(40.0),
                            (dr.h - 6.0).max(16.0),
                            0.10,
                            0.16,
                            0.24,
                            0.95,
                            desc,
                        );
                    }
                }
            }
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
            let stunt_layout = hud.layouts.as_ref().and_then(|l| l.stunt_select.as_ref());
            let (list_rect, desc_rect, using_cegui) = if let Some(sl) = stunt_layout {
                draw_layout_filtered(ui, sl, w, h, |n| n.starts_with("Edit") || n == "List");
                if matches!(
                    hud.tabs.paint::<()>(ui, sl, [w, h], pointer, &[], None),
                    Some(CombatTabAction::Close)
                ) {
                    hud.set_submenu(CommandSubmenu::Root);
                    return None;
                }
                let r = find_window_rect(sl, "List", w, h)
                    .or_else(|| find_window_rect(sl, "WinSelect", w, h))
                    .unwrap_or(ScreenRect {
                        x: x0 + 8.0,
                        y: h - 186.0,
                        w: 234.0,
                        h: 166.0,
                    });
                let dr = find_window_rect(sl, "EditDescription", w, h);
                (r, dr, true)
            } else {
                let r = ScreenRect {
                    x: x0 + 8.0,
                    y: h - 186.0,
                    w: 234.0,
                    h: 166.0,
                };
                ui.fill_rect(x0, h - 214.0, x0 + 250.0, h - 14.0, 0.08, 0.07, 0.12, 0.86);
                ui.text_at_small(x0 + 8.0, h - 208.0, 1.0, 0.80, 0.45, 1.0, "选择特技");
                if draw_button(
                    ui,
                    x0 + 188.0,
                    h - 210.0,
                    54.0,
                    20.0,
                    "返回",
                    mx,
                    my,
                    clicked,
                    true,
                    false,
                ) {
                    hud.set_submenu(CommandSubmenu::Root);
                    return None;
                }
                (r, None, false)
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
            let row_labels: Vec<(&str, &str, bool)> = entries
                .iter()
                .map(|(_, name, right, ok, _, _)| (name.as_str(), right.as_str(), *ok))
                .collect();
            hud.submenu_tab_delta = 0;
            let nav_delta = std::mem::take(&mut hud.submenu_nav_delta);
            let kb_confirm = std::mem::take(&mut hud.submenu_confirm);
            let (picked_idx, hovered_idx) = render_scrollable_list(
                ui,
                list_rect.x,
                list_rect.y,
                list_rect.w,
                list_rect.h.max(56.0),
                &row_labels,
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
            if let (Some(dr), Some(hi)) = (desc_rect, desc_idx) {
                let desc = &entries[hi].5;
                if !desc.is_empty() {
                    if !using_cegui {
                        ui.fill_rect(dr.x, dr.y, dr.x + dr.w, dr.y + dr.h, 0.06, 0.05, 0.10, 0.82);
                        draw_wrapped_description(
                            ui,
                            dr.x + 6.0,
                            dr.y + 4.0,
                            (dr.w - 12.0).max(40.0),
                            (dr.h - 6.0).max(16.0),
                            0.96,
                            0.92,
                            0.86,
                            1.0,
                            desc,
                        );
                    } else {
                        draw_wrapped_description(
                            ui,
                            dr.x + 6.0,
                            dr.y + 4.0,
                            (dr.w - 12.0).max(40.0),
                            (dr.h - 6.0).max(16.0),
                            0.10,
                            0.16,
                            0.24,
                            0.95,
                            desc,
                        );
                    }
                }
            }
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
            let prop_layout = hud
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
            let tab_delta = std::mem::take(&mut hud.submenu_tab_delta);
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

            let (list_rect, desc_rect, using_cegui) = if let Some(pl) = prop_layout {
                draw_layout_filtered(ui, pl, w, h, |n| {
                    n.starts_with("Edit")
                        || n == "List"
                        || matches!(n, "BtnCure" | "BtnAuxiliary" | "BtnAttackable")
                });
                // Native 3-category filter tabs (`CombatPropertySelectWindow::setTab` `0x553320`
                // and `hasUsableItemsInTab` `0x553610`): tab 0 -> Cure(0), tab 1 -> Auxiliary(2),
                // tab 2 -> Attackable(1). Tabs with zero combat-usable items are disabled.
                let cat_btns = [("BtnCure", 0i32), ("BtnAuxiliary", 2), ("BtnAttackable", 1)]
                    .map(|(name, cat)| (name, cat, tab_has_items(cat)));
                match hud
                    .tabs
                    .paint(ui, pl, [w, h], pointer, &cat_btns, Some(active_cat))
                {
                    Some(CombatTabAction::Close) => {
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
                    .unwrap_or(ScreenRect {
                        x: x0 + 8.0,
                        y: h - 206.0,
                        w: 234.0,
                        h: 186.0,
                    });
                let dr = find_window_rect(pl, "EditDescription", w, h);
                (r, dr, true)
            } else {
                let r = ScreenRect {
                    x: x0 + 8.0,
                    y: h - 206.0,
                    w: 234.0,
                    h: 186.0,
                };
                ui.fill_rect(x0, h - 234.0, x0 + 250.0, h - 14.0, 0.06, 0.09, 0.10, 0.86);
                ui.text_at_small(x0 + 8.0, h - 228.0, 0.65, 0.95, 0.72, 1.0, "选择物品");
                if draw_button(
                    ui,
                    x0 + 188.0,
                    h - 230.0,
                    54.0,
                    20.0,
                    "返回",
                    mx,
                    my,
                    clicked,
                    true,
                    false,
                ) {
                    hud.set_submenu(CommandSubmenu::Root);
                    return None;
                }
                (r, None, false)
            };
            let role_slot = actor.role_slot.unwrap_or(0);
            let entries = combat_item_entries_for_tab(sim, state, role_slot, active_cat);
            let row_labels: Vec<(&str, &str, bool)> = entries
                .iter()
                .map(|(_, lbl, ok, _, _)| {
                    if let Some((name, count)) = lbl.rsplit_once(" x") {
                        (name, count, *ok)
                    } else {
                        (lbl.as_str(), "", *ok)
                    }
                })
                .collect();
            let nav_delta = std::mem::take(&mut hud.submenu_nav_delta);
            let kb_confirm = std::mem::take(&mut hud.submenu_confirm);
            let (picked_idx, hovered_idx) = render_scrollable_list(
                ui,
                list_rect.x,
                list_rect.y,
                list_rect.w,
                list_rect.h.max(56.0),
                &row_labels,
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
            if let (Some(dr), Some(hi)) = (desc_rect, desc_idx) {
                let desc = &entries[hi].4;
                if !desc.is_empty() {
                    if !using_cegui {
                        ui.fill_rect(dr.x, dr.y, dr.x + dr.w, dr.y + dr.h, 0.04, 0.08, 0.09, 0.82);
                        draw_wrapped_description(
                            ui,
                            dr.x + 6.0,
                            dr.y + 4.0,
                            (dr.w - 12.0).max(40.0),
                            (dr.h - 6.0).max(16.0),
                            0.88,
                            0.96,
                            0.90,
                            1.0,
                            desc,
                        );
                    } else {
                        draw_wrapped_description(
                            ui,
                            dr.x + 6.0,
                            dr.y + 4.0,
                            (dr.w - 12.0).max(40.0),
                            (dr.h - 6.0).max(16.0),
                            0.10,
                            0.16,
                            0.24,
                            0.95,
                            desc,
                        );
                    }
                }
            }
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
        CommandSubmenu::Swap => {
            let panel_h = 170.0;
            let y0 = h - panel_h - 14.0;
            if let Some(ch) = hud.chrome.as_ref() {
                ch.draw_nine_slice(
                    ui,
                    x0,
                    y0,
                    x0 + 250.0,
                    y0 + panel_h,
                    "zhandoukuang",
                    45.0,
                    17.0,
                );
            } else {
                ui.fill_rect(x0, y0, x0 + 250.0, y0 + panel_h, 0.05, 0.08, 0.14, 0.94);
            }
            ui.text_at_small(x0 + 14.0, y0 + 10.0, 0.72, 0.92, 1.0, 1.0, "选择替补角色");
            if draw_button(
                ui,
                x0 + 188.0,
                y0 + 4.0,
                54.0,
                20.0,
                "返回",
                mx,
                my,
                clicked,
                true,
                false,
            ) {
                hud.submenu = CommandSubmenu::Root;
            }
            let mut ry = y0 + 30.0;
            if sim.reserve.is_empty() {
                ui.text_at_small(x0 + 12.0, ry, 0.65, 0.68, 0.74, 1.0, "(无替补成员)");
            } else {
                for r in &sim.reserve {
                    let label = format!("{}  精:{}/{}", r.name, r.hp, r.stats.max_hp);
                    if draw_button(
                        ui,
                        x0 + 8.0,
                        ry,
                        234.0,
                        26.0,
                        &label,
                        mx,
                        my,
                        clicked,
                        r.hp > 0,
                        false,
                    ) {
                        hud.submenu = CommandSubmenu::Root;
                        return Some(CombatUiAction::SubmitCommand(
                            actor_id,
                            CombatCommand::Swap {
                                reserve_role_slot: r.role_slot,
                                out_actor: None,
                            },
                        ));
                    }
                    ry += 30.0;
                }
            }
            None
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

#[allow(clippy::too_many_arguments)]
/// Native `quickCombat.xml` overlay (`PanelCombat` `299..531, 172..312` using
/// `kuang0:xiaoyouxikuang` `232×140`, with child `tianhe1` `22..207, 24..122`
/// alternating `gy0:tianhea` and `gy0:tianheb` `184×98`).
fn render_quick_combat_overlay(
    ui: &ComRc<IUiHost>,
    status_icons: Option<&CombatChromeAtlas>,
    bust_portraits: Option<&CombatChromeAtlas>,
    layouts: Option<&CombatCeguiLayouts>,
    w: f32,
    h: f32,
    elapsed: f32,
) {
    let sx = w / 800.0;
    let sy = h / 600.0;
    let (panel_rect, tianhe_rect) = if let Some(ql) = layouts.and_then(|l| l.quick_combat.as_ref())
    {
        let p = find_window_rect(ql, "PanelCombat", w, h).unwrap_or(ScreenRect {
            x: 299.0 * sx,
            y: 172.0 * sy,
            w: 232.0 * sx,
            h: 140.0 * sy,
        });
        let t = find_window_rect(ql, "tianhe1", w, h).unwrap_or(ScreenRect {
            x: p.x + 22.0 * sx,
            y: p.y + 24.0 * sy,
            w: 185.0 * sx,
            h: 98.0 * sy,
        });
        (p, t)
    } else {
        let p = ScreenRect {
            x: 299.0 * sx,
            y: 172.0 * sy,
            w: 232.0 * sx,
            h: 140.0 * sy,
        };
        let t = ScreenRect {
            x: p.x + 22.0 * sx,
            y: p.y + 24.0 * sy,
            w: 185.0 * sx,
            h: 98.0 * sy,
        };
        (p, t)
    };

    ui.fill_rect(0.0, 0.0, w, h, 0.0, 0.0, 0.0, 0.35);
    let drew_frame = status_icons.is_some_and(|a| {
        a.draw(
            ui,
            "xiaoyouxikuang",
            panel_rect.x,
            panel_rect.y,
            panel_rect.x + panel_rect.w,
            panel_rect.y + panel_rect.h,
        )
    });
    if !drew_frame {
        ui.fill_rect(
            panel_rect.x,
            panel_rect.y,
            panel_rect.x + panel_rect.w,
            panel_rect.y + panel_rect.h,
            0.06,
            0.08,
            0.14,
            0.92,
        );
    }
    let frame_name = if ((elapsed / 0.15) as u32) % 2 == 0 {
        "tianhea"
    } else {
        "tianheb"
    };
    let drew_seq = bust_portraits.is_some_and(|a| {
        a.draw(
            ui,
            frame_name,
            tianhe_rect.x,
            tianhe_rect.y,
            tianhe_rect.x + tianhe_rect.w,
            tianhe_rect.y + tianhe_rect.h,
        )
    });
    if !drew_seq {
        ui.text_at_size(
            panel_rect.x + panel_rect.w * 0.32,
            panel_rect.y + panel_rect.h * 0.44,
            22.0,
            0.984,
            1.0,
            0.847,
            1.0,
            "速战中...",
        );
    }
}

fn render_mid_battle_dialogue(
    ui: &ComRc<IUiHost>,
    chrome: Option<&CombatChromeAtlas>,
    speaker: &str,
    text: &str,
    w: f32,
    h: f32,
    mx: f32,
    my: f32,
    clicked: bool,
) -> bool {
    let pw = 540.0_f32.min(w - 60.0);
    let ph = 112.0;
    let x0 = (w - pw) * 0.5;
    let y0 = h - ph - 140.0;
    let drew_chrome = chrome.is_some_and(|ch| {
        ch.draw(
            ui,
            "zhangdoukuan",
            x0 - 12.0,
            y0 - 10.0,
            x0 + pw + 12.0,
            y0 + ph + 10.0,
        )
    });
    ui.fill_rect(
        x0 + 10.0,
        y0 + 10.0,
        x0 + pw - 10.0,
        y0 + ph - 10.0,
        0.04,
        0.07,
        0.13,
        if drew_chrome { 0.82 } else { 0.92 },
    );
    let tx = x0 + 28.0;
    if !speaker.is_empty() {
        ui.text_at_size(tx, y0 + 18.0, 17.0, 1.0, 0.88, 0.48, 1.0, speaker);
    }
    ui.text_at_size(tx, y0 + 44.0, 15.0, 0.95, 0.96, 0.98, 1.0, text);
    draw_button(
        ui,
        x0 + pw - 118.0,
        y0 + ph - 36.0,
        96.0,
        24.0,
        "继续 [Space]",
        mx,
        my,
        clicked,
        true,
        false,
    )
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

#[allow(clippy::too_many_arguments)]
fn render_defeat_banner(
    ui: &ComRc<IUiHost>,
    atlas: Option<&CombatChromeAtlas>,
    age: f32,
    w: f32,
    h: f32,
) {
    // The native sprite draw centers the atlas image at (400, 280) in the reference viewport.
    let sx = w / 800.0;
    let sy = h / 600.0;
    let alpha = (2.0 - age).clamp(0.0, 1.0);
    ui.fill_rect(0.0, 0.0, w, h, 0.0, 0.0, 0.0, 0.65);
    if !atlas.is_some_and(|atlas| {
        atlas.draw_tinted(
            ui,
            "zhangdoushibai",
            324.5 * sx,
            47.5 * sy,
            475.5 * sx,
            512.5 * sy,
            [1.0, 1.0, 1.0, alpha],
        )
    }) {
        ui.text_at_size(
            w * 0.5 - 56.0,
            280.0 * sy - 16.0,
            28.0,
            0.95,
            0.35,
            0.30,
            alpha,
            "战斗失败",
        );
    }
}

fn render_settlement_overlay(
    ui: &ComRc<IUiHost>,
    sim: &BattleSimulation,
    sett: &BattleSettlement,
    ending_elapsed: f32,
    chrome: Option<&CombatChromeAtlas>,
    defeat_banner: Option<&CombatChromeAtlas>,
    layouts: Option<&CombatCeguiLayouts>,
    w: f32,
    h: f32,
    mx: f32,
    my: f32,
    clicked: bool,
) -> bool {
    if sett.outcome == BattleOutcome::Defeat {
        render_defeat_banner(ui, defeat_banner, ending_elapsed, w, h);
        return false;
    }

    let pw = 420.0_f32.min(w - 40.0);
    let ph = 300.0_f32.min(h - 40.0);
    let x0 = (w - pw) * 0.5;
    let y0 = (h - ph) * 0.5;

    ui.fill_rect(0.0, 0.0, w, h, 0.0, 0.0, 0.0, 0.45);
    let ending_layout = layouts.and_then(|l| l.ending_window.as_ref());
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
    let drew_cegui = ending_layout.is_some_and(|ew| {
        draw_layout_filtered(ui, ew, w, h, |name| {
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
                "PanelRole0" | "ImgRole0" | "ImgName0" | "ImgHp0" | "ImgRage0" | "ImgMp0"
                | "ZI" | "zi2" => Some(0),
                "PanelRole1" | "ImgRole1" | "ImgName1" | "ImgHp1" | "ImgRage1" | "ImgMp1"
                | "ZI1" | "zi21" => Some(1),
                "PanelRole2" | "ImgRole2" | "ImgName2" | "ImgHp2" | "ImgRage2" | "ImgMp2"
                | "ZI2" | "zi25" => Some(2),
                "PanelRole3" | "ImgRole3" | "ImgName3" | "ImgHp3" | "ImgRage3" | "ImgMp3"
                | "ZI3" | "zi26" => Some(3),
                _ => None,
            };
            panel_idx.is_some_and(|idx| !panel_active(idx))
        });
        true
    });

    // Native Victory grade stamp (`tedeng`/`yideng`/`erdeng`/`sandeng`/`sideng`) from
    // `zi_0.imageset` rendered inside `CombatEndingWindow.xml`'s `ImgScoreLv` rect.
    if sett.outcome == BattleOutcome::Victory {
        let (primary, fallback) = grade_sprite_name(sett.grade);
        if let Some(ew) = ending_layout {
            if show_grade {
                if let Some(gr) = find_window_rect(ew, "ImgScoreLv", w, h)
                    .or_else(|| find_window_rect(ew, "PanelScoreLv", w, h))
                {
                    if let Some(atlas) = defeat_banner {
                        let gw = gr.w * grade_slam;
                        let gh = gr.h * grade_slam;
                        let gx = gr.x + (gr.w - gw) * 0.5;
                        let gy = gr.y + (gr.h - gh) * 0.5;
                        if !atlas.draw(ui, primary, gx, gy, gx + gw, gy + gh) {
                            atlas.draw(ui, fallback, gx, gy, gx + gw, gy + gh);
                        }
                    }
                }
            }
            if let Some(ch) = chrome {
                if has_money {
                    if let Some(fr) = find_window_rect(ew, "PanelMoney", w, h) {
                        ch.draw_nine_slice(
                            ui,
                            fr.x,
                            fr.y,
                            fr.x + fr.w,
                            fr.y + fr.h,
                            "zhandoukuang",
                            45.0,
                            17.0,
                        );
                    }
                }
                if has_items {
                    if let Some(fr) = find_window_rect(ew, "PanelProp", w, h) {
                        ch.draw_nine_slice(
                            ui,
                            fr.x,
                            fr.y,
                            fr.x + fr.w,
                            fr.y + fr.h,
                            "zhandoukuang",
                            45.0,
                            17.0,
                        );
                    }
                }
                if has_bonus_prize {
                    if let Some(fr) = find_window_rect(ew, "PanelPrize", w, h) {
                        ch.draw_nine_slice(
                            ui,
                            fr.x,
                            fr.y,
                            fr.x + fr.w,
                            fr.y + fr.h,
                            "zhandoukuanggolden",
                            44.0,
                            22.0,
                        );
                    }
                }
            }
            if show_score {
                if let Some(sr) = find_window_rect(ew, "StaticScoreMark", w, h) {
                    let sy = sr.y + ((sr.h - 18.0).max(0.0)) * 0.5;
                    ui.text_at_size(
                        sr.x,
                        sy,
                        18.0,
                        1.0,
                        0.92,
                        0.62,
                        1.0,
                        &format!("评分 {}", sett.score),
                    );
                }
            }
            if has_money {
                if let Some(mr) = find_window_rect(ew, "StaticMoney", w, h) {
                    ui.text_at_size(
                        mr.x,
                        mr.y,
                        16.0,
                        1.0,
                        0.88,
                        0.48,
                        1.0,
                        &format!("获得金钱  +{} 文", sett.money_gained),
                    );
                }
            }
        }
    }

    let drew_chrome = drew_cegui
        || chrome.is_some_and(|ch| {
            let ok = ch.draw(
                ui,
                "zhangdoukuan",
                x0 - 10.0,
                y0 - 10.0,
                x0 + pw + 10.0,
                y0 + ph + 10.0,
            );
            let ow = 124.0;
            let oh = 26.0;
            ch.draw(
                ui,
                "dihuawens",
                x0 + (pw - ow) * 0.5,
                y0 - 20.0,
                x0 + (pw + ow) * 0.5,
                y0 + oh - 20.0,
            );
            ch.draw(
                ui,
                "dihuawenx",
                x0 + (pw - ow) * 0.5,
                y0 + ph - 6.0,
                x0 + (pw + ow) * 0.5,
                y0 + ph + oh - 6.0,
            );
            ok
        });
    if !drew_chrome {
        ui.fill_rect(x0, y0, x0 + pw, y0 + ph, 0.06, 0.08, 0.13, 0.94);
        ui.fill_rect(x0, y0, x0 + pw, y0 + 3.0, 1.0, 0.82, 0.28, 1.0);
    } else if !drew_cegui {
        // Semi-transparent dark backing inside the ornate jade frame for crisp text contrast.
        ui.fill_rect(
            x0 + 18.0,
            y0 + 18.0,
            x0 + pw - 18.0,
            y0 + ph - 18.0,
            0.04,
            0.07,
            0.13,
            0.80,
        );
    }
    // If CEGUI `CombatEndingWindow` isn't present, still stamp the native grade sprite in the
    // top-right corner of the victory panel.
    if !drew_cegui && sett.outcome == BattleOutcome::Victory {
        if let Some(atlas) = defeat_banner {
            let (primary, fallback) = grade_sprite_name(sett.grade);
            let gx0 = x0 + pw - 96.0;
            let gy0 = y0 + 14.0;
            if !atlas.draw(ui, primary, gx0, gy0, gx0 + 78.0, gy0 + 74.0) {
                atlas.draw(ui, fallback, gx0, gy0, gx0 + 78.0, gy0 + 74.0);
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
                    if lvl_up.is_some() && show_levelup {
                        ui.text_at_small(nr.x, nr.y, 0.92, 0.65, 0.08, 1.0, &lvl_text);
                    } else {
                        ui.text_at_small(nr.x, nr.y, 0.10, 0.14, 0.22, 1.0, &lvl_text);
                    }
                }
                let vitals = combatant
                    .map(|c| (c.hp, c.stats.max_hp, c.rage, c.mp, c.stats.max_mp))
                    .or_else(|| {
                        reserve.map(|r| (r.hp, r.stats.max_hp, r.rage, r.mp, r.stats.max_mp))
                    });
                if let Some((hp, max_hp, rage, mp, max_mp)) = vitals {
                    if let Some(hr) = find_window_rect(ew, &hp_w, w, h) {
                        ui.text_at_small(
                            hr.x,
                            hr.y,
                            0.12,
                            0.16,
                            0.24,
                            1.0,
                            &format!("{hp}/{max_hp}"),
                        );
                    }
                    if let Some(rr) = find_window_rect(ew, &rage_w, w, h) {
                        ui.text_at_small(rr.x, rr.y, 0.12, 0.16, 0.24, 1.0, &format!("{rage}"));
                    }
                    if let Some(mr) = find_window_rect(ew, &mp_w, w, h) {
                        ui.text_at_small(
                            mr.x,
                            mr.y,
                            0.12,
                            0.16,
                            0.24,
                            1.0,
                            &format!("{mp}/{max_mp}"),
                        );
                    }
                }
                if let Some(er) = find_window_rect(ew, &exp_w, w, h) {
                    ui.text_at_small(er.x, er.y, 0.08, 0.22, 0.42, 1.0, &format!("+{shown_exp}"));
                }
                if let Some(ndr) = find_window_rect(ew, &need_w, w, h) {
                    ui.text_at_small(ndr.x, ndr.y, 0.12, 0.20, 0.34, 1.0, &format!("{need_exp}"));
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
                            ui.text_at_small(nr.x, nr.y - 18.0, 1.0, 0.90, 0.38, 1.0, &hint);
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
                        ui.text_at_small(
                            pr.x + 4.0,
                            pr.y + 4.0 + row * 18.0,
                            1.0,
                            0.92,
                            0.55,
                            1.0,
                            &format!("{bonus_name} x{count}"),
                        );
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
                        ui.text_at_small(
                            ir.x + 4.0,
                            ir.y + 4.0 + row * 18.0,
                            0.92,
                            0.94,
                            0.98,
                            1.0,
                            &format!("{item_name} x{count}"),
                        );
                    }
                }
            }
            // Original `CombatEndingWindow.xml` has no "Continue" button; clicking anywhere
            // (or pressing Enter/Space) dismisses the settlement overlay.
            return clicked;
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
    ui.text_at_size(tx, y0 + 24.0, 20.0, 1.0, 0.92, 0.62, 1.0, &title);

    let mut y = y0 + 58.0;
    ui.text_at_size(
        tx,
        y,
        16.0,
        0.92,
        0.95,
        0.98,
        1.0,
        &format!(
            "评价分数: {}   获得金钱: +{} 文",
            sett.score, sett.money_gained
        ),
    );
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
        ui.text_at_small(
            x0 + 24.0,
            y,
            0.85,
            0.96,
            0.82,
            1.0,
            &format!("{}: +{} EXP{}{}", name, exp, lvl_up, learned_suffix),
        );
        y += 20.0;
    }

    if !sett.items_gained.is_empty() {
        y += 6.0;
        ui.text_at_small(x0 + 20.0, y, 0.78, 0.88, 1.0, 1.0, "获得物品:");
        y += 18.0;
        for &(item_id, count) in sett.items_gained.iter().take(4) {
            let item_name = sim
                .gameplay
                .properties
                .get(&item_id)
                .map(|p| p.name.as_str())
                .unwrap_or("物品");
            ui.text_at_small(
                x0 + 28.0,
                y,
                0.92,
                0.94,
                0.98,
                1.0,
                &format!("{} x{}", item_name, count),
            );
            y += 18.0;
        }
    }

    draw_button(
        ui,
        x0 + (pw - 140.0) * 0.5,
        y0 + ph - 42.0,
        140.0,
        30.0,
        "继续 [Enter]",
        mx,
        my,
        clicked,
        true,
        true,
    )
}

fn render_vfx_bursts(ui: &ComRc<IUiHost>, pres: &CombatPresentation, w: f32, h: f32) {
    // 2D fallback only when 3D depth-tested textured EFT quads are unavailable (e.g. Vita).
    if !pres.eft_player.renders_3d_quads() {
        for s in pres.collect_effect_overlay_sprites() {
            let alpha = s.rgba[3].clamp(0.0, 0.92);
            if alpha <= 0.02 {
                continue;
            }
            let Some((nx, ny)) = pres.project_world_to_norm(s.world_pos) else {
                continue;
            };
            let cx = nx * w;
            let cy = ny * h;
            let half = s.size.map(|size| (size * 0.45).clamp(2.5, 42.0));
            let (r, g, b) = (s.rgba[0], s.rgba[1], s.rgba[2]);
            // Outer soft halo + inner bright core for particle glow.
            ui.fill_rect(
                cx - half[0],
                cy - half[1],
                cx + half[0],
                cy + half[1],
                r,
                g,
                b,
                alpha * 0.45,
            );
            let core = half.map(|half| (half * 0.48).max(1.5));
            ui.fill_rect(
                cx - core[0],
                cy - core[1],
                cx + core[0],
                cy + core[1],
                (r + 0.25).min(1.0),
                (g + 0.25).min(1.0),
                (b + 0.25).min(1.0),
                alpha * if s.additive { 0.90 } else { 0.72 },
            );
        }
    }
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

#[allow(clippy::too_many_arguments)]
fn draw_button(
    ui: &ComRc<IUiHost>,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    label: &str,
    mx: f32,
    my: f32,
    clicked: bool,
    enabled: bool,
    highlighted: bool,
) -> bool {
    let hovered = enabled && mx >= x && mx <= x + w && my >= y && my <= y + h;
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
    hovered && clicked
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

/// Scrollable submenu list with mouse-wheel support, keyboard Up/Down/Enter selection,
/// scrollbar thumb, and ▲/▼ buttons. Returns `(clicked_or_confirmed_index, hovered_index)`.
/// Wraps CJK/ASCII description text cleanly inside `EditDescription`'s width so
/// long lines never clip past the right edge of `zhangdoukuan`.
#[allow(clippy::too_many_arguments)]
fn draw_wrapped_description(
    ui: &ComRc<IUiHost>,
    x: f32,
    y: f32,
    max_w: f32,
    max_h: f32,
    r: f32,
    g: f32,
    b: f32,
    a: f32,
    text: &str,
) {
    let line_h = 16.0_f32;
    let max_lines = ((max_h / line_h).floor() as usize).max(1);
    let mut lines: Vec<String> = Vec::new();
    for raw_line in text.split('\n') {
        let mut cur = String::new();
        let mut cur_w = 0.0_f32;
        for ch in raw_line.chars() {
            let cw = if ch.is_ascii() { 7.2 } else { 13.5 };
            if !cur.is_empty() && cur_w + cw > max_w {
                lines.push(std::mem::take(&mut cur));
                cur_w = 0.0;
                if lines.len() >= max_lines {
                    break;
                }
            }
            cur.push(ch);
            cur_w += cw;
        }
        if !cur.is_empty() && lines.len() < max_lines {
            lines.push(cur);
        }
        if lines.len() >= max_lines {
            break;
        }
    }
    for (i, line) in lines.iter().enumerate() {
        ui.text_at_small(x, y + i as f32 * line_h, r, g, b, a, line);
    }
}

fn estimate_small_text_width(text: &str) -> f32 {
    text.chars()
        .map(|ch| if ch.is_ascii() { 7.2 } else { 13.5 })
        .sum()
}

#[allow(clippy::too_many_arguments)]
fn render_scrollable_list(
    ui: &ComRc<IUiHost>,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    items: &[(&str, &str, bool)],
    scroll: &mut usize,
    selected: &mut usize,
    nav_delta: i32,
    kb_confirm: bool,
    pointer: UiPointer,
    chrome: Option<&ListChrome>,
    cursor: &mut CombatListCursor,
    pointer_moved: bool,
    empty_label: &str,
) -> (Option<usize>, Option<usize>) {
    if items.is_empty() {
        *scroll = 0;
        *selected = 0;
        *cursor = CombatListCursor::default();
        ui.text_at_small(x + 6.0, y + 14.0, 0.12, 0.18, 0.26, 0.95, empty_label);
        return (None, None);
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
    let list_painter = NativePainter::new(ui, [0.; 2], 1.);
    let mut arrow_states = [0; 2];
    if let Some(chrome) = chrome {
        let body = Rect { x, y, w: item_w, h };
        let hit = body
            .contains(mx, my)
            .then(|| first + ((my - y) / row_step) as usize)
            .filter(|&idx| idx < end);
        if pointer_moved && let Some(idx) = hit {
            cursor.hover = idx;
        }
        for (node, (rect, visible)) in cursor.controls.roots_mut().iter_mut().zip([
            (body, true),
            (up, need_bar),
            (down_button, need_bar),
        ]) {
            node.rect = UiRect::new(rect.x, rect.y, rect.w, rect.h);
            node.visible = visible;
        }
        let (frame, events) = cursor
            .controls
            .update_frame(ui, [0.; 2], [1.; 2], pointer, None);
        arrow_states = [LIST_UP, LIST_DOWN].map(|id| {
            let state = frame.root_control_state(cursor.controls.node(id).unwrap());
            if state.hovered && state.pressed {
                2
            } else {
                usize::from(state.hovered)
            }
        });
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
        if (kb_confirm || released) && items[cursor.hover].2 {
            picked = hovered;
        }
        for vis_idx in 0..end - first {
            let ry = y + vis_idx as f32 * row_step;
            list_painter.sprite(
                &chrome.row_sep,
                Rect {
                    x,
                    y: ry + row_h,
                    w: item_w,
                    h: row_step - row_h,
                },
            );
        }
    }
    for (vis_idx, idx) in (first..end).enumerate() {
        let (left_col, right_col, enabled) = items[idx];
        let ry = y + vis_idx as f32 * row_step;
        let is_hov = mx >= x && mx <= x + item_w && my >= ry && my <= ry + row_h;
        if chrome.is_none() && is_hov {
            hovered = Some(idx);
            *selected = idx;
        }
        let is_selected = *selected == idx;
        if let Some(chrome) = chrome {
            let row = Rect {
                x,
                y: ry,
                w: item_w,
                h: row_h,
            };
            chrome.paint_brushes(
                list_painter,
                row,
                cursor.selected == Some(idx),
                cursor.hover == idx,
                false,
            );
            let (tr, tg, tb, ta) = if !enabled {
                (0.42, 0.48, 0.55, 0.88)
            } else {
                (0.06, 0.11, 0.18, 1.0)
            };
            ui.text_at_small(x + 8.0, ry + 4.0, tr, tg, tb, ta, left_col);
            if !right_col.is_empty() {
                let rw = estimate_small_text_width(right_col);
                let rx = (x + item_w - rw - 10.0).max(x + item_w * 0.56);
                ui.text_at_small(rx, ry + 4.0, tr, tg, tb, ta, right_col);
            }
        } else {
            let combined = if right_col.is_empty() {
                left_col.to_string()
            } else {
                format!("{left_col} ({right_col})")
            };
            if draw_button(
                ui,
                x,
                ry,
                item_w,
                row_h,
                &combined,
                mx,
                my,
                clicked,
                enabled,
                is_selected,
            ) {
                picked = Some(idx);
            }
        }
    }
    if chrome.is_none()
        && picked.is_none()
        && kb_confirm
        && items.get(*selected).is_some_and(|&(_, _, ok)| ok)
    {
        picked = Some(*selected);
    }

    if need_bar && let Some(chrome) = chrome {
        let track = Rect {
            y: y + up.h,
            h: h - 2.0 * up.h,
            ..up
        };
        chrome.track.draw(ui, track, 0.0, 0.0, 1.0);
        for ((rect, art), state) in [(up, &chrome.up), (down_button, &chrome.down)]
            .into_iter()
            .zip(arrow_states)
        {
            art[state].draw(ui, rect, 0.0, 0.0, 1.0);
        }
        let thumb_h = (track.h * (visible as f32 / items.len() as f32)).clamp(12.0, track.h);
        let thumb = Rect {
            y: track.y + (track.h - thumb_h) * (*scroll as f32 / max_scroll as f32),
            h: thumb_h,
            ..track
        };
        chrome.draw_thumb(ui, thumb, 4.0, thumb.contains(mx, my), 0.0, 0.0, 1.0);
    } else if need_bar {
        let bx = x + w - bar_w;
        let btn_h = 18.0;
        if draw_button(
            ui,
            bx,
            y,
            bar_w,
            btn_h,
            "▲",
            mx,
            my,
            clicked,
            *scroll > 0,
            false,
        ) {
            *scroll = scroll.saturating_sub(1);
        }
        if draw_button(
            ui,
            bx,
            y + h - btn_h,
            bar_w,
            btn_h,
            "▼",
            mx,
            my,
            clicked,
            *scroll < max_scroll,
            false,
        ) {
            *scroll = (*scroll + 1).min(max_scroll);
        }
        let track_y = y + btn_h + 2.0;
        let track_h = (h - 2.0 * btn_h - 4.0).max(12.0);
        ui.fill_rect(
            bx + 3.0,
            track_y,
            bx + bar_w - 3.0,
            track_y + track_h,
            0.12,
            0.15,
            0.22,
            0.85,
        );
        let thumb_h = (track_h * (visible as f32 / items.len() as f32)).clamp(12.0, track_h);
        let thumb_y = track_y + (track_h - thumb_h) * (*scroll as f32 / max_scroll as f32);
        ui.fill_rect(
            bx + 2.0,
            thumb_y,
            bx + bar_w - 2.0,
            thumb_y + thumb_h,
            0.56,
            0.72,
            0.88,
            0.92,
        );
    }

    (picked, hovered)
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
                    assert!(
                        tabs.paint(&ui, &layout, positions, click(second), &choices, Some(0))
                            .is_none()
                    );
                    let choices = [(first, 0, true), (second, 1, true)];
                    assert!(matches!(
                        tabs.paint(&ui, &layout, positions, click(second), &choices, Some(0)),
                        Some(CombatTabAction::Select(1))
                    ));
                    assert!(
                        tabs.paint(&ui, &layout, positions, click(second), &choices, Some(1))
                            .is_none()
                    );
                }
                assert!(matches!(
                    tabs.paint::<()>(&ui, &layout, positions, click("anniu-shu"), &[], None),
                    Some(CombatTabAction::Close)
                ));

                let list = find_window_rect(&layout, "List", width, height).unwrap();
                let mut cursor = CombatListCursor::default();
                let (mut scroll, mut selected) = (0, 0);
                let mut rows = vec![("other row", "", true); 32];
                rows[..3].copy_from_slice(&[
                    ("first", "", true),
                    ("second", "", true),
                    ("disabled", "", false),
                ]);
                let mut frame = |nav, confirm, moved, pressed, held| {
                    render_scrollable_list(
                        &ui,
                        list.x,
                        list.y,
                        list.w,
                        list.h,
                        &rows,
                        &mut scroll,
                        &mut selected,
                        nav,
                        confirm,
                        UiPointer::new([list.x + 10.0, list.y + 8.0], held, pressed),
                        Some(chrome),
                        &mut cursor,
                        moved,
                        "",
                    )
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
                    render_scrollable_list(
                        &ui,
                        list.x,
                        list.y,
                        list.w,
                        list.h,
                        &rows,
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
                assert_eq!(frame(UiPointer::new(body, true, true)).0, None);
                recording.calls.borrow_mut().clear();
                assert_eq!(frame(UiPointer::new(down_arrow, true, false)).0, None);
                assert!(arrow_painted(0) && !arrow_painted(2));
                assert_eq!(frame(UiPointer::new(down_arrow, false, false)).0, None);
                recording.calls.borrow_mut().clear();
                assert_eq!(frame(UiPointer::new(down_arrow, true, true)).0, None);
                assert!(arrow_painted(2));
                assert!(
                    recording
                        .calls
                        .borrow()
                        .iter()
                        .any(|call| matches!(call, UiCall::TextAt { s, .. } if s == "first"))
                );
                recording.calls.borrow_mut().clear();
                assert_eq!(frame(UiPointer::new(body, false, false)), (None, Some(1)));
                assert!(
                    !recording
                        .calls
                        .borrow()
                        .iter()
                        .any(|call| matches!(call, UiCall::TextAt { s, .. } if s == "first"))
                );
                assert_eq!(scroll, 1);
            }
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
            render_defeat_banner(&ui, Some(&atlas), age, w, h);
            assert!(recorder.calls.borrow().iter().any(|call| matches!(
                call,
                UiCall::TintedImageRect { texture_com_id: 17, rect, color, .. }
                    if *rect == expected_rect && *color == [1.0, 1.0, 1.0, expected_alpha]
            )));
        }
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
        let mut hud = CombatHudState::default();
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
