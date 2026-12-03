use crate::scripting::sce::{SceCommand, SceState};
use crosscom::ComRc;
use imgui::Ui;
use radiance::comdef::ISceneManager;

use crate::openpal3::states::persistent_state::PersistentState;
use crate::scripting::sce::vm::SceProcContext;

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
        _ui: &Ui,
        state: &mut SceState,
        _delta_sec: f32,
    ) -> bool {
        let native_pal3 = state.asset_mgr().game() == crate::GameType::PAL3;
        self.apply(
            state.context.try_current_proc_context_mut(),
            &mut state.global_state.persistent_state_mut(),
            native_pal3,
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

    fn apply(
        &self,
        local: Option<&mut SceProcContext>,
        persistent: &mut PersistentState,
        native_pal3: bool,
    ) {
        let value = match self.value {
            AssignmentValue::Literal(value) => value,
            AssignmentValue::Variable(var) if var < 0 => persistent.get_global(var).unwrap_or(0),
            AssignmentValue::Variable(var) => local
                .as_ref()
                .and_then(|local| local.get_local(var))
                .unwrap_or(0),
        };
        if native_pal3 && self.var >= 0 {
            if let Some(local) = local {
                local.set_local(self.var, value);
            }
        } else {
            persistent.set_global(self.var, value);
        }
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
        let legacy = SceProcContext::new_from_id(sce.clone(), 1701);
        assert_eq!(legacy.get_local(0), None);
        let mut first = SceProcContext::new_from_id(sce.clone(), 1701);
        let mut second = SceProcContext::new_from_id(sce.clone(), 1701);
        first.enable_native_pal3();
        second.enable_native_pal3();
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
    fn assignments_scope_local_and_shared_values_without_changing_legacy_writes() {
        let mut local = SceProcContext::new_from_id(file(&[17, -3, 0], &[1, 1, 1]), 1701);
        local.enable_native_pal3();
        let mut persistent = PersistentState::new("test".into());
        persistent.set_global(0, 999);
        persistent.set_global(-32768, 101);
        SceCommandLet::new(0, -7).apply(Some(&mut local), &mut persistent, true);
        assert_eq!(local.get_local(0), Some(-7));
        assert_eq!(persistent.get_global(0), Some(999));
        SceCommandLet::from_variable(1, -32768).apply(Some(&mut local), &mut persistent, true);
        assert_eq!(local.get_local(1), Some(101));
        SceCommandLet::from_variable(-32767, 0).apply(Some(&mut local), &mut persistent, true);
        assert_eq!(persistent.get_global(-32767), Some(-7));
        SceCommandLet::new(0, 23).apply(Some(&mut local), &mut persistent, false);
        assert_eq!(persistent.get_global(0), Some(23));
        assert_eq!(local.get_local(0), Some(-7));
        SceCommandLet::new(-32768, 31100).apply(None, &mut persistent, true);
        assert_eq!(persistent.get_global(-32768), Some(31100));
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
            let mut second = SceProcContext::new_from_id(sce, 1701);
            first.enable_native_pal3();
            second.enable_native_pal3();
            let mut persistent = PersistentState::new("test".into());
            persistent.set_global(-32768, 101);
            persistent.set_global(-32767, -202);
            for (operation, expected) in case.operations.iter().zip(&case.snapshots) {
                if let Some(target) = operation.target {
                    let command = match operation.source {
                        Some(source) => SceCommandLet::from_variable(target, source),
                        None => SceCommandLet::new(target, operation.value.unwrap()),
                    };
                    command.apply(Some(&mut first), &mut persistent, true);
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
