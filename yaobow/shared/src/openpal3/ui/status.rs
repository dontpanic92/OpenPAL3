use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use crosscom::ComRc;
use radiance::{
    comdef::IUiHost,
    input::Key,
    ui::{UiInputFrame, UiPadInput, UiSurface},
};
use radiance_scripting::comdef::services::{IInputService, ISprite, ISpriteService};

use super::{
    canvas::{Canvas, Pointer},
    deal::{DealAction, DealView, DealWindow},
    field_cursor::FieldCursor,
    hockshop_buy::BuyWindow,
    hockshop_notice::{HockShopNotice, SETTING_CHOICES, SETTING_GROUPS},
    hockshop_sale::SaleWindow,
    inn::{InnAction, InnArt, InnFrame, InnKeyboard, InnUiState, InnView},
    kill_flyer::KillFlyer,
    loading::LoadingScreen,
    menu::{Menu, description_lines, resource_fraction, wrap_description},
    minimap::{MapInput, MapView, MinimapHud, MinimapStyle},
    save_font::{BitmapTextSurface, SaveFont},
    save_load::BrowserKeys,
    smelting::{SmeltingView, SmeltingWindow},
};
use crate::openpal3::comdef::{
    IPal3MenuState, IPal3StatusRenderer, IPal3StatusRendererImpl, IPal3UiAtlas,
};
use crate::openpal3::{
    hockshop_buy::{Action as BuyAction, BuyDraft, STRATEGY_CHOICE_ORDER},
    hockshop_sale::{Action as SaleAction, SaleDraft},
    loaders::stats::StatsData,
    states::inventory::InventoryState,
};

// Native Row_UI::Create (0x536560..0x53688f) in 800x600 virtual space.
const ROW_BAR_RECT: [f64; 4] = [350., 310., 440., 322.];
const ROW_BAR_INSET: f64 = 2.;
const ROW_LABEL_POS: [f64; 2] = [350., 284.];
const ROW_INTRO_RECT: [f64; 4] = [250., 200., 550., 328.];
const ROW_RETRY_RECT: [f64; 4] = [300., 250., 500., 370.];
const ROW_TEXT_COLOR: [f64; 4] = [1., 251. / 255., 31. / 255., 1.];

// Native Hide-and-Seek countdown (0x405ffc..0x406154) in 800x600 virtual space.
const HIDE_TIMER_POS: [f64; 2] = [690., 32.];
const HIDE_TIMER_SIZE: f64 = 30.;
const HIDE_TIMER_NORMAL: [f64; 4] = [254. / 255., 214. / 255., 0., 200. / 255.];

pub(crate) fn draw_hide_and_seek_hud(ui: &ComRc<IUiHost>, remaining: i32, elapsed: f32) {
    let Some(c) = Canvas::fitted(ui, None) else {
        return;
    };
    let remaining = remaining.max(0);
    let color = if remaining < 30 {
        let pulse = ((elapsed * 4.0).sin() * 255.0) as i32 as u8;
        if pulse != 0 {
            [
                154. / 255.,
                114. / 255.,
                f64::from(pulse) / 255.,
                200. / 255.,
            ]
        } else {
            HIDE_TIMER_NORMAL
        }
    } else {
        HIDE_TIMER_NORMAL
    };
    c.text(
        HIDE_TIMER_POS[0],
        HIDE_TIMER_POS[1],
        HIDE_TIMER_SIZE,
        color,
        &format!("{remaining:03}"),
    );
}

pub(crate) const HOCKSHOP_CHAT: i32 = 7;
pub(crate) const HOCKSHOP_EXIT: i32 = 8;
pub(crate) const HOCKSHOP_SETTINGS_BLOCKED: i32 = 9;
const HOCKSHOP_EXIT_RECT: [f64; 4] = [172., 240., 262., 266.];
const HOCKSHOP_EXIT_LABEL: &str = "退 出";

pub struct Pal3StatusRenderer {
    atlas: ComRc<IPal3UiAtlas>,
    sprites: ComRc<ISpriteService>,
    pub(crate) field_cursor: FieldCursor,
    background: Option<ComRc<ISprite>>,
    game_over: RefCell<Option<ComRc<ISprite>>>,
    game_over_fade: Cell<Option<(f32, bool)>>,
    hp: Option<ComRc<ISprite>>,
    mp: Option<ComRc<ISprite>>,
    notes: [Option<ComRc<ISprite>>; 9],
    chest_bubble: Option<ComRc<ISprite>>,
    minimap: RefCell<MinimapHud>,
    ghost_minimap: RefCell<MinimapHud>,
    faces: [Option<ComRc<ISprite>>; 15],
    menu: RefCell<Menu>,
    loading: RefCell<LoadingScreen>,
    kill_flyer: RefCell<
        Option<(
            ComRc<ISprite>,
            ComRc<ISprite>,
            ComRc<ISprite>,
            ComRc<ISprite>,
            ComRc<ISprite>,
        )>,
    >,
    kill_flyer_state: RefCell<KillFlyer>,
    kill_flyer_started: Cell<bool>,
    smelting: RefCell<SmeltingWindow>,
    deal: RefCell<DealWindow>,
    inn: RefCell<Option<InnArt>>,
    bitmap_font: Option<Rc<SaveFont>>,
    hockshop: RefCell<Option<ComRc<ISprite>>>,
    hockshop_dialog: [Option<ComRc<ISprite>>; 9],
    hockshop_invest: RefCell<Option<(ComRc<ISprite>, ComRc<ISprite>)>>,
    hockshop_invest_input: super::hockshop_invest::InvestmentInput,
    raw_buttons: RefCell<Option<[ComRc<ISprite>; 4]>>,
    hockshop_operating_held: Cell<i32>,
    hockshop_sale: RefCell<SaleWindow>,
    hockshop_buy: RefCell<BuyWindow>,
    row_art: RefCell<Option<(Option<ComRc<ISprite>>, Option<ComRc<ISprite>>)>>,
    hud_pressed: Cell<bool>,
    menu_open: Cell<bool>,
    menu_page: Cell<Option<i32>>,
    prev_down: Cell<bool>,
    menu_needs_refresh: Cell<bool>,
    input: Option<ComRc<IInputService>>,
}

ComObject_Pal3StatusRenderer!(super::Pal3StatusRenderer);

struct FieldHudLayout {
    origin: [f64; 2],
    scale: f64,
    panel: [f64; 4],
    face: [f64; 4],
    hp: [f64; 4],
    mp: [f64; 4],
}

impl FieldHudLayout {
    fn new(width: f64, height: f64, pal3a: bool) -> Self {
        // PAL3 0x451e50 / PAL3A 0x458135: these are parent-local rectangles.
        let (w, y, panel, face, hp, mp) = if pal3a {
            (
                74.,
                0.,
                [0., 0., 74., 117.],
                [18., 8., 82., 72.],
                [5., 2., 55., 45.],
                [6., 50., 49., 84.],
            )
        } else {
            (
                71.,
                5.,
                [0., 0., 71., 90.],
                [15., 4., 79., 68.],
                [2., 1., 52., 44.],
                [4., 48., 47., 82.],
            )
        };
        let scale = (width / 800.).min(height / 600.);
        Self {
            origin: [width - w * scale, y * scale],
            scale,
            panel,
            face,
            hp,
            mp,
        }
    }

    fn rect(&self, rect: [f64; 4]) -> [f64; 4] {
        let [x, y] = self.origin;
        let [x0, y0, x1, y1] = rect.map(|v| v * self.scale);
        [x + x0, y + y0, x + x1, y + y1]
    }

    fn face_contains(&self, width: f64, x: f64, y: f64) -> bool {
        let [x0, y0, x1, y1] = self.rect(self.face);
        x >= x0 && x <= x1 && x < width && y >= y0 && y <= y1
    }
}

impl Pal3StatusRenderer {
    pub(crate) fn hud_owns_left_pointer(
        &self,
        pal3a: bool,
        size: [f32; 2],
        mouse: [f32; 2],
        pressed: bool,
    ) -> bool {
        if pressed {
            let [width, height] = size.map(f64::from);
            let [x, y] = mouse.map(f64::from);
            FieldHudLayout::new(width, height, pal3a).face_contains(width, x, y)
        } else {
            self.hud_pressed.get()
        }
    }

    pub(crate) fn render_party_notice_backdrop(
        &self,
        ui: &ComRc<IUiHost>,
        rect: [f64; 4],
        alpha: u8,
    ) {
        let c = Canvas::screen(ui, None);
        let edge = [
            ((rect[2] - rect[0]) * 0.5).floor().min(32.),
            ((rect[3] - rect[1]) * 0.5).floor().min(32.),
        ];
        for (sprite, bounds) in self.notes.iter().zip(flex_frame_rects(rect, edge)) {
            if let Some(sprite) = sprite {
                c.sprite_uv_tinted(
                    sprite,
                    bounds,
                    [sprite.u0(), sprite.v0(), sprite.u1(), sprite.v1()].map(f64::from),
                    [1., 1., 1., f64::from(alpha) / 255.],
                );
            }
        }
    }

    pub(crate) fn load_portrait_choice_sprite(&self, stem: &str) -> Option<ComRc<ISprite>> {
        self.sprites
            .load_sprite(&format!("/basedata/basedata/ui/scene/{stem}.tga"))
    }

    pub(crate) fn justice_book_open(&self) -> bool {
        self.menu_open.get()
            && self
                .menu_page
                .get()
                .map_or_else(|| self.menu.borrow().is_handbook(), |page| page == 6)
    }

    pub(crate) fn atlas(&self) -> &IPal3UiAtlas {
        &self.atlas
    }

    pub(crate) fn note_sprites(&self) -> &[Option<ComRc<ISprite>>; 9] {
        &self.notes
    }

    pub(crate) fn bitmap_font(&self) -> Option<&SaveFont> {
        self.bitmap_font.as_deref()
    }

    pub(crate) fn dialog_background(&self) -> Option<ComRc<ISprite>> {
        if let Some(sprite) = self
            .atlas
            .sprite("ui/GameMainUI/MUIDialog/Normal/DlgBackground.tga")
        {
            return Some(sprite);
        }
        let mut cache = self.hockshop.borrow_mut();
        if cache.is_none() {
            *cache = self
                .sprites
                .load_sprite("/basedata/basedata/UI/GameMainUI/MUIDialog/Normal/DlgBackground.tga");
        }
        cache.clone()
    }

    pub(crate) fn prepare_raw_buttons(&self) {
        let mut buttons = self.raw_buttons.borrow_mut();
        if buttons.is_none() {
            let load = |name| {
                self.sprites.load_sprite(&format!(
                    "/basedata/basedata/SubGame/HockShop/Control/{name}.tga"
                ))
            };
            if let (Some(normal), Some(hover), Some(pressed), Some(disabled)) = (
                load("rawbtn0"),
                load("rawbtn1"),
                load("rawbtn2"),
                load("unrawbtn"),
            ) {
                *buttons = Some([normal, hover, pressed, disabled]);
            }
        }
    }

    pub(crate) fn render_composition_cap_notice(
        &self,
        ui: &ComRc<IUiHost>,
        prompt: &str,
        roles: i32,
    ) -> bool {
        self.paint_composition(ui, prompt, roles, -1, false);
        let Some(c) = Canvas::fitted(ui, None) else {
            return false;
        };
        paint_flex_frame(&c, &self.notes, [300., 200., 500., 300.]);
        c.text(
            306.,
            206.,
            18.,
            [18. / 255., 1., 28. / 255., 200. / 255.],
            "技能已满，无法增加",
        );
        ui.mouse_clicked(0)
    }

    fn paint_composition(
        &self,
        ui: &ComRc<IUiHost>,
        text: &str,
        roles: i32,
        selected: i32,
        interactive: bool,
    ) -> i32 {
        let Some(c) = Canvas::fitted(ui, None) else {
            return -1;
        };
        let role_count = (roles & 0x1f).count_ones();
        paint_flex_frame(
            &c,
            &self.notes,
            [310., 170., 468., 330. + 20. * f64::from(role_count)],
        );
        for (row, line) in wrap_description(text, 17).iter().enumerate() {
            c.text(
                320.,
                180. + 20. * row as f64,
                16.,
                [1., 251. / 255., 31. / 255., 1.],
                line,
            );
        }
        let mx = (f64::from(ui.mouse_pos_x()) - c.x) / c.scale;
        let my = (f64::from(ui.mouse_pos_y()) - c.y) / c.scale;
        let art = self.raw_buttons.borrow();
        for (row, role) in (0..5).filter(|role| roles & (1 << role) != 0).enumerate() {
            let y = 268. + row as f64 * 26.;
            let over = interactive && (346. ..436.).contains(&mx) && (y..y + 26.).contains(&my);
            let rect = [346., y, 436., y + 26.];
            let active = over || selected == role;
            if let Some(art) = art.as_ref() {
                let state = if over && ui.mouse_down(0) {
                    2
                } else {
                    usize::from(active)
                };
                c.sprite_cropped(Some(&art[state]), rect);
            } else {
                c.fill(
                    rect,
                    if active {
                        [0.28, 0.18, 0.08, 1.]
                    } else {
                        [0.15, 0.12, 0.08, 1.]
                    },
                );
            }
            c.text(
                367.,
                y + 4.,
                16.,
                [1., 1., 1., 1.],
                ["景天", "雪见", "龙葵", "紫萱", "长卿"][role as usize],
            );
            if over && ui.mouse_clicked(0) {
                return role;
            }
        }
        if interactive && ui.mouse_clicked(1) {
            -2
        } else {
            -1
        }
    }

    pub(crate) fn reset_hockshop_investment_input(&self) {
        self.hockshop_invest_input.reset();
    }

    pub(crate) fn reset_hockshop_operating_input(&self) {
        self.hockshop_operating_held.set(-1);
    }

    pub(crate) fn render_hockshop_notice(
        &self,
        ui: &ComRc<IUiHost>,
        notice: &mut HockShopNotice,
        enter: bool,
    ) -> bool {
        let Some(c) = Canvas::fitted(ui, None) else {
            return false;
        };
        let (x, y, color) = if notice.over_shop {
            (246., 206., [31. / 255., 251. / 255., 1., 1.])
        } else {
            c.fill([0., 0., 800., 600.], [0., 0., 0., 0.8]);
            (250., 212., [18. / 255., 1., 28. / 255., 200. / 255.])
        };
        let frame = [x, 200., x + 308., 309.];
        let art = "ui/GameMainUI/MUIDialog/Normal";
        if let Some(background) = self.atlas.sprite(&format!("{art}/DlgBackground.tga")) {
            c.sprite(Some(&background), frame);
        } else if !self.paint_hockshop_dialog(&c, frame) {
            c.fill(frame, [0.18, 0.14, 0.08, 1.]);
        }
        c.text(x + 6., y, 18., color, &notice.text);
        let press = ui.mouse_clicked(0);
        let down = ui.mouse_down(0);
        let pointer = Pointer {
            x: (f64::from(ui.mouse_pos_x()) - c.x) / c.scale,
            y: (f64::from(ui.mouse_pos_y()) - c.y) / c.scale,
            press,
            release: !press && !down,
            down,
        };
        let confirm = notice.respond(enter, pointer);
        let button = notice.button();
        let [x0, y0, x1, y1] = button;
        let over = pointer.over(x0, y0, x1 - x0, y1 - y0);
        let state = if notice.button_pressed() && pointer.down {
            2
        } else {
            usize::from(over)
        };
        if let Some(sprite) = self.atlas.sprite(&format!("{art}/Yes{state}.tga")) {
            c.sprite(Some(&sprite), button);
        } else {
            c.fill(button, [0.18, 0.14, 0.08, 1.]);
            c.text(x0 + 27., 280., 18., [1., 1., 1., 1.], "确定");
        }
        confirm
    }

    fn paint_hockshop_dialog(&self, c: &Canvas, frame: [f64; 4]) -> bool {
        let mut cache = self.hockshop.borrow_mut();
        if cache.is_none() {
            *cache = self
                .sprites
                .load_sprite("/basedata/basedata/UI/GameMainUI/MUIDialog/Normal/DlgBackground.tga");
        }
        if let Some(background) = cache.as_ref() {
            c.sprite(Some(background), frame);
        } else {
            if self.hockshop_dialog.iter().any(Option::is_none) {
                return false;
            }
            paint_flex_frame(c, &self.hockshop_dialog, frame);
        }
        true
    }

    pub(crate) fn render_row_hud(
        &self,
        ui: &ComRc<IUiHost>,
        hp: i32,
        modal_text: Option<&str>,
        is_intro: bool,
        confirm_key: bool,
    ) -> bool {
        let Some(c) = Canvas::fitted(ui, Some(&self.atlas)) else {
            return false;
        };
        if hp > 0 {
            let mut cache = self.row_art.borrow_mut();
            let (bar_bk, ship_hp) = cache.get_or_insert_with(|| {
                let bk = self
                    .atlas
                    .sprite("ui/GameMainUI/Communal/Bar_2.tga")
                    .or_else(|| {
                        self.sprites
                            .load_sprite("/basedata/basedata/ui/GameMainUI/Communal/Bar_2.tga")
                    });
                let fill = self.atlas.sprite("SubGame/Row/ship_hp.tga").or_else(|| {
                    self.sprites
                        .load_sprite("/basedata/basedata/SubGame/Row/ship_hp.tga")
                });
                (bk, fill)
            });
            if let Some(bk) = bar_bk.as_ref() {
                c.sprite_cropped(Some(bk), ROW_BAR_RECT);
            } else {
                c.fill(ROW_BAR_RECT, [0.1, 0.1, 0.1, 0.85]);
            }
            let ratio = f64::from(hp.clamp(0, 1000)) / 1000.;
            let inner_w = (ROW_BAR_RECT[2] - ROW_BAR_RECT[0] - 2. * ROW_BAR_INSET) * ratio;
            if inner_w > 0. {
                let fill_rect = [
                    ROW_BAR_RECT[0] + ROW_BAR_INSET,
                    ROW_BAR_RECT[1] + ROW_BAR_INSET,
                    ROW_BAR_RECT[0] + ROW_BAR_INSET + inner_w,
                    ROW_BAR_RECT[3] - ROW_BAR_INSET,
                ];
                if let Some(fill) = ship_hp.as_ref() {
                    c.sprite_cropped(Some(fill), fill_rect);
                } else {
                    c.fill(fill_rect, [0.15, 0.75, 0.2, 1.]);
                }
            }
            c.text(
                ROW_LABEL_POS[0],
                ROW_LABEL_POS[1],
                18.,
                ROW_TEXT_COLOR,
                &format!("{hp}/1000"),
            );
        }

        let Some(text) = modal_text else {
            return false;
        };
        let (frame, text_inset_y) = if is_intro {
            (ROW_INTRO_RECT, 26.)
        } else {
            (ROW_RETRY_RECT, 22.)
        };
        let art = "ui/GameMainUI/MUIDialog/Normal";
        if let Some(background) = self.atlas.sprite(&format!("{art}/DlgBackground.tga")) {
            c.sprite(Some(&background), frame);
        } else if !self.paint_hockshop_dialog(&c, frame) {
            c.fill(frame, [0.18, 0.14, 0.08, 1.]);
        }
        c.text_wrapped(
            [
                frame[0] + 10.,
                frame[1] + text_inset_y,
                frame[2] - 10.,
                frame[3] - 38.,
            ],
            16.,
            ROW_TEXT_COLOR,
            text,
        );

        let btn_w = 90.;
        let btn_h = 24.;
        let bx0 = (frame[0] + frame[2] - btn_w) * 0.5;
        let by0 = frame[3] - btn_h - 10.;
        let button = [bx0, by0, bx0 + btn_w, by0 + btn_h];
        let press = ui.mouse_clicked(0);
        let down = ui.mouse_down(0);
        let pointer = Pointer {
            x: (f64::from(ui.mouse_pos_x()) - c.x) / c.scale,
            y: (f64::from(ui.mouse_pos_y()) - c.y) / c.scale,
            press,
            release: !press && !down,
            down,
        };
        let over = pointer.over(bx0, by0, btn_w, btn_h);
        let state = if over && down { 2 } else { usize::from(over) };
        if let Some(sprite) = self.atlas.sprite(&format!("{art}/Yes{state}.tga")) {
            c.sprite(Some(&sprite), button);
        } else {
            c.fill(button, [0.22, 0.18, 0.1, 1.]);
            c.text(bx0 + 27., by0 + 3., 18., [1., 1., 1., 1.], "确定");
        }
        confirm_key || (over && press)
    }

    pub(crate) fn reset_hockshop_sale_input(&self) {
        self.hockshop_sale.borrow_mut().reset();
    }

    pub(crate) fn render_hockshop_sale(
        &self,
        ui: &ComRc<IUiHost>,
        draft: &SaleDraft,
        data: &StatsData,
        inventory: &InventoryState,
        money: i32,
    ) -> Option<SaleAction> {
        let c = Canvas::fitted(ui, Some(&self.atlas))?;
        self.hockshop_sale
            .borrow_mut()
            .draw(&c, &self.sprites, draft, data, inventory, money)
    }

    pub(crate) fn step_hockshop_sale_category(&self, step: i32) -> usize {
        self.hockshop_sale.borrow_mut().step_category(step)
    }

    pub(crate) fn reset_hockshop_buy_input(&self) {
        self.hockshop_buy.borrow_mut().reset();
    }

    pub(crate) fn render_hockshop_buy(
        &self,
        ui: &ComRc<IUiHost>,
        draft: &BuyDraft,
        data: &StatsData,
        money: i32,
        dt: f32,
    ) -> Option<BuyAction> {
        let c = Canvas::fitted(ui, Some(&self.atlas))?;
        self.hockshop_buy
            .borrow_mut()
            .draw(&c, &self.sprites, draft, data, money, dt)
    }

    pub fn create(
        sprites: ComRc<ISpriteService>,
        atlas: ComRc<IPal3UiAtlas>,
    ) -> ComRc<IPal3StatusRenderer> {
        Self::create_with_input(sprites, atlas, None)
    }

    pub fn create_with_input(
        sprites: ComRc<ISpriteService>,
        atlas: ComRc<IPal3UiAtlas>,
        input: Option<ComRc<IInputService>>,
    ) -> ComRc<IPal3StatusRenderer> {
        Self::create_with_save_font(sprites, atlas, input, None)
    }

    pub fn create_with_save_font(
        sprites: ComRc<ISpriteService>,
        atlas: ComRc<IPal3UiAtlas>,
        input: Option<ComRc<IInputService>>,
        font: Option<Rc<SaveFont>>,
    ) -> ComRc<IPal3StatusRenderer> {
        let face = "/basedata/basedata/ui/scene/face/";
        let notes = std::array::from_fn(|i| {
            sprites.load_sprite(&format!("/basedata/basedata/ui/flex/Note{i}.tga"))
        });
        ComRc::from_object(Self {
            atlas,
            sprites: sprites.clone(),
            field_cursor: FieldCursor::load(&sprites),
            background: sprites.load_sprite(&format!("{face}bk.tga")),
            game_over: RefCell::new(None),
            game_over_fade: Cell::new(None),
            hp: sprites.load_sprite(&format!("{face}mp.tga")),
            mp: sprites.load_sprite(&format!("{face}hp.tga")),
            notes: notes.clone(),
            chest_bubble: sprites.load_sprite("/basedata/basedata/ui/combat/dialog.tga"),
            minimap: RefCell::default(),
            ghost_minimap: RefCell::default(),
            faces: std::array::from_fn(|i| {
                let role = i / 3;
                let variant = i % 3;
                sprites.load_sprite(&format!("{face}face{role}/face{role}{variant}.tga"))
            }),
            menu: RefCell::new(Menu::with_save_font(font.clone(), notes)),
            bitmap_font: font,
            loading: RefCell::new(LoadingScreen::new(&sprites)),
            kill_flyer: RefCell::new(None),
            kill_flyer_state: RefCell::new(KillFlyer::default()),
            kill_flyer_started: Cell::new(false),
            smelting: RefCell::default(),
            deal: RefCell::default(),
            inn: RefCell::default(),
            hockshop: RefCell::new(None),
            hockshop_dialog: std::array::from_fn(|i| {
                sprites.load_sprite(&format!("/basedata/basedata/ui/flex/dlg{i}.tga"))
            }),
            hockshop_invest: RefCell::new(None),
            hockshop_invest_input: Default::default(),
            raw_buttons: RefCell::new(None),
            hockshop_operating_held: Cell::new(-1),
            hockshop_sale: RefCell::default(),
            hockshop_buy: RefCell::default(),
            row_art: RefCell::new(None),
            hud_pressed: Cell::new(false),
            menu_open: Cell::new(false),
            menu_page: Cell::new(None),
            prev_down: Cell::new(false),
            menu_needs_refresh: Cell::new(false),
            input,
        })
    }

    pub(crate) fn reset_deal(&self) {
        self.deal.borrow_mut().reset();
    }

    pub(crate) fn render_inn(
        &self,
        host: &ComRc<IUiHost>,
        ui: &radiance::radiance::UiManager,
        game: crate::GameType,
        view: InnView<'_>,
        state: &mut InnUiState,
        pad: UiPadInput,
    ) -> Option<InnAction> {
        let (origin, scale) = Canvas::fitted_transform(host)?;
        let bitmap = self
            .bitmap_font
            .as_deref()
            .map(|font| BitmapTextSurface { host, font });
        let surface: &dyn UiSurface = match &bitmap {
            Some(surface) => surface,
            None => host,
        };
        let frame = InnFrame {
            surface,
            origin: origin.map(|coord| coord as f32),
            scale: scale as f32,
            input: UiInputFrame::from_manager(host, ui, pad),
            keys: Self::inn_keyboard(ui),
        };
        self.inn
            .borrow_mut()
            .get_or_insert_with(|| InnArt::load(&self.atlas, &self.sprites, game))
            .render(frame, game, view, state)
    }

    pub(crate) fn inn_keyboard(ui: &radiance::radiance::UiManager) -> InnKeyboard {
        use radiance::ui::UiKey;
        let pressed = |key| ui.is_key_pressed_no_repeat(key);
        InnKeyboard {
            enter: pressed(UiKey::Enter),
            escape: pressed(UiKey::Escape),
            space: pressed(UiKey::Space),
            tab: pressed(UiKey::Tab),
            up: pressed(UiKey::UpArrow),
            down: pressed(UiKey::DownArrow),
        }
    }

    pub(crate) fn prepare_deal(&self, pal3a: bool) {
        self.deal
            .borrow_mut()
            .prepare(&self.atlas, &self.sprites, pal3a);
    }

    pub(crate) fn reset_smelting(&self) {
        self.smelting.borrow_mut().reset();
    }

    pub(crate) fn render_smelting(
        &self,
        ui: &ComRc<IUiHost>,
        view: SmeltingView<'_>,
    ) -> Option<crate::openpal3::smelting::Action> {
        self.smelting.borrow_mut().paint(
            ui,
            &self.atlas,
            &self.sprites,
            view,
            self.input
                .as_ref()
                .map(BrowserKeys::read)
                .unwrap_or_default(),
        )
    }

    pub(crate) fn render_deal(
        &self,
        ui: &ComRc<IUiHost>,
        game: &ComRc<IPal3MenuState>,
        view: DealView<'_>,
    ) -> Option<DealAction> {
        self.deal.borrow_mut().paint(
            ui,
            game,
            view,
            self.input
                .as_ref()
                .map(BrowserKeys::read)
                .unwrap_or_default(),
        )
    }

    fn minimap(&self, style: MinimapStyle) -> &RefCell<MinimapHud> {
        match style {
            MinimapStyle::GhostHunt => &self.ghost_minimap,
            _ => &self.minimap,
        }
    }

    pub(crate) fn prepare_minimap(&self, style: MinimapStyle) {
        self.minimap(style).borrow().prepare(&self.sprites, style);
    }

    pub(crate) fn reset_ghost_minimap(&self) {
        self.ghost_minimap.borrow_mut().reset();
    }

    pub(crate) fn render_minimap(
        &self,
        ui: &ComRc<IUiHost>,
        scene: &crate::openpal3::scene::ScnScene,
        state: Option<&mut crate::openpal3::states::persistent_state::PersistentState>,
        view: MapView,
        style: MinimapStyle,
        pointer_blocked: bool,
        dt: f32,
    ) -> bool {
        // Indoor scene entry hides the field widget without changing its shutter.
        if style != MinimapStyle::GhostHunt && scene.scene_type() == 1 {
            return false;
        }
        let exploration = state
            .filter(|_| !view.reveal_all)
            .map(|state| state.minimap_exploration(scene.name(), scene.sub_name()));
        // PAL3A's M shortcut also works in PAL3 as an intentional control modernization.
        let toggle = self
            .input
            .as_ref()
            .is_some_and(|input| input.key_pressed(Key::M as i32));
        self.minimap(style).borrow_mut().paint(
            ui,
            (scene.minimap_layers(), exploration),
            view,
            style,
            MapInput {
                toggle,
                pointer_blocked,
            },
            dt,
        )
    }
}

fn render_hockshop_panel(c: &Canvas, sale: i32, items: &str, mx: f64, my: f64) {
    if sale == 5 {
        let count = items.lines().count();
        let step = if count > 8 { 18. } else { 22. };
        for (index, item) in items.lines().take(10).enumerate() {
            let y = 320. + index as f64 * step;
            let over = (250. ..550.).contains(&mx) && (y..y + 20.).contains(&my);
            c.fill(
                [250., y, 550., y + 20.],
                if over {
                    [0.3, 0.2, 0.1, 1.]
                } else {
                    [0.12, 0.1, 0.08, 1.]
                },
            );
            c.text(260., y + 2., 15., [1., 1., 1., 1.], item);
        }
    }
    if sale == 4 {
        c.text(265., 320., 15., [1., 1., 1., 1.], items);
    }
}

fn render_hockshop_settings(
    c: &Canvas,
    art: Option<&[ComRc<ISprite>; 4]>,
    pointer: Pointer,
    open: Option<(usize, usize)>,
) -> Option<i32> {
    let button = |x, y, label, selected| {
        if let Some(art) = art {
            c.sprite_cropped(
                Some(&art[if selected { 2 } else { 0 }]),
                [x, y, x + 90., y + 26.],
            );
        }
        c.text(x + 5., y + 3., 15., [1., 1., 1., 1.], label);
        pointer.press && pointer.over(x, y, 90., 26.)
    };
    let mut action = None;
    for (group, label) in SETTING_GROUPS.into_iter().enumerate() {
        let y = 162. + 28. * group as f64;
        if button(
            264.,
            y,
            label,
            open.is_some_and(|(active, _)| group == active),
        ) {
            action = Some(504 + group as i32);
        }
    }
    if let Some((group, selected)) = open {
        let Some(labels) = SETTING_CHOICES.get(group) else {
            return action;
        };
        for (choice, label) in labels.iter().enumerate() {
            let value = if group == 3 {
                STRATEGY_CHOICE_ORDER[choice]
            } else {
                choice
            };
            let y = 162. + 28. * (group + choice) as f64;
            if button(356., y, label.trim(), value == selected) {
                action = Some(508 + choice as i32);
            }
        }
    }
    action
}

impl Pal3StatusRenderer {
    pub(crate) fn paint_hockshop(
        &self,
        ui: &ComRc<IUiHost>,
        flags: i32,
        invest: bool,
        sale: i32,
        items: &str,
        total: i32,
        selected: i32,
        money: i32,
        settings: Option<(usize, usize)>,
        interactive: bool,
    ) -> i32 {
        let Some(c) = Canvas::fitted(ui, Some(&self.atlas)) else {
            self.reset_hockshop_operating_input();
            return -1;
        };
        c.fill([0., 0., 800., 600.], [0., 0., 0., 0.8]);
        if invest {
            self.reset_hockshop_operating_input();
            let mut art = self.hockshop_invest.borrow_mut();
            if art.is_none() {
                let frame = self
                    .sprites
                    .load_sprite("/basedata/basedata/SubGame/HockShop/Invest/Invest_Frame.tga");
                let bar = self
                    .sprites
                    .load_sprite("/basedata/basedata/SubGame/HockShop/Invest/DragBar_bk.tga");
                if let (Some(frame), Some(bar)) = (frame, bar) {
                    *art = Some((frame, bar));
                }
            }
            if let Some((frame, bar)) = art.as_ref() {
                c.sprite_cropped(Some(frame), [112., 84., 655., 318.]);
                c.sprite_cropped(Some(bar), [186., 216., 589., 254.]);
            } else {
                c.fill([186., 216., 589., 254.], [0.2, 0.2, 0.2, 1.]);
            }
            return self
                .hockshop_invest_input
                .draw(&c, total, selected, money, art.is_some());
        }
        let (mx, my) = if interactive {
            (
                (f64::from(ui.mouse_pos_x()) - c.x) / c.scale,
                (f64::from(ui.mouse_pos_y()) - c.y) / c.scale,
            )
        } else {
            self.reset_hockshop_operating_input();
            (-1., -1.)
        };
        if !self.paint_hockshop_dialog(&c, [250., 200., 550., 300.]) {
            self.reset_hockshop_operating_input();
            return -1;
        }
        self.prepare_raw_buttons();
        let buttons = self.raw_buttons.borrow();
        let press = interactive && ui.mouse_clicked(0);
        let down = interactive && ui.mouse_down(0);
        let pointer = Pointer {
            x: mx,
            y: my,
            press,
            down,
            release: !press && !down,
        };
        let [x0, y0, x1, y1] = HOCKSHOP_EXIT_RECT;
        let enabled = flags != 0;
        let over = pointer.over(x0, y0, x1 - x0, y1 - y0);
        let mut held = if enabled && !press {
            self.hockshop_operating_held.get()
        } else {
            -1
        };
        let exit = enabled && pointer.button(&mut held, HOCKSHOP_EXIT, over);
        if pointer.release || press {
            self.reset_hockshop_operating_input();
        }
        if let Some(art) = buttons.as_ref() {
            let state = if !enabled {
                3
            } else if held == HOCKSHOP_EXIT && down {
                2
            } else {
                usize::from(over)
            };
            c.sprite_cropped(Some(&art[state]), HOCKSHOP_EXIT_RECT);
        }
        c.text(
            x0 + 18.,
            y0 + 5.,
            15.,
            [0.06, 0.14, 0.12, 1.],
            HOCKSHOP_EXIT_LABEL,
        );
        if exit {
            return HOCKSHOP_EXIT;
        }
        if sale == 3
            && let Some(action) = render_hockshop_settings(&c, buttons.as_ref(), pointer, settings)
        {
            return action;
        }
        const BUTTONS: [(i32, &str, [f64; 4]); 8] = [
            (0, "典 当", [172., 110., 262., 136.]),
            (1, "收 购", [172., 136., 262., 162.]),
            (3, "经 营", [172., 162., 262., 188.]),
            (4, "增 资", [172., 188., 262., 214.]),
            (HOCKSHOP_CHAT, "聊 天", [172., 214., 262., 240.]),
            // Keep the host-only panels below the retail controls.
            (2, "MelonCutting", [173., 267., 259., 291.]),
            (6, "Exhibit", [173., 293., 259., 317.]),
            (5, "Rest", [173., 319., 259., 343.]),
        ];
        for (id, name, rect @ [x0, y0, x1, y1]) in BUTTONS {
            let chat = id == HOCKSHOP_CHAT;
            let enabled = chat || flags & (1 << id) != 0;
            let captured = matches!(id, 0 | 1 | 4) || chat;
            let blocked = sale == 3 && captured;
            let over = pointer.over(x0, y0, x1 - x0, y1 - y0);
            let old_x = 265. + f64::from(id / 4) * 130.;
            let old_y = 212. + f64::from(id % 4) * 18.;
            let old_over =
                sale != 3 && matches!(id, 2 | 5 | 6) && pointer.over(old_x, old_y, 110., 18.);
            let activated = enabled
                && if captured {
                    pointer.button(&mut held, id, over || old_over)
                } else {
                    press && (over || old_over)
                };
            if let Some(art) = buttons.as_ref() {
                let pressed = down && if captured { held == id } else { over };
                let state = if !enabled {
                    3
                } else if pressed {
                    2
                } else {
                    usize::from(over)
                };
                c.sprite_cropped(Some(&art[state]), rect);
            }
            if enabled {
                c.text(x0 + 18., y0 + 5., 15., [0.06, 0.14, 0.12, 1.], name);
            }
            if activated {
                if pointer.release {
                    self.reset_hockshop_operating_input();
                }
                return if blocked {
                    HOCKSHOP_SETTINGS_BLOCKED
                } else {
                    id
                };
            }
        }
        self.hockshop_operating_held
            .set(if pointer.release { -1 } else { held });
        render_hockshop_panel(&c, sale, items, mx, my);
        -1
    }
}

impl IPal3StatusRendererImpl for Pal3StatusRenderer {
    fn kill_flyer_score(&self) -> i32 {
        self.kill_flyer_state.borrow().score
    }

    fn render_hockshop(
        &self,
        ui: ComRc<IUiHost>,
        flags: i32,
        invest: i32,
        sale: i32,
        items: &str,
        total: i32,
        selected: i32,
        money: i32,
    ) -> i32 {
        self.paint_hockshop(
            &ui,
            flags,
            invest != 0,
            sale,
            items,
            total,
            selected,
            money,
            None,
            true,
        )
    }

    fn render_kill_flyer(&self, ui: ComRc<IUiHost>, started: bool) -> bool {
        let Some(c) = Canvas::fitted(&ui, None) else {
            return false;
        };
        let mut cache = self.kill_flyer.borrow_mut();
        if cache.is_none() {
            let load = |name| {
                self.sprites
                    .load_sprite(&format!("/basedata/basedata/SubGame/KillFlyer/{name}.tga"))
            };
            if let (Some(kill), Some(pressed), Some(gold), Some(normal), Some(die)) = (
                load("Kill"),
                load("Kill_pa"),
                load("Flyer_gold"),
                load("Flyer_nor"),
                load("FlyerDie"),
            ) {
                *cache = Some((kill, pressed, gold, normal, die));
                let mut random = rand::thread_rng();
                use rand::Rng;
                self.kill_flyer_state
                    .borrow_mut()
                    .reset(&mut |limit| random.gen_range(0..limit));
            }
        }
        let Some((kill, pressed, gold, normal, die)) = cache.as_ref() else {
            return false;
        };
        let x = (f64::from(ui.mouse_pos_x()) - c.x) / c.scale;
        let y = (f64::from(ui.mouse_pos_y()) - c.y) / c.scale;
        let over = (0. ..64.).contains(&x) && (0. ..58.).contains(&y);
        c.fill([0., 0., 800., 600.], [0., 0., 0., 1.]);
        let mut state = self.kill_flyer_state.borrow_mut();
        if !started && self.kill_flyer_started.replace(false) {
            let mut random = rand::thread_rng();
            use rand::Rng;
            state.reset(&mut |limit| random.gen_range(0..limit));
        }
        if !started {
            c.sprite_cropped(Some(if over { pressed } else { kill }), [0., 0., 64., 58.]);
            for fly in &state.flies {
                c.sprite(
                    Some(if fly.gold { gold } else { normal }),
                    [
                        fly.x as f64 - 16.,
                        fly.y as f64 - 16.,
                        fly.x as f64 + 16.,
                        fly.y as f64 + 16.,
                    ],
                );
            }
            return over && ui.mouse_clicked(0);
        }
        self.kill_flyer_started.set(true);
        let mut random = rand::thread_rng();
        use rand::Rng;
        state.step(&mut |limit| random.gen_range(0..limit));
        if ui.mouse_clicked(0) {
            state.click(x as f32, y as f32);
        }
        for fly in &state.flies {
            if fly.gone {
                continue;
            }
            c.sprite(
                Some(if fly.hit {
                    die
                } else if fly.gold {
                    gold
                } else {
                    normal
                }),
                [
                    fly.x as f64 - 16.,
                    fly.y as f64 - 16.,
                    fly.x as f64 + 16.,
                    fly.y as f64 + 16.,
                ],
            );
        }
        c.text(
            300.,
            158.,
            24.,
            [1., 1., 1., 1.],
            &format!("{} / {}", state.hits, state.score),
        );
        false
    }

    fn render_composition(&self, ui: ComRc<IUiHost>, text: &str, roles: i32, selected: i32) -> i32 {
        self.paint_composition(&ui, text, roles, selected, true)
    }

    fn render_status(
        &self,
        ui: ComRc<IUiHost>,
        dt: f32,
        game: ComRc<IPal3MenuState>,
        portrait_rgb: i32,
    ) {
        let lw = f64::from(ui.display_size_x());
        let lh = f64::from(ui.display_size_y());
        if lw <= 0. || lh <= 0. {
            return;
        }
        if let Some((elapsed, has_drawn)) = self.game_over_fade.get() {
            if elapsed >= 4.5 && (ui.mouse_clicked(0) || ui.mouse_clicked(1)) {
                self.set_game_over(false);
                if !game.request_return_to_menu() {
                    self.set_menu_page(0);
                }
                self.prev_down.set(ui.mouse_down(0));
                return;
            }
            let elapsed = elapsed + dt.max(0.);
            self.game_over_fade.set(Some((elapsed, true)));
            let alpha =
                f32::from((f64::from(elapsed) * f64::from(0.2_f32) * 255.).min(255.) as u8) / 255.;
            let [r, g, b] = [243. / 255., 245. / 255., 253. / 255.];
            // The first background submission uses the constructor's white.
            let [bg_r, bg_g, bg_b] = if has_drawn { [r, g, b] } else { [1.; 3] };
            ui.fill_rect(0., 0., lw as f32, lh as f32, bg_r, bg_g, bg_b, alpha);
            if let Some(sprite) = self.game_over.borrow().as_ref() {
                let x = ((lw - 256.) * 0.5) as f32;
                let y = if game.is_pal3a() {
                    ((lh - 600.) * 0.5) as f32
                } else {
                    0.
                };
                let h = if game.is_pal3a() { 600. } else { lh as f32 };
                ui.image_rect_tinted(
                    sprite.com_id(),
                    x,
                    y,
                    x + 256.,
                    y + h,
                    sprite.u0(),
                    sprite.v0(),
                    sprite.u1(),
                    sprite.v1(),
                    r,
                    g,
                    b,
                    alpha,
                );
            }
            self.prev_down.set(ui.mouse_down(0));
            return;
        }
        if !self.menu_open.get() {
            self.menu.borrow_mut().on_close(&game);
        }
        let hud = FieldHudLayout::new(lw, lh, game.is_pal3a());
        let [ax0, ay0, ax1, ay1] = hud.rect(hud.face);
        let mx = f64::from(ui.mouse_pos_x());
        let my = f64::from(ui.mouse_pos_y());
        let down = ui.mouse_down(0);
        let press = down && !self.prev_down.get();
        let release = !down && self.prev_down.get();
        let over = hud.face_contains(lw, mx, my);
        let was_open = self.menu_open.get();
        let paint_menu = was_open && !self.menu_needs_refresh.get();
        if press {
            self.hud_pressed.set(over && !was_open);
        }
        let role = game.controlled_role();
        let role = if (0..5).contains(&role) { role } else { 0 };
        let (mut hp, mut mp) = (1., 1.);
        if game.available() {
            hp = resource_fraction(game.role_value(role, 3), game.role_value(role, 6));
            mp = resource_fraction(game.role_value(role, 5), game.role_value(role, 8));
        }
        if !paint_menu {
            let c = Canvas::screen(&ui, None);
            if let Some(sprite) = &self.background {
                let [x0, y0, x1, y1] = hud.panel;
                let ([u0, v0], [u1, v1]) = crate::openpal3::ui_art::sprite_cropped_uvs(
                    sprite,
                    (x1 - x0) as f32,
                    (y1 - y0) as f32,
                );
                c.sprite_uv(sprite, hud.rect(hud.panel), [u0, v0, u1, v1].map(f64::from));
            }
            let variant = if over { if down { 2 } else { 1 } } else { 0 };
            let face = self.faces[(role * 3 + variant) as usize].as_ref();
            if portrait_rgb == 0xffffff {
                c.sprite(face, [ax0, ay0, ax1, ay1]);
            } else if let Some(face) = face {
                let [r, g, b] =
                    [16, 8, 0].map(|shift| ((portrait_rgb >> shift) & 255) as f32 / 255.);
                ui.image_rect_tinted(
                    face.com_id(),
                    ax0 as f32,
                    ay0 as f32,
                    ax1 as f32,
                    ay1 as f32,
                    face.u0(),
                    face.v0(),
                    face.u1(),
                    face.v1(),
                    r,
                    g,
                    b,
                    1.,
                );
            }
            if !ui.mouse_down(0) {
                ui.set_press_latch(-1);
            }
            paint_gauge(&c, self.hp.as_ref(), &hud, hud.hp, hp);
            paint_gauge(&c, self.mp.as_ref(), &hud, hud.mp, mp);
        }
        if was_open {
            let refreshed = self.menu_needs_refresh.replace(false);
            if refreshed {
                self.menu.borrow_mut().on_open(&game);
            }
            if let Some(page) = self.menu_page.take() {
                self.menu.borrow_mut().select_page(&game, page);
            }
            if !refreshed && let Some(c) = Canvas::fitted(&ui, Some(&self.atlas)) {
                let mut menu = self.menu.borrow_mut();
                menu.keys = self
                    .input
                    .as_ref()
                    .map(BrowserKeys::read)
                    .unwrap_or_default();
                menu.tick(ui.time_milliseconds(), down);
                let stay = menu.paint(
                    &c,
                    &game,
                    Pointer {
                        x: (mx - c.x) / c.scale,
                        y: (my - c.y) / c.scale,
                        press,
                        release,
                        down,
                    },
                );
                self.menu_open.set(stay);
            }
        }
        if !was_open && over && release && self.hud_pressed.get() {
            game.play_save_browser_sound(super::SaveBrowserSound::Select as i32);
            self.menu_open.set(true);
            self.menu_needs_refresh.set(true);
        }
        if release {
            self.hud_pressed.set(false);
        }
        self.prev_down.set(down);
    }

    fn render_loading(&self, ui: ComRc<IUiHost>, progress: f32, dt: f32) -> bool {
        self.loading.borrow_mut().paint(&ui, progress, dt)
    }

    fn render_reward_notice(&self, ui: ComRc<IUiHost>, text: &str, elapsed: f32, row: i32) {
        let elapsed = f64::from(elapsed);
        let fade = if elapsed > 1.5 { elapsed - 1.5 } else { 0. };
        let alpha = if fade < 2.5 { 1. - fade * 0.4 } else { 0. };
        Canvas::screen(&ui, None).text(
            (f64::from(ui.display_size_x()) - units(text) as f64 * 10.) * 0.5,
            40. + f64::from(row) * 24.,
            20.,
            [1., 1., 1., alpha],
            text,
        );
    }

    fn render_chest_reaction(&self, ui: ComRc<IUiHost>, text: &str, x: f32, y: f32, alpha: f32) {
        let Some(sprite) = &self.chest_bubble else {
            return;
        };
        let scale = (ui.display_size_x() as f32 / 800.).min(ui.display_size_y() as f32 / 600.);
        if scale <= 0. || !x.is_finite() || !y.is_finite() {
            return;
        }
        // Native PAL3A type-2 field dialog (0x403450, 0x403729).
        let x = x - 73. * scale;
        let y = y - 141. * scale;
        let [u0, v0, u1, v1] = crate::openpal3::combat::ending_ui::bitmap_uv(
            [sprite.width(), sprite.height()],
            [206., 73.],
        );
        let cyan = 50. / 255.;
        ui.image_rect_tinted(
            sprite.com_id(),
            x,
            y,
            x + 206. * scale,
            y + 73. * scale,
            u0,
            v0,
            u1,
            v1,
            cyan,
            1.,
            1.,
            alpha,
        );
        for (row, line) in description_lines(text).iter().enumerate() {
            ui.text_at_size(
                x + 5. * scale,
                y + (32. + row as f32 * 16.) * scale,
                16. * scale,
                cyan,
                1.,
                1.,
                alpha,
                line,
            );
        }
    }

    fn render_notice(&self, ui: ComRc<IUiHost>, text: &str) {
        let c = Canvas::screen(&ui, None);
        let lines = description_lines(text);
        let font = if lines.len() == 1 && text.chars().count() <= 10 {
            20.
        } else {
            16.
        };
        let width = 274.;
        let content_height = lines.len() as f64 * (font + 4.) - 4.;
        let height = (content_height + 40.).max(77.);
        let x0 = (f64::from(ui.display_size_x()) - width) * 0.5;
        let y0 = 10.;
        let x1 = x0 + width;
        let y1 = y0 + height;
        paint_flex_frame(&c, &self.notes, [x0, y0, x1, y1]);
        for (i, line) in lines.iter().enumerate() {
            let text_width = units(line) as f64 * font * 0.5;
            c.text(
                x0 + (width - text_width) * 0.5,
                y0 + (height - content_height) * 0.5 + i as f64 * (font + 4.),
                font,
                [250. / 255., 1., 1., 1.],
                line,
            );
        }
    }

    fn set_menu_open(&self, open: bool) {
        self.menu_open.set(open);
        self.menu_needs_refresh.set(open);
        self.hud_pressed.set(false);
        if !open {
            self.menu_page.set(None);
        }
    }

    fn set_menu_page(&self, page: i32) {
        if !self.menu_open.get() {
            self.set_menu_open(true);
        }
        self.menu_page.set(Some(page));
    }

    fn set_game_over(&self, open: bool) {
        if open {
            self.set_menu_open(false);
            self.game_over_fade.set(Some((0., false)));
            if self.game_over.borrow().is_none() {
                *self.game_over.borrow_mut() = self
                    .sprites
                    .load_sprite("/basedata/basedata/ui/GameOver/di.tga");
            }
        } else {
            self.game_over_fade.set(None);
        }
    }

    fn is_game_over(&self) -> bool {
        self.game_over_fade.get().is_some()
    }

    fn is_menu_open(&self) -> bool {
        self.menu_open.get()
    }

    fn caption_sprite(&self, name: &str) -> Option<ComRc<ISprite>> {
        if name.is_empty()
            || !name
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-'))
        {
            log::warn!("PAL3 Caption rejected invalid texture name {name:?}");
            return None;
        }
        self.sprites
            .load_sprite(&format!("/basedata/basedata/caption/{name}.tga"))
    }

    fn xj_pic_sprite(&self) -> Option<ComRc<ISprite>> {
        self.sprites
            .load_sprite("/basedata/basedata/EffectScn/104s.dds")
            .or_else(|| {
                self.sprites
                    .load_sprite("/basedata/basedata/EffectScn/104s.tga")
            })
    }
}

pub(super) fn paint_flex_frame(c: &Canvas, notes: &[Option<ComRc<ISprite>>; 9], rect: [f64; 4]) {
    let [x0, y0, x1, y1] = rect;
    let edge = [
        32_f64.min(((x1 - x0) * 0.5).floor()),
        32_f64.min(((y1 - y0) * 0.5).floor()),
    ];
    for (sprite, rect) in notes.iter().zip(flex_frame_rects(rect, edge)) {
        c.sprite(sprite.as_ref(), rect);
    }
}

fn flex_frame_rects([x0, y0, x1, y1]: [f64; 4], [x, y]: [f64; 2]) -> [[f64; 4]; 9] {
    [
        [x0, y0, x0 + x, y0 + y],
        [x0, y1 - y, x0 + x, y1],
        [x1 - x, y1 - y, x1, y1],
        [x1 - x, y0, x1, y0 + y],
        [x0, y0 + y, x0 + x, y1 - y],
        [x0 + x, y1 - y, x1 - x, y1],
        [x1 - x, y0 + y, x1, y1 - y],
        [x0 + x, y0, x1 - x, y0 + y],
        [x0 + x, y0 + y, x1 - x, y1 - y],
    ]
}

fn units(text: &str) -> usize {
    text.chars()
        .map(|ch| if ch.is_ascii() { 1 } else { 2 })
        .sum()
}

fn paint_gauge(
    c: &Canvas,
    sprite: Option<&ComRc<ISprite>>,
    hud: &FieldHudLayout,
    rect: [f64; 4],
    fraction: f64,
) {
    let Some(sp) = sprite else {
        return;
    };
    if fraction <= 0. {
        return;
    }
    let [x0, y0, x1, y1] = rect;
    let ([u0, v0], [u1, v1]) =
        crate::openpal3::ui_art::sprite_cropped_uvs(sp, (x1 - x0) as f32, (y1 - y0) as f32);
    let [u0, v0, u1, v1] = [u0, v0, u1, v1].map(f64::from);
    c.sprite_uv(
        sp,
        hud.rect([x0, y1 - (y1 - y0) * fraction, x1, y1]),
        [u0, v1 - (v1 - v0) * fraction, u1, v1],
    );
}
