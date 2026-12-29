use std::cell::RefCell;

#[cfg(feature = "agent")]
use super::agent_ui_inspection::{BoundsSpace, InspectionCollector};
use crosscom::ComRc;
use radiance::{
    comdef::IUiHost,
    ui::{ControlKind, UiEvent, UiNode, UiNodeInspection, UiPointer, UiRect, UiTree, UiTreeFrame},
};
use radiance_scripting::comdef::services::{IInputService, ISprite, IUiLayoutHandle};

use crate::loaders::cegui::ui_tree::{build_ui_tree, set_node_sprite};

use super::{
    comdef::{IPal4MenuState, IPal4MissionMenu, IPal4MissionMenuImpl},
    menu_state::Pal4MenuState,
    native_ui::{
        InteractiveList, ListChrome, MenuFrameContext, MenuListGeometry, MenuListState,
        MenuScreenResult, NativeLayout, NativeList, NativeListStyle, NativePainter,
        NativeTextBlock, Rect, group_nodes, paint_region,
    },
};

const FIRST_ROW: u32 = 0x10000;
const SCROLLBAR: u32 = u32::MAX - 10;
const DETAILS: u32 = u32::MAX - 11;
const PICTURE: u32 = u32::MAX - 12;
const DESCRIPTION: u32 = u32::MAX - 13;
const STORY: u32 = u32::MAX - 14;
const LIST: u32 = u32::MAX - 15;
const ROW_STYLE: NativeListStyle = NativeListStyle {
    brush_top: 2.,
    brush_height: 24.,
    separator_top: 25.,
    text_top: 8.,
    selection_uses_hover: false,
};

enum MissionAction {
    Mode(i32),
    Select(i32),
}

#[derive(Default)]
struct State {
    mode: i32,
    list: MenuListState,
}

struct MissionFrame {
    resolved: UiTreeFrame,
    rows: NativeList,
    text: String,
    _picture: Option<ComRc<ISprite>>,
}

impl MissionFrame {
    fn present(
        &self,
        tree: &UiTree,
        list: &InteractiveList,
        chrome: &ListChrome,
        ui: &ComRc<IUiHost>,
        inspection: Option<&mut Vec<UiNodeInspection>>,
    ) {
        tree.paint_frame_with(ui, &self.resolved, &|_, ctx| match ctx.id {
            id if id == list.paint_node() => {
                self.rows
                    .paint_rows(NativePainter::for_node(ui, ctx), chrome);
            }
            DESCRIPTION | STORY => NativeTextBlock::paint_node(ui, ctx, 1, 10., &self.text, 0.),
            _ => {}
        });
        if let Some(nodes) = inspection {
            *nodes = tree.inspect_frame(&self.resolved);
        }
    }
}

pub(crate) struct Pal4MissionMenu {
    game: ComRc<IPal4MenuState>,
    input: ComRc<IInputService>,
    layout: RefCell<Option<ComRc<IUiLayoutHandle>>>,
    tree: RefCell<Option<UiTree>>,
    rows: RefCell<Option<InteractiveList>>,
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
            rows: RefCell::new(None),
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
        items: &[(u64, &str)],
        tree: &mut UiTree,
        list: &InteractiveList,
    ) -> (MissionFrame, Option<MissionAction>) {
        let geometry = list.geometry;
        let group = tree.node(LIST).expect("installed Mission list");
        state.list.update_pointer(
            geometry,
            items.len() as i32,
            geometry.pointer_in_group(group, frame.pointer),
        );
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
            for id in 0..layout.window_count() {
                if let Some(node) = tree.node_mut(id as u32) {
                    node.visible = self.visible(id, state.mode);
                    node.set_selected(
                        (node.name == "BtnMission" && state.mode == 0)
                            || (node.name == "BtnScenario" && state.mode == 1),
                    );
                }
            }
        }
        let selected = state.list.selected;
        let mission = !items.is_empty() && state.mode == 0;
        let scenario = !items.is_empty() && state.mode != 0;
        let picture = mission
            .then(|| self.game.mission_picture(selected))
            .flatten();
        let picture_node = tree.node_mut(PICTURE).expect("installed Mission picture");
        picture_node.texture = picture.as_ref().map(|image| image.com_id());
        picture_node.visible = picture_node.texture.is_some()
            && picture_node.rect.width > 0.
            && picture_node.rect.height > 0.;
        tree.node_mut(DESCRIPTION).unwrap().visible = mission;
        tree.node_mut(STORY).unwrap().visible = scenario;
        let text = if mission {
            self.game.mission_description(selected).to_owned()
        } else if scenario {
            self.game.story_memo(selected).to_owned()
        } else {
            String::new()
        };
        geometry.relative_to(geometry.viewport).sync_scrollbar(
            tree,
            "__list_scrollbar",
            items.len() as i32,
            state.list.scroll,
            true,
        );
        let mut rows = list.bind(tree, &state.list, items.len(), |index| items[index].0);
        let (mut resolved, events) = InteractiveList::resolve_tree(tree, frame);
        let mut action = None;
        let before_scroll = state.list.scroll;
        for event in events {
            match event {
                UiEvent::Clicked { id, name, .. } if frame.pointer.released => {
                    action = match name.as_str() {
                        "BtnMission" => Some(MissionAction::Mode(0)),
                        "BtnScenario" => Some(MissionAction::Mode(1)),
                        _ => list.clicked(tree, &rows, id).map(MissionAction::Select),
                    };
                }
                UiEvent::ScrollChanged {
                    id: SCROLLBAR,
                    value,
                    ..
                } => {
                    state.list.set_scroll(geometry, items.len() as i32, value);
                }
                _ => {}
            }
        }
        if state.list.scroll != before_scroll {
            rows = list.bind(tree, &state.list, items.len(), |index| items[index].0);
            let pointer = frame.screen_pointer();
            resolved = tree.refresh_frame(frame.ui, &resolved, [pointer.x, pointer.y]);
        }
        let rows = list.prepare(tree, &resolved, rows, ROW_STYLE, |index| {
            (items[index].1.to_owned(), None)
        });
        (
            MissionFrame {
                resolved,
                rows,
                text,
                _picture: picture,
            },
            action,
        )
    }
}

impl IPal4MissionMenuImpl for Pal4MissionMenu {
    fn install(&self, layout: Option<ComRc<IUiLayoutHandle>>) {
        let art = NativeLayout(layout.clone());
        *self.chrome.borrow_mut() = ListChrome::from_window(&art, "List");
        let geometry = MenuListGeometry::new(art.rect("List"), 0.);
        let mut rows = None;
        *self.tree.borrow_mut() = layout.as_ref().map(|l| {
            let mut tree = build_ui_tree(l);
            geometry.install_scrollbar(&mut tree, l, SCROLLBAR, "__list_scrollbar", "List");
            rows = Some(InteractiveList::install(
                &mut tree,
                geometry,
                FIRST_ROW,
                "MissionRow",
                "MissionListContent",
            ));
            let picture = art.rect("ImgMission");
            let story = art.rect("ListStory");
            let body = rows.as_ref().unwrap().paint_node();
            let list_window = art.find("List");
            let detail_windows =
                ["PanelPicture", "PanelDesc", "PanelScenario"].map(|name| art.find(name));
            let mut nodes = tree.roots().to_vec();
            nodes.extend([
                UiNode::new(
                    PICTURE,
                    "MissionPicture",
                    UiRect::new(picture.x, picture.y, picture.w, picture.h),
                    ControlKind::Static,
                ),
                paint_region(
                    DESCRIPTION,
                    "MissionDescription",
                    art.rect("EditDescription"),
                ),
                paint_region(
                    STORY,
                    "MissionStory",
                    Rect {
                        x: story.x + 8.,
                        y: story.y + 8.,
                        w: (story.w - 44.).max(0.),
                        h: (story.h - 16.).max(0.),
                    },
                ),
            ]);
            group_nodes(&mut nodes, LIST, "MissionList", geometry.viewport, |node| {
                node.id == SCROLLBAR
                    || node.id == body
                    || list_window.is_some_and(|id| art.is_under(node.id, id))
            });
            group_nodes(
                &mut nodes,
                DETAILS,
                "MissionDetails",
                Rect::default(),
                |node| {
                    matches!(node.id, PICTURE | DESCRIPTION | STORY)
                        || detail_windows
                            .iter()
                            .flatten()
                            .any(|&id| art.is_under(node.id, id))
                },
            );
            UiTree::from_roots(nodes)
        });
        *self.rows.borrow_mut() = rows;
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
        let mut state = self.state.borrow_mut();
        let items = self
            .game
            .inner::<Pal4MenuState>()
            .mission_menu_rows(state.mode != 0);
        let mut tree = self.tree.borrow_mut();
        let list = self.rows.borrow();
        let (Some(tree), Some(list)) = (tree.as_mut(), list.as_ref()) else {
            return MenuScreenResult::default();
        };
        let (prepared, action) = self.prepare_layout(frame, &mut state, &items, tree, list);
        prepared.present(tree, list, &self.chrome.borrow(), frame.ui, inspection);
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
        let list_content = named(&press, "MissionListContent");
        assert!(list_content.custom_paint && old.parent == Some(list_content.id));
        assert!(near(list_content.bounds.x, fitted.x + rows.body.x * scale));
        let list_group = named(&press, "MissionList");
        assert_eq!(list_content.parent, Some(list_group.id));
        assert_eq!(
            named(&press, "__list_scrollbar").parent,
            Some(list_group.id)
        );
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

        assert!(named(&story, "MissionStory").custom_paint);
        assert!(!named(&story, "MissionDescription").visible);
        {
            let mut tree = panel.tree.borrow_mut();
            tree.as_mut().unwrap().node_mut(DETAILS).unwrap().rect.x += 16.;
        }
        let moved = render(tab, false, false, false, 0.);
        let memo = named(&moved, "MissionStory");
        assert!(near(
            memo.bounds.x,
            named(&story, "MissionStory").bounds.x + 16. * scale
        ));
        assert!(recording.calls.borrow().iter().any(|call| matches!(call,
            UiCall::TextAt { x, s, .. } if s == "Memo" && near(*x, memo.bounds.x))));
        {
            let mut tree = panel.tree.borrow_mut();
            tree.as_mut().unwrap().node_mut(DETAILS).unwrap().visible = false;
        }
        let hidden = render(tab, false, false, false, 0.);
        assert!(!named(&hidden, "MissionStory").visible && !has_text("Memo"));

        menu.reset();
        let before = render(point, false, false, false, 0.);
        let dx = list.w + 10.;
        {
            let mut tree = panel.tree.borrow_mut();
            tree.as_mut().unwrap().node_mut(LIST).unwrap().rect.x += dx;
        }
        render(point, false, false, false, -1.);
        assert_eq!(panel.state.borrow().list.scroll, 0.);
        let moved = render([point[0] + dx, point[1]], false, false, false, -1.);
        assert!(panel.state.borrow().list.scroll > 0.);
        for name in ["MissionListContent", "__list_scrollbar", "MissionRow1"] {
            assert!(near(
                named(&moved, name).bounds.x,
                named(&before, name).bounds.x + dx * scale
            ));
        }
    }
}
