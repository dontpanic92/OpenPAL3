use crate::{
    openpal3::{directors::SceneManagerExtensions, scene::RoleController},
    scripting::sce::{SceCommand, SceState},
};
use crosscom::ComRc;
use radiance::comdef::ISceneManager;
use radiance::radiance::UiManager;

#[derive(Clone, Debug)]
pub(crate) struct SceCommandLoadAct {
    role: i32,
    action: String,
}

impl SceCommandLoadAct {
    pub(crate) fn new(role: i32, action: String) -> Self {
        Self { role, action }
    }

    fn role_id(&self) -> i32 {
        let role = self.role as u16;
        if role == u16::MAX {
            -1
        } else {
            i32::from(role)
        }
    }

    pub(crate) fn prepare(role: &RoleController, action: &str) -> bool {
        role.prepare_anim(action)
    }
}

impl SceCommand for SceCommandLoadAct {
    fn update(
        &mut self,
        manager: ComRc<ISceneManager>,
        _ui: &UiManager,
        state: &mut SceState,
        _delta: f32,
    ) -> bool {
        if !state.asset_mgr().game().is_pal3_family() {
            return true;
        }
        let role = self.role_id();
        if let Some(entity) = manager.get_resolved_role(state, role)
            && let Some(owner) = RoleController::get_role_controller(entity)
        {
            if !Self::prepare(owner.inner::<RoleController>(), &self.action) {
                log::warn!(
                    "PAL3 LoadAct: role {role} could not prepare {}",
                    self.action
                );
            }
        } else {
            log::warn!("PAL3 LoadAct: role {role} unavailable");
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn load_act_resolves_native_word_role_ids_including_controlled_role() {
        for (raw, resolved) in [(-1, -1), (65535, -1), (0, 0), (9, 9), (10, 10), (257, 257)] {
            assert_eq!(
                SceCommandLoadAct::new(raw, "z04".into()).role_id(),
                resolved
            );
        }
    }
}
