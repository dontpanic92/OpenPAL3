use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use crosscom::ComRc;
use radiance::{comdef::IUiHost, input::Key};
use radiance_scripting::comdef::services::{IInputService, ISprite, ISpriteService};

use super::{
    canvas::{Canvas, Pointer},
    loading::LoadingScreen,
    kill_flyer::KillFlyer,
    menu::{Menu, description_lines, resource_fraction},
    minimap::{MapInput, MapView, MinimapHud, MinimapStyle},
    save_font::SaveFont,
    save_load::BrowserKeys,
};
use crate::openpal3::comdef::{
    IPal3MenuState, IPal3StatusRenderer, IPal3StatusRendererImpl, IPal3UiAtlas,
};

pub(crate) fn draw_row_hud(ui: &ComRc<IUiHost>, hp: i32) {
    let Some(c) = Canvas::fitted(ui, None) else { return; };
    c.fill([310., 322., 440., 350.], [0.1, 0.1, 0.1, 0.85]);
    c.fill([310., 322., 310. + 130. * hp.clamp(0, 1000) as f64 / 1000., 350.], [0.15, 0.75, 0.2, 1.]);
    c.text(345., 326., 18., [1., 1., 1., 1.], &format!("{hp}/1000"));
    if hp == 0 { c.text(320., 360., 18., [1., 1., 1., 1.], "Retry: Enter"); }
}

pub struct Pal3StatusRenderer {
    atlas: ComRc<IPal3UiAtlas>,
    sprites: ComRc<ISpriteService>,
    background: Option<ComRc<ISprite>>,
    game_over: RefCell<Option<ComRc<ISprite>>>,
    game_over_elapsed: Cell<Option<f32>>,
    hp: Option<ComRc<ISprite>>,
    mp: Option<ComRc<ISprite>>,
    notes: [Option<ComRc<ISprite>>; 9],
    chest_bubble: Option<ComRc<ISprite>>,
    minimap: RefCell<MinimapHud>,
    ghost_minimap: RefCell<MinimapHud>,
    faces: [Option<ComRc<ISprite>>; 15],
    menu: RefCell<Menu>,
    loading: RefCell<LoadingScreen>,
    kill_flyer: RefCell<Option<(ComRc<ISprite>, ComRc<ISprite>, ComRc<ISprite>, ComRc<ISprite>, ComRc<ISprite>)>>,
    kill_flyer_state: RefCell<KillFlyer>,
    kill_flyer_started: Cell<bool>,
    smelting: RefCell<Option<(ComRc<ISprite>, ComRc<ISprite>)>>,
    deal: RefCell<Option<ComRc<ISprite>>>,
    hockshop: RefCell<Option<ComRc<ISprite>>>,
    hockshop_dialog: [Option<ComRc<ISprite>>; 9],
    hockshop_invest: RefCell<Option<(ComRc<ISprite>, ComRc<ISprite>)>>,
    hockshop_buttons: RefCell<Option<[ComRc<ISprite>; 4]>>,
    hud_pressed: Cell<bool>,
    menu_open: Cell<bool>,
    menu_page: Cell<Option<i32>>,
    prev_down: Cell<bool>,
    menu_needs_refresh: Cell<bool>,
    input: Option<ComRc<IInputService>>,
}

ComObject_Pal3StatusRenderer!(super::Pal3StatusRenderer);

impl Pal3StatusRenderer {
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
        ComRc::from_object(Self {
            atlas,
            sprites: sprites.clone(),
            background: sprites.load_sprite(&format!("{face}bk.tga")),
            game_over: RefCell::new(None),
            game_over_elapsed: Cell::new(None),
            hp: sprites.load_sprite(&format!("{face}mp.tga")),
            mp: sprites.load_sprite(&format!("{face}hp.tga")),
            notes: std::array::from_fn(|i| {
                sprites.load_sprite(&format!("/basedata/basedata/ui/flex/Note{i}.tga"))
            }),
            chest_bubble: sprites.load_sprite("/basedata/basedata/ui/combat/dialog.tga"),
            minimap: RefCell::default(),
            ghost_minimap: RefCell::default(),
            faces: std::array::from_fn(|i| {
                let role = i / 3;
                let variant = i % 3;
                sprites.load_sprite(&format!("{face}face{role}/face{role}{variant}.tga"))
            }),
            menu: RefCell::new(Menu::with_save_font(font)),
            loading: RefCell::new(LoadingScreen::new(&sprites)),
            kill_flyer: RefCell::new(None),
            kill_flyer_state: RefCell::new(KillFlyer::default()),
            kill_flyer_started: Cell::new(false),
            smelting: RefCell::new(None),
            deal: RefCell::new(None),
            hockshop: RefCell::new(None),
            hockshop_dialog: std::array::from_fn(|i| sprites.load_sprite(&format!("/basedata/basedata/ui/flex/dlg{i}.tga"))),
            hockshop_invest: RefCell::new(None),
            hockshop_buttons: RefCell::new(None),
            hud_pressed: Cell::new(false),
            menu_open: Cell::new(false),
            menu_page: Cell::new(None),
            prev_down: Cell::new(false),
            menu_needs_refresh: Cell::new(false),
            input,
        })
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
            MapInput { toggle, pointer_blocked },
            dt,
        )
    }
}

impl IPal3StatusRendererImpl for Pal3StatusRenderer {
    fn kill_flyer_score(&self) -> i32 { self.kill_flyer_state.borrow().score }

    fn render_hockshop(&self, ui: ComRc<IUiHost>, flags: i32, invest: i32, sale: i32, items: &str, total: i32, selected: i32, money: i32) -> i32 {
        let Some(c) = Canvas::fitted(&ui, None) else { return -1 };
        let mut cache = self.hockshop.borrow_mut();
        if cache.is_none() {
            *cache = self.sprites.load_sprite("/basedata/basedata/UI/GameMainUI/MUIDialog/Normal/DlgBackground.tga");
        }
        c.fill([0., 0., 800., 600.], [0., 0., 0., 0.8]);
        if invest != 0 {
            let mut art = self.hockshop_invest.borrow_mut();
            if art.is_none() {
                let frame = self.sprites.load_sprite("/basedata/basedata/SubGame/HockShop/Invest/Invest_Frame.tga");
                let bar = self.sprites.load_sprite("/basedata/basedata/SubGame/HockShop/Invest/DragBar_bk.tga");
                if let (Some(frame), Some(bar)) = (frame, bar) { *art = Some((frame, bar)); }
            }
            if let Some((frame, bar)) = art.as_ref() {
                c.sprite(Some(frame), [112., 84., 655., 318.]);
                c.sprite(Some(bar), [186., 216., 589., 254.]);
            } else if let Some(background) = cache.as_ref() {
                c.sprite(Some(background), [250., 200., 550., 300.]);
            }
        } else if let Some(background) = cache.as_ref() {
            c.sprite(Some(background), [250., 200., 550., 300.]);
        } else {
            if self.hockshop_dialog.iter().any(Option::is_none) { return -1; }
            for (i, rect) in [[250.,200.,282.,232.], [250.,268.,282.,300.], [518.,268.,550.,300.],
                [518.,200.,550.,232.], [250.,232.,282.,268.], [282.,268.,518.,300.],
                [518.,232.,550.,268.], [282.,200.,518.,232.], [282.,232.,518.,268.]].iter().enumerate() {
                c.sprite(self.hockshop_dialog[i].as_ref(), *rect);
            }
        }
        let mx = (f64::from(ui.mouse_pos_x()) - c.x) / c.scale;
        let my = (f64::from(ui.mouse_pos_y()) - c.y) / c.scale;
        let mut buttons = self.hockshop_buttons.borrow_mut();
        if buttons.is_none() {
            let load = |name: &str| self.sprites.load_sprite(&format!("/basedata/basedata/SubGame/HockShop/Control/{name}.tga"));
            if let (Some(normal), Some(hover), Some(pressed), Some(disabled)) =
                (load("rawbtn0"), load("rawbtn1"), load("rawbtn2"), load("unrawbtn")) {
                *buttons = Some([normal, hover, pressed, disabled]);
            }
        }
        for (index, name) in ["Sale", "Buy", "MelonCutting", "DealIn", "Invest", "Rest", "Exhibit"].iter().enumerate() {
            let enabled = flags & (1 << index) != 0;
            let x = 173.;
            let y = 111. + index as f64 * 26.;
            let over = (x .. x + 86.).contains(&mx) && (y .. y + 24.).contains(&my);
            if let Some(art) = buttons.as_ref() {
                let state = if !enabled { 3 } else if over && ui.mouse_down(0) { 2 } else if over { 1 } else { 0 };
                c.sprite(Some(&art[state]), [x, y, x + 86., y + 24.]);
            }
            if enabled {
                c.text(x + 5., y + 3., 15., [1., 1., 1., 1.], name);
                let old_x = 265. + (index as f64 / 4.).floor() * 130.;
                let old_y = 212. + (index % 4) as f64 * 18.;
                let old_over = (old_x .. old_x + 110.).contains(&mx) && (old_y .. old_y + 18.).contains(&my);
                if (over || old_over) && ui.mouse_clicked(0) { return index as i32; }
            }
        }
        if invest != 0 {
            c.text(265., 280., 15., [1., 1., 1., 1.], &format!("Investment: {total} / 500000"));
            c.text(265., 300., 15., [1., 1., 1., 1.], &format!("Selected: {selected}  Money: {money}"));
            for (index, label) in ["+1000", "+10000", "Max", "Confirm", "Cancel", "-1000"].iter().enumerate() {
                let x = 250. + index as f64 * 85.;
                let y = 330.;
                let over = (x .. x + 80.).contains(&mx) && (y .. y + 24.).contains(&my);
                c.fill([x, y, x + 80., y + 24.], if over { [0.3, 0.2, 0.1, 1.] } else { [0.12, 0.1, 0.08, 1.] });
                c.text(x + 5., y + 3., 14., [1., 1., 1., 1.], label);
                if over && ui.mouse_clicked(0) { return 300 + index as i32; }
            }
        }
        if sale == 1 || sale == 2 || sale == 3 || sale == 5 {
            let count = items.lines().count();
            let step = if count > 8 { 18. } else { 22. };
            for (index, item) in items.lines().take(10).enumerate() {
                let y = 320. + index as f64 * step;
                let over = (250. .. 550.).contains(&mx) && (y .. y + 20.).contains(&my);
                c.fill([250., y, 550., y + 20.], if over { [0.3, 0.2, 0.1, 1.] } else { [0.12, 0.1, 0.08, 1.] });
                c.text(260., y + 2., 15., [1., 1., 1., 1.], item);
                if over && ui.mouse_clicked(0) && sale != 5 { return if sale == 3 { 500 + index as i32 } else { 100 + index as i32 }; }
            }
            if sale == 1 || sale == 2 {
                let over = (250. .. 340.).contains(&mx) && (510. .. 535.).contains(&my);
                c.fill([250., 510., 340., 535.], if over { [0.3, 0.2, 0.1, 1.] } else { [0.12, 0.1, 0.08, 1.] });
                c.text(265., 513., 15., [1., 1., 1., 1.], if sale == 2 { "Buy" } else { "Sell" });
                if over && ui.mouse_clicked(0) { return if sale == 2 { 400 } else { 200 }; }
            }
        }
        if sale == 4 { c.text(265., 320., 15., [1., 1., 1., 1.], items); }
        -1
    }

    fn render_deal(&self, ui: ComRc<IUiHost>, items: &str) -> i32 {
        let Some(c) = Canvas::fitted(&ui, None) else { return -1 };
        let mut cache = self.deal.borrow_mut();
        if cache.is_none() {
            *cache = self.sprites.load_sprite("/basedata/basedata/UI/Assistant/Deal/FlagT.tga");
        }
        c.fill([0., 0., 800., 600.], [0., 0., 0., 0.8]);
        if let Some(flag) = cache.as_ref() { c.sprite(Some(flag), [360., 136., 428., 168.]); }
        let x = (f64::from(ui.mouse_pos_x()) - c.x) / c.scale;
        let y = (f64::from(ui.mouse_pos_y()) - c.y) / c.scale;
        for (index, item) in items.lines().take(8).enumerate() {
            let top = 190. + index as f64 * 28.;
            let over = (100. .. 700.).contains(&x) && (top .. top + 26.).contains(&y);
            c.fill([100., top, 700., top + 26.], if over { [0.3, 0.2, 0.1, 1.] } else { [0.12, 0.1, 0.08, 1.] });
            c.text(110., top + 3., 18., [1., 1., 1., 1.], item);
            if over && ui.mouse_clicked(0) { return index as i32; }
        }
        for (index, label) in ["50%", "60%", "70%", "80%", "90%"].iter().enumerate() {
            let left = 100. + index as f64 * 110.;
            let over = (left .. left + 90.).contains(&x) && (430. .. 456.).contains(&y);
            c.fill([left, 430., left + 90., 456.], if over { [0.3, 0.2, 0.1, 1.] } else { [0.12, 0.1, 0.08, 1.] });
            c.text(left + 15., 433., 18., [1., 1., 1., 1.], label);
            if over && ui.mouse_clicked(0) { return 100 + index as i32; }
        }
        let over = (100. .. 190.).contains(&x) && (470. .. 496.).contains(&y);
        c.fill([100., 470., 190., 496.], if over { [0.3, 0.2, 0.1, 1.] } else { [0.12, 0.1, 0.08, 1.] });
        c.text(115., 473., 18., [1., 1., 1., 1.], "Buy");
        if over && ui.mouse_clicked(0) { return 200; }
        let over = (200. .. 290.).contains(&x) && (470. .. 496.).contains(&y);
        c.fill([200., 470., 290., 496.], if over { [0.3, 0.2, 0.1, 1.] } else { [0.12, 0.1, 0.08, 1.] });
        c.text(215., 473., 18., [1., 1., 1., 1.], "Sell");
        if over && ui.mouse_clicked(0) { return 201; }
        let over = (300. .. 420.).contains(&x) && (470. .. 496.).contains(&y);
        c.fill([300., 470., 420., 496.], if over { [0.3, 0.2, 0.1, 1.] } else { [0.12, 0.1, 0.08, 1.] });
        c.text(315., 473., 18., [1., 1., 1., 1.], "Inventory");
        if over && ui.mouse_clicked(0) { return 202; }
        let over = (430. .. 520.).contains(&x) && (470. .. 496.).contains(&y);
        c.fill([430., 470., 520., 496.], if over { [0.3, 0.2, 0.1, 1.] } else { [0.12, 0.1, 0.08, 1.] });
        c.text(445., 473., 18., [1., 1., 1., 1.], "Shop");
        if over && ui.mouse_clicked(0) { return 203; }
        let over = (530. .. 620.).contains(&x) && (470. .. 496.).contains(&y);
        c.fill([530., 470., 620., 496.], if over { [0.3, 0.2, 0.1, 1.] } else { [0.12, 0.1, 0.08, 1.] });
        c.text(545., 473., 18., [1., 1., 1., 1.], "Cancel");
        if over && ui.mouse_clicked(0) { return 204; }
        -1
    }

    fn render_smelting(&self, ui: ComRc<IUiHost>, recipes: &str) -> i32 {
        let Some(c) = Canvas::fitted(&ui, None) else { return -1 };
        let mut cache = self.smelting.borrow_mut();
        if cache.is_none() {
            let flag = self.sprites.load_sprite("/basedata/basedata/UI/Assistant/Deal/FlagT.tga");
            let word = self.sprites.load_sprite("/basedata/basedata/UI/GameMainUI/Communal/Smelt_word.tga");
            if let (Some(flag), Some(word)) = (flag, word) { *cache = Some((flag, word)); }
        }
        let Some((flag, word)) = cache.as_ref() else { return -1 };
        c.fill([0., 0., 800., 600.], [0., 0., 0., 0.8]);
        c.sprite(Some(flag), [360., 136., 428., 168.]);
        c.sprite(Some(word), [265., 150., 281., 182.]);
        let x = (f64::from(ui.mouse_pos_x()) - c.x) / c.scale;
        let y = (f64::from(ui.mouse_pos_y()) - c.y) / c.scale;
        for (index, recipe) in recipes.lines().take(8).enumerate() {
            let top = 200. + index as f64 * 28.;
            let over = (100. .. 700.).contains(&x) && (top .. top + 26.).contains(&y);
            c.fill([100., top, 700., top + 26.], if over { [0.3, 0.2, 0.1, 1.] } else { [0.12, 0.1, 0.08, 1.] });
            c.text(110., top + 3., 18., [1., 1., 1., 1.], recipe);
            if over && ui.mouse_clicked(0) { return index as i32; }
        }
        let over = (100. .. 190.).contains(&x) && (450. .. 476.).contains(&y);
        c.fill([100., 450., 190., 476.], if over { [0.3, 0.2, 0.1, 1.] } else { [0.12, 0.1, 0.08, 1.] });
        c.text(115., 453., 18., [1., 1., 1., 1.], "Smelt");
        if over && ui.mouse_clicked(0) { 100 } else { -1 }
    }

    fn render_kill_flyer(&self, ui: ComRc<IUiHost>, started: bool) -> bool {
        let Some(c) = Canvas::fitted(&ui, None) else { return false };
        let mut cache = self.kill_flyer.borrow_mut();
        if cache.is_none() {
            let load = |name| self.sprites.load_sprite(&format!("/basedata/basedata/SubGame/KillFlyer/{name}.tga"));
            if let (Some(kill), Some(pressed), Some(gold), Some(normal), Some(die)) =
                (load("Kill"), load("Kill_pa"), load("Flyer_gold"), load("Flyer_nor"), load("FlyerDie")) {
                *cache = Some((kill, pressed, gold, normal, die));
                let mut random = rand::thread_rng();
                use rand::Rng;
                self.kill_flyer_state.borrow_mut().reset(&mut |limit| random.gen_range(0..limit));
            }
        }
        let Some((kill, pressed, gold, normal, die)) = cache.as_ref() else { return false };
        let x = (f64::from(ui.mouse_pos_x()) - c.x) / c.scale;
        let y = (f64::from(ui.mouse_pos_y()) - c.y) / c.scale;
        let over = (0. .. 64.).contains(&x) && (0. .. 58.).contains(&y);
        c.fill([0., 0., 800., 600.], [0., 0., 0., 1.]);
        let mut state = self.kill_flyer_state.borrow_mut();
        if !started && self.kill_flyer_started.replace(false) {
            let mut random = rand::thread_rng();
            use rand::Rng;
            state.reset(&mut |limit| random.gen_range(0..limit));
        }
        if !started {
            c.sprite(Some(if over { pressed } else { kill }), [0., 0., 64., 58.]);
            for fly in &state.flies {
                c.sprite(Some(if fly.gold { gold } else { normal }), [fly.x as f64 - 16., fly.y as f64 - 16., fly.x as f64 + 16., fly.y as f64 + 16.]);
            }
            return over && ui.mouse_clicked(0);
        }
        self.kill_flyer_started.set(true);
        let mut random = rand::thread_rng();
        use rand::Rng;
        state.step(&mut |limit| random.gen_range(0..limit));
        if ui.mouse_clicked(0) { state.click(x as f32, y as f32); }
        for fly in &state.flies {
            if fly.gone { continue; }
            c.sprite(Some(if fly.hit { die } else if fly.gold { gold } else { normal }),
                [fly.x as f64 - 16., fly.y as f64 - 16., fly.x as f64 + 16., fly.y as f64 + 16.]);
        }
        c.text(300., 158., 24., [1., 1., 1., 1.], &format!("{} / {}", state.hits, state.score));
        false
    }

    fn render_composition(&self, ui: ComRc<IUiHost>, text: &str, roles: i32, selected: i32) -> i32 {
        let Some(c) = Canvas::fitted(&ui, None) else { return -1 };
        c.fill([0., 0., 800., 600.], [0., 0., 0., 0.45]);
        c.fill([170., 180., 630., 400.], [0.08, 0.08, 0.08, 0.95]);
        c.text(190., 200., 20., [1., 1., 1., 1.], text);
        let mx = (f64::from(ui.mouse_pos_x()) - c.x) / c.scale;
        let my = (f64::from(ui.mouse_pos_y()) - c.y) / c.scale;
        let mut row = 0;
        for role in 0..5 {
            if roles & (1 << role) == 0 { continue; }
            let y = 250. + row as f64 * 26.;
            let over = (190. .. 610.).contains(&mx) && (y .. y + 24.).contains(&my);
            c.fill([190., y, 610., y + 24.], if selected == role || over {
                [0.28, 0.18, 0.08, 1.]
            } else {
                [0.15, 0.12, 0.08, 1.]
            });
            c.text(200., y + 3., 18., [1., 1., 1., 1.], ["景天", "雪见", "龙葵", "紫萱", "长卿"][role as usize]);
            if over && ui.mouse_clicked(0) { return role; }
            row += 1;
        }
        if ui.mouse_clicked(1) { -2 } else { -1 }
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
        if let Some(elapsed) = self.game_over_elapsed.get() {
            let elapsed = elapsed + dt.max(0.);
            self.game_over_elapsed.set(Some(elapsed));
            let alpha = (elapsed * 0.2).clamp(0., 1.);
            ui.fill_rect(
                0., 0., lw as f32, lh as f32, 243. / 255., 245. / 255., 253. / 255., alpha,
            );
            if let Some(sprite) = self.game_over.borrow().as_ref() {
                let x = ((lw - 256.) * 0.5) as f32;
                let y = if game.is_pal3a() { ((lh - 600.) * 0.5) as f32 } else { 0. };
                let h = if game.is_pal3a() { 600. } else { lh as f32 };
                ui.image_rect_tinted(
                    sprite.com_id(), x, y, x + 256., y + h,
                    sprite.u0(), sprite.v0(), sprite.u1(), sprite.v1(),
                    1., 1., 1., alpha,
                );
            }
            if elapsed >= 4.5 && (ui.mouse_clicked(0) || ui.mouse_clicked(1)) {
                self.set_game_over(false);
                self.set_menu_page(0);
            }
            self.prev_down.set(ui.mouse_down(0));
            return;
        }
        if !self.menu_open.get() {
            self.menu.borrow_mut().on_close(&game);
        }
        let panel = lh * 0.22;
        let s = panel / 128.;
        let x1 = lw + 57. * s;
        let x0 = x1 - panel;
        let y0 = (6. - 38.) * s;
        let y1 = y0 + panel;
        let ax0 = x0 + 16. * s;
        let ay0 = y0 + 42. * s;
        let ax1 = ax0 + 64. * s;
        let ay1 = ay0 + 64. * s;
        let mx = f64::from(ui.mouse_pos_x());
        let my = f64::from(ui.mouse_pos_y());
        let down = ui.mouse_down(0);
        let press = down && !self.prev_down.get();
        let release = !down && self.prev_down.get();
        let over = mx >= ax0 && mx <= ax1 && my >= ay0 && my <= ay1;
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
            c.sprite(
                self.background.as_ref(),
                [x0, y0, x0 + (x1 - x0), y0 + (y1 - y0)],
            );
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
            let hx = x0 + 5. * s;
            let hy = y0 + 17. * s;
            paint_gauge(
                &c,
                self.hp.as_ref(),
                [hx, hy, hx + 64. * s, hy + 64. * s],
                hp,
                37. / 64.,
            );
            let mx = x0 + 6. * s;
            let my = y0 + 54. * s;
            paint_gauge(
                &c,
                self.mp.as_ref(),
                [mx, my, mx + 64. * s, my + 64. * s],
                mp,
                29. / 64.,
            );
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
        let edge = 32.;
        for (i, rect) in [
            [x0, y0, x0 + edge, y0 + edge],
            [x0, y1 - edge, x0 + edge, y1],
            [x1 - edge, y1 - edge, x1, y1],
            [x1 - edge, y0, x1, y0 + edge],
            [x0, y0 + edge, x0 + edge, y1 - edge],
            [x0 + edge, y1 - edge, x1 - edge, y1],
            [x1 - edge, y0 + edge, x1, y1 - edge],
            [x0 + edge, y0, x1 - edge, y0 + edge],
            [x0 + edge, y0 + edge, x1 - edge, y1 - edge],
        ]
        .iter()
        .enumerate()
        {
            c.sprite(self.notes[i].as_ref(), *rect);
        }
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
            self.game_over_elapsed.set(Some(0.));
            if self.game_over.borrow().is_none() {
                *self.game_over.borrow_mut() =
                    self.sprites.load_sprite("/basedata/basedata/ui/GameOver/di.tga");
            }
        } else {
            self.game_over_elapsed.set(None);
        }
    }

    fn is_game_over(&self) -> bool {
        self.game_over_elapsed.get().is_some()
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

fn units(text: &str) -> usize {
    text.chars()
        .map(|ch| if ch.is_ascii() { 1 } else { 2 })
        .sum()
}

fn paint_gauge(
    c: &Canvas,
    sprite: Option<&ComRc<ISprite>>,
    [x0, y0, x1, y1]: [f64; 4],
    fraction: f64,
    visible: f64,
) {
    let Some(sp) = sprite else {
        return;
    };
    if fraction <= 0. {
        return;
    }
    let v1 = f64::from(sp.v1());
    let v0 = v1 - (v1 - f64::from(sp.v0())) * visible * fraction;
    c.sprite_uv(
        sp,
        [x0, y1 - (y1 - y0) * visible * fraction, x1, y1],
        [sp.u0().into(), v0, sp.u1().into(), v1],
    );
}
