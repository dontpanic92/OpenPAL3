use std::rc::Rc;

use crosscom::ComRc;
use radiance::{
    input::Key,
    ui::{
        ControlKind, UiEvent, UiInspectionCollector, UiInspectionSpace, UiInspector, UiLayerId,
        UiNode, UiPaintContext, UiPointer, UiRect, UiScreenId, UiSurface, UiTree, UiTreeFrame,
        UiTreeId,
    },
};
use radiance_scripting::{
    comdef::services::IInputService,
    services::ui_host::{ui_framebuffer_scale, with_ui_frame},
};

use super::canvas::{Canvas, Pointer, RecordedPaint, two, variant};
use super::confirmation::{ConfirmationDialog, ConfirmationInput, PreparedConfirmation, shortcut};
use super::save_font::SaveFont;
use crate::openpal3::comdef::{IPal3MenuState, IPal3SaveSlots};

const ROOT: &str = "ui/GameMainUI/System/";
const SYSTEM_EXIT: (u64, &str, bool) = (6, "System exit", false);
const SYSTEM_AUDIO: (u64, &str, bool) = (7, "System audio", false);

#[derive(Default)]
pub(super) struct BrowserLayer {
    tree: Option<Rc<UiTree>>,
    paints: Vec<(u32, RecordedPaint)>,
    selected: Option<u32>,
    hovered: Option<u32>,
    frame: Option<UiTreeFrame>,
}

impl BrowserLayer {
    pub(super) fn layout<const N: usize>(
        cache: &mut Option<Rc<UiTree>>,
        nodes: impl FnOnce() -> [(u32, &'static str, [f64; 4], bool); N],
    ) -> Self {
        cache.get_or_insert_with(|| {
            let roots = nodes()
                .into_iter()
                .map(|(id, name, bounds, button)| {
                    let [x, y, w, h] = bounds.map(|n| n as f32);
                    let kind = if button {
                        ControlKind::Button {
                            hover_sound: None,
                            click_sound: None,
                            selected: false,
                        }
                    } else {
                        ControlKind::Static
                    };
                    let mut node = UiNode::new(id, name, UiRect::new(x, y, w, h), kind);
                    node.custom_paint = true;
                    node
                })
                .collect();
            Rc::new(UiTree::from_roots(roots))
        });
        Self::reuse(cache)
    }

    pub(super) fn node_mut(&mut self, id: u32) -> &mut UiNode {
        Rc::make_mut(self.tree.as_mut().expect("browser layout"))
            .node_mut(id)
            .expect("browser node")
    }

    fn rect(&self, id: u32) -> [f64; 4] {
        let rect = self
            .tree
            .as_ref()
            .expect("browser layout")
            .node(id)
            .expect("browser node")
            .rect;
        [rect.x, rect.y, rect.width, rect.height].map(f64::from)
    }

    pub(super) fn over(&self, id: u32, pointer: Pointer) -> bool {
        let [x, y, w, h] = self.rect(id);
        pointer.over(x, y, w, h)
    }

    pub(super) fn record(
        &mut self,
        id: u32,
        canvas: &Canvas,
        paint: impl FnOnce(&Canvas, [f64; 4]),
    ) {
        debug_assert!(!self.paints.iter().any(|(node, _)| *node == id));
        let bounds = self.rect(id);
        let paint = canvas.record_component([bounds[0], bounds[1]], |canvas| paint(canvas, bounds));
        self.paints.push((id, paint));
    }

    pub(super) fn advance(
        &mut self,
        canvas: &Canvas,
        pointer: Pointer,
        enabled: bool,
    ) -> Vec<UiEvent> {
        for node in Rc::make_mut(self.tree.as_mut().expect("browser layout")).roots_mut() {
            if matches!(node.kind, ControlKind::Button { .. }) {
                node.set_enabled(enabled);
            }
        }
        self.update_pointer(canvas, pointer, enabled)
    }

    fn update_pointer(&mut self, canvas: &Canvas, pointer: Pointer, enabled: bool) -> Vec<UiEvent> {
        let tree = Rc::make_mut(self.tree.as_mut().expect("browser layout"));
        if !enabled {
            tree.reset_pointer();
        }
        let pointer = if enabled {
            UiPointer {
                x: (canvas.x + pointer.x * canvas.scale) as f32,
                y: (canvas.y + pointer.y * canvas.scale) as f32,
                clicked: pointer.press,
                released: pointer.release,
                down: pointer.down,
                ..Default::default()
            }
        } else {
            UiPointer::disabled()
        };
        let (frame, events) = tree.update_frame(
            canvas.ui,
            [canvas.x as f32, canvas.y as f32],
            [canvas.scale as f32; 2],
            pointer,
            None,
        );
        self.frame = Some(frame);
        events
    }

    pub(super) fn pressed(&self, id: u32) -> bool {
        self.frame
            .as_ref()
            .expect("browser input frame")
            .root_control_state(self.tree.as_ref().unwrap().node(id).expect("browser node"))
            .pressed
    }

    pub(super) fn select_visual(&mut self, id: Option<u32>) {
        self.frame = self
            .frame
            .take()
            .map(|frame| frame.with_visual_selection(id));
    }

    fn click(&mut self, canvas: &Canvas, pointer: Pointer, enabled: bool, id: u32) -> bool {
        self.advance(canvas, pointer, enabled)
            .iter()
            .any(|event| matches!(event, UiEvent::Clicked { id: clicked, .. } if *clicked == id))
    }

    fn reuse(tree: &mut Option<Rc<UiTree>>) -> Self {
        Self {
            tree: tree.take(),
            ..Self::default()
        }
    }

    pub(super) fn prepare(
        self,
        canvas: &Canvas,
        cache: &mut Option<Rc<UiTree>>,
    ) -> PreparedBrowserLayer {
        let tree = self.tree.expect("browser layout");
        debug_assert_eq!(tree.roots().len(), self.paints.len());
        *cache = Some(tree.clone());
        let frame = self.frame.unwrap_or_else(|| {
            tree.artwork_frame(
                [canvas.x as f32, canvas.y as f32],
                canvas.scale as f32,
                self.hovered,
                None,
            )
            .with_visual_selection(self.selected)
        });
        PreparedBrowserLayer {
            tree,
            frame,
            paints: self.paints,
        }
    }
}

pub(super) struct PreparedBrowserLayer {
    tree: Rc<UiTree>,
    frame: UiTreeFrame,
    paints: Vec<(u32, RecordedPaint)>,
}

#[derive(Default)]
struct BrowserTrees {
    standalone: bool,
    chrome: Option<Rc<UiTree>>,
    rows: Option<Rc<UiTree>>,
    footer: Option<Rc<UiTree>>,
    notice: Option<Rc<UiTree>>,
}

impl BrowserTrees {
    fn use_layout(&mut self, standalone: bool) {
        if self.standalone != standalone {
            *self = Self {
                standalone,
                ..Default::default()
            };
        }
    }

    fn reset_pointer(&mut self) {
        for tree in [&mut self.chrome, &mut self.footer, &mut self.notice]
            .into_iter()
            .flatten()
        {
            Rc::make_mut(tree).reset_pointer();
        }
    }

    fn bind_rows(
        &mut self,
        [left, top, right, bottom]: [f64; 4],
        row_height: f64,
        first: i32,
        count: i32,
        enabled: bool,
    ) -> &UiTree {
        let rows = self.rows.get_or_insert_with(|| {
            Rc::new(UiTree::from_roots(
                (0..5)
                    .map(|row| {
                        let y = top + f64::from(row) * row_height;
                        let mut node = UiNode::new(
                            row,
                            "Save slot",
                            UiRect::new(
                                left as f32,
                                y as f32,
                                (right - left) as f32,
                                (bottom - y).min(row_height) as f32,
                            ),
                            ControlKind::Button {
                                hover_sound: None,
                                click_sound: None,
                                selected: false,
                            },
                        );
                        node.custom_paint = true;
                        node
                    })
                    .collect(),
            ))
        });
        let rows = Rc::make_mut(rows);
        for (index, row) in rows.roots_mut().iter_mut().enumerate() {
            let slot = first + index as i32 + 1;
            let visible = slot <= count;
            row.set_visible(visible);
            row.set_enabled(enabled);
            row.set_binding_key(visible.then_some(slot as u64));
        }
        rows
    }
}

impl PreparedBrowserLayer {
    pub(super) fn present(
        &self,
        canvas: &Canvas,
        inspection: &mut Option<UiInspectionCollector>,
        layer: (u64, &str, bool),
    ) {
        let painter = |_: &dyn UiSurface, ctx: UiPaintContext| {
            let (_, paint) = self
                .paints
                .iter()
                .find(|(id, _)| *id == ctx.id)
                .expect("recorded browser node paint");
            paint.submit(canvas, ctx);
        };
        if let Some(inspection) = inspection {
            let index = inspection.ensure_layer(UiLayerId(layer.0), layer.1, layer.2);
            inspection.layer_mut(index).present_tree(
                UiTreeId(1),
                canvas.ui,
                &self.tree,
                &self.frame,
                Some(&painter),
            );
        } else {
            self.tree.paint_frame_with(canvas.ui, &self.frame, &painter);
        }
    }
}

struct PreparedBrowserBody {
    chrome: PreparedBrowserLayer,
    rows: PreparedBrowserLayer,
    footer: PreparedBrowserLayer,
    row_clip: [f64; 4],
}

impl PreparedBrowserBody {
    fn present(&self, canvas: &Canvas, inspection: &mut Option<UiInspectionCollector>) {
        canvas.clip([0., 0., 800., 600.], |canvas| {
            self.chrome
                .present(canvas, inspection, (1, "Save browser", false));
            canvas.clip(self.row_clip, |canvas| {
                self.rows
                    .present(canvas, inspection, (2, "Save slots", false));
            });
            self.footer
                .present(canvas, inspection, (3, "Save browser footer", false));
        });
    }
}

enum PreparedBrowserModal<'a> {
    Notice(PreparedBrowserLayer),
    Confirmation(PreparedConfirmation<'a>),
}

impl PreparedBrowserModal<'_> {
    fn present(&self, canvas: &Canvas, inspection: &mut Option<UiInspectionCollector>) {
        match self {
            Self::Notice(notice) => canvas.clip([0., 0., 800., 600.], |canvas| {
                notice.present(canvas, inspection, (4, "Save notice", true));
            }),
            Self::Confirmation(dialog) => {
                let layer = inspection.as_mut().map(|capture| {
                    let index = capture.layer(UiLayerId(5), "Save confirmation", true, |_| {});
                    capture.layer_mut(index)
                });
                dialog.present(canvas, layer);
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ModalCommand {
    DismissNotice,
    Answer { yes: bool, shortcut: bool },
}

struct PreparedSaveBrowser<'a> {
    body: PreparedBrowserBody,
    modal: Option<PreparedBrowserModal<'a>>,
    standalone: bool,
}

impl PreparedSaveBrowser<'_> {
    fn present(&self, canvas: &Canvas, inspection: &mut Option<UiInspectionCollector>) {
        self.body.present(canvas, inspection);
        if let Some(capture) = inspection
            && !self.standalone
        {
            // The System controls are outside the dialog's paint bounds but below its input barrier.
            for (id, name, modal) in [SYSTEM_EXIT, SYSTEM_AUDIO] {
                capture.ensure_layer(UiLayerId(id), name, modal);
            }
        }
        if let Some(modal) = &self.modal {
            modal.present(canvas, inspection);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SaveBrowserSound {
    Select,
    Dialog,
    Scroll,
    Relayout,
    SaveAttempt,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SlotAction {
    Save,
    Load,
    Delete,
}

impl SaveBrowserSound {
    pub const ALL: [Self; 5] = [
        Self::Select,
        Self::Dialog,
        Self::Scroll,
        Self::Relayout,
        Self::SaveAttempt,
    ];

    pub fn asset(self) -> &'static str {
        match self {
            Self::Select => "wa001",
            Self::Dialog => "wa003",
            Self::Scroll => "wa004",
            Self::Relayout => "wa016",
            Self::SaveAttempt => "wa029",
        }
    }
}

#[derive(Clone, Copy, Default)]
pub(super) struct BrowserKeys {
    pub up: bool,
    pub down: bool,
    pub left: bool,
    pub right: bool,
    pub confirm: bool,
    pub space: bool,
    pub tab: bool,
    pub page_up: bool,
    pub page_down: bool,
    pub cancel: bool,
    pub quit_shortcut: bool,
}

impl BrowserKeys {
    pub fn read(input: &ComRc<IInputService>) -> Self {
        Self {
            up: input.key_pressed(Key::Up as i32),
            down: input.key_pressed(Key::Down as i32),
            left: input.key_pressed(Key::Left as i32),
            right: input.key_pressed(Key::Right as i32),
            confirm: input.key_pressed(Key::Enter as i32),
            space: input.key_pressed(Key::Space as i32),
            tab: input.key_pressed(Key::Tab as i32),
            page_up: input.key_pressed(Key::PageUp as i32),
            page_down: input.key_pressed(Key::PageDown as i32),
            cancel: input.key_pressed(Key::Escape as i32),
            quit_shortcut: input.key_pressed(Key::Q as i32),
        }
    }
}

pub(super) struct Browser {
    pub slots: Option<ComRc<IPal3SaveSlots>>,
    pub saving: bool,
    pub confirmation: i32,
    pub feedback: String,
    first: i32,
    selected: i32,
    pal3: bool,
    click_cycle: i32,
    released_at: Option<i32>,
    notice: bool,
    pub keys: BrowserKeys,
    scroll_value: f32,
    scroll_previous: i32,
    scroll_step: i32,
    scroll_grab: f64,
    pub confirmation_action: SlotAction,
    pub delete_requested: i32,
    pub font: Option<Rc<SaveFont>>,
    confirmation_dialog: ConfirmationDialog,
    sounds: Vec<SaveBrowserSound>,
    inspector: Option<UiInspector>,
    inspection_frame: u64,
    inspector_press: bool,
    trees: BrowserTrees,
}

impl Default for Browser {
    fn default() -> Self {
        Self::new(true)
    }
}

impl Browser {
    pub fn new(pal3: bool) -> Self {
        Self {
            slots: None,
            saving: false,
            confirmation: 0,
            feedback: String::new(),
            first: 0,
            selected: 1,
            pal3,
            click_cycle: 0,
            released_at: None,
            notice: false,
            keys: BrowserKeys::default(),
            scroll_value: 0.,
            scroll_previous: 0,
            scroll_step: 0,
            scroll_grab: 0.,
            confirmation_action: SlotAction::Load,
            delete_requested: 0,
            font: None,
            confirmation_dialog: ConfirmationDialog::default(),
            sounds: Vec::new(),
            inspector: std::env::var_os("YAOBOW_UI_INSPECTOR")
                .is_some_and(|value| value == "1")
                .then(UiInspector::default),
            inspection_frame: 0,
            inspector_press: false,
            trees: BrowserTrees::default(),
        }
    }

    pub fn begin(&mut self, slots: ComRc<IPal3SaveSlots>, saving: bool) {
        self.confirmation_dialog.reset();
        self.trees.reset_pointer();
        if let Some(inspector) = &mut self.inspector {
            *inspector = UiInspector::default();
        }
        self.inspector_press = false;
        let selected = slots.selected_slot().clamp(1, slots.slot_count().max(1));
        self.slots = Some(slots);
        self.saving = saving;
        self.first = 0;
        self.confirmation = 0;
        self.notice = false;
        self.confirmation_action = SlotAction::Load;
        self.delete_requested = 0;
        self.sounds.clear();
        self.keys = BrowserKeys::default();
        self.feedback.clear();
        self.selected = selected;
        self.reset_clicks();
        self.first = (selected - 5).max(0);
        self.scroll_step = self.first;
        self.scroll_previous =
            if self.first >= self.slots.as_ref().map_or(0, |s| s.slot_count() - 5) {
                self.scroll_range()
            } else {
                self.first * 92
            };
        self.scroll_value = self.scroll_previous as f32;
        if !self.pal3 {
            self.scroll_value = self.first as f32;
        }
    }

    pub fn is_modal(&self) -> bool {
        self.confirmation > 0 || self.notice
    }

    pub fn begin_adventure(&mut self, slots: ComRc<IPal3SaveSlots>, pal3a: bool, saving: bool) {
        if self.pal3 == pal3a {
            self.trees = BrowserTrees::default();
        }
        self.pal3 = !pal3a;
        self.begin(slots, saving);
    }

    pub fn take_sounds(&mut self) -> Vec<SaveBrowserSound> {
        std::mem::take(&mut self.sounds)
    }

    fn row_text(&self, c: &Canvas, x: f64, y: f64, text: &str) {
        let color = if self.pal3 {
            [1., 251. / 255., 31. / 255., 1.]
        } else {
            [79. / 255., 0., 13. / 255., 1.]
        };
        if let Some(font) = &self.font {
            font.paint(c, x, y, color, text);
        } else {
            c.text(x, y, 16., color, text);
        }
    }

    fn row_details(&self, c: &Canvas, slots: &ComRc<IPal3SaveSlots>, slot: i32, x: f64, y: f64) {
        let seconds = slots.play_seconds(slot);
        self.row_text(
            c,
            x,
            y + 6.,
            &format!(
                "时间： {}:{}:{}",
                two(seconds / 3600),
                two(seconds / 60 % 60),
                two(seconds % 60)
            ),
        );
        self.row_text(c, x, y + 29., &format!("地点： {}", slots.scene(slot)));
        self.row_text(c, x, y + 52., &format!("金钱： {}", slots.money(slot)));
    }

    fn activate(&mut self, slot: i32) -> Option<SaveBrowserSound> {
        self.activate_as(
            slot,
            if self.saving {
                SlotAction::Save
            } else {
                SlotAction::Load
            },
        )
    }

    fn activate_as(&mut self, slot: i32, action: SlotAction) -> Option<SaveBrowserSound> {
        let slots = self.slots.as_ref()?;
        if !(1..=slots.slot_count()).contains(&slot) {
            return None;
        }
        self.feedback.clear();
        self.confirmation_action = action;
        self.confirmation_dialog.reset();
        if let Some(tree) = &mut self.trees.notice {
            Rc::make_mut(tree).reset_pointer();
        }
        if action == SlotAction::Load && slots.status(slot) != 1 {
            self.notice = true;
            self.feedback = if slots.status(slot) == 0 {
                "空存档"
            } else {
                "存档损坏或不完整"
            }
            .into();
        } else {
            self.confirmation = slot;
        }
        self.reset_clicks();
        Some(SaveBrowserSound::Dialog)
    }

    fn scroll_range(&self) -> i32 {
        let count = self.slots.as_ref().map_or(0, |slots| slots.slot_count());
        ((count - 4) * 92 - 28).max(0)
    }

    fn scroll_rows(&mut self, delta: i32) {
        let maximum = self
            .slots
            .as_ref()
            .map_or(0, |s| (s.slot_count() - 5).max(0));
        self.first = (self.first + delta).clamp(0, maximum);
        self.scroll_step = (self.scroll_step + delta).clamp(0, maximum + 1);
        self.scroll_previous = (self.scroll_step * 92 - 28).clamp(0, self.scroll_range());
        self.scroll_value = self.scroll_previous as f32;
    }

    fn drag_scroll(&mut self, value: f32) {
        self.scroll_value = value.clamp(0., self.scroll_range() as f32);
        let value = self.scroll_value as i32;
        let maximum = self
            .slots
            .as_ref()
            .map_or(0, |s| (s.slot_count() - 5).max(0));
        // PAL3 0x4568f6: one row per callback, with direction-dependent
        // thresholds. A large pointer jump is not an absolute row seek.
        if value > self.scroll_previous && value >= self.scroll_step * 92 {
            self.first = (self.first + 1).min(maximum);
            self.scroll_previous = value;
            self.scroll_step = (self.scroll_step + 1).min(maximum + 5);
        } else if value < self.scroll_previous && value <= (self.scroll_step - 1) * 92 {
            self.first = (self.first - 1).max(0);
            self.scroll_previous = value;
            self.scroll_step = (self.scroll_step - 1).max(1);
        }
    }

    fn select_group(&mut self, group: i32) {
        let count = self.slots.as_ref().map_or(1, |s| s.slot_count().max(1));
        self.selected = (group.clamp(0, 9) * 10 + 1).min(count);
        self.first = (self.selected - 1).min((count - 5).max(0));
        self.scroll_value = self.first as f32;
    }

    fn prepare_pal3a_body(
        &mut self,
        c: &Canvas,
        slots: &ComRc<IPal3SaveSlots>,
        p: Pointer,
        interactive: bool,
        standalone: bool,
        cues: &mut Vec<SaveBrowserSound>,
    ) -> (PreparedBrowserBody, i32) {
        self.trees.use_layout(standalone);
        const BACKGROUND: u32 = 0;
        const TITLE: u32 = 1;
        const TOP_BAR: u32 = 2;
        const BOTTOM_BAR: u32 = 3;
        const GROUP: u32 = 4;
        const THUMB: u32 = 14;
        let count = slots.slot_count();
        let maximum = (count - 5).max(0);
        let group = (self.selected - 1) / 10;
        let dx = if standalone { 0. } else { -80. };
        let dy = if standalone { 0. } else { -18. };
        let track_top = 96. + dy;
        let thumb_top = |value| track_top + 385. * f64::from(value) / f64::from(maximum.max(1));
        let row_clip = [83. + dx, 79. + dy, 681. + dx, 520. + dy];
        let title = "ui/Menu/JDHY/wz_jdhy.tga";
        let (title_x, title_y) = c.pos(title, (522., 7.));
        let mut chrome = BrowserLayer::layout(&mut self.trees.chrome, || {
            std::array::from_fn::<_, 15, _>(|id| {
                let (name, bounds, button) = match id as u32 {
                    BACKGROUND => ("Save browser backdrop", [0., 0., 800., 600.], false),
                    TITLE => ("Save browser title", [title_x, title_y, 188., 47.], false),
                    TOP_BAR => ("Top bar", [92. + dx, 47. + dy, 619., 32.], false),
                    BOTTOM_BAR => ("Bottom bar", [83. + dx, 520. + dy, 632., 28.], false),
                    THUMB => ("Scroll thumb", [686. + dx, track_top, 22., 26.], true),
                    id => (
                        "Slot group",
                        [92. + dx + f64::from(id - GROUP) * 59., 42. + dy, 60., 42.],
                        true,
                    ),
                };
                (id as u32, name, bounds, button)
            })
        });
        chrome.node_mut(BACKGROUND).set_visible(standalone);
        chrome.node_mut(TITLE).set_visible(standalone);
        chrome.record(BACKGROUND, c, |c, [x, y, w, h]| {
            if standalone {
                c.blit("ui/Menu/background.tga", x, y, w, h);
            }
        });
        chrome.record(TITLE, c, |c, bounds| {
            if standalone {
                c.blit_pos(title, bounds);
            }
        });
        chrome.record(TOP_BAR, c, |c, [x, y, w, h]| {
            c.blit(&format!("{ROOT}TopBar.tga"), x, y, w, h);
        });
        chrome.record(BOTTOM_BAR, c, |c, [x, y, w, h]| {
            c.blit(&format!("{ROOT}BottomBar.tga"), x, y, w, h);
        });
        for i in 0..10 {
            let id = GROUP + i as u32;
            let selected = group == i;
            let node = chrome.node_mut(id);
            node.set_selected(selected);
            node.set_binding_key(Some(i as u64));
            let over = interactive && chrome.over(id, p);
            chrome.record(id, c, |c, [x, y, w, h]| {
                let suffix = if selected {
                    "dx"
                } else if over {
                    "zc"
                } else {
                    "ys"
                };
                c.blit(&format!("{ROOT}sz{i}{suffix}.tga"), x, y, w, h);
            });
        }
        let mut wheel_step = 0;
        if interactive && p.over(row_clip[0], row_clip[1], 632., 441.) {
            let wheel = c.ui.mouse_wheel();
            let step = i32::from(wheel < 0.) - i32::from(wheel > 0.);
            if step != 0 {
                // The wheel moves the thumb before hit testing, unless it was already captured.
                let tree = Rc::make_mut(chrome.tree.as_mut().unwrap());
                let origin = [c.x as f32, c.y as f32];
                let position = [(c.x + p.x * c.scale) as f32, (c.y + p.y * c.scale) as f32];
                let previous = tree.artwork_frame(origin, c.scale as f32, None, None);
                let frame = tree.refresh_frame(c.ui, &previous, position);
                if !frame.root_control_state(tree.node(THUMB).unwrap()).pressed {
                    wheel_step = step;
                    self.first = (self.first + wheel_step).clamp(0, maximum);
                    self.scroll_value = self.first as f32;
                }
            }
        }
        let thumb_y = thumb_top(self.scroll_value);
        chrome.node_mut(THUMB).rect.y = thumb_y as f32;
        let over_thumb = interactive && chrome.over(THUMB, p);
        let routed = Pointer {
            press: p.press && (!over_thumb || self.click_cycle == 1),
            ..p
        };
        for event in chrome.advance(c, routed, interactive) {
            if p.release
                && let UiEvent::Clicked { id, .. } = event
                && (GROUP..THUMB).contains(&id)
            {
                self.select_group((id - GROUP) as i32);
                // A group jump on the same frame precedes the native wheel step.
                self.first = (self.first + wheel_step).clamp(0, maximum);
                self.scroll_value = self.first as f32;
            }
        }
        let dragging = chrome.pressed(THUMB);
        if dragging && p.down {
            if p.press {
                self.scroll_grab = p.y - thumb_y;
            }
            self.first = (((p.y - self.scroll_grab - track_top) / 385.).clamp(0., 1.)
                * f64::from(maximum))
            .round() as i32;
            self.scroll_value = self.first as f32;
        }
        chrome.node_mut(THUMB).rect.y = thumb_top(self.scroll_value) as f32;
        chrome.record(THUMB, c, |c, [x, y, w, h]| {
            c.blit(
                &format!(
                    "ui/GameMainUI/Communal/Scroll/scrollbar{}.tga",
                    variant(over_thumb, dragging && p.down)
                ),
                x,
                y,
                w,
                h,
            );
        });
        let group_pressed = (GROUP..THUMB).any(|id| chrome.pressed(id));
        let tree = self.trees.bind_rows(
            row_clip,
            88.,
            self.first,
            count,
            interactive && !dragging && !group_pressed,
        );
        let hovered = tree.pointer_target([0.; 2], 1., p.x as f32, p.y as f32);
        if p.press
            && self.click_cycle == 1
            && let Some(slot) = hovered.and_then(|id| tree.node(id)?.binding_key())
        {
            self.selected = slot as i32;
            cues.push(SaveBrowserSound::Select);
        }
        let mut rows = BrowserLayer::reuse(&mut self.trees.rows);
        rows.hovered = hovered;
        for row in 0..5 {
            let slot = self.first + row + 1;
            let selected = slot == self.selected;
            if selected {
                rows.selected = Some(row as u32);
            }
            rows.record(row as u32, c, |c, [x, y, ..]| {
                if slot > count {
                    return;
                }
                c.blit(
                    &format!(
                        "ui/GameMainUI/Communal/Note{}.tga",
                        if selected { 2 } else { 0 }
                    ),
                    x,
                    y,
                    598.,
                    89.,
                );
                self.row_text(c, x + 3., y + 27., &slot.to_string());
                if slots.status(slot) == 1 {
                    let mut member = 0;
                    for i in 0..5 {
                        let role = slots.member_role(slot, i);
                        if !(0..5).contains(&role) {
                            continue;
                        }
                        let x = x + 23. + f64::from(member) * 64.;
                        let portrait = if slot == 99 {
                            format!(
                                "{ROOT}{}{}.tga",
                                ["jt", "xj", "lk", "zx", "cq"][role as usize],
                                if selected { "dk" } else { "" }
                            )
                        } else {
                            format!(
                                "{ROOT}{}{}.tga",
                                role + 1,
                                if selected { "dk" } else { "zc" }
                            )
                        };
                        c.blit(&portrait, x, y + 14., 64., 64.);
                        self.row_text(c, x, y + 64., &slots.role_level(slot, role).to_string());
                        member += 1;
                    }
                    self.row_details(c, slots, slot, x + 297., y);
                    if selected {
                        let thumbnail = [x + 486., y + 5., x + 591., y + 84.];
                        let special = "ui/GameMainUI/System/PAL3_0098.tga";
                        if slot == 99 && c.atlas.is_some_and(|atlas| atlas.has_sprite(special)) {
                            c.blit(special, thumbnail[0], thumbnail[1], 105., 79.);
                        } else {
                            c.sprite(slots.thumbnail(slot).as_ref(), thumbnail);
                        }
                    }
                } else if slots.status(slot) != 0 {
                    self.row_text(c, x + 297., y + 29., "存档损坏或不完整");
                }
            });
        }
        const LOAD: u32 = 0;
        const SAVE: u32 = 1;
        const DELETE: u32 = 2;
        const RETURN: u32 = 3;
        const FEEDBACK: u32 = 4;
        let button_y = if standalone { 523. } else { 504. };
        let (exit_x, exit_y) = c.pos("ui/Menu/Sub_Exit0.tga", (745., 539.));
        let mut footer = BrowserLayer::layout(&mut self.trees.footer, || {
            [
                (
                    LOAD,
                    "Load",
                    [if standalone { 98. } else { 18. }, button_y, 118., 33.],
                    true,
                ),
                (SAVE, "Save", [242., button_y, 118., 33.], true),
                (
                    DELETE,
                    "Delete",
                    [if standalone { 548. } else { 466. }, button_y, 118., 33.],
                    true,
                ),
                (RETURN, "Return", [exit_x, exit_y, 56., 62.], true),
                (
                    FEEDBACK,
                    "Save feedback",
                    if standalone {
                        [240., 555., 390., 18.]
                    } else {
                        [395., 4., 390., 18.]
                    },
                    false,
                ),
            ]
        });
        footer.node_mut(SAVE).set_visible(!standalone);
        footer.node_mut(RETURN).set_visible(standalone);
        let buttons = [
            (LOAD, "load", SlotAction::Load),
            (SAVE, "save", SlotAction::Save),
            (DELETE, "scjd", SlotAction::Delete),
        ];
        for (id, name, kind) in buttons {
            // PAL3A System handlers reserve retail record index 98 (shown as slot 99).
            let enabled = (1..=count.min(98)).contains(&self.selected)
                && (kind == SlotAction::Save || slots.status(self.selected) == 1);
            footer.node_mut(id).set_enabled(interactive && enabled);
            let over = interactive && enabled && footer.over(id, p);
            footer.record(id, c, |c, [x, y, w, h]| {
                if id != SAVE || !standalone {
                    let suffix = if enabled { variant(over, p.down) } else { "3" };
                    c.blit(&format!("{ROOT}{name}{suffix}.tga"), x, y, w, h);
                }
            });
        }
        let back = standalone && interactive && footer.over(RETURN, p);
        footer.node_mut(RETURN).set_enabled(interactive);
        footer.record(RETURN, c, |c, bounds| {
            if standalone {
                c.blit_pos(
                    &format!("ui/Menu/Sub_Exit{}.tga", variant(back, p.down)),
                    bounds,
                );
            }
        });
        let mut action = 0;
        for event in footer.update_pointer(c, p, interactive) {
            if p.release
                && let UiEvent::Clicked { id, .. } = event
            {
                if id == RETURN {
                    cues.push(SaveBrowserSound::Select);
                    action = -1;
                } else if let Some((_, _, kind)) = buttons.iter().find(|button| button.0 == id) {
                    cues.extend(self.activate_as(self.selected, *kind));
                }
            }
        }
        let show_feedback = !self.feedback.is_empty() && !self.is_modal();
        footer.node_mut(FEEDBACK).set_visible(show_feedback);
        footer.record(FEEDBACK, c, |c, [x, y, ..]| {
            if show_feedback {
                c.system_text(x, y, &self.feedback, false);
            }
        });
        (
            PreparedBrowserBody {
                chrome: chrome.prepare(c, &mut self.trees.chrome),
                rows: rows.prepare(c, &mut self.trees.rows),
                footer: footer.prepare(c, &mut self.trees.footer),
                row_clip,
            },
            action,
        )
    }

    fn reset_clicks(&mut self) {
        self.click_cycle = 0;
        self.released_at = None;
    }

    fn tick_clicks(&mut self, now: i32, p: Pointer) {
        // PAL3 0x402a90: the cycle expires after >100ms of released input,
        // not 100ms between presses; holding the first press does not expire it.
        if !p.down {
            if p.release {
                self.released_at = Some(now);
            } else if self
                .released_at
                .is_some_and(|t| (now.wrapping_sub(t) & i32::MAX) > 100)
            {
                self.click_cycle = 0;
            }
        } else if p.press {
            self.click_cycle = if self.click_cycle == 0 { 1 } else { 2 };
        }
    }

    fn route_pointer(&mut self, p: Pointer, captured: bool) -> Pointer {
        let suppress = self.inspector_press || captured;
        self.inspector_press = suppress && p.down;
        if suppress {
            self.trees.reset_pointer();
            self.reset_clicks();
            Pointer {
                x: -1.,
                y: -1.,
                press: false,
                release: false,
                down: false,
            }
        } else {
            p
        }
    }

    pub(super) fn inspector_pointer(&mut self, p: Pointer) -> (Pointer, bool) {
        if let Some(inspector) = &self.inspector {
            let captured = inspector.blocks_pointer()
                || with_ui_frame(|ui, _| ui.io().want_capture_mouse) == Some(true);
            let blocked = self.inspector_press || captured;
            (self.route_pointer(p, captured), blocked)
        } else {
            (p, false)
        }
    }

    pub fn paint(&mut self, c: &Canvas, standalone: bool, p: Pointer, blocked: bool) -> i32 {
        let mut inspection = self.begin_inspection(c, UiScreenId(if standalone { 1 } else { 2 }));
        let action = self.paint_frame(c, standalone, p, blocked, &mut inspection);
        self.present_inspector(c, inspection);
        action
    }

    pub(super) fn begin_inspection(
        &mut self,
        c: &Canvas,
        screen: UiScreenId,
    ) -> Option<UiInspectionCollector> {
        if self.inspector.is_some() {
            self.inspection_frame += 1;
            Some(UiInspectionCollector::new(
                screen,
                self.inspection_frame,
                UiRect::new(
                    0.,
                    0.,
                    c.ui.display_size_x() as f32,
                    c.ui.display_size_y() as f32,
                ),
                ui_framebuffer_scale().unwrap_or([1.; 2]),
            ))
        } else {
            None
        }
    }

    pub(super) fn present_inspector(
        &mut self,
        c: &Canvas,
        inspection: Option<UiInspectionCollector>,
    ) {
        if let Some(snapshot) = inspection.map(UiInspectionCollector::finish) {
            with_ui_frame(|ui, _| {
                if let Some(inspector) = &mut self.inspector {
                    inspector.draw_in_space(
                        ui,
                        Some(&snapshot),
                        UiInspectionSpace::Local {
                            origin: [0.; 2],
                            scale: [c.ui.dpi_scale(); 2],
                        },
                    );
                }
            });
        }
    }

    pub(super) fn paint_frame(
        &mut self,
        c: &Canvas,
        standalone: bool,
        p: Pointer,
        blocked: bool,
        inspection: &mut Option<UiInspectionCollector>,
    ) -> i32 {
        let Some(slots) = self.slots.clone() else {
            return 0;
        };
        let previous_first = self.first;
        let keys = std::mem::take(&mut self.keys);
        let confirm_modal = keys.confirm || (!self.pal3 && keys.space);
        let was_modal = self.is_modal();
        let mut action = 0;
        let mut consumed = false;
        let mut cues = Vec::new();
        if !blocked && !was_modal {
            if keys.cancel {
                action = -1;
                consumed = true;
            } else {
                if keys.down || keys.up {
                    self.selected = (self.selected + if keys.down { 1 } else { -1 })
                        .clamp(1, slots.slot_count().max(1));
                    if self.selected > self.first + 5 {
                        if self.pal3 {
                            self.scroll_rows(1);
                        } else {
                            self.first = (self.first + 1).min((slots.slot_count() - 5).max(0));
                        }
                    } else if self.selected <= self.first {
                        if self.pal3 {
                            self.scroll_rows(-1);
                        } else {
                            self.first = (self.first - 1).max(0);
                        }
                    }
                    if !self.pal3 {
                        self.scroll_value = self.first as f32;
                    }
                } else if !self.pal3 && (keys.left || keys.right) {
                    self.trees.reset_pointer();
                    self.select_group((self.selected - 1) / 10 + if keys.left { -1 } else { 1 });
                } else if self.pal3 && keys.confirm {
                    cues.extend(self.activate(self.selected));
                    consumed = true;
                }
            }
        }
        let modal = self.is_modal();
        let interactive = !modal && !was_modal && !blocked && !consumed;
        if interactive {
            self.tick_clicks(c.ui.time_milliseconds(), p);
        } else {
            self.reset_clicks();
        }
        let (body, pointer_action) = if self.pal3 {
            self.prepare_pal3_body(c, &slots, p, interactive, standalone, &mut cues)
        } else {
            self.prepare_pal3a_body(c, &slots, p, interactive, standalone, &mut cues)
        };
        if pointer_action != 0 {
            action = pointer_action;
        }
        let (modal, command) = self.prepare_modal(
            c,
            &slots,
            p,
            was_modal && !blocked,
            shortcut(confirm_modal, keys.cancel),
        );
        PreparedSaveBrowser {
            body,
            modal,
            standalone,
        }
        .present(c, inspection);
        if let Some(modal_action) = command.and_then(|command| self.commit_modal(command)) {
            action = modal_action;
        }
        self.sounds.extend(cues);
        if self.first != previous_first {
            self.sounds
                .extend([SaveBrowserSound::Scroll, SaveBrowserSound::Relayout]);
        }
        action
    }

    fn prepare_pal3_body(
        &mut self,
        c: &Canvas,
        slots: &ComRc<IPal3SaveSlots>,
        p: Pointer,
        interactive: bool,
        standalone: bool,
        cues: &mut Vec<SaveBrowserSound>,
    ) -> (PreparedBrowserBody, i32) {
        self.trees.use_layout(standalone);
        let dx = if standalone { 68. } else { 0. };
        let top = if standalone { 62. } else { 40. };
        let bottom = if standalone { 526. } else { 500. };
        let mut action = 0;
        let backdrop = if standalone {
            [0., 0., 800., 600.]
        } else {
            [670., 38., 114., 504.]
        };
        const BACKDROP: u32 = 0;
        const TOP_BAR: u32 = 1;
        const BOTTOM_BAR: u32 = 2;
        const SAVE: u32 = 3;
        const LOAD: u32 = 4;
        const THUMB: u32 = 5;
        const UP: u32 = 6;
        const DOWN: u32 = 7;
        let uy = if standalone { 62. } else { 38. };
        let dy = if standalone { 527. } else { 503. };
        let bar_y = if standalone { 46. } else { 23. };
        let mut chrome = BrowserLayer::layout(&mut self.trees.chrome, || {
            [
                (BACKDROP, "Save browser backdrop", backdrop, false),
                (TOP_BAR, "Top bar", [40. + dx, bar_y, 584., 18.], false),
                (
                    BOTTOM_BAR,
                    "Bottom bar",
                    [41. + dx, bottom, 583., 35.],
                    false,
                ),
                (SAVE, "Save tab", [146., 5., 119., 32.], true),
                (LOAD, "Load tab", [398., 5., 119., 32.], true),
                (THUMB, "Scroll thumb", [634. + dx, uy + 28., 26., 28.], true),
                (UP, "Scroll up", [634. + dx, uy, 25., 28.], true),
                (DOWN, "Scroll down", [634. + dx, dy, 25., 28.], true),
            ]
        });
        chrome.record(BACKDROP, c, |c, [x, y, w, h]| {
            c.blit(
                if standalone {
                    "ui/Menu/JDHY/background.tga"
                } else {
                    "ui/GameMainUI/System/Frame.tga"
                },
                x,
                y,
                w,
                h,
            );
        });
        chrome.record(TOP_BAR, c, |c, [x, y, w, h]| {
            c.blit(&format!("{ROOT}TopBar.tga"), x, y, w, h);
        });
        chrome.record(BOTTOM_BAR, c, |c, [x, y, w, h]| {
            c.blit(&format!("{ROOT}BottomBar.tga"), x, y, w, h);
        });
        for (id, asset, selected) in [(SAVE, "Save", self.saving), (LOAD, "Load", !self.saving)] {
            let node = chrome.node_mut(id);
            node.set_visible(!standalone);
            node.set_selected(!standalone && selected);
            let over = interactive && chrome.over(id, p);
            chrome.record(id, c, |c, [x, y, w, h]| {
                if !standalone {
                    let suffix = if selected {
                        "on"
                    } else if over {
                        "1"
                    } else {
                        "0"
                    };
                    c.blit(&format!("{ROOT}{asset}{suffix}.tga"), x, y, w, h);
                }
            });
        }
        let maximum = (slots.slot_count() - 5).max(0);
        let row_clip = [12. + dx, top, 621. + dx, bottom];
        let [thumb_x, _, thumb_width, _] = chrome.rect(THUMB);
        // The native wheel region includes the scrollbar and its two-pixel right margin.
        let wheel_right = thumb_x + thumb_width + 2.;
        let left = row_clip[0];
        if interactive && p.over(left, top, wheel_right - left, bottom - top) {
            let wheel = c.ui.mouse_wheel();
            if wheel > 0. {
                self.scroll_rows(-1);
            }
            if wheel < 0. {
                self.scroll_rows(1);
            }
        }
        let [_, up_y, _, up_h] = chrome.rect(UP);
        let track_top = up_y + up_h;
        let travel = chrome.rect(DOWN)[1] - track_top - chrome.rect(THUMB)[3];
        let ratio = self.scroll_range() as f32 / travel as f32;
        let thumb_top =
            |value| (track_top + f64::from(if ratio > 0. { value / ratio } else { 0. })).trunc();
        let initial_thumb_top = thumb_top(self.scroll_value);
        chrome.node_mut(THUMB).rect.y = initial_thumb_top as f32;
        let thumb_press = p.press && chrome.over(THUMB, p);
        let routed = Pointer {
            press: p.press && (!thumb_press || self.click_cycle == 1),
            ..p
        };
        for event in chrome.advance(c, routed, interactive) {
            if let UiEvent::Clicked { id, .. } = event {
                match id {
                    SAVE | LOAD => {
                        self.saving = id == SAVE;
                        self.feedback.clear();
                    }
                    UP => self.scroll_rows(-1),
                    DOWN => self.scroll_rows(1),
                    _ => {}
                }
            }
        }
        self.first = self.first.clamp(0, maximum);
        let dragging = chrome.pressed(THUMB);
        if dragging && p.down {
            if thumb_press {
                self.scroll_grab = p.y - initial_thumb_top;
            }
            self.drag_scroll(((p.y - track_top - self.scroll_grab) as f32) * ratio);
        }
        chrome.node_mut(THUMB).rect.y = thumb_top(self.scroll_value) as f32;
        chrome.record(THUMB, c, |c, [x, y, w, h]| {
            c.blit(&format!("{ROOT}hdt.tga"), x, y, w, h)
        });
        let tree = self.trees.bind_rows(
            row_clip,
            92.,
            self.first,
            slots.slot_count(),
            interactive && !dragging,
        );
        let hovered = tree.pointer_target([0.; 2], 1., p.x as f32, p.y as f32);
        let pressed_slot = hovered
            .and_then(|id| tree.node(id)?.binding_key())
            .map(|key| key as i32);
        if p.press
            && self.click_cycle == 1
            && let Some(slot) = pressed_slot
        {
            self.selected = slot;
            cues.push(SaveBrowserSound::Select);
        }
        for (id, asset) in [(UP, "pgup"), (DOWN, "pgdw")] {
            let over = interactive && chrome.over(id, p);
            chrome.record(id, c, |c, [x, y, w, h]| {
                c.blit(
                    &format!("{ROOT}{asset}{}.tga", variant(over, p.down)),
                    x,
                    y,
                    w,
                    h,
                )
            });
        }
        let mut rows = BrowserLayer::reuse(&mut self.trees.rows);
        rows.hovered = hovered;
        for row in 0..5 {
            let slot = self.first + row + 1;
            let visible = slot <= slots.slot_count();
            if slot == self.selected {
                rows.selected = Some(row as u32);
            }
            rows.record(row as u32, c, |c, [x, y, ..]| {
                if !visible {
                    return;
                }
                let status = slots.status(slot);
                c.blit(
                    &format!(
                        "{ROOT}Note{}.tga",
                        if self.selected == slot { "2" } else { "0" }
                    ),
                    x,
                    y,
                    609.,
                    92.,
                );
                self.row_text(c, x + 29., y + 30., &slot.to_string());
                c.blit(
                    &format!("{ROOT}{}.tga", if self.saving { "cc" } else { "dq" }),
                    x + 62.,
                    y + 12.,
                    29.,
                    64.,
                );
                if status == 1 {
                    for i in 0..5 {
                        let role = slots.member_role(slot, i);
                        if (0..5).contains(&role) {
                            let px = x + 96. + f64::from(i) * 58.;
                            c.blit(
                                &format!(
                                    "{ROOT}{}.tga",
                                    ["jt", "xj", "lk", "zx", "cq"][role as usize]
                                ),
                                px,
                                y + 12.,
                                58.,
                                64.,
                            );
                            self.row_text(
                                c,
                                px + 10.,
                                y + 63.,
                                &slots.role_level(slot, role).to_string(),
                            );
                        }
                    }
                    self.row_details(c, slots, slot, x + 312., y);
                    if self.selected == slot {
                        c.sprite(
                            slots.thumbnail(slot).as_ref(),
                            [x + 490., y + 12., x + 583., y + 81.],
                        );
                    }
                } else if status != 0 {
                    self.row_text(c, x + 312., y + 29., "存档损坏或不完整");
                }
            });
            if pressed_slot == Some(slot) && p.press && self.click_cycle == 2 {
                cues.extend(self.activate(slot));
            }
        }
        let feedback = if self.feedback.is_empty() {
            format!(
                "{} - {} / {}",
                self.first + 1,
                self.first + 5,
                slots.slot_count()
            )
        } else {
            self.feedback.clone()
        };
        const FEEDBACK: u32 = 0;
        const RETURN: u32 = 1;
        let mut footer = BrowserLayer::layout(&mut self.trees.footer, || {
            [
                (
                    FEEDBACK,
                    "Slot range or feedback",
                    [140. + dx, bottom + 7., 484., 18.],
                    false,
                ),
                (RETURN, "Return", [745., 537., 56., 63.], true),
            ]
        });
        footer.node_mut(RETURN).set_visible(standalone);
        footer.record(FEEDBACK, c, |c, [x, y, ..]| {
            c.system_text(x, y, &feedback, false)
        });
        let back = standalone && interactive && footer.over(RETURN, p);
        footer.record(RETURN, c, |c, [x, y, w, h]| {
            if standalone {
                c.blit(
                    &format!("ui/Menu/Sub_Exit{}.tga", variant(back, p.down)),
                    x,
                    y,
                    w,
                    h + 1.,
                );
            }
        });
        if standalone {
            if footer.click(c, p, interactive, RETURN) {
                cues.push(SaveBrowserSound::Select);
                action = -1;
            }
        }
        (
            PreparedBrowserBody {
                chrome: chrome.prepare(c, &mut self.trees.chrome),
                rows: rows.prepare(c, &mut self.trees.rows),
                footer: footer.prepare(c, &mut self.trees.footer),
                row_clip,
            },
            action,
        )
    }

    fn prepare_modal(
        &mut self,
        c: &Canvas,
        slots: &ComRc<IPal3SaveSlots>,
        p: Pointer,
        ready: bool,
        key: Option<bool>,
    ) -> (Option<PreparedBrowserModal<'_>>, Option<ModalCommand>) {
        if self.notice {
            const BACKGROUND: u32 = 0;
            const ACKNOWLEDGE: u32 = 1;
            const MESSAGE: u32 = 2;
            let mut notice = BrowserLayer::layout(&mut self.trees.notice, || {
                [
                    (
                        BACKGROUND,
                        "Notice background",
                        [250., 200., 308., 109.],
                        false,
                    ),
                    (ACKNOWLEDGE, "Acknowledge", [359., 277., 90., 26.], true),
                    (MESSAGE, "Notice message", [256., 206., 296., 65.], false),
                ]
            });
            let over = notice.over(ACKNOWLEDGE, p);
            notice.record(BACKGROUND, c, |c, [x, y, w, h]| {
                c.blit(
                    "ui/GameMainUI/MUIDialog/Normal/DlgBackground.tga",
                    x,
                    y,
                    w,
                    h,
                )
            });
            notice.record(ACKNOWLEDGE, c, |c, [x, y, w, h]| {
                c.blit(
                    &format!(
                        "ui/GameMainUI/MUIDialog/Normal/Yes{}.tga",
                        variant(over, p.down)
                    ),
                    x,
                    y,
                    w,
                    h,
                )
            });
            notice.record(MESSAGE, c, |c, [x, y, ..]| {
                c.text(
                    x,
                    y,
                    18.,
                    [219. / 255., 219. / 255., 0., 1.],
                    &format!("\n        {}", self.feedback),
                )
            });
            let pointer_ready = ready && key.is_none();
            let clicked =
                notice.click(c, p, pointer_ready, ACKNOWLEDGE) && (self.pal3 || p.release);
            let command =
                (clicked || (ready && key == Some(true))).then_some(ModalCommand::DismissNotice);
            (
                Some(PreparedBrowserModal::Notice(
                    notice.prepare(c, &mut self.trees.notice),
                )),
                command,
            )
        } else if self.confirmation > 0 {
            let prompt = if self.confirmation_action == SlotAction::Delete {
                "删除存档"
            } else if self.confirmation_action == SlotAction::Load {
                "读取存档"
            } else if slots.status(self.confirmation) == 0 {
                "保存到存档"
            } else {
                "覆盖存档"
            };
            let (dialog, answer) = self.confirmation_dialog.prepare_standard(
                c,
                self.font.as_deref(),
                &format!("\n        {prompt} {}？", self.confirmation),
                p,
                ConfirmationInput::gated(ready, key),
            );
            (
                Some(PreparedBrowserModal::Confirmation(dialog)),
                answer.map(|yes| ModalCommand::Answer {
                    yes,
                    shortcut: key.is_some(),
                }),
            )
        } else {
            (None, None)
        }
    }

    fn commit_modal(&mut self, command: ModalCommand) -> Option<i32> {
        let mut action = None;
        match command {
            ModalCommand::DismissNotice => {
                self.notice = false;
                self.feedback.clear();
                if let Some(tree) = &mut self.trees.notice {
                    Rc::make_mut(tree).reset_pointer();
                }
            }
            ModalCommand::Answer { yes, shortcut } => {
                if yes && self.confirmation_action == SlotAction::Delete {
                    self.delete_requested = self.confirmation;
                } else if yes {
                    action = Some(self.confirmation);
                }
                self.confirmation = 0;
                self.confirmation_dialog.reset();
                if shortcut {
                    self.feedback.clear();
                }
            }
        }
        action
    }
}

#[derive(Default)]
pub(super) struct SystemExitButton(Option<Rc<UiTree>>);

impl SystemExitButton {
    pub fn reset(&mut self) {
        if let Some(tree) = &mut self.0 {
            Rc::make_mut(tree).reset_pointer();
        }
    }

    pub fn paint(
        &mut self,
        c: &Canvas,
        p: Pointer,
        enabled: bool,
        inspection: &mut Option<UiInspectionCollector>,
    ) -> bool {
        let mut layer = BrowserLayer::layout(&mut self.0, || {
            [(0, "Return to title", [696., 456., 73., 75.], true)]
        });
        let clicked = layer.click(c, p, enabled, 0) && p.release;
        let over = enabled && layer.over(0, p);
        layer.record(0, c, |c, [x, y, w, h]| {
            c.blit(
                &format!("{ROOT}ExitGame{}.tga", variant(over, p.down)),
                x,
                y,
                w,
                h,
            );
        });
        layer
            .prepare(c, &mut self.0)
            .present(c, inspection, SYSTEM_EXIT);
        clicked
    }
}

pub(super) struct AudioControls {
    tree: Option<Rc<UiTree>>,
    held: i32,
    grab: f64,
    origin: f64,
    changed: bool,
    feedback: String,
}

impl Default for AudioControls {
    fn default() -> Self {
        Self {
            tree: None,
            held: -1,
            grab: 0.,
            origin: 0.,
            changed: false,
            feedback: String::new(),
        }
    }
}

impl AudioControls {
    pub fn finish(&mut self, game: &ComRc<IPal3MenuState>) {
        if self.changed {
            self.feedback = if game.save_audio_settings() {
                ""
            } else {
                "音量设置保存失败"
            }
            .into();
        }
        self.changed = false;
        self.held = -1;
        if let Some(tree) = &mut self.tree {
            Rc::make_mut(tree).reset_pointer();
        }
    }

    pub fn paint(
        &mut self,
        c: &Canvas,
        game: &ComRc<IPal3MenuState>,
        p: Pointer,
        modal: bool,
        inspection: &mut Option<UiInspectionCollector>,
    ) {
        if modal {
            self.finish(game);
        }
        let mut layer = BrowserLayer::layout(&mut self.tree, || {
            [
                (2, "MusicText", [684., 368., 55., 23.], false),
                (3, "MusicEffectText", [726., 105., 55., 23.], false),
                (4, "MusicBar", [698., 56., 18., 308.], false),
                (5, "MusicEffect", [744., 136., 18., 308.], false),
                (0, "Music volume", [695., 56., 26., 308.], true),
                (1, "Effects volume", [740., 136., 26., 308.], true),
                (6, "Audio feedback", [610., 510., 174., 24.], false),
            ]
        });
        for (id, name) in (2..).zip(["MusicText", "MusicEffectText", "MusicBar", "MusicEffect"]) {
            layer.record(id, c, |c, [x, y, w, h]| {
                c.blit(&format!("{ROOT}{name}.tga"), x, y, w, h);
            });
        }
        for id in 0..2 {
            layer.node_mut(id).report_pointer_press = true;
        }
        let pressed = layer
            .advance(c, p, !modal)
            .into_iter()
            .find_map(|event| match event {
                UiEvent::Pressed { id, .. } => Some(id),
                _ => None,
            });
        for i in 0..2 {
            let value = f64::from(if i == 0 {
                game.music_volume()
            } else {
                game.sound_volume()
            });
            let id = i as u32;
            let [x, ..] = layer.rect(id);
            let y = audio_thumb_y(value, i == 0);
            let over = p.over(x, y, 26., 30.);
            if pressed == Some(id) {
                self.held = i;
                self.grab = p.y;
                self.origin = if over {
                    value
                } else {
                    audio_volume_at(p.y - 15., i == 0)
                };
                self.changed = false;
                self.feedback.clear();
            }
            if self.held == i && !modal {
                let delta = (p.y - self.grab) / 273.;
                let next = (self.origin + if i == 0 { delta } else { -delta }).clamp(0., 1.);
                if next != value {
                    let accepted = if i == 0 {
                        game.set_music_volume(next as f32)
                    } else {
                        game.set_sound_volume(next as f32)
                    };
                    if accepted {
                        self.changed = true;
                    } else {
                        self.feedback = "音量设置不可用".into();
                    }
                }
                if p.release || !p.down {
                    self.finish(game);
                }
            }
            let current = f64::from(if i == 0 {
                game.music_volume()
            } else {
                game.sound_volume()
            });
            let art = if self.held == i {
                "2"
            } else if over && !modal {
                "1"
            } else {
                "0"
            };
            layer.record(id, c, |c, [x, ..]| {
                c.blit(
                    &format!("ui/GameMainUI/Communal/Scroll/scrollbar{art}.tga"),
                    x,
                    audio_thumb_y(current, i == 0),
                    26.,
                    30.,
                );
            });
        }
        layer.node_mut(6).set_visible(!self.feedback.is_empty());
        layer.record(6, c, |c, [x, y, ..]| {
            if !self.feedback.is_empty() {
                c.system_text(x, y, &self.feedback, true);
            }
        });
        layer
            .prepare(c, &mut self.tree)
            .present(c, inspection, SYSTEM_AUDIO);
    }
}

fn audio_thumb_y(volume: f64, music: bool) -> f64 {
    let value = volume.clamp(0., 1.);
    if music {
        61. + 273. * value
    } else {
        409. - 273. * value
    }
}

fn audio_volume_at(y: f64, music: bool) -> f64 {
    (if music {
        (y - 61.) / 273.
    } else {
        (409. - y) / 273.
    })
    .clamp(0., 1.)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::openpal3::comdef::IPal3SaveSlotsImpl;
    use radiance_scripting::{
        comdef::services::{ISprite, ISpriteImpl},
        services::ui_host_recording::{RecordingUiHost, UiCall},
    };

    struct Thumbnail;
    radiance_scripting::ComObject_Sprite!(super::Thumbnail);
    impl ISpriteImpl for Thumbnail {
        fn com_id(&self) -> i32 {
            -12345
        }
        fn width(&self) -> i32 {
            160
        }
        fn height(&self) -> i32 {
            120
        }
        fn u0(&self) -> f32 {
            0.
        }
        fn v0(&self) -> f32 {
            0.
        }
        fn u1(&self) -> f32 {
            1.
        }
        fn v1(&self) -> f32 {
            1.
        }
    }

    struct Slots(i32, i32);
    ComObject_Pal3SaveSlots!(super::Slots);

    impl IPal3SaveSlotsImpl for Slots {
        fn selected_slot(&self) -> i32 {
            self.1
        }
        fn slot_count(&self) -> i32 {
            self.0
        }
        fn status(&self, slot: i32) -> i32 {
            match slot {
                1 | 36 | 98 | 99 => 1,
                2 => 2,
                _ => 0,
            }
        }
        fn scene(&self, _: i32) -> &str {
            "\u{74a7}\u{5c71}\u{5c71}\u{6d1e}\u{58f9}"
        }
        fn play_seconds(&self, _: i32) -> i32 {
            3661
        }
        fn money(&self, _: i32) -> i32 {
            42
        }
        fn member_role(&self, _: i32, _: i32) -> i32 {
            -1
        }
        fn role_level(&self, _: i32, _: i32) -> i32 {
            1
        }
        fn thumbnail(&self, slot: i32) -> Option<ComRc<ISprite>> {
            matches!(slot, 1 | 36 | 98 | 99).then(|| ComRc::from_object(Thumbnail))
        }
    }

    fn frame(c: &Canvas, browser: &mut Browser, x: f64, y: f64, edge: i32) -> i32 {
        frame_in(c, browser, !browser.pal3, x, y, edge)
    }

    fn frame_in(
        c: &Canvas,
        browser: &mut Browser,
        standalone: bool,
        x: f64,
        y: f64,
        edge: i32,
    ) -> i32 {
        browser.paint(
            c,
            standalone,
            Pointer {
                x,
                y,
                press: edge == 1,
                release: edge == -1,
                down: edge > 0,
            },
            false,
        )
    }

    #[test]
    fn retained_ui_acceptance_pal3_replays_and_tracks_slot_rebinding_and_modals() {
        let (recorder, ui) = RecordingUiHost::create();
        recorder.set_display_size(1200, 720);
        let canvas = Canvas::fitted(&ui, None).unwrap();
        let mut browser = Browser::default();
        browser.begin(ComRc::from_object(Slots(36, 1)), false);
        let idle = Pointer {
            x: -1.,
            y: -1.,
            press: false,
            release: false,
            down: false,
        };
        for standalone in [false, true] {
            let new_capture = || {
                UiInspectionCollector::new(
                    UiScreenId(1),
                    1,
                    UiRect::new(0., 0., 1200., 720.),
                    [1.; 2],
                )
            };
            let render = |browser: &mut Browser, inspect: bool| {
                let mut capture = inspect.then(new_capture);
                assert_eq!(
                    browser.paint_frame(&canvas, standalone, idle, false, &mut capture),
                    0
                );
                let draws = std::mem::take(&mut *recorder.calls.borrow_mut());
                (draws, capture.map(UiInspectionCollector::finish))
            };
            let slots = ComRc::<IPal3SaveSlots>::from_object(Slots(36, 1));
            browser.begin(slots.clone(), false);
            let press = Pointer {
                x: if standalone { 90. } else { 22. },
                y: 80.,
                press: true,
                release: false,
                down: true,
            };
            browser.tick_clicks(0, press);
            let mut cues = Vec::new();
            let (mut body, action) =
                browser.prepare_pal3_body(&canvas, &slots, press, true, standalone, &mut cues);
            assert_eq!(action, 0);
            body.present(&canvas, &mut None);
            let normal = std::mem::take(&mut *recorder.calls.borrow_mut());
            let mut capture = Some(new_capture());
            body.present(&canvas, &mut capture);
            let inspected = std::mem::take(&mut *recorder.calls.borrow_mut());
            assert_eq!(normal, inspected);
            assert_eq!(browser.selected, 1);
            assert!(browser.take_sounds().is_empty());
            assert_eq!(cues, [SaveBrowserSound::Select]);

            let point = [
                (canvas.x + (if standalone { 90. } else { 22. }) * canvas.scale) as f32,
                (canvas.y + 80. * canvas.scale) as f32,
            ];
            let snapshot = capture.unwrap().finish();
            let target = snapshot.pick(point, UiInspectionSpace::Screen).unwrap();
            assert_eq!(target.binding, Some(1));

            let thumbnail = |calls: &[UiCall]| {
                calls
                    .iter()
                    .find_map(|call| match call {
                        UiCall::ImageRect {
                            texture_com_id: -12345,
                            x0,
                            y0,
                            x1,
                            y1,
                            ..
                        } => Some([*x0, *y0, *x1, *y1]),
                        _ => None,
                    })
                    .expect("selected slot thumbnail")
            };
            Rc::make_mut(&mut body.rows.tree).roots_mut()[0].rect.x += 10.;
            let mut capture = Some(new_capture());
            body.present(&canvas, &mut capture);
            let moved = std::mem::take(&mut *recorder.calls.borrow_mut());
            let moved_snapshot = capture.unwrap().finish();
            let dx = moved_snapshot.node(target).unwrap().bounds.x
                - snapshot.node(target).unwrap().bounds.x;
            assert!((dx - 12.).abs() < 0.001);
            let expected = thumbnail(&normal);
            for (index, coordinate) in thumbnail(&moved).into_iter().enumerate() {
                let shift = if index % 2 == 0 { dx } else { 0. };
                assert!((coordinate - expected[index] - shift).abs() < 0.001);
            }

            browser.scroll_rows(1);
            let shifted = render(&mut browser, true).1.unwrap();
            assert!(shifted.node(target).is_none());
            assert_eq!(
                shifted
                    .pick(point, UiInspectionSpace::Screen)
                    .unwrap()
                    .binding,
                Some(2)
            );

            browser.activate(1);
            let modal = render(&mut browser, true).1.unwrap();
            assert!(modal.layers.last().unwrap().modal);
            assert!(modal.pick(point, UiInspectionSpace::Screen).is_none());
            assert!(
                modal.layers.last().unwrap().trees[0]
                    .nodes
                    .iter()
                    .any(|node| node.name == "yes")
            );

            browser.begin(ComRc::from_object(Slots(36, 1)), false);
            browser.activate(3);
            let notice = render(&mut browser, true).1.unwrap();
            assert_eq!(notice.layers.last().unwrap().name, "Save notice");
            assert!(notice.pick(point, UiInspectionSpace::Screen).is_none());
        }
    }

    #[test]
    fn pal3_inspector_cancels_the_scrollbar_gesture_through_release() {
        let (_, ui) = RecordingUiHost::create();
        let canvas = Canvas::screen(&ui, None);
        let mut browser = Browser::default();
        browser.begin(ComRc::from_object(Slots(36, 1)), false);
        let mut step = |y, press, release, captured| {
            let pointer = browser.route_pointer(
                Pointer {
                    x: 640.,
                    y,
                    press,
                    release,
                    down: !release,
                },
                captured,
            );
            browser.paint_frame(&canvas, false, pointer, false, &mut None);
            browser.first
        };
        assert_eq!(step(510., true, false, false), 0);
        assert_eq!(step(510., false, false, true), 0);
        assert_eq!(step(510., false, true, false), 0);
        assert_eq!(step(510., true, false, false), 0);
        assert_eq!(step(510., false, true, false), 1);
    }

    #[test]
    fn pal3_reuses_the_row_tree_and_selects_from_its_moved_hit_region() {
        let (_, ui) = RecordingUiHost::create();
        let canvas = Canvas::screen(&ui, None);
        let slots = ComRc::<IPal3SaveSlots>::from_object(Slots(36, 2));
        let mut browser = Browser::default();
        browser.begin(slots.clone(), false);
        let press = Pointer {
            x: 22.,
            y: 80.,
            press: true,
            release: false,
            down: true,
        };
        let mut cues = Vec::new();
        let (body, _) = browser.prepare_pal3_body(&canvas, &slots, press, true, false, &mut cues);
        drop(body);
        let tree = Rc::get_mut(browser.trees.rows.as_mut().unwrap()).unwrap();
        tree.roots_mut()[0].rect.x += 20.;
        let identity = std::ptr::from_ref(tree);

        browser.tick_clicks(0, press);
        let (body, _) = browser.prepare_pal3_body(&canvas, &slots, press, true, false, &mut cues);
        assert_eq!(Rc::as_ptr(&body.rows.tree), identity);
        assert_eq!(browser.selected, 2);
        assert!(cues.is_empty());
        drop(body);

        let moved_press = Pointer { x: 42., ..press };
        let (body, _) =
            browser.prepare_pal3_body(&canvas, &slots, moved_press, true, false, &mut cues);
        assert_eq!(Rc::as_ptr(&body.rows.tree), identity);
        assert_eq!(browser.selected, 1);
        assert_eq!(cues, [SaveBrowserSound::Select]);
    }

    #[test]
    fn retained_ui_acceptance_pal3_records_paint_by_node_id() {
        let (recorder, ui) = RecordingUiHost::create();
        recorder.set_display_size(800, 600);
        let canvas = Canvas::fitted(&ui, None).unwrap();
        let mut cache = None;
        let mut layer = BrowserLayer::layout(&mut cache, || {
            [
                (7, "First", [20., 40., 10., 10.], false),
                (3, "Second", [80., 40., 10., 10.], false),
            ]
        });
        layer.record(3, &canvas, |c, [x, y, w, h]| {
            c.fill([x, y, x + w, y + h], [0., 1., 0., 1.]);
        });
        layer.record(7, &canvas, |c, [x, y, w, h]| {
            c.fill([x, y, x + w, y + h], [1., 0., 0., 1.]);
        });
        layer.prepare(&canvas, &mut cache).present(
            &canvas,
            &mut None,
            (1, "Reordered recording", false),
        );
        let fills: Vec<_> = recorder
            .calls
            .borrow()
            .iter()
            .filter_map(|call| match call {
                UiCall::FillRect { x0, r, g, .. } => Some((*x0, *r, *g)),
                _ => None,
            })
            .collect();
        assert_eq!(fills, [(20., 1., 0.), (80., 0., 1.)]);
    }

    #[test]
    fn retained_ui_acceptance_pal3_inspection_tracks_save_load_tab_selection() {
        let (recorder, ui) = RecordingUiHost::create();
        recorder.set_display_size(800, 600);
        let canvas = Canvas::fitted(&ui, None).unwrap();
        let mut browser = Browser::default();
        browser.begin(ComRc::from_object(Slots(36, 1)), true);
        let frame = |browser: &mut Browser, standalone, press, release| {
            let mut inspection = Some(UiInspectionCollector::new(
                UiScreenId(1),
                1,
                UiRect::new(0., 0., 800., 600.),
                [1.; 2],
            ));
            let pointer = Pointer {
                x: 450.,
                y: 20.,
                press,
                release,
                down: press,
            };
            assert_eq!(
                browser.paint_frame(&canvas, standalone, pointer, false, &mut inspection),
                0
            );
            let snapshot = inspection.unwrap().finish();
            snapshot.layers[0].trees[0]
                .nodes
                .iter()
                .filter(|node| node.selected && node.visible)
                .map(|node| node.name.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(frame(&mut browser, false, true, false), ["Save tab"]);
        assert_eq!(frame(&mut browser, false, false, true), ["Save tab"]);
        assert!(!browser.saving);
        assert_eq!(frame(&mut browser, false, false, false), ["Load tab"]);
        assert!(frame(&mut browser, true, false, false).is_empty());
    }

    #[test]
    fn retained_ui_acceptance_pal3_keyboard_dismissal_presents_the_outgoing_notice() {
        let (recorder, ui) = RecordingUiHost::create();
        recorder.set_display_size(800, 600);
        let canvas = Canvas::fitted(&ui, None).unwrap();
        let mut browser = Browser::default();
        browser.begin(ComRc::from_object(Slots(36, 1)), false);
        assert_eq!(browser.activate(3), Some(SaveBrowserSound::Dialog));
        let feedback = browser.feedback.clone();
        let frame = |browser: &mut Browser, blocked| {
            let mut inspection = Some(UiInspectionCollector::new(
                UiScreenId(1),
                1,
                UiRect::new(0., 0., 800., 600.),
                [1.; 2],
            ));
            let pointer = Pointer {
                x: 40.,
                y: 80.,
                press: false,
                release: false,
                down: false,
            };
            assert_eq!(
                browser.paint_frame(&canvas, false, pointer, blocked, &mut inspection),
                0
            );
            inspection.unwrap().finish()
        };
        browser.keys.cancel = true;
        frame(&mut browser, false);
        assert!(browser.notice, "Escape leaves the notice open");
        browser.keys.confirm = true;
        frame(&mut browser, true);
        assert!(browser.notice, "blocked Enter cannot dismiss the notice");
        recorder.calls.borrow_mut().clear();
        browser.keys.confirm = true;
        let outgoing = frame(&mut browser, false);
        assert!(outgoing.layers.last().unwrap().modal);
        assert_eq!(outgoing.layers.last().unwrap().name, "Save notice");
        assert!(
            outgoing
                .pick([40., 80.], UiInspectionSpace::Screen)
                .is_none()
        );
        assert!(recorder.calls.borrow().iter().any(
            |call| matches!(call, UiCall::TextAt { size: Some(18.), s, .. } if s.contains(&feedback))
        ));
        assert!(!browser.is_modal());
        assert!(browser.feedback.is_empty());
        let next = frame(&mut browser, false);
        assert!(next.layers.iter().all(|layer| !layer.modal));
        assert!(next.pick([40., 80.], UiInspectionSpace::Screen).is_some());
    }

    #[test]
    fn retained_ui_acceptance_pal3_replays_the_outgoing_modal_before_committing() {
        let (recorder, ui) = RecordingUiHost::create();
        recorder.set_display_size(800, 600);
        let canvas = Canvas::fitted(&ui, None).unwrap();
        let slots = ComRc::<IPal3SaveSlots>::from_object(Slots(36, 1));
        let mut browser = Browser::default();
        let press = Pointer {
            x: 400.,
            y: 290.,
            press: true,
            release: false,
            down: true,
        };
        let release = Pointer {
            press: false,
            release: true,
            down: false,
            ..press
        };
        for (slot, name, expected, action) in [
            (
                1,
                "Save confirmation",
                ModalCommand::Answer {
                    yes: true,
                    shortcut: true,
                },
                Some(1),
            ),
            (3, "Save notice", ModalCommand::DismissNotice, None),
        ] {
            browser.begin(slots.clone(), false);
            assert_eq!(browser.activate(slot), Some(SaveBrowserSound::Dialog));
            if slot == 3 {
                assert!(
                    browser
                        .prepare_modal(&canvas, &slots, press, true, None)
                        .1
                        .is_none()
                );
            }
            let mut cues = Vec::new();
            let (body, pointer_action) =
                browser.prepare_pal3_body(&canvas, &slots, release, false, false, &mut cues);
            assert_eq!(pointer_action, 0);
            let (modal, command) =
                browser.prepare_modal(&canvas, &slots, release, true, (slot == 1).then_some(true));
            assert_eq!(command, Some(expected));
            let prepared = PreparedSaveBrowser {
                body,
                modal,
                standalone: false,
            };
            prepared.present(&canvas, &mut None);
            let normal = std::mem::take(&mut *recorder.calls.borrow_mut());
            let mut inspection = Some(UiInspectionCollector::new(
                UiScreenId(1),
                1,
                UiRect::new(0., 0., 800., 600.),
                [1.; 2],
            ));
            prepared.present(&canvas, &mut inspection);
            assert_eq!(normal, std::mem::take(&mut *recorder.calls.borrow_mut()));
            let snapshot = inspection.unwrap().finish();
            let modal = snapshot.layers.last().unwrap();
            assert_eq!(modal.name, name);
            assert!(modal.modal);
            assert!(
                snapshot
                    .pick([40., 80.], UiInspectionSpace::Screen)
                    .is_none()
            );
            assert!(browser.is_modal());
            assert_eq!(browser.commit_modal(command.unwrap()), action);
            assert!(!browser.is_modal());
            assert!(browser.take_sounds().is_empty());
        }
    }

    #[test]
    fn retained_ui_acceptance_pal3a_replays_and_rebinds_the_save_browser() {
        let (recorder, ui) = RecordingUiHost::create();
        recorder.set_display_size(800, 600);
        let canvas = Canvas::fitted(&ui, None).unwrap();
        let slots = ComRc::<IPal3SaveSlots>::from_object(Slots(99, 1));
        let mut browser = Browser::new(false);
        browser.begin(slots.clone(), false);
        let idle = Pointer {
            x: 20.,
            y: 80.,
            press: false,
            release: false,
            down: false,
        };
        let capture = || {
            Some(UiInspectionCollector::new(
                UiScreenId(1),
                1,
                UiRect::new(0., 0., 800., 600.),
                [1.; 2],
            ))
        };
        let mut cues = Vec::new();
        let (mut body, action) =
            browser.prepare_pal3a_body(&canvas, &slots, idle, true, false, &mut cues);
        assert_eq!(action, 0);
        body.present(&canvas, &mut None);
        let normal = std::mem::take(&mut *recorder.calls.borrow_mut());
        let mut inspection = capture();
        body.present(&canvas, &mut inspection);
        assert_eq!(normal, std::mem::take(&mut *recorder.calls.borrow_mut()));
        let before = inspection.unwrap().finish();
        let row = before.pick([20., 80.], UiInspectionSpace::Screen).unwrap();
        assert_eq!(row.binding, Some(1));

        Rc::make_mut(&mut body.rows.tree).roots_mut()[0].rect.x += 32.;
        let mut inspection = capture();
        body.present(&canvas, &mut inspection);
        let moved = inspection.unwrap().finish();
        assert_ne!(moved.pick([20., 80.], UiInspectionSpace::Screen), Some(row));
        assert_eq!(moved.pick([52., 80.], UiInspectionSpace::Screen), Some(row));
        let thumbnail_x = |calls: &[UiCall]| {
            calls
                .iter()
                .find_map(|call| match call {
                    UiCall::ImageRect {
                        texture_com_id: -12345,
                        x0,
                        ..
                    } => Some(*x0),
                    _ => None,
                })
                .unwrap()
        };
        assert_eq!(
            thumbnail_x(&recorder.calls.borrow()) - thumbnail_x(&normal),
            32.
        );
        drop(body);
        let mut inspection = capture();
        browser.keys.right = true;
        browser.paint_frame(&canvas, false, idle, false, &mut inspection);
        let rebound = inspection.unwrap().finish();
        assert!(rebound.node(row).is_none());
        assert_eq!(
            rebound
                .pick([20., 80.], UiInspectionSpace::Screen)
                .unwrap()
                .binding,
            Some(11)
        );
    }

    #[test]
    fn retained_ui_acceptance_pal3a_delete_shields_the_outgoing_confirmation() {
        let (recorder, ui) = RecordingUiHost::create();
        recorder.set_display_size(800, 600);
        let canvas = Canvas::fitted(&ui, None).unwrap();
        let mut browser = Browser::new(false);
        browser.begin(ComRc::from_object(Slots(99, 1)), false);
        frame_in(&canvas, &mut browser, false, 500., 515., 1);
        frame_in(&canvas, &mut browser, false, 500., 515., -1);
        assert_eq!(browser.confirmation_action, SlotAction::Delete);
        assert_eq!(browser.delete_requested, 0);
        browser.keys.space = true;
        let mut inspection = Some(UiInspectionCollector::new(
            UiScreenId(2),
            1,
            UiRect::new(0., 0., 800., 600.),
            [1.; 2],
        ));
        let press = Pointer {
            x: 20.,
            y: 180.,
            press: true,
            release: false,
            down: true,
        };
        assert_eq!(
            browser.paint_frame(&canvas, false, press, false, &mut inspection),
            0
        );
        let outgoing = inspection.unwrap().finish();
        let modal = outgoing.layers.last().unwrap();
        assert_eq!(modal.name, "Save confirmation");
        assert!(modal.modal);
        assert!(
            outgoing
                .pick([20., 180.], UiInspectionSpace::Screen)
                .is_none()
        );
        assert_eq!(browser.selected, 1);
        assert_eq!(browser.delete_requested, 1);
        assert!(!browser.is_modal());
        browser.delete_requested = 0;
        frame_in(&canvas, &mut browser, false, 500., 515., -1);
        assert_eq!(browser.delete_requested, 0);
        assert!(!browser.is_modal());

        let delete_press = Pointer {
            x: 500.,
            y: 515.,
            ..press
        };
        let captured = browser.route_pointer(delete_press, true);
        browser.paint_frame(&canvas, false, captured, false, &mut None);
        let captured_release = browser.route_pointer(
            Pointer {
                press: false,
                release: true,
                down: false,
                ..delete_press
            },
            false,
        );
        browser.paint_frame(&canvas, false, captured_release, false, &mut None);
        assert!(!browser.is_modal(), "the inspector owns the entire gesture");
    }

    #[test]
    fn pal3a_system_save_load_and_delete_have_independent_actions() {
        let (recorder, ui) = RecordingUiHost::create();
        recorder.set_display_size(800, 600);
        let c = Canvas::fitted(&ui, None).unwrap();
        let mut browser = Browser::default();
        let click = |browser: &mut Browser, x, y| {
            frame_in(&c, browser, false, x, y, 1);
            frame_in(&c, browser, false, x, y, -1)
        };
        browser.begin_adventure(ComRc::from_object(Slots(99, 1)), true, true);
        assert_eq!(click(&mut browser, 60., 515.), 0);
        assert_eq!(browser.confirmation_action, SlotAction::Load);
        assert_eq!(click(&mut browser, 320., 290.), 1);

        assert_eq!(click(&mut browser, 500., 515.), 0);
        assert_eq!(browser.confirmation_action, SlotAction::Delete);
        click(&mut browser, 480., 290.);
        assert_eq!(browser.delete_requested, 0);
        click(&mut browser, 500., 515.);
        assert_eq!(click(&mut browser, 320., 290.), 0);
        assert_eq!(browser.delete_requested, 1);

        browser.selected = 3;
        click(&mut browser, 60., 515.);
        assert!(!browser.is_modal());
        click(&mut browser, 270., 515.);
        assert_eq!(browser.confirmation_action, SlotAction::Save);
        assert_eq!(click(&mut browser, 320., 290.), 3);

        browser.selected = 99;
        for x in [60., 270., 500.] {
            assert_eq!(click(&mut browser, x, 515.), 0);
            assert!(!browser.is_modal());
        }
    }

    #[test]
    fn save_browser_sounds_follow_selection_scroll_and_dialog_open() {
        let (recorder, ui) = RecordingUiHost::create();
        recorder.set_display_size(800, 600);
        let c = Canvas::fitted(&ui, None).unwrap();
        let mut browser = Browser::default();
        browser.begin(ComRc::from_object(Slots(36, 1)), false);
        frame(&c, &mut browser, 100., 90., 0);
        assert!(browser.take_sounds().is_empty());
        frame(&c, &mut browser, 100., 90., 1);
        assert_eq!(browser.take_sounds(), [SaveBrowserSound::Select]);
        frame(&c, &mut browser, 100., 90., -1);
        frame(&c, &mut browser, 100., 90., 1);
        assert_eq!(browser.take_sounds(), [SaveBrowserSound::Dialog]);
        frame(&c, &mut browser, 100., 90., -1);
        assert!(browser.take_sounds().is_empty());
        browser.keys.cancel = true;
        frame(&c, &mut browser, 0., 0., 0);
        frame(&c, &mut browser, 645., 510., 1);
        frame(&c, &mut browser, 645., 510., -1);
        assert_eq!(
            browser.take_sounds(),
            [SaveBrowserSound::Scroll, SaveBrowserSound::Relayout]
        );
    }

    #[test]
    fn native_browser_selects_on_press_not_hover_and_confirms_loads_and_all_saves() {
        let (recorder, ui) = RecordingUiHost::create();
        recorder.set_display_size(800, 600);
        let c = Canvas::fitted(&ui, None).unwrap();
        let mut browser = Browser::default();
        let slots = ComRc::<IPal3SaveSlots>::from_object(Slots(36, 1));
        browser.begin(slots.clone(), false);
        recorder.calls.borrow_mut().clear();
        frame(&c, &mut browser, 100., 230., 0);
        assert_eq!(browser.selected, 1, "hover must not change the preview");
        assert!(recorder.calls.borrow().iter().any(|call| matches!(
            call,
            UiCall::ImageRect {
                texture_com_id: -12345,
                ..
            }
        )));
        recorder.calls.borrow_mut().clear();
        frame(&c, &mut browser, 100., 230., 1);
        assert_eq!(browser.selected, 3, "empty rows can be selected");
        assert!(!recorder.calls.borrow().iter().any(|call| matches!(
            call,
            UiCall::ImageRect {
                texture_com_id: -12345,
                ..
            }
        )));
        assert_eq!(browser.confirmation, 0);
        frame(&c, &mut browser, 100., 230., -1);
        frame(&c, &mut browser, 100., 230., 1);
        assert_eq!(browser.confirmation, 0);
        assert!(!browser.feedback.is_empty(), "bad loads report feedback");

        for (saving, slot) in [(false, 1), (true, 1), (true, 2), (true, 3)] {
            browser.begin(slots.clone(), saving);
            let y = 50. + f64::from(slot - 1) * 92.;
            assert_eq!(frame(&c, &mut browser, 100., y, 1), 0);
            assert_eq!(browser.selected, slot);
            assert_eq!(browser.confirmation, 0, "single press only selects");
            assert_eq!(frame(&c, &mut browser, 0., 0., -1), 0);
            assert_eq!(frame(&c, &mut browser, 100., y, 1), 0);
            assert_eq!(browser.confirmation, slot);
            frame(&c, &mut browser, 100., y, -1);
            recorder.set_mouse_wheel(-1.);
            frame(&c, &mut browser, 100., 230., 1);
            frame(&c, &mut browser, 100., 230., -1);
            assert_eq!(browser.first, 0, "modal blocks background input");
            assert_eq!(browser.confirmation, slot);
            recorder.set_mouse_wheel(0.);
            assert_eq!(frame(&c, &mut browser, 320., 290., 1), 0);
            assert_eq!(frame(&c, &mut browser, 320., 290., -1), slot);
            assert_eq!(browser.confirmation, 0);
            assert_eq!(frame(&c, &mut browser, 320., 290., -1), 0);
            frame(&c, &mut browser, 100., y, 1);
            assert_eq!(browser.confirmation, 0, "modal resets the click cycle");
        }
    }

    #[test]
    fn canceling_a_save_confirmation_never_requests_a_save_in_either_title() {
        let (recorder, ui) = RecordingUiHost::create();
        recorder.set_display_size(800, 600);
        let c = Canvas::fitted(&ui, None).unwrap();
        for pal3 in [true, false] {
            let mut browser = Browser::new(pal3);
            browser.begin(
                ComRc::from_object(Slots(if pal3 { 36 } else { 99 }, 12)),
                true,
            );
            browser.activate(13);
            assert!(browser.is_modal());
            browser.keys.cancel = true;
            assert_eq!(frame(&c, &mut browser, 0., 0., 0), 0);
            assert!(!browser.is_modal());
            assert_eq!(frame(&c, &mut browser, 0., 0., 0), 0);
        }
    }

    #[test]
    fn native_browser_click_cycle_uses_released_idle_strict_boundary_and_wrapping_clock() {
        let (recorder, ui) = RecordingUiHost::create();
        recorder.set_display_size(800, 600);
        let c = Canvas::fitted(&ui, None).unwrap();
        for start in [10_i32, i32::MAX - 1050] {
            for held in [1, 1000] {
                for idle in [100, 101] {
                    let mut browser = Browser::default();
                    browser.begin(ComRc::from_object(Slots(36, 1)), false);
                    recorder.time_milliseconds.set(start);
                    frame(&c, &mut browser, 100., 50., 1);
                    recorder.time_milliseconds.set(start + held);
                    frame(&c, &mut browser, 100., 50., 2);
                    assert_eq!(browser.confirmation, 0, "holding is not a second press");
                    let released = start + held + 1;
                    recorder.time_milliseconds.set(released);
                    frame(&c, &mut browser, 100., 50., -1);
                    recorder
                        .time_milliseconds
                        .set(released.wrapping_add(idle) & i32::MAX);
                    frame(&c, &mut browser, 100., 50., 0);
                    frame(&c, &mut browser, 100., 50., 1);
                    assert_eq!(
                        browser.confirmation,
                        i32::from(idle == 100),
                        "start={start}, held={held}, idle={idle}"
                    );
                }
            }
        }
    }

    #[test]
    fn native_browser_arrows_scroll_one_row_and_cancel_consumes_its_release() {
        let (recorder, ui) = RecordingUiHost::create();
        recorder.set_display_size(800, 600);
        let c = Canvas::fitted(&ui, None).unwrap();
        let mut browser = Browser::default();
        browser.begin(ComRc::from_object(Slots(36, 1)), false);
        for first in 1..=31 {
            frame(&c, &mut browser, 645., 515., 1);
            frame(&c, &mut browser, 645., 515., -1);
            assert_eq!(browser.first, first);
        }
        frame(&c, &mut browser, 645., 515., 1);
        frame(&c, &mut browser, 645., 515., -1);
        assert_eq!(browser.first, 31);
        frame(&c, &mut browser, 100., 430., 1);
        assert_eq!(browser.confirmation, 36);
        frame(&c, &mut browser, 100., 430., -1);
        frame(&c, &mut browser, 480., 290., 1);
        assert_eq!(frame(&c, &mut browser, 480., 290., -1), 0);
        assert_eq!(browser.confirmation, 0);
        assert_eq!(frame(&c, &mut browser, 480., 290., -1), 0);
        assert_eq!(browser.selected, 1, "activation is separate from selection");
        frame(&c, &mut browser, 645., 50., 1);
        frame(&c, &mut browser, 645., 50., -1);
        assert_eq!(browser.first, 30);
    }

    #[test]
    fn pal3a_rows_only_select_and_explicit_actions_confirm_before_loading_or_deleting() {
        let (recorder, ui) = RecordingUiHost::create();
        recorder.set_display_size(800, 600);
        let c = Canvas::fitted(&ui, None).unwrap();
        let mut browser = Browser::new(false);
        browser.begin(ComRc::from_object(Slots(99, 1)), false);
        let click = |browser: &mut Browser, x, y| {
            assert_eq!(frame(&c, browser, x, y, 1), 0);
            frame(&c, browser, x, y, -1)
        };
        frame(&c, &mut browser, 100., 260., 0);
        assert_eq!(browser.selected, 1, "hover does not select");
        click(&mut browser, 100., 260.);
        assert_eq!(browser.selected, 3, "empty slots can be selected");
        click(&mut browser, 100., 100.);
        assert_eq!(browser.selected, 3, "only the first click cycle selects");
        recorder.time_milliseconds.set(101);
        frame(&c, &mut browser, 0., 0., 0);
        click(&mut browser, 100., 100.);
        click(&mut browser, 100., 100.);
        assert_eq!(browser.selected, 1);
        assert_eq!(browser.confirmation, 0);
        browser.keys.confirm = true;
        assert_eq!(
            frame(&c, &mut browser, 0., 0., 0),
            0,
            "Enter is not a PAL3A load shortcut"
        );
        assert_eq!(browser.confirmation, 0);
        assert_eq!(click(&mut browser, 150., 540.), 0);
        assert_eq!(browser.confirmation, 1);
        assert_eq!(click(&mut browser, 320., 290.), 1);
        assert_eq!(click(&mut browser, 600., 540.), 0);
        assert_eq!(browser.confirmation_action, SlotAction::Delete);
        click(&mut browser, 480., 290.);
        assert_eq!(
            browser.delete_requested, 0,
            "cancel never requests deletion"
        );
        click(&mut browser, 600., 540.);
        assert_eq!(click(&mut browser, 320., 290.), 0);
        assert_eq!(
            browser.delete_requested, 1,
            "deletion is distinct from loading"
        );
        assert_eq!(browser.confirmation, 0);
    }

    #[test]
    fn pal3a_groups_reserved_slot_and_absolute_scrollbar_preserve_native_geometry() {
        let (recorder, ui) = RecordingUiHost::create();
        recorder.set_display_size(1600, 600);
        let c = Canvas::fitted(&ui, None).unwrap();
        let mut browser = Browser::new(false);
        browser.begin(ComRc::from_object(Slots(99, 1)), false);
        frame(&c, &mut browser, 0., 0., 0);
        assert_eq!(browser.first, 0, "a zero wheel does not scroll");
        assert!(recorder.calls.borrow().iter().any(|call| matches!(call,
            UiCall::ImageRect { texture_com_id: -12345, x0, y0, x1, y1, .. }
            if (*x0,*y0,*x1,*y1)==(969.,84.,1074.,163.))));
        for _ in 0..12 {
            browser.keys.right = true;
            frame(&c, &mut browser, 0., 0., 0);
        }
        assert_eq!((browser.selected, browser.first), (91, 90));
        for _ in 0..10 {
            browser.keys.down = true;
            frame(&c, &mut browser, 0., 0., 0);
        }
        assert_eq!((browser.selected, browser.first), (99, 94));
        for x in [150., 600.] {
            frame(&c, &mut browser, x, 540., 1);
            assert_eq!(frame(&c, &mut browser, x, 540., -1), 0);
        }
        assert!(!browser.is_modal());
        browser.keys.left = true;
        frame(&c, &mut browser, 0., 0., 0);
        assert_eq!((browser.selected, browser.first), (81, 80));
        browser.begin(ComRc::from_object(Slots(99, 1)), false);
        frame(&c, &mut browser, 690., 100., 1);
        frame(&c, &mut browser, 690., 485., 2);
        assert_eq!(
            browser.first, 94,
            "PAL3A drag seeks absolutely, unlike PAL3"
        );
        frame(&c, &mut browser, 690., 485., -1);
        frame(&c, &mut browser, 95., 60., 1);
        frame(&c, &mut browser, 95., 60., -1);
        assert_eq!((browser.selected, browser.first), (1, 0));
    }

    #[test]
    fn browser_modal_space_is_pal3a_only_and_never_activates_a_background_row() {
        let (recorder, ui) = RecordingUiHost::create();
        recorder.set_display_size(800, 600);
        let c = Canvas::fitted(&ui, None).unwrap();
        for pal3 in [true, false] {
            let mut browser = Browser::new(pal3);
            browser.begin(
                ComRc::from_object(Slots(if pal3 { 36 } else { 99 }, 1)),
                false,
            );
            browser.keys.space = true;
            assert_eq!(frame(&c, &mut browser, 0., 0., 0), 0);
            assert!(!browser.is_modal(), "Space is not a load shortcut");
            browser.activate(1);
            browser.keys.space = true;
            assert_eq!(frame(&c, &mut browser, 100., 100., 1), i32::from(!pal3));
            assert_eq!(browser.is_modal(), pal3);
            browser.keys.cancel = true;
            frame(&c, &mut browser, 0., 0., 0);
            browser.activate(2);
            browser.keys.space = true;
            browser.keys.cancel = true;
            assert_eq!(frame(&c, &mut browser, 0., 0., 0), 0);
            assert_eq!(browser.notice, pal3, "Escape alone cannot dismiss a notice");
            browser.keys.confirm = true;
            frame(&c, &mut browser, 0., 0., 0);
            browser.activate(1);
            browser.keys.space = true;
            browser.keys.cancel = true;
            assert_eq!(
                frame(&c, &mut browser, 0., 0., 0),
                i32::from(!pal3),
                "PAL3A Space, like Enter, takes priority over Escape"
            );
            assert!(!browser.is_modal());
        }
    }

    #[test]
    fn pal3a_disabled_actions_are_inert_including_a_slot_change_during_a_press() {
        let (recorder, ui) = RecordingUiHost::create();
        recorder.set_display_size(800, 600);
        let c = Canvas::fitted(&ui, None).unwrap();
        let mut browser = Browser::new(false);
        for slot in [2, 3, 99] {
            browser.begin(ComRc::from_object(Slots(99, slot)), false);
            for x in [150., 600.] {
                frame(&c, &mut browser, x, 540., 1);
                assert_eq!(frame(&c, &mut browser, x, 540., -1), 0);
                assert!(
                    !browser.is_modal(),
                    "disabled actions must not open a notice"
                );
                assert_eq!(browser.delete_requested, 0);
            }
        }
        for x in [150., 600.] {
            browser.begin(ComRc::from_object(Slots(99, 1)), false);
            frame(&c, &mut browser, x, 540., 1);
            browser.keys.down = true;
            assert_eq!(frame(&c, &mut browser, x, 540., -1), 0);
            assert_eq!(browser.selected, 2);
            assert!(!browser.is_modal());
            assert_eq!(browser.delete_requested, 0);
        }
    }

    #[test]
    fn native_browser_keyboard_routes_modals_before_background_and_restores_last_selection() {
        let (recorder, ui) = RecordingUiHost::create();
        recorder.set_display_size(800, 600);
        let c = Canvas::fitted(&ui, None).unwrap();
        let mut browser = Browser::default();
        browser.begin(ComRc::from_object(Slots(36, 100)), false);
        assert_eq!(
            (browser.selected, browser.first, browser.scroll_value),
            (36, 31, 2916.)
        );
        browser.begin(ComRc::from_object(Slots(36, -1)), false);
        for _ in 0..5 {
            browser.keys.down = true;
            frame(&c, &mut browser, 0., 0., 0);
        }
        assert_eq!((browser.selected, browser.first), (6, 1));
        browser.keys.confirm = true;
        frame(&c, &mut browser, 0., 0., 0);
        assert!(browser.notice);
        recorder.set_mouse_wheel(-1.);
        browser.keys.cancel = true;
        assert_eq!(frame(&c, &mut browser, 100., 200., 1), 0);
        assert!(browser.notice);
        browser.keys.confirm = true;
        frame(&c, &mut browser, 100., 200., -1);
        assert!(!browser.is_modal());
        assert_eq!((browser.selected, browser.first), (6, 1));
        recorder.set_mouse_wheel(0.);
        browser.begin(ComRc::from_object(Slots(36, 1)), false);
        browser.keys.confirm = true;
        assert_eq!(frame(&c, &mut browser, 320., 290., 1), 0);
        assert_eq!(
            browser.confirmation, 1,
            "opening Enter must not also accept"
        );
        browser.keys.cancel = true;
        assert_eq!(frame(&c, &mut browser, 320., 290., -1), 0);
        assert!(!browser.is_modal());
        browser.keys.confirm = true;
        frame(&c, &mut browser, 0., 0., 0);
        browser.keys.confirm = true;
        assert_eq!(frame(&c, &mut browser, 0., 0., 0), 1);
        browser.keys.cancel = true;
        assert_eq!(frame(&c, &mut browser, 0., 0., 0), -1);
    }

    #[test]
    fn native_browser_scrollbar_drag_is_direction_quantized_and_modal_cancels_capture() {
        let (recorder, ui) = RecordingUiHost::create();
        recorder.set_display_size(800, 600);
        let c = Canvas::fitted(&ui, None).unwrap();
        let mut browser = Browser::default();
        browser.begin(ComRc::from_object(Slots(36, 1)), false);
        browser.drag_scroll(1000.);
        assert_eq!((browser.first, browser.scroll_step), (1, 1));
        browser.drag_scroll(1000.);
        assert_eq!(
            browser.first, 1,
            "unchanged thumb position is not a fresh callback"
        );
        browser.drag_scroll(1001.);
        assert_eq!((browser.first, browser.scroll_step), (2, 2));
        browser.drag_scroll(999.);
        assert_eq!(
            browser.first, 2,
            "reverse movement must cross the reverse threshold"
        );
        browser.drag_scroll(92.);
        assert_eq!((browser.first, browser.scroll_step), (1, 1));
        browser.drag_scroll(0.);
        assert_eq!(browser.first, 0);
        browser.begin(ComRc::from_object(Slots(36, 1)), false);
        let thumb_captured = |browser: &mut Browser, x, y, press| {
            let mut inspection = Some(UiInspectionCollector::new(
                UiScreenId(2),
                1,
                UiRect::new(0., 0., 800., 600.),
                [1.; 2],
            ));
            browser.paint_frame(
                &c,
                false,
                Pointer {
                    x,
                    y,
                    press,
                    release: false,
                    down: true,
                },
                false,
                &mut inspection,
            );
            inspection
                .unwrap()
                .finish()
                .layers
                .iter()
                .flat_map(|layer| &layer.trees)
                .flat_map(|tree| &tree.nodes)
                .find(|node| node.name == "Scroll thumb")
                .unwrap()
                .captured
        };
        assert!(thumb_captured(&mut browser, 640., 70., true));
        assert!(thumb_captured(&mut browser, 100., 400., false));
        assert_eq!(browser.first, 1, "capture survives leaving the thumb");
        assert_eq!(browser.selected, 1, "drag cannot select background rows");
        browser.keys.confirm = true;
        assert!(!thumb_captured(&mut browser, 100., 400., false));
        assert_eq!(browser.confirmation, 1);
        browser.keys.cancel = true;
        frame(&c, &mut browser, 100., 400., 2);
        frame(&c, &mut browser, 100., 450., 2);
        assert_eq!(
            browser.first, 1,
            "a held drag cannot resume after closing the modal"
        );
    }

    #[test]
    fn retained_browser_reopen_and_inspector_cancel_captured_releases() {
        let (recorder, ui) = RecordingUiHost::create();
        recorder.set_display_size(800, 600);
        let c = Canvas::fitted(&ui, None).unwrap();
        let slots: ComRc<IPal3SaveSlots> = ComRc::from_object(Slots(36, 1));
        let mut browser = Browser::default();
        browser.begin(slots.clone(), false);
        frame_in(&c, &mut browser, true, 770., 560., 1);
        browser.begin(slots, false);
        assert_eq!(frame_in(&c, &mut browser, true, 770., 560., -1), 0);
        frame_in(&c, &mut browser, true, 770., 560., 1);
        assert_eq!(frame_in(&c, &mut browser, true, 770., 560., -1), -1);

        assert_eq!(browser.activate(3), Some(SaveBrowserSound::Dialog));
        frame_in(&c, &mut browser, true, 400., 290., 1);
        let pointer = |down: bool| Pointer {
            x: 400.,
            y: 290.,
            press: false,
            release: !down,
            down,
        };
        let held = browser.route_pointer(pointer(true), true);
        browser.paint(&c, true, held, false);
        let release = browser.route_pointer(pointer(false), false);
        browser.paint(&c, true, release, false);
        assert!(
            browser.notice,
            "the inspector-owned release cannot acknowledge"
        );
        frame_in(&c, &mut browser, true, 400., 290., 1);
        frame_in(&c, &mut browser, true, 400., 290., -1);
        assert!(!browser.notice);
    }
}
