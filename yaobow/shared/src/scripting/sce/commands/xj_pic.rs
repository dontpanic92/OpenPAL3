use crate::scripting::sce::{SceCommand, SceState};
use crosscom::ComRc;
use radiance::comdef::ISceneManager;
use radiance::radiance::UiManager;

#[derive(Clone, Debug)]
pub(crate) struct SceCommandXjPic;

impl SceCommand for SceCommandXjPic {
    fn initialize(&mut self, _manager: ComRc<ISceneManager>, state: &mut SceState) {
        if state.asset_mgr().game().is_pal3_family() {
            state.start_xj_pic();
        }
    }

    fn update(
        &mut self,
        _manager: ComRc<ISceneManager>,
        _ui: &UiManager,
        state: &mut SceState,
        _delta: f32,
    ) -> bool {
        state.fast_forward() || !state.xj_pic_active()
    }
}
