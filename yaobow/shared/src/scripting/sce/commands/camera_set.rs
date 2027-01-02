use super::camera_control::camera_scene;
use crate::{
    openpal3::scene::ScnScene,
    scripting::sce::{SceCommand, SceState},
};
use crosscom::ComRc;
use radiance::comdef::ISceneExt;
use radiance::comdef::ISceneManager;
use radiance::math::Vec3;
use radiance::radiance::UiManager;

#[derive(Debug, Clone)]
pub struct SceCommandCameraSet {
    y_rot: f32,
    x_rot: f32,
    distance: f32,
    position: Vec3,
}

impl SceCommand for SceCommandCameraSet {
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
            scene.inner::<ScnScene>().set_script_camera_eye(
                position,
                self.position,
                self.y_rot,
                self.x_rot,
                self.distance,
            );
            return true;
        }
        let scene = scene_manager.scene().unwrap();
        let target = Vec3::add(
            &scene.camera().transform().position(),
            &Vec3::new(0., 0., -1.),
        );
        {
            let mut c = scene.camera_mut();
            c.transform_mut()
                .look_at(&target)
                .set_position(&self.position)
                .rotate_axis_angle_local(&Vec3::UP, -self.y_rot)
                .rotate_axis_angle_local(&Vec3::new(1., 0., 0.), self.x_rot);
        };

        return true;
    }
}

impl SceCommandCameraSet {
    pub fn new(
        y_rot: f32,
        x_rot: f32,
        distance: f32,
        position_x: f32,
        position_y: f32,
        position_z: f32,
    ) -> Self {
        Self {
            y_rot: y_rot.to_radians(),
            x_rot: x_rot.to_radians(),
            distance,
            position: Vec3::new(position_x, position_y, position_z),
        }
    }
}
