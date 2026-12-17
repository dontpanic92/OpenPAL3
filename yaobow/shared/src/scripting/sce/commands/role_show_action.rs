use crate::{
    openpal3::{
        comdef::IRoleController,
        directors::SceneManagerExtensions,
        scene::{RoleAnimationRepeatMode, RoleController, RoleState},
    },
    scripting::sce::{SceCommand, SceState},
};

use crosscom::ComRc;
use imgui::Ui;
use radiance::comdef::ISceneManager;

#[derive(Clone, Default)]
pub(super) struct RoleActionWait {
    owner: Option<ComRc<IRoleController>>,
    issued: bool,
}

impl std::fmt::Debug for RoleActionWait {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RoleActionWait")
            .field("attached", &self.owner.is_some())
            .finish()
    }
}

impl RoleActionWait {
    pub fn attach(&mut self, owner: ComRc<IRoleController>) {
        self.owner = Some(owner);
        self.issued = false;
    }

    pub fn owner(&self) -> Option<&ComRc<IRoleController>> {
        self.owner.as_ref()
    }

    pub fn poll(&mut self) -> bool {
        let Some(owner) = self.owner.as_ref() else {
            return true;
        };
        if !self.issued {
            self.issued = true;
            return false;
        }
        !owner.inner::<RoleController>().script_task_active()
    }
}

#[derive(Debug, Clone)]
pub struct SceCommandRoleShowAction {
    role_id: i32,
    action_name: String,
    repeat_mode: i32,
    native: RoleActionWait,
}

impl SceCommand for SceCommandRoleShowAction {
    fn initialize(&mut self, scene_manager: ComRc<ISceneManager>, state: &mut SceState) {
        if state.asset_mgr().game().is_pal3_family() {
            if self.repeat_mode == 0 {
                return;
            }
            if let Some(entity) = scene_manager.get_resolved_role(state, self.role_id) {
                if let Some(owner) = RoleController::get_role_controller(entity.clone()) {
                    entity.set_visible(true);
                    owner
                        .inner::<RoleController>()
                        .play_script_action(&self.action_name, self.repeat_mode);
                    if RoleController::script_action_waits(self.repeat_mode) {
                        self.native.attach(owner);
                    }
                }
            }
            return;
        }
        let repeat = match self.repeat_mode {
            r if r > 0 => RoleAnimationRepeatMode::Repeat(r),
            -1 => RoleAnimationRepeatMode::Loop,
            -2 => RoleAnimationRepeatMode::Hold,
            _ => RoleAnimationRepeatMode::Repeat(1),
        };

        let _ = scene_manager.resolve_role_mut_do(state, self.role_id, |_, r| {
            r.set_active(true);
            r.play_anim(&self.action_name, repeat);
        });
    }

    fn update(
        &mut self,
        scene_manager: ComRc<ISceneManager>,
        _ui: &Ui,
        state: &mut SceState,
        _delta_sec: f32,
    ) -> bool {
        if state.asset_mgr().game().is_pal3_family() {
            return self.native.poll();
        }
        // A looping action (`-1`) never ends — it wraps continuously instead of
        // signalling `AnimationFinished` each cycle — so the script must not
        // block on it. Treat it as fire-and-forget and advance immediately.
        if self.repeat_mode == -1 {
            return true;
        }

        scene_manager
            .resolve_role_do(state, self.role_id, |_, r| {
                let s = r.state();
                s == RoleState::Idle
                    || s == RoleState::AnimationFinished
                    || s == RoleState::AnimationHolding
            })
            .unwrap()
    }
}

impl SceCommandRoleShowAction {
    pub fn new(role_id: i32, action_name: String, repeat_mode: i32) -> Self {
        Self {
            role_id,
            action_name,
            repeat_mode,
            native: RoleActionWait::default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use radiance::comdef::IComponentImpl;

    #[test]
    fn borrowed_role_waits_capture_the_owner_and_polling_or_dropping_does_not_tick_or_cancel_it() {
        let (owner, _) = crate::openpal3::scene::role_action_fixture();
        let (other, _) = crate::openpal3::scene::role_action_fixture();
        let role = owner.inner::<RoleController>();
        role.play_script_action("attack", 2);
        let mut wait = RoleActionWait::default();
        let mut alias = RoleActionWait::default();
        wait.attach(owner.clone());
        alias.attach(owner.clone());
        assert!(!wait.poll());
        assert!(!alias.poll());
        other
            .inner::<RoleController>()
            .play_script_action("attack", 1);
        other.inner::<RoleController>().on_updating(10.);
        for _ in 0..10 {
            assert!(!wait.poll());
        }
        drop(wait);
        assert!(role.script_task_active());
        role.on_updating(1.);
        assert!(!alias.poll());
        role.play_script_action("attack", -1);
        assert!(alias.poll());
        assert!(RoleActionWait::default().poll());

        role.end_script_action();
        let mut end = RoleActionWait::default();
        end.attach(owner.clone());
        assert!(!end.poll());
        assert!(end.poll());
        role.play_script_action("attack", 1);
        let mut wait = RoleActionWait::default();
        wait.attach(owner.clone());
        assert!(!wait.poll());
        role.set_active(false);
        assert!(wait.poll());
    }
}
