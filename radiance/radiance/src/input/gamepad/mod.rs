#[cfg(any(windows, linux, macos, android))]
mod gilrs;
#[cfg(any(ios, ohos, wgpu_web))]
mod nop;
#[cfg(vita)]
mod vita;

#[cfg(any(windows, linux, macos, android))]
pub use self::gilrs::GilrsInput as GamepadInput;
#[cfg(any(ios, ohos, wgpu_web))]
pub use self::nop::NopGamepadInput as GamepadInput;
#[cfg(vita)]
pub use vita::VitaGamepadInput as GamepadInput;
