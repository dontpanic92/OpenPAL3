mod application;
pub mod utils;

#[cfg(ohos)]
mod ohos;
#[cfg(vita)]
mod vita;
#[cfg(windows)]
mod windows;
#[cfg(any(linux, macos, ios, android))]
mod winit;

#[cfg(ohos)]
pub use self::ohos::{
    OHOS_MOUSE_LEFT_DOWN, OHOS_MOUSE_LEFT_UP, OHOS_MOUSE_MIDDLE_DOWN, OHOS_MOUSE_MIDDLE_UP,
    OHOS_MOUSE_MOVE, OHOS_MOUSE_RIGHT_DOWN, OHOS_MOUSE_RIGHT_UP, OHOS_MOUSE_WHEEL, OhosMouseEvent,
    OhosTouchEvent, Platform,
};
#[cfg(android)]
pub use self::winit::{AndroidApp, android_app, initialize_android_app};
#[cfg(any(linux, macos, ios, android))]
pub use self::winit::{LifecycleEvent, Platform};
#[cfg(vita)]
pub use vita::Platform;
#[cfg(windows)]
pub use windows::Platform;

pub use application::{Application, EngineReadyCallback, IApplicationExt};

#[cfg(wgpu_web)]
mod web;
#[cfg(wgpu_web)]
pub use web::{Platform, WebEvent};

#[cfg(wgpu_web)]
pub use web::{web_key, web_mouse, web_stop, web_tick};
