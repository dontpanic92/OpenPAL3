//! Minimal ImGui platform adapter for HarmonyOS.
//! Display size is set from the OHOS XComponent extent; touch events arrive
//! through `Platform::add_touch_callback` and are injected into `io_mut()`.
//!
//! HarmonyOS has no hardware keyboard backend (the platform keyboard backend
//! is a no-op), so keyboard input for ImGui only comes from the virtual pad
//! via [`crate::input::ohos_input`]. Those injected keys are polled once per
//! frame here and translated into ImGui key events, mirroring what the
//! desktop/winit adapters do with physical key events. This is what makes
//! `ui.is_key_down(Key::Escape)` / `is_key_pressed_no_repeat(...)` work in the
//! combat and other ImGui-driven UIs.

use crate::application::{
    OHOS_MOUSE_LEFT_DOWN, OHOS_MOUSE_LEFT_UP, OHOS_MOUSE_MIDDLE_DOWN, OHOS_MOUSE_MIDDLE_UP,
    OHOS_MOUSE_RIGHT_DOWN, OHOS_MOUSE_RIGHT_UP, OHOS_MOUSE_WHEEL, OhosMouseEvent, OhosTouchEvent,
    Platform,
};
use crate::input::{Key as InputKey, ohos_input};
use imgui::{Context, Key as ImguiKey, MouseButton as ImguiMouseButton, Ui};
use std::cell::RefCell;
use std::rc::Rc;

/// Virtual-pad / game input key -> ImGui key mapping.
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

pub struct ImguiPlatform {
    context: Rc<RefCell<Context>>,
    last_keys: RefCell<Vec<bool>>,
}

impl ImguiPlatform {
    pub fn new(context: Rc<RefCell<Context>>, platform: &mut Platform) -> Rc<RefCell<Self>> {
        if let Some((w, h)) = platform.logical_inner_extent() {
            let mut ctx = context.borrow_mut();
            let io = ctx.io_mut();
            io.display_size = [w as f32, h as f32];
            io.display_framebuffer_scale = [1.0, 1.0];
        }
        // Keep ImGui's display size in sync with surface resizes (fullscreen /
        // window toggle) so hit-testing and ImGui layout use the new extent.
        let resize_context = context.clone();
        platform.add_resize_callback(Box::new(move |w, h| {
            let mut ctx = resize_context.borrow_mut();
            ctx.io_mut().display_size = [w as f32, h as f32];
        }));
        let touch_context = context.clone();
        platform.add_touch_callback(Box::new(move |touches: &[OhosTouchEvent]| {
            let mut ctx = touch_context.borrow_mut();
            let io = ctx.io_mut();
            for touch in touches {
                match touch.phase {
                    0 => {
                        io.add_mouse_pos_event([touch.x, touch.y]);
                        io.add_mouse_button_event(ImguiMouseButton::Left, true);
                    }
                    1 => {
                        io.add_mouse_pos_event([touch.x, touch.y]);
                    }
                    2 | 3 => {
                        io.add_mouse_pos_event([touch.x, touch.y]);
                        io.add_mouse_button_event(ImguiMouseButton::Left, false);
                    }
                    _ => {}
                }
            }
        }));
        let mouse_context = context.clone();
        platform.add_mouse_callback(Box::new(move |events: &[OhosMouseEvent]| {
            let mut ctx = mouse_context.borrow_mut();
            let io = ctx.io_mut();
            for ev in events {
                io.add_mouse_pos_event([ev.x, ev.y]);
                match ev.kind {
                    OHOS_MOUSE_LEFT_DOWN => io.add_mouse_button_event(ImguiMouseButton::Left, true),
                    OHOS_MOUSE_LEFT_UP => io.add_mouse_button_event(ImguiMouseButton::Left, false),
                    OHOS_MOUSE_RIGHT_DOWN => {
                        io.add_mouse_button_event(ImguiMouseButton::Right, true)
                    }
                    OHOS_MOUSE_RIGHT_UP => {
                        io.add_mouse_button_event(ImguiMouseButton::Right, false)
                    }
                    OHOS_MOUSE_MIDDLE_DOWN => {
                        io.add_mouse_button_event(ImguiMouseButton::Middle, true)
                    }
                    OHOS_MOUSE_MIDDLE_UP => {
                        io.add_mouse_button_event(ImguiMouseButton::Middle, false)
                    }
                    OHOS_MOUSE_WHEEL => io.add_mouse_wheel_event([0.0, ev.value]),
                    _ => {}
                }
            }
        }));
        Rc::new(RefCell::new(Self {
            context,
            last_keys: RefCell::new(vec![false; KEY_MAP.len()]),
        }))
    }

    pub fn new_frame(&mut self) {
        let mut last = self.last_keys.borrow_mut();
        let mut ctx = self.context.borrow_mut();
        let io = ctx.io_mut();
        for (i, &(input_key, imgui_key)) in KEY_MAP.iter().enumerate() {
            let down = ohos_input::is_key_down(input_key) || ohos_input::take_key_pulse(input_key);
            if down != last[i] {
                io.add_key_event(imgui_key, down);
                last[i] = down;
            }
        }
    }

    pub fn prepare_render(&mut self, _ui: &Ui) {}
}
