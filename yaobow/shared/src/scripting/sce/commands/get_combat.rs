use crate::{
    openpal3::states::persistent_state::PersistentState,
    scripting::sce::{SceCommand, SceState, vm::SceProcContext},
};
use crosscom::ComRc;
use imgui::Ui;
use radiance::comdef::ISceneManager;

use super::ScalarOperand;

#[derive(Debug, Clone)]
pub struct SceCommandGetCombat {
    destination: ScalarOperand,
}

impl SceCommand for SceCommandGetCombat {
    fn update(
        &mut self,
        _scene_manager: ComRc<ISceneManager>,
        _ui: &Ui,
        state: &mut SceState,
        _delta_sec: f32,
    ) -> bool {
        let result = state.global_state().story_battle().last_result();
        self.apply(
            result,
            state.context.try_current_proc_context_mut(),
            &mut state.global_state.persistent_state_mut(),
        );
        true
    }
}

impl SceCommandGetCombat {
    pub fn new(var: i16) -> Self {
        Self::from_operand(ScalarOperand::Variable(var))
    }

    pub(crate) fn from_operand(destination: ScalarOperand) -> Self {
        Self { destination }
    }

    fn apply(
        &self,
        result: bool,
        local: Option<&mut SceProcContext>,
        persistent: &mut PersistentState,
    ) {
        if let ScalarOperand::Variable(var) = self.destination {
            if var < 0 {
                persistent.set_global(var, i32::from(result));
            } else if let Some(local) = local {
                local.set_local(var, i32::from(result));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::openpal3::{
        combat::lifecycle::StoryBattleLifecycle,
        loaders::sce_loader::{SceFile, SceProc, SceProcHeader},
    };
    use std::{collections::HashMap, rc::Rc};

    #[test]
    fn get_combat_defaults_false_and_writes_only_variable_destinations() {
        let sce = Rc::new(SceFile {
            proc_num: 1,
            proc_headers: vec![SceProcHeader {
                id: 1,
                offset: 0,
                name: "combat".into(),
            }],
            procs: HashMap::from([(
                1,
                SceProc {
                    id: 1,
                    name: "combat".into(),
                    local_vars: vec![],
                    inst: vec![],
                },
            )]),
        });
        let mut context = SceProcContext::new_from_id(sce, 1);
        let mut persistent = PersistentState::new("OpenPAL3".into());
        let lifecycle = StoryBattleLifecycle::default();
        assert_eq!(lifecycle.script_result(), None);
        assert!(!lifecycle.last_result());
        persistent.set_global(-1, 7);
        SceCommandGetCombat::new(-1)
            .apply(lifecycle.last_result(), Some(&mut context), &mut persistent);
        assert_eq!(persistent.get_global(-1), Some(0));
        SceCommandGetCombat::new(2).apply(true, Some(&mut context), &mut persistent);
        assert_eq!(context.get_local(2), Some(1));
        SceCommandGetCombat::from_operand(ScalarOperand::Literal(2))
            .apply(false, Some(&mut context), &mut persistent);
        assert_eq!(context.get_local(2), Some(1));
    }
}
