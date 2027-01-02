use std::{cell::Cell, cell::RefCell, rc::Rc};

use crosscom::ComRc;
use radiance::{
    comdef::{ISceneManager, IUiHost, IUiLayerImpl},
    input::{InputEngine, Key},
    radiance::UiManager,
};
use shared::openpal3::{comdef::IAdventureDirector, directors::AdventureDirector};

pub struct OpenPal3DebugLayer {
    input_engine: Rc<RefCell<dyn InputEngine>>,
    scene_manager: ComRc<ISceneManager>,
    ui: Rc<UiManager>,
    visible: Cell<bool>,
}

ComObject_OpenPal3DebugLayer!(super::OpenPal3DebugLayer);

impl OpenPal3DebugLayer {
    pub fn new(
        input_engine: Rc<RefCell<dyn InputEngine>>,
        scene_manager: ComRc<ISceneManager>,
        ui: Rc<UiManager>,
    ) -> Self {
        Self {
            input_engine,
            scene_manager,
            ui,
            visible: Cell::new(false),
        }
    }
}

impl IUiLayerImpl for OpenPal3DebugLayer {
    fn render(&self, _ui_host: ComRc<IUiHost>, _delta_sec: f32) {
        if self
            .input_engine
            .borrow()
            .get_key_state(Key::Tilde)
            .pressed()
        {
            self.visible.set(!self.visible.get());
        }
        if !self.visible.get() {
            return;
        }
        let Some(director) = self
            .scene_manager
            .director()
            .and_then(|d| d.query_interface::<IAdventureDirector>())
        else {
            return;
        };
        self.ui.with_immediate_window(
            "Debug",
            radiance::ui::ImmediateWindowOptions::default(),
            |imm| {
                let mut vm = director.inner::<AdventureDirector>().sce_vm_mut();
                let state = vm.global_state_mut();
                imm.checkbox("Skip Combat", state.debug_skip_combat_mut());
                imm.checkbox("Fast Forward", state.debug_fast_forward_mut());
            },
        );
    }
}
