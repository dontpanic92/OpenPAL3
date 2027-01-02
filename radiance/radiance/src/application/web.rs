//! Browser worker platform: asynchronous host loop, synchronous game tick.
use crate::input::Key;
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

#[derive(Clone, Copy, Debug)]
pub enum WebEvent {
    Key(Key, bool),
    Mouse {
        kind: u32,
        x: f32,
        y: f32,
        value: f32,
    },
}

thread_local! {
    static EVENTS: RefCell<Vec<WebEvent>> = const { RefCell::new(Vec::new()) };
}

pub fn web_key(name: &str, down: bool) {
    if let Some(key) = Key::from_name(name) {
        EVENTS.with(|events| events.borrow_mut().push(WebEvent::Key(key, down)));
    }
}

pub fn web_mouse(kind: u32, x: f32, y: f32, value: f32) {
    EVENTS.with(|events| events.borrow_mut().push(WebEvent::Mouse { kind, x, y, value }));
}



#[wasm_bindgen::prelude::wasm_bindgen(inline_js = "export function web_title(title) { self.postMessage({type:'title',message:title}); }")]
extern "C" { fn web_title(title: &str); }


type Callback = Box<dyn FnMut(&[WebEvent])>;

pub struct Platform {
    event_loop: EventLoop,
}

#[derive(Clone)]
pub(super) struct EventLoop {
    quit_requested: Rc<Cell<bool>>,
    callbacks: Rc<RefCell<Vec<Callback>>>,
}

impl Platform {
    pub fn new() -> Self {
        Self {
            event_loop: EventLoop {
                quit_requested: Rc::new(Cell::new(false)),
                callbacks: Rc::new(RefCell::new(Vec::new())),
            },
        }
    }
    pub fn initialize(&mut self) {}
    pub(super) fn event_loop(&self) -> EventLoop {
        self.event_loop.clone()
    }
    pub fn request_exit(&self) {
        self.event_loop.quit_requested.set(true);
    }
    pub fn set_title(&self, title: &str) {
                web_title(title);
    }
    pub fn dpi_scale(&self) -> f32 {
        1.
    }
    pub fn logical_inner_extent(&self) -> Option<(u32, u32)> {
        Some((960, 720))
    }
    pub fn show_error_dialog(_title: &str, msg: &str) {
        log::error!("panic: {msg}");
    }
    pub fn add_input_callback(&mut self, callback: Callback) {
        self.event_loop.callbacks.borrow_mut().push(callback);
    }
}

struct LoopState {
    event_loop: EventLoop,
    update: Box<dyn FnMut()>,
}
thread_local! {
    static LOOP: RefCell<Option<LoopState>> = const { RefCell::new(None) };
}

pub fn web_tick() -> bool {
    LOOP.with(|slot| {
        let Some(mut state) = slot.borrow_mut().take() else { return false };
        if state.event_loop.quit_requested.get() { return false }
        let events = EVENTS.with(|events| std::mem::take(&mut *events.borrow_mut()));
        if !events.is_empty() {
            for callback in state.event_loop.callbacks.borrow_mut().iter_mut() { callback(&events); }
        }
        (state.update)();
        if !state.event_loop.quit_requested.get() {
            slot.replace(Some(state));
            true
        } else { false }
    })
}

pub fn web_stop() { LOOP.with(|slot| { slot.borrow_mut().take(); }); }

impl EventLoop {
        pub(super) fn run(self, update_engine: impl FnMut() + 'static) {
        LOOP.with(|slot| { slot.replace(Some(LoopState { event_loop: self, update: Box::new(update_engine) })); });
    }

}
