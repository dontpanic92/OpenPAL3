use std::cell::RefCell;

#[cfg(feature = "agent")]
use super::agent_ui_inspection::{BoundsSpace, InspectionCollector};
use crosscom::ComRc;
use radiance::{
    comdef::IUiHost,
    ui::{UiBoundList, UiEvent, UiNodeInspection, UiPointer, UiRect, UiTree},
};
use radiance_scripting::comdef::services::{IInputService, IUiLayoutHandle};

use crate::loaders::cegui::ui_tree::{build_ui_tree, set_node_sprite};

use super::{
    comdef::{IPal4MenuState, IPal4MissionMenu, IPal4MissionMenuImpl},
    menu_state::Pal4MenuState,
    native_ui::{
        ListChrome, MenuFrameContext, MenuListGeometry, MenuListState, MenuScreenResult,
        NativeLayout, Rect, hit_button,
    },
    ui_action::ui_action,
};

const FIRST_ROW: u32 = 0x10000;
const SCROLLBAR: u32 = u32::MAX - 10;

enum MissionAction {
    Mode(i32),
    Select(i32),
}

#[derive(Default)]
struct State {
    mode: i32,
    list: MenuListState,
}

pub(crate) struct Pal4MissionMenu {
    game: ComRc<IPal4MenuState>,
    input: ComRc<IInputService>,
    layout: RefCell<Option<ComRc<IUiLayoutHandle>>>,
    tree: RefCell<Option<UiTree>>,
    rows: RefCell<UiBoundList>,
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
            rows: RefCell::new(UiBoundList::new([])),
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

    fn prepare_layout(
        &self,
        frame: MenuFrameContext<'_>,
        state: &mut State,
        geometry: MenuListGeometry,
        items: &[(u64, &str)],
        inspection: Option<&mut Vec<UiNodeInspection>>,
    ) -> (Option<MissionAction>, Option<usize>) {
        let mut tree_guard = self.tree.borrow_mut();
        let Some(tree) = tree_guard.as_mut() else {
            return (None, None);
        };
        if let Some(layout) = self.layout.borrow().as_ref() {
            for (name, mission, story) in [
                ("zj", "renwutishia", "juqinggaishua"),
                ("ImageLabel", "renwubiaoti", "juqingzhangjie"),
            ] {
                set_node_sprite(
                    tree,
                    layout,
                    name,
                    0,
                    "zi0",
                    if state.mode == 0 { mission } else { story },
                );
            }
        }
        for node in tree
            .roots_mut()
            .iter_mut()
            .take_while(|node| node.id < FIRST_ROW)
        {
            node.visible = self.visible(node.id as i32, state.mode);
            node.set_selected(
                (node.name == "BtnMission" && state.mode == 0)
                    || (node.name == "BtnScenario" && state.mode == 1),
            );
        }
        geometry.sync_scrollbar(
            tree,
            "__list_scrollbar",
            items.len() as i32,
            state.list.scroll,
            true,
        );
        let bindings = self.rows.borrow();
        let selected = state.list.selected as usize;
        let bind = |tree: &mut UiTree, scroll| {
            let visible = geometry.visible(scroll, items.len());
            let first = visible.start;
            bindings.bind_range(tree, visible, |tree, row| {
                let node = tree.node_mut(row.control).expect("installed mission row");
                node.rect = row
                    .item
                    .map_or(UiRect::default(), |item| geometry.clipped(item, scroll));
                node.visible = node.rect.width > 0. && node.rect.height > 0.;
                node.set_selected(row.item == Some(selected));
                row.item.filter(|_| node.visible).map(|item| items[item].0)
            });
            first
        };
        let mut first = bind(tree, state.list.scroll);
        let (resolved, events) = tree.update_frame(
            frame.ui,
            frame.origin,
            [frame.scale; 2],
            UiPointer {
                wheel: 0.,
                ..frame.screen_pointer()
            },
            None,
        );
        let mut action = None;
        for event in events {
            match event {
                UiEvent::Clicked { id, name, .. } if frame.pointer.released => {
                    action = match name.as_str() {
                        "BtnMission" => Some(MissionAction::Mode(0)),
                        "BtnScenario" => Some(MissionAction::Mode(1)),
                        _ if bindings.binding(tree, id).is_some() => Some(MissionAction::Select(
                            (first + (id - FIRST_ROW) as usize) as i32,
                        )),
                        _ => continue,
                    };
                }
                UiEvent::ScrollChanged {
                    id: SCROLLBAR,
                    value,
                    ..
                } => {
                    state.list.set_scroll(geometry, items.len() as i32, value);
                    first = bind(tree, state.list.scroll);
                }
                _ => {}
            }
        }
        let hovered = tree.roots().iter().find_map(|node| {
            (node.id >= FIRST_ROW
                && node.id < SCROLLBAR
                && resolved.root_control_state(node).hovered)
                .then(|| first + (node.id - FIRST_ROW) as usize)
        });
        tree.paint_frame(frame.ui, &resolved);
        if let Some(nodes) = inspection {
            *nodes = tree.inspect_frame(&resolved);
        }
        (action, hovered)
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
        let geometry = MenuListGeometry::new(art.rect("List"), 0.);
        let rows = FIRST_ROW..FIRST_ROW + geometry.slots();
        *self.rows.borrow_mut() = UiBoundList::new(rows.clone());
        *self.tree.borrow_mut() = layout.as_ref().map(|l| {
            let mut tree = build_ui_tree(l);
            geometry.install_scrollbar(&mut tree, l, SCROLLBAR, "__list_scrollbar", "List");
            for id in rows {
                tree.push_root(hit_button(
                    id,
                    &format!("MissionRow{}", id - FIRST_ROW),
                    Rect::default(),
                ));
            }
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
        state.list.navigate(
            MenuListGeometry::new(self.art().rect("List"), 0.),
            count,
            self.input.key_pressed(40),
            self.input.key_pressed(42),
        );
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
        self.paint_native(
            MenuFrameContext {
                ui: &ui,
                origin: [ox, oy],
                scale,
                pointer: UiPointer {
                    x,
                    y,
                    down,
                    clicked: press,
                    released: release,
                    wheel: ui.mouse_wheel(),
                    ..UiPointer::default()
                },
                clock: 0.,
            },
            None,
        );
    }
}

impl Pal4MissionMenu {
    pub(super) fn paint_screen(
        &self,
        frame: MenuFrameContext<'_>,
        #[cfg(feature = "agent")] inspection: Option<&mut InspectionCollector<'_>>,
    ) -> MenuScreenResult {
        #[cfg(feature = "agent")]
        if let Some(inspection) = inspection {
            let mut nodes = Vec::new();
            let result = self.paint_native(frame, Some(&mut nodes));
            inspection.add_screen_layer("mission", &nodes, BoundsSpace::Screen);
            return result;
        }
        self.paint_native(frame, None)
    }

    fn paint_native(
        &self,
        frame: MenuFrameContext<'_>,
        inspection: Option<&mut Vec<UiNodeInspection>>,
    ) -> MenuScreenResult {
        let MenuFrameContext {
            ui,
            origin: [ox, oy],
            scale,
            pointer,
            ..
        } = frame;
        let mut state = self.state.borrow_mut();
        let art = self.art();
        let rows = MenuListGeometry::new(art.rect("List"), 0.);
        let body = rows.body;
        let items = self
            .game
            .inner::<Pal4MenuState>()
            .mission_menu_rows(state.mode != 0);
        state.list.update_pointer(rows, items.len() as i32, pointer);
        let (action, hovered) = self.prepare_layout(frame, &mut state, rows, &items, inspection);
        if body.w > 0. && body.h > 0. {
            let paint_ui = ui.clone();
            let chrome = self.chrome.borrow().clone();
            let (selected, scroll) = (state.list.selected as usize, state.list.scroll);
            let visible = rows.visible(scroll, items.len());
            let titles: Vec<_> = items[visible.clone()]
                .iter()
                .map(|item| item.1.to_owned())
                .collect();
            ui.clip_rect(
                ox + body.x * scale,
                oy + body.y * scale,
                ox + (body.x + body.w) * scale,
                oy + (body.y + body.h) * scale,
                ui_action(move || {
                    for (index, title) in visible.clone().zip(&titles) {
                        let row_y = rows.top(index, scroll);
                        let brush = Rect {
                            x: body.x,
                            y: row_y + 2.,
                            w: body.w,
                            h: 24.,
                        };
                        if index == selected {
                            chrome.selection.draw(&paint_ui, brush, ox, oy, scale);
                        }
                        if Some(index) == hovered {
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
        if !items.is_empty() {
            if state.mode == 0 {
                let pic = art.rect("ImgMission");
                if pic.w > 0. && pic.h > 0. {
                    if let Some(image) = self.game.mission_picture(state.list.selected) {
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
                    ui,
                    art.rect("EditDescription"),
                    self.game.mission_description(state.list.selected),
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
                    ui,
                    text,
                    self.game.story_memo(state.list.selected),
                    ox,
                    oy,
                    scale,
                );
            }
        }
        match action {
            Some(MissionAction::Mode(mode)) => {
                state.mode = mode;
                state.list = MenuListState::default();
            }
            Some(MissionAction::Select(index)) => state.list.selected = index,
            None => {}
        }
        MenuScreenResult::default()
    }
}

#[cfg(test)]
mod tests {
    use super::super::native_ui::MENU_LIST_ROW_HEIGHT;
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

    fn setup(
        missions: i32,
    ) -> (
        ComRc<IPal4MissionMenu>,
        Rc<RefCell<SyntheticInputBridge>>,
        Rc<RefCell<Pal4Session>>,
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
        for trunk in 0..missions {
            catalog.missions.push(MissionDefinition {
                depended_id: 0,
                trunk,
                quest_id: 0,
                name: format!("Mission {trunk}"),
                picture: String::new(),
                description: format!("Details {trunk}"),
                story_show: 0,
            });
        }
        catalog.missions.push(MissionDefinition {
            depended_id: 0,
            trunk: 1,
            quest_id: 1,
            name: "Replacement mission".into(),
            picture: String::new(),
            description: "Replacement details".into(),
            story_show: 0,
        });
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
        let game = Pal4MenuState::create(session.clone());
        (
            Pal4MissionMenu::create(game, InputService::create(input.clone())),
            input,
            session,
        )
    }

    #[test]
    fn native_mission_menu_keyboard_and_reset() {
        let (menu, input, _) = setup(3);
        let panel = menu.inner::<Pal4MissionMenu>();
        assert_eq!(panel.count(0), 3);
        assert_eq!(panel.count(1), 1);
        input.borrow().tap(Key::Down);
        menu.tick();
        assert_eq!(panel.state.borrow().list.selected, 1);
        input.borrow().end_frame();
        input.borrow().tap(Key::Down);
        menu.tick();
        assert_eq!(panel.state.borrow().list.selected, 2);
        input.borrow().end_frame();
        input.borrow().tap(Key::Down);
        menu.tick();
        assert_eq!(panel.state.borrow().list.selected, 2);
        panel.state.borrow_mut().mode = 1;
        menu.tick();
        assert_eq!(panel.state.borrow().list.selected, 0);
        menu.reset();
        assert_eq!(panel.state.borrow().mode, 0);
        assert_eq!(panel.state.borrow().list.selected, 0);
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn stock_mission_keeps_release_frames_and_row_bindings_consistent() {
        for (fitted, scale) in super::super::native_ui::acceptance_viewports() {
            stock_mission_release_frames_and_bindings(fitted, scale);
        }
    }

    fn stock_mission_release_frames_and_bindings(fitted: Rect, scale: f32) {
        use crate::{
            loaders::cegui::ui_layout_handle::UiLayoutHandle,
            openpal4::platforms::tests::UnrenderedFactory,
        };
        use radiance_scripting::services::{
            texture_cache::ImguiTextureCache,
            ui_host_recording::{RecordingUiHost, UiCall},
        };

        let vfs = packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
        let cache = Rc::new(RefCell::new(ImguiTextureCache::new(Rc::new(
            UnrenderedFactory(false),
        ))));
        let layout =
            UiLayoutHandle::try_create(&vfs, "/gamedata/ui/layouts/MissionWindow.xml", cache)
                .unwrap();
        let art = NativeLayout(Some(layout.clone()));
        let (menu, input, session) = setup(20);
        menu.install(Some(layout));
        let panel = menu.inner::<Pal4MissionMenu>();
        let (recording, ui) = RecordingUiHost::create();
        let render = |[x, y]: [f32; 2], down, clicked, released, wheel| {
            recording.calls.borrow_mut().clear();
            let mut nodes = Vec::new();
            panel.paint_native(
                MenuFrameContext {
                    ui: &ui,
                    origin: [fitted.x, fitted.y],
                    scale,
                    pointer: UiPointer {
                        x,
                        y,
                        down,
                        clicked,
                        released,
                        wheel,
                        ..UiPointer::default()
                    },
                    clock: 0.,
                },
                Some(&mut nodes),
            );
            nodes
        };
        let named = |nodes: &[UiNodeInspection], name| {
            nodes
                .iter()
                .find(|node| node.name == name)
                .cloned()
                .unwrap()
        };
        let has_text = |text| {
            recording.calls.borrow().iter().any(|call| {
                matches!(
                    call, UiCall::TextAt { s, .. } if s == text
                )
            })
        };
        let list = art.rect("List");
        let rows = MenuListGeometry::new(list, 0.);
        let point = [rows.body.x + 10., rows.top(1, 0.) + 10.];

        let press = render(point, true, true, false, 0.);
        let old = named(&press, "MissionRow1");
        assert!(old.captured && has_text("Details 0"));
        let near = |a: f32, b: f32| (a - b).abs() < 0.01;
        assert!(near(old.bounds.y, fitted.y + rows.top(1, 0.) * scale));
        session
            .borrow_mut()
            .state_mut()
            .set_script_globals(vec![1, 1]);
        let release = render(point, false, false, true, 0.);
        assert_ne!(named(&release, "MissionRow1").binding_key, old.binding_key);
        assert_eq!(panel.state.borrow().list.selected, 0);
        assert!(has_text("Replacement mission") && has_text("Details 0"));

        render(point, true, true, false, 0.);
        let release = render(point, false, false, true, 0.);
        assert!(named(&release, "MissionRow0").selected && has_text("Details 0"));
        let next = render(point, false, false, false, 0.);
        assert!(named(&next, "MissionRow1").selected && has_text("Replacement details"));
        menu.reset();

        let press = render(point, true, true, false, 0.);
        let release = render(point, false, false, true, -3.);
        assert_ne!(
            named(&press, "MissionRow1").binding_key,
            named(&release, "MissionRow1").binding_key
        );
        assert_eq!(panel.state.borrow().list.selected, 0);
        let scroll = panel.state.borrow().list.scroll;
        menu.tick();
        assert_eq!(panel.state.borrow().list.scroll, scroll);

        render(point, false, false, false, 100.);
        let thumb = [list.x + list.w - 17., list.y + 31.];
        let press = render(thumb, true, true, false, 0.);
        assert!(named(&press, "__list_scrollbar").captured);
        let drag = [point[0], thumb[1] + 45.];
        let dragged = render(drag, true, false, false, 0.);
        assert!(panel.state.borrow().list.scroll > 0.);
        assert!(
            dragged
                .iter()
                .filter(|node| node.name.starts_with("MissionRow"))
                .all(|node| !node.hovered && !node.captured)
        );
        render(drag, false, false, true, 0.);

        let bottom = render(point, false, false, false, -100.);
        let last = bottom
            .iter()
            .find(|node| node.binding_key == Some(19 << 32))
            .unwrap();
        assert!(near(last.bounds.height, MENU_LIST_ROW_HEIGHT * scale));
        assert!(near(
            last.bounds.y + last.bounds.height,
            fitted.y + (rows.body.y + rows.body.h) * scale
        ));
        input.borrow().tap(Key::Down);
        menu.tick();
        assert_eq!(panel.state.borrow().list.scroll, MENU_LIST_ROW_HEIGHT);

        let scenario = art.rect("BtnScenario");
        let tab = [scenario.x + scenario.w * 0.5, scenario.y + scenario.h * 0.5];
        render(tab, true, true, false, 0.);
        let release = render(tab, false, false, true, 0.);
        assert!(named(&release, "BtnMission").selected && !named(&release, "BtnScenario").selected);
        assert!(has_text("Replacement details") && !has_text("Memo"));
        let story = render(tab, false, false, false, 0.);
        assert!(named(&story, "BtnScenario").selected && has_text("Memo"));
    }
}
