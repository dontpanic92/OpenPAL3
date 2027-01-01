#[cfg(any(vita, ohos))]
mod nop;
#[cfg(windows)]
mod windows;
#[cfg(any(linux, macos, ios, android))]
mod winit;

#[cfg(any(linux, macos, ios, android))]
pub use self::winit::MouseInput;
#[cfg(any(vita, ohos))]
pub use nop::MouseInput;
#[cfg(windows)]
pub use windows::MouseInput;
