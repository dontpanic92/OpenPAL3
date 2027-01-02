use crate::scripting::sce::{SceCommand, SceState};
use crosscom::ComRc;
use radiance::comdef::ISceneManager;
use radiance::radiance::UiManager;

/// Native PAL3 SCE opcode `104` (`APPR_Entry` at `0x437080` + `0x44f62a`):
/// enters Appraisal (state `8`) unless story Appraisal was already attempted (`0xd92785`),
/// and blocks the script via a state-8 wait task (`0x434ca0(8)`) until Appraisal exits.
#[derive(Debug, Clone, Default)]
pub struct SceCommandApprEntry {
    requested: bool,
}

impl SceCommandApprEntry {
    pub fn new() -> Self {
        Self { requested: false }
    }
}

impl SceCommand for SceCommandApprEntry {
    fn update(
        &mut self,
        _scene_manager: ComRc<ISceneManager>,
        _ui: &UiManager,
        state: &mut SceState,
        _delta_sec: f32,
    ) -> bool {
        if !self.requested {
            if state
                .global_state()
                .persistent_state()
                .appraisal_attempted()
            {
                return true;
            }
            state.request_appraisal_entry();
            self.requested = true;
            return false;
        }
        !state.appraisal_active() && !state.has_pending_appraisal_entry()
    }
}

/// Native PAL3 SCE opcode `108` (`Get_Appr` at `0x4370c0`):
/// copies `byte ptr [0xd92784]` (`appraisal_won`) into `var`.
#[derive(Debug, Clone)]
pub struct SceCommandGetAppr {
    var: i16,
}

impl SceCommand for SceCommandGetAppr {
    fn update(
        &mut self,
        _scene_manager: ComRc<ISceneManager>,
        _ui: &UiManager,
        state: &mut SceState,
        _delta_sec: f32,
    ) -> bool {
        let value = i32::from(state.global_state().persistent_state().appraisal_won());
        if self.var < 0 {
            state
                .global_state_mut()
                .persistent_state_mut()
                .set_global(self.var, value)
        } else {
            state.context_mut().set_local(self.var, value)
        }

        true
    }
}

impl SceCommandGetAppr {
    pub fn new(var: i16) -> Self {
        Self { var }
    }
}
