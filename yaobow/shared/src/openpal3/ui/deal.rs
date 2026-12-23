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
use crate::openpal3::comdef::{IPal3MenuState, IPal3UiAtlas};

const COMMON: &str = "ui/assistant/communal";
pub(super) const FOOTER_ART: [&str; 2] = ["ui/Flex/framebar.tga", "ui/Flex/mmhdt.tga"];
const SCROLL: &str = "ui/GameMainUI/Communal/Scroll/scrollbar";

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
    Cart,
    Prompt(u32),
    Targets(u32),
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
    Quantity(u32, i32),
    Bargain(u32, i32),
    OpenOffer(u32, i32),
    CloseOffer,
    AdvanceOfferDialogue,
    CartMode(DealCartMode),
    CartReduce(u32),
    CartRemove(u32),
    CartEquip(usize, usize, u32),
    CartCheckout,
    CartOffer,
    CartCancel,
    SaleTab(SaleCategory),
    SwitchSide,
    CancelSelection,
    Leave,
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
    sale_info: [f64; 4],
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
                sale_info: [208., 122., 456., 540.],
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
                sale_info: [218., 142., 450., 556.],
            }
        }
    }
}

struct Art {
    footer: Option<ComRc<ISprite>>,
    flag: Option<ComRc<ISprite>>,
    caption: [Option<ComRc<ISprite>>; 2],
    frame: Option<ComRc<ISprite>>,
    list_frame: Option<ComRc<ISprite>>,
    grid: [Option<ComRc<ISprite>>; 2],
    selected: Option<ComRc<ISprite>>,
    scroll: [Option<ComRc<ISprite>>; 7],
    add: ButtonArt,
    sub: ButtonArt,
    yes: ButtonArt,
    no: ButtonArt,
    exit: ButtonArt,
    sale_tabs: Vec<ButtonArt>,
    sale_captions: Vec<Option<ComRc<ISprite>>>,
    sale_info: Option<ComRc<ISprite>>,
    comparison_heads: [Option<ComRc<ISprite>>; 5],
    comparison_arrows: [[Option<ComRc<ISprite>>; 2]; 4],
    equipment_words: [Option<ComRc<ISprite>>; 5],
    offer_buttons: Option<[ButtonArt; 5]>,
    offer_entry: Option<ButtonArt>,
    offer_page: [Option<ComRc<ISprite>>; 2],
    equip_choice: [ButtonArt; 2],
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
            flag: load("ui/assistant/deal/FlagT.tga"),
            caption: [common("BuyFlag"), common("SaleFlag")],
            frame: common("Frame"),
            list_frame: load(if pal3a {
                "ui/GameMainUI/Communal/ListFrame.tga"
            } else {
                "ui/GameMainUI/Equip/ListFrame.tga"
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
            sale_info: load("ui/GameMainUI/Communal/Info.tga"),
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
            offer_buttons: (!pal3a).then(|| {
                std::array::from_fn(|tier| {
                    let tier = tier + 5;
                    let name = format!("bDK{tier}");
                    let disabled = format!("UnDK{tier}");
                    button("ui/Assistant/Equip", &name, Some(&disabled))
                })
            }),
            offer_entry: (!pal3a).then(|| button(COMMON, "bDicker", Some("UnDicker"))),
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
    cart_first: usize,
    held: Option<DealAction>,
    was_down: bool,
    scroll_drag: bool,
}

impl DealWindow {
    pub fn reset(&mut self) {
        self.first = 0;
        self.cart_first = 0;
        self.held = None;
        self.scroll_drag = false;
    }

    pub fn prepare(&mut self, atlas: &IPal3UiAtlas, sprites: &ISpriteService, pal3a: bool) {
        self.art
            .get_or_insert_with(|| Art::load(atlas, sprites, pal3a));
    }

    pub fn paint(
        &mut self,
        ui: &ComRc<IUiHost>,
        game: &IPal3MenuState,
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
        if let (Some(floor), Some(buttons), Some(row)) = (
            view.offer_floor,
            art.offer_buttons.as_ref(),
            view.selected
                .and_then(|id| view.rows.iter().find(|row| row.item.id == id)),
        ) {
            c.fill([0., 0., 800., 600.], [0.02, 0.035, 0.04, 0.92]);
            paint_footer(&c, art.footer.as_ref(), pal3a);
            let cart = view
                .cart
                .as_ref()
                .filter(|cart| cart.mode == DealCartMode::Cart);
            let label = if cart.is_some() {
                "购物清单".to_owned()
            } else {
                format!("{} ×{}", row.item.name, view.quantity)
            };
            c.menu_text(492., 365., &label, true);
            let total =
                cart.map_or_else(|| row.price.checked_mul(view.quantity), |cart| cart.total);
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
                let over = enabled && target(rect, DealAction::Bargain(row.item.id, tier));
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
        if let Some(cart) = view
            .cart
            .as_ref()
            .filter(|cart| cart.mode != DealCartMode::Shop)
        {
            c.fill([0., 0., 800., 600.], [0.02, 0.035, 0.04, 0.92]);
            paint_footer(&c, art.footer.as_ref(), pal3a);
            c.menu_text(208., 75., "购物清单", true);
            let mut button = |rect, label, enabled, intent| {
                let over = enabled && target(rect, intent);
                paint_button(&c, rect, label, over, enabled);
            };
            if let DealCartMode::Prompt(id) | DealCartMode::Targets(id) = cart.mode
                && let Some(row) = view.rows.iter().find(|row| row.item.id == id)
            {
                c.menu_text(208., 116., &row.item.name, true);
                if matches!(cart.mode, DealCartMode::Prompt(_)) {
                    // PAL3 0x45e8da; PAL3A 0x466451.
                    let rects = if pal3a {
                        [[498., 473., 582., 523.], [668., 473., 752., 523.]]
                    } else {
                        [[511., 492., 595., 542.], [635., 492., 719., 542.]]
                    };
                    let can_equip = cart.equip_available
                        && view.party.iter().any(|member| {
                            row.item.usable_by[member.role]
                                && comparison_slots(row.item.category)
                                    .iter()
                                    .any(|&slot| member.worn[slot].is_none_or(|item| item.id != id))
                        });
                    for (index, rect) in rects.into_iter().enumerate() {
                        let (label, mode, enabled) = if index == 0 {
                            ("装备", DealCartMode::Targets(id), can_equip)
                        } else {
                            ("不装备", DealCartMode::Cart, true)
                        };
                        let over = enabled && target(rect, DealAction::CartMode(mode));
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
                } else {
                    for (index, member) in view.party.iter().enumerate() {
                        let y = 172. + index as f64 * 48.;
                        c.sprite(
                            art.comparison_heads[member.role].as_ref(),
                            [208., y, 242., y + 44.],
                        );
                        for (column, &slot) in
                            comparison_slots(row.item.category).iter().enumerate()
                        {
                            let x = 254. + column as f64 * 114.;
                            let label = match slot {
                                3 => "饰品一",
                                4 => "饰品二",
                                _ => "装备",
                            };
                            let enabled = cart.equip_available
                                && row.item.usable_by[member.role]
                                && member.worn[slot].is_none_or(|item| item.id != id);
                            button(
                                [x, y + 4., x + 104., y + 36.],
                                label,
                                enabled,
                                DealAction::CartEquip(member.role, slot, id),
                            );
                        }
                    }
                    button(
                        [350., 438., 472., 472.],
                        "返回",
                        true,
                        DealAction::CartMode(DealCartMode::Cart),
                    );
                }
            } else {
                const VISIBLE: usize = 10;
                let max_first = cart.lines.len().saturating_sub(VISIBLE);
                self.cart_first = self.cart_first.min(max_first);
                if keys.up || ui.mouse_wheel() > 0. {
                    self.cart_first = self.cart_first.saturating_sub(1);
                } else if keys.down || ui.mouse_wheel() < 0. {
                    self.cart_first = (self.cart_first + 1).min(max_first);
                }
                for (i, &(id, quantity)) in cart
                    .lines
                    .iter()
                    .skip(self.cart_first)
                    .take(VISIBLE)
                    .enumerate()
                {
                    let Some(row) = view.rows.iter().find(|row| row.item.id == id) else {
                        continue;
                    };
                    let y = 114. + i as f64 * 33.;
                    c.menu_text(208., y, &format!("{} ×{quantity}", row.item.name), true);
                    button(
                        [475., y, 515., y + 31.],
                        "-",
                        true,
                        DealAction::CartReduce(id),
                    );
                    button(
                        [525., y, 621., y + 31.],
                        "移除",
                        true,
                        DealAction::CartRemove(id),
                    );
                }
                if let Some(total) = cart.total {
                    c.menu_text(
                        208.,
                        454.,
                        &format!("合计 {total}  金钱 {}", view.money),
                        true,
                    );
                }
                let affordable = cart
                    .total
                    .is_some_and(|total| (1..=view.money).contains(&total));
                button(
                    [208., 497., 315., 531.],
                    "继续选购",
                    true,
                    DealAction::CartMode(DealCartMode::Shop),
                );
                button(
                    [329., 497., 436., 531.],
                    "结账",
                    affordable,
                    DealAction::CartCheckout,
                );
                button(
                    [450., 497., 557., 531.],
                    "取消",
                    true,
                    DealAction::CartCancel,
                );
                if view.can_bargain
                    && let Some(skin) = art.offer_entry.as_ref()
                {
                    // PAL3 0x45e48f: bargain opens beside the cart confirmation controls.
                    let rect = [456., 569., 546., 594.];
                    let enabled = cart.total.is_some_and(|total| total >= 2);
                    let over = enabled && target(rect, DealAction::CartOffer);
                    paint_skinned_button(&c, skin, rect, "讨价还价", over, p.down, enabled);
                }
            }
            return if ui.mouse_clicked(1) {
                Some(if cart.mode == DealCartMode::Cart {
                    DealAction::CartCancel
                } else {
                    DealAction::CartMode(DealCartMode::Cart)
                })
            } else {
                action
            };
        }
        let [left, top, right, bottom] = layout.list;
        let max_first = view.rows.len().saturating_sub(layout.rows);
        self.first = self.first.min(max_first);
        let mut cursor = view
            .selected
            .and_then(|id| view.rows.iter().position(|row| row.item.id == id));
        let previous = cursor;
        let tabs = SaleCategory::for_game(pal3a);
        let keyboard_tab = if view.selling && (keys.left || keys.right) {
            // PAL3A's retail handler cycles forward; map that action to Right and allow Left to step back.
            let current = tabs
                .iter()
                .position(|&category| category == view.category)
                .unwrap_or(0);
            let next = if keys.left {
                current.saturating_sub(1)
            } else if pal3a {
                (current + 1) % tabs.len()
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
            } else if hit(p, [left, top, right + 26., bottom]) {
                let wheel = ui.mouse_wheel();
                if wheel.is_finite() {
                    self.first = self
                        .first
                        .saturating_add_signed(-(wheel.round() as isize).clamp(-100, 100))
                        .min(max_first);
                }
            }
        }
        let scroll_x = if pal3a { 762. } else { 738. };
        let frame_top = layout.list_frame[1];
        let up_top = if view.selling {
            (frame_top + 23.).max(layout.sale_tab[3])
        } else {
            frame_top + 23.
        };
        let up = [scroll_x, up_top, scroll_x + 22., up_top + 26.];
        let lower = [scroll_x, bottom - 26., scroll_x + 22., bottom];
        let track = [scroll_x, up[3], scroll_x + 22., lower[1]];
        let thumb_travel = track[3] - track[1] - 28.;
        let over_up = hit(p, up);
        let over_lower = hit(p, lower);
        if p.press && over_up {
            self.first = self.first.saturating_sub(1);
        } else if p.press && over_lower {
            self.first = (self.first + 1).min(max_first);
        }
        if p.press {
            self.scroll_drag = hit(p, track);
        }
        if p.down && self.scroll_drag {
            let position = ((p.y - track[1] - 14.) / thumb_travel).clamp(0., 1.);
            self.first = (position * max_first as f64).round() as usize;
        }

        c.fill([0., 0., 800., 600.], [0.02, 0.035, 0.04, 0.72]);
        let side = usize::from(view.selling);
        sprite_or_fill(&c, art.frame.as_ref(), layout.frame);
        paint_footer(&c, art.footer.as_ref(), pal3a);
        c.sprite(art.list_frame.as_ref(), layout.list_frame);
        if view.selling {
            for (index, (&category, sprites)) in tabs.iter().zip(&art.sale_tabs).enumerate() {
                let offset = index as f64 * layout.sale_tab_pitch;
                let [left, top, right, bottom] = layout.sale_tab;
                let rect = [left + offset, top, right + offset, bottom];
                let selected = category == view.category;
                let over = target(rect, DealAction::SaleTab(category));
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
        c.sprite(art.flag.as_ref(), [360., 136., 428., 168.]);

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
                let over = target(rect, DealAction::Select(row.item.id));
                if cursor == Some(index) {
                    if let Some(selected) = &art.selected {
                        c.sprite(Some(selected), rect);
                    } else {
                        c.fill(rect, [0.27, 0.36, 0.23, 0.95]);
                    }
                } else if over {
                    c.fill(rect, [0.5, 0.6, 0.4, 0.18]);
                }
                c.clip([left + 5., y, right - 104., y + layout.stride], |c| {
                    c.text(left + 6., y + 4., 16., ink, &row.item.name);
                });
                c.text(right - 102., y + 4., 16., ink, &row.price.to_string());
                c.text(right - 37., y + 4., 16., ink, &format!("×{}", row.owned));
            }
        }
        if view.rows.is_empty() {
            c.text(left + 8., top + 5., 16., ink, "没有可交易的物品");
        }
        let state = |over| if over && p.down { 2 } else { usize::from(over) };
        sprite_or_fill(&c, art.scroll[1 + state(over_up)].as_ref(), up);
        sprite_or_fill(&c, art.scroll[4 + state(over_lower)].as_ref(), lower);
        let y = track[1]
            + if max_first == 0 {
                0.
            } else {
                thumb_travel * self.first as f64 / max_first as f64
            };
        sprite_or_fill(
            &c,
            art.scroll[0].as_ref(),
            [scroll_x - 2., y, scroll_x + 24., y + 28.],
        );
        let row = cursor.and_then(|index| view.rows.get(index));
        let equipment = row
            .filter(|_| !view.selling)
            .filter(|row| !comparison_slots(row.item.category).is_empty());
        let mut trade = None;
        if view.selling || equipment.is_some() {
            c.sprite(art.sale_info.as_ref(), layout.sale_info);
        }
        if equipment.is_some() {
            let y = if pal3a { 387. } else { 392. };
            c.menu_text(478., y, view.merchant, true);
            c.menu_text(638., y, &format!("金钱 {}", view.money), true);
        } else {
            c.menu_text(22., 37., view.merchant, true);
            c.menu_text(22., 72., &format!("金钱 {}", view.money), true);
        }
        if let Some(row) = row {
            let texture = game.item_preview_texture(row.item.id as i32, false);
            if texture != 0 {
                // The shared inventory preview is an 800×600 target centered at (110, 268).
                c.image(
                    texture,
                    [218., 138., 442., 362.],
                    [0., 156. / 600., 224. / 800., 380. / 600.],
                );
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
            let quantity = quantity.clamp(1, row.limit.max(1));
            let total = row.price.checked_mul(quantity);
            let stage = row.equipment_stock && view.cart.is_some();
            let enabled = row.limit > 0
                && total.is_some_and(|total| stage || view.selling || total <= view.money);
            if enabled {
                trade = Some(DealAction::Trade(row.item.id, quantity));
            }
            let rect = layout.yes;
            let over = trade.is_some_and(|intent| target(rect, intent));
            if stage {
                paint_button(&c, rect, "加入清单", over, enabled);
            } else {
                paint_skinned_button(&c, &art.yes, rect, "确定", over, p.down, enabled);
            }
            let rect = layout.no;
            let over = target(rect, DealAction::CancelSelection);
            paint_skinned_button(&c, &art.no, rect, "取消", over, p.down, true);
            for (delta, left, label, art) in
                [(-1, left, "-", &art.sub), (1, left + 79., "+", &art.add)]
            {
                let rect = [left, 438., left + 24., 462.];
                let next = quantity + delta;
                let enabled = (1..=row.limit).contains(&next);
                let over = enabled && target(rect, DealAction::Quantity(row.item.id, next));
                paint_skinned_button(&c, art, rect, label, over, p.down, enabled);
            }
            c.menu_text(left + 38., 441., &quantity.to_string(), true);
            if let Some(total) = total {
                c.menu_text(left + 118., 441., &format!("合计 {total}"), true);
            }
            if !view.selling
                && view.can_bargain
                && row.equipment_stock
                && art.offer_buttons.is_some()
                && view.cart.as_ref().is_none_or(|cart| cart.lines.is_empty())
            {
                let rect = [left, 480., left + 144., 512.];
                let enabled = row.limit > 0 && total.is_some_and(|total| total >= 2);
                let over = enabled && target(rect, DealAction::OpenOffer(row.item.id, quantity));
                paint_button(&c, rect, "讨价还价", over, enabled);
            } else if !view.selling
                && view.can_bargain
                && !(row.equipment_stock && art.offer_buttons.is_some())
                && row.owned < 99
                && quantity == 1
            {
                c.menu_text(left, 481., "讨价还价", true);
                for discount in 0..5 {
                    let x = left + f64::from(discount) * 55.;
                    let rect = [x, 505., x + 51., 535.];
                    let over = target(rect, DealAction::Bargain(row.item.id, discount));
                    paint_button(&c, rect, &format!("{}折", discount + 5), over, true);
                }
            }
        }
        if view
            .cart
            .as_ref()
            .is_some_and(|cart| !cart.lines.is_empty())
        {
            let rect = [396., 531., 507., 558.];
            let over = target(rect, DealAction::CartMode(DealCartMode::Cart));
            paint_button(&c, rect, "购物清单", over, true);
        }
        if view.selling
            && let Some(index) = tabs.iter().position(|&category| category == view.category)
        {
            c.sprite(art.sale_captions[index].as_ref(), layout.sale_caption);
        }
        if let Some(row) = equipment {
            let rect = if pal3a {
                layout.sale_caption
            } else {
                [404., 158., 420., 190.]
            };
            c.sprite(
                art.equipment_words[usize::from(row.item.category - 7)].as_ref(),
                rect,
            );
            paint_equipment_comparison(&c, art, pal3a, row.item, view.party);
        }
        let switch = if equipment.is_some() {
            [230., 531., 365., 558.]
        } else {
            [22., 476., 168., 512.]
        };
        let over = target(switch, DealAction::SwitchSide);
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
        let over = target(layout.exit, DealAction::Leave);
        paint_skinned_button(&c, &art.exit, layout.exit, "离开", over, p.down, true);
        if ui.mouse_clicked(1) && view.selected.is_some() {
            return Some(DealAction::CancelSelection);
        }
        keyboard_tab.or(action).or_else(|| {
            let row = row?;
            if cursor != previous {
                Some(DealAction::Select(row.item.id))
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

fn paint_equipment_comparison(
    c: &Canvas,
    art: &Art,
    pal3a: bool,
    candidate: &ItemDefinition,
    party: &[DealEquipmentRole<'_>],
) {
    let (left, top, width, height, pitch) = if pal3a {
        (57., 9., 88., 128., 146.)
    } else {
        (68., 32., 65., 86., 150.)
    };
    // Keep five-member parties visible on the fitted canvas.
    let scale = if party.len() > 1 {
        f64::min(
            1.,
            (600. - top) / (height + pitch * (party.len() - 1) as f64),
        )
    } else {
        1.
    };
    for (index, member) in party.iter().enumerate() {
        let y = top + index as f64 * pitch * scale;
        let right = left + width * scale;
        c.sprite(
            art.comparison_heads[member.role].as_ref(),
            [left, y, right, y + height * scale],
        );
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
