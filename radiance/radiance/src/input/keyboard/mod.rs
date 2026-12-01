#[cfg(any(vita, ps2))]
mod nop;
#[cfg(windows)]
mod windows;
#[cfg(any(linux, macos, android))]
mod winit;

#[cfg(any(linux, macos, android))]
pub use self::winit::KeyboardInput;
#[cfg(vita)]
pub use nop::KeyboardInput;
#[cfg(ps2)]
pub use nop::KeyboardInput;
#[cfg(windows)]
pub use windows::KeyboardInput;
