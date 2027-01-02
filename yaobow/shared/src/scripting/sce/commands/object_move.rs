use crate::{
    openpal3::{directors::SceneManagerExtensions, scene::ScnScene},
    scripting::sce::{SceCommand, SceState},
};
use crosscom::ComRc;
use radiance::radiance::UiManager;
use radiance::{comdef::ISceneManager, math::Vec3};

#[derive(Clone, Debug)]
pub(crate) struct SceCommandObjectMove {
    id: u16,
    offset: Vec3,
    duration: f32,
}

impl SceCommandObjectMove {
    pub(crate) fn new(id: i32, x: f32, y: f32, z: f32, duration: f32) -> Self {
        Self {
            id: id as u16,
            offset: Vec3::new(x, y, z),
            duration,
        }
    }
}

impl SceCommand for SceCommandObjectMove {
    fn update(
        &mut self,
        scene_manager: ComRc<ISceneManager>,
        _ui: &UiManager,
        _state: &mut SceState,
        _delta_sec: f32,
    ) -> bool {
        if let Some(scene) = scene_manager.scn_scene()
            && let Err(error) =
                scene
                    .inner::<ScnScene>()
                    .move_script_object(self.id, self.offset, self.duration)
        {
            log::warn!("PAL3 ObjectMove {}: {error:#}", self.id);
        }
        true
    }
}
