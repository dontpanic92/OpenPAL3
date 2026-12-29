use std::cell::RefCell;

use crosscom::ComRc;
use radiance::{
    comdef::IUiHost,
    ui::{UiEvent, UiPointer, UiRect, UiTree},
};
use radiance_scripting::comdef::services::{IInputService, IUiLayoutHandle};

use crate::loaders::cegui::ui_tree::{attach_pal4_scrollbar, build_ui_tree, sync_pal4_scrollbar};

use super::{
    comdef::{IPal4HelpWindow, IPal4HelpWindowImpl, IPal4MenuState},
    native_ui::{
        ListChrome, ListPainter, MenuFrameContext, NativeLayout, NativeList, NativeListRow,
        NativeListStyle, Rect, Sprite, hit_button,
    },
    ui_action::ui_action,
};

#[derive(Default)]
struct State {
    active: bool,
    focus: i32,
    cat: i32,
    tip: i32,
    cat_scroll: f32,
    tip_scroll: f32,
    info_scroll: f32,
}

pub(crate) struct Pal4HelpWindow {
    game: ComRc<IPal4MenuState>,
    input: ComRc<IInputService>,
    layout: RefCell<Option<ComRc<IUiLayoutHandle>>>,
    tree: RefCell<Option<UiTree>>,
    rows: RefCell<[HelpRows; 2]>,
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
            game,
            input,
            layout: RefCell::new(None),
            tree: RefCell::new(None),
            chrome: RefCell::new(ListChrome::default()),
            unread_icon: RefCell::new(Sprite::default()),
            rows: RefCell::new([
                HelpRows::new(Rect::default()),
                HelpRows::new(Rect::default()),
            ]),
            state: RefCell::new(State::default()),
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

    fn reset_pointer(&self) {
        if let Some(tree) = self.tree.borrow_mut().as_mut() {
            tree.reset_pointer();
        }
        for rows in self.rows.borrow_mut().iter_mut() {
            rows.0.reset_pointer();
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

struct HelpRows(UiTree);

impl HelpRows {
    fn new(body: Rect) -> Self {
        let slots = (body.h / HELP_ROW_HEIGHT).ceil() as u32 + 1;
        Self(UiTree::from_roots(
            (0..slots)
                .map(|id| hit_button(id, "Help row", Rect::default()))
                .collect(),
        ))
    }

    fn resolve(
        &mut self,
        frame: MenuFrameContext<'_>,
        body: Rect,
        count: i32,
        scroll: f32,
        identity: impl Fn(i32) -> i32,
    ) -> (i32, Option<i32>) {
        let mut visible = visible_help_rows(body, count, scroll);
        let mut first = None;
        for node in self.0.roots_mut() {
            node.visible = false;
            node.binding_key = None;
            if let Some((index, top)) = visible.next() {
                first.get_or_insert(index);
                let y = top.max(body.y);
                let bottom = (top + HELP_ROW_HEIGHT).min(body.y + body.h);
                node.rect = UiRect::new(body.x, y, body.w, bottom - y);
                node.visible = body.w > 0. && bottom > y;
                node.binding_key = Some(identity(index) as u64);
            }
        }
        let (resolved, events) =
            self.0
                .update_frame(frame.ui, [0.; 2], [1.; 2], frame.pointer, None);
        let hovered = self
            .0
            .roots()
            .iter()
            .find(|node| resolved.root_control_state(node).hovered)
            .and_then(|node| first.map(|first| first + node.id as i32))
            .unwrap_or(-1);
        let selected = events.into_iter().find_map(|event| match event {
            UiEvent::Clicked { id, .. } => first.map(|first| first + id as i32),
            _ => None,
        });
        (hovered, selected)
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

const HELP_ROW_HEIGHT: f32 = 24.;
const HELP_FONT: i32 = 1;
const HELP_TEXT_SIZE: f32 = 13.;
const HELP_LINE_SPACE: f32 = 8.;
const HELP_ROW_STYLE: NativeListStyle = NativeListStyle {
    brush_top: 1.,
    brush_height: 22.,
    separator_top: 22.,
    text_top: 6.,
    selection_uses_hover: true,
};

fn visible_help_rows(body: Rect, count: i32, scroll: f32) -> impl Iterator<Item = (i32, f32)> {
    (0..count).filter_map(move |index| {
        let top = body.y + index as f32 * HELP_ROW_HEIGHT - scroll;
        (top + HELP_ROW_HEIGHT > body.y && top < body.y + body.h).then_some((index, top))
    })
}

fn clamp_scroll(rect: Rect, count: i32, scroll: f32) -> f32 {
    let page = (rect.h - 6.).max(1.);
    let limit = (count as f32 * HELP_ROW_HEIGHT - page).max(0.);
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
    painter: ListPainter<'_>,
    game: &ComRc<IPal4MenuState>,
    chrome: &ListChrome,
    unread_icon: &Sprite,
    body: Rect,
    category: bool,
    category_id: i32,
    count: i32,
    selected: i32,
    hovered: i32,
    scroll: f32,
) {
    if body.w <= 0. || body.h <= 0. {
        return;
    }
    NativeList {
        body,
        style: HELP_ROW_STYLE,
        rows: visible_help_rows(body, count, scroll)
            .map(|(index, top)| {
                let (label, unread) = if category {
                    (
                        game.help_category_name(index),
                        game.help_category_unread(index),
                    )
                } else {
                    (
                        game.help_tip_title(category_id, index),
                        game.help_tip_unread(category_id, index),
                    )
                };
                NativeListRow {
                    top,
                    selected: index == selected,
                    hovered: index == hovered,
                    label: label.to_owned(),
                    leading_icon: unread.then(|| unread_icon.clone()),
                    gray: 0.,
                    extra_cells: Vec::new(),
                }
            })
            .collect(),
    }
    .paint(painter, chrome);
}

impl IPal4HelpWindowImpl for Pal4HelpWindow {
    fn install(&self, layout: Option<ComRc<IUiLayoutHandle>>) {
        let art = NativeLayout(layout.clone());
        *self.rows.borrow_mut() =
            ["List1", "List2"].map(|name| HelpRows::new(list_body(art.rect(name))));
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
            tree
        });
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
                state.cat = i;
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
        self.paint_screen(MenuFrameContext {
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
        });
    }
}

impl Pal4HelpWindow {
    pub(super) fn paint_screen(&self, frame: MenuFrameContext<'_>) {
        let MenuFrameContext {
            ui,
            origin: [ox, oy],
            scale,
            pointer,
            ..
        } = frame;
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
        let cat_count = self.game.help_category_count();
        if state.cat >= cat_count {
            state.cat = (cat_count - 1).max(0);
        }
        let list1 = self.rect("List1");
        let list2 = self.rect("List2");
        let body1 = list_body(list1);
        let body2 = list_body(list2);
        let wheel = |rect: Rect| {
            if rect.contains(pointer.x, pointer.y) && pointer.wheel.is_finite() {
                pointer.wheel
            } else {
                0.
            }
        };
        state.cat_scroll = clamp_scroll(list1, cat_count, state.cat_scroll - wheel(list1) * 24.);
        let (hovered_cat, category) =
            self.rows.borrow_mut()[0].resolve(frame, body1, cat_count, state.cat_scroll, |i| {
                self.game.help_category_id(i)
            });
        if let Some(category) = category {
            state.cat = category;
            state.focus = 0;
            state.tip = 0;
            state.tip_scroll = 0.;
            state.info_scroll = 0.;
            self.mark_read(&mut state);
        }
        let cat_id = self.category(&mut state);
        let tip_count = if cat_id >= 0 {
            self.game.help_tip_count(cat_id)
        } else {
            0
        };
        state.tip = state.tip.min((tip_count - 1).max(0));
        state.tip_scroll = clamp_scroll(list2, tip_count, state.tip_scroll - wheel(list2) * 24.);
        let (hovered_tip, tip) =
            self.rows.borrow_mut()[1].resolve(frame, body2, tip_count, state.tip_scroll, |i| {
                self.game.help_tip_id(cat_id, i)
            });
        if let Some(tip) = tip {
            state.tip = tip;
            state.focus = 1;
            state.info_scroll = 0.;
            self.mark_read(&mut state);
        }

        let edit = self.rect("EditInfo");
        let text_rect = Rect {
            x: edit.x + 4.,
            y: edit.y + 4.,
            w: (edit.w - 24.).max(0.),
            h: (edit.h - 8.).max(0.),
        };
        let text = if tip_count > 0 {
            self.game.help_tip_body(cat_id, state.tip).to_owned()
        } else {
            String::new()
        };
        let content_h = ui.text_height_native_sc(
            HELP_FONT,
            HELP_TEXT_SIZE * scale,
            text_rect.w * scale,
            HELP_LINE_SPACE * scale,
            &text,
        ) / scale;
        let detail_page = text_rect.h.max(1.);
        state.info_scroll =
            (state.info_scroll - wheel(edit) * 36.).clamp(0., (content_h - detail_page).max(0.));
        let before = [state.cat_scroll, state.tip_scroll];
        let mut close = false;
        if let Some(tree) = self.tree.borrow_mut().as_mut() {
            if let Some(mask) = tree.find_mut("ImgDisusedMask") {
                mask.visible = state.focus == 1;
            }
            for (name, list, page, content, scroll) in [
                (
                    "__cat_scrollbar",
                    list1,
                    body1.h,
                    cat_count as f32 * HELP_ROW_HEIGHT,
                    state.cat_scroll,
                ),
                (
                    "__tip_scrollbar",
                    list2,
                    body2.h,
                    tip_count as f32 * HELP_ROW_HEIGHT,
                    state.tip_scroll,
                ),
                (
                    "__info_scrollbar",
                    edit,
                    detail_page,
                    content_h,
                    state.info_scroll,
                ),
            ] {
                sync_pal4_scrollbar(
                    tree,
                    name,
                    UiRect::new(list.x + list.w - 16., list.y, 12., list.h),
                    page,
                    content,
                    scroll,
                    list.w > 20. && list.h > 40.,
                );
            }
            // Wheel applies to the whole pane above, including the scrollbar.
            let (resolved, events) = tree.update_frame(
                ui,
                frame.origin,
                [scale; 2],
                UiPointer {
                    wheel: 0.,
                    ..frame.screen_pointer()
                },
                None,
            );
            for event in events {
                match event {
                    UiEvent::SoundRequested { sound_id } => {
                        radiance::ui::UiSurface::play_sound(ui, sound_id)
                    }
                    UiEvent::Clicked { name, .. } if name == "BtnClose" => close = true,
                    UiEvent::ScrollChanged { name, value, .. } => match name.as_str() {
                        "__cat_scrollbar" => state.cat_scroll = value,
                        "__tip_scrollbar" => state.tip_scroll = value,
                        "__info_scrollbar" => state.info_scroll = value,
                        _ => {}
                    },
                    _ => {}
                }
            }
            tree.paint_frame(ui, &resolved);
        }
        if close {
            self.dismiss(&mut state);
            return;
        }
        paint_list(
            ListPainter::new(ui, [ox, oy], scale),
            &self.game,
            &self.chrome.borrow(),
            &self.unread_icon.borrow(),
            body1,
            true,
            -1,
            cat_count,
            state.cat,
            if before[0] == state.cat_scroll {
                hovered_cat
            } else {
                -1
            },
            state.cat_scroll,
        );

        paint_list(
            ListPainter::new(ui, [ox, oy], scale),
            &self.game,
            &self.chrome.borrow(),
            &self.unread_icon.borrow(),
            body2,
            false,
            cat_id,
            tip_count,
            state.tip,
            if before[1] == state.tip_scroll {
                hovered_tip
            } else {
                -1
            },
            state.tip_scroll,
        );

        if text_rect.w > 0. && text_rect.h > 0. {
            let text_ui = ui.clone();
            let scroll = state.info_scroll;
            clip(ui, text_rect, ox, oy, scale, move || {
                text_ui.text_at_native_sc(
                    HELP_FONT,
                    ox + text_rect.x * scale,
                    oy + (text_rect.y - scroll) * scale,
                    HELP_TEXT_SIZE * scale,
                    text_rect.w * scale,
                    HELP_LINE_SPACE * scale,
                    0.,
                    0.,
                    0.,
                    1.,
                    &text,
                );
            });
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
            help.paint_screen(MenuFrameContext {
                ui: &ui,
                origin: [0.; 2],
                scale: 1.,
                pointer,
                clock: 0.,
            })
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

    #[test]
    #[ignore = "requires original PAL4 UI assets; set PAL4_ASSET_ROOT"]
    fn stock_help_wheel_updates_detail_and_thumb_on_the_same_frame() {
        use radiance::ui::{ControlKind, StateVisuals, ThumbVisual};
        use radiance_scripting::services::ui_host_recording::{RecordingUiHost, UiCall};
        let (panel, _, _) = setup();
        install_stock_layout(&panel);
        panel.open(0);
        let help = panel.inner::<Pal4HelpWindow>();
        let (recording, ui) = RecordingUiHost::create();
        let edit = help.rect("EditInfo");
        let thumb_sprite = i32::MAX;
        {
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
                normal: Sprite::from_parts(thumb_sprite, [0., 0., 1., 1.]).to_ui_visual(),
                ..StateVisuals::default()
            });
        }
        let frame = |wheel| {
            recording.calls.borrow_mut().clear();
            help.paint_screen(MenuFrameContext {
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
            });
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
            assert_eq!(
                max,
                HELP_TEXT_SIZE + 60. * (HELP_TEXT_SIZE + HELP_LINE_SPACE) - page
            );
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
