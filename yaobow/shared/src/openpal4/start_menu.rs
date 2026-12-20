use std::{cell::RefCell, rc::Rc};

use crosscom::ComRc;
use radiance::{
    comdef::{IApplication, IDirector, IDirectorImpl, ISceneManager, IUiHost, IUiLayerImpl},
    input::InputEngine,
    utils::free_view::FreeViewController,
};
use radiance_scripting::comdef::services::{IAudioSource, IUiLayoutHandle};

use super::{
    comdef::{IPal4SaveSlots, IPal4Service},
    native_ui::{NativeLayout, Rect, SaveRows, end_press, track_press},
    ui_action::ui_action,
};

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
    Load(i32),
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
                self.selected = -1;
                self.first = 0;
                return true;
            }
            _ => {}
        }
        false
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
        }
    }
}

pub(crate) struct Pal4StartMenuDirector {
    service: ComRc<IPal4Service>,
    app: ComRc<IApplication>,
    scenes: ComRc<ISceneManager>,
    input: FreeViewController,
    asset_path: String,
    layout: Option<ComRc<IUiLayoutHandle>>,
    load_layout: Option<ComRc<IUiLayoutHandle>>,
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
        let bgm = service.load_music(BGM);
        let rows = SaveRows::new(load_layout.clone(), "ImgSelectMask");
        ComRc::from_object(Self {
            service,
            app,
            scenes,
            input: FreeViewController::new(input),
            asset_path: asset_path.into(),
            layout,
            load_layout,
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
            Intent::Load(slot) => Some(self.service.enter_load_game(&self.asset_path, slot)),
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
        let load_available = load_layout.is_some();
        let rows = self.rows.clone();
        let state = self.state.clone();
        let service = self.service.clone();
        ui.window_fullscreen(
            "##pal4_start_menu",
            128,
            ui_action(move || {
                let load = state.borrow().load;
                if load {
                    if let Some(layout) = &load_layout {
                        paint_load(&paint_ui, layout, &rows, &state);
                    } else {
                        missing(
                            &paint_ui,
                            "PAL4 load menu: layout loadWindow.xml not found.",
                        );
                    }
                } else if let Some(layout) = &layout {
                    paint_main(&paint_ui, layout, &state, &service, load_available);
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

fn paint_main(
    ui: &ComRc<IUiHost>,
    layout: &ComRc<IUiLayoutHandle>,
    state: &RefCell<State>,
    service: &ComRc<IPal4Service>,
    load_available: bool,
) {
    let (fitted, scale) = fit(ui, layout);
    if scale <= 0. {
        return;
    }
    for i in 0..layout.draw_count() {
        let w = layout.draw_w(i) * scale;
        let h = layout.draw_h(i) * scale;
        let texture = layout.draw_texture_com_id(i);
        if w <= 0. || h <= 0. || texture == 0 {
            continue;
        }
        let x = fitted.x + layout.draw_x(i) * scale;
        let y = fitted.y + layout.draw_y(i) * scale;
        ui.set_cursor_pos(x, y);
        ui.image_uv(
            texture,
            w,
            h,
            layout.draw_u0(i),
            layout.draw_v0(i),
            layout.draw_u1(i),
            layout.draw_v1(i),
        );
        if !layout.draw_is_interactive(i) {
            continue;
        }
        let id = layout.draw_window_id(i);
        let hovered = ui.is_item_hovered();
        let held = ui.mouse_down(0);
        let was = ui.press_latch();
        if was == id && held && hovered {
            let texture = layout.draw_pressed_texture_com_id(i);
            if texture != 0 {
                ui.set_cursor_pos(x, y);
                ui.image_uv(
                    texture,
                    w,
                    h,
                    layout.draw_pressed_u0(i),
                    layout.draw_pressed_v0(i),
                    layout.draw_pressed_u1(i),
                    layout.draw_pressed_v1(i),
                );
            }
        } else if hovered {
            let texture = layout.draw_hover_texture_com_id(i);
            if texture != 0 {
                ui.set_cursor_pos(x, y);
                ui.image_uv(
                    texture,
                    w,
                    h,
                    layout.draw_hover_u0(i),
                    layout.draw_hover_v0(i),
                    layout.draw_hover_u1(i),
                    layout.draw_hover_v1(i),
                );
            }
        }
        track_press(ui, id, hovered, held, || {
            let mut state = state.borrow_mut();
            if state.main_click(layout.window_name(id), load_available) {
                state.slots = Some(service.save_slots());
            }
        });
    }
}

fn paint_load(
    ui: &ComRc<IUiHost>,
    layout: &ComRc<IUiLayoutHandle>,
    rows: &SaveRows,
    state: &RefCell<State>,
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
    for i in 0..layout.draw_count() {
        let id = layout.draw_window_id(i);
        let name = layout.window_name(id);
        if name == "ImgSelectMask" || name == "StaticSelectMask" {
            continue;
        }
        let r = Rect {
            x: layout.draw_x(i),
            y: layout.draw_y(i),
            w: layout.draw_w(i),
            h: layout.draw_h(i),
        };
        let over = r.contains(x, y) && layout.draw_is_interactive(i);
        let (texture, uv) = if over && down && layout.draw_pressed_texture_com_id(i) != 0 {
            (
                layout.draw_pressed_texture_com_id(i),
                [
                    layout.draw_pressed_u0(i),
                    layout.draw_pressed_v0(i),
                    layout.draw_pressed_u1(i),
                    layout.draw_pressed_v1(i),
                ],
            )
        } else if over && layout.draw_hover_texture_com_id(i) != 0 {
            (
                layout.draw_hover_texture_com_id(i),
                [
                    layout.draw_hover_u0(i),
                    layout.draw_hover_v0(i),
                    layout.draw_hover_u1(i),
                    layout.draw_hover_v1(i),
                ],
            )
        } else {
            (
                layout.draw_texture_com_id(i),
                [
                    layout.draw_u0(i),
                    layout.draw_v0(i),
                    layout.draw_u1(i),
                    layout.draw_v1(i),
                ],
            )
        };
        if texture != 0 {
            ui.image_rect(
                texture,
                fitted.x + r.x * scale,
                fitted.y + r.y * scale,
                fitted.x + (r.x + r.w) * scale,
                fitted.y + (r.y + r.h) * scale,
                uv[0],
                uv[1],
                uv[2],
                uv[3],
            );
        }
        if layout.draw_is_interactive(i) {
            let name = name.to_owned();
            track_press(ui, id, over, down, || {
                state.borrow_mut().load_click(&name);
            });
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
            let mut state = state.borrow_mut();
            if state.selected == index && slots.status(slot) == 1 {
                state.intent = Intent::Load(slot);
            } else {
                state.selected = index;
            }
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
}
