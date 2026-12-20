use std::cell::RefCell;

use crosscom::ComRc;
use radiance::comdef::IUiHost;
use radiance_scripting::comdef::services::{IInputService, IUiLayoutHandle};

use super::{
    comdef::{IPal4HelpWindow, IPal4HelpWindowImpl, IPal4MenuState},
    native_ui::{NativeLayout, Rect, Sprite},
    ui_action::ui_action,
};

const IMAGES: [&str; 17] = [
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
    "equiped",
];

#[derive(Default)]
struct State {
    active: bool,
    focus: i32,
    cat: i32,
    tip: i32,
    cat_scroll: f32,
    tip_scroll: f32,
    info_scroll: f32,
    hovered_cat: i32,
    hovered_tip: i32,
    held: i32,
}

pub(crate) struct Pal4HelpWindow {
    game: ComRc<IPal4MenuState>,
    input: ComRc<IInputService>,
    layout: RefCell<Option<ComRc<IUiLayoutHandle>>>,
    sprites: RefCell<Vec<Sprite>>,
    state: RefCell<State>,
}

ComObject_Pal4HelpWindow!(super::Pal4HelpWindow);

impl Pal4HelpWindow {
    pub fn create(
        game: ComRc<IPal4MenuState>,
        input: ComRc<IInputService>,
    ) -> ComRc<IPal4HelpWindow> {
        ComRc::from_object(Self {
            game,
            input,
            layout: RefCell::new(None),
            sprites: RefCell::new(Vec::new()),
            state: RefCell::new(State {
                hovered_cat: -1,
                hovered_tip: -1,
                held: -1,
                ..State::default()
            }),
        })
    }

    fn category(&self, state: &mut State) -> i32 {
        let count = self.game.help_category_count();
        if count <= 0 {
            return -1;
        }
        if state.cat < 0 || state.cat >= count {
            state.cat = 0;
        }
        self.game.help_category_id(state.cat)
    }

    fn mark_read(&self, state: &mut State) {
        let cat = self.category(state);
        if cat < 0 {
            return;
        }
        let count = self.game.help_tip_count(cat);
        if count <= 0 {
            state.tip = 0;
            return;
        }
        if state.tip < 0 || state.tip >= count {
            state.tip = 0;
        }
        let tip = self.game.help_tip_id(cat, state.tip);
        if tip >= 0 {
            self.game.mark_help_tip_read(tip);
        }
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
        focus: i32,
    ) {
        let Some(layout) = self.layout.borrow().clone() else {
            return;
        };
        for i in 0..layout.draw_count() {
            let id = layout.draw_window_id(i);
            if layout.window_name(id) == "ImgDisusedMask" && focus != 1 {
                continue;
            }
            let rect = Rect {
                x: layout.window_rect(id, 0),
                y: layout.window_rect(id, 1),
                w: layout.window_rect(id, 2),
                h: layout.window_rect(id, 3),
            };
            let over = rect.contains(x, y) && layout.draw_is_interactive(i);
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
            Sprite::from_parts(texture, uv).draw(ui, rect, ox, oy, scale);
        }
    }

    fn scrollbar(
        &self,
        ui: &ComRc<IUiHost>,
        list: Rect,
        total: f32,
        scroll: f32,
        ox: f32,
        oy: f32,
        scale: f32,
        x: f32,
        y: f32,
        down: bool,
    ) {
        let sprites = self.sprites.borrow();
        if sprites.len() < 16 || list.w <= 20. || list.h <= 40. {
            return;
        }
        let bar = Rect {
            x: list.x + list.w - 16.,
            y: list.y,
            w: 12.,
            h: list.h,
        };
        let up = Rect {
            x: bar.x,
            y: bar.y,
            w: 12.,
            h: 14.,
        };
        let bottom = Rect {
            x: bar.x,
            y: bar.y + bar.h - 14.,
            w: 12.,
            h: 14.,
        };
        let track = Rect {
            x: bar.x,
            y: bar.y + 14.,
            w: 12.,
            h: (bar.h - 28.).max(0.),
        };
        sprites[3].draw(ui, track, ox, oy, scale);
        let up_state = if up.contains(x, y) {
            if down { 2 } else { 1 }
        } else {
            0
        };
        let down_state = if bottom.contains(x, y) {
            if down { 2 } else { 1 }
        } else {
            0
        };
        sprites[4 + up_state].draw(ui, up, ox, oy, scale);
        sprites[7 + down_state].draw(ui, bottom, ox, oy, scale);
        let page = (list.h - 6.).max(1.);
        if total <= page || track.h < 22. {
            return;
        }
        let limit = total - page;
        let thumb_h = 22_f32.max(track.h.min(track.h * page / total));
        let thumb_y = track.y + (scroll / limit).clamp(0., 1.) * (track.h - thumb_h);
        let thumb = Rect {
            x: track.x,
            y: thumb_y,
            w: 12.,
            h: thumb_h,
        };
        let base = if thumb.contains(x, y) { 13 } else { 10 };
        let mid_h = (thumb.h - 22.).max(0.);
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
        if mid_h > 0. {
            sprites[base + 1].draw(
                ui,
                Rect {
                    x: thumb.x,
                    y: thumb.y + 11.,
                    w: 12.,
                    h: mid_h,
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

    fn rect(&self, name: &str) -> Rect {
        NativeLayout(self.layout.borrow().clone()).rect(name)
    }
}

fn list_body(list: Rect) -> Rect {
    Rect {
        x: list.x + 2.,
        y: list.y + 3.,
        w: (list.w - 22.).max(0.),
        h: (list.h - 6.).max(0.),
    }
}

fn clamp_scroll(rect: Rect, count: i32, scroll: f32) -> f32 {
    let page = (rect.h - 6.).max(1.);
    let limit = (count as f32 * 24. - page).max(0.);
    scroll.clamp(0., limit)
}

fn clip(ui: &ComRc<IUiHost>, r: Rect, ox: f32, oy: f32, scale: f32, body: impl Fn() + 'static) {
    ui.clip_rect(
        ox + r.x * scale,
        oy + r.y * scale,
        ox + (r.x + r.w) * scale,
        oy + (r.y + r.h) * scale,
        ui_action(body),
    );
}

fn paint_list(
    ui: &ComRc<IUiHost>,
    game: &ComRc<IPal4MenuState>,
    sprites: &[Sprite],
    body: Rect,
    category: bool,
    category_id: i32,
    count: i32,
    selected: i32,
    hovered: i32,
    scroll: f32,
    ox: f32,
    oy: f32,
    scale: f32,
) {
    if body.w <= 0. || body.h <= 0. {
        return;
    }
    let ui = ui.clone();
    let game = game.clone();
    let sprites = sprites.to_vec();
    clip(&ui.clone(), body, ox, oy, scale, move || {
        for i in 0..count {
            let row_y = body.y + i as f32 * 24. - scroll;
            if row_y + 24. < body.y || row_y > body.y + body.h {
                continue;
            }
            let brush = Rect {
                x: body.x,
                y: row_y + 1.,
                w: body.w,
                h: 22.,
            };
            if (i == selected || i == hovered) && sprites.len() > 2 {
                sprites[2].draw(&ui, brush, ox, oy, scale);
            }
            if !sprites.is_empty() {
                sprites[0].draw(
                    &ui,
                    Rect {
                        x: body.x,
                        y: row_y + 22.,
                        w: body.w,
                        h: 4.,
                    },
                    ox,
                    oy,
                    scale,
                );
            }
            let unread = if category {
                game.help_category_unread(i)
            } else {
                game.help_tip_unread(category_id, i)
            };
            if unread && sprites.len() > 16 {
                sprites[16].draw(
                    &ui,
                    Rect {
                        x: body.x + 4.,
                        y: row_y + 4.,
                        w: 14.,
                        h: 14.,
                    },
                    ox,
                    oy,
                    scale,
                );
            }
            let text_x = body.x + if unread { 20. } else { 7. };
            let text = if category {
                game.help_category_name(i)
            } else {
                game.help_tip_title(category_id, i)
            };
            ui.text_at_native(
                1,
                ox + text_x * scale,
                oy + (row_y + 6.) * scale,
                13. * scale,
                0.,
                0.,
                0.,
                0.,
                0.,
                1.,
                text,
            );
        }
    });
}

impl IPal4HelpWindowImpl for Pal4HelpWindow {
    fn install(&self, layout: Option<ComRc<IUiLayoutHandle>>) {
        let art = NativeLayout(layout.clone());
        let sprites = IMAGES
            .iter()
            .enumerate()
            .map(|(i, image)| {
                let set = if i == 1 {
                    "OiramLook"
                } else if i == 0 || i == 2 || i == 16 {
                    "gy0"
                } else {
                    "MultiList0"
                };
                art.capture("biaotouxiao", set, image)
            })
            .collect();
        art.image("biaotouxiao", 0, "maimai0", "bangzhuzhong2c6");
        *self.sprites.borrow_mut() = sprites;
        *self.layout.borrow_mut() = layout;
    }

    fn open(&self, initial: i32) {
        let mut state = self.state.borrow_mut();
        *state = State {
            active: true,
            hovered_cat: -1,
            hovered_tip: -1,
            held: -1,
            ..State::default()
        };
        self.game.set_help_open(true);
        for i in 0..self.game.help_category_count() {
            if self.game.help_category_id(i) == initial {
                state.cat = i;
            }
        }
        self.mark_read(&mut state);
    }

    fn close(&self) {
        let mut state = self.state.borrow_mut();
        if state.active {
            state.active = false;
            self.game.set_help_open(false);
        }
        state.held = -1;
    }

    fn active(&self) -> bool {
        self.state.borrow().active
    }
    fn focus(&self) -> i32 {
        self.state.borrow().focus
    }

    fn tick(&self) {
        let mut state = self.state.borrow_mut();
        if !state.active {
            return;
        }
        if self.input.key_pressed(38) {
            if state.focus == 1 {
                state.focus = 0;
            } else {
                state.active = false;
                self.game.set_help_open(false);
            }
            return;
        }
        let count = self.game.help_category_count();
        if count <= 0 {
            return;
        }
        if state.cat >= count {
            state.cat = count - 1;
        }
        let cat = self.game.help_category_id(state.cat);
        let tips = self.game.help_tip_count(cat);
        if state.tip >= tips {
            state.tip = (tips - 1).max(0);
        }
        if state.focus == 0 {
            if self.input.key_pressed(40) && state.cat > 0 {
                state.cat -= 1;
                state.tip = 0;
                state.tip_scroll = 0.;
                state.info_scroll = 0.;
                self.mark_read(&mut state);
            }
            if self.input.key_pressed(42) && state.cat + 1 < count {
                state.cat += 1;
                state.tip = 0;
                state.tip_scroll = 0.;
                state.info_scroll = 0.;
                self.mark_read(&mut state);
            }
            if (self.input.key_pressed(51)
                || self.input.key_pressed(50)
                || self.input.key_pressed(41))
                && tips > 0
            {
                state.focus = 1;
                self.mark_read(&mut state);
            }
        } else {
            if self.input.key_pressed(39) {
                state.focus = 0;
                return;
            }
            if self.input.key_pressed(40) && state.tip > 0 {
                state.tip -= 1;
                state.info_scroll = 0.;
                self.mark_read(&mut state);
            }
            if self.input.key_pressed(42) && state.tip + 1 < tips {
                state.tip += 1;
                state.info_scroll = 0.;
                self.mark_read(&mut state);
            }
        }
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
        if !state.active {
            return;
        }
        ui.fill_rect(
            0.,
            0.,
            ui.display_size_x() as f32,
            ui.display_size_y() as f32,
            0.,
            0.,
            0.,
            0.45,
        );
        self.draw_layout(&ui, ox, oy, scale, x, y, down, state.focus);
        if Self::hit(
            &mut state,
            6000,
            self.rect("BtnClose"),
            true,
            x,
            y,
            press,
            release,
        ) {
            state.active = false;
            self.game.set_help_open(false);
            state.held = -1;
            return;
        }
        let cat_count = self.game.help_category_count();
        if state.cat >= cat_count {
            state.cat = (cat_count - 1).max(0);
        }
        let list1 = self.rect("List1");
        let body1 = list_body(list1);
        if list1.contains(x, y) {
            let wheel = ui.mouse_wheel();
            if wheel != 0. {
                state.cat_scroll = clamp_scroll(list1, cat_count, state.cat_scroll - wheel * 24.);
            }
        }
        if body1.w > 0. && body1.h > 0. {
            state.hovered_cat = -1;
            for i in 0..cat_count {
                let row_y = body1.y + i as f32 * 24. - state.cat_scroll;
                if row_y + 24. < body1.y || row_y > body1.y + body1.h {
                    continue;
                }
                let row = Rect {
                    x: body1.x,
                    y: row_y,
                    w: body1.w,
                    h: 24.,
                };
                if body1.contains(x, y) && row.contains(x, y) {
                    state.hovered_cat = i;
                }
                if Self::hit(
                    &mut state,
                    6100 + i,
                    row,
                    body1.contains(x, y),
                    x,
                    y,
                    press,
                    release,
                ) {
                    state.cat = i;
                    state.focus = 0;
                    state.tip = 0;
                    state.tip_scroll = 0.;
                    state.info_scroll = 0.;
                    self.mark_read(&mut state);
                }
            }
        }
        paint_list(
            &ui,
            &self.game,
            &self.sprites.borrow(),
            body1,
            true,
            -1,
            cat_count,
            state.cat,
            state.hovered_cat,
            state.cat_scroll,
            ox,
            oy,
            scale,
        );
        self.scrollbar(
            &ui,
            list1,
            cat_count as f32 * 24.,
            state.cat_scroll,
            ox,
            oy,
            scale,
            x,
            y,
            down,
        );

        let cat_id = self.category(&mut state);
        let tip_count = if cat_id >= 0 {
            self.game.help_tip_count(cat_id)
        } else {
            0
        };
        if state.tip >= tip_count {
            state.tip = (tip_count - 1).max(0);
        }
        let list2 = self.rect("List2");
        let body2 = list_body(list2);
        if list2.contains(x, y) {
            let wheel = ui.mouse_wheel();
            if wheel != 0. {
                state.tip_scroll = clamp_scroll(list2, tip_count, state.tip_scroll - wheel * 24.);
            }
        }
        if body2.w > 0. && body2.h > 0. {
            state.hovered_tip = -1;
            for i in 0..tip_count {
                let row_y = body2.y + i as f32 * 24. - state.tip_scroll;
                if row_y + 24. < body2.y || row_y > body2.y + body2.h {
                    continue;
                }
                let row = Rect {
                    x: body2.x,
                    y: row_y,
                    w: body2.w,
                    h: 24.,
                };
                if body2.contains(x, y) && row.contains(x, y) {
                    state.hovered_tip = i;
                }
                if Self::hit(
                    &mut state,
                    6300 + i,
                    row,
                    body2.contains(x, y),
                    x,
                    y,
                    press,
                    release,
                ) {
                    state.tip = i;
                    state.focus = 1;
                    state.info_scroll = 0.;
                    self.mark_read(&mut state);
                }
            }
        }
        paint_list(
            &ui,
            &self.game,
            &self.sprites.borrow(),
            body2,
            false,
            cat_id,
            tip_count,
            state.tip,
            state.hovered_tip,
            state.tip_scroll,
            ox,
            oy,
            scale,
        );
        self.scrollbar(
            &ui,
            list2,
            tip_count as f32 * 24.,
            state.tip_scroll,
            ox,
            oy,
            scale,
            x,
            y,
            down,
        );

        let edit = self.rect("EditInfo");
        let text_rect = Rect {
            x: edit.x + 4.,
            y: edit.y + 4.,
            w: (edit.w - 24.).max(0.),
            h: (edit.h - 8.).max(0.),
        };
        let text = if cat_id >= 0 && tip_count > 0 {
            self.game.help_tip_body(cat_id, state.tip).to_owned()
        } else {
            String::new()
        };
        let text_w = ui.text_width_native(1, 13., &text);
        let est_lines = (text_w / text_rect.w.max(1.) + 6.).max(1.);
        let content_h = est_lines * 21.;
        let max_scroll = (content_h - text_rect.h).max(0.);
        if edit.contains(x, y) {
            let wheel = ui.mouse_wheel();
            if wheel != 0. {
                state.info_scroll = (state.info_scroll - wheel * 36.).clamp(0., max_scroll);
            }
        }
        state.info_scroll = state.info_scroll.clamp(0., max_scroll);
        if text_rect.w > 0. && text_rect.h > 0. {
            let text_ui = ui.clone();
            let scroll = state.info_scroll;
            clip(&ui, text_rect, ox, oy, scale, move || {
                text_ui.text_at_native_sc(
                    1,
                    ox + text_rect.x * scale,
                    oy + (text_rect.y - scroll) * scale,
                    13. * scale,
                    text_rect.w * scale,
                    8. * scale,
                    0.,
                    0.,
                    0.,
                    1.,
                    &text,
                );
            });
        }
        self.scrollbar(
            &ui,
            edit,
            content_h,
            state.info_scroll,
            ox,
            oy,
            scale,
            x,
            y,
            down,
        );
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
            CharacterStats, GameplayCatalog, HelpCategory, HelpTipDefinition, LevelDefinition,
            RoleDefinition,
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

    fn setup() -> (
        ComRc<IPal4HelpWindow>,
        Rc<RefCell<Pal4Session>>,
        Rc<RefCell<SyntheticInputBridge>>,
    ) {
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
        catalog.help_categories = vec![
            HelpCategory {
                id: 0,
                name: "First".into(),
            },
            HelpCategory {
                id: 2,
                name: "Second".into(),
            },
        ];
        catalog.help_tips = vec![
            HelpTipDefinition {
                id: 1,
                category: 0,
                title: "A".into(),
                body: "A".into(),
                quest_id: 0,
            },
            HelpTipDefinition {
                id: 2,
                category: 2,
                title: "B".into(),
                body: "B".into(),
                quest_id: 0,
            },
            HelpTipDefinition {
                id: 3,
                category: 2,
                title: "C".into(),
                body: "C".into(),
                quest_id: 0,
            },
        ];
        let session = Rc::new(RefCell::new(Pal4Session::new()));
        session
            .borrow_mut()
            .install_catalog(Rc::new(catalog))
            .unwrap();
        let input = Rc::new(RefCell::new(SyntheticInputBridge::new(Rc::new(
            RefCell::new(NoInput),
        ))));
        let game = Pal4MenuState::create(session.clone());
        let panel = Pal4HelpWindow::create(game, InputService::create(input.clone()));
        (panel, session, input)
    }

    #[test]
    fn native_help_window_tracks_focus_and_read_state() {
        let (panel, session, input) = setup();
        assert!(!panel.active());
        panel.open(2);
        assert!(panel.active());
        assert!(session.borrow().help_open());
        assert!(session.borrow().state().is_help_tip_read(2));
        assert!(!session.borrow().state().is_help_tip_read(3));
        input.borrow().tap(Key::Enter);
        panel.tick();
        assert_eq!(panel.focus(), 1);
        input.borrow().end_frame();
        input.borrow().tap(Key::Down);
        panel.tick();
        assert!(session.borrow().state().is_help_tip_read(3));
        input.borrow().end_frame();
        input.borrow().tap(Key::Escape);
        panel.tick();
        assert_eq!(panel.focus(), 0);
        input.borrow().end_frame();
        input.borrow().tap(Key::Escape);
        panel.tick();
        assert!(!panel.active());
        assert!(!session.borrow().help_open());
    }

    #[test]
    fn native_help_window_clamps_scroll_and_empty_categories() {
        let (panel, _, _) = setup();
        panel.open(99);
        assert!(panel.inner::<Pal4HelpWindow>().state.borrow().cat == 0);
        assert_eq!(
            clamp_scroll(
                Rect {
                    x: 0.,
                    y: 0.,
                    w: 100.,
                    h: 102.
                },
                10,
                1000.
            ),
            144.
        );
        assert_eq!(
            clamp_scroll(
                Rect {
                    x: 0.,
                    y: 0.,
                    w: 100.,
                    h: 102.
                },
                1,
                1000.
            ),
            0.
        );
        panel.close();
        assert!(!panel.active());
    }
}
