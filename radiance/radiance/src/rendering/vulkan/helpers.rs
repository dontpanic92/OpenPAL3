use ash;
use ash::vk;
use std::ffi::CStr;
use std::os::raw::{c_char, c_void};

#[cfg(target_os = "macos")]
pub fn instance_extension_names() -> Vec<*const c_char> {
    vec![
        ash::khr::surface::NAME.as_ptr(),
        ash::ext::metal_surface::NAME.as_ptr(),
        ash::ext::debug_utils::NAME.as_ptr(),
        ash::khr::portability_enumeration::NAME.as_ptr(),
        ash::khr::get_physical_device_properties2::NAME.as_ptr(),
    ]
}
#[cfg(target_os = "ios")]
pub fn instance_extension_names() -> Vec<*const c_char> {
    vec![
        ash::khr::surface::NAME.as_ptr(),
        ash::ext::metal_surface::NAME.as_ptr(),
        ash::khr::get_physical_device_properties2::NAME.as_ptr(),
    ]
}
#[cfg(linux)]
pub fn instance_extension_names(surface_extensions: &[*const c_char]) -> Vec<*const c_char> {
    let mut extensions = vec![ash::ext::debug_utils::NAME.as_ptr()];
    if surface_extensions.is_empty() {
        extensions.push(ash::khr::surface::NAME.as_ptr());
    } else {
        extensions.extend_from_slice(surface_extensions);
    }
    extensions
}
#[cfg(ohos)]
pub fn instance_extension_names() -> Vec<*const c_char> {
    use std::ffi::CString;
    static VK_OHOS_SURFACE: std::sync::OnceLock<CString> = std::sync::OnceLock::new();
    vec![
        ash::khr::surface::NAME.as_ptr(),
        VK_OHOS_SURFACE
            .get_or_init(|| CString::new("VK_OHOS_surface").unwrap())
            .as_ptr(),
    ]
}
#[cfg(target_os = "android")]
pub fn instance_extension_names() -> Vec<*const c_char> {
    vec![
        ash::khr::surface::NAME.as_ptr(),
        ash::khr::android_surface::NAME.as_ptr(),
    ]
}
#[cfg(target_os = "windows")]
pub fn instance_extension_names() -> Vec<*const c_char> {
    vec![
        ash::khr::surface::NAME.as_ptr(),
        ash::khr::win32_surface::NAME.as_ptr(),
        ash::ext::debug_utils::NAME.as_ptr(),
    ]
}

pub fn device_extension_names() -> Vec<*const c_char> {
    vec![ash::khr::swapchain::NAME.as_ptr()]
}

pub unsafe extern "system" fn debug_callback(
    _message_severity: vk::DebugUtilsMessageSeverityFlagsEXT,
    _message_type: vk::DebugUtilsMessageTypeFlagsEXT,
    p_callback_data: *const vk::DebugUtilsMessengerCallbackDataEXT,
    _p_user_data: *mut c_void,
) -> vk::Bool32 {
    unsafe {
        let message = CStr::from_ptr((*p_callback_data).p_message);
        println!("validation layer: {:?}", message);

        vk::FALSE
    }
}
