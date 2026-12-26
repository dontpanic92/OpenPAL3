use crate::input::{Key, KeyState};
use windows_sys::Win32::UI::Input::KeyboardAndMouse as vk;
use windows_sys::Win32::UI::WindowsAndMessaging as winuser;

pub struct KeyboardInput;

impl KeyboardInput {
    pub fn process_message(&mut self, states: &mut [KeyState], msg: &winuser::MSG) {
        let mut action: Box<dyn FnMut(Key)>;
        match msg.message {
            winuser::WM_KEYDOWN => {
                // Bit 30 distinguishes host repeats from the initial press.
                let pressed = (msg.lParam & 0x40000000) == 0;
                action = Box::new(move |key| {
                    states[key as usize].set_down(true);
                    states[key as usize].record_press(!pressed);
                });
            }
            winuser::WM_KEYUP => {
                action = Box::new(|key| {
                    states[key as usize].set_down(false);
                    states[key as usize].set_released(true);
                });
            }
            _ => return,
        }

        let scan_code = (msg.lParam >> 16) & 0x1ff;
        let key = match msg.wParam as u16 {
            _ if scan_code == 0x33 => Key::Comma,
            _ if scan_code == 0x34 => Key::Period,
            0x30 => Key::Num0,
            vk::VK_NUMPAD0 => Key::Numpad0,
            0x31 => Key::Num1,
            0x32 => Key::Num2,
            0x33 => Key::Num3,
            0x34 => Key::Num4,
            0x35 => Key::Num5,
            0x36 => Key::Num6,
            0x37 => Key::Num7,
            0x38 => Key::Num8,
            0x39 => Key::Num9,
            0x41 => Key::A,
            0x42 => Key::B,
            0x43 => Key::C,
            0x44 => Key::D,
            0x45 => Key::E,
            0x46 => Key::F,
            0x47 => Key::G,
            0x48 => Key::H,
            0x49 => Key::I,
            0x4A => Key::J,
            0x4B => Key::K,
            0x4C => Key::L,
            0x4D => Key::M,
            0x4E => Key::N,
            0x4F => Key::O,
            0x50 => Key::P,
            0x51 => Key::Q,
            0x52 => Key::R,
            0x53 => Key::S,
            0x54 => Key::T,
            0x55 => Key::U,
            0x56 => Key::V,
            0x57 => Key::W,
            0x58 => Key::X,
            0x59 => Key::Y,
            0x5A => Key::Z,
            vk::VK_OEM_3 => Key::Tilde,
            vk::VK_ESCAPE => Key::Escape,
            vk::VK_UP => Key::Up,
            vk::VK_DOWN => Key::Down,
            vk::VK_LEFT => Key::Left,
            vk::VK_RIGHT => Key::Right,
            vk::VK_SPACE => Key::Space,
            vk::VK_RETURN => Key::Enter,
            vk::VK_TAB => Key::Tab,
            vk::VK_F1 => Key::F1,
            vk::VK_F2 => Key::F2,
            vk::VK_F3 => Key::F3,
            vk::VK_F9 => Key::F9,
            vk::VK_PRIOR => Key::PageUp,
            vk::VK_NEXT => Key::PageDown,
            vk::VK_CONTROL | vk::VK_LCONTROL | vk::VK_RCONTROL => Key::Control,
            _ => return,
        };

        action(key);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn f9_delivers_press_and_release_to_the_engine() {
        let mut keyboard = KeyboardInput;
        let mut states = vec![KeyState::default(); Key::Unknown as usize + 1];
        let mut msg: winuser::MSG = unsafe { std::mem::zeroed() };
        msg.wParam = vk::VK_F9 as usize;
        msg.message = winuser::WM_KEYDOWN;
        keyboard.process_message(&mut states, &msg);
        assert!(states[Key::F9 as usize].pressed());

        msg.message = winuser::WM_KEYUP;
        keyboard.process_message(&mut states, &msg);
        assert!(states[Key::F9 as usize].released());
    }

    #[test]
    fn numpad_zero_is_distinct_from_the_number_row() {
        let mut keyboard = KeyboardInput;
        let mut states = vec![KeyState::default(); Key::Unknown as usize + 1];
        let mut msg: winuser::MSG = unsafe { std::mem::zeroed() };
        msg.wParam = vk::VK_NUMPAD0 as usize;
        msg.message = winuser::WM_KEYDOWN;
        keyboard.process_message(&mut states, &msg);
        assert!(states[Key::Numpad0 as usize].pressed());
        assert!(!states[Key::Num0 as usize].pressed());
    }

    #[test]
    fn punctuation_scan_codes_deliver_held_state_independently_of_layout() {
        let mut keyboard = KeyboardInput;
        let mut states = vec![KeyState::default(); Key::Unknown as usize + 1];
        for (scan_code, key, other) in [
            (0x33, Key::Comma, Key::Period),
            (0x34, Key::Period, Key::Comma),
        ] {
            let mut msg: winuser::MSG = unsafe { std::mem::zeroed() };
            msg.message = winuser::WM_KEYDOWN;
            msg.wParam = vk::VK_OEM_1 as usize;
            msg.lParam = scan_code << 16;
            keyboard.process_message(&mut states, &msg);
            assert!(states[key as usize].pressed());
            states[key as usize].reset_action();
            assert!(states[key as usize].is_down());
            assert!(!states[other as usize].is_down());

            msg.message = winuser::WM_KEYUP;
            keyboard.process_message(&mut states, &msg);
            assert!(!states[key as usize].is_down());
            assert!(states[key as usize].released());
        }
    }
}
