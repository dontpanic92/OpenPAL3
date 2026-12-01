use std::{cell::RefCell, rc::Rc};

use imgui::Context;

use crate::application::Platform;

pub struct ImguiPlatform {
    context: Rc<RefCell<Context>>,
}

impl ImguiPlatform {
    pub fn new(context: Rc<RefCell<Context>>, _platform: &mut Platform) -> Rc<RefCell<Self>> {
        context.borrow_mut().io_mut().display_size = [640.0, 448.0];
        Rc::new(RefCell::new(Self { context }))
    }

    pub fn new_frame(&self) {}

    pub fn prepare_render(&self, _ui: &imgui::Ui) {}
}
