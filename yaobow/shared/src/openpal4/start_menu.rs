use std::{cell::RefCell, rc::Rc};

use crosscom::ComRc;
use radiance::{
    comdef::{IApplication, IDirector, IDirectorImpl, ISceneManager, IUiHost, IUiLayerImpl},
    input::{InputEngine, Key},
    ui::{
        ControlKind, UiButtonFocus, UiEvent, UiInputFrame, UiInputMode, UiInputRouter, UiNode,
        UiPadInput, UiPointer, UiRect, UiSurface, UiTree,
    },
    utils::free_view::FreeViewController,
};
use radiance_scripting::comdef::services::{IAudioSource, IUiLayoutHandle};

use crate::loaders::cegui::{
    layout::parse_image_ref,
    ui_tree::{build_ui_tree, layout_visual},
};

use super::{
    comdef::{IPal4SaveSlots, IPal4Service},
    native_ui::{NativeLayout, Rect, SaveRows},
    save_slots::Pal4SaveSlots,
    service::Pal4Service,
    ui_action::ui_action,
};

mod movie_gallery;
mod picture_gallery;
mod title_quiz;
use movie_gallery::MovieGallery;
use picture_gallery::PictureGallery;
use title_quiz::TitleQuiz;

const MAIN_LAYOUT: &str = "/gamedata/ui/layouts/MainWindow.xml";
const LOAD_LAYOUT: &str = "/gamedata/ui/layouts/loadWindow.xml";
const BGM: &str = "p01-1";
const LOAD_SCROLL: u32 = 1_000_000;
const LOAD_UP: u32 = LOAD_SCROLL + 1;
const LOAD_DOWN: u32 = LOAD_SCROLL + 2;
const LOAD_SLOT: u32 = LOAD_SCROLL + 100;
const LOAD_VISIBLE_ROWS: i32 = 4;
const LOAD_PAGE_SIZE: i32 = 10;
const LOAD_LAST_FIRST: i32 = LOAD_PAGE_SIZE - LOAD_VISIBLE_ROWS;
const PAGES: [&str; 10] = [
    "BtnLoad0", "BtnLoad1", "BtnLoad2", "BtnLoad3", "BtnLoad4", "BtnLoad5", "BtnLoad6", "BtnLoad7",
    "BtnLoad8", "BtnLoad9",
];
const LABELS: [&str; 10] = [
    "1~10", "11~20", "21~30", "31~40", "41~50", "51~60", "61~70", "71~80", "81~90", "91~100",
];

#[derive(Default)]
enum Intent {
    #[default]
    None,
    NewGame,
    Exit,
    ReplayMovie(String),
    Load {
        slot: i32,
        first: i32,
    },
}

#[derive(Default)]
struct State {
    intent: Intent,
    load: bool,
    page: i32,
    first: i32,
    selected: i32,
    row_armed: bool,
    slots: Option<ComRc<IPal4SaveSlots>>,
}

impl State {
    fn main_click(&mut self, name: &str, load_available: bool) -> bool {
        match name {
            "BtnNewGame" => self.intent = Intent::NewGame,
            "BtnExit" => self.intent = Intent::Exit,
            "BtnLoadGame" if load_available => {
                self.load = true;
                return true;
            }
            _ => {}
        }
        false
    }

    fn open_load(&mut self, slots: ComRc<IPal4SaveSlots>) {
        (self.page, self.selected, self.first) = slots.inner::<Pal4SaveSlots>().browser_position();
        self.row_armed = false;
        self.slots = Some(slots);
    }

    fn click_row(&mut self, row: i32, slot: i32, readable: bool) {
        if self.row_armed && self.selected == row && readable {
            self.intent = Intent::Load {
                slot,
                first: self.first,
            };
        } else {
            self.selected = row;
            self.row_armed = true;
        }
    }

    fn load_click(&mut self, name: &str) {
        if load_close_button(name) {
            self.load = false;
        }
        if let Some(page) = PAGES.iter().position(|page| *page == name) {
            self.page = page as i32;
            self.first = 0;
            self.selected = -1;
            self.row_armed = false;
        }
    }
}

fn load_close_button(name: &str) -> bool {
    ["Back", "back", "Return", "Cancel", "Close", "Esc", "Exit"]
        .iter()
        .any(|part| name.contains(part))
}

#[derive(Default)]
struct LoadNavigation {
    router: UiInputRouter,
    focus: UiButtonFocus,
}

#[derive(Default)]
struct LoadInput {
    frame: UiInputFrame,
    keyboard_step: isize,
    confirm: bool,
    back: bool,
}

impl LoadInput {
    fn read(ui: &ComRc<IUiHost>, input: &dyn InputEngine) -> Self {
        let pressed = |key| input.get_key_state(key).pressed();
        let keyboard_step = isize::from(pressed(Key::Down) || pressed(Key::Right))
            - isize::from(pressed(Key::Up) || pressed(Key::Left));
        let confirm = pressed(Key::Enter);
        let back = pressed(Key::Escape);
        Self {
            keyboard_step,
            confirm,
            back,
            frame: UiInputFrame {
                pointer: UiPointer::sample_host(ui),
                keyboard_pressed: keyboard_step != 0 || confirm || back,
                pad: UiPadInput::read(input),
                ..UiInputFrame::default()
            },
        }
    }
}

pub(crate) struct Pal4StartMenuDirector {
    service: ComRc<IPal4Service>,
    app: ComRc<IApplication>,
    scenes: ComRc<ISceneManager>,
    input: FreeViewController,
    gallery_input: Rc<RefCell<dyn InputEngine>>,
    asset_path: String,
    layout: Option<ComRc<IUiLayoutHandle>>,
    load_layout: Option<ComRc<IUiLayoutHandle>>,
    main_tree: Rc<RefCell<Option<UiTree>>>,
    load_tree: Rc<RefCell<Option<UiTree>>>,
    load_navigation: Rc<RefCell<LoadNavigation>>,
    gallery: Rc<RefCell<Option<PictureGallery>>>,
    movies: Rc<RefCell<Option<MovieGallery>>>,
    quiz: Rc<RefCell<Option<TitleQuiz>>>,
    bgm: Option<ComRc<IAudioSource>>,
    rows: SaveRows,
    state: Rc<RefCell<State>>,
    scene_pushed: std::cell::Cell<bool>,
}

ComObject_Pal4StartMenuDirector!(super::Pal4StartMenuDirector);

impl Pal4StartMenuDirector {
    pub fn create(
        service: ComRc<IPal4Service>,
        app: ComRc<IApplication>,
        scenes: ComRc<ISceneManager>,
        input: Rc<RefCell<dyn InputEngine>>,
        asset_path: &str,
    ) -> ComRc<IDirector> {
        let layout = service.open_layout(MAIN_LAYOUT);
        let load_layout = service.open_layout(LOAD_LAYOUT);
        let mut main_tree = layout.as_ref().map(build_ui_tree);
        let native = service.inner::<Pal4Service>();
        let unlocked = match native.session_handle().borrow().completed_rounds() {
            Ok(count) => count > 0,
            Err(error) => {
                log::warn!("PAL4 picture gallery unlock: {error:#}");
                false
            }
        };
        if let Some(tree) = &mut main_tree {
            for name in ["BtnPicture", "youxia"] {
                if let Some(node) = tree.find_mut(name) {
                    node.visible = unlocked;
                }
            }
        }
        let gallery = if unlocked {
            match PictureGallery::load(&service) {
                Ok(gallery) => Some(gallery),
                Err(error) => {
                    log::warn!("PAL4 picture gallery: {error:#}");
                    if let Some(node) = main_tree
                        .as_mut()
                        .and_then(|tree| tree.find_mut("BtnPicture"))
                    {
                        node.enabled = false;
                    }
                    None
                }
            }
        } else {
            None
        };
        let quiz = match TitleQuiz::load(&service) {
            Ok(quiz) => Some(quiz),
            Err(error) => {
                log::warn!("PAL4 title quiz: {error:#}");
                if let Some(node) = main_tree
                    .as_mut()
                    .and_then(|tree| tree.find_mut("BtnQuest"))
                {
                    node.enabled = false;
                }
                None
            }
        };
        let movies = match MovieGallery::load(&service) {
            Ok(movies) => Some(movies),
            Err(error) => {
                log::warn!("PAL4 movie preview: {error:#}");
                if let Some(node) = main_tree
                    .as_mut()
                    .and_then(|tree| tree.find_mut("BtnMovie"))
                {
                    node.enabled = false;
                }
                None
            }
        };
        let mut load_tree = load_layout.as_ref().map(build_load_tree);
        if let Some(tree) = &mut load_tree {
            for hidden in ["ImgSelectMask", "StaticSelectMask"] {
                if let Some(node) = tree.find_mut(hidden) {
                    node.visible = false;
                }
            }
        }
        let bgm = service.load_music(BGM);
        let rows = SaveRows::new(load_layout.clone(), "ImgSelectMask");
        ComRc::from_object(Self {
            service,
            app,
            scenes,
            input: FreeViewController::new(input.clone()),
            gallery_input: input,
            asset_path: asset_path.into(),
            layout,
            load_layout,
            main_tree: Rc::new(RefCell::new(main_tree)),
            load_tree: Rc::new(RefCell::new(load_tree)),
            load_navigation: Rc::default(),
            gallery: Rc::new(RefCell::new(gallery)),
            movies: Rc::new(RefCell::new(movies)),
            quiz: Rc::new(RefCell::new(quiz)),
            bgm,
            rows,
            state: Rc::new(RefCell::new(State {
                selected: -1,
                ..State::default()
            })),
            scene_pushed: std::cell::Cell::new(false),
        })
    }
}

impl IDirectorImpl for Pal4StartMenuDirector {
    fn activate(&self) {
        if let Some(bgm) = &self.bgm {
            bgm.play(true);
        }
        if let Some(scene) = self.service.load_menu_scene() {
            self.scenes.push_scene(scene);
            if let Some(camera) = self.scenes.camera() {
                camera.set_position(20., 280., 550.);
                camera.look_at(20., 370., 0.);
                camera.set_fov(60_f32.to_radians());
            }
            self.scene_pushed.set(true);
        }
    }

    fn deactivate(&self) {
        if let Some(movies) = self.movies.borrow_mut().as_mut() {
            movies.close();
        }
        if self.scene_pushed.replace(false) {
            self.scenes.pop_scene();
        }
        if let Some(bgm) = &self.bgm {
            bgm.stop();
        }
    }

    fn update(&self, _dt: f32) -> Option<ComRc<IDirector>> {
        let intent = std::mem::take(&mut self.state.borrow_mut().intent);
        match intent {
            Intent::None => None,
            Intent::NewGame => Some(self.service.enter_new_game(&self.asset_path)),
            Intent::ReplayMovie(file) => {
                if let Some(movies) = self.movies.borrow_mut().as_mut() {
                    match self
                        .service
                        .inner::<Pal4Service>()
                        .replay_title_movie(&file)
                    {
                        Ok(movie) => movies.play(movie),
                        Err(error) => log::warn!("PAL4 title movie {file}: {error:#}"),
                    }
                }
                None
            }
            Intent::Load { slot, first } => {
                {
                    let state = self.state.borrow();
                    if let Some(slots) = &state.slots {
                        slots
                            .inner::<Pal4SaveSlots>()
                            .remember_browser_position(slot, first);
                    }
                }
                Some(self.service.enter_load_game(&self.asset_path, slot))
            }
            Intent::Exit => {
                self.app.request_exit();
                None
            }
        }
    }
}

impl IUiLayerImpl for Pal4StartMenuDirector {
    fn render(&self, ui: ComRc<IUiHost>, dt: f32) {
        if let Some(bgm) = &self.bgm {
            bgm.update();
        }
        if let Some(scene) = self.scenes.scene() {
            self.input.update(scene, dt);
        }
        let paint_ui = ui.clone();
        let layout = self.layout.clone();
        let load_layout = self.load_layout.clone();
        let main_tree = self.main_tree.clone();
        let load_tree = self.load_tree.clone();
        let load_navigation = self.load_navigation.clone();
        let gallery = self.gallery.clone();
        let movies = self.movies.clone();
        let quiz = self.quiz.clone();
        let gallery_input = self.gallery_input.clone();
        let load_available = load_layout.is_some();
        let rows = self.rows.clone();
        let state = self.state.clone();
        let service = self.service.clone();
        ui.window_fullscreen(
            "##pal4_start_menu",
            128,
            ui_action(move || {
                let mut gallery = gallery.borrow_mut();
                let mut movies = movies.borrow_mut();
                let mut quiz = quiz.borrow_mut();
                let load = state.borrow().load;
                if let Some(gallery) = gallery.as_mut().filter(|gallery| gallery.is_open()) {
                    gallery.paint(&paint_ui, &service, &*gallery_input.borrow());
                } else if let Some(movies) = movies.as_mut().filter(|movies| movies.is_open()) {
                    if let Some(file) = movies.paint(&paint_ui, &service, &*gallery_input.borrow())
                    {
                        state.borrow_mut().intent = Intent::ReplayMovie(file);
                    }
                } else if let Some(quiz) = quiz.as_mut().filter(|quiz| quiz.is_open()) {
                    quiz.paint(&paint_ui, &service);
                } else if load {
                    if let (Some(layout), Some(tree)) =
                        (&load_layout, load_tree.borrow_mut().as_mut())
                    {
                        let input = LoadInput::read(&paint_ui, &*gallery_input.borrow());
                        paint_load(
                            &paint_ui,
                            layout,
                            tree,
                            &rows,
                            &state,
                            &mut load_navigation.borrow_mut(),
                            input,
                            |id| play_button_click(layout, id, &service),
                        );
                    } else {
                        missing(
                            &paint_ui,
                            "PAL4 load menu: layout loadWindow.xml not found.",
                        );
                    }
                } else if let (Some(layout), Some(tree)) =
                    (&layout, main_tree.borrow_mut().as_mut())
                {
                    match paint_main(&paint_ui, layout, tree, &state, &service, load_available) {
                        Some(TitlePanel::Gallery) => {
                            if let Some(gallery) = gallery.as_mut() {
                                gallery.open();
                            }
                        }
                        Some(TitlePanel::Quiz) => {
                            if let Some(quiz) = quiz.as_mut() {
                                quiz.open();
                            }
                        }
                        Some(TitlePanel::Movies) => {
                            if let Some(movies) = movies.as_mut() {
                                movies.open(service.inner::<Pal4Service>());
                            }
                        }
                        None => {}
                    }
                } else {
                    missing(
                        &paint_ui,
                        "PAL4 start menu: layout MainWindow.xml not found.",
                    );
                }
            }),
        );
    }
}

fn missing(ui: &ComRc<IUiHost>, message: &str) {
    ui.set_cursor_pos(20., 20.);
    ui.text(message);
}

fn fit(ui: &ComRc<IUiHost>, layout: &ComRc<IUiLayoutHandle>) -> (Rect, f32) {
    Rect::viewport(ui).fit(layout.native_width() as f32, layout.native_height() as f32)
}

fn build_load_tree(layout: &ComRc<IUiLayoutHandle>) -> UiTree {
    let mut tree = build_ui_tree(layout);
    let list = NativeLayout(Some(layout.clone())).rect("List");
    if list.w <= 0. || list.h <= 0. {
        log::warn!("PAL4 title load browser is missing its List bounds");
        return tree;
    }
    let mut area = UiNode::new(
        LOAD_SCROLL,
        "SaveList",
        UiRect::new(list.x, list.y, list.w, list.h),
        ControlKind::ScrollArea {
            value: 0.,
            max: LOAD_LAST_FIRST as f32,
        },
    );
    let mut button = |id, name, bounds: Rect| {
        let mut node = UiNode::new(
            id,
            name,
            UiRect::new(bounds.x - list.x, bounds.y - list.y, bounds.w, bounds.h),
            ControlKind::Button {
                hover_sound: None,
                click_sound: None,
                selected: false,
            },
        );
        node.press_on_hover_while_held = true;
        area.children.push(node);
    };
    for row in 0..LOAD_VISIBLE_ROWS {
        button(
            LOAD_SLOT + row as u32 + 1,
            "SaveSlot",
            SaveRows::row(list, row),
        );
    }
    button(LOAD_UP, "SaveListUp", SaveRows::arrow(list, 0));
    button(LOAD_DOWN, "SaveListDown", SaveRows::arrow(list, 1));
    tree.push_root(area);
    tree
}

fn build_title_tree(layout: &ComRc<IUiLayoutHandle>, dynamic: &str) -> UiTree {
    let tree = build_ui_tree(layout);
    let mut nodes = tree.roots().to_vec();
    for id in 0..layout.window_count() {
        let name = layout.window_name(id);
        if tree.node(id as u32).is_some() {
            continue;
        }
        let background = ["olBackgroundImage", "BackgroundImage"]
            .iter()
            .find_map(|prop| parse_image_ref(layout.window_property(id, prop)));
        if name != dynamic && background.is_none() {
            continue;
        }
        let mut parent = id;
        let mut hidden = false;
        while parent >= 0 {
            hidden |= layout
                .window_property(parent, "Visible")
                .eq_ignore_ascii_case("false");
            parent = layout.window_parent(parent);
        }
        if hidden && name != dynamic {
            continue;
        }
        let mut node = UiNode::new(
            id as u32,
            name,
            UiRect::new(
                layout.window_rect(id, 0),
                layout.window_rect(id, 1),
                layout.window_rect(id, 2),
                layout.window_rect(id, 3),
            ),
            ControlKind::Static,
        );
        node.visible = !hidden;
        if let Some(reference) = background {
            node.visual = layout_visual(layout, &reference.set, &reference.image);
        }
        node.caption_style.color = std::array::from_fn(|i| layout.window_text_color(id, i as i32));
        nodes.push(node);
    }
    // The draw list omits empty placeholders; place them back at their XML depth and z-order.
    nodes.sort_by_cached_key(|node| {
        let mut order = Vec::new();
        let mut id = node.id as i32;
        while id >= 0 {
            order.push((
                layout
                    .window_property(id, "AlwaysOnTop")
                    .eq_ignore_ascii_case("true"),
                id,
            ));
            id = layout.window_parent(id);
        }
        order.reverse();
        order
    });
    UiTree::from_roots(nodes)
}

fn play_button_click(layout: &ComRc<IUiLayoutHandle>, id: u32, service: &ComRc<IPal4Service>) {
    if layout.window_type(id as i32) == "OiramLook/Button" {
        service.inner::<Pal4Service>().play_title_cue("WA01");
    }
}

enum TitlePanel {
    Gallery,
    Movies,
    Quiz,
}

fn paint_main(
    ui: &ComRc<IUiHost>,
    layout: &ComRc<IUiLayoutHandle>,
    tree: &mut UiTree,
    state: &RefCell<State>,
    service: &ComRc<IPal4Service>,
    load_available: bool,
) -> Option<TitlePanel> {
    let (fitted, scale) = fit(ui, layout);
    if scale <= 0. {
        return None;
    }
    let events = tree.render(ui, [fitted.x, fitted.y], scale, UiPointer::sample_host(ui));
    for event in events {
        if let UiEvent::Clicked { id, name } = event {
            if name == "BtnLoadGame" && !load_available {
                continue;
            }
            let panel = match name.as_str() {
                "BtnPicture" => Some(TitlePanel::Gallery),
                "BtnMovie" => Some(TitlePanel::Movies),
                "BtnQuest" => Some(TitlePanel::Quiz),
                _ => None,
            };
            if panel.is_some() {
                play_button_click(layout, id, service);
                return panel;
            }
            let mut state = state.borrow_mut();
            if state.main_click(&name, load_available) {
                state.open_load(service.save_slots());
            }
            play_button_click(layout, id, service);
        }
    }
    None
}

#[allow(clippy::too_many_arguments)]
fn paint_load(
    ui: &ComRc<IUiHost>,
    layout: &ComRc<IUiLayoutHandle>,
    tree: &mut UiTree,
    rows: &SaveRows,
    state: &RefCell<State>,
    navigation: &mut LoadNavigation,
    input: LoadInput,
    play_click: impl Fn(u32),
) {
    let (fitted, scale) = fit(ui, layout);
    if scale <= 0. {
        return;
    }
    let (slots, page, first) = {
        let state = state.borrow();
        (state.slots.clone(), state.page, state.first)
    };
    if let Some(area) = tree.node_mut(LOAD_SCROLL) {
        area.enabled = slots.is_some();
        if let ControlKind::ScrollArea { value, .. } = &mut area.kind {
            *value = first as f32;
        }
        for (row, node) in area
            .children
            .iter_mut()
            .take(LOAD_VISIBLE_ROWS as usize)
            .enumerate()
        {
            node.enabled = slots.is_some();
            node.binding_key = Some((page * LOAD_PAGE_SIZE + first + row as i32 + 1) as u64);
        }
        for arrow in area.children.iter_mut().skip(LOAD_VISIBLE_ROWS as usize) {
            arrow.enabled = slots.is_some();
        }
    }
    let origin = [fitted.x, fitted.y];
    let routed = navigation.router.route(tree, input.frame, true);
    let keyboard = routed.mode == Some(UiInputMode::Keyboard);
    let show_focus = keyboard || routed.mode == Some(UiInputMode::Pad);
    let cancel = routed.back || (keyboard && input.back);
    let mut order: Vec<_> = tree
        .node(LOAD_SCROLL)
        .into_iter()
        .flat_map(|area| area.children.iter().map(|node| node.id))
        .collect();
    order.extend(PAGES.iter().filter_map(|name| tree.find_id(name)));
    if let Some(close) = find_load_close(tree.roots()) {
        order.push(close);
    }
    if let Some([x, y]) = routed.focus_pointer
        && let Some(id) = tree.pointer_target(origin, scale, x, y)
    {
        navigation.focus.select(tree, &order, id);
    }
    let [x, y] = routed.direction;
    let step = if keyboard {
        input.keyboard_step
    } else if y != 0 {
        -isize::from(y)
    } else {
        isize::from(x)
    };
    if step != 0 {
        navigation.focus.step(tree, &order, step, true);
    } else if show_focus && navigation.focus.selected(tree, &order).is_none() {
        navigation.focus.step(tree, &order, 0, false);
    }
    navigation.focus.sync(tree, &order, show_focus);
    if cancel {
        state.borrow_mut().load = false;
        tree.reset_pointer();
    }
    let activate = (!cancel && (routed.confirm || (keyboard && input.confirm)))
        .then(|| navigation.focus.selected(tree, &order))
        .flatten();
    let pointer = if cancel {
        UiPointer::disabled()
    } else {
        routed.pointer
    };
    let (frame, events) = tree.update_frame(ui, origin, [scale; 2], pointer, activate);
    for event in &events {
        if let UiEvent::Clicked { id, name } = event
            && *id < LOAD_SCROLL
        {
            state.borrow_mut().load_click(name);
            play_click(*id);
        }
    }
    tree.paint_frame(ui, &frame);
    let Some(slots) = slots else { return };
    let (page, first, selected) = {
        let state = state.borrow();
        (state.page, state.first, state.selected)
    };
    if let Some(area) = tree.node(LOAD_SCROLL) {
        let list = Rect {
            x: area.rect.x,
            y: area.rect.y,
            w: area.rect.width,
            h: area.rect.height,
        };
        rows.paint(
            ui, &slots, list, page, first, selected, fitted.x, fitted.y, scale,
        );
        if show_focus
            && let Some(id) = navigation.focus.selected(tree, &order)
            && area.children.iter().any(|child| child.id == id)
            && let Some(rect) = tree.screen_rect(id, origin, scale)
        {
            ui.draw_outline(rect, 2. * scale, [1., 0.9, 0.55, 1.]);
        }
    }
    // The title browser displays row and arrow changes on the next frame.
    let mut wheel_first = None;
    for event in events {
        match event {
            UiEvent::Clicked { id: LOAD_UP, .. } => state.borrow_mut().first = (first - 1).max(0),
            UiEvent::Clicked { id: LOAD_DOWN, .. } => {
                state.borrow_mut().first = (first + 1).min(LOAD_LAST_FIRST)
            }
            UiEvent::Clicked { id, .. }
                if let Some(slot) = tree.node(id).and_then(|node| node.binding_key) =>
            {
                let slot = slot as i32;
                let row = (slot - 1) % LOAD_PAGE_SIZE;
                state
                    .borrow_mut()
                    .click_row(row, slot, slots.status(slot) == 1);
            }
            UiEvent::ScrollChanged {
                id: LOAD_SCROLL,
                value,
                ..
            } => wheel_first = Some(value as i32),
            _ => {}
        }
    }
    if let Some(first) = wheel_first {
        state.borrow_mut().first = first;
    }
    if !state.borrow().load {
        tree.reset_pointer();
        *navigation = LoadNavigation::default();
    }
    let art = NativeLayout(Some(layout.clone()));
    for (page_index, name) in PAGES.iter().enumerate() {
        let anchor = art.draw_rect(name).unwrap_or(Rect {
            x: layout.native_width() as f32 * 0.25,
            y: layout.native_height() as f32 * 0.30,
            w: layout.native_width() as f32 * 0.50,
            h: layout.native_height() as f32 * 0.40,
        });
        if anchor.w <= 0. || anchor.h <= 0. {
            continue;
        }
        let label = LABELS[page_index];
        let label_w = ui.calc_text_size_x(label);
        let label_h = ui.calc_text_size_y(label);
        ui.set_cursor_pos(
            fitted.x + (anchor.x + (anchor.w - label_w / scale) * 0.5) * scale,
            fitted.y + (anchor.y + (anchor.h - label_h / scale) * 0.5) * scale,
        );
        let (r, g, b) = if page_index as i32 == page {
            (0., 0.3, 0.6)
        } else {
            (0.1, 0.1, 0.1)
        };
        let text_ui = ui.clone();
        let label = label.to_owned();
        ui.style_color(0, r, g, b, 1., ui_action(move || text_ui.text(&label)));
    }
}

fn find_load_close(nodes: &[UiNode]) -> Option<u32> {
    nodes
        .iter()
        .filter(|node| node.visible && node.enabled)
        .find_map(|node| {
            if matches!(node.kind, ControlKind::Button { .. }) && load_close_button(&node.name) {
                Some(node.id)
            } else {
                find_load_close(&node.children)
            }
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        loaders::cegui::ui_layout_handle::UiLayoutHandle,
        openpal4::platforms::tests::UnrenderedFactory,
    };
    use mini_fs::{MiniFs, RamFs};
    use radiance_scripting::services::{
        texture_cache::ImguiTextureCache,
        ui_host_recording::{RecordingUiHost, UiCall},
    };

    fn load_browser_layout() -> ComRc<IUiLayoutHandle> {
        let mut files = RamFs::new();
        files.touch(
            LOAD_LAYOUT.trim_start_matches('/'),
            br#"<GUILayout>
                <Window Type="DefaultWindow" Name="List">
                    <Property Name="UnifiedAreaRect" Value="{{0,10},{0,20},{0,650},{0,420}}" />
                </Window>
            </GUILayout>"#
                .as_slice(),
        );
        let vfs = MiniFs::new(false).mount("/", files);
        let cache = Rc::new(RefCell::new(ImguiTextureCache::new(Rc::new(
            UnrenderedFactory(false),
        ))));
        UiLayoutHandle::try_create(&vfs, LOAD_LAYOUT, cache).unwrap()
    }

    #[test]
    fn title_load_browser_pointer_and_draw_baseline() {
        let layout = load_browser_layout();
        assert_eq!((layout.native_width(), layout.native_height()), (800, 600));
        let rows = SaveRows::new(Some(layout.clone()), "ImgSelectMask");

        for ((width, height), origin, scale) in [((800, 600), 0., 1.), ((1800, 1200), 100., 2.)] {
            let (recorder, ui) = RecordingUiHost::create();
            recorder.set_display_size(width, height);
            let state = RefCell::new(State {
                load: true,
                ..State::default()
            });
            state.borrow_mut().open_load(Pal4SaveSlots::empty());
            let mut tree = build_load_tree(&layout);
            let mut navigation = LoadNavigation::default();
            let mut frame = |x, y, down, wheel| {
                *recorder.mouse_pos.borrow_mut() = (origin + x * scale, y * scale);
                recorder.mouse_clicked_buttons.borrow_mut()[0] =
                    down && !*recorder.mouse_is_down.borrow();
                recorder.set_mouse_down(down);
                recorder.set_mouse_wheel(wheel);
                recorder.calls.borrow_mut().clear();
                let input = LoadInput {
                    frame: UiInputFrame {
                        pointer: UiPointer::sample_host(&ui),
                        ..UiInputFrame::default()
                    },
                    ..LoadInput::default()
                };
                paint_load(
                    &ui,
                    &layout,
                    &mut tree,
                    &rows,
                    &state,
                    &mut navigation,
                    input,
                    |_| {
                        panic!("fixture has no layout buttons");
                    },
                );
            };

            frame(0., 0., false, 0.);
            {
                let calls = recorder.calls.borrow();
                assert!(calls.contains(&UiCall::ClipRect {
                    x0: origin + 10. * scale,
                    y0: 20. * scale,
                    x1: origin + 650. * scale,
                    y1: 420. * scale,
                }));
                let numbers: Vec<_> = calls
                    .iter()
                    .filter_map(|call| match call {
                        UiCall::TextAt { x, y, s, .. } => Some((*x, *y, s.as_str())),
                        _ => None,
                    })
                    .collect();
                assert_eq!(
                    numbers,
                    ["1", "2", "3", "4"]
                        .into_iter()
                        .enumerate()
                        .map(|(i, label)| (
                            origin + 19. * scale,
                            (81. + i as f32 * 91.) * scale,
                            label
                        ))
                        .collect::<Vec<_>>(),
                );
            }

            frame(40., 150., true, 0.);
            frame(0., 0., false, 0.);
            assert_eq!(state.borrow().selected, 0);

            // The existing title browser can acquire a row while already held.
            frame(0., 0., true, 0.);
            frame(40., 150., true, 0.);
            assert_eq!(state.borrow().selected, 0);
            frame(40., 150., false, 0.);
            assert_eq!(state.borrow().selected, 1);
            assert!(matches!(state.borrow().intent, Intent::None));

            frame(0., 0., false, -1.);
            assert_eq!(state.borrow().first, 0);
            for _ in 0..7 {
                frame(40., 150., false, -1.);
            }
            assert_eq!(state.borrow().first, 6);
            frame(630., 30., true, 0.);
            frame(630., 30., false, 0.);
            assert_eq!(state.borrow().first, 5);

            frame(40., 55., true, 0.);
            frame(40., 55., true, -1.);
            assert_eq!(state.borrow().first, 6);
            frame(40., 55., false, 0.);
            assert_eq!(
                state.borrow().selected,
                1,
                "a rebound row must not activate"
            );
            assert_eq!(recorder.press_latch.get(), -1);
        }
    }

    #[test]
    fn title_load_browser_routes_pad_selection_and_keyboard_cancel() {
        let layout = load_browser_layout();
        let rows = SaveRows::new(Some(layout.clone()), "ImgSelectMask");
        let state = RefCell::new(State {
            load: true,
            ..State::default()
        });
        state.borrow_mut().open_load(Pal4SaveSlots::empty());
        let mut tree = build_load_tree(&layout);
        let mut navigation = LoadNavigation::default();
        let (recorder, ui) = RecordingUiHost::create();
        recorder.set_display_size(800, 600);
        let mut frame = |input| {
            paint_load(
                &ui,
                &layout,
                &mut tree,
                &rows,
                &state,
                &mut navigation,
                input,
                |_| {
                    panic!("fixture has no layout buttons");
                },
            );
        };
        let down = || LoadInput {
            frame: UiInputFrame {
                pad: UiPadInput {
                    direction: [0, -1],
                    ..UiPadInput::default()
                },
                ..UiInputFrame::default()
            },
            ..LoadInput::default()
        };
        frame(down());
        frame(down());
        frame(LoadInput {
            frame: UiInputFrame {
                pad: UiPadInput {
                    confirm: true,
                    ..UiPadInput::default()
                },
                ..UiInputFrame::default()
            },
            ..LoadInput::default()
        });
        assert_eq!(state.borrow().selected, 1);
        assert!(matches!(state.borrow().intent, Intent::None));
        frame(LoadInput {
            frame: UiInputFrame {
                keyboard_pressed: true,
                ..UiInputFrame::default()
            },
            back: true,
            ..LoadInput::default()
        });
        assert!(!state.borrow().load);
    }

    #[test]
    fn native_start_menu_intents_and_load_browser() {
        let mut state = State {
            selected: -1,
            ..State::default()
        };
        assert!(!state.main_click("BtnLoadGame", false));
        assert!(!state.load);
        assert!(state.main_click("BtnLoadGame", true));
        assert!(state.load);
        state.first = 5;
        state.click_row(7, 8, true);
        state.load_click("BtnLoad9");
        assert_eq!(state.page, 9);
        assert_eq!(state.first, 0);
        assert_eq!(state.selected, -1);
        assert!(!state.row_armed);
        state.load_click("BtnClose");
        assert!(!state.load);
        state.main_click("BtnMovie", true);
        assert!(matches!(state.intent, Intent::None));
        state.main_click("BtnNewGame", true);
        assert!(matches!(state.intent, Intent::NewGame));
        state.main_click("BtnExit", true);
        assert!(matches!(state.intent, Intent::Exit));
    }

    #[test]
    fn remembered_row_does_not_bypass_title_load_activation() {
        let mut state = State::default();
        state.open_load(Pal4SaveSlots::empty());
        assert_eq!((state.page, state.selected, state.first), (0, 0, 0));
        state.click_row(0, 1, false);
        state.click_row(0, 1, false);
        assert!(matches!(state.intent, Intent::None));

        state.open_load(Pal4SaveSlots::empty());
        state.click_row(0, 1, true);
        assert!(matches!(state.intent, Intent::None));
        state.click_row(0, 1, true);
        assert!(matches!(state.intent, Intent::Load { slot: 1, first: 0 }));
    }
}
