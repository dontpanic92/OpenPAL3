use std::{cell::RefCell, rc::Rc};

use anyhow::Context;
use crosscom::ComRc;
use radiance::{
    comdef::{IApplication, IDirector, IDirectorImpl, ISceneManager, IUiHost, IUiLayerImpl},
    input::{InputEngine, Key},
    ui::{
        ControlKind, UiBoundList, UiEvent, UiInputFrame, UiModal, UiModalRoute, UiNavigationKeys,
        UiNode, UiOrderedNavigation, UiPadInput, UiPointer, UiRect, UiSurface, UiTree, UiTreeFrame,
        UiVisual,
    },
    utils::free_view::FreeViewController,
};
use radiance_scripting::comdef::services::{IAudioSource, IUiLayoutHandle};

use crate::loaders::cegui::ui_tree::build_ui_tree;

use super::{
    comdef::{IPal4SaveSlots, IPal4Service},
    common_dialog::{self, CommonDialog, DialogButtons, DialogResult},
    native_ui::{ListPainter, NativeLayout, Rect, SaveRowWindow, SaveRows, build_title_tree},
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
const LOAD_MESSAGE: i32 = 229;
const BGM: &str = "p01-1";
const LOAD_SCROLL: u32 = 1_000_000;
const LOAD_UP: u32 = LOAD_SCROLL + 1;
const LOAD_DOWN: u32 = LOAD_SCROLL + 2;
const LOAD_BACKGROUND: u32 = LOAD_SCROLL + 3;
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
        self.slots = Some(slots);
    }

    fn load_click(&mut self, name: &str) {
        if load_close_button(name) {
            self.load = false;
        }
        if let Some(page) = PAGES.iter().position(|page| *page == name) {
            self.page = page as i32;
            self.first = 0;
            self.selected = -1;
        }
    }
}

fn load_close_button(name: &str) -> bool {
    ["Back", "back", "Return", "Cancel", "Close", "Esc", "Exit"]
        .iter()
        .any(|part| name.contains(part))
}

#[derive(Clone, Copy, Default)]
struct LoadInput {
    frame: UiInputFrame,
    keys: UiNavigationKeys,
}

impl LoadInput {
    fn read(pointer: UiPointer, input: &dyn InputEngine) -> Self {
        let pressed = |key| input.get_key_state(key).pressed();
        let keyboard_step = isize::from(pressed(Key::Down) || pressed(Key::Right))
            - isize::from(pressed(Key::Up) || pressed(Key::Left));
        let confirm = pressed(Key::Enter);
        let back = pressed(Key::Escape);
        Self {
            keys: UiNavigationKeys {
                step: keyboard_step,
                confirm,
                back,
            },
            frame: UiInputFrame {
                pointer,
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
    main_tree: Rc<RefCell<Option<UiTree>>>,
    load_browser: Rc<RefCell<Option<LoadBrowser>>>,
    gallery: Rc<RefCell<Option<PictureGallery>>>,
    movies: Rc<RefCell<Option<MovieGallery>>>,
    quiz: Rc<RefCell<Option<TitleQuiz>>>,
    bgm: Option<ComRc<IAudioSource>>,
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
        let load_browser = load_layout.and_then(|layout| match load_confirmation(&service) {
            Ok(confirmation) => Some(LoadBrowser::new(layout, confirmation)),
            Err(error) => {
                log::warn!("PAL4 title load confirmation: {error:#}");
                if let Some(node) = main_tree
                    .as_mut()
                    .and_then(|tree| tree.find_mut("BtnLoadGame"))
                {
                    node.enabled = false;
                }
                None
            }
        });
        let bgm = service.load_music(BGM);
        ComRc::from_object(Self {
            service,
            app,
            scenes,
            input: FreeViewController::new(input.clone()),
            gallery_input: input,
            asset_path: asset_path.into(),
            layout,
            main_tree: Rc::new(RefCell::new(main_tree)),
            load_browser: Rc::new(RefCell::new(load_browser)),
            gallery: Rc::new(RefCell::new(gallery)),
            movies: Rc::new(RefCell::new(movies)),
            quiz: Rc::new(RefCell::new(quiz)),
            bgm,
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
        let main_tree = self.main_tree.clone();
        let load_browser = self.load_browser.clone();
        let gallery = self.gallery.clone();
        let movies = self.movies.clone();
        let quiz = self.quiz.clone();
        let gallery_input = self.gallery_input.clone();
        let load_available = load_browser.borrow().is_some();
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
                let pointer = UiPointer::sample_host(&paint_ui);
                if let Some(gallery) = gallery.as_mut().filter(|gallery| gallery.is_open()) {
                    gallery.paint(&paint_ui, &service, &*gallery_input.borrow(), pointer);
                } else if let Some(movies) = movies.as_mut().filter(|movies| movies.is_open()) {
                    if let Some(file) =
                        movies.paint(&paint_ui, &service, &*gallery_input.borrow(), pointer)
                    {
                        state.borrow_mut().intent = Intent::ReplayMovie(file);
                    }
                } else if let Some(quiz) = quiz.as_mut().filter(|quiz| quiz.is_open()) {
                    quiz.paint(&paint_ui, &service, pointer);
                } else if load {
                    if let Some(browser) = load_browser.borrow_mut().as_mut() {
                        let native = service.inner::<Pal4Service>();
                        let input = native.title_load_input(&gallery_input);
                        let input = LoadInput::read(pointer, &*input.borrow());
                        browser.run_frame(&paint_ui, &mut state.borrow_mut(), input, |cue| {
                            native.play_title_cue(cue)
                        });
                    } else {
                        missing(
                            &paint_ui,
                            "PAL4 load menu: layout loadWindow.xml not found.",
                        );
                    }
                } else if let (Some(layout), Some(tree)) =
                    (&layout, main_tree.borrow_mut().as_mut())
                {
                    match paint_main(
                        &paint_ui,
                        layout,
                        tree,
                        &state,
                        &service,
                        load_available,
                        pointer,
                    ) {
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
    area.custom_paint = true;
    let mut background = UiNode::new(
        LOAD_BACKGROUND,
        "SaveListBackground",
        UiRect::new(0., 0., list.w, list.h),
        ControlKind::Button {
            hover_sound: None,
            click_sound: None,
            selected: false,
        },
    );
    background.report_pointer_press = true;
    area.children.push(background);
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
        node.report_pointer_press = id > LOAD_SLOT;
        node.press_on_hover_while_held = !node.report_pointer_press;
        node.focus_visual = UiVisual::Outline {
            color: [1., 0.9, 0.55, 1.],
            thickness: 2.,
        };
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

fn load_confirmation(service: &ComRc<IPal4Service>) -> anyhow::Result<CommonDialog> {
    let catalog = service.inner::<Pal4Service>().title_gameplay_catalog()?;
    let message = catalog
        .game_strings
        .get(&LOAD_MESSAGE)
        .context("missing GameString 229")?;
    let layout = service
        .open_layout(common_dialog::LAYOUT)
        .context(common_dialog::LAYOUT)?;
    let mut dialog = CommonDialog::from_layout(layout, DialogButtons::YesNo)?;
    dialog.set_message(message, false);
    Ok(dialog)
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
    pointer: UiPointer,
) -> Option<TitlePanel> {
    let (fitted, scale) = fit(ui, layout);
    if scale <= 0. {
        return None;
    }
    let events = tree.render(ui, [fitted.x, fitted.y], scale, pointer);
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

fn hovered_thumbnail(
    tree: &UiTree,
    mut widgets: impl Iterator<Item = u32>,
    origin: [f32; 2],
    scale: f32,
    pointer: UiPointer,
) -> Option<u32> {
    // The preview highlight follows the mouse even while another thumbnail owns the press.
    widgets.find(|&widget| {
        tree.screen_rect(widget, origin, scale)
            .is_some_and(|rect| pointer.over(rect))
    })
}

fn prepare_thumbnail_selection(
    tree: &mut UiTree,
    widgets: impl Iterator<Item = u32>,
    selected: Option<u32>,
    mask: &UiVisual,
    caption: Option<String>,
) {
    for widget in widgets {
        let overlay = if selected == Some(widget) {
            mask.clone()
        } else {
            UiVisual::None
        };
        tree.set_overlay(widget, overlay);
    }
    if let Some(node) = tree.find_mut("StaticInfo") {
        node.caption = caption;
    }
}

struct LoadBrowser {
    layout: ComRc<IUiLayoutHandle>,
    tree: UiTree,
    bound_rows: UiBoundList,
    rows: SaveRows,
    navigation: UiOrderedNavigation,
    page_labels: [Rect; PAGES.len()],
    confirmation: CommonDialog,
    modal: UiModal<LoadRequest>,
}

#[derive(Clone, Copy)]
struct LoadRequest {
    slot: i32,
    first: i32,
}

enum LoadAction {
    LayoutClick { id: u32, name: String },
    Close,
    ClearSelection,
    Select(i32),
    Activate { slot: i32, pointer: bool },
    ScrollBy(i32),
    ScrollTo(i32),
}

impl LoadBrowser {
    fn new(layout: ComRc<IUiLayoutHandle>, confirmation: CommonDialog) -> Self {
        let mut tree = build_load_tree(&layout);
        for hidden in ["ImgSelectMask", "StaticSelectMask"] {
            if let Some(node) = tree.find_mut(hidden) {
                node.visible = false;
            }
        }
        let order = tree
            .node(LOAD_SCROLL)
            .into_iter()
            .flat_map(|area| area.children.iter().map(|node| node.id))
            .filter(|&id| id != LOAD_BACKGROUND)
            .chain(PAGES.iter().filter_map(|name| tree.find_id(name)))
            .chain(find_load_close(tree.roots()))
            .collect();
        let bound_rows = UiBoundList::new(
            tree.node(LOAD_SCROLL)
                .into_iter()
                .flat_map(|area| &area.children)
                .filter_map(|row| (row.id > LOAD_SLOT).then_some(row.id)),
        );
        let art = NativeLayout(Some(layout.clone()));
        let fallback = Rect {
            x: layout.native_width() as f32 * 0.25,
            y: layout.native_height() as f32 * 0.30,
            w: layout.native_width() as f32 * 0.50,
            h: layout.native_height() as f32 * 0.40,
        };
        Self {
            rows: SaveRows::new(Some(layout.clone()), "ImgSelectMask"),
            bound_rows,
            layout,
            tree,
            navigation: UiOrderedNavigation::new(order, true),
            page_labels: PAGES.map(|name| art.draw_rect(name).unwrap_or(fallback)),
            confirmation,
            modal: UiModal::new(),
        }
    }

    fn sync(&mut self, state: &State) {
        if let Some(area) = self.tree.node_mut(LOAD_SCROLL) {
            area.enabled = state.slots.is_some();
            if let ControlKind::ScrollArea { value, .. } = &mut area.kind {
                *value = state.first as f32;
            }
        }
        let base = (state.page * LOAD_PAGE_SIZE + 1) as u64;
        self.bound_rows.bind(
            &mut self.tree,
            state.first as usize,
            LOAD_PAGE_SIZE as usize,
            |_, row| row.item.map(|item| base + item as u64),
        );
    }

    fn update(
        &mut self,
        surface: &dyn UiSurface,
        origin: [f32; 2],
        scale: f32,
        input: LoadInput,
    ) -> (UiTreeFrame, Vec<LoadAction>) {
        let routed =
            self.navigation
                .route(&mut self.tree, origin, scale, input.frame, input.keys, true);
        let (frame, events) =
            self.tree
                .update_frame(surface, origin, [scale; 2], routed.pointer, routed.activate);
        let actions = routed
            .cancelled
            .then_some(LoadAction::Close)
            .into_iter()
            .chain(events.into_iter().filter_map(|event| {
                match event {
                    UiEvent::Pressed {
                        id: LOAD_BACKGROUND,
                        ..
                    } => Some(LoadAction::ClearSelection),
                    UiEvent::Pressed { id, .. } => self
                        .bound_rows
                        .binding(&self.tree, id)
                        .map(|slot| LoadAction::Select(slot as i32)),
                    UiEvent::Clicked { id: LOAD_UP, .. } => Some(LoadAction::ScrollBy(-1)),
                    UiEvent::Clicked { id: LOAD_DOWN, .. } => Some(LoadAction::ScrollBy(1)),
                    UiEvent::Clicked { id, name } if id < LOAD_SCROLL => {
                        Some(LoadAction::LayoutClick { id, name })
                    }
                    UiEvent::Clicked { id, .. } => {
                        self.bound_rows
                            .binding(&self.tree, id)
                            .map(|slot| LoadAction::Activate {
                                slot: slot as i32,
                                pointer: routed.activate != Some(id),
                            })
                    }
                    UiEvent::ScrollChanged {
                        id: LOAD_SCROLL,
                        value,
                        ..
                    } => Some(LoadAction::ScrollTo(value as i32)),
                    _ => None,
                }
            }))
            .collect();
        (frame, actions)
    }

    fn run_frame(
        &mut self,
        ui: &ComRc<IUiHost>,
        state: &mut State,
        mut input: LoadInput,
        mut play_cue: impl FnMut(&str),
    ) {
        let (fitted, scale) = fit(ui, &self.layout);
        if scale <= 0. {
            return;
        }
        self.sync(state);
        let origin = [fitted.x, fitted.y];
        match self.modal.route(input.frame) {
            UiModalRoute::Background(frame) => input.frame = frame,
            UiModalRoute::Modal(frame) => {
                input.frame = frame;
                let (background, _) =
                    self.tree
                        .update_frame(ui, origin, [scale; 2], UiPointer::disabled(), None);
                self.paint(ui, state, origin, scale, &background);
                let pointer = input.frame.pointer;
                if let Some(answer) =
                    self.confirmation
                        .run_frame(ui, fitted, scale, input.frame, input.keys)
                {
                    if let Some(request) = self.modal.close(pointer, &mut self.navigation)
                        && answer == DialogResult::Yes
                    {
                        state.load = false;
                        state.intent = Intent::Load {
                            slot: request.slot,
                            first: request.first,
                        };
                    }
                    if !state.load {
                        self.reset();
                    }
                    if answer != DialogResult::Cancel {
                        play_cue("WA01");
                    }
                }
                return;
            }
        }
        let (frame, actions) = self.update(ui, origin, scale, input);
        let mut wheel_first = None;
        let mut request = None;
        for action in &actions {
            match *action {
                LoadAction::LayoutClick { id, ref name } => {
                    state.load_click(name);
                    if self.layout.window_type(id as i32) == "OiramLook/Button" {
                        play_cue("WA01");
                    }
                }
                LoadAction::Close => state.load = false,
                LoadAction::ClearSelection => state.selected = -1,
                LoadAction::Select(slot) => {
                    state.selected = (slot - 1) % LOAD_PAGE_SIZE;
                }
                LoadAction::Activate { slot, pointer } => {
                    if !pointer {
                        state.selected = (slot - 1) % LOAD_PAGE_SIZE;
                    }
                    let readable = state
                        .slots
                        .as_ref()
                        .is_some_and(|slots| slots.status(slot) == 1);
                    if readable {
                        request = Some(LoadRequest {
                            slot,
                            first: state.first,
                        });
                        play_cue("WA03");
                    }
                    if pointer && state.selected >= 0 {
                        play_cue("WA02");
                    }
                }
                LoadAction::ScrollBy(delta) => {
                    wheel_first.get_or_insert((state.first + delta).clamp(0, LOAD_LAST_FIRST));
                }
                LoadAction::ScrollTo(first) => wheel_first = Some(first),
            }
        }
        self.paint(ui, state, origin, scale, &frame);
        if let Some(first) = wheel_first {
            state.first = first;
        }
        if !state.load {
            self.reset();
        } else if let Some(request) = request {
            self.modal.open(request, &mut self.tree, &self.navigation);
            self.confirmation.open(input.frame.pointer);
        }
    }

    fn reset(&mut self) {
        self.modal = UiModal::new();
        self.navigation.reset(&mut self.tree);
    }

    fn paint(
        &self,
        ui: &ComRc<IUiHost>,
        state: &State,
        origin: [f32; 2],
        scale: f32,
        frame: &UiTreeFrame,
    ) {
        self.tree.paint_frame_with(ui, frame, &|surface, ctx| {
            if ctx.id == LOAD_SCROLL
                && let Some(slots) = &state.slots
            {
                let [w, h] = ctx.logical_size;
                self.rows.paint(
                    ListPainter::new(surface, [ctx.bounds.x, ctx.bounds.y], ctx.scale[0]),
                    slots,
                    SaveRowWindow {
                        bounds: Rect { x: 0., y: 0., w, h },
                        page: state.page,
                        first: state.first,
                        selected: state.selected,
                    },
                );
            }
        });
        if state.slots.is_some() {
            self.paint_page_labels(ui, origin, scale, state.page);
        }
    }

    fn paint_page_labels(&self, ui: &ComRc<IUiHost>, [ox, oy]: [f32; 2], scale: f32, page: i32) {
        for (page_index, (anchor, label)) in self.page_labels.iter().zip(LABELS).enumerate() {
            if anchor.w <= 0. || anchor.h <= 0. {
                continue;
            }
            let label_w = ui.calc_text_size_x(label);
            let label_h = ui.calc_text_size_y(label);
            ui.set_cursor_pos(
                ox + (anchor.x + (anchor.w - label_w / scale) * 0.5) * scale,
                oy + (anchor.y + (anchor.h - label_h / scale) * 0.5) * scale,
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
        for ((width, height), origin, scale) in [((800, 600), 0., 1.), ((1800, 1200), 100., 2.)] {
            let (recorder, ui) = RecordingUiHost::create();
            recorder.set_display_size(width, height);
            let state = RefCell::new(State {
                load: true,
                ..State::default()
            });
            state
                .borrow_mut()
                .open_load(Pal4SaveSlots::with_readable_slot(7));
            let mut browser =
                LoadBrowser::new(layout.clone(), CommonDialog::fixture(layout.clone()));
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
                browser.run_frame(&ui, &mut state.borrow_mut(), input, |cue| {
                    assert_ne!(cue, "WA03", "the row must not activate after rebinding");
                });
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
            assert_eq!(state.borrow().selected, 1, "a row selects on pointer down");
            frame(0., 0., false, 0.);

            // Entering another row while already held cannot select or activate it.
            frame(0., 0., true, 0.);
            frame(40., 55., true, 0.);
            frame(40., 55., false, 0.);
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
                5,
                "release over a rebound row must not select the replacement"
            );
            assert_eq!(recorder.press_latch.get(), -1);
        }
    }

    #[test]
    fn title_load_browser_routes_pad_selection_and_keyboard_cancel() {
        let layout = load_browser_layout();
        let state = RefCell::new(State {
            load: true,
            ..State::default()
        });
        state.borrow_mut().open_load(Pal4SaveSlots::empty());
        let confirmation = CommonDialog::fixture(layout.clone());
        let mut browser = LoadBrowser::new(layout, confirmation);
        let (recorder, ui) = RecordingUiHost::create();
        recorder.set_display_size(800, 600);
        let mut frame = |input| {
            browser.run_frame(&ui, &mut state.borrow_mut(), input, |_| {
                panic!("keyboard and pad selection of empty rows is silent");
            });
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
            keys: UiNavigationKeys {
                back: true,
                ..Default::default()
            },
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
        state.selected = 7;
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
    fn title_load_confirmation_defaults_to_no_under_a_parked_cursor() {
        let mut confirmation = CommonDialog::fixture(load_browser_layout());
        let (_, ui) = RecordingUiHost::create();
        let viewport = Rect {
            x: 0.,
            y: 0.,
            w: 800.,
            h: 600.,
        };
        let cursor = UiPointer::new([320., 332.], false, false);
        confirmation.open(cursor);
        let mut input = LoadInput::default();
        input.frame.pointer = cursor;
        assert!(
            confirmation
                .run_frame(&ui, viewport, 1., input.frame, input.keys)
                .is_none()
        );
        input.frame.keyboard_pressed = true;
        input.keys.confirm = true;
        assert!(matches!(
            confirmation.run_frame(&ui, viewport, 1., input.frame, input.keys),
            Some(DialogResult::No)
        ));

        confirmation.open(cursor);
        input.frame.keyboard_pressed = false;
        input.keys.confirm = false;
        input.frame.pointer.x += 2.;
        assert!(
            confirmation
                .run_frame(&ui, viewport, 1., input.frame, input.keys)
                .is_none()
        );
        input.frame.keyboard_pressed = true;
        input.keys.confirm = true;
        assert!(matches!(
            confirmation.run_frame(&ui, viewport, 1., input.frame, input.keys),
            Some(DialogResult::Yes)
        ));
    }

    #[test]
    fn title_load_confirmation_owns_input_and_only_yes_queues_the_original_slot() {
        let mut state = State {
            load: true,
            ..State::default()
        };
        state.open_load(Pal4SaveSlots::with_readable_slot(2));
        let layout = load_browser_layout();
        let confirmation = CommonDialog::fixture(layout.clone());
        let mut browser = LoadBrowser::new(layout, confirmation);
        let (recorder, ui) = RecordingUiHost::create();
        recorder.set_display_size(800, 600);
        let frame = |browser: &mut LoadBrowser, state: &mut State, input| {
            let mut cues = Vec::new();
            browser.run_frame(&ui, state, input, |cue| cues.push(cue.to_owned()));
            cues
        };
        let mouse = |x, y, down, clicked, wheel| LoadInput {
            frame: UiInputFrame {
                pointer: UiPointer {
                    wheel,
                    ..UiPointer::new([x, y], down, clicked)
                },
                ..Default::default()
            },
            ..Default::default()
        };
        let key = |pointer, confirm, back| LoadInput {
            frame: UiInputFrame {
                pointer,
                keyboard_pressed: true,
                ..Default::default()
            },
            keys: UiNavigationKeys {
                confirm,
                back,
                ..Default::default()
            },
        };
        let row = |down| mouse(40., 150., down, down, 0.);
        frame(&mut browser, &mut state, mouse(40., 55., true, true, 0.));
        assert_eq!(
            frame(&mut browser, &mut state, mouse(40., 55., false, false, 0.)),
            ["WA02"]
        );
        assert!(!browser.modal.is_open());
        frame(&mut browser, &mut state, mouse(40., 25., true, true, 0.));
        assert_eq!(state.selected, -1);
        assert!(frame(&mut browser, &mut state, mouse(40., 25., false, false, 0.)).is_empty());
        assert!(frame(&mut browser, &mut state, row(true)).is_empty());
        assert_eq!(state.selected, 1);
        assert_eq!(
            frame(&mut browser, &mut state, row(false)),
            ["WA03", "WA02"]
        );
        assert!(browser.modal.is_open());
        assert!(matches!(state.intent, Intent::None));

        // A click and wheel over the browser are consumed by the modal.
        frame(&mut browser, &mut state, mouse(40., 55., true, true, -1.));
        let cursor = UiPointer::new([40., 55.], false, false);
        assert_eq!((state.first, state.selected), (0, 1));
        assert!(browser.modal.is_open());
        // Escape while the button is still held; its release is not a browser click.
        let held = UiPointer {
            down: true,
            ..cursor
        };
        assert!(frame(&mut browser, &mut state, key(held, false, true)).is_empty());
        assert!(frame(&mut browser, &mut state, mouse(40., 55., true, false, 0.)).is_empty());
        assert!(frame(&mut browser, &mut state, mouse(40., 55., false, false, 0.)).is_empty());
        assert!(state.load && !browser.modal.is_open());
        assert_eq!((state.first, state.selected), (0, 1));
        assert!(matches!(state.intent, Intent::None));

        // The modal left the cursor over a different row. Enter restores the old focus.
        assert_eq!(
            frame(&mut browser, &mut state, key(cursor, true, false)),
            ["WA03"]
        );
        frame(&mut browser, &mut state, mouse(460., 332., true, true, 0.));
        assert_eq!(
            frame(
                &mut browser,
                &mut state,
                mouse(460., 332., false, false, 0.)
            ),
            ["WA01"]
        );
        assert!(state.load && !browser.modal.is_open());
        assert!(matches!(state.intent, Intent::None));

        frame(&mut browser, &mut state, row(true));
        frame(&mut browser, &mut state, row(false));
        frame(&mut browser, &mut state, mouse(320., 332., true, true, 0.));
        assert_eq!(
            frame(
                &mut browser,
                &mut state,
                mouse(320., 332., false, false, 0.)
            ),
            ["WA01"]
        );
        assert!(matches!(state.intent, Intent::Load { slot: 2, first: 0 }));
        assert!(!state.load);
    }
}
