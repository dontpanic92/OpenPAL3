use crate::{
    GameType,
    openpal3::{comdef::IScnSceneComponent, directors::SceneManagerExtensions, scene::ScnScene},
    scripting::sce::{SceCommand, SceState},
};
use crosscom::ComRc;
use imgui::Ui;
use radiance::{
    comdef::{IEntityExt, ISceneManager},
    math::Vec3,
};

pub(super) fn camera_scene(
    manager: &ComRc<ISceneManager>,
    state: &SceState,
) -> Option<(ComRc<IScnSceneComponent>, Vec3)> {
    if state.asset_mgr().game() != GameType::PAL3 {
        return None;
    }
    let scene = manager.scn_scene()?;
    let position = manager
        .get_resolved_role(state, -1)
        .map_or(Vec3::new_zeros(), |role| {
            role.transform().borrow().position()
        });
    Some((scene, position))
}

#[derive(Debug, Clone)]
pub enum SceCommandCameraControl {
    Push,
    Pop,
    Follow(bool),
    FocusRole(i32),
    FocusPoint(Vec3),
    FocusObject(i32),
}

impl SceCommandCameraControl {
    pub fn new(follow: i32) -> Self {
        Self::Follow(follow != 0)
    }
}

impl SceCommand for SceCommandCameraControl {
    fn update(
        &mut self,
        scene_manager: ComRc<ISceneManager>,
        _ui: &Ui,
        state: &mut SceState,
        _delta_sec: f32,
    ) -> bool {
        let Some((scene, position)) = camera_scene(&scene_manager, state) else {
            return true;
        };
        let scene = scene.inner::<ScnScene>();
        match *self {
            Self::Push => state.pal3_camera_stack.push(scene.camera_pose(position)),
            Self::Pop => {
                if let Some(pose) = state.pal3_camera_stack.pop() {
                    scene.restore_camera_pose(position, pose);
                }
            }
            Self::Follow(enabled) => scene.set_camera_following(position, enabled),
            Self::FocusRole(id) => {
                let entity = scene_manager.get_resolved_role(state, i32::from(id as i16));
                scene.focus_camera_role(position, entity);
            }
            Self::FocusPoint(point) => scene.focus_camera_point(position, point),
            Self::FocusObject(id) => scene.focus_camera_object(position, id as u16),
        }
        true
    }
}
