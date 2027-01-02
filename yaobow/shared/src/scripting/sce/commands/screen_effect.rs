use crate::{
    openpal3::states::persistent_state::ScreenEffects,
    scripting::sce::{SceCommand, SceState},
};
use crosscom::ComRc;
use radiance::comdef::ISceneManager;
use radiance::radiance::UiManager;

use super::ScalarOperand;

#[derive(Debug, Clone, Copy)]
pub(crate) struct SceCommandScreenEffect(pub(crate) ScalarOperand);

impl SceCommandScreenEffect {
    fn select(value: i32) -> ScreenEffects {
        ScreenEffects {
            effect: value == 0,
            frame: value == 1,
        }
    }
}

impl SceCommand for SceCommandScreenEffect {
    fn update(
        &mut self,
        _: ComRc<ISceneManager>,
        _: &UiManager,
        state: &mut SceState,
        _: f32,
    ) -> bool {
        let value = match self.0 {
            ScalarOperand::Literal(value) => value,
            ScalarOperand::Variable(var) if var < 0 => state
                .global_state()
                .persistent_state()
                .get_global(var)
                .unwrap_or(0),
            ScalarOperand::Variable(var) => state.context().get_local(var).unwrap_or(0),
        };
        state
            .global_state_mut()
            .persistent_state_mut()
            .set_screen_effects(Self::select(value));
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn screen_effect_selects_only_native_zero_or_one() {
        assert_eq!(
            SceCommandScreenEffect::select(0),
            ScreenEffects {
                effect: true,
                frame: false
            }
        );
        assert_eq!(
            SceCommandScreenEffect::select(1),
            ScreenEffects {
                effect: false,
                frame: true
            }
        );
        assert_eq!(SceCommandScreenEffect::select(-1), ScreenEffects::default());
        assert_eq!(SceCommandScreenEffect::select(2), ScreenEffects::default());
    }
}
