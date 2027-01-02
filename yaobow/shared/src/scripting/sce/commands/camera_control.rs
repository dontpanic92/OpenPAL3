use crate::{
    openpal3::{comdef::IScnSceneComponent, directors::SceneManagerExtensions, scene::ScnScene},
    scripting::sce::{SceCommand, SceState},
};
use crosscom::ComRc;
use radiance::radiance::UiManager;
use radiance::{
    comdef::{IEntityExt, ISceneManager},
    math::Vec3,
};

use super::ScalarOperand;

pub(super) fn camera_scene(
    manager: &ComRc<ISceneManager>,
    state: &SceState,
) -> Option<(ComRc<IScnSceneComponent>, Vec3)> {
    if !state.asset_mgr().game().is_pal3_family() {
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
pub(crate) struct SceCommandCameraDirection(pub [ScalarOperand; 4]);

impl SceCommand for SceCommandCameraDirection {
    fn update(
        &mut self,
        scene_manager: ComRc<ISceneManager>,
        _: &UiManager,
        state: &mut SceState,
        _: f32,
    ) -> bool {
        let Some((scene, position)) = camera_scene(&scene_manager, state) else {
            log::warn!("SCE 181: no field camera to set direction on");
            return true;
        };
        let persistent = state.global_state().persistent_state();
        let args = self.0.map(|operand| {
            let bits = match operand {
                ScalarOperand::Literal(value) => Some(value),
                ScalarOperand::Variable(var) if var < 0 => persistent.get_global(var),
                ScalarOperand::Variable(var) => state.context().get_typed_local(var, 2),
            }?;
            Some(f32::from_bits(bits as u32))
        });
        let [Some(z1), Some(x1), Some(z2), Some(x2)] = args else {
            log::warn!(
                "SCE 181: unresolved or mistyped camera direction operands: {:?}",
                self.0
            );
            return true;
        };
        let (x, z) = (x1 - x2, z1 - z2);
        if x.is_finite() && z.is_finite() {
            scene
                .inner::<ScnScene>()
                .set_camera_horizontal_direction(position, x, z);
        } else {
            log::warn!("SCE 181: non-finite camera direction");
        }
        true
    }
}

#[derive(Debug, Clone)]
pub enum SceCommandCameraControl {
    Push,
    Pop,
    Follow(bool),
    Yaw(f32),
    FocusRole(i32),
    FocusPoint(Vec3),
    FocusObject(i32),
    ClearHorizontalDirection,
    Pal3aFocus {
        point: Option<Vec3>,
        input_enabled: bool,
    },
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
        _ui: &UiManager,
        state: &mut SceState,
        _delta_sec: f32,
    ) -> bool {
        let Some((scene, position)) = camera_scene(&scene_manager, state) else {
            if matches!(self, Self::ClearHorizontalDirection) {
                log::warn!("SCE 198: no field camera to clear direction on");
            }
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
            Self::Yaw(yaw) => scene.set_camera_yaw(position, yaw),
            Self::FocusRole(id) => {
                let entity = scene_manager.get_resolved_role(state, i32::from(id as i16));
                scene.focus_camera_role(position, entity);
            }
            Self::FocusPoint(point) => scene.focus_camera_point(position, point),
            Self::FocusObject(id) => scene.focus_camera_object(position, id as u16),
            Self::ClearHorizontalDirection => scene.clear_camera_horizontal_direction(),
            Self::Pal3aFocus {
                point,
                input_enabled,
            } => {
                if let Some(point) = point {
                    scene.focus_camera_point(position, point);
                } else {
                    scene.focus_camera_role(position, scene_manager.get_resolved_role(state, -1));
                }
                state
                    .global_state_mut()
                    .set_adv_input_enabled(input_enabled);
            }
        }
        true
    }
}
