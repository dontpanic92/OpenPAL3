mod font;
mod screen;

pub struct Platform {
    event_loop: EventLoop,
}

#[derive(Clone)]
pub(super) struct EventLoop {
    quit_requested: std::rc::Rc<std::cell::Cell<bool>>,
}

impl Platform {
    pub fn new() -> Self {
        Self {
            event_loop: EventLoop {
                quit_requested: std::rc::Rc::new(std::cell::Cell::new(false)),
            },
        }
    }

    pub fn initialize(&mut self) {}

    pub(super) fn event_loop(&self) -> EventLoop {
        self.event_loop.clone()
    }

    pub fn request_exit(&self) {
        self.event_loop.quit_requested.set(true);
    }

    pub fn set_title(&self, _: &str) {}

    pub fn dpi_scale(&self) -> f32 {
        1.
    }

    pub fn logical_inner_extent(&self) -> Option<(u32, u32)> {
        // Vita has a fixed framebuffer; SceneScaleMode is not
        // applicable on this backend.
        None
    }

    pub fn show_error_dialog(title: &str, msg: &str) {
        log::error!("panic: {}", msg);

        use std::fmt::Write;

        let mut screen = screen::DebugScreen::new();
        let _ = screen.write_str(msg);

        std::thread::sleep(std::time::Duration::from_secs(100));
    }
}

impl EventLoop {
    pub(super) fn run(self, mut update_engine: impl FnMut()) {
        while !self.quit_requested.get() {
            update_engine();
        }
    }
}
