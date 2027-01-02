use super::ScalarOperand;
use crate::{
    openpal3::states::persistent_state::PersistentState,
    scripting::sce::{SceCommand, SceState, vm::SceProcContext},
};
use crosscom::ComRc;
use radiance::comdef::ISceneManager;
use radiance::radiance::UiManager;

#[derive(Clone, Debug)]
pub(crate) struct SceCommandDist {
    lhs: ScalarOperand,
    rhs: ScalarOperand,
}

impl SceCommandDist {
    pub(crate) fn new(lhs: ScalarOperand, rhs: ScalarOperand) -> Self {
        Self { lhs, rhs }
    }

    fn distance(lhs: i32, rhs: i32) -> i32 {
        // The originals subtract in 32 bits, then negate only a negative result.
        lhs.wrapping_sub(rhs).wrapping_abs()
    }

    fn apply(&self, local: Option<&mut SceProcContext>, persistent: &mut PersistentState) {
        let resolve = |operand| match operand {
            ScalarOperand::Literal(value) => value,
            ScalarOperand::Variable(var) if var < 0 => persistent.get_global(var).unwrap_or(0),
            ScalarOperand::Variable(var) => local
                .as_ref()
                .and_then(|local| local.get_local(var))
                .unwrap_or(0),
        };
        let distance = Self::distance(resolve(self.lhs), resolve(self.rhs));
        match self.lhs {
            ScalarOperand::Variable(var) if var < 0 => persistent.set_global(var, distance),
            ScalarOperand::Variable(var) => {
                if let Some(local) = local {
                    local.set_local(var, distance);
                }
            }
            ScalarOperand::Literal(_) => {}
        }
    }
}

impl SceCommand for SceCommandDist {
    fn update(
        &mut self,
        _manager: ComRc<ISceneManager>,
        _ui: &UiManager,
        state: &mut SceState,
        _delta: f32,
    ) -> bool {
        self.apply(
            state.context.try_current_proc_context_mut(),
            &mut state.global_state.persistent_state_mut(),
        );
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::openpal3::loaders::sce_loader::{SceFile, SceProc, SceProcHeader};
    use std::{collections::HashMap, rc::Rc};

    fn local() -> SceProcContext {
        let sce = Rc::new(SceFile {
            proc_num: 1,
            proc_headers: vec![SceProcHeader {
                id: 1,
                offset: 0,
                name: "dist".into(),
            }],
            procs: HashMap::from([(
                1,
                SceProc {
                    id: 1,
                    name: "dist".into(),
                    local_vars: vec![],
                    inst: vec![],
                },
            )]),
        });
        SceProcContext::new_from_id(sce, 1)
    }

    #[test]
    fn dist_uses_native_signed_subtraction_and_wrapping_absolute_value() {
        assert_eq!(SceCommandDist::distance(7, 3), 4);
        assert_eq!(SceCommandDist::distance(3, 7), 4);
        assert_eq!(SceCommandDist::distance(-3, -7), 4);
        assert_eq!(SceCommandDist::distance(-3, 7), 10);
        assert_eq!(SceCommandDist::distance(0, 0), 0);
        assert_eq!(SceCommandDist::distance(i32::MIN, 0), i32::MIN);
        assert_eq!(SceCommandDist::distance(i32::MAX, -1), i32::MIN);
        assert_eq!(SceCommandDist::distance(i32::MIN, -1), i32::MAX);
        assert_eq!(SceCommandDist::distance(i32::MIN, i32::MIN), 0);
    }

    #[test]
    fn dist_writes_only_variable_destinations_and_resolves_local_and_global_sources() {
        let mut local = local();
        let mut persistent = PersistentState::new("OpenPAL3".into());
        local.set_local(0, 12);
        local.set_local(1, -5);
        persistent.set_global(-1, 20);
        SceCommandDist::new(ScalarOperand::Variable(0), ScalarOperand::Variable(1))
            .apply(Some(&mut local), &mut persistent);
        assert_eq!(local.get_local(0), Some(17));
        assert_eq!(local.get_local(1), Some(-5));
        SceCommandDist::new(ScalarOperand::Variable(-1), ScalarOperand::Variable(0))
            .apply(Some(&mut local), &mut persistent);
        assert_eq!(persistent.get_global(-1), Some(3));
        SceCommandDist::new(ScalarOperand::Variable(1), ScalarOperand::Variable(-1))
            .apply(Some(&mut local), &mut persistent);
        assert_eq!(local.get_local(1), Some(8));
        SceCommandDist::new(ScalarOperand::Literal(99), ScalarOperand::Variable(0))
            .apply(Some(&mut local), &mut persistent);
        assert_eq!(local.get_local(0), Some(17));
        assert_eq!(persistent.get_global(-1), Some(3));
        SceCommandDist::new(ScalarOperand::Variable(0), ScalarOperand::Variable(0))
            .apply(Some(&mut local), &mut persistent);
        assert_eq!(local.get_local(0), Some(0));
    }
}
