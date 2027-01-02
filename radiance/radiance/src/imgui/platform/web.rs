use crate::application::{Platform, WebEvent};
use crate::input::Key as InputKey;
use imgui::{Context, Key as ImguiKey, MouseButton, Ui};
use std::{cell::RefCell, rc::Rc};
const KEY_MAP: &[(InputKey, ImguiKey)] = &[
    (InputKey::Space, ImguiKey::Space),
    (InputKey::Escape, ImguiKey::Escape),
    (InputKey::Enter, ImguiKey::Enter),
    (InputKey::Tab, ImguiKey::Tab),
    (InputKey::Left, ImguiKey::LeftArrow),
    (InputKey::Up, ImguiKey::UpArrow),
    (InputKey::Right, ImguiKey::RightArrow),
    (InputKey::Down, ImguiKey::DownArrow),
    (InputKey::PageUp, ImguiKey::PageUp),
    (InputKey::PageDown, ImguiKey::PageDown),
    (InputKey::Comma, ImguiKey::Comma),
    (InputKey::Period, ImguiKey::Period),
    (InputKey::Tilde, ImguiKey::GraveAccent),
    (InputKey::Control, ImguiKey::LeftCtrl),
    (InputKey::Num1, ImguiKey::Alpha1),
    (InputKey::Num2, ImguiKey::Alpha2),
    (InputKey::Num3, ImguiKey::Alpha3),
    (InputKey::Num4, ImguiKey::Alpha4),
    (InputKey::Num5, ImguiKey::Alpha5),
    (InputKey::Num6, ImguiKey::Alpha6),
    (InputKey::Num7, ImguiKey::Alpha7),
    (InputKey::Num8, ImguiKey::Alpha8),
    (InputKey::Num9, ImguiKey::Alpha9),
    (InputKey::Num0, ImguiKey::Alpha0),
    (InputKey::A, ImguiKey::A),
    (InputKey::B, ImguiKey::B),
    (InputKey::C, ImguiKey::C),
    (InputKey::D, ImguiKey::D),
    (InputKey::E, ImguiKey::E),
    (InputKey::F, ImguiKey::F),
    (InputKey::G, ImguiKey::G),
    (InputKey::H, ImguiKey::H),
    (InputKey::I, ImguiKey::I),
    (InputKey::J, ImguiKey::J),
    (InputKey::K, ImguiKey::K),
    (InputKey::L, ImguiKey::L),
    (InputKey::M, ImguiKey::M),
    (InputKey::N, ImguiKey::N),
    (InputKey::O, ImguiKey::O),
    (InputKey::P, ImguiKey::P),
    (InputKey::Q, ImguiKey::Q),
    (InputKey::R, ImguiKey::R),
    (InputKey::S, ImguiKey::S),
    (InputKey::T, ImguiKey::T),
    (InputKey::U, ImguiKey::U),
    (InputKey::V, ImguiKey::V),
    (InputKey::W, ImguiKey::W),
    (InputKey::X, ImguiKey::X),
    (InputKey::Y, ImguiKey::Y),
    (InputKey::Z, ImguiKey::Z),
    (InputKey::F1, ImguiKey::F1),
    (InputKey::F2, ImguiKey::F2),
    (InputKey::F3, ImguiKey::F3),
    (InputKey::F4, ImguiKey::F4),
    // F5: battle "cancel all party AI" (pal3/combat/ui.rs).
    (InputKey::F5, ImguiKey::F5),
    (InputKey::F6, ImguiKey::F6),
    (InputKey::F7, ImguiKey::F7),
    (InputKey::F8, ImguiKey::F8),
    (InputKey::F9, ImguiKey::F9),
    (InputKey::F10, ImguiKey::F10),
    (InputKey::F11, ImguiKey::F11),
    (InputKey::F12, ImguiKey::F12),
    // Numpad Enter confirms ghost-hunt / result prompts.
    (InputKey::NumpadEnter, ImguiKey::KeypadEnter),
];

pub struct ImguiPlatform;
impl ImguiPlatform {
    pub fn new(context: Rc<RefCell<Context>>, platform: &mut Platform) -> Rc<RefCell<Self>> {
        context.borrow_mut().io_mut().display_size = [960., 720.];
        platform.add_input_callback(Box::new(move |events| {
            let mut context = context.borrow_mut();
            let io = context.io_mut();
            for event in events {
                match *event {
                    WebEvent::Key(key, down) => {
                        if let Some(&(_, mapped)) = KEY_MAP.iter().find(|(k, _)| *k == key) {
                            io.add_key_event(mapped, down);
                        }
                    }
                    WebEvent::Mouse { kind, x, y, value } => {
                        io.add_mouse_pos_event([x, y]);
                        match kind {
                            1 | 2 => io.add_mouse_button_event(MouseButton::Left, kind == 1),
                            3 | 4 => io.add_mouse_button_event(MouseButton::Right, kind == 3),
                            5 | 6 => io.add_mouse_button_event(MouseButton::Middle, kind == 5),
                            7 => io.add_mouse_wheel_event([0., value]),
                            _ => {}
                        }
                    }
                }
            }
        }));
        Rc::new(RefCell::new(Self))
    }
    pub fn new_frame(&mut self) {}
    pub fn prepare_render(&mut self, _ui: &Ui) {}
}
