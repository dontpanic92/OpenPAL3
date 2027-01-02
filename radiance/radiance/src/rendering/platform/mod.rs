#[cfg(vita)]
mod dummy;
#[cfg(ohos)]
mod ohos;
#[cfg(windows)]
mod windows;

#[cfg(any(linux, macos, ios, android))]
pub use ::winit::window::Window;
#[cfg(windows)]
pub use windows::Window;

#[cfg(vita)]
pub use dummy::Window;
#[cfg(ohos)]
pub use ohos::Window;

#[cfg(wgpu_web)]
pub struct Window;
