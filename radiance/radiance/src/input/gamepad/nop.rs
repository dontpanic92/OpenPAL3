use crate::input::{AxisState, KeyState};

pub struct NopGamepadInput;

impl NopGamepadInput {
    pub fn new() -> Self {
        Self
    }

    pub fn process_message(&mut self, _states: &mut [KeyState], _axis_states: &mut [AxisState]) {}
}
