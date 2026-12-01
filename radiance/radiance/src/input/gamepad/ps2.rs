use crate::input::{AxisState, KeyState};

pub struct Ps2GamepadInput;

impl Ps2GamepadInput {
    pub fn new() -> Self {
        Self
    }

    pub fn process_message(&mut self, _states: &mut [KeyState], _axis_states: &mut [AxisState]) {}
}
