use crate::{
    openpal3::directors::SceneManagerExtensions,
    scripting::sce::{SceCommand, SceState},
};

use crosscom::ComRc;
use radiance::comdef::ISceneManager;
use radiance::radiance::UiManager;

#[derive(Debug, Clone)]
pub struct SceCommandObjectActive {
    object_id: i32,
    active: i32,
}

impl SceCommand for SceCommandObjectActive {
    fn update(
        &mut self,
        scene_manager: ComRc<ISceneManager>,
        _ui: &UiManager,
        _state: &mut SceState,
        _delta_sec: f32,
    ) -> bool {
        let scn = scene_manager.scn_scene().unwrap();
        let s = scn.inner::<crate::openpal3::scene::ScnScene>();
        s.set_mechanism_active(self.object_id as u16, self.active != 0);
        if let Some(e) = s.get_root_object(self.object_id) {
            e.set_visible(self.active != 0);
        }

        true
    }
}

impl SceCommandObjectActive {
    pub fn new(object_id: i32, active: i32) -> Self {
        Self { object_id, active }
    }
}
