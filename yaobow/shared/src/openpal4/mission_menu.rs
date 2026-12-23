use std::cell::RefCell;

use crosscom::ComRc;
use radiance::{
    comdef::IUiHost,
    ui::{ControlKind, UiEvent, UiPointer, UiRect, UiTree},
};
use radiance_scripting::comdef::services::{IInputService, IUiLayoutHandle};

use crate::loaders::cegui::ui_tree::{
    attach_pal4_scrollbar, build_ui_tree, set_node_sprite, sync_pal4_scrollbar,
};

use super::{
    comdef::{IPal4MenuState, IPal4MissionMenu, IPal4MissionMenuImpl},
    native_ui::{ListChrome, NativeLayout, Rect},
    ui_action::ui_action,
};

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
    tree: RefCell<Option<UiTree>>,
    chrome: RefCell<ListChrome>,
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
            tree: RefCell::new(None),
            chrome: RefCell::new(ListChrome::default()),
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

    #[allow(clippy::too_many_arguments)]
    fn draw_layout(
        &self,
        ui: &ComRc<IUiHost>,
        ox: f32,
        oy: f32,
        scale: f32,
        x: f32,
        y: f32,
        down: bool,
        press: bool,
        release: bool,
        mode: i32,
        list: Rect,
        content_h: f32,
        scroll: f32,
    ) -> Vec<UiEvent> {
        let mut tree_guard = self.tree.borrow_mut();
        let Some(tree) = tree_guard.as_mut() else {
            return Vec::new();
        };
        for node in tree.roots_mut() {
            if node.name == "__list_scrollbar" {
                continue;
            }
            node.visible = self.visible(node.id as i32, mode);
            if let ControlKind::Button { selected, .. } = &mut node.kind {
                *selected = (node.name == "BtnMission" && mode == 0)
                    || (node.name == "BtnScenario" && mode == 1);
            }
        }
        sync_pal4_scrollbar(
            tree,
            "__list_scrollbar",
            UiRect::new(list.x + list.w - 34., list.y, 34., list.h),
            (list.h - 6.).max(1.),
            content_h,
            scroll,
            list.w > 34. && list.h > 58.,
        );
        let pointer = UiPointer {
            x: ox + x * scale,
            y: oy + y * scale,
            down,
            clicked: press,
            released: release,
            ..UiPointer::default()
        };
        tree.render(ui, [ox, oy], scale, pointer)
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
        *self.chrome.borrow_mut() = ListChrome::from_window(&art, "List");
        *self.tree.borrow_mut() = layout.as_ref().map(|l| {
            let mut tree = build_ui_tree(l);
            let list = art.rect("List");
            attach_pal4_scrollbar(
                &mut tree,
                l,
                u32::MAX - 10,
                "__list_scrollbar",
                "List",
                UiRect::new(list.x + list.w - 34., list.y, 34., list.h),
                29.,
                Some((15., 5.)),
                Some((11., 12.)),
                11.,
                27.,
            );
            tree
        });
        *self.layout.borrow_mut() = layout;
    }

    fn reset(&self) {
        *self.state.borrow_mut() = State::default();
        if let Some(tree) = self.tree.borrow_mut().as_mut() {
            tree.reset_pointer();
        }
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
        if let (Some(layout), Some(tree)) = (
            self.layout.borrow().as_ref(),
            self.tree.borrow_mut().as_mut(),
        ) {
            set_node_sprite(
                tree,
                layout,
                "zj",
                0,
                "zi0",
                if state.mode == 0 {
                    "renwutishia"
                } else {
                    "juqinggaishua"
                },
            );
            set_node_sprite(
                tree,
                layout,
                "ImageLabel",
                0,
                "zi0",
                if state.mode == 0 {
                    "renwubiaoti"
                } else {
                    "juqingzhangjie"
                },
            );
        }
        let list = art.rect("List");
        let count_before = self.count(state.mode);
        for event in self.draw_layout(
            &ui,
            ox,
            oy,
            scale,
            x,
            y,
            down,
            press,
            release,
            state.mode,
            list,
            count_before as f32 * 27.,
            state.scroll,
        ) {
            match event {
                UiEvent::Clicked { name, .. } => match name.as_str() {
                    "BtnMission" => {
                        state.mode = 0;
                        state.selected = 0;
                        state.scroll = 0.;
                        state.hovered = -1;
                    }
                    "BtnScenario" => {
                        state.mode = 1;
                        state.selected = 0;
                        state.scroll = 0.;
                        state.hovered = -1;
                    }
                    _ => {}
                },
                UiEvent::ScrollChanged { name, value, .. } if name == "__list_scrollbar" => {
                    state.scroll = value;
                    self.clamp(&mut state);
                }
                _ => {}
            }
        }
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
            let chrome = self.chrome.borrow().clone();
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
                        if index == selected {
                            chrome.selection.draw(&paint_ui, brush, ox, oy, scale);
                        }
                        if index == hovered {
                            chrome.hover.draw(&paint_ui, brush, ox, oy, scale);
                        }
                        chrome.row_sep.draw(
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
