use crate::scripting::sce::{SceCommand, SceState};
use crosscom::ComRc;
use imgui::Ui;
use radiance::comdef::ISceneManager;

#[derive(Clone, Debug)]
pub(crate) struct SceCommandCaption {
    name: String,
    rows: i32,
    wait: bool,
    started: bool,
}

impl SceCommandCaption {
    pub(crate) fn new(name: String, rows: i32, wait: bool) -> Self {
        Self {
            name,
            rows,
            wait,
            started: false,
        }
    }
}

impl SceCommand for SceCommandCaption {
    fn initialize(&mut self, _manager: ComRc<ISceneManager>, state: &mut SceState) {
        if state.asset_mgr().game().is_pal3_family() {
            self.started = state.start_caption(&self.name, self.rows);
        }
    }

    fn update(
        &mut self,
        _manager: ComRc<ISceneManager>,
        _ui: &Ui,
        state: &mut SceState,
        _delta: f32,
    ) -> bool {
        !self.wait || !self.started || state.fast_forward() || !state.caption_active()
    }
}
