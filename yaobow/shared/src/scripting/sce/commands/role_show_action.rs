use crate::{
    openpal3::{
        combat::{FieldWeaponContext, show_field_weapon},
        comdef::IRoleController,
        directors::SceneManagerExtensions,
        scene::{RoleAnimationRepeatMode, RoleController, RoleState},
    },
    scripting::sce::{SceCommand, SceState},
};

use crosscom::ComRc;
use radiance::comdef::{IEntity, ISceneManager};
use radiance::radiance::UiManager;

use super::ScalarOperand;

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
                    let role = owner.inner::<RoleController>();
                    role.play_script_action(&self.action_name, self.repeat_mode);
                    if let Some(scene) = scene_manager.scene()
                        && let Err(error) = show_field_weapon(
                            state.asset_mgr(),
                            &scene,
                            entity,
                            role,
                            &state.global_state().persistent_state(),
                            FieldWeaponContext::Adventure,
                        )
                    {
                        log::warn!(
                            "SCE: Cannot show weapon for {}: {error:#}",
                            self.action_name
                        );
                    }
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
        _ui: &UiManager,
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

#[derive(Debug, Clone)]
pub(crate) struct SceCommandRoleWeaponAction {
    repeat: ScalarOperand,
    role: ScalarOperand,
    native: RoleActionWait,
}

impl SceCommandRoleWeaponAction {
    pub(crate) fn new(repeat: ScalarOperand, role: ScalarOperand) -> Self {
        Self {
            repeat,
            role,
            native: RoleActionWait::default(),
        }
    }

    fn start(&mut self, entity: ComRc<IEntity>, subtype: u8, repeat: i32) {
        let Some(owner) = RoleController::get_role_controller(entity.clone()) else {
            return;
        };
        let clip = match subtype {
            1 | 3 | 5 | 7 | 8 => Some("z01"),
            2 | 4 | 6 | 9 | 10 => Some("z02"),
            _ => None,
        };
        if let Some(clip) = clip {
            entity.set_visible(true);
            owner
                .inner::<RoleController>()
                .play_script_action(clip, repeat);
        }
        // Retail registers the wait even when the subtype did not select a clip.
        if RoleController::script_action_waits(repeat) {
            self.native.attach(owner);
        }
    }
}

impl SceCommand for SceCommandRoleWeaponAction {
    fn initialize(&mut self, scene_manager: ComRc<ISceneManager>, state: &mut SceState) {
        let persistent = state.global_state().persistent_state();
        let scalar = |operand| match operand {
            ScalarOperand::Literal(value) => Some(value),
            ScalarOperand::Variable(var) if var < 0 => persistent.get_global(var),
            ScalarOperand::Variable(var) => state.context().get_local(var),
        };
        let (Some(repeat), Some(role)) = (scalar(self.repeat), scalar(self.role)) else {
            log::warn!("SCE 166: unresolved weapon-action operands: {self:?}");
            return;
        };
        if repeat == 0 {
            return;
        }
        let Some(weapon) = persistent
            .stats()
            .character(role)
            .and_then(|character| character.equipment()[5])
        else {
            return;
        };
        let data = state.asset_mgr().stats_data();
        let Some(weapon) = data.item(weapon) else {
            log::warn!("SCE 166: unknown equipped weapon {weapon} for role {role}");
            return;
        };
        if let Some(entity) = scene_manager.get_resolved_role(state, role) {
            self.start(entity, weapon.subtype, repeat);
        }
    }

    fn update(&mut self, _: ComRc<ISceneManager>, _: &UiManager, _: &mut SceState, _: f32) -> bool {
        self.native.poll()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use radiance::comdef::IComponentImpl;

    #[test]
    fn pal3a_opcode_166_selects_weapon_clip_and_waits_for_the_requested_repeats() {
        let (entity, owner) = crate::openpal3::scene::blink_melee_fixture();
        let role = owner.inner::<RoleController>();
        let command = || {
            SceCommandRoleWeaponAction::new(ScalarOperand::Literal(2), ScalarOperand::Literal(0))
        };
        let mut finite = command();
        finite.start(entity.clone(), 1, 2);
        assert_eq!(role.active_animation_name(), "z01");
        assert!(!finite.native.poll());
        role.on_updating(10.);
        assert!(!finite.native.poll());
        role.on_updating(10.);
        assert!(finite.native.poll());

        let mut looping = command();
        looping.start(entity.clone(), 10, -1);
        assert_eq!(role.active_animation_name(), "z02");
        assert!(looping.native.poll());

        let mut unknown_subtype = command();
        unknown_subtype.start(entity, 0, 1);
        assert_eq!(role.active_animation_name(), "z02");
        assert!(!unknown_subtype.native.poll());
        assert!(unknown_subtype.native.poll());
    }

    #[test]
    #[ignore = "requires PAL3A_ASSET_PATH"]
    fn shipped_pal3a_opcode_166_plays_role_zero_default_weapon_clip() {
        use crate::openpal3::{asset_manager::AssetManager, scene, states::stats::StatsState};
        use std::rc::Rc;

        let assets = Rc::new(AssetManager::new_for_game(
            scene::alpha_test_factory(),
            Rc::new(packfs::init_virtual_fs(
                std::env::var("PAL3A_ASSET_PATH").unwrap(),
                None,
            )),
            crate::GameType::PAL3A,
        ));
        let stats = StatsState::new_for_game(crate::GameType::PAL3A);
        let weapon = stats.character(0).unwrap().equipment()[5].unwrap();
        let subtype = assets.stats_data().item(weapon).unwrap().subtype;
        let entity = assets
            .load_role("101", "c01", "ROLE_0".into(), true)
            .unwrap();
        let owner = RoleController::get_role_controller(entity.clone()).unwrap();
        let role = owner.inner::<RoleController>();
        role.set_active(true);
        role.set_auto_play_idle(false);
        let mut command =
            SceCommandRoleWeaponAction::new(ScalarOperand::Literal(2), ScalarOperand::Literal(0));
        command.start(entity, subtype, 2);
        assert_eq!(role.active_animation_name(), "z01");
        assert!(!command.native.poll());
        role.on_updating(10.);
        assert!(!command.native.poll());
        role.on_updating(10.);
        assert!(command.native.poll());
    }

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
