use std::rc::Rc;

use crosscom::ComRc;
use radiance::ui::{UiEvent, UiInspectionCollector, UiLayerId, UiRect, UiScreenId, UiTree};
use radiance_scripting::comdef::services::ISprite;

use super::{
    canvas::{Canvas, Pointer, two, variant},
    confirmation::{ConfirmationDialog, ConfirmationInput, shortcut},
    save_font::SaveFont,
    save_load::{
        AudioControls, Browser, BrowserKeys, BrowserLayer, PreparedBrowserLayer, SlotAction,
        SystemExitButton,
    },
};
use crate::openpal3::{
    appraisal_art::{note_animation_blend, opening_note_panel},
    comdef::IPal3MenuState,
    composition::{Blocked, Outcome},
    menu_effects::SynthesisSparks,
    menu_preview::{BookClip, LINEUP_MARKER_SCAN, LineupHit, LineupPick},
    menu_state::Pal3MenuState,
    ui_atlas::LIST_SELECTION_SPRITE,
};

const ROOT: &str = "ui/GameMainUI/";
const COMMON: &str = "ui/GameMainUI/Communal/";
const TOOLBAR: &str = "ui/GameMainUI/Communal/StpCtl/";
const PAL3A_BOOK_EXIT: [f64; 4] = [745., 539., 56., 62.];
const PAL3A_BOOK_COVER: [f64; 4] = [449., 116., 258., 371.];
const JOURNAL_ROWS: i32 = 9;
const LINEUP_LEADER_NOTICE: &str = "非迷宫，不可更换队列";
const LINEUP_FAVOR_PANEL: [f64; 4] = [392., 0., 248., 103.];
const LINEUP_FAVOR_FILL_WIDTH: f64 = 125.;
const INVENTORY_VISIBLE_ROWS: usize = 12;
const INVENTORY_CATEGORIES: [&str; 6] = [
    "Resume", "Treasure", "Attack", "Smelt", "Ancient", "Special",
];
const ITEM_SORTS: [&str; 3] = ["SortUse", "SortPrice", "SortFunc"];
const LIST_UP: [f64; 4] = [536., 216., 22., 26.];
const LIST_DOWN: [f64; 4] = [536., 448., 22., 26.];
const LIST_TRACK: [f64; 4] = [536., 242., 22., 206.];
const SYSTEM_CHROME: (u64, &str, bool) = (9, "System chrome", false);
const MENU_TOOLBAR: (u64, &str, bool) = (14, "Menu toolbar", false);

enum InventoryRowAction {
    Select { index: i32, item: i32 },
    Arm { index: i32, item: i32 },
}

#[derive(Clone, Copy)]
enum JusticeBook {
    Closed,
    Turning { category: usize, record: usize },
    Open,
}

enum CompositionDialog {
    Confirm {
        role: i32,
        product: i32,
    },
    Resolving {
        started: i32,
        product: i32,
        outcome: Outcome,
    },
    Notice {
        shown: i32,
        armed: bool,
        text: String,
    },
}

enum JournalExit {
    Waiting(i32),
    Ready,
}

enum LineupNotice {
    Open { shown: i32, armed: bool },
    Closing { started: i32 },
}

pub(super) struct Menu {
    pub keys: BrowserKeys,
    tab: i32,
    role: i32,
    page: i32,
    party_page: i32,
    item: i32,
    equipment_slot: i32,
    held: i32,
    category: usize,
    equipment_category: usize,
    from_bag: bool,
    description_first: i32,
    using_item: i32,
    native_targeting: bool,
    feedback: String,
    browser: Browser,
    backdrop: Option<Rc<UiTree>>,
    toolbar: Option<Rc<UiTree>>,
    inventory_frame: Option<Rc<UiTree>>,
    inventory_chrome: Option<Rc<UiTree>>,
    inventory_details: Option<Rc<UiTree>>,
    inventory_grid: Option<Rc<UiTree>>,
    inventory_selection: Option<Rc<UiTree>>,
    inventory_rows: Option<Rc<UiTree>>,
    inventory_categories: Option<Rc<UiTree>>,
    inventory_scroll: Option<Rc<UiTree>>,
    inventory_sort: Option<Rc<UiTree>>,
    inventory_action: Option<Rc<UiTree>>,
    inventory_party: Option<Rc<UiTree>>,
    confirmation_dialog: ConfirmationDialog,
    audio: AudioControls,
    system_chrome: Option<Rc<UiTree>>,
    system_exit: SystemExitButton,
    exit_confirmation: bool,
    journal_exit: Option<JournalExit>,
    released_at: i32,
    click_cycle: i32,
    was_down: bool,
    second_click: bool,
    target_mask: i32,
    arrow_y: i32,
    arrow_back: bool,
    arrow_time: i32,
    magic_category: i32,
    magic_index: i32,
    magic_target: Option<FieldMagicTarget>,
    composition_dialog: Option<CompositionDialog>,
    synthesis_sparks: SynthesisSparks,
    now: i32,
    sword_element: usize,
    sword_positive: bool,
    sword_purifying: bool,
    sword_confirmation: bool,
    sword_stock_category: i32,
    book_category: usize,
    book_index: usize,
    justice_book: JusticeBook,
    list_cursor: i32,
    magic_first: i32,
    item_sort: u8,
    toolbar_open_at: i32,
    lineup_camera: LineupCameraInput,
    lineup_selection: Option<LineupHit>,
    lineup_favor: LineupFavorAnimation,
    lineup_notice: Option<LineupNotice>,
    notes: [Option<ComRc<ISprite>>; 9],
}

struct LineupCameraInput {
    pitch: f32,
    last_mouse_y: Option<f32>,
}

#[derive(Default)]
struct LineupFavorAnimation {
    last_update: Option<i32>,
    widths: [f64; 2],
}

impl Default for LineupCameraInput {
    fn default() -> Self {
        Self {
            pitch: super::super::menu_preview::LINEUP_INITIAL_PITCH,
            last_mouse_y: None,
        }
    }
}

impl LineupCameraInput {
    fn sample(&mut self, mouse_y: f32, drag_admitted: bool) {
        let mouse_y = (mouse_y.abs() < i32::MAX as f32).then_some(mouse_y);
        let previous = std::mem::replace(&mut self.last_mouse_y, mouse_y);
        // Retail reads the delta since the preceding input poll, even on the press frame.
        if drag_admitted && let (Some(previous), Some(current)) = (previous, mouse_y) {
            self.pitch = (self.pitch + current - previous).clamp(-86., -15.);
        }
    }
}

struct FieldMagicTarget {
    spell: i32,
    role: i32,
}

impl Default for Menu {
    fn default() -> Self {
        Self {
            keys: BrowserKeys::default(),
            tab: 0,
            role: 0,
            page: 0,
            party_page: 0,
            item: 0,
            equipment_slot: 5,
            held: -1,
            category: 0,
            equipment_category: 0,
            from_bag: false,
            description_first: 0,
            using_item: 0,
            native_targeting: false,
            feedback: String::new(),
            browser: Browser::default(),
            backdrop: None,
            toolbar: None,
            inventory_frame: None,
            inventory_chrome: None,
            inventory_details: None,
            inventory_grid: None,
            inventory_selection: None,
            inventory_rows: None,
            inventory_categories: None,
            inventory_scroll: None,
            inventory_sort: None,
            inventory_action: None,
            inventory_party: None,
            confirmation_dialog: ConfirmationDialog::default(),
            audio: AudioControls::default(),
            system_chrome: None,
            system_exit: SystemExitButton::default(),
            exit_confirmation: false,
            journal_exit: None,
            released_at: 0,
            click_cycle: 0,
            was_down: false,
            second_click: false,
            target_mask: 0,
            arrow_y: 6,
            arrow_back: false,
            arrow_time: -1,
            magic_category: 0,
            magic_index: 0,
            magic_target: None,
            composition_dialog: None,
            synthesis_sparks: SynthesisSparks::default(),
            now: 0,
            sword_element: 3,
            sword_positive: true,
            sword_purifying: false,
            sword_confirmation: false,
            sword_stock_category: 0,
            book_category: 0,
            book_index: 0,
            justice_book: JusticeBook::Closed,
            list_cursor: -1,
            magic_first: 0,
            item_sort: 0,
            toolbar_open_at: -1,
            lineup_camera: LineupCameraInput::default(),
            lineup_selection: None,
            lineup_favor: LineupFavorAnimation::default(),
            lineup_notice: None,
            notes: Default::default(),
        }
    }
}

impl Menu {
    pub fn with_save_font(font: Option<Rc<SaveFont>>, notes: [Option<ComRc<ISprite>>; 9]) -> Self {
        let mut menu = Self {
            notes,
            ..Self::default()
        };
        menu.browser.font = font;
        menu
    }

    pub fn tick(&mut self, now: i32, down: bool) {
        self.now = now;
        if self.toolbar_open_at == -2 {
            self.toolbar_open_at = now;
        }
        self.second_click = false;
        if !down {
            if self.was_down {
                self.released_at = now;
            }
            if elapsed(now, self.released_at) > 100 {
                self.click_cycle = 0;
            }
        } else if !self.was_down {
            self.click_cycle = if self.click_cycle == 0 { 1 } else { 2 };
            self.second_click = self.click_cycle == 2;
        }
        self.was_down = down;
        if self.arrow_time < 0 {
            self.arrow_time = now;
        }
        if elapsed(now, self.arrow_time) > 36 {
            self.arrow_time = -1;
            self.arrow_y += if self.arrow_back { 2 } else { -2 };
            if self.arrow_y <= 0 {
                self.arrow_y = 0;
                self.arrow_back = true;
            }
            if self.arrow_y >= 6 {
                self.arrow_y = 6;
                self.arrow_back = false;
            }
        }
    }

    pub fn on_open(&mut self, game: &ComRc<IPal3MenuState>) {
        game.status_opened();
        if self.is_handbook() && game.is_pal3a() {
            self.tab = 0;
        }
        self.audio.finish(game);
        game.sword_purify_cancel();
        self.exit_confirmation = false;
        self.system_exit.reset();
        self.journal_exit = None;
        self.composition_dialog = None;
        self.lineup_notice = None;
        self.held = -1;
        self.click_cycle = 0;
        self.was_down = false;
        self.second_click = false;
        self.feedback.clear();
        self.toolbar_open_at = -2;
        self.enter_panel(game);
        if self.tab == 7 {
            self.browser
                .begin_adventure(game.save_slots(), game.is_pal3a(), self.browser.saving);
        }
    }

    pub fn on_close(&mut self, game: &ComRc<IPal3MenuState>) {
        self.audio.finish(game);
        self.toolbar = None;
        self.reset_inventory_pointer();
        self.composition_dialog = None;
        self.lineup_notice = None;
        game.sword_purify_cancel();
        self.sword_purifying = false;
        self.sword_confirmation = false;
        self.sword_confirmation = false;
        self.exit_confirmation = false;
        self.system_exit.reset();
        self.journal_exit = None;
        self.cancel_item();
        self.magic_target = None;
        if self.tab == 6 && game.is_pal3a() {
            self.tab = 0;
        }
    }

    pub(crate) fn toolbar_slide_y(&self) -> f64 {
        const DURATION_MS: f64 = 180.;
        const OFFSET_Y: f64 = 57.;
        if self.toolbar_open_at == -1 {
            return 0.;
        }
        if self.toolbar_open_at == -2 {
            return OFFSET_Y;
        }
        let t = (elapsed(self.now, self.toolbar_open_at).max(0) as f64 / DURATION_MS).clamp(0., 1.);
        let eased = 1. - (1. - t) * (1. - t);
        OFFSET_Y * (1. - eased)
    }

    pub fn select_page(&mut self, game: &ComRc<IPal3MenuState>, page: i32) {
        if self.tab == 6 && page == 6 && game.is_pal3a() {
            return;
        }

        if (0..=7).contains(&page)
            && (game.menu_page_available(page) || (page == 6 && game.is_pal3a()))
        {
            if self.tab != page {
                game.sword_purify_cancel();
            }
            self.tab = page;
            self.enter_panel(game);
            self.feedback.clear();
            if page == 7 {
                self.browser
                    .begin_adventure(game.save_slots(), game.is_pal3a(), true);
            }
        }
    }

    pub(super) fn is_handbook(&self) -> bool {
        self.tab == 6
    }

    fn cancel_item(&mut self) {
        self.using_item = 0;
        self.native_targeting = false;
        self.target_mask = 0;
    }

    fn reset_panel(&mut self) {
        self.reset_inventory_pointer();
        self.page = 0;
        self.item = 0;
        self.from_bag = false;
        self.description_first = 0;
        self.list_cursor = -1;
        self.magic_index = 0;
        self.magic_first = 0;
        self.magic_target = None;
        self.sword_positive = true;
        self.sword_purifying = false;
        self.sword_stock_category = 0;
        self.cancel_item();
    }

    fn reset_inventory_pointer(&mut self) {
        for tree in [
            &mut self.inventory_rows,
            &mut self.inventory_categories,
            &mut self.inventory_scroll,
            &mut self.inventory_sort,
            &mut self.inventory_action,
            &mut self.inventory_party,
        ]
        .into_iter()
        .flatten()
        {
            Rc::make_mut(tree).reset_pointer();
        }
    }

    fn enter_panel(&mut self, game: &ComRc<IPal3MenuState>) {
        self.reset_panel();
        self.lineup_camera = LineupCameraInput::default();
        self.lineup_selection = None;
        self.lineup_favor = LineupFavorAnimation::default();
        if matches!(self.tab, 1..=3) {
            self.role = game.member_role(0);
            self.party_page = 0;
        }
        match self.tab {
            0 => game.status_opened(),
            1 => self.category = 0,
            2 => {
                self.equipment_category = 0;
                self.equipment_slot = 5;
            }
            3 => self.magic_category = 0,
            5 if game.is_pal3a() && game.journal_count() > 0 => self.list_cursor = 0,
            6 if game.is_pal3a() => {
                self.book_category = 0;
                self.book_index = 0;
                self.justice_book = JusticeBook::Closed;
                game.inner::<Pal3MenuState>()
                    .request_justice_book_clip(BookClip::Cover);
                self.held = -1;
            }
            _ => {}
        }
    }

    fn cycle_role(&mut self, game: &ComRc<IPal3MenuState>, previous: bool) {
        let count = game.member_count();
        if count == 0 {
            return;
        }
        let current = (0..count)
            .find(|&i| game.member_role(i) == self.role)
            .unwrap_or(0);
        let role = game.member_role((current + if previous { count - 1 } else { 1 }) % count);
        if self.native_targeting {
            self.role = role;
            self.target_mask = game.item_target_mask(self.using_item, role, false);
        } else {
            self.reset_panel();
            self.role = role;
        }
        self.party_page = if game.member_count() > 4 && role == game.member_role(4) {
            4
        } else {
            0
        };
        self.held = -1;
        self.feedback.clear();
    }

    fn panel_keys(&mut self, game: &ComRc<IPal3MenuState>, keys: BrowserKeys) -> bool {
        if self.tab == 5 && self.sword_purifying && keys.cancel {
            game.sword_purify_cancel();
            self.sword_purifying = false;
            self.sword_confirmation = false;
            return true;
        }
        if self.tab == 5 && self.sword_purifying && (keys.left || keys.right) {
            self.sword_stock_category =
                (self.sword_stock_category + if keys.left { 4 } else { 1 }) % 5;
            return true;
        }
        if self.tab == 6 && (keys.left || keys.right) {
            self.move_handbook(game, if keys.left { -1 } else { 1 });
            return true;
        }
        if self.tab == 5 && game.is_pal3a() {
            let count = game.journal_count();
            if count > 0 && (keys.up || keys.down) {
                let had_selection = (0..count).contains(&self.list_cursor);
                let first = self.page;
                self.list_cursor =
                    (self.list_cursor + if keys.up { -1 } else { 1 }).clamp(0, count - 1);
                self.page = first
                    .min(self.list_cursor)
                    .max(self.list_cursor - (JOURNAL_ROWS - 1));
                if count > JOURNAL_ROWS && had_selection && self.page != first {
                    game.inner::<Pal3MenuState>().queue_menu_sound("wa016");
                }
                self.description_first = 0;
                self.held = -1;
                return true;
            }
            return false;
        }
        if self.tab == 4 {
            if keys.up || keys.down {
                self.cycle_role(game, keys.up);
                return true;
            }
            if keys.left || keys.right {
                let slot = game.formation_slot(self.role);
                let step = if keys.left { -1 } else { 1 };
                game.set_formation_slot(self.role, (slot + step).clamp(1, 6));
                self.lineup_selection = None;
                self.held = -1;
                return true;
            }
            if keys.confirm {
                self.change_lineup_leader(game);
                self.held = -1;
                return true;
            }
            return false;
        }
        if !matches!(self.tab, 1..=3) {
            return false;
        }
        if self.magic_target.is_some() {
            if keys.space {
                self.cast_magic(game);
            } else if keys.page_up || keys.page_down {
                self.cycle_magic_target(game, keys.page_up);
            } else {
                return false;
            }
            self.held = -1;
            return true;
        }
        if keys.page_up || keys.page_down {
            if self.tab != 1 || self.native_targeting {
                self.cycle_role(game, keys.page_up);
                return true;
            }
        }
        if self.tab == 1 && self.native_targeting {
            if keys.space {
                self.use_on(game, self.role);
                self.held = -1;
                return true;
            }
            return false;
        }
        if keys.left || keys.right {
            let step = if keys.left { -1 } else { 1 };
            match self.tab {
                1 => {
                    self.category = (self.category as i32 + step).clamp(0, 5) as usize;
                }
                2 => {
                    let slots = [5, 0, 1, 2, 3, 4];
                    let current = slots
                        .iter()
                        .position(|&s| s == self.equipment_slot)
                        .unwrap_or(0);
                    self.equipment_slot = slots[(current as i32 + step).clamp(0, 5) as usize];
                    self.equipment_category = match self.equipment_slot {
                        5 => 0,
                        0 => 1,
                        1 => 2,
                        2 => 3,
                        _ => 4,
                    };
                }
                3 => {
                    let categories = [0, 4, 3, 1, 2, 5, 6, 7];
                    let categories = if game.is_pal3a() {
                        &categories[..7]
                    } else {
                        &categories[..]
                    };
                    let current = categories
                        .iter()
                        .position(|&c| c == self.magic_category)
                        .unwrap_or(0);
                    let next = (current as i32 + step).clamp(0, categories.len() as i32 - 1);
                    self.magic_category = categories[next as usize];
                }
                _ => unreachable!(),
            }
            self.reset_panel();
            self.feedback.clear();
            self.held = -1;
            return true;
        }
        if self.tab == 3 {
            let count = game.magic_count(self.role, self.magic_category);
            if keys.up || keys.down {
                if count > 0 {
                    self.list_cursor =
                        (self.list_cursor + if keys.up { -1 } else { 1 }).clamp(0, count - 1);
                    self.magic_index = self.list_cursor;
                    self.magic_first = self
                        .magic_first
                        .min(self.magic_index)
                        .max(self.magic_index - 9);
                    self.description_first = 0;
                }
                self.held = -1;
                if !keys.confirm {
                    return true;
                }
            }
            if keys.confirm && (0..count).contains(&self.list_cursor) {
                let spell = game.magic_item(self.role, self.magic_category, self.list_cursor);
                if self.magic_category == 7 {
                    self.confirm_composition(game, spell);
                } else {
                    self.arm_magic(game, spell);
                }
                self.held = -1;
                return true;
            }
            return false;
        }
        let indices = self.inventory_indices(game);
        if keys.up || keys.down {
            if !indices.is_empty() {
                let current = if self.list_cursor < 0 {
                    -1
                } else {
                    indices
                        .iter()
                        .position(|&i| game.inventory_item(i) == self.item)
                        .map_or(-1, |i| i as i32)
                };
                let next =
                    (current + if keys.up { -1 } else { 1 }).clamp(0, indices.len() as i32 - 1);
                self.select_item(game.inventory_item(indices[next as usize]));
                self.list_cursor = next;
                self.from_bag = self.tab == 2;
                self.page = self.page.min(next).max(next - 11);
            }
            self.held = -1;
            if !keys.confirm {
                return true;
            }
        }
        if keys.confirm {
            if self.list_cursor >= 0 && indices.iter().any(|&i| game.inventory_item(i) == self.item)
            {
                if self.tab == 1 {
                    self.arm_item(game);
                } else {
                    self.activate_action(game);
                }
            }
            self.held = -1;
            return true;
        }
        false
    }

    fn arm_item(&mut self, game: &ComRc<IPal3MenuState>) {
        if has_item_target(game, self.item) {
            self.using_item = self.item;
            self.native_targeting = true;
            self.feedback.clear();
            self.target_mask = game.item_target_mask(self.item, -1, true);
            game.play_item_menu_sound(true);
        } else {
            self.feedback = "此物品当前无法使用".into();
            game.play_item_menu_sound(false);
        }
    }

    fn use_on(&mut self, game: &ComRc<IPal3MenuState>, role: i32) {
        let target = if game.item_use_scope(self.using_item) == 2 {
            -1
        } else {
            role
        };
        let used = game.use_item(target, self.using_item);
        self.feedback = if used {
            "使用成功"
        } else {
            "该队员当前无法使用"
        }
        .into();
        if !used {
            game.play_item_menu_sound(false);
        }
        if used {
            self.role = role;
            if !self.native_targeting || !has_item_target(game, self.using_item) {
                self.cancel_item();
            } else {
                self.target_mask = game.item_target_mask(self.using_item, -1, false);
            }
        }
    }

    fn arm_magic(&mut self, game: &ComRc<IPal3MenuState>, spell: i32) {
        let role = game.field_magic_target(self.role, spell);
        if role == -2 {
            self.feedback = "此仙术当前无法施放".into();
            return;
        }
        if role >= 0 {
            self.show_magic_target_page(game, role);
        }
        self.magic_target = Some(FieldMagicTarget { spell, role });
        self.feedback.clear();
    }

    fn show_magic_target_page(&mut self, game: &ComRc<IPal3MenuState>, role: i32) {
        self.party_page = if game.member_count() > 4 && game.member_role(4) == role {
            4
        } else {
            0
        };
    }

    fn cycle_magic_target(&mut self, game: &ComRc<IPal3MenuState>, previous: bool) {
        let Some(target) = self.magic_target.as_mut().filter(|target| target.role >= 0) else {
            return;
        };
        let mask = game.field_magic_targets(self.role, target.spell);
        let count = game.member_count();
        let Some(current) = (0..count).find(|&i| game.member_role(i) == target.role) else {
            return;
        };
        let role = (1..=count)
            .map(|step| {
                game.member_role((current + if previous { count - step } else { step }) % count)
            })
            .find(|&role| role >= 0 && mask & (1 << role) != 0);
        if let Some(role) = role {
            target.role = role;
            self.show_magic_target_page(game, role);
        }
    }

    fn cast_magic(&mut self, game: &ComRc<IPal3MenuState>) {
        let Some(target) = self.magic_target.take() else {
            return;
        };
        self.feedback = match game.cast_field_magic(self.role, target.spell, target.role) {
            2 => {
                self.magic_target = Some(target);
                "施放成功"
            }
            1 => "施放成功",
            _ => "此仙术当前无法施放",
        }
        .into();
    }

    fn button(&mut self, id: i32, over: bool, p: Pointer) -> bool {
        p.button(&mut self.held, id, over)
    }

    pub fn paint(&mut self, c: &Canvas, game: &ComRc<IPal3MenuState>, p: Pointer) -> bool {
        let mut inspection = match self.tab {
            1 => self.browser.begin_inspection(c, UiScreenId(3)),
            7 => self.browser.begin_inspection(c, UiScreenId(2)),
            _ => None,
        };
        let open = self.paint_frame(c, game, p, &mut inspection);
        self.browser.present_inspector(c, inspection);
        open
    }

    fn paint_frame(
        &mut self,
        c: &Canvas,
        game: &ComRc<IPal3MenuState>,
        p: Pointer,
        inspection: &mut Option<UiInspectionCollector>,
    ) -> bool {
        let (mut p, inspector_blocks) = if matches!(self.tab, 1 | 7) {
            self.browser.inspector_pointer(p)
        } else {
            (p, false)
        };
        if self.tab == 1 && inspector_blocks {
            self.click_cycle = 0;
            self.second_click = false;
            self.held = -1;
            self.reset_inventory_pointer();
        }
        let right_click = c.ui.mouse_clicked(1);
        if right_click || (self.using_item != 0 && !has_item_target(game, self.using_item)) {
            self.cancel_item();
            self.held = -1;
            self.system_exit.reset();
            self.toolbar = None;
            self.reset_inventory_pointer();
            self.feedback.clear();
        }
        let exiting = self.exit_confirmation;
        let mut keys = std::mem::take(&mut self.keys);
        if self.tab == 6 && game.is_pal3a() {
            if keys.cancel {
                return false;
            }
            c.blit("UI/Menu/background.tga", 0., 0., 800., 600.);
            let host = game.inner::<Pal3MenuState>();
            let (texture, playing) = host.justice_book_frame();
            if texture != 0 {
                c.image(texture, [0., 0., 800., 600.], [0., 0., 1., 1.]);
            }
            if let JusticeBook::Turning { category, record } = self.justice_book
                && !playing
            {
                self.book_category = category;
                self.book_index = record;
                self.justice_book = JusticeBook::Open;
            }
            match self.justice_book {
                JusticeBook::Closed => {
                    let [x, y, w, h] = PAL3A_BOOK_COVER;
                    if p.press && p.over(x, y, w, h) {
                        self.turn_justice_book(game, BookClip::Opening, 0, 0);
                    } else if let Some(category) =
                        self.paint_book_tabs(c, "UI/SubGame/JusticeBook/", p, None)
                    {
                        self.turn_justice_book(game, BookClip::Next, category, 0);
                    }
                }
                JusticeBook::Open => {
                    if self.panel_keys(game, keys) {
                        p.press = false;
                        p.release = false;
                    }
                    if matches!(self.justice_book, JusticeBook::Open) {
                        self.paint_handbook(c, game, p);
                    }
                }
                JusticeBook::Turning { .. } => {}
            }
            let [x, y, w, h] = PAL3A_BOOK_EXIT;
            let over = p.over(x, y, w, h);
            c.blit(
                &format!("UI/Menu/Sub_Exit{}.tga", variant(over, p.down)),
                x,
                y,
                w,
                h,
            );
            return !self.button(20, over, p);
        }
        let composition_was_open = self.composition_dialog.is_some();
        let lineup_notice_was_open = self.lineup_notice.is_some();
        let dialog_pointer = p;
        let mut modal = composition_was_open
            || lineup_notice_was_open
            || self.browser.is_modal()
            || exiting
            || self.journal_exit.is_some()
            || (self.tab == 7 && keys.confirm);
        let mut close = false;
        if (keys.cancel || (right_click && self.magic_target.is_some())) && !modal {
            if self.using_item != 0 || self.magic_target.is_some() {
                self.cancel_item();
                self.reset_inventory_pointer();
                self.magic_target = None;
                self.held = -1;
                self.second_click = false;
                p.press = false;
                p.release = false;
                keys = BrowserKeys::default();
            } else if matches!(self.tab, 1 | 7) {
                close = true;
                p = Pointer {
                    x: -1.,
                    y: -1.,
                    press: false,
                    release: false,
                    down: false,
                };
                keys = BrowserKeys::default();
            } else {
                if keys.cancel && self.tab == 5 && game.is_pal3a() {
                    game.play_save_browser_sound(super::SaveBrowserSound::Select as i32);
                }
                self.audio.finish(game);
                self.held = -1;
                return false;
            }
        }
        if !modal && keys.quit_shortcut && self.tab == 5 && game.is_pal3a() {
            self.journal_exit = Some(JournalExit::Waiting(self.now));
            self.confirmation_dialog.reset();
            self.held = -1;
            game.play_save_browser_sound(super::SaveBrowserSound::Dialog as i32);
            modal = true;
        }
        if composition_was_open || lineup_notice_was_open || self.journal_exit.is_some() {
            p = Pointer {
                x: -1.,
                y: -1.,
                press: false,
                release: false,
                down: false,
            };
        }
        let screen = Canvas::screen(c.ui, c.atlas);
        let mut backdrop = BrowserLayer::layout(&mut self.backdrop, || {
            [(0, "Menu backdrop", [0.; 4], false)]
        });
        backdrop.node_mut(0).rect = UiRect::new(
            0.,
            0.,
            c.ui.display_size_x() as f32,
            c.ui.display_size_y() as f32,
        );
        backdrop.record(0, &screen, |c, [x, y, w, h]| {
            c.fill([x, y, x + w, y + h], [0., 0., 0., 0.8]);
        });
        backdrop.prepare(&screen, &mut self.backdrop).present(
            &screen,
            inspection,
            (11, "Menu backdrop", false),
        );
        let pal3a = game.is_pal3a();
        if self.tab == 1 {
            self.paint_inventory_frame(c, game, pal3a, inspection);
        } else if self.tab != 7 {
            if pal3a {
                if self.tab <= 3 {
                    c.blit(&format!("{COMMON}Frame.tga"), 597., 0., 203., 549.);
                }
            } else {
                if self.tab < 5 {
                    let left = if self.tab == 4 { 631. } else { 592. };
                    c.blit(
                        &format!(
                            "{ROOT}{}/Frame.tga",
                            ["State", "Prop", "Equip", "Magic", "Lineup"][self.tab as usize]
                        ),
                        left,
                        18.,
                        784. - left,
                        526.,
                    );
                }
                c.blit(&format!("{COMMON}Frame_Line.tga"), 784., 44., 17., 526.);
            }
            if !pal3a || self.tab <= 5 {
                paint_time_money(c, game, pal3a);
            }
        }
        if game.available() && self.tab != 7 {
            let count = game.member_count();
            if self.party_page >= count {
                self.party_page = 0;
            }
            if !(0..count).any(|i| game.member_role(i) == self.role) {
                self.role = game.member_role(0);
                if self.tab == 3 {
                    self.magic_index = 0;
                    self.magic_first = 0;
                    self.list_cursor = -1;
                    self.description_first = 0;
                    self.magic_target = None;
                    self.feedback.clear();
                }
                if self.held == 300 {
                    self.held = -1;
                }
            }
            if !modal && self.panel_keys(game, keys) {
                self.reset_inventory_pointer();
                p.press = false;
                p.release = false;
                self.second_click = false;
            }
            let status = self.tab == 0;
            let first_member = if status { 0 } else { self.party_page };
            if self.tab == 1 {
                self.paint_inventory_party(c, game, p, count, inspection);
            }
            for i in 0..if matches!(self.tab, 0 | 2 | 3) { 4 } else { 0 } {
                let role = game.member_role(first_member + i);
                if role >= 0 {
                    if status {
                        paint_character(c, game, role, i);
                    }
                    let highlighted =
                        self.magic_target
                            .as_ref()
                            .map_or(self.role == role, |target| {
                                if target.role == -1 {
                                    game.field_magic_targets(self.role, target.spell) & (1 << role)
                                        != 0
                                } else {
                                    target.role == role
                                }
                            });
                    let pal3a_status = pal3a && status;
                    let y = if pal3a_status {
                        62. + f64::from(i) * 117.
                    } else {
                        62. + f64::from(i) * 122.
                    };
                    paint_resources(c, game, role, y, highlighted, status);
                    if status {
                        continue;
                    }
                    let over = p.over(606., y, 184., 100.);
                    if self.button(30 + i, over, p) {
                        if let Some(target) = &mut self.magic_target {
                            if target.role >= 0
                                && game.field_magic_targets(self.role, target.spell) & (1 << role)
                                    != 0
                            {
                                target.role = role;
                            }
                        } else {
                            game.play_save_browser_sound(super::SaveBrowserSound::Select as i32);
                            self.role = role;
                            self.reset_panel();
                            self.feedback.clear();
                        }
                    }
                } else if status {
                    let (width, height) = if pal3a { (149., 42.) } else { (147., 176.) };
                    c.blit(
                        &format!("{ROOT}State/NoBodyFrame.tga"),
                        f64::from(i) * 148.,
                        0.,
                        width,
                        height,
                    );
                }
            }
            if self.tab == 0 && game.is_pal3a() {
                c.blit(&format!("{ROOT}State/bian.tga"), 553., 0., 64., 16.);
                paint_page_preview(c, game, 0);
            }
            if count > 4 && matches!(self.tab, 2 | 3) {
                c.menu_text(608., 524., "切换队员", true);
                if self.button(40, p.over(600., 518., 164., 24.), p) {
                    self.party_page = if self.party_page == 0 { 4 } else { 0 };
                }
            }
            match self.tab {
                1 => self.paint_inventory(c, game, p, inspection),
                2 => self.paint_equipment(c, game, p),
                3 => self.paint_magic(c, game, p),
                4 => self.paint_formation(c, game, p, !modal),
                5 if game.is_pal3a() => self.paint_rwts(c, game, p),
                5 => self.paint_sword(c, game, p),
                6 => self.paint_handbook(c, game, p),
                _ => {}
            }
            if count == 0 && self.tab == 0 {
                c.menu_text(190., 240., "队伍中没有角色", true);
            }
        } else if !game.available() {
            if matches!(self.tab, 1 | 7) {
                let mut cache = None;
                let mut layer = BrowserLayer::layout(&mut cache, || {
                    [(0, "Menu data unavailable", [180., 240., 440., 24.], false)]
                });
                layer.record(0, c, |c, [x, y, ..]| {
                    c.menu_text(x, y, "此游戏的角色与物品数据尚未接入", true);
                });
                layer
                    .prepare(c, &mut cache)
                    .present(c, inspection, (15, "Menu notice", false));
            } else {
                c.menu_text(180., 240., "此游戏的角色与物品数据尚未接入", true);
            }
        }

        if self.tab == 7 {
            if game.take_load_failed() {
                self.browser.slots = Some(game.save_slots());
                self.browser.feedback = "读取失败，存档可能已经改变".into();
            }
            self.browser.keys = if exiting {
                BrowserKeys::default()
            } else {
                keys
            };
            if let Some(capture) = inspection {
                if !pal3a {
                    capture.ensure_layer(
                        UiLayerId(SYSTEM_CHROME.0),
                        SYSTEM_CHROME.1,
                        SYSTEM_CHROME.2,
                    );
                }
                capture.ensure_layer(UiLayerId(MENU_TOOLBAR.0), MENU_TOOLBAR.1, MENU_TOOLBAR.2);
            }
            let slot = self
                .browser
                .paint_frame(c, false, p, exiting || close, inspection);
            if !pal3a {
                let mut chrome = BrowserLayer::layout(&mut self.system_chrome, || {
                    [
                        (0, "System frame edge", [784., 44., 17., 526.], false),
                        (1, "System time and money", [596., 0., 203., 64.], false),
                    ]
                });
                chrome.record(0, c, |c, [x, y, w, h]| {
                    c.blit(&format!("{COMMON}Frame_Line.tga"), x, y, w, h);
                });
                chrome.record(1, c, |c, _| paint_time_money(c, game, false));
                chrome
                    .prepare(c, &mut self.system_chrome)
                    .present(c, inspection, SYSTEM_CHROME);
            }
            for cue in self.browser.take_sounds() {
                game.play_save_browser_sound(cue as i32);
            }
            close |= slot == -1;
            modal |= self.browser.is_modal();
            if self
                .system_exit
                .paint(c, p, !modal && !inspector_blocks, inspection)
            {
                game.play_save_browser_sound(super::SaveBrowserSound::Select as i32);
                self.exit_confirmation = true;
                self.confirmation_dialog.reset();
                self.held = -1;
                modal = true;
            }
            self.audio
                .paint(c, game, p, modal || inspector_blocks, inspection);
            let deleted_slot = std::mem::take(&mut self.browser.delete_requested);
            if deleted_slot > 0 {
                let deleted = game.delete_save_slot(deleted_slot);
                self.browser.slots = Some(game.save_slots());
                self.browser.feedback = if deleted {
                    "删除成功"
                } else {
                    "删除失败，存档可能已经改变"
                }
                .into();
            } else if slot > 0 {
                match self.browser.confirmation_action {
                    SlotAction::Save => {
                        let saved = game.save_slot(slot);
                        game.play_save_browser_sound(super::SaveBrowserSound::SaveAttempt as i32);
                        self.browser.slots = Some(game.save_slots());
                        self.browser.feedback = if saved {
                            "保存成功"
                        } else {
                            "保存失败"
                        }
                        .into();
                    }
                    SlotAction::Load => {
                        if !game.request_load(slot) {
                            self.browser.feedback = "读取失败，存档可能已经改变".into();
                        }
                    }
                    SlotAction::Delete => unreachable!("delete uses delete_requested"),
                }
            }
        }

        if let Some(command) =
            self.paint_toolbar(c, game, p, modal || inspector_blocks || close, inspection)
        {
            game.play_save_browser_sound(super::SaveBrowserSound::Select as i32);
            if command == 20 {
                close = true;
            } else {
                self.tab = command as i32;
                self.enter_panel(game);
                self.feedback.clear();
                if command == 7 {
                    self.browser.begin_adventure(game.save_slots(), pal3a, true);
                }
            }
        }
        if self.tab != 7 || close {
            self.audio.finish(game);
        }
        const EXIT_PROMPT: &str = "\n        退出游戏并返回主菜单？\n未保存的进度将丢失。";
        if self.exit_confirmation {
            let (dialog, answer) = self.confirmation_dialog.prepare_standard(
                c,
                self.browser.font.as_deref(),
                EXIT_PROMPT,
                p,
                ConfirmationInput::gated(exiting, shortcut(keys.confirm, keys.cancel))
                    .block_pointer(inspector_blocks),
            );
            let layer = inspection.as_mut().map(|capture| {
                let index =
                    capture.layer(UiLayerId(8), "Return to title confirmation", true, |_| {});
                capture.layer_mut(index)
            });
            dialog.present(c, layer);
            if answer == Some(true) {
                self.audio.finish(game);
                self.exit_confirmation = false;
                self.confirmation_dialog.reset();
                if !game.request_return_to_menu() {
                    self.browser.feedback = "无法返回主菜单".into();
                }
            }
            if answer == Some(false) || (exiting && keys.cancel) {
                self.exit_confirmation = false;
                self.confirmation_dialog.reset();
            }
        }
        if let Some(journal_exit) = &mut self.journal_exit {
            let answer = self.confirmation_dialog.standard(
                c,
                self.browser.font.as_deref(),
                EXIT_PROMPT,
                dialog_pointer,
                ConfirmationInput::gated(
                    matches!(journal_exit, JournalExit::Ready),
                    shortcut(keys.confirm || keys.space, keys.cancel),
                ),
            );
            match journal_exit {
                JournalExit::Waiting(started) if elapsed(self.now, *started) > 600 => {
                    *journal_exit = JournalExit::Ready;
                }
                JournalExit::Waiting(_) => {}
                JournalExit::Ready => {
                    if let Some(yes) = answer {
                        self.journal_exit = None;
                        game.play_save_browser_sound(super::SaveBrowserSound::Select as i32);
                        if yes && !game.request_return_to_menu() {
                            log::warn!("Cannot return to the PAL3A title from the task journal");
                        }
                    }
                    if answer.is_some() || dialog_pointer.release {
                        self.held = -1;
                    }
                }
            }
        }
        if self.composition_dialog.is_some() {
            self.paint_composition_dialog(
                c,
                game,
                dialog_pointer,
                keys,
                right_click,
                composition_was_open,
            );
        }
        if self.lineup_notice.is_some() {
            let dismiss = lineup_notice_was_open
                && (dialog_pointer.press
                    || keys.confirm
                    || keys.cancel
                    || keys.space
                    || keys.up
                    || keys.down
                    || keys.left
                    || keys.right
                    || keys.tab
                    || (game.is_pal3a() && (right_click || keys.page_up || keys.page_down)));
            self.paint_lineup_notice(c, game.is_pal3a(), dismiss);
        }
        if close {
            self.audio.finish(game);
        }
        if self.tab == 1 && game.available() {
            for i in 0..4 {
                let role = game.member_role(self.party_page + i);
                if role >= 0 {
                    if self.native_targeting && self.target_mask / (1 << role) % 2 != 0 {
                        c.blit(
                            &format!("{COMMON}NeedArrow.tga"),
                            716.,
                            157. + f64::from(i) * 122. + f64::from(self.arrow_y),
                            25.,
                            27.,
                        );
                    }
                    game.paint_item_effects(
                        c.ui.clone(),
                        c.atlas.unwrap().clone(),
                        role,
                        (c.x + 711. * c.scale) as f32,
                        (c.y + (72. + f64::from(i) * 122.) * c.scale) as f32,
                        c.scale as f32,
                    );
                }
            }
        }
        if !dialog_pointer.down {
            self.held = -1;
        }
        self.second_click = false;
        !close
    }

    fn select_item(&mut self, id: i32) {
        if self.item != id {
            self.description_first = 0;
            self.cancel_item();
            if self.held == 300 {
                self.held = -1;
            }
        }
        self.item = id;
    }
}

impl Menu {
    fn paint_toolbar(
        &mut self,
        c: &Canvas,
        game: &ComRc<IPal3MenuState>,
        p: Pointer,
        blocked: bool,
        inspection: &mut Option<UiInspectionCollector>,
    ) -> Option<u32> {
        const BAR: [&str; 3] = ["StpBarL", "StpBarM", "StpBarR"];
        const NAME: [&str; 8] = [
            "Status",
            "Inventory",
            "Equipment",
            "Magic",
            "Formation",
            "Sword / RWTS",
            "Handbook",
            "System",
        ];
        let slide = self.toolbar_slide_y();
        let pal3a = game.is_pal3a();
        let art = if pal3a {
            [
                "State",
                "Prop",
                "Equip",
                "Magic",
                "Battle_Array",
                "RWTS",
                "",
                "System",
            ]
        } else {
            [
                "State",
                "Prop",
                "Equip",
                "Magic",
                "Battle_Array",
                "Sword",
                "JusticeBook",
                "System",
            ]
        };
        let mut toolbar = BrowserLayer::layout(&mut self.toolbar, || {
            std::array::from_fn::<_, 12, _>(|index| match index {
                0..=2 => (8 + index as u32, "Toolbar frame", [0.; 4], false),
                3..=10 => ((index - 3) as u32, NAME[index - 3], [0.; 4], true),
                _ => (20, "Close menu", [763., 547., 37., 48.], true),
            })
        });
        for (index, (name, (x, width))) in BAR
            .into_iter()
            .zip([(0., 256.), (256., 512.), (768., 32.)])
            .enumerate()
        {
            let id = 8 + index as u32;
            toolbar.node_mut(id).rect = UiRect::new(x, (543. + slide) as f32, width, 57.);
            toolbar.record(id, c, |c, [x, y, w, h]| {
                c.blit(&format!("{TOOLBAR}{name}.tga"), x, y, w, h)
            });
        }
        for (index, name) in art.into_iter().enumerate() {
            let visible = !name.is_empty();
            let enabled = visible && game.menu_page_available(index as i32);
            let id = index as u32;
            let x = if pal3a && visible {
                let fallback = [39., 137., 235., 333., 431., 529., 0., 626.][index];
                c.pos(&format!("{TOOLBAR}{name}1.tga"), (fallback, 547.)).0
            } else {
                38. + index as f64 * 88.
            };
            let node = toolbar.node_mut(id);
            node.set_visible(visible);
            node.set_enabled(enabled && !blocked);
            // Retail keeps the tab hit area fixed while the opening artwork slides.
            node.rect = UiRect::new((x + 35.) as f32, 551., 39., 40.);
            let over = !blocked && toolbar.over(id, p);
            toolbar.record(id, c, |c, [x, y, ..]| {
                if !visible {
                    return;
                }
                let path = if self.tab == index as i32 {
                    format!("{TOOLBAR}Un{name}.tga")
                } else if !pal3a && !enabled && matches!(index, 5 | 6) {
                    format!("{TOOLBAR}No{name}.tga")
                } else {
                    format!(
                        "{TOOLBAR}{name}{}.tga",
                        if enabled { variant(over, p.down) } else { "0" }
                    )
                };
                c.blit(&path, x - 35., y - 5. + slide, 110., 50.);
            });
        }
        toolbar.node_mut(20).set_enabled(!blocked);
        let over = !blocked && toolbar.over(20, p);
        toolbar.record(20, c, |c, [x, y, w, h]| {
            c.blit(
                &format!("{TOOLBAR}Exit{}.tga", variant(over, p.down)),
                x,
                y,
                w,
                h,
            );
        });
        let clicked = inventory_release(toolbar.update_pointer(c, p, !blocked), p);
        toolbar.select_visual(Some(self.tab as u32));
        toolbar
            .prepare(c, &mut self.toolbar)
            .present(c, inspection, MENU_TOOLBAR);
        clicked
    }

    fn paint_inventory_frame(
        &mut self,
        c: &Canvas,
        game: &ComRc<IPal3MenuState>,
        pal3a: bool,
        inspection: &mut Option<UiInspectionCollector>,
    ) {
        let mut layer = BrowserLayer::layout(&mut self.inventory_frame, || {
            [
                (0, "Inventory party frame", [0.; 4], false),
                (1, "Inventory frame edge", [784., 44., 17., 526.], false),
                (2, "Inventory time and money", [0.; 4], false),
            ]
        });
        layer.node_mut(0).rect = if pal3a {
            UiRect::new(597., 0., 203., 549.)
        } else {
            UiRect::new(592., 18., 192., 526.)
        };
        layer.node_mut(1).set_visible(!pal3a);
        layer.node_mut(2).rect = if pal3a {
            UiRect::new(597., 0., 203., 41.)
        } else {
            UiRect::new(596., 0., 203., 64.)
        };
        layer.record(0, c, |c, [x, y, w, h]| {
            if pal3a {
                c.blit(&format!("{COMMON}Frame.tga"), x, y, w, h);
            } else {
                c.blit(&format!("{ROOT}Prop/Frame.tga"), x, y, w, h);
            }
        });
        layer.record(1, c, |c, [x, y, w, h]| {
            c.blit(&format!("{COMMON}Frame_Line.tga"), x, y, w, h);
        });
        layer.record(2, c, |c, _| paint_time_money(c, game, pal3a));
        layer.prepare(c, &mut self.inventory_frame).present(
            c,
            inspection,
            (12, "Inventory frame", false),
        );
    }

    fn paint_inventory_party(
        &mut self,
        c: &Canvas,
        game: &ComRc<IPal3MenuState>,
        p: Pointer,
        count: i32,
        inspection: &mut Option<UiInspectionCollector>,
    ) {
        const PAGE: u32 = 4;
        let mut party = BrowserLayer::layout(&mut self.inventory_party, || {
            std::array::from_fn::<_, 5, _>(|i| {
                if i == PAGE as usize {
                    (PAGE, "Switch party page", [600., 518., 164., 24.], true)
                } else {
                    (
                        i as u32,
                        "Party member",
                        [606., 62. + i as f64 * 122., 184., 100.],
                        true,
                    )
                }
            })
        });
        let roles =
            std::array::from_fn::<_, 4, _>(|i| game.member_role(self.party_page + i as i32));
        for (i, role) in roles.into_iter().enumerate() {
            let id = i as u32;
            let node = party.node_mut(id);
            node.set_visible(role >= 0);
            node.set_binding_key((role >= 0).then_some(role as u64));
            node.report_pointer_press = true;
            party.record(id, c, |c, [_, y, ..]| {
                if role >= 0 {
                    paint_resources(c, game, role, y, role == self.role, false);
                }
            });
        }
        party.node_mut(PAGE).set_visible(count > 4);
        party.record(PAGE, c, |c, [x, y, ..]| {
            c.menu_text(x + 8., y + 6., "切换队员", true)
        });
        let events = party.advance(c, p, true);
        let use_pressed = events.iter().find_map(|event| match event {
            UiEvent::Pressed { id, .. } if self.native_targeting && self.second_click => {
                roles.get(*id as usize).copied()
            }
            _ => None,
        });
        let clicked = inventory_release(events, p);
        party.select_visual(
            roles
                .iter()
                .position(|&role| role >= 0 && role == self.role)
                .map(|i| i as u32),
        );
        party.prepare(c, &mut self.inventory_party).present(
            c,
            inspection,
            (5, "Inventory party", false),
        );
        if let Some(role) = use_pressed {
            self.reset_inventory_pointer();
            self.held = -1;
            self.use_on(game, role);
        } else if clicked == Some(PAGE) {
            self.party_page = if self.party_page == 0 { 4 } else { 0 };
        } else if let Some(role) = clicked.and_then(|id| roles.get(id as usize).copied()) {
            if self.using_item == 0 {
                game.play_save_browser_sound(super::SaveBrowserSound::Select as i32);
                self.role = role;
                self.reset_panel();
                self.feedback.clear();
            } else if self.native_targeting {
                self.role = role;
                self.target_mask = game.item_target_mask(self.using_item, role, false);
            } else {
                self.use_on(game, role);
            }
        }
    }

    fn paint_inventory(
        &mut self,
        c: &Canvas,
        game: &ComRc<IPal3MenuState>,
        p: Pointer,
        inspection: &mut Option<UiInspectionCollector>,
    ) {
        let pal3a = game.is_pal3a();
        let list_bounds = if pal3a {
            [254., 121., 339., 418.]
        } else {
            [251., 125., 336., 393.]
        };
        let mut chrome = BrowserLayer::layout(&mut self.inventory_chrome, || {
            [
                (0, "Inventory header", [0., 0., 593., 122.], false),
                (1, "Inventory list frame", list_bounds, false),
            ]
        });
        let [x, y, w, h] = list_bounds.map(|value| value as f32);
        chrome.node_mut(1).rect = radiance::ui::UiRect::new(x, y, w, h);
        chrome.record(0, c, |c, _| paint_item_header(c, game, self.role, 1, None));
        chrome.record(1, c, |c, [x, y, w, h]| {
            let path = if pal3a {
                "ui/GameMainUI/Communal/ListFrame.tga"
            } else {
                "ui/GameMainUI/Equip/ListFrame.tga"
            };
            c.blit(path, x, y, w, h);
        });
        chrome.prepare(c, &mut self.inventory_chrome).present(
            c,
            inspection,
            (9, "Inventory chrome", false),
        );
        let mut categories = BrowserLayer::layout(&mut self.inventory_categories, || {
            std::array::from_fn::<_, 6, _>(|i| {
                let x = if i == 5 { 529. } else { 266. + i as f64 * 53. };
                (i as u32, INVENTORY_CATEGORIES[i], [x, 123., 42., 50.], true)
            })
        });
        let category = inventory_release(categories.advance(c, p, true), p);
        let selected =
            Some(self.category as u32).filter(|&old| category.is_none_or(|clicked| clicked >= old));
        categories.select_visual(selected);
        for (i, name) in INVENTORY_CATEGORIES.into_iter().enumerate() {
            let id = i as u32;
            let over = categories.over(id, p);
            categories.record(id, c, |c, [x, y, w, h]| {
                let suffix = if selected == Some(id) {
                    "2"
                } else if over {
                    "1"
                } else {
                    "0"
                };
                c.blit(&format!("{ROOT}Prop/{name}{suffix}.tga"), x, y, w, h);
            });
        }
        categories
            .prepare(c, &mut self.inventory_categories)
            .present(c, inspection, (2, "Inventory categories", false));
        if let Some(category) = category {
            game.play_save_browser_sound(super::SaveBrowserSound::Select as i32);
            self.category = category as usize;
            self.reset_panel();
            self.feedback.clear();
        }
        let selected_y = self.paint_list(c, game, p, inspection);
        let mut details = BrowserLayer::layout(&mut self.inventory_details, || {
            [(0, "Inventory item details", [10., 125., 232., 414.], false)]
        });
        let word = format!("{}_word.tga", INVENTORY_CATEGORIES[self.category]);
        details.record(0, c, |c, _| self.paint_item(c, game, &word, p));
        details.prepare(c, &mut self.inventory_details).present(
            c,
            inspection,
            (10, "Inventory details", false),
        );
        let selected_item = self.item;
        self.paint_action(c, game, p, inspection);
        if let Some(y) = selected_y.filter(|_| self.composition_dialog.is_none()) {
            let mut selection = BrowserLayer::layout(&mut self.inventory_selection, || {
                [(0, "Selected inventory item", [272., 0., 253., 21.], false)]
            });
            let node = selection.node_mut(0);
            node.rect.y = y as f32;
            node.set_binding_key(Some(selected_item as u32 as u64));
            selection.record(0, c, |c, [x, y, w, h]| {
                c.blit_additive_overlay(LIST_SELECTION_SPRITE, [x, y, x + w, y + h]);
            });
            selection.prepare(c, &mut self.inventory_selection).present(
                c,
                inspection,
                (16, "Inventory selection", false),
            );
        }
    }

    fn paint_equipment(&mut self, c: &Canvas, game: &ComRc<IPal3MenuState>, p: Pointer) {
        let right_click = c.ui.mouse_clicked(1);
        let candidate = if self.from_bag { self.item } else { 0 };
        let stat_deltas = if (self.from_bag && self.item != 0 || !self.from_bag)
            && game.can_equip_item(self.role, self.equipment_slot, candidate)
        {
            Some(game.inner::<Pal3MenuState>().equip_stat_deltas(
                self.role,
                self.equipment_slot,
                candidate,
            ))
        } else {
            None
        };
        paint_item_header(c, game, self.role, 2, stat_deltas);
        if game.is_pal3a() {
            c.blit(&format!("{COMMON}ListFrame.tga"), 254., 121., 339., 418.);
        } else {
            c.blit(
                &format!("{ROOT}Equip/ListFrame.tga"),
                251.,
                125.,
                336.,
                393.,
            );
        }
        for (i, name) in ["Weapon", "Cloth", "Hat", "Shoes", "Adorn"]
            .iter()
            .enumerate()
        {
            let x = 266. + i as f64 * 66.;
            let over = p.over(x, 123., 42., 50.);
            c.blit(
                &format!(
                    "{ROOT}Equip/{name}{}.tga",
                    if self.equipment_category == i {
                        "2"
                    } else if over {
                        "1"
                    } else {
                        "0"
                    }
                ),
                x,
                123.,
                42.,
                50.,
            );
            if self.button(70 + i as i32, over, p) {
                game.play_save_browser_sound(super::SaveBrowserSound::Select as i32);
                self.equipment_category = i;
                self.equipment_slot = [5, 0, 1, 2, 3][i];
                self.reset_panel();
                self.feedback.clear();
            }
        }
        let over = p.over(368., 4., 32., 108.);
        c.blit(
            &format!("{ROOT}Equip/Weapon_Ctrl{}.tga", variant(over, p.down)),
            368.,
            4.,
            32.,
            108.,
        );
        c.blit(&format!("{ROOT}Equip/WeaponIcon.tga"), 336., 40., 20., 32.);
        let weapon_id = game.equipment_item(self.role, 5);
        let weapon_name = if weapon_id == 0 {
            "无"
        } else {
            game.item_name(weapon_id)
        };
        c.clip([370., 6., 398., 110.], |c| {
            for (idx, ch) in weapon_name.chars().take(5).enumerate() {
                let mut buf = [0u8; 4];
                c.small_text(377., 10. + idx as f64 * 18., ch.encode_utf8(&mut buf));
            }
        });
        self.worn_slot_click(game, p, over, right_click, 5);
        for (row, (slot, icon)) in [
            (1, "Hat"),
            (0, "Cloth"),
            (2, "Shoes"),
            (3, "Adorn"),
            (4, "Adorn"),
        ]
        .iter()
        .enumerate()
        {
            let y = 2. + row as f64 * 20.;
            let over = p.over(426., y + 6., 148., 20.);
            c.blit(
                &format!(
                    "{ROOT}Equip/Equip_Ctrl{}.tga",
                    if *slot == self.equipment_slot {
                        "2"
                    } else if over {
                        "1"
                    } else {
                        "0"
                    }
                ),
                426.,
                y,
                148.,
                32.,
            );
            c.blit(
                &format!("{ROOT}Equip/{icon}Icon.tga"),
                438.,
                y + 6.,
                18.,
                20.,
            );
            let id = game.equipment_item(self.role, *slot);
            c.clip([464., y + 6., 574., y + 26.], |c| {
                c.small_text(
                    464.,
                    y + 7.,
                    if id == 0 { "无" } else { &game.item_name(id) },
                );
            });
            self.worn_slot_click(game, p, over, right_click, *slot);
        }
        if !self.from_bag {
            self.select_item(game.equipment_item(self.role, self.equipment_slot));
        }
        let selected_y = self.paint_list(c, game, p, &mut None);
        self.paint_item(
            c,
            game,
            &format!(
                "{}_word.tga",
                ["wq", "fj", "tb", "jb", "Adorn"][self.equipment_category]
            ),
            p,
        );
        self.paint_action(c, game, p, &mut None);
        self.paint_list_selection(c, selected_y);
    }

    fn worn_slot_click(
        &mut self,
        game: &ComRc<IPal3MenuState>,
        p: Pointer,
        over: bool,
        right_click: bool,
        slot: i32,
    ) {
        let remove = over && right_click && game.can_equip_item(self.role, slot, 0);
        let select = self.button(200 + slot, over, p);
        if remove || select {
            self.equipment_slot = slot;
            self.equipment_category = [1, 2, 3, 4, 4, 0][slot as usize];
            self.reset_panel();
            self.feedback.clear();
            if remove {
                self.activate_action(game);
            } else {
                game.play_save_browser_sound(super::SaveBrowserSound::Select as i32);
            }
        }
    }

    fn inventory_indices(&self, game: &ComRc<IPal3MenuState>) -> Vec<i32> {
        let category = if self.tab == 2 {
            [11, 7, 8, 9, 10][self.equipment_category]
        } else {
            [1, 3, 2, 5, 4, 6][self.category]
        };
        let mut indices: Vec<i32> = (0..game.inventory_count())
            .filter(|index| {
                let kind = game.item_category(game.inventory_item(*index));
                kind == category || (self.tab == 1 && self.category == 3 && kind == 12)
            })
            .collect();
        match self.item_sort {
            1 => indices.sort_by(|a, b| {
                let ia = game.inventory_item(*a);
                let ib = game.inventory_item(*b);
                game.item_price(ib)
                    .cmp(&game.item_price(ia))
                    .then(ia.cmp(&ib))
            }),
            2 => {
                let host = game.inner::<Pal3MenuState>();
                indices.sort_by(|a, b| {
                    let ia = game.inventory_item(*a);
                    let ib = game.inventory_item(*b);
                    host.item_func_sort_key(ib)
                        .cmp(&host.item_func_sort_key(ia))
                });
            }
            _ => {}
        }
        indices
    }

    fn paint_list(
        &mut self,
        c: &Canvas,
        game: &ComRc<IPal3MenuState>,
        p: Pointer,
        inspection: &mut Option<UiInspectionCollector>,
    ) -> Option<f64> {
        let indices = self.inventory_indices(game);
        let count = indices.len() as i32;
        let maximum = (count - 12).max(0);
        self.page = clamp(self.page, maximum);
        let interactive = !self.native_targeting;
        self.paint_list_scroll(c, p, maximum, interactive, inspection);
        let present = indices.iter().any(|i| game.inventory_item(*i) == self.item);
        if (self.tab == 1 || self.from_bag) && !present {
            self.list_cursor = -1;
            self.select_item(if count == 0 {
                0
            } else {
                game.inventory_item(indices[self.page as usize])
            });
            if count == 0 {
                self.from_bag = false;
            }
        }
        let panel = if self.tab == 2 { "Equip" } else { "Prop" };
        let grid = format!("{ROOT}{panel}/List_Grid.tga");
        let paint_grid = |c: &Canvas, [x, y, width, _]: [f64; 4]| {
            for row in 0..INVENTORY_VISIBLE_ROWS {
                c.blit(&grid, x, y + row as f64 * 23., width, 24.);
            }
        };
        const GRID: [f64; 4] = [269., 201., 256., 277.];
        if self.tab == 1 {
            let mut layer = BrowserLayer::layout(&mut self.inventory_grid, || {
                [(0, "Inventory grid", GRID, false)]
            });
            layer.record(0, c, paint_grid);
            layer.prepare(c, &mut self.inventory_grid).present(
                c,
                inspection,
                (13, "Inventory grid", false),
            );
        } else {
            paint_grid(c, GRID);
        }
        let mut selected_y = None;
        if self.tab == 1 {
            let (rows, action) = self.prepare_inventory_rows(c, game, p, &indices);
            rows.present(c, inspection, (1, "Inventory items", false));
            drop(rows);
            if let Some(action) = action {
                match action {
                    InventoryRowAction::Select { index, item } => {
                        self.select_item(item);
                        self.list_cursor = index;
                        self.feedback.clear();
                    }
                    InventoryRowAction::Arm { index, item } => {
                        self.reset_inventory_pointer();
                        self.select_item(item);
                        self.list_cursor = index;
                        self.held = -1;
                        self.arm_item(game);
                    }
                }
            }
            if self.list_cursor >= 0 {
                selected_y = indices[self.page as usize..]
                    .iter()
                    .take(INVENTORY_VISIBLE_ROWS)
                    .position(|&index| game.inventory_item(index) == self.item)
                    .map(|row| 201. + row as f64 * 23.);
            }
        }
        let mut equip_on_second_click = false;
        for row in 0..if self.tab == 2 { 12 } else { 0 } {
            if self.page + row >= count {
                break;
            }
            let index = indices[(self.page + row) as usize];
            let id = game.inventory_item(index);
            let y = 201. + f64::from(row) * 23.;
            let over = p.over(269., y, 256., 23.);
            let allowed = game.can_equip_item(self.role, self.equipment_slot, id)
                || game.equipment_item(self.role, self.equipment_slot) == id;
            paint_inventory_row(c, game, index, id, y, allowed);
            if interactive && over && p.press && self.second_click {
                self.select_item(id);
                self.list_cursor = self.page + row;
                self.held = -1;
                self.from_bag = true;
                self.feedback.clear();
                equip_on_second_click = true;
            } else if interactive && self.button(100 + row, over, p) {
                self.select_item(id);
                self.list_cursor = self.page + row;
                self.from_bag = true;
                self.feedback.clear();
            }
            if self.list_cursor >= 0 && id == self.item && self.from_bag {
                selected_y = Some(y);
            }
        }
        if equip_on_second_click {
            self.activate_action(game);
        }
        self.paint_list_sort(c, game, p, interactive, inspection);
        selected_y
    }

    fn paint_list_scroll(
        &mut self,
        c: &Canvas,
        p: Pointer,
        maximum: i32,
        interactive: bool,
        inspection: &mut Option<UiInspectionCollector>,
    ) {
        let wheel = if interactive && p.over(251., 177., 336., 341.) {
            c.ui.mouse_wheel()
        } else {
            0.
        };
        let wheel_up = wheel > 0.;
        let wheel_down = wheel < 0.;
        let mut scroll = (self.tab == 1).then(|| {
            BrowserLayer::layout(&mut self.inventory_scroll, || {
                [
                    (0, "Scroll up", LIST_UP, true),
                    (1, "Scroll down", LIST_DOWN, true),
                    (2, "Scroll track", LIST_TRACK, true),
                ]
            })
        });
        let up = p.over(LIST_UP[0], LIST_UP[1], LIST_UP[2], LIST_UP[3]);
        let bottom = p.over(LIST_DOWN[0], LIST_DOWN[1], LIST_DOWN[2], LIST_DOWN[3]);
        let (step_up, step_down, track_held) = if let Some(scroll) = &mut scroll {
            let released = inventory_release(scroll.advance(c, p, interactive), p);
            (released == Some(0), released == Some(1), scroll.pressed(2))
        } else {
            let step_up = interactive && !wheel_up && self.button(50, up, p);
            let step_down = interactive && !wheel_down && self.button(51, bottom, p);
            if interactive
                && p.press
                && p.over(LIST_TRACK[0], LIST_TRACK[1], LIST_TRACK[2], LIST_TRACK[3])
            {
                self.held = 52;
            }
            (step_up, step_down, self.held == 52)
        };
        if wheel_up || step_up {
            self.page = clamp(self.page - 1, maximum);
        }
        if wheel_down || step_down {
            self.page = clamp(self.page + 1, maximum);
        }
        if interactive && p.down && track_held {
            let mut first = 0;
            while first < maximum
                && p.y > 256. + 178. * (f64::from(first) + 0.5) / f64::from(maximum)
            {
                first += 1;
            }
            self.page = first;
        }
        let up_art = if up && p.down {
            6
        } else if up {
            5
        } else {
            4
        };
        let down_art = if bottom && p.down {
            9
        } else if bottom {
            8
        } else {
            7
        };
        let thumb_y = 242.
            + if maximum == 0 {
                0.
            } else {
                178. * f64::from(self.page) / f64::from(maximum)
            };
        let thumb = [534., thumb_y, 26., 28.];
        if let Some(mut scroll) = scroll {
            scroll.record(0, c, |c, bounds| {
                paint_list_scroll_sprite(c, up_art, bounds)
            });
            scroll.record(1, c, |c, bounds| {
                paint_list_scroll_sprite(c, down_art, bounds)
            });
            scroll.record(2, c, |c, _| paint_list_scroll_sprite(c, 0, thumb));
            scroll.prepare(c, &mut self.inventory_scroll).present(
                c,
                inspection,
                (3, "Inventory scrolling", false),
            );
        } else {
            paint_list_scroll_sprite(c, up_art, LIST_UP);
            paint_list_scroll_sprite(c, down_art, LIST_DOWN);
            paint_list_scroll_sprite(c, 0, thumb);
        }
    }

    fn paint_list_sort(
        &mut self,
        c: &Canvas,
        game: &ComRc<IPal3MenuState>,
        p: Pointer,
        interactive: bool,
        inspection: &mut Option<UiInspectionCollector>,
    ) {
        let bounds = |i| [271. + i as f64 * 102., 521., 94., 20.];
        if self.tab == 1 {
            let mut sort = BrowserLayer::layout(&mut self.inventory_sort, || {
                std::array::from_fn::<_, 3, _>(|i| (i as u32, ITEM_SORTS[i], bounds(i), true))
            });
            let clicked = inventory_release(sort.advance(c, p, true), p);
            sort.select_visual(Some(u32::from(self.item_sort)));
            for (i, name) in ITEM_SORTS.into_iter().enumerate() {
                let over = interactive && sort.over(i as u32, p);
                let selected = usize::from(self.item_sort) == i;
                sort.record(i as u32, c, |c, bounds| {
                    paint_list_sort_sprite(c, name, selected, over, bounds)
                });
            }
            sort.prepare(c, &mut self.inventory_sort).present(
                c,
                inspection,
                (4, "Inventory sorting", false),
            );
            if let Some(clicked) = clicked {
                self.select_item_sort(game, clicked as u8, interactive);
            }
            return;
        }
        for (i, name) in ITEM_SORTS.into_iter().enumerate() {
            let [x, y, w, h] = bounds(i);
            let over = p.over(x, y, w, h);
            paint_list_sort_sprite(
                c,
                name,
                usize::from(self.item_sort) == i,
                interactive && over,
                [x, y, w, h],
            );
            if self.button(55 + i as i32, over, p) {
                self.select_item_sort(game, i as u8, interactive);
            }
        }
    }

    fn select_item_sort(&mut self, game: &ComRc<IPal3MenuState>, sort: u8, interactive: bool) {
        if interactive {
            game.play_save_browser_sound(super::SaveBrowserSound::Select as i32);
            self.item_sort = sort;
            self.page = 0;
        } else {
            game.play_item_menu_sound(false);
        }
    }

    fn prepare_inventory_rows(
        &mut self,
        c: &Canvas,
        game: &ComRc<IPal3MenuState>,
        p: Pointer,
        indices: &[i32],
    ) -> (PreparedBrowserLayer, Option<InventoryRowAction>) {
        let mut layer = BrowserLayer::layout(&mut self.inventory_rows, || {
            std::array::from_fn::<_, INVENTORY_VISIBLE_ROWS, _>(|row| {
                (
                    row as u32,
                    "Inventory item",
                    [269., 201. + row as f64 * 23., 256., 23.],
                    true,
                )
            })
        });
        let first = self.page as usize;
        let entries = std::array::from_fn::<_, INVENTORY_VISIBLE_ROWS, _>(|row| {
            indices
                .get(first + row)
                .map(|&index| (index, game.inventory_item(index)))
        });
        for (row, entry) in entries.into_iter().enumerate() {
            let id = row as u32;
            let node = layer.node_mut(id);
            node.set_visible(entry.is_some());
            node.set_binding_key(entry.map(|(_, item)| u64::from(item as u32)));
            node.report_pointer_press = true;
            layer.record(id, c, |c, [_, y, ..]| {
                if let Some((index, item)) = entry {
                    paint_inventory_row(c, game, index, item, y, true);
                }
            });
        }
        let action = layer
            .advance(c, p, !self.native_targeting)
            .into_iter()
            .find_map(|event| {
                let (row, arm) = match event {
                    UiEvent::Pressed { id, .. } if self.second_click => (id as usize, true),
                    UiEvent::Clicked { id, .. } if p.release => (id as usize, false),
                    _ => return None,
                };
                let (_, item) = entries[row]?;
                let index = (first + row) as i32;
                Some(if arm {
                    InventoryRowAction::Arm { index, item }
                } else {
                    InventoryRowAction::Select { index, item }
                })
            });
        let rows = layer.prepare(c, &mut self.inventory_rows);
        (rows, action)
    }

    fn paint_list_selection(&self, c: &Canvas, selected_y: Option<f64>) {
        // The additive pass runs over the regular UI, including modal windows.
        if let Some(y) = selected_y
            && self.composition_dialog.is_none()
        {
            c.blit_additive_overlay(LIST_SELECTION_SPRITE, [272., y, 525., y + 21.]);
        }
    }

    fn paint_item(&mut self, c: &Canvas, game: &ComRc<IPal3MenuState>, word: &str, p: Pointer) {
        c.blit(&format!("{COMMON}Info.tga"), 10., 125., 232., 414.);
        c.blit(&format!("{COMMON}{word}"), 195., 142., 16., 32.);
        if self.item == 0 {
            return;
        }
        let preview = game.item_preview_texture(self.item, self.tab == 2);
        if preview != 0 {
            c.clip([10., 174., 242., 372.], |c| {
                c.image(preview, [0., 0., 800., 600.], [0., 0., 1., 1.])
            });
        }
        c.clip([22., 142., 187., 174.], |c| {
            c.menu_text(22., 142., &game.item_name(self.item), true)
        });
        let lines = description_lines(&game.item_description(self.item));
        let maximum = (lines.len() as i32 - 6).max(0);
        let wheel = if p.over(22., 372., 212., 124.) {
            c.ui.mouse_wheel()
        } else {
            0.
        };
        if wheel > 0. {
            self.description_first -= 1;
        }
        if wheel < 0. {
            self.description_first += 1;
        }
        self.description_first = clamp(self.description_first, maximum);
        c.clip([22., 372., 234., 496.], |c| {
            for row in 0..6 {
                let index = self.description_first + row;
                if index >= lines.len() as i32 {
                    break;
                }
                c.small_text(22., 372. + f64::from(row) * 20., &lines[index as usize]);
            }
        });
        c.small_text(22., 504., &format!("价格 {}", game.item_price(self.item)));
    }

    fn paint_action(
        &mut self,
        c: &Canvas,
        game: &ComRc<IPal3MenuState>,
        p: Pointer,
        inspection: &mut Option<UiInspectionCollector>,
    ) {
        if self.tab == 2 && !self.from_bag {
            if !self.feedback.is_empty() {
                c.menu_text(269., 524., &self.feedback, true);
            }
            return;
        }
        let over = p.over(269., 494., 256., 24.);
        let scope = game.item_use_scope(self.item);
        let (enabled, label) = if self.tab == 2 {
            let enabled =
                self.item != 0 && game.can_equip_item(self.role, self.equipment_slot, self.item);
            (
                enabled,
                if enabled {
                    "点击装备"
                } else {
                    "当前无法更换"
                },
            )
        } else if self.using_item != 0 {
            (
                true,
                if self.native_targeting {
                    "双击队员使用（右键取消）"
                } else {
                    "点击队员使用（点击此处取消）"
                },
            )
        } else {
            let enabled = has_item_target(game, self.item);
            (
                enabled,
                if enabled {
                    if scope == 2 {
                        "点击对全队使用"
                    } else {
                        "点击使用"
                    }
                } else if self.item == 0 {
                    "请先选择物品"
                } else {
                    "此物品当前无法使用"
                },
            )
        };
        let mut action = (self.tab == 1).then(|| {
            BrowserLayer::layout(&mut self.inventory_action, || {
                [
                    (0, "Use or cancel item", [269., 494., 256., 24.], true),
                    (1, "Inventory feedback", [269., 524., 256., 22.], false),
                ]
            })
        });
        let clicked = if let Some(action) = &mut action {
            let item = if self.using_item == 0 {
                self.item
            } else {
                self.using_item
            };
            let binding = (u64::from(item as u32) << 1) | u64::from(self.using_item != 0);
            action.node_mut(0).set_binding_key(Some(binding));
            let clicked = inventory_release(action.advance(c, p, enabled), p).is_some();
            action.record(0, c, |c, [x, y, w, h]| {
                if enabled && over {
                    c.fill([x, y, x + w, y + h], [0.5, 0.7, 0.3, 0.25]);
                }
                c.small_text(x, y + 6., label);
            });
            action.node_mut(1).set_visible(!self.feedback.is_empty());
            action.record(1, c, |c, [x, y, ..]| {
                c.menu_text(x, y, &self.feedback, true)
            });
            clicked
        } else {
            if enabled && over {
                c.fill([269., 494., 525., 518.], [0.5, 0.7, 0.3, 0.25]);
            }
            c.small_text(269., 500., label);
            enabled && self.button(300, over, p)
        };
        if let Some(action) = action {
            action.prepare(c, &mut self.inventory_action).present(
                c,
                inspection,
                (6, "Inventory action", false),
            );
        } else if !self.feedback.is_empty() {
            c.menu_text(269., 524., &self.feedback, true);
        }
        if clicked {
            self.activate_action(game);
        }
    }

    fn activate_action(&mut self, game: &ComRc<IPal3MenuState>) {
        let scope = game.item_use_scope(self.item);
        let candidate = if self.from_bag { self.item } else { 0 };
        if self.tab == 2 {
            if !game.can_equip_item(self.role, self.equipment_slot, candidate) {
                if self.from_bag && self.item != 0 {
                    if game.is_pal3a() {
                        game.play_save_browser_sound(super::SaveBrowserSound::Dialog as i32);
                    } else {
                        game.play_item_menu_sound(false);
                    }
                }
                return;
            }
            let equipped = game.equip_item(self.role, self.equipment_slot, candidate);
            if equipped {
                game.play_item_menu_sound(true);
                self.from_bag = false;
                self.list_cursor = -1;
            }
            if equipped {
                self.feedback.clear();
            } else {
                self.feedback = "更换失败".into();
            }
        } else if self.using_item != 0 {
            self.cancel_item();
            self.feedback.clear();
        } else if scope == 1 {
            self.using_item = self.item;
            self.feedback.clear();
        } else {
            self.feedback = if game.use_item(-1, self.item) {
                "使用成功"
            } else {
                "使用失败"
            }
            .into();
        }
    }

    fn paint_magic(&mut self, c: &Canvas, game: &ComRc<IPal3MenuState>, p: Pointer) {
        paint_item_header(c, game, self.role, 3, None);
        if game.is_pal3a() {
            c.blit(&format!("{COMMON}ListFrame.tga"), 254., 121., 339., 418.);
            c.blit(&format!("{ROOT}Magic/xs.tga"), 5., 119., 248., 250.);
        } else {
            for (name, x, y, w, h) in [
                ("ListFrame", 213., 125., 373., 394.),
                ("Info", 10., 125., 190., 414.),
                ("xs", 18., 128., 176., 242.),
            ] {
                c.blit(&format!("{ROOT}Magic/{name}.tga"), x, y, w, h);
            }
        }
        for (i, (category, name)) in [
            (0, "Skill"),
            (4, "Feng"),
            (3, "Lei"),
            (1, "Shui"),
            (2, "Huo"),
            (5, "Tu"),
            (6, "Suang"),
            (7, "Combo"),
        ]
        .iter()
        .enumerate()
        {
            if *category == 7 && game.is_pal3a() {
                continue;
            }
            let x = if i == 7 { 529. } else { 229. + i as f64 * 43. };
            let over = p.over(x, 124., 42., 50.);
            c.blit(
                &format!(
                    "{ROOT}Magic/{name}{}.tga",
                    if self.magic_category == *category {
                        "2"
                    } else if over {
                        "1"
                    } else {
                        "0"
                    }
                ),
                x,
                124.,
                42.,
                50.,
            );
            if self.magic_target.is_none() && self.button(400 + i as i32, over, p) {
                game.play_save_browser_sound(super::SaveBrowserSound::Select as i32);
                self.magic_category = *category;
                self.reset_panel();
                self.feedback.clear();
            }
        }
        let composition = self.magic_category == 7;
        let count = game.magic_count(self.role, self.magic_category);
        let maximum = (count - 9).max(0);
        self.magic_index = clamp(self.magic_index, count - 1);
        self.magic_first = clamp(self.magic_first, maximum);
        let wheel = if self.magic_target.is_none() && p.over(224., 190., 360., 320.) {
            c.ui.mouse_wheel()
        } else {
            0.
        };
        let scroll_up = p.over(566., 207., 22., 26.);
        let scroll_down = p.over(566., 471., 22., 26.);
        if wheel > 0. || (self.magic_target.is_none() && self.button(446, scroll_up, p)) {
            self.magic_first = clamp(self.magic_first - 1, maximum);
        }
        if wheel < 0. || (self.magic_target.is_none() && self.button(447, scroll_down, p)) {
            self.magic_first = clamp(self.magic_first + 1, maximum);
        }
        if self.magic_target.is_none() && p.press && p.over(566., 233., 22., 238.) {
            self.held = 448;
        }
        if self.magic_target.is_none() && p.down && self.held == 448 {
            let mut first = 0;
            while first < maximum
                && p.y > 247. + 210. * (f64::from(first) + 0.5) / f64::from(maximum)
            {
                first += 1;
            }
            self.magic_first = first;
        }
        c.blit(
            &format!(
                "{COMMON}Scroll/scrollbar{}.tga",
                if scroll_up && p.down {
                    "6"
                } else if scroll_up {
                    "5"
                } else {
                    "4"
                }
            ),
            566.,
            207.,
            22.,
            26.,
        );
        c.blit(
            &format!(
                "{COMMON}Scroll/scrollbar{}.tga",
                if scroll_down && p.down {
                    "9"
                } else if scroll_down {
                    "8"
                } else {
                    "7"
                }
            ),
            566.,
            471.,
            22.,
            26.,
        );
        let magic_thumb_y = 233.
            + if maximum == 0 {
                0.
            } else {
                210. * f64::from(self.magic_first) / f64::from(maximum)
            };
        c.blit(
            &format!("{COMMON}Scroll/scrollbar0.tga"),
            564.,
            magic_thumb_y,
            26.,
            28.,
        );
        let grid_art = if composition {
            "Com_Grid.tga"
        } else if self.magic_category == 0 {
            "Skill_Grid.tga"
        } else {
            "Magic_Grid.tga"
        };
        for row in 0..9 {
            let i = self.magic_first + row;
            let y = 207. + f64::from(row) * 29.;
            c.blit(&format!("{ROOT}Magic/{grid_art}"), 232., y, 333., 29.);
            if i < count {
                let id = game.magic_item(self.role, self.magic_category, i);
                let level = if composition {
                    0
                } else {
                    game.magic_level(self.role, id)
                };
                let name = if composition {
                    game.item_name(id)
                } else {
                    game.magic_name(id)
                };
                c.menu_text(
                    244.,
                    y + 6.,
                    name,
                    composition || level > 0 || i == self.magic_index,
                );
                let status = if composition {
                    format!("{}%", game.composition_percent(self.role, id))
                } else if level == 0 {
                    "未习得".into()
                } else if self.magic_category == 0 {
                    "已习得".into()
                } else {
                    format!("等级{level}")
                };
                c.menu_text(460., y + 6., &status, composition || level > 0);
                let over = p.over(232., y, 333., 29.);
                if self.magic_target.is_none()
                    && over
                    && p.press
                    && self.second_click
                    && self.list_cursor == i
                {
                    if composition {
                        self.confirm_composition(game, id);
                    } else {
                        self.arm_magic(game, id);
                    }
                    self.held = -1;
                } else if self.magic_target.is_none() && self.button(450 + row, over, p) {
                    game.play_save_browser_sound(super::SaveBrowserSound::Select as i32);
                    self.magic_index = i;
                    self.list_cursor = i;
                    self.description_first = 0;
                    self.feedback.clear();
                }
            }
        }
        if count > 0 {
            let id = game.magic_item(self.role, self.magic_category, self.magic_index);
            let lines = if composition {
                c.menu_text(26., 377., &game.item_name(id), true);
                let ingredients = [0, 1, 2].map(|slot| game.composition_ingredient(id, slot));
                let mut detail = String::new();
                for (index, &ingredient) in ingredients.iter().enumerate() {
                    if ingredient != 0 && !ingredients[..index].contains(&ingredient) {
                        let count = ingredients.iter().filter(|&&id| id == ingredient).count();
                        detail.push_str(&format!("{} ×{}\n", game.item_name(ingredient), count));
                    }
                }
                detail.push_str(game.item_description(id));
                wrap_description(&detail, 18)
            } else {
                c.menu_text(26., 377., &game.magic_name(id), true);
                wrap_description(game.magic_description(id), 18)
            };
            let maximum = (lines.len() as i32 - 6).max(0);
            let wheel = if p.over(26., 400., 162., 128.) {
                c.ui.mouse_wheel()
            } else {
                0.
            };
            if wheel > 0. {
                self.description_first -= 1;
            }
            if wheel < 0. {
                self.description_first += 1;
            }
            self.description_first = clamp(self.description_first, maximum);
            c.clip([26., 400., 190., 528.], |c| {
                for row in 0..6 {
                    let index = self.description_first + row;
                    if index < lines.len() as i32 {
                        c.small_text(26., 404. + f64::from(row) * 20., &lines[index as usize]);
                    }
                }
            });
            if !self.feedback.is_empty() {
                c.menu_text(240., 507., &self.feedback, false);
            }
            let armed = self.magic_target.is_some();
            if !composition && (armed || game.field_magic_scope(id) != 0) {
                let enabled = armed
                    || (self.list_cursor == self.magic_index
                        && game.field_magic_targets(self.role, id) != 0);
                let label = if armed { "确认施放" } else { "施放" };
                c.menu_text(470., 527., label, enabled);
                if enabled && self.button(499, p.over(455., 520., 130., 28.), p) {
                    if armed {
                        self.cast_magic(game);
                    } else {
                        self.arm_magic(game, id);
                    }
                }
            }
        } else {
            c.menu_text(
                240.,
                486.,
                if composition {
                    "尚未习得合成术"
                } else {
                    "没有可显示的仙术"
                },
                false,
            );
        }
    }

    fn confirm_composition(&mut self, game: &ComRc<IPal3MenuState>, product: i32) {
        let host = game.inner::<Pal3MenuState>();
        match host.check_composition(self.role, product) {
            Ok(()) => {
                self.feedback.clear();
                host.queue_menu_sound("wa002");
                self.composition_dialog = Some(CompositionDialog::Confirm {
                    role: self.role,
                    product,
                });
            }
            Err(error) => self.show_composition_blocked(error),
        }
    }

    fn show_composition_blocked(&mut self, error: Blocked) {
        let indent = match error {
            Blocked::Ingredients => "        ",
            Blocked::Full => "         ",
            Blocked::Unavailable => {
                self.composition_dialog = None;
                self.feedback = error.message().into();
                return;
            }
        };
        self.feedback.clear();
        self.composition_dialog = Some(CompositionDialog::Notice {
            shown: self.now,
            armed: false,
            text: format!("\n\n\n{indent}{}", error.message()),
        });
    }

    fn paint_composition_dialog(
        &mut self,
        c: &Canvas,
        game: &ComRc<IPal3MenuState>,
        p: Pointer,
        keys: BrowserKeys,
        right_click: bool,
        was_open: bool,
    ) {
        let Some(dialog) = self.composition_dialog.as_mut() else {
            return;
        };
        let host = game.inner::<Pal3MenuState>();
        match dialog {
            CompositionDialog::Confirm { role, product } => {
                let (role, product) = (*role, *product);
                let prompt = format!("\n        {}：您确定吗？！", game.item_name(product));
                if !was_open {
                    self.confirmation_dialog.reset();
                }
                let answer = self.confirmation_dialog.standard(
                    c,
                    self.browser.font.as_deref(),
                    &prompt,
                    p,
                    ConfirmationInput::prefer(
                        was_open,
                        shortcut(
                            keys.confirm && !keys.cancel && !right_click,
                            keys.cancel || right_click,
                        ),
                        false,
                    ),
                );
                if answer == Some(false) {
                    self.composition_dialog = None;
                } else if answer == Some(true) {
                    match host.compose(role, product) {
                        Ok(outcome) => {
                            host.queue_menu_sound("wa025");
                            self.synthesis_sparks.restart();
                            self.paint_synthesis_sparks(c);
                            self.composition_dialog = Some(CompositionDialog::Resolving {
                                started: self.now,
                                product,
                                outcome,
                            });
                        }
                        Err(error) => {
                            self.show_composition_blocked(error);
                            if let Some(CompositionDialog::Notice { text, .. }) =
                                &self.composition_dialog
                            {
                                Self::paint_composition_notice(c, text);
                            }
                        }
                    }
                }
            }
            CompositionDialog::Resolving {
                started,
                product,
                outcome,
            } => {
                // Retail 0x48f26b publishes the result strictly after 5000 ms.
                if elapsed(self.now, *started) > 5000 {
                    use std::fmt::Write as _;

                    let mut text = if outcome.success {
                        format!(
                            "\n    合成成功！\n    得到{} [数量1]\n",
                            game.item_name(*product)
                        )
                    } else {
                        "\n    合成失败！\n".to_owned()
                    };
                    for &(item, count) in &outcome.losses {
                        writeln!(text, "    失去{} [数量{count}]", game.item_name(item)).unwrap();
                    }
                    host.queue_menu_sound(if outcome.success { "wa006" } else { "wa007" });
                    Self::paint_composition_notice(c, &text);
                    self.composition_dialog = Some(CompositionDialog::Notice {
                        shown: self.now,
                        armed: false,
                        text,
                    });
                } else {
                    self.paint_synthesis_sparks(c);
                }
            }
            CompositionDialog::Notice { shown, armed, text } => {
                let dismiss = p.press
                    || keys.confirm
                    || keys.space
                    || keys.cancel
                    || keys.up
                    || keys.down
                    || keys.left
                    || keys.right
                    || keys.tab;
                if *armed && dismiss {
                    self.composition_dialog = None;
                } else {
                    // The guard arms strictly after 600 ms; input is checked on later updates.
                    *armed |= elapsed(self.now, *shown) > 600;
                    Self::paint_composition_notice(c, text);
                }
            }
        }
    }

    fn paint_synthesis_sparks(&mut self, c: &Canvas) {
        self.synthesis_sparks
            .paint(c.ui, c.atlas, [c.x as f32, c.y as f32, c.scale as f32]);
    }

    fn paint_composition_notice(c: &Canvas, text: &str) {
        c.blit(
            "ui/GameMainUI/MUIDialog/Normal/DlgBackground.tga",
            300.,
            200.,
            256.,
            156.,
        );
        c.text(306., 206., 18., [1., 251. / 255., 31. / 255., 1.], text);
    }

    fn change_lineup_leader(&mut self, game: &ComRc<IPal3MenuState>) {
        let cue = if game.set_controlled_role(self.role) {
            super::SaveBrowserSound::Select
        } else {
            self.lineup_notice = Some(LineupNotice::Open {
                shown: self.now,
                armed: false,
            });
            super::SaveBrowserSound::Dialog
        };
        game.play_save_browser_sound(cue as i32);
    }

    fn paint_lineup_notice(&mut self, c: &Canvas, pal3a: bool, dismiss: bool) {
        const FRAME: [f32; 4] = [300., 200., 500., 300.];
        let Some(notice) = self.lineup_notice.as_mut() else {
            return;
        };
        let (frame, text) = match notice {
            LineupNotice::Open { armed: true, .. } if dismiss => {
                *notice = LineupNotice::Closing { started: self.now };
                (FRAME, false)
            }
            LineupNotice::Open { shown, armed } => {
                let age = elapsed(self.now, *shown);
                *armed |= age > 600;
                opening_note_panel(FRAME, age.max(0) as f32 / 1000.)
            }
            LineupNotice::Closing { started } => {
                let age = elapsed(self.now, *started);
                if age >= 500 {
                    self.lineup_notice = None;
                    return;
                }
                let [l, t, r, b] = FRAME;
                let blend = note_animation_blend(age.max(0) as f32 / 1000.);
                (
                    [
                        l,
                        (t + (b - t) * blend).trunc(),
                        (r + (l - r) * blend).trunc(),
                        b,
                    ],
                    false,
                )
            }
        };
        super::status::paint_flex_frame(c, &self.notes, frame.map(f64::from));
        if text {
            // Lang351: PAL3 adds a blank line and moves the text box inside the frame.
            let (x, y, color) = if pal3a {
                (308., 216., [1.; 4])
            } else {
                (314., 246., [31. / 255., 251. / 255., 1., 1.])
            };
            c.text(x, y, 16., color, LINEUP_LEADER_NOTICE);
        }
    }

    fn click_lineup_model(&mut self, game: &ComRc<IPal3MenuState>, hit: LineupHit) {
        use LineupHit::{EmptySlot, Role};

        let (role, slot) = match (self.lineup_selection.take(), hit) {
            (None, Role(_)) => {
                self.lineup_selection = Some(hit);
                return;
            }
            (None, EmptySlot(_)) => {
                if game.is_pal3a() {
                    self.lineup_selection = Some(hit);
                }
                return;
            }
            (Some(Role(from)), Role(to)) if from != to => (from, game.formation_slot(to)),
            (Some(Role(role)), EmptySlot(slot)) | (Some(EmptySlot(slot)), Role(role)) => {
                (role, slot)
            }
            _ => return,
        };
        if game.set_formation_slot(role, slot) {
            game.inner::<Pal3MenuState>().queue_menu_sound("wa028");
        }
    }

    fn click_lineup_pick(&mut self, game: &ComRc<IPal3MenuState>, pick: LineupPick) {
        match pick {
            LineupPick::Role(role) => self.click_lineup_model(game, LineupHit::Role(role)),
            LineupPick::Markers(hits) => {
                for slot in LINEUP_MARKER_SCAN {
                    if !hits[(slot - 1) as usize]
                        || (0..game.member_count())
                            .any(|index| game.formation_slot(game.member_role(index)) == slot)
                    {
                        continue;
                    }
                    let had_marker = matches!(self.lineup_selection, Some(LineupHit::EmptySlot(_)));
                    self.click_lineup_model(game, LineupHit::EmptySlot(slot));
                    if !game.is_pal3a() || had_marker {
                        break;
                    }
                }
            }
        }
    }

    fn paint_formation(
        &mut self,
        c: &Canvas,
        game: &ComRc<IPal3MenuState>,
        p: Pointer,
        interactive: bool,
    ) {
        let host = game.inner::<Pal3MenuState>();
        host.prepare_formation(self.lineup_camera.pitch);
        let favor_rows = host.lineup_favor_rows();
        let [x, y, w, h] = LINEUP_FAVOR_PANEL;
        let over_favor = favor_rows.is_some() && p.over(x, y, w, h);
        self.lineup_camera.sample(
            c.ui.mouse_pos_y(),
            interactive
                && c.ui.mouse_down(1)
                && !over_favor
                && p.over(0., 0., 800., 600.)
                && host.formation_hits_stage([p.x as f32, p.y as f32]),
        );
        let pal3a = game.is_pal3a();
        if pal3a {
            c.blit(
                &format!("{ROOT}Lineup/RoleFrame.tga"),
                157.,
                246.,
                486.,
                108.,
            );
        } else {
            c.blit(&format!("{ROOT}Lineup/RoleFrame.tga"), 0., 0., 488., 110.);
        }
        let positions = if pal3a {
            [177., 257., 337., 417., 497.]
        } else {
            [50., 136., 216., 296., 376.]
        };
        let y = if pal3a { 265. } else { 24. };
        let mut over_control = false;
        for (i, x) in positions.iter().enumerate() {
            let role = game.member_role(i as i32);
            let over = role >= 0 && p.over(*x, y, 55., 57.);
            over_control |= over;
            let art = if role < 0 {
                "NoBody".into()
            } else {
                format!(
                    "Head{role}{}",
                    if self.role == role {
                        "1"
                    } else if over && p.down {
                        "2"
                    } else {
                        "0"
                    }
                )
            };
            c.blit(&format!("{ROOT}Lineup/{art}.tga"), *x, y, 55., 57.);
            if role >= 0 && game.controlled_role() == role {
                if let Some(lead) = leader_badge_art(role, pal3a) {
                    c.blit(&format!("{ROOT}Lineup/{lead}"), *x, y, 55., 57.);
                }
            }
            if role >= 0 {
                c.small_text(
                    *x + 6.,
                    y + 62.,
                    &format!("阵位{}", game.formation_slot(role)),
                );
            }
            if self.button(420 + i as i32, over, p) {
                game.play_save_browser_sound(super::SaveBrowserSound::Select as i32);
                self.role = role;
                self.feedback.clear();
            }
        }
        if pal3a {
            c.blit(&format!("{ROOT}Lineup/zhenlie.tga"), 0., 99., 81., 440.);
        } else {
            c.blit(&format!("{ROOT}Lineup/zhenlie.tga"), 100., 95., 42., 223.);
        }
        let paint_overlay = c.defer(|c| {
            over_control |= over_favor;
            self.paint_lineup_favor(c, host, p, interactive, favor_rows);
            over_control |= self.paint_lineup_strategies(c, game, p);
            if self.role >= 0 {
                let leader = game.controlled_role() == self.role;
                let over = p.over(156., 492., 126., 30.);
                over_control |= over;
                c.menu_text(
                    156.,
                    498.,
                    if leader {
                        "当前领队"
                    } else {
                        "设为领队"
                    },
                    leader || over,
                );
                if !leader && self.button(490, over, p) {
                    self.change_lineup_leader(game);
                }
            }
        });
        if interactive
            && p.press
            && !over_control
            && p.over(0., 0., 800., 600.)
            && let Some(hit) = host.pick_formation([p.x as f32, p.y as f32])
        {
            self.click_lineup_pick(game, hit);
        }
        let selected_role = match self.lineup_selection {
            Some(LineupHit::Role(role)) => Some(role),
            _ => None,
        };
        if let Some(texture) =
            host.render_formation(self.lineup_camera.pitch, selected_role, c.ui.delta_time())
        {
            c.image(texture, [0., 0., 800., 600.], [0., 0., 1., 1.]);
        }
        paint_overlay.paint();
    }

    fn paint_lineup_favor(
        &mut self,
        c: &Canvas,
        host: &Pal3MenuState,
        p: Pointer,
        interactive: bool,
        rows: Option<[Option<i32>; 2]>,
    ) {
        let Some(rows) = rows else {
            self.lineup_favor = LineupFavorAnimation::default();
            return;
        };
        let [x, y, w, h] = LINEUP_FAVOR_PANEL;
        c.blit("ui/GameMainUI/Lineup/yhdt.tga", x, y, w, h);
        let elapsed = self
            .lineup_favor
            .last_update
            .replace(self.now)
            .map_or(0, |last| self.now.saturating_sub(last).max(0));
        // 0x448e3b advances the fill by 36 * 3 pixels per second.
        let step = f64::from(elapsed) * 0.108;
        let mut y = y + 18.;
        for (index, favor) in rows.into_iter().enumerate() {
            let Some(favor) = favor else { continue };
            let role = index as i32 + 1;
            let over = interactive && p.over(x + 75., y + 2., 32., 32.);
            if over && p.press {
                host.toggle_lineup_favor_choice(role);
            }
            let state = if host.lineup_favor_choice() == Some(role) {
                1
            } else if over {
                2
            } else {
                3
            };
            let art = ["yhwh", "yhpx"][index];
            c.blit(
                &format!("{ROOT}Lineup/{art}{state}.tga"),
                x + 75.,
                y + 2.,
                32.,
                32.,
            );

            let target = f64::from(favor.clamp(0, 100)) * LINEUP_FAVOR_FILL_WIDTH / 100.;
            let width = &mut self.lineup_favor.widths[index];
            *width += (target - *width).clamp(-step, step);
            let width = width.trunc();
            let left = x + 112.;
            let top = y + 22.;
            if width > 0.
                && let Some(sprite) = c
                    .atlas
                    .and_then(|atlas| atlas.sprite("ui/GameMainUI/Lineup/Progress.tga"))
            {
                let (u0, u1) = (f64::from(sprite.u0()), f64::from(sprite.u1()));
                let u = u0 + (u1 - u0) * (width / f64::from(sprite.width().max(1))).min(1.);
                c.sprite_uv(
                    &sprite,
                    [left, top, left + width, top + 11.],
                    [u0, sprite.v0().into(), u, sprite.v1().into()],
                );
            }
            c.blit(
                "ui/GameMainUI/Lineup/Ball.tga",
                left + width - 5.,
                top + 1.,
                10.,
                9.,
            );
            y += 38.;
        }
    }

    fn paint_lineup_strategies(
        &mut self,
        c: &Canvas,
        game: &ComRc<IPal3MenuState>,
        p: Pointer,
    ) -> bool {
        let host = game.inner::<Pal3MenuState>();
        let pal3a = game.is_pal3a();
        let leader = game.controlled_role();
        let roles = std::iter::once(leader).chain((0..5).filter(|&role| role != leader));
        let x = if pal3a { 642. } else { 638. };
        let mut y = if pal3a { 43. } else { 42. };
        let mut over_control = false;
        for role in roles {
            let Some(ai) = host.lineup_strategy(role) else {
                continue;
            };
            let (header, name, footer, right, top, width, height, step) = if pal3a {
                (
                    [38., 0., 65., 43.],
                    [47., 27.],
                    [42., 116., 61., 8.],
                    72.,
                    43.,
                    73.,
                    25.,
                    24.,
                )
            } else {
                (
                    [40., 0., 67., 41.],
                    [50., 18.],
                    [44., 118., 64., 8.],
                    73.,
                    42.,
                    74.,
                    26.,
                    26.,
                )
            };
            let [dx, dy, w, h] = header;
            c.blit(&format!("{ROOT}Lineup/PlankUP.tga"), x + dx, y + dy, w, h);
            c.small_text(x + name[0], y + name[1], role_name(role, pal3a));
            let [dx, dy, w, h] = footer;
            c.blit(&format!("{ROOT}Lineup/PlankDW.tga"), x + dx, y + dy, w, h);
            let buttons = [
                (0., 0., ai.attack),
                (0., 1., ai.item),
                (right, 1., ai.skill),
                (right, 0., ai.magic),
                (0., 2., ai.negative),
                (right, 2., ai.enabled),
            ];
            for (option, (dx, row, on)) in buttons.into_iter().enumerate() {
                let bx = x + dx;
                let by = y + top + row * step;
                let over = p.over(bx, by, width, height);
                over_control |= over;
                let suffix = u8::from(on && ai.enabled);
                c.blit(
                    &format!("{ROOT}Lineup/Lineup{option}{suffix}.tga"),
                    bx,
                    by,
                    width,
                    height,
                );
                if self.button(600 + role * 6 + option as i32, over, p) {
                    host.click_lineup_strategy(role, option);
                }
            }
            y += 124.;
        }
        over_control
    }

    fn paint_sword(&mut self, c: &Canvas, game: &ComRc<IPal3MenuState>, p: Pointer) {
        if self.sword_purifying && !game.sword_purify_active() {
            self.sword_purifying = false;
            self.sword_confirmation = false;
        }
        if game.sword_skill_enabled() && self.button(450, p.over(506., 28., 113., 100.), p) {
            self.feedback = if game.sword_skill_click() {
                String::new()
            } else {
                game.sword_skill_notice().to_owned()
            };
        }
        let longjingshi = if game.sword_skill_enabled() {
            "Longjingshi"
        } else {
            "UnLongjingshi"
        };
        for (name, x, y, w, h) in [
            ("SwordRemark", 264., 2., 218., 356.),
            ("SwordFrame", 260., 2., 256., 534.),
            (longjingshi, 672., 48., 112., 112.),
            ("wulingControl", 690., 131., 105., 388.),
        ] {
            c.blit(&format!("{ROOT}Sword/{name}.tga"), x, y, w, h);
        }
        if !self.sword_purifying {
            c.blit(&format!("{ROOT}Sword/EquipFlag.tga"), 162., 76., 120., 31.);
            c.blit(&format!("{ROOT}Sword/PurgeFlag.tga"), 502., 76., 120., 31.);
        }
        if game.sword_skill_enabled() {
            let over = p.over(506., 28., 113., 100.);
            c.blit(
                &format!("{ROOT}Sword/yjfx{}.tga", variant(over, p.down)),
                506.,
                28.,
                113.,
                100.,
            );
        }
        paint_page_preview(c, game, 5);
        game.sword_visual_texture(
            self.sword_purifying,
            self.sword_positive,
            c.ui.time_milliseconds(),
        );
        for index in 0..168 {
            let texture = game.sword_visual_particle(index, 0);
            if texture == 0 {
                continue;
            }
            let x = game.sword_visual_particle(index, 1) as f64;
            let y = game.sword_visual_particle(index, 2) as f64;
            let size = game.sword_visual_particle(index, 3) as f64;
            c.image_tinted(
                texture,
                [x, y, x + size, y + size],
                [
                    game.sword_visual_particle(index, 4) as f64 / 255.,
                    game.sword_visual_particle(index, 5) as f64 / 255.,
                    game.sword_visual_particle(index, 6) as f64 / 255.,
                    game.sword_visual_particle(index, 7) as f64 / 255.,
                ],
            );
        }
        for (i, (element, y)) in [
            ("shui", 146.),
            ("huo", 219.),
            ("lei", 293.),
            ("feng", 367.),
            ("tu", 442.),
        ]
        .iter()
        .enumerate()
        {
            if game.sword_cultivation(i as i32, 0) {
                c.blit(
                    &format!("{ROOT}Sword/WuLingBtn/{element}_perfect.tga"),
                    694.,
                    *y,
                    43.,
                    51.,
                );
            } else {
                for (field, side) in [(2, 0), (1, 1)] {
                    let selected = game.sword_cultivation(i as i32, field);
                    if selected {
                        continue;
                    }
                    let x = if side == 0 { 694. } else { 730. };
                    c.blit(
                        &format!(
                            "{ROOT}Sword/WuLingBtn/{element}{}.tga",
                            if side == 0 { "_lunar0" } else { "_Positive0" }
                        ),
                        x,
                        y + f64::from(side),
                        43.,
                        51.,
                    );
                    if self.button(
                        460 + i as i32 * 2 + side,
                        p.over(x, y + f64::from(side), 43., 51.),
                        p,
                    ) && !self.sword_purifying
                        && (side == 1) == self.sword_positive
                        && game.sword_purify_start(i as i32, self.sword_positive)
                    {
                        self.sword_element = i;
                        self.sword_purifying = true;
                    }
                }
            }
        }
        let mode = if self.sword_positive {
            "Lunar"
        } else {
            "Positive"
        };
        let mode_over = p.over(291., 466., 200., 60.);
        c.blit(
            &format!("{ROOT}Sword/{mode}{}.tga", variant(mode_over, p.down)),
            291.,
            466.,
            200.,
            60.,
        );
        if self.button(451, mode_over, p) {
            self.sword_positive = !self.sword_positive;
        }
        c.blit(
            &format!(
                "{ROOT}Sword/Sword_{}.tga",
                ["Shui", "Huo", "Lei", "Feng", "Tu"][self.sword_element]
            ),
            470.,
            10.,
            32.,
            32.,
        );
        c.menu_text(280., 456., "净化与五灵养成", false);
        if self.sword_purifying {
            c.blit(&format!("{ROOT}Sword/PurgeTitle.tga"), 267., 51., 320., 49.);
            if self.sword_confirmation {
                let preview = game.inner::<Pal3MenuState>().sword_purification_preview();
                if preview.is_none() {
                    log::error!("Missing combat preview for pending Magic Sword purification");
                }
                let answer = self.confirmation_dialog.standard(
                    c,
                    self.browser.font.as_deref(),
                    preview.as_deref().unwrap_or("\n        净化"),
                    p,
                    ConfirmationInput::gated(true, None),
                );
                if answer == Some(true) {
                    game.sword_purify_result(self.sword_element as i32, self.sword_positive, 0);
                    self.sword_confirmation = false;
                } else if answer == Some(false) {
                    game.sword_purify_result(self.sword_element as i32, self.sword_positive, 1);
                    self.sword_confirmation = false;
                }
                return;
            }
            for (category, label) in ["衣", "武", "冠", "饰", "鞋"].iter().enumerate() {
                let x = 280. + category as f64 * 42.;
                c.menu_text(x, 115., label, category as i32 == self.sword_stock_category);
                if self.button(500 + category as i32, p.over(x, 110., 35., 25.), p) {
                    self.sword_stock_category = category as i32;
                }
            }
            let count = game.sword_stock_count(self.sword_stock_category);
            for row in 0..count.min(10) {
                let id = game.sword_stock_item(self.sword_stock_category, row);
                let y = 150. + row as f64 * 22.;
                c.blit(
                    &format!("{ROOT}Sword/List_Grid.tga"),
                    276.,
                    y - 2.,
                    212.,
                    22.,
                );
                c.menu_text(280., y, &game.item_name(id), false);
                c.menu_text(
                    415.,
                    y,
                    &format!("{}", game.sword_stock_quantity(id)),
                    false,
                );
                c.menu_text(440., y, "+", p.over(440., y, 18., 18.));
                c.menu_text(465., y, "-", p.over(465., y, 18., 18.));
                if self.button(520 + row, p.over(440., y, 18., 18.), p) {
                    game.sword_stock_add(id);
                }
                if self.button(540 + row, p.over(465., y, 18., 18.), p) {
                    game.sword_stock_remove(id);
                }
            }
            c.menu_text(
                280.,
                410.,
                &format!("{}/300", game.sword_stock_total()),
                true,
            );
            for (id, x, name) in [(550, 226., "Yes"), (551, 472., "No")] {
                let over = p.over(x, 502., 96., 26.);
                c.blit(
                    &format!("{ROOT}MUIDialog/Normal/{name}{}.tga", variant(over, p.down)),
                    x,
                    502.,
                    96.,
                    26.,
                );
                if self.button(id, over, p) {
                    if id == 550 {
                        self.sword_confirmation = game.sword_purify_confirm();
                        self.confirmation_dialog.reset();
                    } else {
                        game.sword_purify_cancel();
                        self.sword_purifying = false;
                    }
                }
            }
        }
        if !self.feedback.is_empty() {
            c.menu_text(269., 524., &self.feedback, true);
        }
    }

    fn paint_handbook(&mut self, c: &Canvas, game: &ComRc<IPal3MenuState>, p: Pointer) {
        let root = if game.is_pal3a() {
            "UI/SubGame/JusticeBook/"
        } else {
            "ui/GameMainUI/JusticeBook/"
        };
        if !game.is_pal3a() {
            let texture = game.handbook_turn(0);
            if texture != 0 {
                c.image(texture, [0., 0., 800., 600.], [0., 0., 1., 1.]);
            }
        }
        if let Some(category) = self.paint_book_tabs(c, root, p, Some(self.book_category)) {
            if game.is_pal3a() {
                if category != self.book_category {
                    let clip = if category < self.book_category {
                        BookClip::Previous
                    } else {
                        BookClip::Next
                    };
                    self.turn_justice_book(game, clip, category, 0);
                    return;
                }
            } else {
                self.book_category = category;
                self.book_index = 0;
            }
        }
        let count = game.handbook_count(self.book_category as i32) as usize;
        if count == 0 && !game.is_pal3a() {
            c.blit(&format!("{root}UnUp.tga"), 68., 368., 22., 36.);
            c.blit(&format!("{root}UnDw.tga"), 690., 368., 22., 36.);
            c.menu_text(156., 500., "图鉴记录尚未解锁", true);
            return;
        }
        self.book_index = self.book_index.min(count.saturating_sub(1));
        let up = p.over(68., 368., 22., 36.);
        let down = p.over(690., 368., 22., 36.);
        let can_go_back = self.book_index > 0 || (game.is_pal3a() && self.book_category > 0);
        let can_go_forward =
            self.book_index + 1 < count || (game.is_pal3a() && self.book_category < 5);
        let up_art = if can_go_back {
            format!("Pgup{}", variant(up, p.down))
        } else {
            "UnUp".to_owned()
        };
        let down_art = if can_go_forward {
            format!("Pgdw{}", variant(down, p.down))
        } else {
            "UnDw".to_owned()
        };
        c.blit(&format!("{root}{up_art}.tga"), 68., 368., 22., 36.);
        c.blit(&format!("{root}{down_art}.tga"), 690., 368., 22., 36.);
        if self.button(470, p.over(68., 368., 22., 36.), p) {
            self.move_handbook(game, -1);
        }
        if self.button(471, p.over(690., 368., 22., 36.), p) {
            self.move_handbook(game, 1);
        }
        if game.is_pal3a() && matches!(self.justice_book, JusticeBook::Turning { .. }) {
            return;
        }
        if count == 0 {
            c.menu_text(156., 500., "图鉴记录尚未解锁", true);
            return;
        }
        let id = game.handbook_id(self.book_category as i32, self.book_index as i32);
        let preview = game.handbook_preview_texture(id);
        if preview != 0 {
            c.image(preview, [0., 0., 800., 600.], [0., 0., 1., 1.]);
        }
        c.menu_text(156., 140., game.handbook_name(id), true);
        for (index, line) in wrap_description(game.handbook_description(id), 28)
            .iter()
            .take(8)
            .enumerate()
        {
            c.menu_text(156., 180. + index as f64 * 20., line, false);
        }

        {
            let labels = if game.is_pal3a() {
                [
                    "精", "神", "水", "火", "风", "雷", "土", "武", "防", "速", "运", "经验",
                ]
            } else {
                [
                    "精", "神", "水", "火", "雷", "风", "土", "武", "防", "速", "运", "经验",
                ]
            };
            for (index, label) in labels.iter().enumerate() {
                c.menu_text(
                    460.,
                    180. + index as f64 * 22.,
                    &format!("{label} {}", game.handbook_attribute(id, index as i32)),
                    false,
                );
            }
            for index in 0..4 {
                let spell = game.handbook_spell(id, index);
                if spell != 0 {
                    c.menu_text(
                        590.,
                        180. + index as f64 * 22.,
                        game.magic_name(spell),
                        false,
                    );
                }
            }
        }
    }

    fn paint_book_tabs(
        &mut self,
        c: &Canvas,
        root: &str,
        p: Pointer,
        selected: Option<usize>,
    ) -> Option<usize> {
        let mut clicked = None;
        for (i, name) in ["Gods", "Immortal", "Ghost", "Demon", "Human", "Magic"]
            .into_iter()
            .enumerate()
        {
            let y = 86. + i as f64 * 50.;
            let over = p.over(706., y, 82., 25.);
            let active = selected == Some(i);
            c.blit(
                &format!("{root}{name}{}.tga", u8::from(active)),
                706.,
                y,
                82.,
                25.,
            );
            if over && !active {
                c.blit(&format!("{root}Pass{name}0.tga"), 706., y, 82., 25.);
            }
            if self.button(460 + i as i32, over, p) {
                clicked = Some(i);
            }
        }
        clicked
    }

    fn move_handbook(&mut self, game: &ComRc<IPal3MenuState>, direction: i32) {
        let count = game.handbook_count(self.book_category as i32) as usize;
        if game.is_pal3a() {
            let (category, record) = if direction < 0 {
                if self.book_index > 0 {
                    (self.book_category, self.book_index - 1)
                } else if self.book_category > 0 {
                    let category = self.book_category - 1;
                    let count = game.handbook_count(category as i32) as usize;
                    (category, count.saturating_sub(1))
                } else {
                    return;
                }
            } else if self.book_index + 1 < count {
                (self.book_category, self.book_index + 1)
            } else if self.book_category < 5 {
                (self.book_category + 1, 0)
            } else {
                return;
            };
            let clip = if direction < 0 {
                BookClip::Previous
            } else {
                BookClip::Next
            };
            self.turn_justice_book(game, clip, category, record);
            return;
        }
        if count == 0 {
            return;
        }
        let next = if direction < 0 {
            self.book_index.saturating_sub(1)
        } else {
            (self.book_index + 1).min(count - 1)
        };
        if next != self.book_index {
            self.book_index = next;
            game.handbook_turn(direction);
        }
    }

    fn turn_justice_book(
        &mut self,
        game: &ComRc<IPal3MenuState>,
        clip: BookClip,
        category: usize,
        record: usize,
    ) {
        let host = game.inner::<Pal3MenuState>();
        host.request_justice_book_clip(clip);
        self.justice_book = JusticeBook::Turning { category, record };
    }

    fn scroll_journal(&mut self, host: &Pal3MenuState, step: i32, last_page: i32) {
        let first = self.page;
        self.page = (first + step).clamp(0, last_page);
        if self.page != first {
            host.queue_menu_sound("wa016");
        } else if first == 0 || first == last_page {
            host.queue_menu_sound("wa004");
        }
    }

    fn paint_rwts(&mut self, c: &Canvas, game: &ComRc<IPal3MenuState>, p: Pointer) {
        let count = game.journal_count();
        let host = game.inner::<Pal3MenuState>();
        for (name, x, y, w, h) in [
            ("tsk", 11., 2., 407., 540.),
            ("tp1", 602., 3., 184., 64.),
            ("tp2", 602., 483., 184., 64.),
            ("rwdt", 444., 160., 16., 256.),
            ("bk", 759., 0., 41., 549.),
            ("rwmc", 539., 109., 128., 32.),
        ] {
            c.blit(&format!("{ROOT}RWTS/{name}.tga"), x, y, w, h);
        }
        if (0..count).contains(&self.list_cursor) {
            c.blit(&format!("{ROOT}RWTS/xsk.tga"), 110., 55., 223., 172.);
        }
        let wheel = c.ui.mouse_wheel();
        let last_page = (count - JOURNAL_ROWS).max(0);
        self.page = self.page.clamp(0, last_page);
        if last_page > 0 {
            if p.over(443., 129., 335., 326.) && wheel != 0. {
                self.scroll_journal(host, -(wheel.signum() as i32), last_page);
            }
            let up = p.over(749., 146., 22., 26.);
            let down = p.over(749., 416., 22., 26.);
            if self.button(510, up, p) {
                self.scroll_journal(host, -1, last_page);
            }
            if self.button(511, down, p) {
                self.scroll_journal(host, 1, last_page);
            }
            let thumb_y = 172. + 218. * f64::from(self.page) / f64::from(last_page);
            for (art, y) in [
                (
                    if up && p.down {
                        6
                    } else if up {
                        5
                    } else {
                        4
                    },
                    146.,
                ),
                (0, thumb_y),
                (
                    if down && p.down {
                        9
                    } else if down {
                        8
                    } else {
                        7
                    },
                    416.,
                ),
            ] {
                c.blit(
                    &format!("{COMMON}Scroll/scrollbar{art}.tga"),
                    749.,
                    y,
                    22.,
                    26.,
                );
            }
        }
        if count == 0 {
            c.menu_text(453., 145., "暂无任务", false);
        }
        for row in 0..JOURNAL_ROWS {
            let index = self.page + row;
            if index >= count {
                break;
            }
            let y = 135. + f64::from(row) * 34.;
            let over = p.over(443., y, 298., 34.);
            if self.list_cursor == index && over && p.press {
                host.queue_menu_sound("wa002");
                self.held = -1;
            } else if self.button(500 + row, over, p) {
                self.list_cursor = index;
                self.description_first = 0;
                host.queue_menu_sound("wa002");
            }
            let selected = self.list_cursor == index;
            let frame = if selected {
                2
            } else if over {
                1
            } else {
                0
            };
            c.blit(&format!("{ROOT}RWTS/rw{frame}.tga"), 443., y, 298., 37.);
            let id = game.journal_task(index);
            c.menu_text(
                453.,
                y + 8.,
                game.journal_title(id),
                selected || game.journal_kind(index) == 0,
            );
        }
        if (0..count).contains(&self.list_cursor) {
            let id = game.journal_task(self.list_cursor);
            c.menu_text(148., 290., game.journal_title(id), true);
            let lines = wrap_description(game.journal_description(id), 20);
            if p.over(142., 326., 170., 160.) && wheel != 0. {
                self.description_first -= wheel.signum() as i32;
            }
            self.description_first = self
                .description_first
                .clamp(0, (lines.len() as i32 - 8).max(0));
            c.clip([142., 326., 312., 486.], |c| {
                for (row, line) in lines
                    .iter()
                    .skip(self.description_first as usize)
                    .take(8)
                    .enumerate()
                {
                    c.small_text(142., 326. + row as f64 * 19., line);
                }
            });
            let kind = match game.journal_kind(self.list_cursor) {
                0 => "主线任务",
                2 => "支线任务 · 已完成",
                _ => "支线任务",
            };
            c.small_text(189., 494., kind);
        }
    }
}

fn elapsed(now: i32, last: i32) -> i64 {
    (i64::from(now) - i64::from(last) + 2_147_483_648) % 2_147_483_648
}

fn clamp(value: i32, maximum: i32) -> i32 {
    if value < 0 { 0 } else { value.min(maximum) }
}

fn has_item_target(game: &ComRc<IPal3MenuState>, item: i32) -> bool {
    match game.item_use_scope(item) {
        2 => game.can_use_item(-1, item),
        1 => (0..game.member_count()).any(|i| game.can_use_item(game.member_role(i), item)),
        _ => false,
    }
}

fn paint_page_preview(c: &Canvas, game: &ComRc<IPal3MenuState>, page: i32) {
    let texture = game.native_page_preview_texture(page);
    if texture != 0 {
        c.image(texture, [0., 0., 800., 600.], [0., 0., 1., 1.]);
    }
}

fn paint_time_money(c: &Canvas, game: &ComRc<IPal3MenuState>, pal3a: bool) {
    if pal3a {
        c.blit_pos(&format!("{COMMON}TimeMoney.tga"), [597., 0., 203., 41.]);
    } else {
        c.blit(&format!("{COMMON}TimeMoney.tga"), 596., 0., 203., 64.);
    }
    if !game.available() {
        return;
    }
    let money = game.money().to_string();
    let seconds = game.play_seconds();
    let time = format!(
        "{}:{}:{}",
        two(seconds / 3600),
        two((seconds / 60) % 60),
        two(seconds % 60)
    );
    if pal3a {
        let color = [0.94, 0.94, 0.80, 1.];
        c.text(620., 3., 16., color, &money);
        c.text(670., 21., 16., color, &time);
    } else {
        c.menu_text(618., 0., &money, true);
        c.menu_text(668., 24., &time, true);
    }
}

fn leader_badge_art(role: i32, pal3a: bool) -> Option<&'static str> {
    if pal3a {
        [
            "zngh_lead.tga",
            "zwh_lead.tga",
            "zpx_lead.tga",
            "zxx_lead.tga",
            "zlyg_lead.tga",
        ]
    } else {
        [
            "jingtian_lead.tga",
            "xuejian_lead.tga",
            "longkui_lead.tga",
            "zixuan_lead.tga",
            "changqing_lead.tga",
        ]
    }
    .get(role as usize)
    .copied()
}

fn inventory_release(events: Vec<UiEvent>, pointer: Pointer) -> Option<u32> {
    if !pointer.release {
        return None;
    }
    events.into_iter().find_map(|event| match event {
        UiEvent::Clicked { id, .. } => Some(id),
        _ => None,
    })
}

fn paint_list_scroll_sprite(c: &Canvas, art: u8, [x, y, w, h]: [f64; 4]) {
    c.blit(&format!("{COMMON}Scroll/scrollbar{art}.tga"), x, y, w, h);
}

fn paint_list_sort_sprite(
    c: &Canvas,
    name: &str,
    selected: bool,
    over: bool,
    [x, y, w, h]: [f64; 4],
) {
    let suffix = if selected {
        "2"
    } else if over {
        "1"
    } else {
        "0"
    };
    c.blit(&format!("{COMMON}{name}{suffix}.tga"), x, y, w, h);
}

fn paint_inventory_row(
    c: &Canvas,
    game: &ComRc<IPal3MenuState>,
    index: i32,
    item: i32,
    y: f64,
    allowed: bool,
) {
    c.clip([269., y, 485., y + 23.], |c| {
        c.text(
            269.,
            y + 2.,
            16.,
            if allowed {
                [0.047, 0.122, 0., 1.]
            } else {
                [0.44, 0.44, 0.44, 1.]
            },
            &game.item_name(item),
        );
    });
    c.clip([489., y, 535., y + 23.], |c| {
        c.small_text(489., y + 2., &game.inventory_quantity(index).to_string());
    });
}

fn paint_item_header(
    c: &Canvas,
    game: &ComRc<IPal3MenuState>,
    role: i32,
    tab: i32,
    stat_deltas: Option<[i32; 4]>,
) {
    if game.is_pal3a() {
        c.blit(&format!("{COMMON}TopFrame.tga"), 0., 0., 337., 122.);
        let right = match tab {
            1 => "Prop/TopFramewp.tga",
            2 => "Equip/TopFrameZB.tga",
            _ => "Magic/TopFrameXS.tga",
        };
        c.blit(&format!("{ROOT}{right}"), 337., 0., 256., 122.);
    } else {
        let top = format!("{COMMON}EquipTopFrame/");
        for (name, x, w) in [
            ("TopFrameL", 12., 29.),
            ("TopFrameLM", 41., 240.),
            ("TopFrameM", 281., 14.),
        ] {
            c.blit(&format!("{top}{name}.tga"), x, 0., w, 119.);
        }
        c.blit(
            &if tab == 2 {
                format!("{top}TopFrameRM.tga")
            } else {
                format!("{COMMON}PropTopFrame/TopFrameRM.tga")
            },
            295.,
            0.,
            256.,
            119.,
        );
        c.blit(&format!("{top}TopFrameR.tga"), 551., 0., 32., 119.);
    }
    if role < 0 {
        return;
    }
    c.blit(
        &format!("{COMMON}AttFrameHead{role}.tga"),
        56.,
        16.,
        64.,
        85.,
    );
    c.small_text(118., 0., role_name(role, game.is_pal3a()));
    c.small_text(118., 22., &format!("等级 {}", game.role_value(role, 0)));
    c.small_text(118., 42., &format!("经验 {}", game.role_value(role, 1)));
    c.small_text(
        118.,
        66.,
        &format!(
            "升级 {}",
            if game.role_value(role, 0) >= 99 {
                "－".into()
            } else {
                game.role_value(role, 2).to_string()
            }
        ),
    );
    for (field, (label, y)) in [("武", 0.), ("防", 22.), ("速", 42.), ("运", 66.)]
        .iter()
        .enumerate()
    {
        let value = game.role_value(role, 9 + field as i32);
        c.small_text(242., *y, &format!("{label} {value}"));
        if let Some(deltas) = stat_deltas {
            let delta = deltas[field];
            if delta != 0 {
                let (text, color) = if delta > 0 {
                    (format!("+{delta}"), [0.2, 0.9, 0.2, 1.])
                } else {
                    (format!("{delta}"), [0.95, 0.25, 0.25, 1.])
                };
                c.text(294., *y, 14., color, &text);
            }
        }
    }
}

pub(super) fn description_lines(text: &str) -> Vec<String> {
    wrap_description(text, 26)
}

pub(super) fn wrap_description(text: &str, maximum: usize) -> Vec<String> {
    let mut lines = Vec::new();
    let mut line = String::new();
    let mut width = 0;
    for ch in text.chars() {
        if ch == '\n' {
            lines.push(std::mem::take(&mut line));
            width = 0;
            continue;
        }
        let advance = if ch.is_ascii() { 1 } else { 2 };
        if width + advance > maximum {
            lines.push(std::mem::take(&mut line));
            width = 0;
        }
        line.push(ch);
        width += advance;
    }
    if !line.is_empty() {
        lines.push(line);
    }
    lines
}

fn paint_character(c: &Canvas, game: &ComRc<IPal3MenuState>, role: i32, column: i32) {
    let pal3a = game.is_pal3a();
    let (shade_width, shade_height, inset, top, height) = if pal3a {
        (149., 533., 9., 0., 329.)
    } else {
        let (top, height) = match role {
            2 => (32., 283.),
            4 => (16., 301.),
            _ => (30., 288.),
        };
        (148., 530., 10., top, height)
    };
    let x = f64::from(column) * 148.;
    c.blit(
        &format!("{ROOT}State/Shade.tga"),
        x,
        0.,
        shade_width,
        shade_height,
    );
    c.blit(
        &format!("{ROOT}State/Portrait{role}.tga"),
        x + inset,
        top,
        128.,
        height,
    );
    let ([level_x, level_y], elements) = if pal3a {
        (
            [114., 30.],
            [
                (65., 365.),
                (110., 396.),
                (36., 452.),
                (93., 452.),
                (19., 396.),
            ],
        )
    } else {
        (
            [shade_width - 42., 3.],
            [
                (63., 335.),
                (113., 370.),
                (36., 420.),
                (95., 420.),
                (17., 370.),
            ],
        )
    };
    // The 32px level widget has 8px padding, so each Han glyph takes its own line.
    let level = game.role_value(role, 0).clamp(0, 99) as usize;
    let digits = ["零", "一", "二", "三", "四", "五", "六", "七", "八", "九"];
    let ones = digits[level % 10];
    let glyphs = if level < 10 {
        [Some(ones), Some("级"), None, None]
    } else if level % 10 == 0 {
        [Some(digits[level / 10]), Some("十"), Some("级"), None]
    } else {
        [Some(digits[level / 10]), Some("十"), Some(ones), Some("级")]
    };
    for (i, glyph) in glyphs.into_iter().flatten().enumerate() {
        c.small_text(x + level_x + 8., level_y + 8. + i as f64 * 16., glyph);
    }
    let element_color = if pal3a {
        [233. / 255., 196. / 255., 0., 1.]
    } else {
        [12. / 255., 31. / 255., 0., 1.]
    };
    for (i, (dx, y)) in elements.into_iter().enumerate() {
        let value = game.role_value(role, 13 + i as i32).to_string();
        c.text(x + dx + 8., y + 8., 16., element_color, &value);
    }
    let experience = Some(game.role_value(role, 1));
    let next = (level < 99).then(|| game.role_value(role, 2));
    let (left, rows) = if pal3a {
        (15., [("经验值", 482., experience), ("下一级", 506., next)])
    } else {
        (
            18.,
            [("经验值", 452., experience), ("升级所需经验值", 510., next)],
        )
    };
    for (label, y, value) in rows {
        c.small_text(x + left, y, label);
        let number = value.map(|value| value.to_string());
        let text = number.as_deref().unwrap_or("？？？？");
        if pal3a {
            // Both labels occupy three full-width cells. Numeric values use %9d.
            let spaces = if number.is_some() {
                9_usize.saturating_sub(text.len())
            } else {
                2
            };
            c.small_text(x + left + 48. + 8. * spaces as f64, y, text);
        } else {
            c.small_text(x + left + 16., y + 16., text);
        }
    }
}

fn paint_resources(
    c: &Canvas,
    game: &ComRc<IPal3MenuState>,
    role: i32,
    y: f64,
    selected: bool,
    status: bool,
) {
    let pal3a_status = status && game.is_pal3a();
    let (bg, head, name, name_art) = if pal3a_status {
        (
            [684., y, 114., 97.],
            [714., y + 3., 60., 88.],
            [778., y + 25., 17., 48.],
            ["wz_ngh", "wz_wh", "wz_px", "wz_xx", "wz_lyg"][role as usize],
        )
    } else {
        (
            [686., y, 110., 95.],
            [711., y + 10., 65., 86.],
            [769., y + 36., 22., 32.],
            ["jt_name", "xj_name", "lk_name", "zx_name", "cq_name"][role as usize],
        )
    };
    c.blit(&format!("{COMMON}HeadBk.tga"), bg[0], bg[1], bg[2], bg[3]);
    c.blit(
        &format!(
            "{COMMON}RoleHead{role}{}.tga",
            if selected && !status { "1" } else { "0" }
        ),
        head[0],
        head[1],
        head[2],
        head[3],
    );
    c.blit(
        &format!("{COMMON}{name_art}.tga"),
        name[0],
        name[1],
        name[2],
        name[3],
    );
    for (i, (name, legacy_x)) in [("J", 614.), ("Q", 606.), ("S", 616.)].iter().enumerate() {
        let offset = legacy_x - if pal3a_status { 2. } else { 0. };
        let by = y + 21. + i as f64 * 28.;
        let current = game.role_value(role, 3 + i as i32);
        let maximum = game.role_value(role, 6 + i as i32);
        c.blit(
            &format!("{COMMON}Bar.tga"),
            offset,
            by,
            if pal3a_status { 86. } else { 85. },
            12.,
        );
        let fraction = resource_fraction(current, maximum);
        if let Some(sp) = c
            .atlas
            .unwrap()
            .sprite(&format!("{COMMON}{name}_BarProgress.tga"))
        {
            if fraction > 0. {
                let (u0, u1) = (f64::from(sp.u0()), f64::from(sp.u1()));
                let x = c.x + (offset + 3.) * c.scale;
                let y = c.y + (by + 3.) * c.scale;
                c.ui.image_rect(
                    sp.com_id(),
                    x as f32,
                    y as f32,
                    (x + 80. * fraction * c.scale) as f32,
                    (y + 6. * c.scale) as f32,
                    sp.u0(),
                    sp.v0(),
                    (u0 + (u1 - u0) * fraction) as f32,
                    sp.v1(),
                );
            }
        }
        let text = format!("{current}/{maximum}");
        if status {
            c.small_text(if pal3a_status { 622. } else { 624. }, by - 13., &text);
        } else {
            c.menu_text(offset + 2., by - 1., &text, false);
        }
    }
}

pub(super) fn resource_fraction(current: i32, maximum: i32) -> f64 {
    if maximum <= 0 || current <= 0 {
        0.
    } else if current >= maximum {
        1.
    } else {
        f64::from(current) / f64::from(maximum)
    }
}

fn role_name(role: i32, pal3a: bool) -> &'static str {
    (if pal3a {
        ["南宫煌", "温慧", "王蓬絮", "星璇", "雷元戈"]
    } else {
        ["景天", "雪见", "龙葵", "紫萱", "长卿"]
    })
    .get(role as usize)
    .copied()
    .unwrap_or("")
}

#[cfg(test)]
#[path = "menu_tests.rs"]
mod tests;
