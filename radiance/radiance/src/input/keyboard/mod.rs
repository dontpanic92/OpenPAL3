#[cfg(any(vita, ohos, wgpu_web))]
mod nop;
#[cfg(windows)]
mod windows;
#[cfg(any(linux, macos, ios, android))]
mod winit;

#[cfg(any(linux, macos, ios, android))]
pub use self::winit::KeyboardInput;
#[cfg(any(vita, ohos, wgpu_web))]
pub use nop::KeyboardInput;
#[cfg(windows)]
pub use windows::KeyboardInput;
