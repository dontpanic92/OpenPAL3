#[cfg(ohos)]
mod ohos;
#[cfg(vita)]
mod vita;
#[cfg(windows)]
mod windows;
#[cfg(any(linux, macos))]
mod winit;
#[cfg(any(ios, android))]
mod winit_mobile;

#[cfg(ohos)]
pub use self::ohos::ImguiPlatform;
#[cfg(any(linux, macos))]
pub use self::winit::ImguiPlatform;
#[cfg(any(ios, android))]
pub use self::winit_mobile::ImguiPlatform;
#[cfg(vita)]
pub use vita::ImguiPlatform;
#[cfg(windows)]
pub use windows::ImguiPlatform;

#[cfg(wgpu_web)]
mod web;
#[cfg(wgpu_web)]
pub use web::ImguiPlatform;
