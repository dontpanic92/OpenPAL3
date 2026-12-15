#[cfg(vita)]
mod nop;
#[cfg(windows)]
mod windows;
#[cfg(any(linux, macos, ios, android))]
mod winit;

#[cfg(any(linux, macos, ios, android))]
pub use self::winit::MouseInput;
#[cfg(vita)]
pub use nop::MouseInput;
#[cfg(windows)]
pub use windows::MouseInput;
