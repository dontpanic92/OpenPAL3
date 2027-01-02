use crate::{
    openpal3::states::persistent_state::MenuFeatures,
    scripting::sce::{SceCommand, SceState},
};
use crosscom::ComRc;
use radiance::comdef::ISceneManager;
use radiance::radiance::UiManager;

use super::ScalarOperand;

#[derive(Debug, Clone, Copy)]
pub(crate) struct SceCommandMenuFeature {
    handbook: bool,
    sword_page: Option<i32>,
    operand: ScalarOperand,
}

impl SceCommandMenuFeature {
    pub(crate) fn sword(operand: ScalarOperand) -> Self {
        Self {
            handbook: false,
            sword_page: Some(5),
            operand,
        }
    }

    pub(crate) fn handbook(operand: ScalarOperand) -> Self {
        Self {
            handbook: true,
            sword_page: Some(6),
            operand,
        }
    }

    fn apply(self, features: &mut MenuFeatures, value: i32) {
        if self.handbook {
            features.handbook = value != 0;
        } else {
            features.sword = value != 0;
        }
    }
}

impl SceCommand for SceCommandMenuFeature {
    fn update(
        &mut self,
        _: ComRc<ISceneManager>,
        _: &UiManager,
        state: &mut SceState,
        _: f32,
    ) -> bool {
        if state.asset_mgr().game() != crate::GameType::PAL3 {
            return true;
        }
        let value = match self.operand {
            ScalarOperand::Literal(value) => value,
            ScalarOperand::Variable(var) if var < 0 => state
                .global_state()
                .persistent_state()
                .get_global(var)
                .unwrap_or(0),
            ScalarOperand::Variable(var) => state.context().get_local(var).unwrap_or(0),
        };
        let mut persistent = state.global_state_mut().persistent_state_mut();
        if let Some(page) = self.sword_page {
            persistent.set_sword_page(page, value != 0);
        }
        let mut features = persistent.menu_features();
        self.apply(&mut features, value);
        persistent.set_menu_features(features);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_feature_flags_are_independent_and_accept_any_nonzero_value() {
        let mut features = MenuFeatures::default();
        SceCommandMenuFeature::sword(ScalarOperand::Literal(0)).apply(&mut features, -3);
        assert_eq!(
            features,
            MenuFeatures {
                sword: true,
                handbook: false
            }
        );
        SceCommandMenuFeature::handbook(ScalarOperand::Literal(0)).apply(&mut features, 1);
        assert_eq!(
            features,
            MenuFeatures {
                sword: true,
                handbook: true
            }
        );
        SceCommandMenuFeature::sword(ScalarOperand::Literal(0)).apply(&mut features, 0);
        assert_eq!(
            features,
            MenuFeatures {
                sword: false,
                handbook: true
            }
        );
    }
}
