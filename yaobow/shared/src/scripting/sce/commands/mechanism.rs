use crate::{
    openpal3::{
        directors::SceneManagerExtensions, scene::ScnScene,
        states::persistent_state::PersistentState,
    },
    scripting::sce::{SceCommand, SceState, vm::SceProcContext},
};
use crosscom::ComRc;
use radiance::comdef::ISceneManager;
use radiance::radiance::UiManager;

use super::ScalarOperand;

#[derive(Debug, Clone)]
pub struct SceCommandTrigger {
    id: i32,
}

impl SceCommandTrigger {
    pub fn new(id: i32) -> Self {
        Self { id }
    }
}

impl SceCommand for SceCommandTrigger {
    fn update(
        &mut self,
        scene_manager: ComRc<ISceneManager>,
        _ui: &UiManager,
        state: &mut SceState,
        _delta_sec: f32,
    ) -> bool {
        if let Some(scene) = scene_manager.scn_scene() {
            let scene = scene.inner::<ScnScene>();
            scene.trigger_mechanism(self.id as u16);
            scene.snapshot_mechanisms(&mut state.global_state_mut().persistent_state_mut());
            for proc_id in scene.take_mechanism_procs() {
                state.call_proc(proc_id);
            }
        }
        true
    }
}

#[derive(Debug, Clone)]
pub struct SceCommandGetSwitch {
    sub_scene: String,
    id: i32,
    var: i16,
}

impl SceCommandGetSwitch {
    pub fn new(sub_scene: String, id: i32, var: i16) -> Self {
        Self { sub_scene, id, var }
    }
}

impl SceCommand for SceCommandGetSwitch {
    fn update(
        &mut self,
        scene_manager: ComRc<ISceneManager>,
        _ui: &UiManager,
        state: &mut SceState,
        _delta_sec: f32,
    ) -> bool {
        let switched = scene_manager
            .scn_scene()
            .map(|scene| {
                let scene = scene.inner::<ScnScene>();
                if scene.sub_name().eq_ignore_ascii_case(&self.sub_scene) {
                    scene.switch_state(self.id as u16)
                } else {
                    state
                        .global_state()
                        .persistent_state()
                        .mechanism_states(scene.name(), &self.sub_scene)
                        .and_then(|states| states.get(&(self.id as u16)))
                        .map(|s| s.switched)
                        .unwrap_or(0)
                }
            })
            .unwrap_or(0);
        state
            .context_mut()
            .current_proc_context_mut()
            .set_local(self.var, switched as i32);
        true
    }
}

#[derive(Debug, Clone)]
pub(crate) struct SceCommandGetSavedObjectStatus {
    pub destination: i16,
    pub object: ScalarOperand,
    pub sub_scene: String,
}

impl SceCommandGetSavedObjectStatus {
    pub(in crate::scripting::sce) fn apply(
        &self,
        scene: &str,
        local: &mut SceProcContext,
        persistent: &mut PersistentState,
    ) {
        let id = match self.object {
            ScalarOperand::Literal(id) => Some(id),
            ScalarOperand::Variable(var) if var < 0 => persistent.get_global(var),
            ScalarOperand::Variable(var) => local.get_local(var),
        };
        let Some(id) = id else {
            log::warn!("SCE 163: unresolved object operand {:?}", self.object);
            return;
        };
        let Some(status) = u8::try_from(id).ok().and_then(|id| {
            persistent
                .mechanism_states(scene, &self.sub_scene)?
                .get(&u16::from(id))?
                .pal3a_saved_object_status
        }) else {
            return;
        };
        if self.destination < 0 {
            persistent.set_global(self.destination, i32::from(status));
        } else {
            local.set_local(self.destination, i32::from(status));
        }
    }
}

impl SceCommand for SceCommandGetSavedObjectStatus {
    fn update(
        &mut self,
        scene_manager: ComRc<ISceneManager>,
        _: &UiManager,
        state: &mut SceState,
        _: f32,
    ) -> bool {
        if let Some(scene) = scene_manager.scn_scene() {
            if let Some(local) = state.context.try_current_proc_context_mut() {
                self.apply(
                    scene.inner::<ScnScene>().name(),
                    local,
                    &mut state.global_state.persistent_state_mut(),
                );
            } else {
                log::warn!("SCE 163: no active procedure");
            }
        }
        true
    }
}
