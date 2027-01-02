use crate::scripting::sce::{SceCommand, SceState};
use crosscom::ComRc;
use radiance::comdef::ISceneManager;
use radiance::radiance::UiManager;

use crate::openpal3::states::persistent_state::PersistentState;
use crate::scripting::sce::vm::SceProcContext;

use super::ScalarOperand;

#[derive(Debug, Clone, Copy)]
enum AssignmentValue {
    Literal(i32),
    Variable(i16),
}

#[derive(Debug, Clone)]
pub struct SceCommandLet {
    var: i16,
    value: AssignmentValue,
}

impl SceCommand for SceCommandLet {
    fn update(
        &mut self,
        _scene_manager: ComRc<ISceneManager>,
        _ui: &UiManager,
        state: &mut SceState,
        _delta_sec: f32,
    ) -> bool {
        self.apply(
            state.context.try_current_proc_context_mut(),
            &mut state.global_state.persistent_state_mut(),
        );
        true
    }
}

impl SceCommandLet {
    pub fn new(var: i16, value: i32) -> Self {
        Self {
            var,
            value: AssignmentValue::Literal(value),
        }
    }

    pub(crate) fn from_variable(var: i16, source: i16) -> Self {
        Self {
            var,
            value: AssignmentValue::Variable(source),
        }
    }

    fn apply(&self, local: Option<&mut SceProcContext>, persistent: &mut PersistentState) {
        let value = match self.value {
            AssignmentValue::Literal(value) => value,
            AssignmentValue::Variable(var) if var < 0 => persistent.get_global(var).unwrap_or(0),
            AssignmentValue::Variable(var) => local
                .as_ref()
                .and_then(|local| local.get_local(var))
                .unwrap_or(0),
        };
        if self.var >= 0 {
            if let Some(local) = local {
                local.set_local(self.var, value);
            }
        } else {
            persistent.set_global(self.var, value);
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct SceCommandAdd {
    var: i16,
    source: ScalarOperand,
}

impl SceCommandAdd {
    pub(crate) fn new(var: i16, source: ScalarOperand) -> Self {
        Self { var, source }
    }

    fn apply(&self, local: Option<&mut SceProcContext>, persistent: &mut PersistentState) {
        let read_var = |var| {
            if var < 0 {
                Some(persistent.get_global(var).unwrap_or(0))
            } else {
                local.as_ref().and_then(|local| local.get_local(var))
            }
        };
        let source = match self.source {
            ScalarOperand::Literal(value) => Some(value),
            ScalarOperand::Variable(var) => read_var(var),
        };
        let (Some(destination), Some(source)) = (read_var(self.var), source) else {
            log::warn!("SCE Add could not resolve a scalar operand: {self:?}");
            return;
        };
        let value = destination.wrapping_add(source);
        if self.var < 0 {
            persistent.set_global(self.var, value);
        } else if let Some(local) = local {
            local.set_local(self.var, value);
        }
    }
}

impl SceCommand for SceCommandAdd {
    fn update(
        &mut self,
        _scene_manager: ComRc<ISceneManager>,
        _ui: &UiManager,
        state: &mut SceState,
        _delta_sec: f32,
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
    use crate::openpal3::loaders::sce_loader::{SceFile, SceLocalVar, SceProc, SceProcHeader};
    use serde::Deserialize;
    use std::{collections::HashMap, rc::Rc};

    fn file(initial: &[i32], kinds: &[u8]) -> Rc<SceFile> {
        Rc::new(SceFile {
            proc_num: 1,
            proc_headers: vec![SceProcHeader {
                id: 1701,
                offset: 0,
                name: "test".into(),
            }],
            procs: HashMap::from([(
                1701,
                SceProc {
                    id: 1701,
                    name: "test".into(),
                    local_vars: initial
                        .iter()
                        .zip(kinds)
                        .map(|(value, kind)| SceLocalVar {
                            unknown: *kind,
                            unknown_vec: value.to_le_bytes().to_vec(),
                        })
                        .collect(),
                    inst: vec![],
                },
            )]),
        })
    }

    #[test]
    fn scalar_defaults_and_conditions_are_owned_per_context() {
        let initial = [17, 0.125f32.to_bits() as i32, -3];
        let sce = file(&initial, &[1, 2, 4]);
        let mut first = SceProcContext::new_from_id(sce.clone(), 1701);
        let mut second = SceProcContext::new_from_id(sce.clone(), 1701);
        assert_eq!(first.get_local(0), Some(17));
        first.set_local(0, -7);
        first.fop_state_mut().push_value(true);
        assert_eq!(first.fop_state_mut().value(), Some(true));
        assert_eq!(second.fop_state_mut().value(), Some(false));
        for (index, expected) in initial.into_iter().enumerate() {
            assert_eq!(second.get_local(index as i16), Some(expected));
        }
        assert_eq!(
            sce.procs[&1701].local_vars[0].unknown_vec,
            17i32.to_le_bytes()
        );
    }

    #[test]
    fn assignments_scope_local_and_shared_values() {
        let mut local = SceProcContext::new_from_id(file(&[17, -3, 0], &[1, 1, 1]), 1701);
        let mut persistent = PersistentState::new("test".into());
        persistent.set_global(0, 999);
        persistent.set_global(-32768, 101);
        SceCommandLet::new(0, -7).apply(Some(&mut local), &mut persistent);
        assert_eq!(local.get_local(0), Some(-7));
        assert_eq!(persistent.get_global(0), Some(999));
        SceCommandLet::from_variable(1, -32768).apply(Some(&mut local), &mut persistent);
        assert_eq!(local.get_local(1), Some(101));
        SceCommandLet::from_variable(-32767, 0).apply(Some(&mut local), &mut persistent);
        assert_eq!(persistent.get_global(-32767), Some(-7));
        SceCommandLet::new(0, 23).apply(None, &mut persistent);
        assert_eq!(persistent.get_global(0), Some(999));
        assert_eq!(local.get_local(0), Some(-7));
        SceCommandLet::new(-32768, 31100).apply(None, &mut persistent);
        assert_eq!(persistent.get_global(-32768), Some(31100));
    }

    #[test]
    fn opcode_14_adds_raw_words_to_local_and_global_destinations() {
        let mut local = SceProcContext::new_from_id(file(&[i32::MAX, -7], &[1, 1]), 1701);
        let mut persistent = PersistentState::new("test".into());
        let increment = SceCommandAdd::new(-32722, ScalarOperand::Literal(1));
        for expected in 1..=3 {
            increment.apply(None, &mut persistent);
            assert_eq!(persistent.get_global(-32722), Some(expected));
        }
        SceCommandAdd::new(-32722, ScalarOperand::Variable(1))
            .apply(Some(&mut local), &mut persistent);
        assert_eq!(persistent.get_global(-32722), Some(-4));
        assert_eq!(local.get_local(1), Some(-7));

        SceCommandAdd::new(0, ScalarOperand::Literal(1)).apply(Some(&mut local), &mut persistent);
        assert_eq!(local.get_local(0), Some(i32::MIN));

        SceCommandAdd::new(-32722, ScalarOperand::Variable(2))
            .apply(Some(&mut local), &mut persistent);
        assert_eq!(persistent.get_global(-32722), Some(-4));
    }

    #[test]
    #[ignore = "requires PAL3_SCRIPT_LOCALS_ORACLE from local original executable"]
    fn original_local_defaults_and_assignments_match() {
        #[derive(Deserialize)]
        struct Oracle {
            cases: Vec<Case>,
        }
        #[derive(Deserialize)]
        struct Case {
            initial: Vec<i32>,
            kinds: Vec<u8>,
            operations: Vec<Operation>,
            snapshots: Vec<Snapshot>,
        }
        #[derive(Deserialize)]
        struct Operation {
            target: Option<i16>,
            value: Option<i32>,
            source: Option<i16>,
        }
        #[derive(Deserialize)]
        struct Snapshot {
            locals: Vec<i32>,
            globals: Vec<i32>,
        }

        let oracle: Oracle = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_SCRIPT_LOCALS_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        assert!(!oracle.cases.is_empty());
        for case in oracle.cases {
            assert_eq!(case.operations.len(), case.snapshots.len());
            let sce = file(&case.initial, &case.kinds);
            let mut first = SceProcContext::new_from_id(sce.clone(), 1701);
            let second = SceProcContext::new_from_id(sce, 1701);
            let mut persistent = PersistentState::new("test".into());
            persistent.set_global(-32768, 101);
            persistent.set_global(-32767, -202);
            for (operation, expected) in case.operations.iter().zip(&case.snapshots) {
                if let Some(target) = operation.target {
                    let command = match operation.source {
                        Some(source) => SceCommandLet::from_variable(target, source),
                        None => SceCommandLet::new(target, operation.value.unwrap()),
                    };
                    command.apply(Some(&mut first), &mut persistent);
                }
                for (index, expected) in expected.locals.iter().enumerate() {
                    assert_eq!(first.get_local(index as i16), Some(*expected));
                    assert_eq!(second.get_local(index as i16), Some(case.initial[index]));
                }
                for (index, expected) in expected.globals.iter().enumerate() {
                    assert_eq!(
                        persistent.get_global(-32768 + index as i16),
                        Some(*expected)
                    );
                }
            }
        }
    }
}
