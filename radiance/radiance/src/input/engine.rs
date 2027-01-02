use std::{
    cell::RefCell,
    mem::swap,
    rc::{Rc, Weak},
};

#[cfg(windows)]
use windows_sys::Win32::{
    Foundation::{HWND, POINT},
    Graphics::Gdi::ScreenToClient,
    UI::WindowsAndMessaging as winuser,
};

use crate::application::Platform;

use super::{
    Axis, AxisState, InputEngine, InputEngineInternal, Key, KeyState, MouseButton,
    gamepad::GamepadInput, keyboard::KeyboardInput, mouse::MouseInput,
};

pub struct CoreInputEngine {
    input_engine: Weak<RefCell<CoreInputEngine>>,
    last_key_states: Box<Vec<KeyState>>,
    key_states: Box<Vec<KeyState>>,
    axis_states: Box<Vec<AxisState>>,

    // Per-frame mouse state. `last_*` are written by the platform
    // message callback; the public `*_states`/`*_delta`/`*_wheel`
    // values are flipped in via `update()` so the script sees a
    // stable snapshot for the whole frame.
    last_mouse_button_states: Box<Vec<KeyState>>,
    mouse_button_states: Box<Vec<KeyState>>,
    last_mouse_delta: (f32, f32),
    mouse_delta: (f32, f32),
    last_mouse_wheel: f32,
    mouse_wheel: f32,

    #[cfg(wgpu_web)]
    web_cursor: Option<(i32, i32)>,
    keyboard: KeyboardInput,
    gamepad: GamepadInput,
    mouse: MouseInput,
    #[cfg(windows)]
    hwnd: HWND,
    #[cfg(any(ios, android))]
    touch_controls: Rc<RefCell<super::TouchControls>>,
}

impl CoreInputEngine {
    pub fn new(platform: &mut Platform) -> Rc<RefCell<CoreInputEngine>> {
        #[cfg(windows)]
        let hwnd = platform.hwnd();
        let engine = Rc::new(RefCell::new(CoreInputEngine {
            input_engine: Weak::new(),
            last_key_states: Box::new(vec![
                KeyState::new(false, false, false);
                Key::Unknown as usize + 1
            ]),
            key_states: Box::new(vec![
                KeyState::new(false, false, false);
                Key::Unknown as usize + 1
            ]),
            axis_states: Box::new(vec![AxisState::new(); Axis::Unknown as usize + 1]),
            last_mouse_button_states: Box::new(vec![
                KeyState::new(false, false, false);
                MouseButton::Unknown as usize + 1
            ]),
            mouse_button_states: Box::new(vec![
                KeyState::new(false, false, false);
                MouseButton::Unknown as usize + 1
            ]),
            last_mouse_delta: (0.0, 0.0),
            mouse_delta: (0.0, 0.0),
            last_mouse_wheel: 0.0,
            mouse_wheel: 0.0,
            #[cfg(wgpu_web)]
            web_cursor: None,
            keyboard: KeyboardInput,
            gamepad: GamepadInput::new(),
            mouse: MouseInput::new(),
            #[cfg(windows)]
            hwnd,
            #[cfg(any(ios, android))]
            touch_controls: platform.touch_controls(),
        }));

        engine.borrow_mut().input_engine = Rc::downgrade(&engine);
        Self::append_message_callback_to(engine.clone(), platform);
        engine
    }

    fn append_message_callback_to(_self: Rc<RefCell<Self>>, platform: &mut Platform) {
        #[cfg(wgpu_web)]
        {
            use crate::application::WebEvent;
            platform.add_input_callback(Box::new(move |events| {
                let mut me = _self.borrow_mut();
                for event in events {
                    match *event {
                        WebEvent::Key(key, down) => {
                            let state = &mut me.last_key_states[key as usize];
                            if state.is_down() != down {
                                state.set_down(down);
                                if down {
                                    state.set_pressed(true);
                                } else {
                                    state.set_released(true);
                                }
                            }
                        }
                        WebEvent::Mouse { kind, x, y, value } => {
                            if let Some((px, py)) = me.web_cursor {
                                if kind == 0 {
                                    me.last_mouse_delta.0 += x - px as f32;
                                    me.last_mouse_delta.1 += y - py as f32;
                                }
                            }
                            me.web_cursor = Some((x as i32, y as i32));
                            if kind == 7 {
                                me.last_mouse_wheel += value;
                            } else if (1..=6).contains(&kind) {
                                let button = match (kind - 1) / 2 {
                                    0 => MouseButton::Left,
                                    1 => MouseButton::Right,
                                    _ => MouseButton::Middle,
                                };
                                let down = kind % 2 == 1;
                                let state = &mut me.last_mouse_button_states[button as usize];
                                if state.is_down() != down {
                                    state.set_down(down);
                                    if down {
                                        state.set_pressed(true);
                                    } else {
                                        state.set_released(true);
                                    }
                                }
                            }
                        }
                    }
                }
            }));
        }

        #[cfg(ohos)]
        {
            let input_self = _self.clone();
            platform.add_touch_callback(Box::new(move |touches| {
                let mut me = input_self.borrow_mut();
                let CoreInputEngine {
                    last_mouse_button_states,
                    last_mouse_delta,
                    mouse,
                    ..
                } = &mut *me;
                mouse.process_ohos_touches(last_mouse_button_states, last_mouse_delta, touches);
            }));

            let input_self = _self.clone();
            platform.add_mouse_callback(Box::new(move |events| {
                let mut me = input_self.borrow_mut();
                let CoreInputEngine {
                    last_mouse_button_states,
                    last_mouse_delta,
                    last_mouse_wheel,
                    mouse,
                    ..
                } = &mut *me;
                mouse.process_ohos_mouse(
                    last_mouse_button_states,
                    last_mouse_delta,
                    last_mouse_wheel,
                    events,
                );
            }));
        }

        #[cfg(windows)]
        platform.add_message_callback(Box::new(move |msg| {
            _self.borrow_mut().message_callback(msg)
        }));

        #[cfg(any(linux, macos, ios, android))]
        {
            #[cfg(any(ios, android))]
            let window = platform.get_window().clone();
            let window_self = _self.clone();
            platform.add_window_event_callback(Box::new(move |_window_id, event| {
                let mut me = window_self.borrow_mut();
                {
                    let CoreInputEngine {
                        last_key_states,
                        last_mouse_button_states,
                        last_mouse_wheel,
                        keyboard,
                        mouse,
                        ..
                    } = &mut *me;
                    keyboard.process_window_event(last_key_states, event);
                    mouse.process_window_event(last_mouse_button_states, last_mouse_wheel, event);
                }

                #[cfg(any(ios, android))]
                if let winit::event::WindowEvent::Touch(touch) = event {
                    let scale = window.scale_factor().max(1.0) as f32;
                    let lx = touch.location.x as f32 / scale;
                    let ly = touch.location.y as f32 / scale;
                    let phase = match touch.phase {
                        winit::event::TouchPhase::Started => super::TouchEventPhase::Started,
                        winit::event::TouchPhase::Moved => super::TouchEventPhase::Moved,
                        winit::event::TouchPhase::Ended => super::TouchEventPhase::Ended,
                        winit::event::TouchPhase::Cancelled => super::TouchEventPhase::Cancelled,
                    };
                    if !me
                        .touch_controls
                        .borrow_mut()
                        .handle_touch(touch.id, phase, [lx, ly])
                    {
                        let CoreInputEngine {
                            last_mouse_button_states,
                            last_mouse_delta,
                            mouse,
                            ..
                        } = &mut *me;
                        mouse.process_touch_event(
                            last_mouse_button_states,
                            last_mouse_delta,
                            touch.id,
                            touch.phase,
                            (lx, ly),
                        );
                    }
                }
            }));

            let device_self = _self;
            platform.add_device_event_callback(Box::new(move |_device_id, event| {
                let mut me = device_self.borrow_mut();
                let CoreInputEngine {
                    last_key_states,
                    last_mouse_delta,
                    keyboard,
                    mouse,
                    ..
                } = &mut *me;
                keyboard.process_device_event(last_key_states, event);
                mouse.process_device_event(last_mouse_delta, event);
            }));
        }
    }

    #[cfg(windows)]
    fn message_callback(&mut self, msg: &winuser::MSG) {
        self.keyboard
            .process_message(&mut self.last_key_states, msg);
        self.mouse.process_message(
            &mut self.last_mouse_button_states,
            &mut self.last_mouse_delta,
            &mut self.last_mouse_wheel,
            msg,
        );
    }
}

impl InputEngine for CoreInputEngine {
    fn get_key_state(&self, key: Key) -> KeyState {
        self.key_states[key as usize]
    }

    fn get_axis_state(&self, axis: Axis) -> AxisState {
        self.axis_states[axis as usize]
    }

    fn get_mouse_button_state(&self, button: MouseButton) -> KeyState {
        self.mouse_button_states[button as usize]
    }

    fn get_mouse_delta(&self) -> (f32, f32) {
        self.mouse_delta
    }

    fn get_mouse_wheel(&self) -> f32 {
        self.mouse_wheel
    }

    #[cfg(wgpu_web)]
    fn get_client_cursor_pos(&self) -> Option<(i32, i32)> {
        self.web_cursor
    }

    #[cfg(ohos)]
    fn get_client_cursor_pos(&self) -> Option<(i32, i32)> {
        self.mouse.cursor_pos()
    }

    #[cfg(windows)]
    fn get_client_cursor_pos(&self) -> Option<(i32, i32)> {
        if self.hwnd.is_null() {
            return None;
        }
        let mut pt = POINT { x: 0, y: 0 };
        // Fresh poll without clamping, DPI rescaling, or half-pixel offset.
        unsafe {
            if winuser::GetCursorPos(&mut pt) == 0 {
                return None;
            }
            if ScreenToClient(self.hwnd, &mut pt) == 0 {
                return None;
            }
        }
        Some((pt.x, pt.y))
    }
}

impl InputEngineInternal for CoreInputEngine {
    fn update(&mut self, _delta_sec: f32) {
        self.gamepad
            .process_message(&mut self.last_key_states, &mut self.axis_states);
        #[cfg(any(ios, android))]
        self.touch_controls
            .borrow_mut()
            .apply_to_input(&mut self.last_key_states, &mut self.axis_states);
        #[cfg(ohos)]
        {
            // Virtual gamepad / skip button synthetic input: the OHOS
            // keyboard/gamepad backends are no-ops, so overlay the injected
            // state here before the published frame state is swapped in.
            super::ohos_input::apply_key_overlay(&mut self.last_key_states, &self.key_states);
            super::ohos_input::apply_axis_overlay(&mut self.axis_states);
        }

        swap(&mut self.key_states, &mut self.last_key_states);
        for (next_state, cur_state) in self
            .last_key_states
            .iter_mut()
            .zip(self.key_states.iter_mut())
        {
            next_state.reset_action();
            next_state.set_down(cur_state.is_down());
        }

        // Flip mouse button states the same way: callers see this
        // frame's pressed/released, and the next-frame buffer carries
        // forward only the held-down flags.
        swap(
            &mut self.mouse_button_states,
            &mut self.last_mouse_button_states,
        );
        for (next_state, cur_state) in self
            .last_mouse_button_states
            .iter_mut()
            .zip(self.mouse_button_states.iter_mut())
        {
            next_state.reset_action();
            next_state.set_down(cur_state.is_down());
        }

        // Mouse motion / wheel are pure per-frame deltas: publish what
        // accumulated since the previous update and reset the writer.
        self.mouse_delta = self.last_mouse_delta;
        self.last_mouse_delta = (0.0, 0.0);
        self.mouse_wheel = self.last_mouse_wheel;
        self.last_mouse_wheel = 0.0;
    }

    fn as_input_engine(&self) -> Rc<RefCell<dyn InputEngine>> {
        self.input_engine.upgrade().unwrap()
    }
}
