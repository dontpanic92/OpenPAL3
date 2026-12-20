use crate::{
    openpal3::comdef::IPal3StatusRenderer,
    scripting::sce::{SceCommand, SceState},
};
use crosscom::ComRc;
use imgui::Ui;
use radiance::comdef::ISceneManager;

#[derive(Clone, Debug)]
pub(crate) struct SceCommandSwitch2Menu;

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
        _ui: &Ui,
        state: &mut SceState,
        _delta: f32,
    ) -> bool {
        state.close_world_map();
        Self::open(&state.status_renderer());
        true
    }
}
