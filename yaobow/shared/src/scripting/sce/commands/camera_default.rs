use super::camera_control::camera_scene;
use crate::{
    openpal3::scene::ScnScene,
    scripting::sce::{SceCommand, SceState},
};
use crosscom::ComRc;
use radiance::radiance::UiManager;
use radiance::{
    comdef::{ISceneExt, ISceneManager},
    math::Vec3,
};

#[derive(Debug, Clone)]
pub struct SceCommandCameraDefault {
    preset: i32,
}

impl SceCommand for SceCommandCameraDefault {
    fn update(
        &mut self,
        scene_manager: ComRc<ISceneManager>,
        _ui: &UiManager,
        state: &mut SceState,
        _delta_sec: f32,
    ) -> bool {
        if let Some((scene, position)) = camera_scene(&scene_manager, state) {
            if state.asset_mgr().game() == crate::GameType::PAL3A {
                state.context_mut().clear_pal3a_detached_camera_tasks();
            }
            scene
                .inner::<ScnScene>()
                .set_camera_preset(position, self.preset);
            return true;
        }
        let target = Vec3::new(0., 0., 0.);
        let scene = scene_manager.scene().unwrap();
        scene
            .camera_mut()
            .transform_mut()
            .set_position(&Vec3::new(300., 200., 300.))
            .look_at(&target);
        return true;
    }
}

impl SceCommandCameraDefault {
    pub fn new(preset: i32) -> Self {
        Self { preset }
    }
}
