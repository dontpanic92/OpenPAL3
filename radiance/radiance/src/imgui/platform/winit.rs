use std::{cell::RefCell, rc::Rc};

use imgui::{Context, Io};
use imgui_winit_support::{HiDpiMode, WinitPlatform};
use winit::dpi::PhysicalPosition;
use winit::event::{DeviceId, ElementState, Event, MouseButton, Touch, TouchPhase, WindowEvent};
use winit::window::Window;

use crate::application::Platform;

pub struct ImguiPlatform {
    context: Rc<RefCell<Context>>,
    winit_platform: WinitPlatform,
    window: Rc<Window>,
    #[cfg(target_os = "macos")]
    transparent_cursor: winit::window::CustomCursor,
    #[cfg(target_os = "macos")]
    cursor: Option<imgui::MouseCursor>,
}

impl ImguiPlatform {
    pub fn new(context: Rc<RefCell<Context>>, platform: &mut Platform) -> Rc<RefCell<Self>> {
        let mut winit_platform = WinitPlatform::new(&mut context.as_ref().borrow_mut());
        let window = platform.get_window().clone();
        winit_platform.attach_window(
            context.as_ref().borrow_mut().io_mut(),
            &window,
            HiDpiMode::Locked(1.0),
        );

        let imgui_platform = Rc::new(RefCell::new(Self {
            context: context.clone(),
            winit_platform,
            window,
            #[cfg(target_os = "macos")]
            transparent_cursor: platform.transparent_cursor(),
            #[cfg(target_os = "macos")]
            cursor: Some(imgui::MouseCursor::Arrow),
        }));

        let window_clone = imgui_platform.clone();
        platform.add_window_event_callback(Box::new(move |window_id, event| {
            window_clone
                .as_ref()
                .borrow_mut()
                .handle_window_event(window_id, event);
        }));

        let about_clone = imgui_platform.clone();
        platform.add_about_to_wait_callback(Box::new(move || {
            about_clone.as_ref().borrow_mut().on_about_to_wait();
        }));

        imgui_platform
    }

    pub fn new_frame(&mut self) {
        self.update_display_size(&self.window);
        self.update_cursor_shape();
        self.update_cursor_pos();
    }

    pub fn prepare_render(&mut self, ui: &mut imgui::Ui) {
        #[cfg(not(target_os = "macos"))]
        self.winit_platform.prepare_render(ui, &self.window);
        #[cfg(target_os = "macos")]
        self.prepare_cursor(ui);
    }

    #[cfg(target_os = "macos")]
    fn prepare_cursor(&mut self, ui: &imgui::Ui) {
        use imgui::{ConfigFlags, MouseCursor};
        use winit::window::CursorIcon;

        let io = ui.io();
        if io
            .config_flags
            .contains(ConfigFlags::NO_MOUSE_CURSOR_CHANGE)
        {
            return;
        }
        let cursor = if io.mouse_draw_cursor {
            None
        } else {
            ui.mouse_cursor()
        };
        if self.cursor == cursor {
            return;
        }
        self.cursor = cursor;
        if let Some(cursor) = cursor {
            self.window.set_cursor(match cursor {
                MouseCursor::Arrow => CursorIcon::Default,
                MouseCursor::TextInput => CursorIcon::Text,
                MouseCursor::ResizeAll => CursorIcon::Move,
                MouseCursor::ResizeNS => CursorIcon::NsResize,
                MouseCursor::ResizeEW => CursorIcon::EwResize,
                MouseCursor::ResizeNESW => CursorIcon::NeswResize,
                MouseCursor::ResizeNWSE => CursorIcon::NwseResize,
                MouseCursor::Hand => CursorIcon::Grab,
                MouseCursor::NotAllowed => CursorIcon::NotAllowed,
            });
        } else {
            // Winit's macOS visibility path decodes an embedded GIF in ImageIO.
            self.window.set_cursor(self.transparent_cursor.clone());
        }
    }

    fn prepare_frame(&self, io: &mut Io) {
        self.winit_platform
            .prepare_frame(io, &self.window)
            .expect("Failed to prepare frame");
        self.window.request_redraw();
    }

    fn on_about_to_wait(&mut self) {
        let mut context = self.context.as_ref().borrow_mut();
        let io = context.io_mut();
        self.prepare_frame(io);
    }

    fn handle_window_event(&mut self, window_id: winit::window::WindowId, event: &WindowEvent) {
        let mut context = self.context.as_ref().borrow_mut();
        let io = context.io_mut();

        // Re-emit a single-finger Touch as a synthetic mouse so imgui
        // (which doesn't have first-class touch support in this
        // version) receives a pointer position + click.
        if let WindowEvent::Touch(Touch {
            phase,
            location: PhysicalPosition { x, y },
            id: 0,
            ..
        }) = event
        {
            io.mouse_pos = [*x as f32, *y as f32];
            let state = match *phase {
                TouchPhase::Started => ElementState::Pressed,
                TouchPhase::Moved => ElementState::Pressed,
                TouchPhase::Ended => ElementState::Released,
                TouchPhase::Cancelled => ElementState::Released,
            };
            let synthetic: Event<()> = Event::WindowEvent {
                event: WindowEvent::MouseInput {
                    device_id: DeviceId::dummy(),
                    state,
                    button: MouseButton::Left,
                },
                window_id,
            };
            self.winit_platform
                .handle_event(io, &self.window, &synthetic);
            return;
        }

        // imgui-winit-support 0.13's public API only exposes
        // `handle_event`, which dispatches based on `Event::WindowEvent`
        // matching the attached window. Wrap our per-kind callback
        // payload in a synthetic `Event::WindowEvent` so imgui sees it
        // as before.
        let wrapped: Event<()> = Event::WindowEvent {
            event: event.clone(),
            window_id,
        };
        self.winit_platform.handle_event(io, &self.window, &wrapped);
    }

    fn update_display_size(&self, window: &Window) {
        let mut context = self.context.as_ref().borrow_mut();
        let size = window.inner_size();
        context.io_mut().display_size = [size.width as f32, size.height as f32];
    }

    fn update_cursor_shape(&self) {}

    fn update_cursor_pos(&self) {}
}
