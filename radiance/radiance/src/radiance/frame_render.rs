use std::{cell::RefCell, rc::Rc};

use crosscom::ComRc;

use crate::{comdef::IScene, imgui::ImguiFrame, rendering::RenderingEngine, scene::Viewport};

pub type FrameRenderCallback =
    Rc<dyn Fn(&mut dyn RenderingEngine, Option<ComRc<IScene>>, Viewport, ImguiFrame, f32)>;

#[derive(Clone)]
/// Shared slot for the final frame render invocation, initialized to backend rendering.
pub struct FrameRenderSlot(Rc<RefCell<FrameRenderCallback>>);

impl Default for FrameRenderSlot {
    fn default() -> Self {
        Self(Rc::new(RefCell::new(Rc::new(
            |renderer, scene, viewport, ui, _delta_sec| {
                renderer.render(scene, viewport, ui);
            },
        ))))
    }
}

impl FrameRenderSlot {
    pub fn current(&self) -> FrameRenderCallback {
        self.0.borrow().clone()
    }

    pub fn replace(&self, callback: FrameRenderCallback) -> FrameRenderCallback {
        self.0.replace(callback)
    }
}
