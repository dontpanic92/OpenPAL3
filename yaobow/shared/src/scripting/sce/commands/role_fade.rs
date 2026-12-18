use crate::{
    openpal3::{comdef::IRoleController, directors::SceneManagerExtensions, scene::RoleController},
    scripting::sce::{SceCommand, SceState},
};
use crosscom::ComRc;
use imgui::Ui;
use radiance::comdef::ISceneManager;

#[derive(Clone)]
pub struct SceCommandRoleFade {
    role_id: i32,
    role: Option<ComRc<IRoleController>>,
    fade_in: bool,
    elapsed: Option<f32>,
}

impl std::fmt::Debug for SceCommandRoleFade {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SceCommandRoleFade")
            .field("role_id", &self.role_id)
            .field("fade_in", &self.fade_in)
            .finish()
    }
}

impl SceCommandRoleFade {
    pub fn new(role_id: i32, fade_in: bool) -> Self {
        Self {
            role_id,
            role: None,
            fade_in,
            elapsed: None,
        }
    }

    fn opacity(&self, elapsed: f32) -> Option<f32> {
        let t = (elapsed / 5.).clamp(0., 1.);
        let fade_in = (1. - (t * std::f32::consts::PI).cos()) * 0.5;
        if self.fade_in {
            (t < 1.).then_some(fade_in)
        } else {
            Some(1. - fade_in)
        }
    }
}

impl SceCommand for SceCommandRoleFade {
    fn initialize(&mut self, manager: ComRc<ISceneManager>, state: &mut SceState) {
        self.role = manager
            .get_resolved_role(state, self.role_id)
            .and_then(RoleController::get_role_controller);
        if self.fade_in
            && let Some(role) = &self.role
        {
            role.inner::<RoleController>().set_model_alpha(Some(0.));
        }
    }

    fn update(
        &mut self,
        _: ComRc<ISceneManager>,
        _: &Ui,
        state: &mut SceState,
        delta_sec: f32,
    ) -> bool {
        let Some(role) = &self.role else {
            return true;
        };
        let elapsed = if state.fast_forward() {
            5.
        } else if let Some(elapsed) = self.elapsed {
            elapsed + delta_sec
        } else {
            // The VM calls update on issue; the native task first ticks next frame.
            self.elapsed = Some(0.);
            return false;
        };
        self.elapsed = Some(elapsed);
        role.inner::<RoleController>()
            .set_model_alpha(self.opacity(elapsed));
        elapsed >= 5.
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn role_fades_use_cosine_opacity_and_restore_default_blend_only_at_full_opacity() {
        let mut fade = SceCommandRoleFade::new(0, true);
        assert_eq!(fade.opacity(0.), Some(0.));
        let quarter = fade.opacity(1.25).unwrap();
        assert!((quarter - 0.1464466).abs() < 1e-6);
        fade.fade_in = false;
        assert!((fade.opacity(1.25).unwrap() + quarter - 1.).abs() < 1e-6);
        assert_eq!(fade.opacity(5.), Some(0.));
        fade.fade_in = true;
        assert_eq!(fade.opacity(5.), None);
    }
}
