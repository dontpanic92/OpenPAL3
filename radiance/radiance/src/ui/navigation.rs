//! Opt-in input routing and button focus for retained screens.

use crosscom::ComRc;

use crate::{
    comdef::IUiHost,
    input::{Axis, InputEngine, Key},
};

use super::{UiPointer, UiTree};

#[derive(Clone, Copy, Debug, Default)]
pub struct UiPadInput {
    pub confirm: bool,
    pub back: bool,
    /// D-pad edges, with positive Y pointing up.
    pub direction: [i8; 2],
    pub stick: [f32; 2],
    pub other_button: bool,
}

impl UiPadInput {
    pub fn read(input: &dyn InputEngine) -> Self {
        Self::from_state(
            |key| input.get_key_state(key).pressed(),
            |axis| input.get_axis_state(axis).value(),
        )
    }

    pub fn from_state(pressed: impl Fn(Key) -> bool, axis_value: impl Fn(Axis) -> f32) -> Self {
        let direction =
            |negative, positive| i8::from(pressed(positive)) - i8::from(pressed(negative));
        Self {
            confirm: pressed(Key::GamePadSouth),
            back: pressed(Key::GamePadEast),
            direction: [
                direction(Key::GamePadDPadLeft, Key::GamePadDPadRight),
                direction(Key::GamePadDPadDown, Key::GamePadDPadUp),
            ],
            stick: [Axis::LeftStickX, Axis::LeftStickY].map(axis_value),
            other_button: pressed(Key::GamePadWest) || pressed(Key::GamePadNorth),
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct UiInputFrame {
    pub pointer: UiPointer,
    pub other_pointer_pressed: bool,
    pub keyboard_pressed: bool,
    pub pad: UiPadInput,
}

pub enum UiModalRoute {
    Background(UiInputFrame),
    Modal(UiInputFrame),
}

/// Give a frame to either a single modal or its background, never both.
/// A pointer gesture already in progress cannot cross the ownership boundary.
#[derive(Clone, Debug, Default)]
pub struct UiModalInput {
    modal: bool,
    suppress_gesture: bool,
}

impl UiModalInput {
    pub fn route(&mut self, modal: bool, mut input: UiInputFrame) -> UiModalRoute {
        let changed = self.modal != modal;
        self.modal = modal;
        if input.pointer.clicked {
            self.suppress_gesture = false;
        } else if changed && input.pointer.down {
            self.suppress_gesture = true;
        }
        if self.suppress_gesture || (changed && !input.pointer.clicked) {
            self.suppress_gesture = input.pointer.down;
            input.pointer = UiPointer::new([input.pointer.x, input.pointer.y], false, false);
        }
        if modal {
            UiModalRoute::Modal(input)
        } else {
            UiModalRoute::Background(input)
        }
    }
}

/// One modal payload and its input/focus handoff. The caller still owns both
/// trees' layout, painting, and interpretation of the modal result.
pub struct UiModal<T> {
    input: UiModalInput,
    payload: Option<T>,
}

impl<T> UiModal<T> {
    pub fn new() -> Self {
        Self {
            input: UiModalInput::default(),
            payload: None,
        }
    }

    pub fn is_open(&self) -> bool {
        self.payload.is_some()
    }

    pub fn open(&mut self, payload: T, tree: &mut UiTree, navigation: &UiOrderedNavigation) {
        navigation.suspend(tree);
        self.payload = Some(payload);
    }

    pub fn route(&mut self, input: UiInputFrame) -> UiModalRoute {
        self.input.route(self.payload.is_some(), input)
    }

    pub fn close(&mut self, pointer: UiPointer, navigation: &mut UiOrderedNavigation) -> Option<T> {
        let payload = self.payload.take()?;
        navigation.resume_at(pointer);
        Some(payload)
    }
}

/// Exclusive pointer routing for two trees, with the foreground painted last.
/// A press stays with its original tree, even outside that tree's bounds.
#[derive(Default)]
pub struct UiLayeredPointer {
    captured_foreground: Option<bool>,
}

impl UiLayeredPointer {
    /// Returns (background, foreground). `over_foreground` is the caller's
    /// hit policy for the foreground tree, evaluated in screen coordinates.
    pub fn route(
        &mut self,
        mut pointer: UiPointer,
        over_foreground: bool,
    ) -> (UiPointer, UiPointer) {
        if pointer.clicked {
            self.captured_foreground = Some(over_foreground);
        }
        let foreground = self.captured_foreground.unwrap_or(over_foreground);
        if self.captured_foreground.is_none() {
            pointer.down = false;
            pointer.released = false;
        }
        if !pointer.down {
            self.captured_foreground = None;
        }
        let blocked = UiPointer::disabled();
        if foreground {
            (blocked, pointer)
        } else {
            (pointer, blocked)
        }
    }
}

impl UiInputFrame {
    pub fn from_manager(
        host: &ComRc<IUiHost>,
        manager: &crate::radiance::UiManager,
        pad: UiPadInput,
    ) -> Self {
        manager.with_active_ui(|ui| Self::from_imgui(host, ui, pad))
    }

    fn from_imgui(host: &ComRc<IUiHost>, ui: &imgui::Ui, pad: UiPadInput) -> Self {
        use imgui::{Key, MouseButton};
        Self {
            pointer: UiPointer {
                x: host.mouse_pos_x(),
                y: host.mouse_pos_y(),
                clicked: ui.is_mouse_clicked(MouseButton::Left),
                down: host.mouse_down(0),
                released: ui.is_mouse_released(MouseButton::Left),
                wheel: ui.io().mouse_wheel,
                ..Default::default()
            },
            other_pointer_pressed: ui.is_mouse_clicked(MouseButton::Right),
            keyboard_pressed: Key::VARIANTS
                .iter()
                .copied()
                .take_while(|&key| key != Key::GamepadStart)
                .any(|key| ui.is_key_pressed_no_repeat(key)),
            pad,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UiInputMode {
    #[default]
    Pointer,
    Keyboard,
    Pad,
}

#[derive(Clone, Debug, Default)]
pub struct UiInputRouter {
    mode: UiInputMode,
    pointer_anchor: Option<[f32; 2]>,
    stick_engaged: bool,
}

pub struct RoutedUiInput {
    /// No actions are admitted while the owner is blocked.
    pub mode: Option<UiInputMode>,
    pub pointer: UiPointer,
    /// Preserve the pointed-at control when switching from pointer to keyboard focus.
    pub focus_pointer: Option<[f32; 2]>,
    pub direction: [i8; 2],
    pub confirm: bool,
    pub back: bool,
}

impl UiInputRouter {
    fn pointer_moved(&self, pointer: UiPointer) -> bool {
        let pos = [pointer.x, pointer.y];
        let anchor = self.pointer_anchor.unwrap_or(pos);
        (pos[0] - anchor[0]).abs().max((pos[1] - anchor[1]).abs()) >= 1.
    }

    fn pointer_intent(&self, frame: UiInputFrame) -> bool {
        self.pointer_moved(frame.pointer)
            || frame.pointer.clicked
            || frame.other_pointer_pressed
            || frame.pointer.wheel != 0.
    }

    /// Route one snapshot to the active tree. The owner selects the modal and
    /// must pass `false` while it cannot accept input (e.g. during an arming delay).
    pub fn route(
        &mut self,
        tree: &mut UiTree,
        frame: UiInputFrame,
        accepts_input: bool,
    ) -> RoutedUiInput {
        let pos = [frame.pointer.x, frame.pointer.y];
        let mouse = self.pointer_intent(frame);
        self.pointer_anchor.get_or_insert(pos);
        let mut direction = frame.pad.direction;
        let [x, y] = frame.pad.stick;
        let magnitude = x.abs().max(y.abs());
        if magnitude <= 0.35 {
            self.stick_engaged = false;
        } else if magnitude >= 0.55 && !self.stick_engaged {
            self.stick_engaged = true;
            if direction == [0, 0] {
                if x.abs() >= y.abs() {
                    direction[0] = x.signum() as i8;
                } else {
                    direction[1] = y.signum() as i8;
                }
            }
        }

        let previous = self.mode;
        self.mode = if frame.keyboard_pressed {
            UiInputMode::Keyboard
        } else if mouse {
            UiInputMode::Pointer
        } else if frame.pad.confirm
            || frame.pad.back
            || frame.pad.other_button
            || direction != [0, 0]
        {
            UiInputMode::Pad
        } else {
            previous
        };
        if mouse || self.mode != previous {
            self.pointer_anchor = Some(pos);
        }
        if self.mode != previous || !accepts_input {
            tree.reset_pointer();
        }

        let mode = accepts_input.then_some(self.mode);
        let pointer_active = mode == Some(UiInputMode::Pointer);
        let pad_active = mode == Some(UiInputMode::Pad);
        RoutedUiInput {
            mode,
            pointer: if pointer_active {
                frame.pointer
            } else {
                UiPointer::disabled()
            },
            focus_pointer: (pointer_active
                || (mode == Some(UiInputMode::Keyboard) && previous == UiInputMode::Pointer))
                .then_some(pos),
            direction: if pad_active { direction } else { [0, 0] },
            confirm: pad_active && frame.pad.confirm,
            back: pad_active && frame.pad.back,
        }
    }
}

/// Focus for an explicit, screen-supplied button order.
#[derive(Clone, Debug, Default)]
pub struct UiButtonFocus(Option<u32>);

/// Keyboard bindings resolved by the owning screen.
#[derive(Clone, Copy, Debug, Default)]
pub struct UiNavigationKeys {
    pub step: isize,
    pub confirm: bool,
    pub back: bool,
}

pub struct UiNavigationFrame {
    pub pointer: UiPointer,
    pub activate: Option<u32>,
    pub cancelled: bool,
}

#[derive(Clone, Copy, Default)]
pub enum UiFocusEntry {
    #[default]
    FollowPointer,
    /// Keep the authored default until the pointer moves or clicks.
    Default(u32),
}

/// Ordered navigation for screens using the standard directional, confirm and back actions.
pub struct UiOrderedNavigation {
    order: Vec<u32>,
    wrap: bool,
    router: UiInputRouter,
    focus: UiButtonFocus,
    entry: UiFocusEntry,
    restore_focus: bool,
}

impl UiOrderedNavigation {
    pub fn new(order: Vec<u32>, wrap: bool) -> Self {
        Self {
            order,
            wrap,
            router: UiInputRouter::default(),
            focus: UiButtonFocus::default(),
            entry: UiFocusEntry::FollowPointer,
            restore_focus: false,
        }
    }

    pub fn with_focus_entry(mut self, entry: UiFocusEntry) -> Self {
        self.entry = entry;
        self
    }

    pub fn reset(&mut self, tree: &mut UiTree) {
        self.router = UiInputRouter::default();
        self.focus = UiButtonFocus::default();
        self.restore_focus = false;
        self.focus.sync(tree, &self.order, false);
        tree.reset_pointer();
    }

    pub fn enter(&mut self, tree: &mut UiTree, pointer: UiPointer) {
        self.reset(tree);
        if let UiFocusEntry::Default(id) = self.entry {
            self.focus.select(tree, &self.order, id);
            self.resume_at(pointer);
        }
    }

    /// Cancel capture and hide focus without forgetting the selected button.
    pub fn suspend(&self, tree: &mut UiTree) {
        self.focus.sync(tree, &self.order, false);
        tree.reset_pointer();
    }

    /// A cursor left behind by a modal is not new pointer motion.
    pub fn resume_at(&mut self, pointer: UiPointer) {
        self.router.pointer_anchor = Some([pointer.x, pointer.y]);
        self.restore_focus = true;
    }

    pub fn route(
        &mut self,
        tree: &mut UiTree,
        origin: [f32; 2],
        scale: f32,
        input: UiInputFrame,
        keys: UiNavigationKeys,
        accepts_input: bool,
    ) -> UiNavigationFrame {
        let pointer_focus_intent =
            self.router.pointer_moved(input.pointer) || input.pointer.clicked;
        let routed = self.router.route(tree, input, accepts_input);
        let keyboard = routed.mode == Some(UiInputMode::Keyboard);
        let show_focus = keyboard || routed.mode == Some(UiInputMode::Pad);
        let cancelled = routed.back || (keyboard && keys.back);

        if cancelled {
            tree.reset_pointer();
            self.focus.sync(tree, &self.order, false);
            return UiNavigationFrame {
                pointer: UiPointer::disabled(),
                activate: None,
                cancelled,
            };
        }
        if (!self.restore_focus || pointer_focus_intent)
            && let Some([x, y]) = routed.focus_pointer
            && let Some(id) = tree.pointer_target(origin, scale, x, y)
        {
            self.focus.select(tree, &self.order, id);
        }
        if pointer_focus_intent {
            self.restore_focus = false;
        }
        let [x, y] = routed.direction;
        let step = if keyboard {
            keys.step
        } else if y != 0 {
            -isize::from(y)
        } else {
            isize::from(x)
        };
        if step != 0 {
            self.focus.step(tree, &self.order, step, self.wrap);
        } else if show_focus && self.focus.selected(tree, &self.order).is_none() {
            self.focus.step(tree, &self.order, 0, false);
        }
        self.focus.sync(tree, &self.order, show_focus);
        let focused = show_focus
            .then(|| self.focus.selected(tree, &self.order))
            .flatten();
        UiNavigationFrame {
            pointer: if self.restore_focus && matches!(self.entry, UiFocusEntry::Default(_)) {
                UiPointer::disabled()
            } else {
                routed.pointer
            },
            activate: if routed.confirm || (keyboard && keys.confirm) {
                focused
            } else {
                None
            },
            cancelled: false,
        }
    }
}

/// A screen-mapped command for an ordered set of retained buttons.
#[derive(Clone, Copy, Debug)]
pub enum UiButtonCommand {
    FocusDefault(u32),
    MoveFocus {
        step: isize,
        wrap: bool,
    },
    ActivateFocused,
    /// With no eligible focus, focus this button without activating it.
    ActivateFocusedOrFocus(u32),
    ActivateButton(u32),
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{ControlKind, UiNode, UiRect};

    #[test]
    fn modal_owner_does_not_inherit_held_pointer_or_its_release() {
        let mut owner = UiModalInput::default();
        let frame = |down, clicked, released| UiInputFrame {
            pointer: UiPointer {
                released,
                ..UiPointer::new([10., 10.], down, clicked)
            },
            ..Default::default()
        };
        assert!(
            matches!(owner.route(false, frame(true, true, false)), UiModalRoute::Background(input) if input.pointer.clicked)
        );
        assert!(
            matches!(owner.route(true, frame(true, false, false)), UiModalRoute::Modal(input) if !input.pointer.down)
        );
        assert!(
            matches!(owner.route(false, frame(true, false, false)), UiModalRoute::Background(input) if !input.pointer.down)
        );
        assert!(
            matches!(owner.route(false, frame(false, false, true)), UiModalRoute::Background(input) if !input.pointer.released)
        );
        assert!(
            matches!(owner.route(false, frame(true, true, false)), UiModalRoute::Background(input) if input.pointer.down && input.pointer.clicked)
        );
    }

    #[test]
    fn layered_pointer_keeps_press_and_release_in_one_tree() {
        let mut router = UiLayeredPointer::default();
        let (_, front) = router.route(UiPointer::new([10., 10.], true, false), true);
        assert!(!front.down);
        for starts_in_front in [false, true] {
            let press = UiPointer::new([10., 10.], true, true);
            let release = UiPointer {
                released: true,
                ..UiPointer::new([20., 20.], false, false)
            };
            let (back, front) = router.route(press, starts_in_front);
            assert_eq!(front.clicked, starts_in_front);
            assert_eq!(back.clicked, !starts_in_front);
            let (back, front) = router.route(release, !starts_in_front);
            assert_eq!(front.released, starts_in_front);
            assert_eq!(back.released, !starts_in_front);
            let wheel = UiPointer {
                wheel: 1.,
                ..release
            };
            let (back, front) = router.route(wheel, !starts_in_front);
            assert_eq!(front.wheel, if starts_in_front { 0. } else { 1. });
            assert_eq!(back.wheel, if starts_in_front { 1. } else { 0. });
        }
    }

    #[test]
    fn parked_pointer_does_not_reclaim_input_but_motion_does() {
        let mut router = UiInputRouter::default();
        let mut tree = UiTree::default();
        let mut frame = UiInputFrame {
            pointer: UiPointer::new([100., 100.], false, false),
            ..Default::default()
        };
        assert_eq!(
            router.route(&mut tree, frame, true).mode,
            Some(UiInputMode::Pointer)
        );
        frame.pad.confirm = true;
        let routed = router.route(&mut tree, frame, true);
        assert_eq!(routed.mode, Some(UiInputMode::Pad));
        assert!(routed.confirm);
        assert!(routed.focus_pointer.is_none());
        frame.pad.confirm = false;
        frame.pointer.x += 0.5;
        assert_eq!(
            router.route(&mut tree, frame, true).mode,
            Some(UiInputMode::Pad)
        );
        frame.pointer.x += 0.5;
        let routed = router.route(&mut tree, frame, true);
        assert_eq!(routed.mode, Some(UiInputMode::Pointer));
        assert_eq!(routed.focus_pointer, Some([101., 100.]));
        frame.keyboard_pressed = true;
        frame.pad.confirm = true;
        frame.pointer.clicked = true;
        let routed = router.route(&mut tree, frame, true);
        assert_eq!(routed.mode, Some(UiInputMode::Keyboard));
        assert_eq!(routed.focus_pointer, Some([101., 100.]));
        assert!(!routed.confirm);
        assert!(!routed.pointer.clicked);
    }

    #[test]
    fn stick_rearms_even_when_input_is_blocked_and_yields_to_dpad() {
        let mut router = UiInputRouter::default();
        let mut tree = UiTree::default();
        let mut frame = UiInputFrame::default();
        for (stick, dpad, ready, expected) in [
            ([0.54, 0.], [0, 0], true, [0, 0]),
            ([0.55, 0.], [0, 0], false, [0, 0]),
            ([0.9, 0.], [0, 0], true, [0, 0]),
            ([0.36, 0.], [0, 0], true, [0, 0]),
            ([0.9, 0.], [0, 0], true, [0, 0]),
            ([0.35, 0.], [0, 0], false, [0, 0]),
            ([-0.8, 0.9], [0, 0], true, [0, 1]),
            ([0., 0.], [0, 0], true, [0, 0]),
            ([0., 0.9], [-1, 0], true, [-1, 0]),
            ([0., 0.9], [0, 0], true, [0, 0]),
        ] {
            frame.pad.stick = stick;
            frame.pad.direction = dpad;
            assert_eq!(router.route(&mut tree, frame, ready).direction, expected);
        }
    }

    #[test]
    fn focus_skips_unavailable_buttons_and_can_wrap_or_clamp() {
        let button = |id| {
            UiNode::new(
                id,
                "",
                UiRect::default(),
                ControlKind::Button {
                    hover_sound: None,
                    click_sound: None,
                    selected: false,
                },
            )
        };
        let panel = |id, child| {
            let mut node = UiNode::new(id, "", UiRect::default(), ControlKind::Panel);
            node.children.push(button(child));
            node
        };
        let mut tree = UiTree::from_roots(vec![
            button(1),
            panel(6, 2),
            panel(7, 3),
            button(4),
            button(5),
        ]);
        tree.set_enabled(6, false);
        tree.set_visible(7, false);
        tree.set_enabled(4, false);
        let order = [1, 2, 3, 4, 5];
        let mut focus = UiButtonFocus::default();
        use UiButtonCommand::*;
        assert_eq!(focus.apply(&tree, &order, ActivateButton(2)), None);
        for (step, wrap, expected) in [
            (-1, false, 1),
            (1, false, 5),
            (1, false, 5),
            (1, true, 1),
            (-1, true, 5),
        ] {
            assert_eq!(focus.apply(&tree, &order, MoveFocus { step, wrap }), None);
            assert_eq!(focus.selected(&tree, &order), Some(expected));
        }
        focus.sync(&mut tree, &order, true);
        assert!(tree.node(5).unwrap().focused);
        tree.set_visible(5, false);
        focus.sync(&mut tree, &order, true);
        assert!(!tree.node(5).unwrap().focused);
        assert_eq!(focus.apply(&tree, &order, ActivateFocused), None);
        assert_eq!(focus.apply(&tree, &order, ActivateFocusedOrFocus(1)), None);
        assert_eq!(
            focus.apply(&tree, &order, ActivateFocusedOrFocus(1)),
            Some(1)
        );
        assert_eq!(focus.apply(&tree, &order, ActivateButton(5)), None);
    }
}

impl UiButtonFocus {
    /// Apply a command and return the eligible button to pass to
    /// [`UiTree::render_with_button_activation`], if any.
    pub fn apply(&mut self, tree: &UiTree, order: &[u32], command: UiButtonCommand) -> Option<u32> {
        match command {
            UiButtonCommand::FocusDefault(id) => {
                if self.selected(tree, order).is_none() {
                    self.select(tree, order, id);
                }
                None
            }
            UiButtonCommand::MoveFocus { step, wrap } => {
                self.step(tree, order, step, wrap);
                None
            }
            UiButtonCommand::ActivateFocused => self.selected(tree, order),
            UiButtonCommand::ActivateFocusedOrFocus(id) => {
                let selected = self.selected(tree, order);
                if selected.is_none() {
                    self.select(tree, order, id);
                }
                selected
            }
            UiButtonCommand::ActivateButton(id) => {
                (order.contains(&id) && tree.can_activate_button(id)).then_some(id)
            }
        }
    }

    pub fn selected(&self, tree: &UiTree, order: &[u32]) -> Option<u32> {
        self.0
            .filter(|&id| order.contains(&id) && tree.can_activate_button(id))
    }

    pub fn select(&mut self, tree: &UiTree, order: &[u32], id: u32) {
        if order.contains(&id) && tree.can_activate_button(id) {
            self.0 = Some(id);
        }
    }

    pub fn step(&mut self, tree: &UiTree, order: &[u32], step: isize, wrap: bool) {
        let eligible = || {
            order
                .iter()
                .copied()
                .filter(|&id| tree.can_activate_button(id))
        };
        let count = eligible().count();
        self.0 = if count == 0 {
            None
        } else if let Some(index) = eligible().position(|id| Some(id) == self.0) {
            let next = (index as isize).saturating_add(step);
            let next = if wrap {
                next.rem_euclid(count as isize)
            } else {
                next.clamp(0, count as isize - 1)
            };
            eligible().nth(next as usize)
        } else {
            eligible().next()
        };
    }

    pub fn sync(&self, tree: &mut UiTree, order: &[u32], visible: bool) {
        let focused = visible.then(|| self.selected(tree, order)).flatten();
        for &id in order {
            tree.set_focused(id, Some(id) == focused);
        }
    }
}
