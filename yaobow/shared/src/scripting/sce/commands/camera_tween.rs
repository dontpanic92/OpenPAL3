use super::camera_control::camera_scene;
use crate::{
    openpal3::scene::{CameraTweenTarget, ScnScene},
    scripting::sce::{SceCommand, SceState},
};
use crosscom::ComRc;
use imgui::Ui;
use radiance::comdef::ISceneManager;

#[derive(Clone, Debug)]
pub(crate) struct SceCommandCameraTween {
    target: CameraTweenTarget,
    duration: f32,
    easing: i32,
    issued: bool,
}

impl SceCommandCameraTween {
    pub(crate) fn new(target: CameraTweenTarget, duration: f32, easing: i32) -> Self {
        Self {
            target,
            duration,
            easing,
            issued: false,
        }
    }
}

impl SceCommand for SceCommandCameraTween {
    fn update(
        &mut self,
        scene_manager: ComRc<ISceneManager>,
        _ui: &Ui,
        state: &mut SceState,
        delta_sec: f32,
    ) -> bool {
        let Some((scene, player)) = camera_scene(&scene_manager, state) else {
            return true;
        };
        let scene = scene.inner::<ScnScene>();
        if !self.issued {
            scene.start_camera_tween(player, self.target, self.duration, self.easing);
            self.issued = true;
            return false;
        }
        let delta = if state.fast_forward() {
            f32::INFINITY
        } else {
            delta_sec
        };
        !scene.step_camera_tween(delta)
    }
}
