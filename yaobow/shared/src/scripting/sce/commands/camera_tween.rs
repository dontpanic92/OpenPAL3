use super::ScalarOperand;
use super::camera_control::camera_scene;
use crate::{
    openpal3::scene::{CameraTweenTarget, ScnScene},
    scripting::sce::{SceCommand, SceState},
};
use crosscom::ComRc;
use radiance::comdef::ISceneManager;
use radiance::radiance::UiManager;

#[derive(Clone, Debug)]
pub(crate) struct SceCommandCameraTween {
    target: CameraTweenTarget,
    duration: f32,
    easing: i32,
    issued: bool,
    pal3a_wait: Option<bool>,
}

impl SceCommandCameraTween {
    pub(crate) fn new(target: CameraTweenTarget, duration: f32, easing: i32) -> Self {
        Self {
            target,
            duration,
            easing,
            issued: false,
            pal3a_wait: None,
        }
    }

    pub(crate) fn with_pal3a_wait(mut self, wait: Option<bool>) -> Self {
        self.pal3a_wait = wait;
        self
    }
}

impl SceCommand for SceCommandCameraTween {
    fn update(
        &mut self,
        scene_manager: ComRc<ISceneManager>,
        _ui: &UiManager,
        state: &mut SceState,
        delta_sec: f32,
    ) -> bool {
        let Some((scene, player)) = camera_scene(&scene_manager, state) else {
            return true;
        };
        if !self.issued {
            scene.inner::<ScnScene>().start_camera_tween(
                player,
                self.target,
                self.duration,
                self.easing,
            );
            if let Some(wait) = self.pal3a_wait {
                state.context_mut().register_pal3a_camera_task(scene, wait);
                return true;
            }

            self.issued = true;
            return false;
        }
        let delta = if state.fast_forward() {
            f32::INFINITY
        } else {
            delta_sec
        };
        !scene.inner::<ScnScene>().step_camera_tween(delta)
    }
}

#[derive(Clone, Debug)]
pub(crate) struct SceCommandCameraWagAndZoom(pub [ScalarOperand; 6]);

impl SceCommand for SceCommandCameraWagAndZoom {
    fn update(
        &mut self,
        scene_manager: ComRc<ISceneManager>,
        ui: &UiManager,
        state: &mut SceState,
        delta_sec: f32,
    ) -> bool {
        let args = {
            let persistent = state.global_state().persistent_state();
            self.0.map(|operand| match operand {
                ScalarOperand::Literal(value) => Some(value),
                ScalarOperand::Variable(var) if var < 0 => persistent.get_global(var),
                ScalarOperand::Variable(var) => state.context().get_local(var),
            })
        };
        let [
            Some(wait),
            Some(easing),
            Some(duration),
            Some(distance),
            Some(pitch),
            Some(yaw),
        ] = args
        else {
            log::warn!("SCE: unresolved camera rotation/zoom operands: {self:?}");
            return true;
        };
        let float = |value| f32::from_bits(value as u32);
        SceCommandCameraTween::new(
            CameraTweenTarget::WagAndZoom {
                yaw: float(yaw).to_radians(),
                pitch: float(pitch).to_radians(),
                distance: float(distance),
            },
            float(duration),
            easing,
        )
        .with_pal3a_wait(Some(wait > 0))
        .update(scene_manager, ui, state, delta_sec)
    }
}
