use crate::{
    openpal3::{comdef::IRoleController, directors::SceneManagerExtensions, scene::RoleController},
    scripting::sce::{SceCommand, SceState},
};
use crosscom::ComRc;
use radiance::comdef::ISceneManager;
use radiance::radiance::UiManager;

use super::ScalarOperand;

#[derive(Debug, Clone)]
pub(crate) struct SceCommandNpcOpacity {
    pub opacity: ScalarOperand,
    pub role: ScalarOperand,
}

impl SceCommandNpcOpacity {
    fn resolve(
        &self,
        mut reference: impl FnMut(i16, u8) -> Option<(i32, bool)>,
    ) -> Option<(u8, Option<f32>)> {
        let mut scalar = |operand, kind| match operand {
            ScalarOperand::Literal(value) => Some((value, true)),
            ScalarOperand::Variable(var) => reference(var, kind),
        };
        let (role, role_type_matches) = scalar(self.role, 1)?;
        let (opacity, opacity_type_matches) = scalar(self.opacity, 2)?;
        // The native handler rejects only when both tags fail their checks.
        if !role_type_matches && !opacity_type_matches {
            return None;
        }
        let role = u8::try_from(role).ok()?;
        let opacity = f32::from_bits(opacity as u32);
        if opacity >= 1. {
            Some((role, None))
        } else if opacity.is_finite() {
            Some((role, Some(opacity)))
        } else {
            None
        }
    }
}

impl SceCommand for SceCommandNpcOpacity {
    fn update(
        &mut self,
        manager: ComRc<ISceneManager>,
        _ui: &UiManager,
        state: &mut SceState,
        _delta: f32,
    ) -> bool {
        let persistent = state.global_state().persistent_state();
        let Some((id, opacity)) = self.resolve(|var, kind| {
            if var < 0 {
                persistent.get_global(var).map(|value| (value, true))
            } else {
                state
                    .context()
                    .get_local(var)
                    .map(|value| (value, state.context().get_typed_local(var, kind).is_some()))
            }
        }) else {
            log::warn!("SCE 184: invalid NPC opacity operands: {self:?}");
            return true;
        };
        let Some(controller) = manager
            .scn_scene()
            .and_then(|scene| {
                scene
                    .inner::<crate::openpal3::scene::ScnScene>()
                    .get_scene_npc(id)
            })
            .and_then(RoleController::get_role_controller)
        else {
            log::warn!("SCE 184: no loaded scene NPC {id}");
            return true;
        };
        if !controller
            .inner::<RoleController>()
            .set_model_alpha(opacity)
        {
            log::warn!("SCE 184: NPC {id} rejected model opacity {opacity:?}");
        }
        true
    }
}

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
        _: &UiManager,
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
    fn pal3a_opcode_184_accepts_one_matching_tag_and_resets_at_full_opacity() {
        let command = SceCommandNpcOpacity {
            opacity: ScalarOperand::Variable(2),
            role: ScalarOperand::Variable(3),
        };
        let resolve = |role, opacity: f32, role_matches, opacity_matches| {
            command.resolve(|var, _| {
                Some(if var == 3 {
                    (role, role_matches)
                } else {
                    (opacity.to_bits() as i32, opacity_matches)
                })
            })
        };
        assert_eq!(resolve(28, 0.5, false, true), Some((28, Some(0.5))));
        assert_eq!(resolve(28, -0.25, true, false), Some((28, Some(-0.25))));
        assert_eq!(resolve(28, 1., true, true), Some((28, None)));
        assert_eq!(resolve(28, 2., true, true), Some((28, None)));
        assert_eq!(resolve(28, 0.5, false, false), None);
        assert_eq!(resolve(-1, 0.5, true, true), None);
        assert_eq!(resolve(0x101c, 0.5, true, true), None);
    }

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
