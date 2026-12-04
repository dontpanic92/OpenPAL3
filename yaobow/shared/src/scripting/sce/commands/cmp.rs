use crate::scripting::sce::{SceCommand, SceState};
use crosscom::ComRc;
use imgui::Ui;
use radiance::comdef::ISceneManager;

use super::ScalarOperand;

#[derive(Clone, Debug)]
pub(crate) struct SceCommandNativeCmp {
    opcode: i16,
    lhs: ScalarOperand,
    rhs: ScalarOperand,
}

impl SceCommandNativeCmp {
    pub(crate) fn new(opcode: i16, lhs: ScalarOperand, rhs: ScalarOperand) -> Self {
        Self { opcode, lhs, rhs }
    }

    fn evaluate(&self, mut variable: impl FnMut(i16) -> Option<i32>) -> bool {
        let mut resolve = |operand| match operand {
            ScalarOperand::Literal(value) => value,
            ScalarOperand::Variable(var) => variable(var).unwrap_or(0),
        };
        let lhs = resolve(self.lhs) as u32;
        let rhs = resolve(self.rhs) as u32;
        match self.opcode {
            6 => lhs > rhs,
            7 => lhs < rhs,
            8 => lhs == rhs,
            9 => lhs != rhs,
            10 => lhs >= rhs,
            11 => lhs <= rhs,
            _ => unreachable!("invalid PAL3 comparison opcode"),
        }
    }
}

impl SceCommand for SceCommandNativeCmp {
    fn update(
        &mut self,
        _scene_manager: ComRc<ISceneManager>,
        _ui: &Ui,
        state: &mut SceState,
        _delta_sec: f32,
    ) -> bool {
        let value = self.evaluate(|var| {
            if var < 0 {
                state.global_state().persistent_state().get_global(var)
            } else {
                state.context().get_local(var)
            }
        });
        state.fop_state_mut().push_value(value);
        true
    }
}

#[derive(Clone)]
pub struct SceCommandCmp<FCmp: Clone + for<'a, 'b> Fn(&'a i32, &'b i32) -> bool> {
    var: i16,
    value: i32,
    cmp: FCmp,
}

impl<FCmp: Clone + for<'a, 'b> Fn(&'a i32, &'b i32) -> bool> std::fmt::Debug
    for SceCommandCmp<FCmp>
{
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SceCommandCmp")
            .field("var", &self.var)
            .field("value", &self.value)
            .finish()
    }
}

impl<FCmp: Clone + for<'a, 'b> Fn(&'a i32, &'b i32) -> bool> SceCommand for SceCommandCmp<FCmp> {
    fn update(
        &mut self,
        _scene_manager: ComRc<ISceneManager>,
        _ui: &Ui,
        state: &mut SceState,
        _delta_sec: f32,
    ) -> bool {
        let lhs = if self.var < 0 {
            state
                .global_state_mut()
                .persistent_state_mut()
                .get_global(self.var)
                .unwrap_or(0)
        } else {
            state.context_mut().get_local(self.var).unwrap_or(0)
        };

        let value = (self.cmp)(&lhs, &self.value);
        state.fop_state_mut().push_value(value);

        true
    }
}

impl<FCmp: Clone + for<'a, 'b> Fn(&'a i32, &'b i32) -> bool> SceCommandCmp<FCmp> {
    pub fn new(var: i16, value: i32, cmp: FCmp) -> Self {
        Self { var, value, cmp }
    }
}

#[allow(non_snake_case)]
pub mod SceCommandEq {
    use super::SceCommandCmp;

    pub fn new(
        var: i16,
        value: i32,
    ) -> SceCommandCmp<impl Clone + for<'a, 'b> Fn(&'a i32, &'b i32) -> bool> {
        SceCommandCmp::new(var, value, i32::eq)
    }
}

#[allow(non_snake_case)]
pub mod SceCommandNeq {
    use super::SceCommandCmp;

    pub fn new(
        var: i16,
        value: i32,
    ) -> SceCommandCmp<impl Clone + for<'a, 'b> Fn(&'a i32, &'b i32) -> bool> {
        SceCommandCmp::new(var, value, i32::ne)
    }
}

#[allow(non_snake_case)]
pub mod SceCommandLs {
    use super::SceCommandCmp;

    pub fn new(
        var: i16,
        value: i32,
    ) -> SceCommandCmp<impl Clone + for<'a, 'b> Fn(&'a i32, &'b i32) -> bool> {
        SceCommandCmp::new(var, value, i32::lt)
    }
}

#[allow(non_snake_case)]
pub mod SceCommandGt {
    use super::SceCommandCmp;

    pub fn new(
        var: i16,
        value: i32,
    ) -> SceCommandCmp<impl Clone + for<'a, 'b> Fn(&'a i32, &'b i32) -> bool> {
        SceCommandCmp::new(var, value, i32::gt)
    }
}

#[allow(non_snake_case)]
pub mod SceCommandLeq {
    use super::SceCommandCmp;

    pub fn new(
        var: i16,
        value: i32,
    ) -> SceCommandCmp<impl Clone + for<'a, 'b> Fn(&'a i32, &'b i32) -> bool> {
        SceCommandCmp::new(var, value, i32::le)
    }
}

#[allow(non_snake_case)]
pub mod SceCommandGeq {
    use super::SceCommandCmp;

    pub fn new(
        var: i16,
        value: i32,
    ) -> SceCommandCmp<impl Clone + for<'a, 'b> Fn(&'a i32, &'b i32) -> bool> {
        SceCommandCmp::new(var, value, i32::ge)
    }
}

// TODO: Fix it
#[allow(non_snake_case)]
pub mod SceCommandGeq2 {
    use super::SceCommandCmp;

    pub fn new(
        var: i16,
        _var2: i16,
    ) -> SceCommandCmp<impl Clone + for<'a, 'b> Fn(&'a i32, &'b i32) -> bool> {
        SceCommandCmp::new(var, 0, i32::ge)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;

    #[test]
    fn native_ordering_uses_unsigned_bits_and_both_variable_operands() {
        for (opcode, expected) in [
            (6, true),
            (7, false),
            (8, false),
            (9, true),
            (10, true),
            (11, false),
        ] {
            let command = SceCommandNativeCmp::new(
                opcode,
                ScalarOperand::Variable(0),
                ScalarOperand::Variable(-32768),
            );
            assert_eq!(
                command.evaluate(|var| Some(if var == 0 { -1 } else { 0 })),
                expected
            );
            let equal = SceCommandNativeCmp::new(
                opcode,
                ScalarOperand::Literal(i32::MIN),
                ScalarOperand::Literal(i32::MIN),
            );
            assert_eq!(equal.evaluate(|_| None), matches!(opcode, 8 | 10 | 11));
        }
        assert!(!(SceCommandGt::new(0, 0).cmp)(&-1, &0));
        assert!((SceCommandLs::new(0, 0).cmp)(&-1, &0));
    }

    #[test]
    #[ignore = "requires PAL3_SCRIPT_COMPARISONS_ORACLE from local original executable"]
    fn original_comparison_truth_tables_match() {
        #[derive(Deserialize)]
        struct Oracle {
            cases: Vec<Case>,
        }
        #[derive(Deserialize)]
        struct Case {
            opcode: i16,
            lhs: i32,
            rhs: i32,
            lhs_ref: Option<i16>,
            rhs_ref: Option<i16>,
            locals: Vec<i32>,
            globals: Vec<i32>,
            result: bool,
        }
        let oracle: Oracle = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_SCRIPT_COMPARISONS_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        assert!(!oracle.cases.is_empty());
        for case in oracle.cases {
            let operand = |value, reference: Option<i16>| {
                reference
                    .map(ScalarOperand::Variable)
                    .unwrap_or(ScalarOperand::Literal(value))
            };
            let command = SceCommandNativeCmp::new(
                case.opcode,
                operand(case.lhs, case.lhs_ref),
                operand(case.rhs, case.rhs_ref),
            );
            assert_eq!(
                command.evaluate(|var| {
                    if var < 0 {
                        case.globals.get((var as u16 & 0x7fff) as usize).copied()
                    } else {
                        case.locals.get(var as usize).copied()
                    }
                }),
                case.result,
                "{command:?}, lhs={}, rhs={}",
                case.lhs,
                case.rhs
            );
        }
    }
}
