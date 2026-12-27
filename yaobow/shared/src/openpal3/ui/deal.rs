use crate::scripting::sce::commands::DealConfig;
use crosscom::ComRc;
use fileformats::pal3::gdb::ItemDefinition;
use radiance::comdef::IUiHost;
use radiance_scripting::comdef::services::{ISprite, ISpriteService};

use super::{
    canvas::{Canvas, Pointer},
    menu::wrap_description,
    save_load::BrowserKeys,
};
use crate::openpal3::{
    appraisal_art::opening_note_panel,
    comdef::{IPal3MenuState, IPal3UiAtlas},
    menu_state::Pal3MenuState,
};

const COMMON: &str = "ui/assistant/communal";
pub(super) const FOOTER_ART: [&str; 2] = ["ui/Flex/framebar.tga", "ui/Flex/mmhdt.tga"];
const SCROLL: &str = "ui/GameMainUI/Communal/Scroll/scrollbar";
pub(super) const EQUIP_UNAVAILABLE_TEXT: &str = "没有人可以装备";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum SaleCategory {
    #[default]
    Recovery,
    Treasure,
    Attack,
    Material,
    Antique,
    Equipment,
}

impl SaleCategory {
    const PAL3: [Self; 6] = [
        Self::Recovery,
        Self::Treasure,
        Self::Attack,
        Self::Material,
        Self::Antique,
        Self::Equipment,
    ];
    const PAL3A: [Self; 5] = [
        Self::Recovery,
        Self::Attack,
        Self::Treasure,
        Self::Material,
        Self::Equipment,
    ];

    fn for_game(pal3a: bool) -> &'static [Self] {
        if pal3a { &Self::PAL3A } else { &Self::PAL3 }
    }

    pub(crate) fn contains(self, item: &ItemDefinition, pal3a: bool) -> bool {
        match self {
            Self::Recovery => item.category == 1,
            Self::Treasure => item.category == 3 && !matches!(item.id, 6408..=6413 | 6427),
            Self::Attack => item.category == 2 && !matches!(item.id, 6119..=6125 | 6427),
            Self::Material => matches!(item.category, 5 | 12),
            Self::Antique => !pal3a && item.category == 4,
            Self::Equipment => {
                matches!(item.category, 7..=11)
                    && !matches!(item.id, 8146 | 8147 | 8149..=8152)
                    && !(pal3a && matches!(item.id, 8159 | 82116))
            }
        }
    }

    fn art(self) -> (&'static str, &'static str) {
        match self {
            Self::Recovery => ("Prop/Resume", "恢复"),
            Self::Treasure => ("Prop/Treasure", "物品"),
            Self::Attack => ("Prop/Attack", "攻击"),
            Self::Material => ("Prop/Smelt", "冶炼"),
            Self::Antique => ("Prop/Ancient", "古董"),
            Self::Equipment => ("Equip/Cloth", "装备"),
        }
    }

    fn caption(self, pal3a: bool) -> &'static str {
        match (self, pal3a) {
            (Self::Recovery, false) => "Resume_word",
            (Self::Treasure, false) => "Treasure_word",
            (Self::Attack, false) => "Attack_word",
            (Self::Material, false) => "Smelt_word",
            (Self::Antique, _) => "Ancient_word",
            (Self::Equipment, false) => "Equip_word",
            (Self::Recovery, true) => "wz_hf",
            (Self::Treasure, true) => "wz_xb",
            (Self::Attack, true) => "wz_gj",
            (Self::Material, true) => "wz_hc",
            (Self::Equipment, true) => "wz_st",
        }
    }
}

pub(crate) struct DealRow<'a> {
    pub item: &'a ItemDefinition,
    pub owned: i32,
    pub price: i32,
    pub limit: i32,
    pub equipment_stock: bool,
}

pub(crate) struct DealEquipmentRole<'a> {
    pub role: usize,
    pub worn: [Option<&'a ItemDefinition>; 6],
}

impl DealEquipmentRole<'_> {
    fn compare(&self, candidate: &ItemDefinition, slot: usize, pal3a: bool) -> Option<[i32; 4]> {
        if !candidate.usable_by[self.role] {
            return None;
        }
        let worn = self.worn[slot];
        // The shop compares the signed GDB amounts, not recalculated combat stats.
        Some([3, 5, 4, 6].map(|index| {
            let amount = i32::from(candidate.amounts[index]);
            // Only PAL3's empty weapon slot hides penalties from the candidate.
            let empty_delta = if !pal3a && candidate.category == 11 {
                amount.max(0)
            } else {
                amount
            };
            worn.map_or(empty_delta, |item| amount - i32::from(item.amounts[index]))
        }))
    }
}

fn comparison_slots(category: u8) -> &'static [usize] {
    match category {
        7 => &[0],
        8 => &[1],
        9 => &[2],
        10 => &[3, 4],
        11 => &[5],
        _ => &[],
    }
}

pub(crate) struct DealView<'a> {
    pub rows: &'a [DealRow<'a>],
    pub party: &'a [DealEquipmentRole<'a>],
    pub selected: Option<u32>,
    pub quantity: i32,
    pub selling: bool,
    pub category: SaleCategory,
    pub can_bargain: bool,
    pub offer_floor: Option<i32>,
    pub offer_dialogue: Option<&'a str>,
    pub merchant: &'a str,
    pub money: i32,
    pub cart: Option<DealCartView<'a>>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum DealCartMode {
    #[default]
    Shop,
    Prompt(u32),
    Targets(u32),
    EquipUnavailable(u32),
}

pub(crate) struct DealCartView<'a> {
    pub lines: &'a [(u32, i32)],
    pub total: Option<i32>,
    pub mode: DealCartMode,
    pub equip_available: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DealAction {
    Select(u32),
    Trade(u32, i32),
    BuyQuantity {
        id: u32,
        quantity: i32,
        at_capacity: bool,
    },
    SellQuantity {
        id: u32,
        quantity: i32,
        at_boundary: bool,
    },
    Bargain(u32, i32),
    CloseOffer,
    AdvanceOfferDialogue,
    CartMode(DealCartMode),
    CartReduce(u32),
    CartEquip(usize, usize, u32),
    CartCheckout,
    CartCheckoutThenAdjust {
        id: u32,
        add: bool,
    },
    CartOffer,
    CartBargain(i32),
    CartCancel,
    SaleTab(SaleCategory),
    SwitchSide,
    CancelSelection,
    ExitSale,
    Leave,
}

fn sell_quantity(row: &DealRow<'_>, quantity: i32) -> DealAction {
    let quantity = quantity.clamp(0, row.limit);
    DealAction::SellQuantity {
        id: row.item.id,
        quantity,
        at_boundary: quantity == 0 || quantity == row.limit,
    }
}

fn buy_quantity(row: &DealRow<'_>, quantity: i32, add: bool) -> DealAction {
    DealAction::BuyQuantity {
        id: row.item.id,
        quantity,
        at_capacity: add && quantity == DealConfig::bag_capacity(row.owned),
    }
}

struct Layout {
    caption: [f64; 4],
    frame: [f64; 4],
    list_frame: [f64; 4],
    list: [f64; 4],
    rows: usize,
    stride: f64,
    yes: [f64; 4],
    no: [f64; 4],
    exit: [f64; 4],
    sale_tab: [f64; 4],
    sale_tab_pitch: f64,
    sale_caption: [f64; 4],
    item_info: [f64; 4],
}

impl Layout {
    fn new(pal3a: bool, selling: bool) -> Self {
        // PAL3 0x46df90/0x47161d; PAL3A 0x46f680/0x473417.
        if pal3a {
            Self {
                caption: [246., 0., 460., 128.],
                frame: [0., 0., 203., 600.],
                list_frame: [457., 0., 796., 418.],
                list: [466., 63., 759., 385.],
                rows: 14,
                stride: 23.,
                yes: [341., 561., 430., 586.],
                no: [538., 561., 627., 586.],
                exit: [736., 536., 800., 600.],
                sale_tab: [475., -2., 517., 48.],
                sale_tab_pitch: 65.,
                sale_caption: [430., 150., 448., 189.],
                item_info: [208., 122., 456., 540.],
            }
        } else {
            Self {
                caption: [266., 22., 482., 150.],
                frame: [0., 0., 206., 600.],
                list_frame: [454., 32., 790., 425.],
                list: [476., 81., 732., if selling { 357. } else { 380. }],
                rows: if selling { 12 } else { 13 },
                stride: 23.,
                yes: [300., 569., 390., 594.],
                no: [522., 569., 612., 594.],
                exit: [762., 550., 800., 598.],
                sale_tab: [472., 30., 514., 80.],
                sale_tab_pitch: 53.,
                sale_caption: [403., 159., 419., 191.],
                item_info: [218., 142., 450., 556.],
            }
        }
    }

    fn quantity_rects(&self, visible_row: usize, pal3a: bool, selling: bool) -> [[f64; 4]; 2] {
        // Runtime row-relative positions, not the vertical constructor placeholders.
        // PAL3 0x470669/0x478515; PAL3A 0x471948/0x47a000.
        let (dx, dy) = match (pal3a, selling) {
            (false, false) => (200., -4.),
            (false, true) => (162., -4.),
            (true, false) => (162., -5.),
            (true, true) => (160., -5.),
        };
        let x = self.list[0] + dx;
        let y = self.list[1] + visible_row as f64 * self.stride + dy;
        [[x, y, x + 24., y + 40.], [x + 44., y, x + 68., y + 40.]]
    }
}

struct Art {
    footer: Option<ComRc<ISprite>>,
    caption: [Option<ComRc<ISprite>>; 2],
    frame: Option<ComRc<ISprite>>,
    list_frame: Option<ComRc<ISprite>>,
    lower_panel: Option<ComRc<ISprite>>,
    property_word: Option<ComRc<ISprite>>,
    grid: [Option<ComRc<ISprite>>; 2],
    selected: Option<ComRc<ISprite>>,
    scroll: [Option<ComRc<ISprite>>; 7],
    scroll_header: Option<ComRc<ISprite>>,
    scroll_thumb_states: [Option<ComRc<ISprite>>; 2],
    add: ButtonArt,
    sub: ButtonArt,
    yes: ButtonArt,
    no: ButtonArt,
    exit: ButtonArt,
    sale_tabs: Vec<ButtonArt>,
    sale_captions: Vec<Option<ComRc<ISprite>>>,
    item_info: Option<ComRc<ISprite>>,
    comparison_heads: [Option<ComRc<ISprite>>; 5],
    comparison_arrows: [[Option<ComRc<ISprite>>; 2]; 4],
    equipment_words: [Option<ComRc<ISprite>>; 5],
    equip_targets: [Option<ComRc<ISprite>>; 5],
    offer_buttons: Option<[ButtonArt; 5]>,
    offer_entry: Option<ButtonArt>,
    offer_page: [Option<ComRc<ISprite>>; 2],
    equip_choice: [ButtonArt; 2],
    notice_frame: [Option<ComRc<ISprite>>; 9],
}

type ButtonArt = [Option<ComRc<ISprite>>; 4];

impl Art {
    fn load(atlas: &IPal3UiAtlas, sprites: &ISpriteService, pal3a: bool) -> Self {
        let load = |name: &str| {
            atlas
                .sprite(name)
                .or_else(|| sprites.load_sprite(&format!("/basedata/basedata/{name}")))
        };
        let common = |name| load(&format!("{COMMON}/{name}.tga"));
        let grid = common("Sale_Grid");
        let button = |dir: &str, name: &str, disabled: Option<&str>| {
            std::array::from_fn(|i| {
                if i < 3 {
                    load(&format!("{dir}/{name}{i}.tga"))
                } else {
                    disabled.and_then(|name| load(&format!("{dir}/{name}.tga")))
                }
            })
        };
        let dialog = "ui/GameMainUI/MUIDialog/Normal";
        Self {
            footer: load(FOOTER_ART[usize::from(pal3a)]),
            caption: [common("BuyFlag"), common("SaleFlag")],
            frame: common("Frame"),
            list_frame: load(if pal3a {
                "ui/GameMainUI/Communal/ListFrame.tga"
            } else {
                "ui/GameMainUI/Equip/ListFrame.tga"
            }),
            lower_panel: pal3a
                .then(|| load("ui/GameMainUI/Communal/TopFrame.tga"))
                .flatten(),
            property_word: load(if pal3a {
                "ui/GameMainUI/Communal/wz_wp.tga"
            } else {
                "ui/GameMainUI/Communal/Prop_word.tga"
            }),
            grid: [
                if pal3a {
                    grid.clone()
                } else {
                    common("Buy_Grid")
                },
                grid,
            ],
            selected: common("ListBoxSelPic"),
            scroll: [0, 4, 5, 6, 7, 8, 9].map(|i| load(&format!("{SCROLL}{i}.tga"))),
            scroll_header: pal3a
                .then(|| load("ui/GameMainUI/Communal/scrollhb.tga"))
                .flatten(),
            scroll_thumb_states: [1, 2]
                .map(|i| pal3a.then(|| load(&format!("{SCROLL}{i}.tga"))).flatten()),
            add: button(COMMON, "Add", Some("UnAdd")),
            sub: button(COMMON, "Sub", Some("UnSub")),
            yes: button(dialog, "Yes", Some("UnYes")),
            no: button(dialog, "No", Some("UnNo")),
            exit: button("ui/GameMainUI/Communal/StpCtl", "Exit", None),
            sale_tabs: SaleCategory::for_game(pal3a)
                .iter()
                .map(|category| {
                    let (name, _) = category.art();
                    button("ui/GameMainUI", name, None)
                })
                .collect(),
            sale_captions: SaleCategory::for_game(pal3a)
                .iter()
                .map(|category| {
                    load(&format!(
                        "ui/GameMainUI/Communal/{}.tga",
                        category.caption(pal3a)
                    ))
                })
                .collect(),
            item_info: load("ui/GameMainUI/Communal/Info.tga"),
            comparison_heads: std::array::from_fn(|role| {
                let base = if pal3a {
                    "ui/Assistant/Communal/RoleHead"
                } else {
                    "ui/GameMainUI/Communal/AttFrameHead"
                };
                load(&format!("{base}{role}.tga"))
            }),
            comparison_arrows: ["W", "S", "F", "Y"].map(|stat| {
                ["down", "up"]
                    .map(|direction| load(&format!("ui/Assistant/Equip/{stat}_{direction}.tga")))
            }),
            equipment_words: if pal3a {
                ["wz_fj", "wz_tb", "wz_jb", "wz_pd", "wz_wq"]
            } else {
                ["fj_word", "tb_word", "jb_word", "Adorn_word", "wq_word"]
            }
            .map(|word| load(&format!("ui/GameMainUI/Communal/{word}.tga"))),
            equip_targets: ["Cloth", "Hat", "Shoes", "Adorn", "Weapon"]
                .map(|slot| load(&format!("ui/Assistant/Equip/{slot}.tga"))),
            offer_buttons: (!pal3a).then(|| {
                std::array::from_fn(|tier| {
                    let tier = tier + 5;
                    let name = format!("bDK{tier}");
                    let disabled = format!("UnDK{tier}");
                    button("ui/Assistant/Equip", &name, Some(&disabled))
                })
            }),
            offer_entry: (!pal3a).then(|| button(COMMON, "bDicker", Some("UnDicker"))),
            notice_frame: std::array::from_fn(|i| load(&format!("ui/flex/Note{i}.tga"))),
            offer_page: std::array::from_fn(|index| {
                (!pal3a)
                    .then(|| load(&format!("ui/scene/page{index}.tga")))
                    .flatten()
            }),
            equip_choice: ["bEquipYes", "bEquipNo"]
                .map(|name| button("ui/Assistant/Equip", name, None)),
        }
    }
}

#[derive(Default)]
pub(super) struct DealWindow {
    art: Option<Art>,
    first: usize,
    held: Option<DealAction>,
    was_down: bool,
    scroll_drag: bool,
    scroll_grab_offset: f64,
    notice_timer: Option<(i32, bool)>,
    target_pulse: Option<(u32, u8, bool)>,
    pal3a_slot_pulses: [[Option<(u8, bool)>; 6]; 5],
}

impl DealWindow {
    pub fn reset(&mut self) {
        self.first = 0;
        self.held = None;
        self.scroll_drag = false;
        self.notice_timer = None;
        self.target_pulse = None;
        self.pal3a_slot_pulses = Default::default();
    }

    pub fn prepare(&mut self, atlas: &IPal3UiAtlas, sprites: &ISpriteService, pal3a: bool) {
        self.art
            .get_or_insert_with(|| Art::load(atlas, sprites, pal3a));
    }

    pub fn paint(
        &mut self,
        ui: &ComRc<IUiHost>,
        game: &ComRc<IPal3MenuState>,
        view: DealView<'_>,
        keys: BrowserKeys,
    ) -> Option<DealAction> {
        let c = Canvas::fitted(ui, None)?;
        let pal3a = game.is_pal3a();
        let layout = Layout::new(pal3a, view.selling);
        let art = self
            .art
            .as_ref()
            .expect("Deal art must be prepared before painting");
        let down = ui.mouse_down(0);
        let p = Pointer {
            x: (f64::from(ui.mouse_pos_x()) - c.x) / c.scale,
            y: (f64::from(ui.mouse_pos_y()) - c.y) / c.scale,
            press: ui.mouse_clicked(0),
            release: self.was_down && !down,
            down,
        };
        self.was_down = down;
        let released = if p.release { self.held.take() } else { None };
        if p.press {
            self.held = None;
        }
        let held = &mut self.held;
        let mut action = None;
        let mode = view
            .cart
            .as_ref()
            .map_or(DealCartMode::Shop, |cart| cart.mode);
        let notice = matches!(mode, DealCartMode::EquipUnavailable(_));
        if !notice {
            self.notice_timer = None;
        }
        if !matches!(mode, DealCartMode::Targets(_)) {
            self.target_pulse = None;
        }
        let mut target = |rect: [f64; 4], intent| {
            let over = hit(p, rect);
            if over && p.press {
                *held = Some(intent);
            }
            if over && released == Some(intent) {
                action = Some(intent);
            }
            over
        };
        if !pal3a && let Some(text) = view.offer_dialogue {
            // PAL3 0x45e309/0x45e3ab: message hit box and continuation sprite.
            const PANEL: [f64; 4] = [489., 447., 745., 547.];
            const PAGE: [f64; 4] = [709., 511., 733., 543.];
            c.fill([0., 0., 800., 600.], [0.02, 0.035, 0.04, 0.92]);
            paint_footer(&c, art.footer.as_ref(), pal3a);
            c.fill(PANEL, [0.17, 0.24, 0.17, 0.96]);
            let lines = wrap_description(text, 28);
            let height = (78. / lines.len().max(1) as f64).min(16.);
            for (index, line) in lines.iter().enumerate() {
                c.text(
                    500.,
                    453. + index as f64 * height,
                    height,
                    [0.94, 0.92, 0.82, 1.],
                    line,
                );
            }
            let frame = (ui.time_milliseconds() / 500) as usize % art.offer_page.len();
            if let Some(sprite) = art.offer_page[frame].as_ref() {
                c.sprite(Some(sprite), PAGE);
            } else {
                c.menu_text(PAGE[0], PAGE[1], "▼", true);
            }
            target(PANEL, DealAction::AdvanceOfferDialogue);
            return if keys.confirm || keys.space {
                Some(DealAction::AdvanceOfferDialogue)
            } else {
                action
            };
        }
        if let (Some(floor), Some(buttons), Some(cart)) = (
            view.offer_floor,
            art.offer_buttons.as_ref(),
            view.cart.as_ref().filter(|cart| !cart.lines.is_empty()),
        ) {
            c.fill([0., 0., 800., 600.], [0.02, 0.035, 0.04, 0.92]);
            paint_footer(&c, art.footer.as_ref(), pal3a);
            c.menu_text(492., 365., "购物清单", true);
            let total = cart.total;
            if let Some(total) = total {
                c.menu_text(492., 397., &format!("合计 {total}"), true);
            }
            for (tier, art) in buttons.iter().enumerate() {
                let (x, y) = if tier < 3 {
                    (492. + tier as f64 * 84., 439.)
                } else {
                    (492. + (tier - 3) as f64 * 84., 491.)
                };
                let rect = [x, y, x + 84., y + 50.];
                let tier = tier as i32;
                let enabled = tier >= floor
                    && total
                        .and_then(|total| DealConfig::discounted_price(total, tier))
                        .is_some_and(|price| price > 0);
                let over = enabled && target(rect, DealAction::CartBargain(tier));
                paint_skinned_button(
                    &c,
                    art,
                    rect,
                    &format!("{}折", tier + 5),
                    over,
                    p.down,
                    enabled,
                );
            }
            let over = target(layout.no, DealAction::CloseOffer);
            paint_skinned_button(&c, &art.no, layout.no, "取消", over, p.down, true);
            return if ui.mouse_clicked(1) {
                Some(DealAction::CloseOffer)
            } else {
                action
            };
        }
        let modal_item = match mode {
            DealCartMode::Prompt(id)
            | DealCartMode::Targets(id)
            | DealCartMode::EquipUnavailable(id) => Some(id),
            _ => None,
        };
        let notice_dismiss = p.press
            || keys.confirm
            || keys.space
            || keys.cancel
            || keys.tab
            || keys.up
            || keys.down
            || keys.left
            || keys.right
            || (pal3a && (keys.page_up || keys.page_down || ui.mouse_clicked(1)));
        let keys = if modal_item.is_some() {
            self.scroll_drag = false;
            BrowserKeys::default()
        } else {
            keys
        };
        let shop_hit = |rect| modal_item.is_none() && hit(p, rect);
        let mut shop_target = |rect, intent| modal_item.is_none() && target(rect, intent);
        let [left, top, right, bottom] = layout.list;
        let max_first = view.rows.len().saturating_sub(layout.rows);
        self.first = self.first.min(max_first);
        let mut cursor = modal_item
            .or(view.selected)
            .and_then(|id| view.rows.iter().position(|row| row.item.id == id));
        let previous = cursor;
        let equipment_buy = !view.selling
            && view.cart.is_some()
            && cursor.is_some_and(|index| view.rows[index].equipment_stock);
        let property_buy =
            !view.selling && cursor.is_some_and(|index| !view.rows[index].equipment_stock);
        let (buy_add, buy_sub) = if pal3a {
            (keys.right, keys.left)
        } else {
            (keys.page_up, keys.page_down)
        };
        let equipment_quantity_key = equipment_buy && (buy_add || buy_sub);
        let property_quantity_key = property_buy && (buy_add || buy_sub);
        let property_confirm = property_buy && (keys.confirm || (pal3a && keys.space));
        let (sale_confirm, sale_delta) = if !view.selling {
            (false, None)
        } else if pal3a {
            // Space, Right, Left, Tab. Enter remains a host shortcut.
            if keys.space {
                (true, None)
            } else if keys.right {
                (false, Some(1))
            } else if keys.left {
                (false, Some(-1))
            } else {
                (keys.confirm && !keys.tab, None)
            }
        } else {
            (
                keys.confirm,
                if keys.page_up {
                    Some(1)
                } else if keys.page_down {
                    Some(-1)
                } else {
                    None
                },
            )
        };
        let sale_quantity_key = sale_delta.is_some();
        let keys = if sale_confirm || sale_quantity_key || property_confirm || property_quantity_key
        {
            BrowserKeys::default()
        } else if equipment_quantity_key && !pal3a {
            BrowserKeys {
                page_up: false,
                page_down: false,
                ..keys
            }
        } else {
            keys
        };
        let tabs = SaleCategory::for_game(pal3a);
        let keyboard_tab = if view.selling
            && (if pal3a {
                keys.tab
            } else {
                keys.left || keys.right
            }) {
            let current = tabs
                .iter()
                .position(|&category| category == view.category)
                .unwrap_or(0);
            let next = if pal3a {
                (current + 1) % tabs.len()
            } else if keys.left {
                current.saturating_sub(1)
            } else {
                (current + 1).min(tabs.len() - 1)
            };
            (next != current).then_some(DealAction::SaleTab(tabs[next]))
        } else {
            None
        };
        if !view.rows.is_empty() {
            if keys.up || keys.down {
                cursor = Some(cursor.map_or(self.first, |index| {
                    if keys.up {
                        index.saturating_sub(1)
                    } else {
                        (index + 1).min(view.rows.len() - 1)
                    }
                }));
            }
            if keys.page_up || keys.page_down {
                self.first = if keys.page_up {
                    self.first.saturating_sub(layout.rows)
                } else {
                    (self.first + layout.rows).min(max_first)
                };
            } else if (keys.up || keys.down)
                && let Some(index) = cursor
            {
                self.first = self
                    .first
                    .min(index)
                    .max((index + 1).saturating_sub(layout.rows));
            } else if shop_hit([left, top, right + 26., bottom]) {
                let wheel = ui.mouse_wheel();
                if wheel.is_finite() {
                    self.first = self
                        .first
                        .saturating_add_signed(-(wheel.round() as isize).clamp(-100, 100))
                        .min(max_first);
                }
            }
        }
        let (up, lower, thumb_x, thumb_width, thumb_height, thumb_inset) = if pal3a {
            // Both Buy panes and Sell use the same arrow rects and inset the thumb travel.
            (
                [768., 80., 790., 106.],
                [768., 346., 790., 372.],
                768.,
                32.,
                32.,
                31.,
            )
        } else {
            let up_top = if view.selling {
                (layout.list_frame[1] + 23.).max(layout.sale_tab[3])
            } else {
                layout.list_frame[1] + 23.
            };
            (
                [738., up_top, 760., up_top + 26.],
                [738., bottom - 26., 760., bottom],
                736.,
                26.,
                28.,
                0.,
            )
        };
        let track = [up[0], up[3], if pal3a { 800. } else { up[2] }, lower[1]];
        let thumb_top = track[1] + thumb_inset;
        let thumb_travel = track[3] - thumb_top - thumb_inset - thumb_height;
        let thumb_y = |first| {
            if max_first == 0 {
                thumb_top
            } else {
                thumb_top + thumb_travel * first as f64 / max_first as f64
            }
        };
        let over_up = shop_hit(up);
        let over_lower = shop_hit(lower);
        if !p.down {
            self.scroll_drag = false;
        }
        let visible_quantity = |first| {
            cursor
                .and_then(|index| index.checked_sub(first))
                .filter(|&row| row < layout.rows)
                .map(|row| layout.quantity_rects(row, pal3a, view.selling))
        };
        let hits_quantity = |rects: [[f64; 4]; 2]| rects.into_iter().any(shop_hit);
        if modal_item.is_none() && p.press {
            let over_quantity = visible_quantity(self.first).is_some_and(hits_quantity);
            let y = thumb_y(self.first);
            self.scroll_drag = false;
            if !over_quantity && over_up {
                self.first = self.first.saturating_sub(1);
            } else if !over_quantity && over_lower {
                self.first = (self.first + 1).min(max_first);
            } else if !over_quantity && shop_hit(track) {
                if !pal3a {
                    self.scroll_drag = true;
                    self.scroll_grab_offset = thumb_height / 2.;
                } else if max_first > 0 {
                    if p.y < y {
                        self.first = self.first.saturating_sub(1);
                    } else if p.y >= y + thumb_height {
                        self.first = (self.first + 1).min(max_first);
                    } else {
                        self.scroll_drag = true;
                        self.scroll_grab_offset = p.y - y;
                    }
                }
            }
        }
        let dragged_y = (p.down && self.scroll_drag).then(|| {
            let position =
                ((p.y - thumb_top - self.scroll_grab_offset) / thumb_travel).clamp(0., 1.);
            self.first = (position * max_first as f64).round() as usize;
            thumb_top + position * thumb_travel
        });

        c.fill([0., 0., 800., 600.], [0.02, 0.035, 0.04, 0.72]);
        let side = usize::from(view.selling);
        sprite_or_fill(&c, art.frame.as_ref(), layout.frame);
        paint_footer(&c, art.footer.as_ref(), pal3a);
        c.sprite(art.list_frame.as_ref(), layout.list_frame);
        c.sprite(art.lower_panel.as_ref(), [460., 418., 793., 540.]);
        c.sprite(art.scroll_header.as_ref(), [762., 23., 792., 64.]);
        if view.selling {
            for (index, (&category, sprites)) in tabs.iter().zip(&art.sale_tabs).enumerate() {
                let offset = index as f64 * layout.sale_tab_pitch;
                let [left, top, right, bottom] = layout.sale_tab;
                let rect = [left + offset, top, right + offset, bottom];
                let selected = category == view.category;
                let over = shop_target(rect, DealAction::SaleTab(category));
                let (_, label) = category.art();
                paint_skinned_button(&c, sprites, rect, label, over || selected, selected, true);
            }
        }
        let [x, y, _, _] = layout.caption;
        if let Some(caption) = &art.caption[side] {
            c.sprite(Some(caption), layout.caption);
        } else {
            c.menu_text(x, y + 23., if view.selling { "出售" } else { "购买" }, true);
        }
        let quantity_rects = visible_quantity(self.first);
        let over_quantity = quantity_rects.is_some_and(hits_quantity);
        let staged = |id| {
            view.cart
                .as_ref()
                .and_then(|cart| cart.lines.iter().find(|&&(item, _)| item == id))
                .map_or(0, |&(_, count)| count)
        };
        let ink = if art.grid[side].is_some() {
            [0.047, 0.122, 0., 1.]
        } else {
            [0.94, 0.94, 0.8, 1.]
        };
        for offset in 0..layout.rows {
            let index = self.first + offset;
            let y = top + offset as f64 * layout.stride;
            let rect = [left, y, right, y + layout.stride];
            sprite_or_fill(&c, art.grid[side].as_ref(), rect);
            if let Some(row) = view.rows.get(index) {
                let over = !over_quantity && shop_target(rect, DealAction::Select(row.item.id));
                if cursor == Some(index) {
                    if let Some(selected) = &art.selected {
                        c.sprite(Some(selected), rect);
                    } else {
                        c.fill(rect, [0.27, 0.36, 0.23, 0.95]);
                    }
                } else if over {
                    c.fill(rect, [0.5, 0.6, 0.4, 0.18]);
                }
                let price_x = if cursor == Some(index) {
                    quantity_rects.map_or(right - 102., |rects| rects[0][0] - 54.)
                } else {
                    right - 102.
                };
                c.clip([left + 5., y, price_x - 2., y + layout.stride], |c| {
                    c.text(left + 6., y + 4., 16., ink, &row.item.name);
                });
                c.text(price_x, y + 4., 16., ink, &row.price.to_string());
                if cursor != Some(index) {
                    let count = if row.equipment_stock {
                        staged(row.item.id)
                    } else {
                        row.owned
                    };
                    c.text(right - 37., y + 4., 16., ink, &format!("×{count}"));
                }
            }
        }
        if view.rows.is_empty() {
            c.text(left + 8., top + 5., 16., ink, "没有可交易的物品");
        }
        let state = |over| if over && p.down { 2 } else { usize::from(over) };
        sprite_or_fill(&c, art.scroll[1 + state(over_up)].as_ref(), up);
        sprite_or_fill(&c, art.scroll[4 + state(over_lower)].as_ref(), lower);
        if !pal3a || max_first > 0 {
            let y = dragged_y
                .filter(|_| pal3a)
                .unwrap_or_else(|| thumb_y(self.first));
            let rect = [thumb_x, y, thumb_x + thumb_width, y + thumb_height];
            let thumb = if pal3a && p.down && self.scroll_drag {
                art.scroll_thumb_states[1].as_ref()
            } else if pal3a && shop_hit(rect) {
                art.scroll_thumb_states[0].as_ref()
            } else {
                None
            };
            sprite_or_fill(&c, thumb.or(art.scroll[0].as_ref()), rect);
        }
        let row = cursor.and_then(|index| view.rows.get(index));
        let equipment_footer = view.cart.as_ref().filter(|cart| {
            !view.selling
                && (!cart.lines.is_empty()
                    || row.map_or_else(
                        || view.rows.iter().any(|row| row.equipment_stock),
                        |row| row.equipment_stock,
                    ))
        });
        let equipment = row
            .filter(|_| !view.selling)
            .filter(|row| !comparison_slots(row.item.category).is_empty());
        let mut trade = None;
        c.sprite(art.item_info.as_ref(), layout.item_info);
        if let Some(cart) = equipment_footer {
            let y = if pal3a { 387. } else { 392. };
            let wallet_x = if pal3a { 481. } else { 478. };
            c.menu_text(wallet_x, y, &format!("持有 {}", view.money), true);
            if let Some(total) = cart.total {
                c.menu_text(638., y, &format!("累计 {total}"), true);
            }
            c.menu_text(left, 422., view.merchant, true);
        } else if equipment.is_some() {
            let y = if pal3a { 387. } else { 392. };
            c.menu_text(478., y, view.merchant, true);
            c.menu_text(638., y, &format!("金钱 {}", view.money), true);
        } else {
            c.menu_text(22., 37., view.merchant, true);
            c.menu_text(22., 72., &format!("金钱 {}", view.money), true);
        }
        if let Some(row) = row {
            let texture = game.inner::<Pal3MenuState>().shop_item_preview_texture(
                row.item.id as i32,
                view.selling,
                row.equipment_stock,
            );
            if texture != 0 {
                c.image(texture, [0., 0., 800., 600.], [0., 0., 1., 1.]);
            }
            c.menu_text(228., 369., &row.item.name, true);
            for (i, line) in wrap_description(&row.item.description, 24)
                .iter()
                .take(6)
                .enumerate()
            {
                c.text(
                    228.,
                    397. + i as f64 * 20.,
                    16.,
                    [0.93, 0.93, 0.8, 1.],
                    line,
                );
            }
            let quantity = if cursor == previous { view.quantity } else { 1 };
            let minimum = if view.selling { 0 } else { 1 };
            let quantity = quantity.clamp(minimum, row.limit.max(minimum));
            let total = row.price.checked_mul(quantity);
            let stage = row.equipment_stock && view.cart.is_some();
            let enabled = quantity > 0
                && row.limit > 0
                && total.is_some_and(|total| stage || view.selling || total <= view.money);
            if enabled && !stage {
                trade = Some(DealAction::Trade(row.item.id, quantity));
            }
            if !stage {
                // Mixed merchant stock shares one list in Yaobow. Keep property actions
                // separate while the equipment draft owns the native footer.
                let (yes, no) = if equipment_footer.is_some() {
                    ([22., 525., 112., 550.], [121., 525., 211., 550.])
                } else {
                    (layout.yes, layout.no)
                };
                let over = trade.is_some_and(|intent| shop_target(yes, intent));
                paint_skinned_button(&c, &art.yes, yes, "确定", over, p.down, enabled);
                let over = shop_target(no, DealAction::CancelSelection);
                paint_skinned_button(&c, &art.no, no, "取消", over, p.down, true);
            }
            let count = if stage { staged(row.item.id) } else { quantity };
            if let Some(rects) = quantity_rects {
                for (rect, (delta, label, art)) in rects
                    .into_iter()
                    .zip([(-1, "-", &art.sub), (1, "+", &art.add)])
                {
                    let next = count + delta;
                    let (intent, enabled) = if stage {
                        if delta < 0 {
                            (DealAction::CartReduce(row.item.id), count > 0)
                        } else {
                            (DealAction::Trade(row.item.id, 1), row.limit > 0)
                        }
                    } else if view.selling {
                        (sell_quantity(row, next), (0..=row.limit).contains(&next))
                    } else {
                        (
                            buy_quantity(row, next, delta > 0),
                            (1..=row.limit).contains(&next),
                        )
                    };
                    let over = enabled && shop_target(rect, intent);
                    paint_skinned_button(&c, art, rect, label, over, p.down, enabled);
                }
                c.text(
                    rects[0][2] + 1.,
                    rects[0][1] + 9.,
                    16.,
                    ink,
                    &count.to_string(),
                );
            }
            if let Some(total) = total.filter(|_| !stage) {
                c.menu_text(
                    left,
                    441.,
                    &format!("×{count}  持有 {}  合计 {total}", row.owned),
                    true,
                );
            }
            if !view.selling
                && view.can_bargain
                && !(row.equipment_stock && art.offer_buttons.is_some())
                && row.owned < 99
                && quantity == 1
            {
                c.menu_text(left, 481., "讨价还价", true);
                for discount in 0..5 {
                    let x = left + f64::from(discount) * 55.;
                    let rect = [x, 505., x + 51., 535.];
                    let over = shop_target(rect, DealAction::Bargain(row.item.id, discount));
                    paint_button(&c, rect, &format!("{}折", discount + 5), over, true);
                }
            }
        }
        if let Some(cart) = equipment_footer {
            let has_lines = !cart.lines.is_empty();
            if has_lines && row.is_none_or(|row| row.equipment_stock) {
                trade = Some(DealAction::CartCheckout);
            }
            let over = has_lines && shop_target(layout.yes, DealAction::CartCheckout);
            paint_skinned_button(&c, &art.yes, layout.yes, "结账", over, p.down, has_lines);
            let over = has_lines && shop_target(layout.no, DealAction::CartCancel);
            paint_skinned_button(&c, &art.no, layout.no, "取消", over, p.down, has_lines);
            if view.can_bargain
                && let Some(skin) = art.offer_entry.as_ref()
            {
                let rect = [456., 569., 546., 594.];
                let enabled = cart.total.is_some_and(|total| total >= 2);
                let over = enabled && shop_target(rect, DealAction::CartOffer);
                paint_skinned_button(&c, skin, rect, "讨价还价", over, p.down, enabled);
            }
        }
        if view.selling
            && let Some(index) = tabs.iter().position(|&category| category == view.category)
        {
            c.sprite(art.sale_captions[index].as_ref(), layout.sale_caption);
        }
        let buy_word = if pal3a {
            layout.sale_caption
        } else {
            [404., 158., 420., 190.]
        };
        if let Some(row) = equipment {
            let word = art.equipment_words[usize::from(row.item.category - 7)].as_ref();
            c.sprite(word, buy_word);
            c.clip([0., 0., 800., 600.], |c| {
                paint_equipment_comparison(c, art, pal3a, row.item, view.party);
            });
        } else if !view.selling && row.is_some() {
            c.sprite(art.property_word.as_ref(), buy_word);
        }
        let switch = if equipment.is_some() {
            [230., 531., 365., 558.]
        } else {
            [22., 476., 168., 512.]
        };
        let over = shop_target(switch, DealAction::SwitchSide);
        paint_button(
            &c,
            switch,
            if view.selling {
                "返回购买"
            } else {
                "出售物品"
            },
            over,
            true,
        );
        let exit = if view.selling {
            DealAction::ExitSale
        } else {
            DealAction::Leave
        };
        let over = shop_target(layout.exit, exit);
        paint_skinned_button(&c, &art.exit, layout.exit, "离开", over, p.down, true);
        let mut equip_target_action = None;
        if pal3a && let Some(row) = equipment {
            let targets = matches!(mode, DealCartMode::Targets(id) if id == row.item.id);
            let available = view.cart.as_ref().is_some_and(|cart| cart.equip_available);
            let step = 700. * ui.delta_time().max(0.);
            for (index, member) in view.party.iter().enumerate() {
                if !row.item.usable_by[member.role] {
                    continue;
                }
                let Some(portrait) = equipment_portrait(true, index) else {
                    continue;
                };
                for &slot in comparison_slots(row.item.category) {
                    let rect = equip_target_rect(true, slot, portrait);
                    if rect[1] >= 600. {
                        continue;
                    }
                    let active = targets
                        && available
                        && member.worn[slot].is_none_or(|item| item.id != row.item.id);
                    let pulse = &mut self.pal3a_slot_pulses[member.role][slot];
                    let alpha = slot_pulse_alpha(pulse, active, step);
                    let over = active && hit(p, rect);
                    paint_equip_icon(&c, art, row.item.category, rect, alpha, over);
                    if over && p.press {
                        equip_target_action =
                            Some(DealAction::CartEquip(member.role, slot, row.item.id));
                    }
                }
            }
        }
        if let DealCartMode::EquipUnavailable(_) = mode {
            let now = ui.time_milliseconds();
            let (shown, armed) = self.notice_timer.get_or_insert((now, false));
            if *armed && notice_dismiss {
                self.notice_timer = None;
                return Some(DealAction::CartMode(DealCartMode::Shop));
            }
            let age = now.wrapping_sub(*shown);
            let show_text = !pal3a || *armed;
            *armed |= age > 600;
            let frame = [300., 200., 500., 300.];
            let frame = if pal3a {
                opening_note_panel(frame, age.max(0) as f32 / 1000.).0
            } else {
                frame
            };
            super::status::paint_flex_frame(&c, &art.notice_frame, frame.map(f64::from));
            // Lang279, preceded by a blank line and four spaces in the native dialog.
            if show_text {
                let color = if pal3a {
                    [1.; 4]
                } else {
                    [1., 251. / 255., 31. / 255., 1.]
                };
                c.text(322., 224., 18., color, EQUIP_UNAVAILABLE_TEXT);
            }
            return None;
        }
        if let DealCartMode::Targets(id) = mode {
            if pal3a {
                return if ui.mouse_clicked(1) {
                    Some(DealAction::CartMode(DealCartMode::Shop))
                } else {
                    equip_target_action
                };
            }
            let (_, alpha, rising) = self
                .target_pulse
                .filter(|&(item, _, _)| item == id)
                .unwrap_or((id, 255, false));
            let (next, rising) = advance_target_pulse(alpha, rising, 8.);
            self.target_pulse = Some((id, next, rising));
            if let Some(row) = row
                && view.cart.as_ref().is_some_and(|cart| cart.equip_available)
            {
                let slots = comparison_slots(row.item.category);
                for (i, member) in view.party.iter().enumerate() {
                    if !row.item.usable_by[member.role] {
                        continue;
                    }
                    let Some(portrait) = equipment_portrait(pal3a, i) else {
                        continue;
                    };
                    for &slot in slots {
                        if member.worn[slot].is_some_and(|item| item.id == id) {
                            continue;
                        }
                        let rect = equip_target_rect(pal3a, slot, portrait);
                        if rect[1] >= 600. {
                            continue;
                        }
                        let over = hit(p, rect);
                        paint_equip_icon(&c, art, row.item.category, rect, alpha, over);
                        if p.press && over {
                            action = Some(DealAction::CartEquip(member.role, slot, id));
                        }
                    }
                }
            }
            return if ui.mouse_clicked(1) {
                Some(DealAction::CartMode(DealCartMode::Shop))
            } else {
                action
            };
        }
        if let DealCartMode::Prompt(id) = mode {
            if let Some(row) = row {
                // PAL3 0x45e8da; PAL3A 0x466451: buttons on the equipment Buy pane.
                let rects = if pal3a {
                    [[498., 473., 582., 523.], [668., 473., 752., 523.]]
                } else {
                    [[511., 492., 595., 542.], [635., 492., 719., 542.]]
                };
                let slots = comparison_slots(row.item.category);
                let compatible = || {
                    view.party
                        .iter()
                        .filter(|member| row.item.usable_by[member.role])
                };
                let equip_available = view.cart.as_ref().is_some_and(|cart| cart.equip_available);
                let no_compatible = compatible().next().is_none();
                let can_equip = equip_available
                    && compatible().any(|member| {
                        slots
                            .iter()
                            .any(|&slot| member.worn[slot].is_none_or(|item| item.id != id))
                    });
                let mut equip = DealAction::CartMode(if no_compatible {
                    DealCartMode::EquipUnavailable(id)
                } else {
                    DealCartMode::Targets(id)
                });
                // Both games stage directly for a sole compatible role and a single slot.
                if let [slot] = slots {
                    let mut roles = compatible();
                    if let (Some(member), None) = (roles.next(), roles.next()) {
                        equip = DealAction::CartEquip(member.role, *slot, id);
                    }
                }
                for (index, (rect, (label, intent, enabled))) in rects
                    .into_iter()
                    .zip([
                        (
                            "装备",
                            equip,
                            can_equip || (equip_available && no_compatible),
                        ),
                        ("不装备", DealAction::CartMode(DealCartMode::Shop), true),
                    ])
                    .enumerate()
                {
                    let over = enabled && target(rect, intent);
                    paint_skinned_button(
                        &c,
                        &art.equip_choice[index],
                        rect,
                        label,
                        over,
                        p.down,
                        enabled,
                    );
                }
            }
            return if ui.mouse_clicked(1) {
                Some(DealAction::CartMode(DealCartMode::Shop))
            } else {
                action
            };
        }
        if sale_confirm && (pal3a || trade.is_some()) {
            return trade;
        }
        if let Some(delta) = sale_delta {
            return previous.map(|index| {
                let row = &view.rows[index];
                sell_quantity(row, view.quantity.clamp(0, row.limit).saturating_add(delta))
            });
        }
        if property_confirm && (pal3a || trade.is_some()) {
            return trade;
        }
        if property_quantity_key {
            return previous.and_then(|index| {
                let row = &view.rows[index];
                let limit = row.limit.max(1);
                let count = view.quantity.clamp(1, limit);
                let next = count
                    .saturating_add(if buy_add { 1 } else { -1 })
                    .clamp(1, limit);
                (next != count).then(|| buy_quantity(row, next, buy_add))
            });
        }
        if ui.mouse_clicked(1) && view.selected.is_some() {
            return Some(DealAction::CancelSelection);
        }
        keyboard_tab.or(action).or_else(|| {
            // PAL3A dispatches at most one equipment Buy key: Space, Right, then Left.
            if pal3a && equipment_buy && keys.space {
                return view
                    .cart
                    .as_ref()
                    .filter(|cart| !cart.lines.is_empty())
                    .map(|_| DealAction::CartCheckout);
            }
            if let Some(row) = previous
                .and_then(|index| view.rows.get(index))
                .filter(|_| equipment_quantity_key)
            {
                if !pal3a
                    && keys.confirm
                    && view
                        .cart
                        .as_ref()
                        .is_some_and(|cart| !cart.lines.is_empty())
                {
                    return Some(DealAction::CartCheckoutThenAdjust {
                        id: row.item.id,
                        add: buy_add,
                    });
                }
                return if buy_add {
                    Some(DealAction::Trade(row.item.id, 1))
                } else {
                    Some(DealAction::CartReduce(row.item.id))
                };
            }
            if cursor != previous {
                row.map(|row| DealAction::Select(row.item.id))
            } else if keys.confirm {
                trade
            } else {
                None
            }
        })
    }
}

fn paint_footer(c: &Canvas, sprite: Option<&ComRc<ISprite>>, pal3a: bool) {
    let Some(sprite) = sprite else { return };
    const TILE: usize = 30;
    const RIGHT_CAP: usize = 800 - TILE;
    let (top, bottom, inset) = if pal3a {
        (547., 600., 0.)
    } else {
        (564., 599., 0.5)
    };
    let u0 = f64::from(sprite.u0());
    let v0 = f64::from(sprite.v0());
    let tile_u = (f64::from(sprite.u1()) - u0) * TILE as f64 / f64::from(sprite.width().max(1));
    let v1 = v0
        + (f64::from(sprite.v1()) - v0)
            * ((bottom - top - inset) / f64::from(sprite.height().max(1))).min(1.);
    let draw = |x: usize, part: usize| {
        let u = u0 + part as f64 * tile_u;
        c.sprite_uv(
            sprite,
            [x as f64, top, (x + TILE) as f64, bottom],
            [u, v0, u + tile_u, v1],
        );
    };
    draw(0, 0);
    for x in (TILE..RIGHT_CAP).step_by(TILE) {
        draw(x, 1);
    }
    // The final repeat can extend under the right cap, which is painted last.
    draw(RIGHT_CAP, 2);
}

fn advance_target_pulse(alpha: u8, rising: bool, step: f32) -> (u8, bool) {
    let alpha = f32::from(alpha);
    if rising {
        let next = (alpha + step).min(255.) as u8;
        (next, next != 255)
    } else {
        let next = (alpha - step).max(6.) as u8;
        (next, next == 6)
    }
}

fn slot_pulse_alpha(pulse: &mut Option<(u8, bool)>, active: bool, step: f32) -> u8 {
    if active {
        pulse.get_or_insert((255, false));
    }
    let Some((alpha, rising)) = *pulse else {
        return 255;
    };
    let next = advance_target_pulse(alpha, rising, step);
    // A stop finishes the current cycle, including the descent if still fading out.
    *pulse = (active || !rising || next.0 != 255).then_some(next);
    alpha
}

fn paint_equip_icon(c: &Canvas, art: &Art, category: u8, rect: [f64; 4], alpha: u8, over: bool) {
    if let Some(sprite) = &art.equip_targets[usize::from(category - 7)] {
        if alpha == 255 {
            c.sprite(Some(sprite), rect);
        } else {
            c.sprite_uv_tinted(
                sprite,
                rect,
                [sprite.u0(), sprite.v0(), sprite.u1(), sprite.v1()].map(f64::from),
                [1., 1., 1., f64::from(alpha) / 255.],
            );
        }
    } else {
        paint_button(c, rect, "", over, true);
    }
}

#[test]
fn pal3a_target_pulse_uses_elapsed_time_and_reverses_at_both_bounds() {
    let (alpha, rising) = advance_target_pulse(255, false, 700. * 0.025);
    assert_eq!((alpha, rising), (237, false));
    let (alpha, rising) = advance_target_pulse(alpha, rising, 700. * 0.5);
    assert_eq!((alpha, rising), (6, true));
    let (alpha, rising) = advance_target_pulse(alpha, rising, 700. * 0.025);
    assert_eq!((alpha, rising), (23, true));
    assert_eq!(
        advance_target_pulse(alpha, rising, 700. * 0.5),
        (255, false)
    );
}

fn equipment_portrait(pal3a: bool, index: usize) -> Option<[f64; 4]> {
    let (left, top, width, height, pitch) = if pal3a {
        (57., 9., 88., 128., 146.)
    } else {
        (68., 32., 65., 86., 150.)
    };
    // Both titles use a four-row pitch even when visiting a fifth present role.
    let y = top + index as f64 * pitch;
    (y < 600.).then_some([left, y, left + width, y + height])
}

fn equip_target_rect(pal3a: bool, slot: usize, [left, top, right, _]: [f64; 4]) -> [f64; 4] {
    // PAL3 0x45ea12..0x45eb2f; PAL3A 0x46669e..0x466798.
    let y = top + 36.;
    if matches!(slot, 1 | 2 | 4) {
        let x = right + if pal3a { 8. } else { 18. };
        [x, y, x + 22., y + 30.]
    } else {
        [left - 24., y, left, y + 30.]
    }
}

fn paint_equipment_comparison(
    c: &Canvas,
    art: &Art,
    pal3a: bool,
    candidate: &ItemDefinition,
    party: &[DealEquipmentRole<'_>],
) {
    for (index, member) in party.iter().enumerate() {
        let Some(rect) = equipment_portrait(pal3a, index) else {
            continue;
        };
        let [_, y, right, _] = rect;
        c.sprite(art.comparison_heads[member.role].as_ref(), rect);
        let slots = comparison_slots(candidate.category);
        for (index, &slot) in slots.iter().enumerate() {
            let Some(changes) = member.compare(candidate, slot, pal3a) else {
                continue;
            };
            let accessory = slots.len() == 2;
            let x = if accessory && index == 0 {
                3.
            } else {
                right + 2.
            };
            let color = [0.96, 0.94, 0.83, 1.];
            if accessory {
                c.text(x, y, 13., color, ["饰品一", "饰品二"][index]);
            }
            let (width, height, size, offset) = if accessory {
                (17., 15., 11., 16.)
            } else {
                (24., 18., 15., 0.)
            };
            for (i, (amount, label)) in changes
                .into_iter()
                .zip(["武", "速", "防", "运"])
                .enumerate()
            {
                if amount == 0 {
                    continue;
                }
                let y = y + offset + i as f64 * height;
                let sprite = art.comparison_arrows[i][usize::from(amount > 0)].as_ref();
                if let Some(sprite) = sprite {
                    c.sprite(Some(sprite), [x, y, x + width, y + height]);
                } else {
                    c.text(x, y, size, color, label);
                }
                c.text(x + width + 1., y, size, color, &format!("{amount:+}"));
            }
        }
    }
}

fn hit(p: Pointer, [left, top, right, bottom]: [f64; 4]) -> bool {
    p.over(left, top, right - left, bottom - top)
}

fn sprite_or_fill(c: &Canvas, sprite: Option<&ComRc<ISprite>>, rect: [f64; 4]) {
    if let Some(sprite) = sprite {
        c.sprite(Some(sprite), rect);
    } else {
        c.fill(rect, [0.22, 0.30, 0.23, 0.94]);
    }
}

fn paint_button(c: &Canvas, rect: [f64; 4], text: &str, over: bool, enabled: bool) {
    c.fill(
        rect,
        if over {
            [0.33, 0.43, 0.25, 0.96]
        } else {
            [0.17, 0.24, 0.17, 0.96]
        },
    );
    c.text(
        rect[0] + 8.,
        rect[1] + 7.,
        17.,
        if enabled {
            [0.94, 0.94, 0.8, 1.]
        } else {
            [0.59, 0.61, 0.51, 1.]
        },
        text,
    );
}

fn paint_skinned_button(
    c: &Canvas,
    art: &ButtonArt,
    rect: [f64; 4],
    text: &str,
    over: bool,
    down: bool,
    enabled: bool,
) {
    let variant = if !enabled {
        3
    } else if over && down {
        2
    } else {
        usize::from(over)
    };
    if let Some(sprite) = &art[variant] {
        c.sprite(Some(sprite), rect);
    } else {
        paint_button(c, rect, text, over, enabled);
    }
}
