use std::cell::RefCell;

use crosscom::ComRc;
use radiance::comdef::IUiHost;
use radiance_scripting::comdef::services::{IInputService, IUiLayoutHandle};

use super::{
    comdef::{IPal4MenuState, IPal4MissionMenu, IPal4MissionMenuImpl},
    native_ui::{NativeLayout, Rect, Sprite},
    ui_action::ui_action,
};

const IMAGES: [&str; 16] = [
    "xian",
    "MultiListSelectionBrush",
    "xuanzhekuang",
    "tiao",
    "fangjiao",
    "fangjiao1",
    "fangjiao2",
    "fangjiaob",
    "fangjiaob1",
    "fangjiaob2",
    "hk1",
    "hk2",
    "hk3",
    "hkl1",
    "hkl2",
    "hkl3",
];

struct State {
    mode: i32,
    selected: i32,
    scroll: f32,
    hovered: i32,
    held: i32,
}

impl Default for State {
    fn default() -> Self {
        Self {
            mode: 0,
            selected: 0,
            scroll: 0.,
            hovered: -1,
            held: -1,
        }
    }
}

pub(crate) struct Pal4MissionMenu {
    game: ComRc<IPal4MenuState>,
    input: ComRc<IInputService>,
    layout: RefCell<Option<ComRc<IUiLayoutHandle>>>,
    sprites: RefCell<Vec<Sprite>>,
    state: RefCell<State>,
}

ComObject_Pal4MissionMenu!(super::Pal4MissionMenu);

impl Pal4MissionMenu {
    pub fn create(
        game: ComRc<IPal4MenuState>,
        input: ComRc<IInputService>,
    ) -> ComRc<IPal4MissionMenu> {
        ComRc::from_object(Self {
            game,
            input,
            layout: RefCell::new(None),
            sprites: RefCell::new(Vec::new()),
            state: RefCell::new(State::default()),
        })
    }

    fn art(&self) -> NativeLayout {
        NativeLayout(self.layout.borrow().clone())
    }

    fn count(&self, mode: i32) -> i32 {
        if mode == 0 {
            self.game.mission_count()
        } else {
            self.game.story_count()
        }
    }

    fn visible(&self, id: i32, mode: i32) -> bool {
        let Some(layout) = self.layout.borrow().clone() else {
            return true;
        };
        if layout.window_name(id) == "ImgDisusedMask" {
            return false;
        }
        let mut node = id;
        while node >= 0 {
            match layout.window_name(node) {
                "PanelPicture" | "PanelDesc" => return mode == 0,
                "PanelScenario" => return mode == 1,
                _ => {}
            }
            node = layout.window_parent(node);
        }
        true
    }

    fn clamp(&self, state: &mut State) {
        let list = self.art().rect("List");
        let page = (list.h - 26.).max(1.);
        let limit = (self.count(state.mode) as f32 * 27. - page).max(0.);
        state.scroll = state.scroll.clamp(0., limit);
    }

    fn hit(
        state: &mut State,
        key: i32,
        rect: Rect,
        enabled: bool,
        x: f32,
        y: f32,
        press: bool,
        release: bool,
    ) -> bool {
        if !enabled {
            return false;
        }
        if press && rect.contains(x, y) {
            state.held = key;
        }
        release && state.held == key && rect.contains(x, y)
    }

    fn draw_layout(
        &self,
        ui: &ComRc<IUiHost>,
        ox: f32,
        oy: f32,
        scale: f32,
        x: f32,
        y: f32,
        down: bool,
        mode: i32,
    ) {
        let art = self.art();
        let Some(layout) = &art.0 else { return };
        for i in 0..layout.draw_count() {
            let id = layout.draw_window_id(i);
            if !self.visible(id, mode) {
                continue;
            }
            let name = layout.window_name(id);
            let selected =
                (name == "BtnMission" && mode == 0) || (name == "BtnScenario" && mode == 1);
            let rect = art.window_rect(id);
            let over = rect.contains(x, y) && layout.draw_is_interactive(i);
            let state = if selected {
                4
            } else if over {
                if down { 2 } else { 1 }
            } else {
                0
            };
            art.draw_sprite(i, state).draw(ui, rect, ox, oy, scale);
        }
    }

    fn scrollbar(
        &self,
        ui: &ComRc<IUiHost>,
        list: Rect,
        content_h: f32,
        scroll: f32,
        ox: f32,
        oy: f32,
        scale: f32,
        x: f32,
        y: f32,
        down: bool,
    ) {
        let sprites = self.sprites.borrow();
        if sprites.len() < 16 {
            return;
        }
        let bar_x = list.x + list.w - 34.;
        let up = Rect {
            x: bar_x,
            y: list.y,
            w: 34.,
            h: 29.,
        };
        let dn = Rect {
            x: bar_x,
            y: list.y + list.h - 29.,
            w: 34.,
            h: 29.,
        };
        let track = Rect {
            x: bar_x + 15.,
            y: list.y + 29.,
            w: 5.,
            h: (list.h - 58.).max(0.),
        };
        sprites[3].draw(ui, track, ox, oy, scale);
        let up_s = if up.contains(x, y) {
            if down { 6 } else { 5 }
        } else {
            4
        };
        let dn_s = if dn.contains(x, y) {
            if down { 9 } else { 8 }
        } else {
            7
        };
        sprites[up_s].draw(ui, up, ox, oy, scale);
        sprites[dn_s].draw(ui, dn, ox, oy, scale);
        let page = (list.h - 6.).max(1.);
        let max_scroll = (content_h - page).max(0.);
        if max_scroll <= 0. || track.h < 22. {
            return;
        }
        let thumb_h = 22_f32.max(track.h.min(track.h * (page / page.max(content_h))));
        let thumb_y = track.y + (track.h - thumb_h) * (scroll / max_scroll);
        let thumb = Rect {
            x: bar_x + 11.,
            y: thumb_y,
            w: 12.,
            h: thumb_h,
        };
        let base = if thumb.contains(x, y) { 13 } else { 10 };
        let mid = (thumb.h - 22.).max(0.);
        sprites[base].draw(
            ui,
            Rect {
                x: thumb.x,
                y: thumb.y,
                w: 12.,
                h: 11.,
            },
            ox,
            oy,
            scale,
        );
        if mid > 0. {
            sprites[base + 1].draw(
                ui,
                Rect {
                    x: thumb.x,
                    y: thumb.y + 11.,
                    w: 12.,
                    h: mid,
                },
                ox,
                oy,
                scale,
            );
        }
        sprites[base + 2].draw(
            ui,
            Rect {
                x: thumb.x,
                y: thumb.y + thumb.h - 11.,
                w: 12.,
                h: 11.,
            },
            ox,
            oy,
            scale,
        );
    }

    fn text(&self, ui: &ComRc<IUiHost>, rect: Rect, text: &str, ox: f32, oy: f32, scale: f32) {
        if rect.w <= 0. || rect.h <= 0. {
            return;
        }
        let ui_paint = ui.clone();
        let text = text.to_owned();
        ui.clip_rect(
            ox + rect.x * scale,
            oy + rect.y * scale,
            ox + (rect.x + rect.w) * scale,
            oy + (rect.y + rect.h) * scale,
            ui_action(move || {
                ui_paint.text_at_native_sc(
                    1,
                    ox + rect.x * scale,
                    oy + rect.y * scale,
                    13. * scale,
                    rect.w * scale,
                    10. * scale,
                    0.,
                    0.,
                    0.,
                    1.,
                    &text,
                )
            }),
        );
    }
}

impl IPal4MissionMenuImpl for Pal4MissionMenu {
    fn install(&self, layout: Option<ComRc<IUiLayoutHandle>>) {
        let art = NativeLayout(layout.clone());
        let sprites = IMAGES
            .iter()
            .enumerate()
            .map(|(i, image)| {
                art.capture(
                    "ImageLabel",
                    if i == 1 {
                        "OiramLook"
                    } else if i < 3 {
                        "gy0"
                    } else {
                        "MultiList0"
                    },
                    image,
                )
            })
            .collect();
        art.image("ImageLabel", 0, "zi0", "renwubiaoti");
        *self.sprites.borrow_mut() = sprites;
        *self.layout.borrow_mut() = layout;
    }

    fn reset(&self) {
        *self.state.borrow_mut() = State::default();
    }

    fn tick(&self) {
        let mut state = self.state.borrow_mut();
        let count = self.count(state.mode);
        if state.selected >= count {
            state.selected = (count - 1).max(0);
        }
        if self.input.key_pressed(40) && state.selected > 0 {
            state.selected -= 1;
        }
        if self.input.key_pressed(42) && state.selected + 1 < count {
            state.selected += 1;
        }
        let page = (self.art().rect("List").h - 26.).max(27.);
        let top = state.selected as f32 * 27.;
        state.scroll = state.scroll.min(top).max(top + 27. - page);
        self.clamp(&mut state);
    }

    fn paint(
        &self,
        ui: ComRc<IUiHost>,
        ox: f32,
        oy: f32,
        scale: f32,
        x: f32,
        y: f32,
        down: bool,
        press: bool,
        release: bool,
    ) {
        let mut state = self.state.borrow_mut();
        let art = self.art();
        art.image(
            "zj",
            0,
            "zi0",
            if state.mode == 0 {
                "renwutishia"
            } else {
                "juqinggaishua"
            },
        );
        art.image(
            "ImageLabel",
            0,
            "zi0",
            if state.mode == 0 {
                "renwubiaoti"
            } else {
                "juqingzhangjie"
            },
        );
        self.draw_layout(&ui, ox, oy, scale, x, y, down, state.mode);
        if Self::hit(
            &mut state,
            5100,
            art.rect("BtnMission"),
            true,
            x,
            y,
            press,
            release,
        ) {
            state.mode = 0;
            state.selected = 0;
            state.scroll = 0.;
            state.hovered = -1;
        }
        if Self::hit(
            &mut state,
            5101,
            art.rect("BtnScenario"),
            true,
            x,
            y,
            press,
            release,
        ) {
            state.mode = 1;
            state.selected = 0;
            state.scroll = 0.;
            state.hovered = -1;
        }
        let list = art.rect("List");
        let body = Rect {
            x: list.x + 2.,
            y: list.y + 4.,
            w: (list.w - 34.).max(0.),
            h: (list.h - 6.).max(0.),
        };
        if list.contains(x, y) {
            let wheel = ui.mouse_wheel();
            if wheel != 0. {
                state.scroll -= wheel * ((list.h - 6.) * 0.1).max(1.);
                self.clamp(&mut state);
            }
        }
        let count = self.count(state.mode);
        if state.selected >= count {
            state.selected = (count - 1).max(0);
        }
        if body.w > 0. && body.h > 0. {
            state.hovered = -1;
            for index in 0..count {
                let row_y = body.y + index as f32 * 27. - state.scroll;
                if row_y + 27. < body.y || row_y > body.y + body.h {
                    continue;
                }
                let row = Rect {
                    x: body.x,
                    y: row_y,
                    w: body.w,
                    h: 27.,
                };
                if body.contains(x, y) && row.contains(x, y) {
                    state.hovered = index;
                }
                if Self::hit(
                    &mut state,
                    5200 + index,
                    row,
                    body.contains(x, y),
                    x,
                    y,
                    press,
                    release,
                ) {
                    state.selected = index;
                }
            }
            let paint_ui = ui.clone();
            let game = self.game.clone();
            let sprites = self.sprites.borrow().clone();
            let (mode, selected, hovered, scroll) =
                (state.mode, state.selected, state.hovered, state.scroll);
            ui.clip_rect(
                ox + body.x * scale,
                oy + body.y * scale,
                ox + (body.x + body.w) * scale,
                oy + (body.y + body.h) * scale,
                ui_action(move || {
                    for index in 0..count {
                        let row_y = body.y + index as f32 * 27. - scroll;
                        if row_y + 27. < body.y || row_y > body.y + body.h {
                            continue;
                        }
                        let brush = Rect {
                            x: body.x,
                            y: row_y + 2.,
                            w: body.w,
                            h: 24.,
                        };
                        if index == selected && sprites.len() > 1 {
                            sprites[1].draw(&paint_ui, brush, ox, oy, scale);
                        }
                        if index == hovered && sprites.len() > 2 {
                            sprites[2].draw(&paint_ui, brush, ox, oy, scale);
                        }
                        if !sprites.is_empty() {
                            sprites[0].draw(
                                &paint_ui,
                                Rect {
                                    x: body.x,
                                    y: row_y + 25.,
                                    w: body.w,
                                    h: 4.,
                                },
                                ox,
                                oy,
                                scale,
                            );
                        }
                        let title = if mode == 0 {
                            game.mission_name(index)
                        } else {
                            game.story_name(index)
                        };
                        paint_ui.text_at_native(
                            1,
                            ox + (body.x + 7.) * scale,
                            oy + (row_y + 8.) * scale,
                            13. * scale,
                            0.,
                            0.,
                            0.,
                            0.,
                            0.,
                            1.,
                            title,
                        );
                    }
                }),
            );
        }
        self.scrollbar(
            &ui,
            list,
            count as f32 * 27.,
            state.scroll,
            ox,
            oy,
            scale,
            x,
            y,
            down,
        );
        if count > 0 {
            if state.mode == 0 {
                let pic = art.rect("ImgMission");
                if pic.w > 0. && pic.h > 0. {
                    if let Some(image) = self.game.mission_picture(state.selected) {
                        ui.image_rect(
                            image.com_id(),
                            ox + pic.x * scale,
                            oy + pic.y * scale,
                            ox + (pic.x + pic.w) * scale,
                            oy + (pic.y + pic.h) * scale,
                            0.,
                            0.,
                            1.,
                            1.,
                        );
                    }
                }
                self.text(
                    &ui,
                    art.rect("EditDescription"),
                    self.game.mission_description(state.selected),
                    ox,
                    oy,
                    scale,
                );
            } else {
                let story = art.rect("ListStory");
                let text = Rect {
                    x: story.x + 8.,
                    y: story.y + 8.,
                    w: (story.w - 44.).max(0.),
                    h: (story.h - 16.).max(0.),
                };
                self.text(
                    &ui,
                    text,
                    self.game.story_memo(state.selected),
                    ox,
                    oy,
                    scale,
                );
            }
        }
        if !down {
            state.held = -1;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, collections::BTreeMap, rc::Rc};

    use radiance::input::{Axis, AxisState, InputEngine, Key, KeyState, SyntheticInputBridge};
    use radiance_scripting::services::InputService;

    use super::super::{
        gameplay::{
            CharacterStats, GameplayCatalog, LevelDefinition, MissionDefinition, RoleDefinition,
            StoryDefinition,
        },
        menu_state::Pal4MenuState,
        session::Pal4Session,
    };
    use super::*;

    struct NoInput;
    impl InputEngine for NoInput {
        fn get_key_state(&self, _: Key) -> KeyState {
            KeyState::default()
        }
        fn get_axis_state(&self, _: Axis) -> AxisState {
            AxisState::default()
        }
    }

    fn setup() -> (ComRc<IPal4MissionMenu>, Rc<RefCell<SyntheticInputBridge>>) {
        let mut catalog = GameplayCatalog::default();
        let stats = CharacterStats {
            integers: BTreeMap::from([("CA_MAX_HP".into(), 100), ("CA_MAX_MP".into(), 20)]),
            ..Default::default()
        };
        for role in 0..4 {
            catalog.roles.insert(
                role,
                RoleDefinition {
                    id: role as i32 + 1001,
                    name: format!("Role {role}"),
                    model: String::new(),
                    physical_atk_target: 0,
                    physical_atk_range: 0,
                    stats: stats.clone(),
                },
            );
            catalog.levels.insert(
                (role, 1),
                LevelDefinition {
                    experience: 54,
                    stats: stats.clone(),
                },
            );
        }
        for trunk in 0..3 {
            catalog.missions.push(MissionDefinition {
                depended_id: 0,
                trunk,
                quest_id: 0,
                name: format!("Mission {trunk}"),
                picture: String::new(),
                description: String::new(),
                story_show: 0,
            });
        }
        catalog.stories.push(StoryDefinition {
            id: 0,
            name: "Story".into(),
            memo: "Memo".into(),
        });
        let session = Rc::new(RefCell::new(Pal4Session::new()));
        session
            .borrow_mut()
            .install_catalog(Rc::new(catalog))
            .unwrap();
        session.borrow_mut().state_mut().set_script_globals(vec![1]);
        let input = Rc::new(RefCell::new(SyntheticInputBridge::new(Rc::new(
            RefCell::new(NoInput),
        ))));
        let game = Pal4MenuState::create(session);
        (
            Pal4MissionMenu::create(game, InputService::create(input.clone())),
            input,
        )
    }

    #[test]
    fn native_mission_menu_keyboard_and_reset() {
        let (menu, input) = setup();
        let panel = menu.inner::<Pal4MissionMenu>();
        assert_eq!(panel.count(0), 3);
        assert_eq!(panel.count(1), 1);
        input.borrow().tap(Key::Down);
        menu.tick();
        assert_eq!(panel.state.borrow().selected, 1);
        input.borrow().end_frame();
        input.borrow().tap(Key::Down);
        menu.tick();
        assert_eq!(panel.state.borrow().selected, 2);
        input.borrow().end_frame();
        input.borrow().tap(Key::Down);
        menu.tick();
        assert_eq!(panel.state.borrow().selected, 2);
        panel.state.borrow_mut().mode = 1;
        menu.tick();
        assert_eq!(panel.state.borrow().selected, 0);
        menu.reset();
        assert_eq!(panel.state.borrow().mode, 0);
        assert_eq!(panel.state.borrow().selected, 0);
    }
}
