use std::cell::RefCell;

#[cfg(feature = "agent")]
use super::agent_ui_inspection::InspectionCollector;
use crosscom::ComRc;
use radiance::{
    comdef::IUiHost,
    ui::{UiEvent, UiPainter, UiPointer, UiRect, UiTree, UiTreeId, UiTreeInspection},
};
use radiance_scripting::comdef::services::{IInputService, IUiLayoutHandle};

use crate::loaders::cegui::ui_tree::{attach_pal4_scrollbar, build_ui_tree, sync_pal4_scrollbar};

use super::{
    comdef::{IPal4HelpWindow, IPal4HelpWindowImpl, IPal4MenuState},
    native_ui::{
        InteractiveList, ListChrome, MenuFrameContext, MenuListGeometry, MenuListState,
        NativeLayout, NativeListStyle, NativePainter, NativeTextBlock, Rect, Sprite, paint_region,
    },
};

#[derive(Default)]
struct State {
    active: bool,
    focus: i32,
    cat: MenuListState,
    tip: MenuListState,
    info_scroll: f32,
}

pub(crate) struct Pal4HelpWindow {
    shade: super::common_dialog::ViewportShade,
    game: ComRc<IPal4MenuState>,
    input: ComRc<IInputService>,
    layout: RefCell<Option<ComRc<IUiLayoutHandle>>>,
    tree: RefCell<Option<UiTree>>,
    rows: RefCell<Option<[InteractiveList; 2]>>,
    chrome: RefCell<ListChrome>,
    unread_icon: RefCell<Sprite>,
    state: RefCell<State>,
}

ComObject_Pal4HelpWindow!(super::Pal4HelpWindow);

impl Pal4HelpWindow {
    pub fn create(
        game: ComRc<IPal4MenuState>,
        input: ComRc<IInputService>,
    ) -> ComRc<IPal4HelpWindow> {
        ComRc::from_object(Self {
            shade: super::common_dialog::ViewportShade::new("HelpViewportShade", 0.45),
            game,
            input,
            layout: RefCell::new(None),
            tree: RefCell::new(None),
            chrome: RefCell::new(ListChrome::default()),
            unread_icon: RefCell::new(Sprite::default()),
            rows: RefCell::new(None),
            state: RefCell::new(State::default()),
        })
    }

    fn category(&self, state: &mut State) -> i32 {
        let count = self.game.help_category_count();
        if count <= 0 {
            return -1;
        }
        if state.cat.selected < 0 || state.cat.selected >= count {
            state.cat.selected = 0;
        }
        self.game.help_category_id(state.cat.selected)
    }

    fn mark_read(&self, state: &mut State) {
        let cat = self.category(state);
        if cat < 0 {
            return;
        }
        let count = self.game.help_tip_count(cat);
        if count <= 0 {
            state.tip.selected = 0;
            return;
        }
        if state.tip.selected < 0 || state.tip.selected >= count {
            state.tip.selected = 0;
        }
        let tip = self.game.help_tip_id(cat, state.tip.selected);
        if tip >= 0 {
            self.game.mark_help_tip_read(tip);
        }
    }

    fn reset_pointer(&self) {
        if let Some(tree) = self.tree.borrow_mut().as_mut() {
            tree.reset_pointer();
        }
    }

    fn dismiss(&self, state: &mut State) {
        if state.active {
            state.active = false;
            self.game.set_help_open(false);
        }
        self.reset_pointer();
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

fn list_geometry(list: Rect) -> MenuListGeometry {
    MenuListGeometry::with_body(list, list_body(list), HELP_ROW_HEIGHT, HELP_ROW_HEIGHT)
}

fn detail_bounds(edit: Rect) -> Rect {
    Rect {
        x: edit.x + 4.,
        y: edit.y + 4.,
        w: (edit.w - 24.).max(0.),
        h: (edit.h - 8.).max(0.),
    }
}

const FIRST_HELP_CATEGORY: u32 = 0x10000;
const FIRST_HELP_TIP: u32 = 0x20000;
const HELP_DETAIL: u32 = u32::MAX - 13;
const HELP_ROW_HEIGHT: f32 = 24.;
const HELP_FONT: i32 = 1;
const HELP_LINE_SPACE: f32 = 8.;
const HELP_ROW_STYLE: NativeListStyle = NativeListStyle {
    brush_top: 1.,
    brush_height: 22.,
    separator_top: 22.,
    text_top: 6.,
    selection_uses_hover: true,
};

impl IPal4HelpWindowImpl for Pal4HelpWindow {
    fn install(&self, layout: Option<ComRc<IUiLayoutHandle>>) {
        let art = NativeLayout(layout.clone());
        let mut rows = None;
        *self.chrome.borrow_mut() = ListChrome::from_window(&art, "List1");
        *self.unread_icon.borrow_mut() = art.sprite("gy0", "equiped");
        *self.tree.borrow_mut() = layout.as_ref().map(|l| {
            let mut tree = build_ui_tree(l);
            for (idx, (node_name, win_name, step)) in [
                ("__cat_scrollbar", "List1", 24.0),
                ("__tip_scrollbar", "List2", 24.0),
                ("__info_scrollbar", "EditInfo", 36.0),
            ]
            .into_iter()
            .enumerate()
            {
                let r = art.rect(win_name);
                attach_pal4_scrollbar(
                    &mut tree,
                    l,
                    u32::MAX - 10 - idx as u32,
                    node_name,
                    "List1",
                    UiRect::new(r.x + r.w - 16., r.y, 12., r.h),
                    14.,
                    Some((0., 12.)),
                    None,
                    11.,
                    step,
                );
            }
            rows = Some([
                InteractiveList::install(
                    &mut tree,
                    list_geometry(art.rect("List1")),
                    FIRST_HELP_CATEGORY,
                    "HelpCategoryRow",
                    "HelpCategoryContent",
                ),
                InteractiveList::install(
                    &mut tree,
                    list_geometry(art.rect("List2")),
                    FIRST_HELP_TIP,
                    "HelpTipRow",
                    "HelpTipContent",
                ),
            ]);
            tree.push_root(paint_region(
                HELP_DETAIL,
                "HelpDescription",
                detail_bounds(art.rect("EditInfo")),
            ));
            tree
        });
        *self.rows.borrow_mut() = rows;
        *self.layout.borrow_mut() = layout;
    }

    fn open(&self, initial: i32) {
        self.reset_pointer();
        let mut state = self.state.borrow_mut();
        *state = State {
            active: true,
            ..State::default()
        };
        self.game.set_help_open(true);
        for i in 0..self.game.help_category_count() {
            if self.game.help_category_id(i) == initial {
                state.cat.selected = i;
            }
        }
        self.mark_read(&mut state);
    }

    fn close(&self) {
        self.dismiss(&mut self.state.borrow_mut());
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
                self.dismiss(&mut state);
            }
            return;
        }
        let count = self.game.help_category_count();
        if count <= 0 {
            return;
        }
        if state.cat.selected >= count {
            state.cat.selected = count - 1;
        }
        let cat = self.game.help_category_id(state.cat.selected);
        let tips = self.game.help_tip_count(cat);
        if state.tip.selected >= tips {
            state.tip.selected = (tips - 1).max(0);
        }
        let directions = [
            (self.input.key_pressed(40), false),
            (false, self.input.key_pressed(42)),
        ];
        if state.focus == 0 {
            for (up, down) in directions {
                if state.cat.step_selection(count, up, down) {
                    state.tip = MenuListState::default();
                    state.info_scroll = 0.;
                    self.mark_read(&mut state);
                }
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
            for (up, down) in directions {
                if state.tip.step_selection(tips, up, down) {
                    state.info_scroll = 0.;
                    self.mark_read(&mut state);
                }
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

impl Pal4HelpWindow {
    pub(super) fn paint_screen(
        &self,
        frame: MenuFrameContext<'_>,
        #[cfg(feature = "agent")] inspection: Option<&mut InspectionCollector<'_>>,
    ) {
        #[cfg(feature = "agent")]
        if let Some(inspection) = inspection {
            inspection.begin_modal("help", "Help");
            self.paint_native(
                frame,
                Some(&mut |tree| inspection.add_screen_tree("help", tree, |_| None)),
            );
            return;
        }
        self.paint_native(frame, None);
    }

    fn paint_native(
        &self,
        frame: MenuFrameContext<'_>,
        mut inspection: Option<&mut dyn FnMut(UiTreeInspection)>,
    ) {
        const SHADE: UiTreeId = UiTreeId(1);
        const PANEL: UiTreeId = UiTreeId(2);
        let MenuFrameContext { ui, pointer, .. } = frame;
        let mut state = self.state.borrow_mut();
        if !state.active {
            return;
        }
        if let Some(capture) = inspection.as_mut() {
            let mut nodes = Vec::new();
            self.shade.paint(ui, Some(&mut nodes));
            capture(UiTreeInspection { id: SHADE, nodes });
        } else {
            self.shade.paint(ui, None);
        }
        let mut tree_guard = self.tree.borrow_mut();
        let rows_guard = self.rows.borrow();
        let (Some(tree), Some([categories, tips])) = (tree_guard.as_mut(), rows_guard.as_ref())
        else {
            return;
        };
        let list1 = self.rect("List1");
        let list2 = self.rect("List2");
        let edit = self.rect("EditInfo");
        let painter = frame.painter();
        let detail = NativeTextBlock::new(detail_bounds(edit), HELP_FONT, HELP_LINE_SPACE);
        let detail_page = detail.bounds.h.max(1.);
        let sync = |tree: &mut UiTree, name, pane: Rect, page, content, scroll| {
            sync_pal4_scrollbar(
                tree,
                name,
                UiRect::new(pane.x + pane.w - 16., pane.y, 12., pane.h),
                page,
                content,
                scroll,
                pane.w > 20. && pane.h > 40.,
            );
        };
        let cat_count = self.game.help_category_count();
        let tip_count_for = |cat| {
            if cat >= 0 {
                self.game.help_tip_count(cat)
            } else {
                0
            }
        };
        let bind_categories = |tree: &mut UiTree, state: &State| {
            categories.bind(tree, &state.cat, cat_count as usize, |index| {
                self.game.help_category_id(index as i32) as u64
            })
        };
        let bind_tips = |tree: &mut UiTree, state: &State, cat, count: i32| {
            tips.bind(tree, &state.tip, count as usize, |index| {
                self.game.help_tip_id(cat, index as i32) as u64
            })
        };
        let prepare_detail = |tree: &mut UiTree, state: &mut State, cat, count, wheel: f32| {
            let text = if count > 0 {
                self.game.help_tip_body(cat, state.tip.selected).to_owned()
            } else {
                String::new()
            };
            let height = detail.height(painter, &text);
            state.info_scroll =
                (state.info_scroll - wheel).clamp(0., (height - detail_page).max(0.));
            sync(
                tree,
                "__info_scrollbar",
                edit,
                detail_page,
                height,
                state.info_scroll,
            );
            text
        };

        state
            .cat
            .update_pointer(categories.geometry, cat_count, pointer);
        let mut cat_id = self.category(&mut state);
        let mut tip_count = tip_count_for(cat_id);
        state.tip.update_pointer(tips.geometry, tip_count, pointer);
        let mut cat_rows = bind_categories(tree, &state);
        let mut tip_rows = bind_tips(tree, &state, cat_id, tip_count);
        sync(
            tree,
            "__cat_scrollbar",
            list1,
            categories.geometry.body.h,
            categories.geometry.content_height(cat_count),
            state.cat.scroll,
        );
        let sync_tips = |tree: &mut UiTree, state: &State, count| {
            sync(
                tree,
                "__tip_scrollbar",
                list2,
                tips.geometry.body.h,
                tips.geometry.content_height(count),
                state.tip.scroll,
            );
        };
        sync_tips(tree, &state, tip_count);
        let wheel = if edit.contains(pointer.x, pointer.y) && pointer.wheel.is_finite() {
            pointer.wheel * 36.
        } else {
            0.
        };
        let mut text = prepare_detail(tree, &mut state, cat_id, tip_count, wheel);
        let set_mask = |tree: &mut UiTree, focus| {
            if let Some(mask) = tree.find_mut("ImgDisusedMask") {
                mask.visible = focus == 1;
            }
        };
        set_mask(tree, state.focus);

        let (mut resolved, events) = InteractiveList::resolve_tree(tree, frame);
        let mut category = None;
        let mut tip = None;
        let mut close = false;
        let before = [state.cat.scroll, state.tip.scroll];
        for event in events {
            match event {
                UiEvent::SoundRequested { sound_id } => {
                    radiance::ui::UiSurface::play_sound(ui, sound_id)
                }
                UiEvent::Clicked { id, name, .. } => {
                    if name == "BtnClose" {
                        close = true;
                    } else {
                        category = categories.clicked(tree, &cat_rows, id);
                        tip = tips.clicked(tree, &tip_rows, id);
                    }
                }
                UiEvent::ScrollChanged { name, value, .. } => match name.as_str() {
                    "__cat_scrollbar" => state.cat.scroll = value,
                    "__tip_scrollbar" => state.tip.scroll = value,
                    "__info_scrollbar" => state.info_scroll = value,
                    _ => {}
                },
                _ => {}
            }
        }
        // Resolve release against the old bindings; present Help's new selection immediately.
        if let Some(category) = category {
            state.cat.selected = category;
            state.focus = 0;
            state.tip = MenuListState::default();
            state.info_scroll = 0.;
            self.mark_read(&mut state);
            cat_id = self.category(&mut state);
            tip_count = tip_count_for(cat_id);
            sync_tips(tree, &state, tip_count);
        } else if let Some(tip) = tip {
            state.tip.selected = tip;
            state.focus = 1;
            state.info_scroll = 0.;
            self.mark_read(&mut state);
        }
        if category.is_some() || tip.is_some() {
            set_mask(tree, state.focus);
            text = prepare_detail(tree, &mut state, cat_id, tip_count, 0.);
        }
        if category.is_some() || before[0] != state.cat.scroll {
            cat_rows = bind_categories(tree, &state);
        }
        if category.is_some() || tip.is_some() || before[1] != state.tip.scroll {
            tip_rows = bind_tips(tree, &state, cat_id, tip_count);
        }
        if category.is_some() || tip.is_some() || before != [state.cat.scroll, state.tip.scroll] {
            let screen = frame.screen_pointer();
            resolved = tree.refresh_frame(ui, &resolved, [screen.x, screen.y]);
        }
        let chrome = self.chrome.borrow();
        let unread = self.unread_icon.borrow();
        let category_list =
            categories.prepare(tree, &resolved, cat_rows, HELP_ROW_STYLE, |index| {
                let index = index as i32;
                (
                    self.game.help_category_name(index).to_owned(),
                    self.game
                        .help_category_unread(index)
                        .then(|| unread.clone()),
                )
            });
        let tip_list = tips.prepare(tree, &resolved, tip_rows, HELP_ROW_STYLE, |index| {
            let index = index as i32;
            (
                self.game.help_tip_title(cat_id, index).to_owned(),
                self.game
                    .help_tip_unread(cat_id, index)
                    .then(|| unread.clone()),
            )
        });
        let scroll = state.info_scroll;
        let paint: &UiPainter<'_> = &|_, ctx| match ctx.id {
            id if id == categories.paint_node() => {
                category_list.paint_rows(NativePainter::for_node(ui, ctx), &chrome);
            }
            id if id == tips.paint_node() => {
                tip_list.paint_rows(NativePainter::for_node(ui, ctx), &chrome);
            }
            HELP_DETAIL => {
                NativeTextBlock::paint_node(ui, ctx, HELP_FONT, HELP_LINE_SPACE, &text, scroll)
            }
            _ => {}
        };
        if let Some(capture) = inspection {
            capture(UiTreeInspection::present(
                PANEL,
                ui,
                tree,
                &resolved,
                Some(paint),
            ));
        } else {
            tree.paint_frame_with(ui, &resolved, paint);
        }
        if close {
            drop(tree_guard);
            self.dismiss(&mut state);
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
                body: "A\n\n".repeat(30),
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
            HelpTipDefinition {
                id: 4,
                category: 0,
                title: "D".into(),
                body: "D".into(),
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
    fn help_shade_covers_the_viewport_without_layout_assets() {
        use radiance::ui::UiRect;
        use radiance_scripting::services::ui_host_recording::{RecordingUiHost, UiCall};

        let (panel, _, _) = setup();
        panel.open(0);
        let (recording, ui) = RecordingUiHost::create();
        recording.set_display_size(1200, 720);
        let mut trees = Vec::new();
        panel.inner::<Pal4HelpWindow>().paint_native(
            MenuFrameContext {
                ui: &ui,
                origin: [120., 0.],
                scale: 1.2,
                clock: 0.,
                pointer: UiPointer::disabled(),
            },
            Some(&mut |tree| trees.push(tree)),
        );
        assert!(matches!(
            recording.calls.borrow().as_slice(),
            [UiCall::FillRect {
                x0: 0.,
                y0: 0.,
                x1: 1200.,
                y1: 720.,
                r: 0.,
                g: 0.,
                b: 0.,
                a: 0.45
            }]
        ));
        assert_eq!(trees.len(), 1);
        let nodes = &trees[0].nodes;
        assert_eq!(nodes.len(), 1);
        assert_eq!(nodes[0].name, "HelpViewportShade");
        assert_eq!(nodes[0].bounds, UiRect::new(0., 0., 1200., 720.));
        assert_eq!(nodes[0].paint_order, Some(0));
    }

    #[test]
    #[ignore = "requires original PAL4 UI assets; set PAL4_ASSET_ROOT"]
    fn stock_help_rebinds_held_rows_and_cancels_capture_on_reopen() {
        use radiance_scripting::services::ui_host_recording::RecordingUiHost;
        let (panel, session, input) = setup();
        install_stock_layout(&panel);
        let help = panel.inner::<Pal4HelpWindow>();
        let (_, ui) = RecordingUiHost::create();
        let body = list_body(help.rect("List2"));
        let pos = [body.x + 8., body.y + 1.5 * HELP_ROW_HEIGHT];
        let frame = |pointer| {
            help.paint_native(
                MenuFrameContext {
                    ui: &ui,
                    origin: [0.; 2],
                    scale: 1.,
                    pointer,
                    clock: 0.,
                },
                None,
            )
        };
        let press = UiPointer::new(pos, true, true);
        let release = UiPointer {
            x: pos[0],
            y: pos[1],
            released: true,
            ..UiPointer::default()
        };

        panel.open(0);
        frame(press);
        input.borrow().tap(Key::Down);
        panel.tick();
        input.borrow().end_frame();
        frame(release);
        assert!(session.borrow().state().is_help_tip_read(2));
        assert!(!session.borrow().state().is_help_tip_read(3));
        assert_eq!(panel.focus(), 0);

        frame(press);
        input.borrow().tap(Key::Escape);
        panel.tick();
        input.borrow().end_frame();
        assert!(!panel.active());
        panel.open(2);
        frame(release);
        assert!(!session.borrow().state().is_help_tip_read(3));
        frame(press);
        frame(release);
        assert!(session.borrow().state().is_help_tip_read(3));

        panel.open(2);
        let close = help.rect("BtnClose");
        let [x, y] = [close.x + close.w * 0.5, close.y + close.h * 0.5];
        let press = UiPointer::new([x, y], true, true);
        let release = UiPointer {
            x,
            y,
            released: true,
            ..UiPointer::default()
        };
        frame(press);
        input.borrow().tap(Key::Escape);
        panel.tick();
        input.borrow().end_frame();
        assert!(!panel.active());
        panel.open(2);
        frame(release);
        assert!(panel.active());
        frame(press);
        frame(release);
        assert!(!panel.active());
    }

    fn install_stock_layout(panel: &ComRc<IPal4HelpWindow>) {
        use crate::{
            loaders::cegui::ui_layout_handle::UiLayoutHandle,
            openpal4::platforms::tests::UnrenderedFactory,
        };
        use radiance_scripting::services::texture_cache::ImguiTextureCache;
        let root = std::env::var_os("PAL4_ASSET_ROOT").expect("set PAL4_ASSET_ROOT");
        let vfs = packfs::init_virtual_fs(root, None);
        let cache = Rc::new(RefCell::new(ImguiTextureCache::new(Rc::new(
            UnrenderedFactory(false),
        ))));
        panel.install(Some(
            UiLayoutHandle::try_create(&vfs, "/gamedata/ui/layouts/HelpWindow.xml", cache).unwrap(),
        ));
    }

    fn identify_detail_thumb(help: &Pal4HelpWindow, texture: i32) {
        use radiance::ui::{ControlKind, StateVisuals, ThumbVisual};
        let mut tree = help.tree.borrow_mut();
        let ControlKind::ScrollBar { thumb, .. } = &mut tree
            .as_mut()
            .unwrap()
            .find_mut("__info_scrollbar")
            .unwrap()
            .kind
        else {
            panic!("missing Help detail scrollbar")
        };
        *thumb = ThumbVisual::Single(StateVisuals {
            normal: Sprite::from_parts(texture, [0., 0., 1., 1.]).to_ui_visual(),
            ..StateVisuals::default()
        });
    }

    #[test]
    #[ignore = "requires original PAL4 UI assets; set PAL4_ASSET_ROOT"]
    fn stock_help_category_release_rebinds_tips_and_detail_before_paint() {
        use radiance::ui::ControlKind;
        use radiance_scripting::services::ui_host_recording::{RecordingUiHost, UiCall};
        let (panel, session, _) = setup();
        install_stock_layout(&panel);
        panel.open(0);
        let help = panel.inner::<Pal4HelpWindow>();
        let (recording, ui) = RecordingUiHost::create();
        let thumb_sprite = i32::MAX;
        identify_detail_thumb(help, thumb_sprite);
        let thumb_drawn = || {
            recording.calls.borrow().iter().any(|call| {
                matches!(call,
            UiCall::ImageRect { texture_com_id, .. } if *texture_com_id == thumb_sprite)
            })
        };
        let origin = [90., 24.];
        let scale = 1.5;
        let edit = help.rect("EditInfo");
        let category = list_body(help.rect("List1"));
        let tips = list_body(help.rect("List2"));
        let cat_point = [category.x + 8., category.y + 1.5 * HELP_ROW_HEIGHT];
        let tip_point = [tips.x + 8., tips.y + 1.5 * HELP_ROW_HEIGHT];
        let frame = |[x, y]: [f32; 2], down, clicked, released, wheel| {
            recording.calls.borrow_mut().clear();
            let mut trees = Vec::new();
            help.paint_native(
                MenuFrameContext {
                    ui: &ui,
                    origin,
                    scale,
                    clock: 0.,
                    pointer: UiPointer {
                        x,
                        y,
                        down,
                        clicked,
                        released,
                        wheel,
                        ..UiPointer::default()
                    },
                },
                Some(&mut |tree| trees.push(tree)),
            );
            trees
        };
        frame([edit.x + 8., edit.y + 12.], false, false, false, -1.);
        assert_eq!(help.state.borrow().info_scroll, 36.);
        assert!(thumb_drawn());

        frame(cat_point, true, true, false, 0.);
        frame(tip_point, false, false, true, 0.);
        assert!(!session.borrow().state().is_help_tip_read(2));
        assert!(!session.borrow().state().is_help_tip_read(4));

        frame(cat_point, true, true, false, 0.);
        frame(cat_point, false, false, true, 0.);
        assert!(session.borrow().state().is_help_tip_read(2));
        assert!(!session.borrow().state().is_help_tip_read(3));
        assert_eq!(panel.focus(), 0);
        assert_eq!(help.state.borrow().info_scroll, 0.);
        assert!(!thumb_drawn(), "stale detail thumb on category release");
        assert!(recording.calls.borrow().iter().any(|call| matches!(call,
            UiCall::TextAt { x, s, .. } if (*x - (origin[0] + (edit.x + 4.) * scale)).abs() < 0.001 && s == "B"
        )));
        {
            let tree = help.tree.borrow();
            let tree = tree.as_ref().unwrap();
            assert_eq!(
                tree.node(FIRST_HELP_TIP + 1).unwrap().binding_key(),
                Some(3)
            );
            assert!(matches!(
                tree.find("__info_scrollbar").unwrap().kind,
                ControlKind::ScrollBar {
                    max: 0.,
                    value: 0.,
                    ..
                }
            ));
        }

        frame(tip_point, true, true, false, 0.);
        frame(tip_point, false, false, true, 0.);
        assert!(session.borrow().state().is_help_tip_read(3));
        assert_eq!(panel.focus(), 1);

        let close = help.rect("BtnClose");
        let close_point = [close.x + close.w * 0.5, close.y + close.h * 0.5];
        frame(close_point, true, true, false, 0.);
        let outgoing = frame(close_point, false, false, true, 0.);
        assert!(!panel.active());
        assert_eq!(outgoing.len(), 2);
        for name in ["HelpCategoryContent", "HelpTipContent", "HelpDescription"] {
            assert!(
                outgoing[1]
                    .nodes
                    .iter()
                    .any(|node| node.name == name && node.visible && node.custom_paint)
            );
        }

        let calls = recording.calls.borrow();
        for label in ["Second", "B", "C"] {
            assert!(
                calls.iter().any(|call| matches!(call,
                UiCall::TextAt { s, .. } if s == label)),
                "missing {label} on closing frame"
            );
        }
    }

    #[cfg(feature = "agent")]
    #[test]
    #[ignore = "requires original PAL4 UI assets; set PAL4_ASSET_ROOT"]
    fn stock_help_collects_shade_and_panel_without_changing_draw_calls() {
        use agent_server::{AgentCommand, AgentResponse};
        use radiance_scripting::services::ui_host_recording::RecordingUiHost;

        use super::super::agent_ui_inspection::AgentUiInspection;

        let (panel, _, _) = setup();
        install_stock_layout(&panel);
        panel.open(0);
        let help = panel.inner::<Pal4HelpWindow>();
        let (recording, ui) = RecordingUiHost::create();
        recording.set_display_size(1200, 720);
        let frame = MenuFrameContext {
            ui: &ui,
            origin: [120., 0.],
            scale: 1.2,
            pointer: UiPointer::disabled(),
            clock: 0.,
        };
        help.paint_screen(frame, None);
        let uninspected = std::mem::take(&mut *recording.calls.borrow_mut());
        let mut collector = InspectionCollector::new(frame, 4, false, false);
        help.paint_screen(frame, Some(&mut collector));
        assert_eq!(*recording.calls.borrow(), uninspected);

        let mut agent = AgentUiInspection::default();
        collector.publish(&mut agent);
        let AgentResponse::UiInspection(snapshot) =
            agent.dispatch(AgentCommand::InspectUi, 4, false, false)
        else {
            panic!("expected the inspected Help screen");
        };
        let nodes = snapshot["nodes"].as_array().unwrap();
        assert_eq!(snapshot["active_modal"], "Help");
        let [layer] = agent.frame().unwrap().layers.as_slice() else {
            panic!("expected one Help layer");
        };
        assert_eq!(layer.name, "help");
        assert!(layer.modal);
        assert_eq!(layer.trees.len(), 2);
        assert_eq!(nodes[0]["name"], "HelpViewportShade");
        assert_eq!(nodes[0]["tree_index"], 0);
        assert!(nodes[1..].iter().all(|node| node["tree_index"] == 1));
        assert!(
            nodes[1..]
                .iter()
                .any(|node| node["name"] == "HelpDescription")
        );
        for (order, node) in nodes
            .iter()
            .filter(|node| !node["paint_order"].is_null())
            .enumerate()
        {
            assert_eq!(node["paint_order"], order);
        }
    }
    #[test]
    #[ignore = "requires original PAL4 UI assets; set PAL4_ASSET_ROOT"]
    fn stock_help_wheel_updates_detail_and_thumb_on_the_same_frame() {
        use radiance::ui::ControlKind;
        use radiance_scripting::services::ui_host_recording::{RecordingUiHost, UiCall};
        let (panel, _, _) = setup();
        install_stock_layout(&panel);
        panel.open(0);
        let help = panel.inner::<Pal4HelpWindow>();
        let (recording, ui) = RecordingUiHost::create();
        let edit = help.rect("EditInfo");
        let thumb_sprite = i32::MAX;
        identify_detail_thumb(help, thumb_sprite);
        let frame = |wheel| {
            recording.calls.borrow_mut().clear();
            help.paint_native(
                MenuFrameContext {
                    ui: &ui,
                    origin: [0.; 2],
                    scale: 1.,
                    clock: 0.,
                    pointer: UiPointer {
                        x: edit.x + 8.,
                        y: edit.y + 12.,
                        wheel,
                        ..UiPointer::default()
                    },
                },
                None,
            );
        };
        let text_y = || {
            recording
                .calls
                .borrow()
                .iter()
                .find_map(|call| match call {
                    UiCall::TextAt { x, y, s, .. } if *x == edit.x + 4. && s == "A" => Some(*y),
                    _ => None,
                })
                .unwrap()
        };
        let thumb_y = || {
            recording
                .calls
                .borrow()
                .iter()
                .find_map(|call| match call {
                    UiCall::ImageRect {
                        texture_com_id, y0, ..
                    } if *texture_com_id == thumb_sprite => Some(*y0),
                    _ => None,
                })
                .unwrap()
        };
        frame(0.);
        let start = text_y();
        let start_thumb = thumb_y();
        frame(-1.);
        assert_eq!(text_y(), start - 36.);
        let moved_thumb = thumb_y();
        let assert_scroll = |expected| {
            let tree = help.tree.borrow();
            let ControlKind::ScrollBar {
                value, max, page, ..
            } = tree
                .as_ref()
                .unwrap()
                .find("__info_scrollbar")
                .unwrap()
                .kind
            else {
                panic!("missing Help detail scrollbar")
            };
            assert_eq!(page, edit.h - 8.);
            assert_eq!(max, 13. + 60. * (13. + HELP_LINE_SPACE) - page);
            assert_eq!(value, expected);
            assert_eq!(help.state.borrow().info_scroll, expected);
            max
        };
        let max = assert_scroll(36.);
        frame(-1000.);
        assert_scroll(max);
        assert_eq!(text_y(), start - max);
        assert!(
            (moved_thumb - (start_thumb + (thumb_y() - start_thumb) * 36. / max)).abs() < 0.001
        );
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
        assert_eq!(
            panel.inner::<Pal4HelpWindow>().state.borrow().cat.selected,
            0
        );
        let geometry = list_geometry(Rect {
            w: 100.,
            h: 102.,
            ..Rect::default()
        });
        let mut list = MenuListState::default();
        list.set_scroll(geometry, 10, 1000.);
        assert_eq!(list.scroll, 144.);
        list.set_scroll(geometry, 1, list.scroll);
        assert_eq!(list.scroll, 0.);
        panel.close();
        assert!(!panel.active());
    }
}
