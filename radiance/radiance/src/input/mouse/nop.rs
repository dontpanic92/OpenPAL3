#[cfg(ohos)]
use crate::application::{
    OHOS_MOUSE_LEFT_DOWN, OHOS_MOUSE_LEFT_UP, OHOS_MOUSE_MIDDLE_DOWN, OHOS_MOUSE_MIDDLE_UP,
    OHOS_MOUSE_MOVE, OHOS_MOUSE_RIGHT_DOWN, OHOS_MOUSE_RIGHT_UP, OHOS_MOUSE_WHEEL, OhosMouseEvent,
    OhosTouchEvent,
};
#[cfg(ohos)]
use crate::input::{KeyState, MouseButton};

#[cfg(ohos)]
pub struct MouseInput {
    active_touch: Option<(u64, f32, f32)>,
    physical_pos: Option<(f32, f32)>,
}

#[cfg(not(ohos))]
pub struct MouseInput;

impl MouseInput {
    pub fn new() -> Self {
        #[cfg(ohos)]
        {
            Self {
                active_touch: None,
                physical_pos: None,
            }
        }
        #[cfg(not(ohos))]
        {
            Self
        }
    }

    /// Translate a single-finger touch into left-mouse press/release and drag
    /// deltas so game scripts see both clicks and camera drags on HarmonyOS.
    #[cfg(ohos)]
    pub fn process_touch_event(
        &mut self,
        button_states: &mut [KeyState],
        delta: &mut (f32, f32),
        phase: i32,
        x: f32,
        y: f32,
        id: u64,
    ) {
        match phase {
            0 => {
                if self.active_touch.is_none() {
                    self.active_touch = Some((id, x, y));
                    set_button(button_states, MouseButton::Left, true);
                }
            }
            1 => {
                if let Some((active_id, prev_x, prev_y)) = &mut self.active_touch {
                    if *active_id == id {
                        delta.0 += x - *prev_x;
                        delta.1 += y - *prev_y;
                        *prev_x = x;
                        *prev_y = y;
                    }
                }
            }
            2 | 3 => {
                if let Some((active_id, _, _)) = self.active_touch {
                    if active_id == id {
                        self.active_touch = None;
                        set_button(button_states, MouseButton::Left, false);
                    }
                }
            }
            _ => {}
        }
    }
}

#[cfg(ohos)]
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

#[cfg(ohos)]
impl MouseInput {
    pub fn process_ohos_touches(
        &mut self,
        button_states: &mut [KeyState],
        delta: &mut (f32, f32),
        touches: &[OhosTouchEvent],
    ) {
        for touch in touches {
            self.process_touch_event(
                button_states,
                delta,
                touch.phase,
                touch.x,
                touch.y,
                touch.id,
            );
        }
    }

    /// Apply physical mouse events forwarded by the HarmonyOS NAPI layer:
    /// cursor motion/delta, left/right/middle buttons and wheel notches.
    pub fn process_ohos_mouse(
        &mut self,
        button_states: &mut [KeyState],
        delta: &mut (f32, f32),
        wheel: &mut f32,
        events: &[OhosMouseEvent],
    ) {
        for ev in events {
            match ev.kind {
                OHOS_MOUSE_MOVE => {
                    if let Some((px, py)) = self.physical_pos {
                        delta.0 += ev.x - px;
                        delta.1 += ev.y - py;
                    }
                    self.physical_pos = Some((ev.x, ev.y));
                }
                OHOS_MOUSE_LEFT_DOWN => {
                    self.physical_pos = Some((ev.x, ev.y));
                    set_button(button_states, MouseButton::Left, true);
                }
                OHOS_MOUSE_LEFT_UP => {
                    self.physical_pos = Some((ev.x, ev.y));
                    set_button(button_states, MouseButton::Left, false);
                }
                OHOS_MOUSE_RIGHT_DOWN => {
                    self.physical_pos = Some((ev.x, ev.y));
                    set_button(button_states, MouseButton::Right, true);
                }
                OHOS_MOUSE_RIGHT_UP => {
                    self.physical_pos = Some((ev.x, ev.y));
                    set_button(button_states, MouseButton::Right, false);
                }
                OHOS_MOUSE_MIDDLE_DOWN => {
                    self.physical_pos = Some((ev.x, ev.y));
                    set_button(button_states, MouseButton::Middle, true);
                }
                OHOS_MOUSE_MIDDLE_UP => {
                    self.physical_pos = Some((ev.x, ev.y));
                    set_button(button_states, MouseButton::Middle, false);
                }
                OHOS_MOUSE_WHEEL => {
                    self.physical_pos = Some((ev.x, ev.y));
                    *wheel += ev.value;
                }
                _ => {}
            }
        }
    }

    /// Last physical cursor position in window pixels, if any.
    pub fn cursor_pos(&self) -> Option<(i32, i32)> {
        self.physical_pos
            .map(|(x, y)| (x.round() as i32, y.round() as i32))
    }
}
