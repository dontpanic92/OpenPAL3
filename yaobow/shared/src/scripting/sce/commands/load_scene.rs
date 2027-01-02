use crate::{
    openpal3::{directors::SceneManagerExtensions, scene::RoleController},
    scripting::sce::{SceCommand, SceState},
};
use crosscom::ComRc;
use radiance::comdef::{IEntityExt, ISceneManager};
use radiance::radiance::UiManager;
use std::rc::Rc;

#[derive(Debug, Clone)]
pub struct SceCommandLoadScene {
    name: String,
    sub_name: String,
    painted: bool,
    started: bool,
    cpk_changed: bool,
    camera_follow_disabled: bool,
    previous_camera_direction: Option<(f32, f32)>,
}

impl SceCommand for SceCommandLoadScene {
    fn blocks_script(&self) -> bool {
        true
    }

    fn loads_scene(&self) -> bool {
        true
    }

    fn update(
        &mut self,
        scene_manager: ComRc<ISceneManager>,
        _ui: &UiManager,
        state: &mut SceState,
        delta_sec: f32,
    ) -> bool {
        let staged = state.asset_mgr().game().is_pal3_family();
        if staged && !self.painted {
            self.painted = true;
            state.render_loading(0., 0.);
            return false;
        }
        if !self.started {
            let last_scene = scene_manager.scn_scene();
            if let Some(scene) = &last_scene {
                let scene = scene.inner::<crate::openpal3::scene::ScnScene>();
                if state.asset_mgr().game() == crate::GameType::PAL3A {
                    // The preset reads the old horizontal override and leaves follow alone.
                    self.camera_follow_disabled = !scene.camera_following();
                    self.previous_camera_direction = scene.camera_horizontal_direction();
                }
                let mut persistent = state.global_state_mut().persistent_state_mut();
                scene.snapshot_mechanisms(&mut persistent);
                scene.snapshot_monster_presence(&mut persistent);
            }
            self.cpk_changed = last_scene
                .and_then(|s| {
                    Some(s.inner::<crate::openpal3::scene::ScnScene>().name() != &self.name)
                })
                .or(Some(true))
                .unwrap();

            scene_manager.pop_scene();
            let scene = state.asset_mgr().load_adventure_scn(
                &self.name,
                &self.sub_name,
                staged,
                state.global_state().persistent_state().q01_unlocked(),
            );
            scene_manager.push_scene(scene);
            self.started = true;
            if staged {
                state.render_loading(0., 0.);
                return false;
            }
        }
        if staged {
            let progress = scene_manager
                .scn_scene()
                .unwrap()
                .inner::<crate::openpal3::scene::ScnScene>()
                .advance_loading();
            state.render_loading(progress, delta_sec);
            if progress < 1. {
                return false;
            }
            state.apply_pal3_fog(&scene_manager);
        }
        if let Some(scene) = scene_manager.scn_scene() {
            let excluded = state.take_objects_not_to_restore();
            let scene = scene.inner::<crate::openpal3::scene::ScnScene>();
            let persistent = state.global_state().persistent_state();
            scene.restore_mechanisms_excluding(&persistent, &excluded);
            scene.restore_monster_presence(&persistent);
        }
        let e = scene_manager.get_resolved_role(state, -1).unwrap();
        let r = RoleController::get_role_controller(e.clone()).unwrap();
        r.inner::<RoleController>().set_active(true);

        state
            .global_state_mut()
            .persistent_state_mut()
            .set_scene_name(self.name.clone(), self.sub_name.clone());
        if let Some(scene) = scene_manager.scn_scene() {
            let scene = scene.inner::<crate::openpal3::scene::ScnScene>();
            if let Some(mode) = state.global_state().persistent_state().hy_mode() {
                scene.apply_hy_mode(mode, state.global_state().persistent_state().hy_work());
            }
            scene.bind_role_presence(&mut state.global_state_mut().persistent_state_mut());
            if staged {
                scene.initialize_scene_camera(
                    e.transform().borrow().position(),
                    !self.camera_follow_disabled,
                    self.previous_camera_direction,
                );
            }
        }
        if self.cpk_changed
            || (staged && !state.context().sce_name().eq_ignore_ascii_case(&self.name))
        {
            let sce = Rc::new(state.asset_mgr().load_sce(&self.name));
            state.context_mut().set_sce(sce, self.name.clone());
        }
        if self.cpk_changed {
            state.global_state_mut().bgm_source().stop();
            state.global_state_mut().play_default_bgm();
        }

        state.try_call_proc_by_name(&format!("_{}_{}", self.name, self.sub_name));

        true
    }
}

impl SceCommandLoadScene {
    pub fn new(name: String, sub_name: String) -> Self {
        Self {
            name,
            sub_name,
            painted: false,
            started: false,
            cpk_changed: false,
            camera_follow_disabled: false,
            previous_camera_direction: None,
        }
    }
}
