use std::{
    cell::Cell,
    rc::Rc,
};

pub struct Platform {
    quit_requested: Rc<Cell<bool>>,
}

impl Platform {
    pub fn new() -> Self {
        Self {
            quit_requested: Rc::new(Cell::new(false)),
        }
    }

    pub fn initialize(&mut self) {}

    pub fn run_event_loop<F: FnMut()>(&self, mut update_engine: F) {
        while !self.quit_requested.get() {
            update_engine();
        }
    }

    pub fn request_exit(&self) {
        self.quit_requested.set(true);
    }

    pub fn set_title(&self, _title: &str) {}

    pub fn dpi_scale(&self) -> f32 {
        1.0
    }

    pub fn logical_inner_extent(&self) -> Option<(u32, u32)> {
        None
    }

    pub fn show_error_dialog(_title: &str, message: &str) {
        log::error!("panic: {message}");
    }
}
