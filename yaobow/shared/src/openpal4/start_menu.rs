use std::{cell::RefCell, rc::Rc};

use crosscom::ComRc;
use radiance::{
    comdef::{IApplication, IDirector, IDirectorImpl, ISceneManager, IUiHost, IUiLayerImpl},
    input::InputEngine,
    ui::{ControlKind, UiEvent, UiNode, UiPointer, UiRect, UiTree},
    utils::free_view::FreeViewController,
};
use radiance_scripting::comdef::services::{IAudioSource, IUiLayoutHandle};

use crate::loaders::cegui::{
    layout::parse_image_ref,
    ui_tree::{build_ui_tree, layout_visual},
};

use super::{
    comdef::{IPal4SaveSlots, IPal4Service},
    native_ui::{NativeLayout, Rect, SaveRows, end_press, track_press},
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
const SLOT_KEY: i32 = 1_000_000;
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
        if ["Back", "back", "Return", "Cancel", "Close", "Esc", "Exit"]
            .iter()
            .any(|part| name.contains(part))
        {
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
        let mut load_tree = load_layout.as_ref().map(build_ui_tree);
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
                        paint_load(&paint_ui, layout, tree, &rows, &state, &service);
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
                end_press(&paint_ui);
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

fn paint_load(
    ui: &ComRc<IUiHost>,
    layout: &ComRc<IUiLayoutHandle>,
    tree: &mut UiTree,
    rows: &SaveRows,
    state: &RefCell<State>,
    service: &ComRc<IPal4Service>,
) {
    let (fitted, scale) = fit(ui, layout);
    if scale <= 0. {
        return;
    }
    let art = NativeLayout(Some(layout.clone()));
    let list = art.rect("List");
    let x = (ui.mouse_pos_x() - fitted.x) / scale;
    let y = (ui.mouse_pos_y() - fitted.y) / scale;
    let down = ui.mouse_down(0);
    let events = tree.render(ui, [fitted.x, fitted.y], scale, UiPointer::sample_host(ui));
    for event in events {
        if let UiEvent::Clicked { id, name } = event {
            state.borrow_mut().load_click(&name);
            play_button_click(layout, id, service);
        }
    }

    let (slots, page, first, selected) = {
        let state = state.borrow();
        (state.slots.clone(), state.page, state.first, state.selected)
    };
    let Some(slots) = slots else { return };
    rows.paint(
        ui, &slots, list, page, first, selected, fitted.x, fitted.y, scale,
    );
    for visible in 0..4 {
        let index = first + visible;
        let slot = page * 10 + index + 1;
        let rect = SaveRows::row(list, visible);
        track_press(ui, SLOT_KEY + slot, rect.contains(x, y), down, || {
            state
                .borrow_mut()
                .click_row(index, slot, slots.status(slot) == 1);
        });
    }
    for direction in 0..2 {
        let rect = SaveRows::arrow(list, direction);
        track_press(
            ui,
            SLOT_KEY + 201 + direction,
            rect.contains(x, y),
            down,
            || {
                let mut state = state.borrow_mut();
                state.first = (state.first + if direction == 0 { -1 } else { 1 }).clamp(0, 6);
            },
        );
    }
    if list.contains(x, y) {
        let wheel = ui.mouse_wheel();
        if wheel > 0. {
            state.borrow_mut().first = (first - 1).max(0);
        }
        if wheel < 0. {
            state.borrow_mut().first = (first + 1).min(6);
        }
    }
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

#[cfg(test)]
mod tests {
    use super::*;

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
        state.load_click("BtnLoad9");
        assert_eq!(state.page, 9);
        assert_eq!(state.first, 0);
        assert_eq!(state.selected, -1);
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
