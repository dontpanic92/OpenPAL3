use crate::input::{Key, KeyState};
use winit::event::{DeviceEvent, ElementState, KeyEvent, RawKeyEvent, WindowEvent};
use winit::keyboard::{KeyCode, PhysicalKey};

pub struct KeyboardInput;

impl KeyboardInput {
    /// Apply a winit `DeviceEvent` (keyboard arm) to the key-state
    /// buffer. Used on every desktop platform — device events fire even
    /// when our window doesn't have focus.
    pub fn process_device_event(&mut self, states: &mut [KeyState], event: &DeviceEvent) {
        let DeviceEvent::Key(raw) = event else {
            return;
        };
        apply_raw_key(states, raw);
    }

    /// Apply a winit `WindowEvent` (KeyboardInput arm). winit only
    /// delivers keyboard input through `WindowEvent` on macOS and
    /// Android — on other desktop targets the equivalent comes via
    /// `DeviceEvent::Key`.
    #[cfg(any(target_os = "macos", target_os = "ios", target_os = "android"))]
    pub fn process_window_event(&mut self, states: &mut [KeyState], event: &WindowEvent) {
        let WindowEvent::KeyboardInput { event, .. } = event else {
            return;
        };
        let KeyEvent {
            state,
            physical_key: PhysicalKey::Code(code),
            ..
        } = event
        else {
            return;
        };
        apply_key(states, *state, *code);
    }

    #[cfg(not(any(target_os = "macos", target_os = "ios", target_os = "android")))]
    pub fn process_window_event(&mut self, _states: &mut [KeyState], _event: &WindowEvent) {}
}

fn apply_raw_key(states: &mut [KeyState], raw: &RawKeyEvent) {
    let PhysicalKey::Code(code) = raw.physical_key else {
        return;
    };
    apply_key(states, raw.state, code);
}

fn apply_key(states: &mut [KeyState], state: ElementState, code: KeyCode) {
    let key = map_keycode(code);
    match state {
        ElementState::Pressed => {
            let state = &mut states[key as usize];
            state.record_press(state.is_down());
            state.set_down(true);
        }
        ElementState::Released => {
            states[key as usize].set_down(false);
            states[key as usize].set_released(true);
        }
    }
}

fn map_keycode(code: KeyCode) -> Key {
    match code {
        KeyCode::Digit0 => Key::Num0,
        KeyCode::Numpad0 => Key::Numpad0,
        KeyCode::Digit1 => Key::Num1,
        KeyCode::Digit2 => Key::Num2,
        KeyCode::Digit3 => Key::Num3,
        KeyCode::Digit4 => Key::Num4,
        KeyCode::Digit5 => Key::Num5,
        KeyCode::Digit6 => Key::Num6,
        KeyCode::Digit7 => Key::Num7,
        KeyCode::Digit8 => Key::Num8,
        KeyCode::Digit9 => Key::Num9,
        KeyCode::KeyA => Key::A,
        KeyCode::KeyB => Key::B,
        KeyCode::KeyC => Key::C,
        KeyCode::KeyD => Key::D,
        KeyCode::KeyE => Key::E,
        KeyCode::KeyF => Key::F,
        KeyCode::KeyG => Key::G,
        KeyCode::KeyH => Key::H,
        KeyCode::KeyI => Key::I,
        KeyCode::KeyJ => Key::J,
        KeyCode::KeyK => Key::K,
        KeyCode::KeyL => Key::L,
        KeyCode::KeyM => Key::M,
        KeyCode::KeyN => Key::N,
        KeyCode::KeyO => Key::O,
        KeyCode::KeyP => Key::P,
        KeyCode::KeyQ => Key::Q,
        KeyCode::KeyR => Key::R,
        KeyCode::KeyS => Key::S,
        KeyCode::KeyT => Key::T,
        KeyCode::KeyU => Key::U,
        KeyCode::KeyV => Key::V,
        KeyCode::KeyW => Key::W,
        KeyCode::KeyX => Key::X,
        KeyCode::KeyY => Key::Y,
        KeyCode::KeyZ => Key::Z,
        KeyCode::Backquote => Key::Tilde,
        KeyCode::Escape => Key::Escape,
        KeyCode::ArrowUp => Key::Up,
        KeyCode::ArrowDown => Key::Down,
        KeyCode::ArrowLeft => Key::Left,
        KeyCode::ArrowRight => Key::Right,
        KeyCode::Space => Key::Space,
        KeyCode::Enter | KeyCode::NumpadEnter => Key::Enter,
        KeyCode::Tab => Key::Tab,
        KeyCode::F1 => Key::F1,
        KeyCode::F2 => Key::F2,
        KeyCode::F3 => Key::F3,
        KeyCode::F9 => Key::F9,
        KeyCode::PageUp => Key::PageUp,
        KeyCode::PageDown => Key::PageDown,
        KeyCode::Comma => Key::Comma,
        KeyCode::Period => Key::Period,
        KeyCode::ControlLeft | KeyCode::ControlRight => Key::Control,
        _ => Key::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_repeat_is_a_pulse_not_continuous_held_state() {
        let mut states = vec![KeyState::default(); Key::Unknown as usize + 1];
        apply_key(&mut states, ElementState::Pressed, KeyCode::ArrowRight);
        assert!(states[Key::Right as usize].pressed());
        assert!(!states[Key::Right as usize].repeated());
        states[Key::Right as usize].reset_action();
        assert!(states[Key::Right as usize].is_down());
        assert!(!states[Key::Right as usize].repeated());
        apply_key(&mut states, ElementState::Pressed, KeyCode::ArrowRight);
        assert!(states[Key::Right as usize].repeated());
        states[Key::Right as usize].reset_action();
        assert!(!states[Key::Right as usize].repeated());
    }

    #[test]
    fn field_keys_do_not_report_held_repeats_as_fresh_presses() {
        for (code, key) in [(KeyCode::KeyF, Key::F), (KeyCode::Space, Key::Space)] {
            let mut states = vec![KeyState::default(); Key::Unknown as usize + 1];
            let index = key as usize;
            apply_key(&mut states, ElementState::Pressed, code);
            apply_key(&mut states, ElementState::Pressed, code);
            assert!(states[index].pressed() && states[index].repeated());
            states[index].reset_action();

            apply_key(&mut states, ElementState::Pressed, code);
            assert!(states[index].is_down() && states[index].repeated());
            assert!(!states[index].pressed());

            states[index].reset_action();
            apply_key(&mut states, ElementState::Released, code);
            apply_key(&mut states, ElementState::Pressed, code);
            assert!(states[index].pressed() && !states[index].repeated());
        }
    }

    #[test]
    fn punctuation_keys_stay_held_between_press_and_release() {
        let mut states = vec![KeyState::default(); Key::Unknown as usize + 1];
        apply_key(&mut states, ElementState::Pressed, KeyCode::Comma);
        apply_key(&mut states, ElementState::Pressed, KeyCode::Period);
        states[Key::Comma as usize].reset_action();
        states[Key::Period as usize].reset_action();
        assert!(states[Key::Comma as usize].is_down());
        assert!(states[Key::Period as usize].is_down());
        apply_key(&mut states, ElementState::Released, KeyCode::Comma);
        assert!(!states[Key::Comma as usize].is_down());
        assert!(states[Key::Period as usize].is_down());
        apply_key(&mut states, ElementState::Released, KeyCode::Period);
        assert!(!states[Key::Period as usize].is_down());
        assert!(!states[Key::Unknown as usize].is_down());
    }

    #[test]
    fn menu_keys_deliver_press_and_release_to_their_named_states() {
        for (code, key, name) in [
            (KeyCode::Enter, Key::Enter, "Enter"),
            (KeyCode::NumpadEnter, Key::Enter, "Return"),
            (KeyCode::Tab, Key::Tab, "TaB"),
            (KeyCode::PageUp, Key::PageUp, "PageUp"),
            (KeyCode::PageDown, Key::PageDown, "PageDown"),
        ] {
            let mut states = vec![KeyState::default(); Key::Unknown as usize + 1];
            apply_key(&mut states, ElementState::Pressed, code);
            assert!(states[key as usize].is_down());
            assert!(states[key as usize].pressed());
            assert_eq!(Key::from_name(name), Some(key));
            assert!(!states[Key::Unknown as usize].pressed());
            apply_key(&mut states, ElementState::Released, code);
            assert!(!states[key as usize].is_down());
            assert!(states[key as usize].released());
        }
    }
}
