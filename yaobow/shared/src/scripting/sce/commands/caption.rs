use crate::scripting::sce::{SceCommand, SceState};
use crosscom::ComRc;
use radiance::comdef::ISceneManager;
use radiance::radiance::UiManager;

use super::ScalarOperand;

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
        _ui: &UiManager,
        state: &mut SceState,
        _delta: f32,
    ) -> bool {
        !self.wait || !self.started || state.fast_forward() || !state.caption_active()
    }
}

#[derive(Clone, Debug)]
pub(crate) struct SceCommandCaptionContinuation {
    name: String,
    rows: ScalarOperand,
    started: bool,
}

impl SceCommandCaptionContinuation {
    pub(crate) fn new(name: String, rows: ScalarOperand) -> Self {
        Self {
            name,
            rows,
            started: false,
        }
    }
}

impl SceCommand for SceCommandCaptionContinuation {
    fn blocks_script(&self) -> bool {
        true
    }

    fn initialize(&mut self, _manager: ComRc<ISceneManager>, state: &mut SceState) {
        let rows = match self.rows {
            ScalarOperand::Literal(rows) => Some(rows),
            ScalarOperand::Variable(var) if var < 0 => {
                state.global_state().persistent_state().get_global(var)
            }
            ScalarOperand::Variable(var) => state.context().get_local(var),
        };
        let Some(rows) = rows else {
            log::warn!("SCE 183: missing caption column count");
            return;
        };
        self.started = state.continue_caption(&self.name, rows);
    }

    fn update(
        &mut self,
        _manager: ComRc<ISceneManager>,
        _ui: &UiManager,
        state: &mut SceState,
        _delta: f32,
    ) -> bool {
        !self.started || state.fast_forward() || !state.caption_active()
    }
}
