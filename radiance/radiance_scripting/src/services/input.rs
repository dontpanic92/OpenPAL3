use std::cell::RefCell;
use std::rc::Rc;

use crosscom::ComRc;
use radiance::input::{InputEngine, Key, MouseButton};

use crate::comdef::services::{IInputService, IInputServiceImpl};

pub struct InputService {
    input: Rc<RefCell<dyn InputEngine>>,
}

ComObject_InputService!(super::InputService);

impl InputService {
    pub fn create(input: Rc<RefCell<dyn InputEngine>>) -> ComRc<IInputService> {
        ComRc::from_object(Self { input })
    }
}

impl IInputServiceImpl for InputService {
    fn key_down(&self, keycode: i32) -> bool {
        self.input
            .borrow()
            .get_key_state(key_from_i32(keycode))
            .is_down()
    }

    fn key_pressed(&self, keycode: i32) -> bool {
        self.input
            .borrow()
            .get_key_state(key_from_i32(keycode))
            .pressed()
    }

    fn key_pressed_or_repeated(&self, keycode: i32) -> bool {
        let state = self.input.borrow().get_key_state(key_from_i32(keycode));
        state.pressed() || state.repeated()
    }

    fn mouse_x(&self) -> f32 {
        // The current InputEngine trait exposes keys and axes but no mouse position.
        0.0
    }

    fn mouse_y(&self) -> f32 {
        // The current InputEngine trait exposes keys and axes but no mouse position.
        0.0
    }

    fn axis(&self, axis_code: i32) -> f32 {
        self.input
            .borrow()
            .get_axis_state(axis_from_i32(axis_code))
            .value()
    }

    fn mouse_button_down(&self, button: i32) -> bool {
        self.input
            .borrow()
            .get_mouse_button_state(mouse_button_from_i32(button))
            .is_down()
    }

    fn mouse_button_pressed(&self, button: i32) -> bool {
        self.input
            .borrow()
            .get_mouse_button_state(mouse_button_from_i32(button))
            .pressed()
    }

    fn mouse_delta_x(&self) -> f32 {
        self.input.borrow().get_mouse_delta().0
    }

    fn mouse_delta_y(&self) -> f32 {
        self.input.borrow().get_mouse_delta().1
    }

    fn mouse_wheel(&self) -> f32 {
        self.input.borrow().get_mouse_wheel()
    }
}

fn mouse_button_from_i32(button: i32) -> MouseButton {
    match button {
        0 => MouseButton::Left,
        1 => MouseButton::Right,
        2 => MouseButton::Middle,
        _ => MouseButton::Unknown,
    }
}

fn axis_from_i32(axis_code: i32) -> radiance::input::Axis {
    use radiance::input::Axis;
    match axis_code {
        0 => Axis::LeftStickX,
        1 => Axis::LeftStickY,
        2 => Axis::RightStickX,
        3 => Axis::RightStickY,
        _ => Axis::Unknown,
    }
}

fn key_from_i32(keycode: i32) -> Key {
    match keycode {
        0 => Key::Space,
        1 => Key::A,
        2 => Key::B,
        3 => Key::C,
        4 => Key::D,
        5 => Key::E,
        6 => Key::F,
        7 => Key::G,
        8 => Key::H,
        9 => Key::I,
        10 => Key::J,
        11 => Key::K,
        12 => Key::L,
        13 => Key::M,
        14 => Key::N,
        15 => Key::O,
        16 => Key::P,
        17 => Key::Q,
        18 => Key::R,
        19 => Key::S,
        20 => Key::T,
        21 => Key::U,
        22 => Key::V,
        23 => Key::W,
        24 => Key::X,
        25 => Key::Y,
        26 => Key::Z,
        27 => Key::Num1,
        28 => Key::Num2,
        29 => Key::Num3,
        30 => Key::Num4,
        31 => Key::Num5,
        32 => Key::Num6,
        33 => Key::Num7,
        34 => Key::Num8,
        35 => Key::Num9,
        36 => Key::Num0,
        37 => Key::Tilde,
        38 => Key::Escape,
        39 => Key::Left,
        40 => Key::Up,
        41 => Key::Right,
        42 => Key::Down,
        43 => Key::GamePadEast,
        44 => Key::GamePadSouth,
        45 => Key::GamePadWest,
        46 => Key::GamePadNorth,
        47 => Key::GamePadDPadUp,
        48 => Key::GamePadDPadDown,
        49 => Key::GamePadDPadLeft,
        50 => Key::GamePadDPadRight,
        51 => Key::Enter,
        52 => Key::Tab,
        53 => Key::F1,
        54 => Key::F2,
        55 => Key::F3,
        56 => Key::PageUp,
        57 => Key::PageDown,
        58 => Key::Comma,
        59 => Key::Period,
        60 => Key::Control,
        _ => Key::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use radiance::input::{Axis, AxisState, KeyState, SyntheticInputBridge};

    struct IdleInput;
    impl InputEngine for IdleInput {
        fn get_key_state(&self, _: Key) -> KeyState {
            KeyState::default()
        }
        fn get_axis_state(&self, _: Axis) -> AxisState {
            AxisState::default()
        }
    }

    #[test]
    fn host_repeat_query_does_not_change_legacy_synthetic_press_edges() {
        let inner = Rc::new(RefCell::new(IdleInput));
        let bridge = Rc::new(RefCell::new(SyntheticInputBridge::new(inner)));
        let service = InputService::create(bridge.clone());
        bridge.borrow().press_down(Key::Right);
        assert!(service.key_pressed(41) && service.key_pressed_or_repeated(41));
        bridge.borrow().end_frame();
        assert!(service.key_down(41));
        assert!(!service.key_pressed(41) && !service.key_pressed_or_repeated(41));
        bridge.borrow().press_down(Key::Right);
        assert!(!service.key_pressed(41) && service.key_pressed_or_repeated(41));
        bridge.borrow().end_frame();
        assert!(service.key_down(41) && !service.key_pressed_or_repeated(41));
        bridge.borrow().release(Key::Right);
        assert!(!service.key_down(41) && !service.key_pressed_or_repeated(41));
    }

    #[test]
    fn page_keys_forward_distinct_press_hold_and_release_edges() {
        let bridge = Rc::new(RefCell::new(SyntheticInputBridge::new(Rc::new(
            RefCell::new(IdleInput),
        ))));
        let service = InputService::create(bridge.clone());
        for key in [Key::PageUp, Key::PageDown] {
            let id = key as i32;
            bridge.borrow().press_down(key);
            assert!(service.key_pressed(id) && service.key_down(id));
            assert!(!service.key_pressed(if key == Key::PageUp {
                Key::PageDown
            } else {
                Key::PageUp
            } as i32));
            bridge.borrow().end_frame();
            assert!(service.key_down(id) && !service.key_pressed(id));
            bridge.borrow().release(key);
            assert!(!service.key_down(id));
            bridge.borrow().end_frame();
        }
    }
}
