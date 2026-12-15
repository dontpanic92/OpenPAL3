use std::{cell::RefCell, rc::Rc};

use imgui::{Context, Key as ImguiKey, MouseButton as ImguiMouseButton};
use winit::dpi::PhysicalPosition;
use winit::event::{ElementState, MouseButton, MouseScrollDelta, Touch, TouchPhase, WindowEvent};
use winit::keyboard::{KeyCode, PhysicalKey};
use winit::window::Window;

use crate::application::Platform;

/// Lightweight winit → ImGui platform adapter for mobile targets (iOS / Android).
///
/// Avoids `imgui-winit-support`, which imports desktop-only
/// `winit::platform::modifier_supplement` APIs that do not exist on iOS/Android.
pub struct ImguiPlatform {
    context: Rc<RefCell<Context>>,
    window: Rc<Window>,
    active_touch: Option<u64>,
    touch_controls: Rc<RefCell<crate::input::TouchControls>>,
}

fn window_logical_size(window: &Window) -> (f32, f32) {
    let scale = window.scale_factor().max(1.0) as f32;
    // On iOS `inner_size()` subtracts safe-area insets while `CAMetalLayer`
    // covers the full view bounds (`outer_size()`).
    #[cfg(target_os = "ios")]
    let size = window.outer_size();
    #[cfg(not(target_os = "ios"))]
    let size = window.inner_size();
    (size.width as f32 / scale, size.height as f32 / scale)
}

impl ImguiPlatform {
    pub fn new(context: Rc<RefCell<Context>>, platform: &mut Platform) -> Rc<RefCell<Self>> {
        let window = platform.get_window().clone();
        let touch_controls = platform.touch_controls();
        {
            let mut ctx = context.borrow_mut();
            let io = ctx.io_mut();
            let (lw, lh) = window_logical_size(&window);
            io.display_size = [lw, lh];
            io.display_framebuffer_scale = [1.0, 1.0];
            touch_controls.borrow_mut().set_display_size(lw, lh);
        }

        let imgui_platform = Rc::new(RefCell::new(Self {
            context: context.clone(),
            window,
            active_touch: None,
            touch_controls,
        }));

        let window_clone = imgui_platform.clone();
        platform.add_window_event_callback(Box::new(move |_window_id, event| {
            window_clone.borrow_mut().handle_window_event(event);
        }));

        let about_clone = imgui_platform.clone();
        platform.add_about_to_wait_callback(Box::new(move || {
            about_clone.borrow().window.request_redraw();
        }));

        imgui_platform
    }

    pub fn new_frame(&mut self) {
        let mut context = self.context.borrow_mut();
        let (lw, lh) = window_logical_size(&self.window);
        let io = context.io_mut();
        io.display_size = [lw, lh];
        io.display_framebuffer_scale = [1.0, 1.0];
        self.touch_controls.borrow_mut().set_display_size(lw, lh);
    }

    pub fn prepare_render(&mut self, ui: &mut imgui::Ui) {
        self.touch_controls.borrow().draw_overlay(ui);
    }

    fn handle_window_event(&mut self, event: &WindowEvent) {
        let scale = self.window.scale_factor().max(1.0) as f32;
        let mut context = self.context.borrow_mut();
        let io = context.io_mut();

        match event {
            WindowEvent::Touch(Touch {
                phase,
                location: PhysicalPosition { x, y },
                id,
                ..
            }) => {
                // Skip touches owned by the virtual gamepad overlay.
                if self.touch_controls.borrow().is_touch_captured(*id) {
                    return;
                }
                let lx = *x as f32 / scale;
                let ly = *y as f32 / scale;
                // On iOS, UIKit touch IDs are pointer addresses (not 0), so
                // track whichever finger started the active gesture.
                match phase {
                    TouchPhase::Started => {
                        if self.active_touch.is_none() {
                            self.active_touch = Some(*id);
                            io.add_mouse_pos_event([lx, ly]);
                            io.add_mouse_button_event(ImguiMouseButton::Left, true);
                        }
                    }
                    TouchPhase::Moved => {
                        if self.active_touch == Some(*id) {
                            io.add_mouse_pos_event([lx, ly]);
                        }
                    }
                    TouchPhase::Ended | TouchPhase::Cancelled => {
                        if self.active_touch == Some(*id) {
                            io.add_mouse_pos_event([lx, ly]);
                            io.add_mouse_button_event(ImguiMouseButton::Left, false);
                            self.active_touch = None;
                        }
                    }
                }
            }
            WindowEvent::CursorMoved { position, .. } => {
                io.add_mouse_pos_event([position.x as f32 / scale, position.y as f32 / scale]);
            }
            WindowEvent::MouseInput { state, button, .. } => {
                let down = matches!(state, ElementState::Pressed);
                let btn = match button {
                    MouseButton::Left => Some(ImguiMouseButton::Left),
                    MouseButton::Right => Some(ImguiMouseButton::Right),
                    MouseButton::Middle => Some(ImguiMouseButton::Middle),
                    _ => None,
                };
                if let Some(btn) = btn {
                    io.add_mouse_button_event(btn, down);
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let (x, y) = match delta {
                    MouseScrollDelta::LineDelta(x, y) => (*x, *y),
                    MouseScrollDelta::PixelDelta(p) => (p.x as f32 / 16.0, p.y as f32 / 16.0),
                };
                io.add_mouse_wheel_event([x, y]);
            }
            WindowEvent::KeyboardInput { event, .. } => {
                let down = matches!(event.state, ElementState::Pressed);
                if let PhysicalKey::Code(code) = event.physical_key {
                    if let Some(key) = map_imgui_key(code) {
                        io.add_key_event(key, down);
                    }
                }
                if down {
                    if let Some(text) = &event.text {
                        for ch in text.chars() {
                            if !ch.is_control() {
                                io.add_input_character(ch);
                            }
                        }
                    }
                }
            }
            WindowEvent::Resized(size) => {
                io.display_size = [size.width as f32, size.height as f32];
            }
            _ => {}
        }
    }
}

fn map_imgui_key(code: KeyCode) -> Option<ImguiKey> {
    Some(match code {
        KeyCode::Tab => ImguiKey::Tab,
        KeyCode::ArrowLeft => ImguiKey::LeftArrow,
        KeyCode::ArrowRight => ImguiKey::RightArrow,
        KeyCode::ArrowUp => ImguiKey::UpArrow,
        KeyCode::ArrowDown => ImguiKey::DownArrow,
        KeyCode::PageUp => ImguiKey::PageUp,
        KeyCode::PageDown => ImguiKey::PageDown,
        KeyCode::Home => ImguiKey::Home,
        KeyCode::End => ImguiKey::End,
        KeyCode::Insert => ImguiKey::Insert,
        KeyCode::Delete => ImguiKey::Delete,
        KeyCode::Backspace => ImguiKey::Backspace,
        KeyCode::Space => ImguiKey::Space,
        KeyCode::Enter => ImguiKey::Enter,
        KeyCode::NumpadEnter => ImguiKey::KeypadEnter,
        KeyCode::Escape => ImguiKey::Escape,
        _ => return None,
    })
}
