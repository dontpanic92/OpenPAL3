use crate::input::{KeyState, MouseButton};
use winit::event::{
    DeviceEvent, ElementState, MouseButton as WinitMouseButton, MouseScrollDelta, WindowEvent,
};

// Approximate pixel-equivalent for one wheel "line" so script-side
// wheel deltas are comparable across LineDelta / PixelDelta backends.
const LINE_PIXEL_HEIGHT: f32 = 16.0;

pub struct MouseInput {
    #[cfg(any(ios, android))]
    active_touch: Option<(u64, f32, f32)>,
}

impl MouseInput {
    pub fn new() -> Self {
        Self {
            #[cfg(any(ios, android))]
            active_touch: None,
        }
    }

    /// Translate an uncaptured single-finger touch into left-mouse button
    /// press/release and drag deltas (for 3D camera rotation and clicking).
    #[cfg(any(ios, android))]
    pub fn process_touch_event(
        &mut self,
        button_states: &mut [KeyState],
        delta: &mut (f32, f32),
        id: u64,
        phase: winit::event::TouchPhase,
        pos: (f32, f32),
    ) {
        use winit::event::TouchPhase;
        match phase {
            TouchPhase::Started => {
                if self.active_touch.is_none() {
                    self.active_touch = Some((id, pos.0, pos.1));
                    set_button(button_states, MouseButton::Left, true);
                }
            }
            TouchPhase::Moved => {
                if let Some((active_id, prev_x, prev_y)) = &mut self.active_touch {
                    if *active_id == id {
                        delta.0 += pos.0 - *prev_x;
                        delta.1 += pos.1 - *prev_y;
                        *prev_x = pos.0;
                        *prev_y = pos.1;
                    }
                }
            }
            TouchPhase::Ended | TouchPhase::Cancelled => {
                if let Some((active_id, _, _)) = self.active_touch {
                    if active_id == id {
                        self.active_touch = None;
                        set_button(button_states, MouseButton::Left, false);
                    }
                }
            }
        }
    }

    /// Drain a `DeviceEvent` for mouse motion. winit delivers raw
    /// motion via the device path (not tied to a window).
    pub fn process_device_event(&mut self, delta: &mut (f32, f32), event: &DeviceEvent) {
        if let DeviceEvent::MouseMotion { delta: (dx, dy) } = event {
            delta.0 += *dx as f32;
            delta.1 += *dy as f32;
        }
    }

    /// Drain a `WindowEvent` for mouse-button + wheel input. Both flow
    /// through the window path so they only fire while our window is
    /// focused, which matches the script expectation.
    pub fn process_window_event(
        &mut self,
        button_states: &mut [KeyState],
        wheel: &mut f32,
        event: &WindowEvent,
    ) {
        match event {
            WindowEvent::MouseInput { state, button, .. } => {
                let mapped = match button {
                    WinitMouseButton::Left => MouseButton::Left,
                    WinitMouseButton::Right => MouseButton::Right,
                    WinitMouseButton::Middle => MouseButton::Middle,
                    _ => MouseButton::Unknown,
                };
                if matches!(mapped, MouseButton::Unknown) {
                    return;
                }
                let down = matches!(state, ElementState::Pressed);
                set_button(button_states, mapped, down);
            }
            WindowEvent::MouseWheel { delta: scroll, .. } => {
                let ticks = match scroll {
                    MouseScrollDelta::LineDelta(_, y) => *y,
                    // Convert raw pixels into wheel-detent-equivalents so
                    // the script can treat one notch ~= 1.0 either way.
                    MouseScrollDelta::PixelDelta(p) => (p.y as f32) / LINE_PIXEL_HEIGHT,
                };
                *wheel += ticks;
            }
            _ => {}
        }
    }
}

fn set_button(states: &mut [KeyState], button: MouseButton, down: bool) {
    let idx = button as usize;
    if down {
        states[idx].set_down(true);
        states[idx].set_pressed(true);
    } else {
        states[idx].set_down(false);
        states[idx].set_released(true);
    }
}
