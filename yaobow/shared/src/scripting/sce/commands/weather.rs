use crate::{
    openpal3::states::persistent_state::Weather,
    scripting::sce::{SceCommand, SceState},
};
use crosscom::ComRc;
use radiance::comdef::ISceneManager;
use radiance::radiance::UiManager;

use super::ScalarOperand;

#[derive(Debug, Clone, Copy)]
pub(crate) struct SceCommandWeather {
    snow: bool,
    operand: ScalarOperand,
}

impl SceCommandWeather {
    pub(crate) fn snow(operand: ScalarOperand) -> Self {
        Self {
            snow: true,
            operand,
        }
    }

    pub(crate) fn rain(operand: ScalarOperand) -> Self {
        Self {
            snow: false,
            operand,
        }
    }

    fn apply(self, weather: &mut Weather, mut variable: impl FnMut(i16) -> Option<i32>) {
        let enabled = match self.operand {
            ScalarOperand::Literal(value) => value,
            ScalarOperand::Variable(var) => variable(var).unwrap_or(0),
        } != 0;
        if self.snow {
            weather.snow = enabled;
        } else {
            weather.rain = enabled;
        }
    }
}

impl SceCommand for SceCommandWeather {
    fn update(
        &mut self,
        _: ComRc<ISceneManager>,
        _: &UiManager,
        state: &mut SceState,
        _: f32,
    ) -> bool {
        let local = match self.operand {
            ScalarOperand::Variable(var) if var >= 0 => state.context().get_local(var),
            _ => None,
        };
        let mut persistent = state.global_state_mut().persistent_state_mut();
        let mut weather = persistent.weather();
        self.apply(&mut weather, |var| {
            if var < 0 {
                persistent.get_global(var)
            } else {
                local
            }
        });
        persistent.set_weather(weather);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snow_and_rain_change_only_their_own_native_flag() {
        let mut weather = Weather::default();
        let mut variable = |var| match var {
            -1 => Some(-9),
            1 => Some(0),
            _ => None,
        };
        SceCommandWeather::snow(ScalarOperand::Literal(1)).apply(&mut weather, &mut variable);
        assert_eq!(
            weather,
            Weather {
                snow: true,
                rain: false
            }
        );
        SceCommandWeather::rain(ScalarOperand::Variable(-1)).apply(&mut weather, &mut variable);
        assert_eq!(
            weather,
            Weather {
                snow: true,
                rain: true
            }
        );
        SceCommandWeather::snow(ScalarOperand::Variable(1)).apply(&mut weather, &mut variable);
        assert_eq!(
            weather,
            Weather {
                snow: false,
                rain: true
            }
        );
        SceCommandWeather::rain(ScalarOperand::Variable(2)).apply(&mut weather, &mut variable);
        assert_eq!(weather, Weather::default());
    }
}
