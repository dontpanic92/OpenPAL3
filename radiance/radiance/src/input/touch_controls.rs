//! Cross-platform multi-touch virtual gamepad overlay shared by iOS and Android.
//!
//! Tracks touch pointers by ID in logical screen coordinates so the user can
//! hold the virtual left thumbstick while tapping action buttons at the same
//! time. Touches that do not hit an active virtual control are left uncaptured
//! so they continue to drive ImGui menus and 3D camera drag via `MouseInput`.

use crate::input::{Axis, AxisState, Key, KeyState};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TouchEventPhase {
    Started,
    Moved,
    Ended,
    Cancelled,
}

#[derive(Clone, Copy, Debug)]
struct VirtualButtonLayout {
    label: &'static str,
    center: [f32; 2],
    radius: f32,
    keys: &'static [Key],
}

#[derive(Clone, Copy, Debug)]
struct TouchLayout {
    toggle_min: [f32; 2],
    toggle_max: [f32; 2],
    stick_center: [f32; 2],
    stick_radius: f32,
    knob_radius: f32,
    buttons: [VirtualButtonLayout; 3],
}

const BTN_A_KEYS: &[Key] = &[Key::GamePadSouth, Key::Space];
const BTN_B_KEYS: &[Key] = &[Key::GamePadEast, Key::F];
const BTN_MENU_KEYS: &[Key] = &[Key::Escape];

const STICK_DPAD_THRESHOLD: f32 = 0.55;

/// Shared virtual touch gamepad state + ImGui overlay renderer.
pub struct TouchControls {
    visible: bool,
    display_size: [f32; 2],

    toggle_touch: Option<u64>,
    stick_touch: Option<u64>,
    stick_origin: [f32; 2],
    stick_current: [f32; 2],
    stick_axis: [f32; 2],

    /// Active `(touch_id, button_index)` pairs (supports multi-touch).
    button_touches: Vec<(u64, usize)>,
    /// Previous-frame held state for each virtual button so `apply_to_input`
    /// can synthesize clean `pressed`/`released` edge transitions.
    prev_button_down: [bool; 3],
    /// Previous-frame D-Pad state synthesized from the virtual stick
    /// (`[up, down, left, right]`).
    prev_dpad_down: [bool; 4],
}

impl Default for TouchControls {
    fn default() -> Self {
        Self::new()
    }
}

impl TouchControls {
    pub fn new() -> Self {
        Self {
            visible: false,
            display_size: [800.0, 450.0],
            toggle_touch: None,
            stick_touch: None,
            stick_origin: [0.0, 0.0],
            stick_current: [0.0, 0.0],
            stick_axis: [0.0, 0.0],
            button_touches: Vec::new(),
            prev_button_down: [false; 3],
            prev_dpad_down: [false; 4],
        }
    }

    pub fn set_display_size(&mut self, width: f32, height: f32) {
        if width > 1.0 && height > 1.0 {
            self.display_size = [width, height];
        }
    }

    pub fn is_visible(&self) -> bool {
        self.visible
    }

    pub fn set_visible(&mut self, visible: bool) {
        if self.visible != visible {
            self.visible = visible;
            if !visible {
                self.stick_touch = None;
                self.stick_axis = [0.0, 0.0];
                self.button_touches.clear();
            }
        }
    }

    pub fn stick_axis(&self) -> [f32; 2] {
        self.stick_axis
    }

    /// Returns `true` if `touch_id` is currently owned by the toggle pill,
    /// virtual thumbstick, or any virtual button.
    pub fn is_touch_captured(&self, touch_id: u64) -> bool {
        self.toggle_touch == Some(touch_id)
            || self.stick_touch == Some(touch_id)
            || self.button_touches.iter().any(|(id, _)| *id == touch_id)
    }

    fn layout(&self) -> TouchLayout {
        let [w, h] = self.display_size;
        let min_dim = w.min(h).max(200.0);

        // Top-right `[Pad]` toggle pill, inset for notch / rounded corners.
        let pill_w = 56.0;
        let pill_h = 26.0;
        let pill_margin_x = 18.0;
        let pill_margin_y = 14.0;
        let toggle_min = [(w - pill_margin_x - pill_w).max(0.0), pill_margin_y];
        let toggle_max = [toggle_min[0] + pill_w, toggle_min[1] + pill_h];

        // Bottom-left virtual thumbstick.
        let stick_radius = (min_dim * 0.14).clamp(44.0, 68.0);
        let knob_radius = stick_radius * 0.42;
        let margin = (min_dim * 0.08).clamp(24.0, 44.0);
        let stick_center = [margin + stick_radius, h - margin - stick_radius];

        // Bottom-right action cluster: A (lower-right), B (mid-left of A), Menu (upper-right).
        let btn_radius = (min_dim * 0.065).clamp(22.0, 30.0);
        let a_center = [w - margin - btn_radius, h - margin - btn_radius];
        let b_center = [
            a_center[0] - btn_radius * 2.4,
            a_center[1] - btn_radius * 0.55,
        ];
        let menu_center = [
            a_center[0] - btn_radius * 0.35,
            a_center[1] - btn_radius * 2.55,
        ];

        TouchLayout {
            toggle_min,
            toggle_max,
            stick_center,
            stick_radius,
            knob_radius,
            buttons: [
                VirtualButtonLayout {
                    label: "A",
                    center: a_center,
                    radius: btn_radius,
                    keys: BTN_A_KEYS,
                },
                VirtualButtonLayout {
                    label: "B",
                    center: b_center,
                    radius: btn_radius,
                    keys: BTN_B_KEYS,
                },
                VirtualButtonLayout {
                    label: "Menu",
                    center: menu_center,
                    radius: btn_radius * 0.85,
                    keys: BTN_MENU_KEYS,
                },
            ],
        }
    }

    /// Process a touch event in logical screen coordinates.
    ///
    /// Returns `true` if the touch was consumed by the virtual controls overlay
    /// (and should therefore be ignored by ImGui and `MouseInput`).
    pub fn handle_touch(&mut self, id: u64, phase: TouchEventPhase, pos: [f32; 2]) -> bool {
        let layout = self.layout();

        match phase {
            TouchEventPhase::Started => {
                if point_in_rect(pos, layout.toggle_min, layout.toggle_max) {
                    self.toggle_touch = Some(id);
                    return true;
                }
                if !self.visible {
                    return false;
                }
                for (idx, btn) in layout.buttons.iter().enumerate() {
                    if point_in_circle(pos, btn.center, btn.radius * 1.25) {
                        self.button_touches.push((id, idx));
                        return true;
                    }
                }
                if self.stick_touch.is_none()
                    && (point_in_circle(pos, layout.stick_center, layout.stick_radius * 1.5)
                        || (pos[0] < self.display_size[0] * 0.38
                            && pos[1] > self.display_size[1] * 0.45))
                {
                    self.stick_touch = Some(id);
                    self.stick_origin = layout.stick_center;
                    self.stick_current = pos;
                    self.update_stick_axis(layout.stick_radius);
                    return true;
                }
                false
            }
            TouchEventPhase::Moved => {
                if self.toggle_touch == Some(id) {
                    return true;
                }
                if self.stick_touch == Some(id) {
                    self.stick_current = pos;
                    self.update_stick_axis(layout.stick_radius);
                    return true;
                }
                if self.button_touches.iter().any(|(tid, _)| *tid == id) {
                    return true;
                }
                false
            }
            TouchEventPhase::Ended | TouchEventPhase::Cancelled => {
                if self.toggle_touch == Some(id) {
                    self.toggle_touch = None;
                    if phase == TouchEventPhase::Ended
                        && point_in_rect(pos, layout.toggle_min, layout.toggle_max)
                    {
                        self.set_visible(!self.visible);
                    }
                    return true;
                }
                if self.stick_touch == Some(id) {
                    self.stick_touch = None;
                    self.stick_axis = [0.0, 0.0];
                    return true;
                }
                if let Some(idx) = self.button_touches.iter().position(|(tid, _)| *tid == id) {
                    self.button_touches.swap_remove(idx);
                    return true;
                }
                false
            }
        }
    }

    fn update_stick_axis(&mut self, radius: f32) {
        let dx = self.stick_current[0] - self.stick_origin[0];
        // Screen Y grows downward; Axis::LeftStickY is positive UP.
        let dy = -(self.stick_current[1] - self.stick_origin[1]);
        let dist = (dx * dx + dy * dy).sqrt();
        if dist <= 1e-4 {
            self.stick_axis = [0.0, 0.0];
        } else if dist > radius {
            self.stick_axis = [dx / dist, dy / dist];
        } else {
            self.stick_axis = [dx / radius, dy / radius];
        }
    }

    /// Merge virtual stick and button states into `CoreInputEngine`'s buffers.
    pub fn apply_to_input(&mut self, key_states: &mut [KeyState], axis_states: &mut [AxisState]) {
        // Virtual thumbstick overrides LeftStickX / LeftStickY while active.
        if self.stick_touch.is_some() {
            axis_states[Axis::LeftStickX as usize].set_value(self.stick_axis[0]);
            axis_states[Axis::LeftStickY as usize].set_value(self.stick_axis[1]);
        } else if self.visible {
            // Reset to 0 when the virtual stick is released (only if physical
            // gamepad didn't set a value; since we run after `gamepad.process_message`,
            // leave non-zero physical values intact).
        }

        // Synthesize D-Pad edges from the virtual stick for menu/dialog navigation.
        let cur_dpad = [
            self.stick_axis[1] > STICK_DPAD_THRESHOLD,
            self.stick_axis[1] < -STICK_DPAD_THRESHOLD,
            self.stick_axis[0] < -STICK_DPAD_THRESHOLD,
            self.stick_axis[0] > STICK_DPAD_THRESHOLD,
        ];
        const DPAD_KEYS: [Key; 4] = [
            Key::GamePadDPadUp,
            Key::GamePadDPadDown,
            Key::GamePadDPadLeft,
            Key::GamePadDPadRight,
        ];
        for i in 0..4 {
            apply_virtual_key_edge(
                key_states,
                DPAD_KEYS[i],
                self.prev_dpad_down[i],
                cur_dpad[i],
            );
            self.prev_dpad_down[i] = cur_dpad[i];
        }

        // Virtual action buttons.
        let layout = self.layout();
        for (idx, btn) in layout.buttons.iter().enumerate() {
            let down = self.button_touches.iter().any(|(_, b)| *b == idx);
            let prev = self.prev_button_down[idx];
            for &key in btn.keys {
                apply_virtual_key_edge(key_states, key, prev, down);
            }
            self.prev_button_down[idx] = down;
        }
    }

    /// Render the toggle pill and (when visible) the virtual stick + buttons
    /// onto ImGui's foreground draw list.
    pub fn draw_overlay(&self, ui: &imgui::Ui) {
        let draw = ui.get_foreground_draw_list();
        let layout = self.layout();

        // Top-right `[Pad]` toggle pill.
        let pill_bg = if self.visible {
            [0.18, 0.45, 0.72, 0.72]
        } else {
            [0.12, 0.12, 0.14, 0.45]
        };
        let pill_border = [1.0, 1.0, 1.0, 0.45];
        draw.add_rect(layout.toggle_min, layout.toggle_max, pill_bg)
            .rounding(8.0)
            .filled(true)
            .build();
        draw.add_rect(layout.toggle_min, layout.toggle_max, pill_border)
            .rounding(8.0)
            .thickness(1.2)
            .build();
        let label = if self.visible { "Pad*" } else { "Pad" };
        let text_size = ui.calc_text_size(label);
        let text_pos = [
            (layout.toggle_min[0] + layout.toggle_max[0] - text_size[0]) * 0.5,
            (layout.toggle_min[1] + layout.toggle_max[1] - text_size[1]) * 0.5,
        ];
        draw.add_text(text_pos, [1.0, 1.0, 1.0, 0.9], label);

        if !self.visible {
            return;
        }

        // Left virtual thumbstick base + knob.
        let base_col = [0.15, 0.15, 0.18, 0.35];
        let ring_col = [1.0, 1.0, 1.0, 0.42];
        draw.add_circle(layout.stick_center, layout.stick_radius, base_col)
            .filled(true)
            .num_segments(32)
            .build();
        draw.add_circle(layout.stick_center, layout.stick_radius, ring_col)
            .thickness(2.0)
            .num_segments(32)
            .build();

        let knob_center = [
            layout.stick_center[0] + self.stick_axis[0] * layout.stick_radius * 0.65,
            layout.stick_center[1] - self.stick_axis[1] * layout.stick_radius * 0.65,
        ];
        let knob_col = if self.stick_touch.is_some() {
            [0.95, 0.95, 1.0, 0.72]
        } else {
            [0.85, 0.85, 0.9, 0.48]
        };
        draw.add_circle(knob_center, layout.knob_radius, knob_col)
            .filled(true)
            .num_segments(24)
            .build();

        // Right action buttons.
        for (idx, btn) in layout.buttons.iter().enumerate() {
            let down = self.button_touches.iter().any(|(_, b)| *b == idx);
            let fill = if down {
                [0.25, 0.58, 0.88, 0.72]
            } else {
                [0.15, 0.15, 0.18, 0.42]
            };
            draw.add_circle(btn.center, btn.radius, fill)
                .filled(true)
                .num_segments(28)
                .build();
            draw.add_circle(btn.center, btn.radius, ring_col)
                .thickness(1.8)
                .num_segments(28)
                .build();

            let ts = ui.calc_text_size(btn.label);
            draw.add_text(
                [btn.center[0] - ts[0] * 0.5, btn.center[1] - ts[1] * 0.5],
                [1.0, 1.0, 1.0, 0.92],
                btn.label,
            );
        }
    }
}

fn apply_virtual_key_edge(key_states: &mut [KeyState], key: Key, prev_down: bool, cur_down: bool) {
    let slot = &mut key_states[key as usize];
    if cur_down && !prev_down {
        slot.set_down(true);
        slot.set_pressed(true);
    } else if !cur_down && prev_down {
        slot.set_down(false);
        slot.set_released(true);
    } else if cur_down {
        slot.set_down(true);
    }
}

fn point_in_rect(p: [f32; 2], min: [f32; 2], max: [f32; 2]) -> bool {
    p[0] >= min[0] && p[0] <= max[0] && p[1] >= min[1] && p[1] <= max[1]
}

fn point_in_circle(p: [f32; 2], center: [f32; 2], radius: f32) -> bool {
    let dx = p[0] - center[0];
    let dy = p[1] - center[1];
    dx * dx + dy * dy <= radius * radius
}

#[cfg(test)]
mod tests {
    use super::*;

    fn empty_keys() -> Vec<KeyState> {
        vec![KeyState::new(false, false, false); Key::Unknown as usize + 1]
    }

    fn empty_axes() -> Vec<AxisState> {
        vec![AxisState::new(); Axis::Unknown as usize + 1]
    }

    #[test]
    fn toggle_pill_shows_and_hides_overlay() {
        let mut tc = TouchControls::new();
        tc.set_display_size(844.0, 390.0);
        assert!(!tc.is_visible());

        let layout = tc.layout();
        let pill_center = [
            (layout.toggle_min[0] + layout.toggle_max[0]) * 0.5,
            (layout.toggle_min[1] + layout.toggle_max[1]) * 0.5,
        ];
        assert!(tc.handle_touch(1, TouchEventPhase::Started, pill_center));
        assert!(tc.is_touch_captured(1));
        assert!(tc.handle_touch(1, TouchEventPhase::Ended, pill_center));
        assert!(tc.is_visible());
        assert!(!tc.is_touch_captured(1));

        // Second tap hides it again.
        assert!(tc.handle_touch(2, TouchEventPhase::Started, pill_center));
        assert!(tc.handle_touch(2, TouchEventPhase::Ended, pill_center));
        assert!(!tc.is_visible());
    }

    #[test]
    fn multitouch_stick_and_button_work_independently() {
        let mut tc = TouchControls::new();
        tc.set_display_size(844.0, 390.0);
        tc.set_visible(true);
        let layout = tc.layout();

        // Finger 10 grabs the left thumbstick and pushes straight UP (negative screen Y).
        assert!(tc.handle_touch(10, TouchEventPhase::Started, layout.stick_center));
        assert!(tc.handle_touch(
            10,
            TouchEventPhase::Moved,
            [layout.stick_center[0], layout.stick_center[1] - 200.0]
        ));
        assert!((tc.stick_axis()[0]).abs() < 1e-4);
        assert!((tc.stick_axis()[1] - 1.0).abs() < 1e-4);

        // Finger 20 taps button A simultaneously.
        let a_pos = layout.buttons[0].center;
        assert!(tc.handle_touch(20, TouchEventPhase::Started, a_pos));

        // Finger 30 taps the middle of the screen -> NOT captured (passes to ImGui/camera).
        assert!(!tc.handle_touch(30, TouchEventPhase::Started, [422.0, 195.0]));

        let mut keys = empty_keys();
        let mut axes = empty_axes();
        tc.apply_to_input(&mut keys, &mut axes);
        assert!((axes[Axis::LeftStickY as usize].value() - 1.0).abs() < 1e-4);
        assert!(keys[Key::GamePadDPadUp as usize].pressed());
        assert!(keys[Key::GamePadSouth as usize].pressed());
        assert!(keys[Key::Space as usize].pressed());

        // Release finger 20 while finger 10 still holds the stick.
        assert!(tc.handle_touch(20, TouchEventPhase::Ended, a_pos));
        for k in &mut keys {
            k.reset_action();
        }
        tc.apply_to_input(&mut keys, &mut axes);
        assert!(keys[Key::GamePadSouth as usize].released());
        assert!(!keys[Key::GamePadSouth as usize].is_down());
        assert!((axes[Axis::LeftStickY as usize].value() - 1.0).abs() < 1e-4);

        // Release finger 10 -> stick returns to zero and D-Pad Up releases.
        assert!(tc.handle_touch(10, TouchEventPhase::Ended, layout.stick_center));
        for k in &mut keys {
            k.reset_action();
        }
        tc.apply_to_input(&mut keys, &mut axes);
        assert_eq!(tc.stick_axis(), [0.0, 0.0]);
        assert!(keys[Key::GamePadDPadUp as usize].released());
    }
}
