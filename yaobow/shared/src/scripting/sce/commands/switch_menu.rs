use crate::{
    openpal3::comdef::IPal3StatusRenderer,
    scripting::sce::{SceCommand, SceState},
};
use crosscom::ComRc;
use radiance::comdef::ISceneManager;
use radiance::radiance::UiManager;

#[derive(Clone, Debug)]
pub(crate) struct SceCommandSwitch2Menu;

#[derive(Clone, Debug)]
pub(crate) struct SceCommandCompletionSave;

impl SceCommand for SceCommandCompletionSave {
    fn update(
        &mut self,
        _manager: ComRc<ISceneManager>,
        _ui: &UiManager,
        state: &mut SceState,
        _delta: f32,
    ) -> bool {
        state.begin_completion();
        true
    }
}

impl SceCommandSwitch2Menu {
    pub(crate) fn open(renderer: &ComRc<IPal3StatusRenderer>) {
        if !renderer.is_menu_open() {
            renderer.set_menu_open(true);
        }
    }
}

impl SceCommand for SceCommandSwitch2Menu {
    fn update(
        &mut self,
        _manager: ComRc<ISceneManager>,
        _ui: &UiManager,
        state: &mut SceState,
        _delta: f32,
    ) -> bool {
        state.close_world_map();
        // The 194/147 ending pair selects the title behind the pending prompt.
        if !state.completion_pending() {
            Self::open(&state.status_renderer());
        }
        true
    }
}
