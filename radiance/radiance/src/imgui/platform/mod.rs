#[cfg(vita)]
mod vita;
#[cfg(windows)]
mod windows;
#[cfg(any(linux, macos, android))]
mod winit;

#[cfg(any(linux, macos, android))]
pub use self::winit::ImguiPlatform;
#[cfg(vita)]
pub use vita::ImguiPlatform;
#[cfg(ps2)]
mod ps2;
#[cfg(ps2)]
pub use ps2::ImguiPlatform;
#[cfg(windows)]
pub use windows::ImguiPlatform;
