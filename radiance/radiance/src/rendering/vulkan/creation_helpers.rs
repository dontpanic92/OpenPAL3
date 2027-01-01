use super::error::VulkanBackendError;
use super::helpers;
use super::image_view::ImageView;
use crate::constants;
use crate::rendering::Window;
use ash::khr::surface::Instance as Surface;
use ash::khr::swapchain::Device as Swapchain;
use ash::prelude::VkResult;
use ash::vk::{
    Extent2D, PhysicalDevice, PresentModeKHR, SurfaceCapabilitiesKHR, SurfaceFormatKHR, SurfaceKHR,
    SwapchainKHR, make_api_version,
};
use ash::{Device, Entry, Instance, vk};
use std::error::Error;
use std::ffi::CString;
use std::os::raw::c_char;
use std::rc::Rc;

pub fn create_instance(entry: &Entry, _surface_extensions: &[*const c_char]) -> VkResult<Instance> {
    let name = CString::new(constants::STR_ENGINE_NAME).unwrap();
    let app_info = vk::ApplicationInfo::default()
        .api_version(make_api_version(0, 1, 0, 0))
        .engine_name(&name);
    #[cfg(linux)]
    let extension_names = helpers::instance_extension_names(_surface_extensions);
    #[cfg(not(linux))]
    let extension_names = helpers::instance_extension_names();
    let layer_names = enabled_layer_names();
    let flags = if cfg!(target_os = "macos") {
        ash::vk::InstanceCreateFlags::ENUMERATE_PORTABILITY_KHR
    } else {
        ash::vk::InstanceCreateFlags::default()
    };

    let create_info = vk::InstanceCreateInfo::default()
        .application_info(&app_info)
        .enabled_extension_names(&extension_names)
        .enabled_layer_names(&layer_names[..])
        .flags(flags);
    unsafe { entry.create_instance(&create_info, None) }
}

pub fn get_physical_device(instance: &Instance) -> Result<PhysicalDevice, Box<dyn Error>> {
    let physical_devices = unsafe { instance.enumerate_physical_devices()? };
    if physical_devices.is_empty() {
        return Err(VulkanBackendError::NoVulkanDeviceFound)?;
    }

    Ok(physical_devices[0])
}

#[cfg(target_os = "windows")]
pub fn create_surface(
    entry: &Entry,
    instance: &Instance,
    window: &Window,
) -> VkResult<vk::SurfaceKHR> {
    use ash::vk::{HINSTANCE, HWND};

    let win32surface_entry = ash::khr::win32_surface::Instance::new(entry, instance);
    let instance =
        unsafe { windows_sys::Win32::System::LibraryLoader::GetModuleHandleW(std::ptr::null()) };
    let create_info = vk::Win32SurfaceCreateInfoKHR::default()
        .hinstance(instance as HINSTANCE)
        .hwnd(window.hwnd as HWND);
    unsafe { win32surface_entry.create_win32_surface(&create_info, None) }
}

#[cfg(ohos)]
pub fn create_surface(
    _entry: &Entry,
    instance: &Instance,
    window: &Window,
) -> VkResult<vk::SurfaceKHR> {
    // ash 0.38 does not generate the VK_OHOS_surface extension, so declare
    // the minimal OHOS struct and entry point directly. `vkCreateSurfaceOHOS`
    // is exported by libvulkan.so on HarmonyOS.
    #[repr(C)]
    struct VkSurfaceCreateInfoOHOS {
        s_type: vk::StructureType,
        p_next: *const std::ffi::c_void,
        flags: u32,
        window: *mut std::ffi::c_void,
    }
    unsafe extern "system" {
        fn vkCreateSurfaceOHOS(
            instance: vk::Instance,
            p_create_info: *const VkSurfaceCreateInfoOHOS,
            p_allocator: *const std::ffi::c_void,
            p_surface: *mut vk::SurfaceKHR,
        ) -> vk::Result;
    }
    let info = VkSurfaceCreateInfoOHOS {
        // VK_STRUCTURE_TYPE_SURFACE_CREATE_INFO_OHOS (ash 0.38 has no constant)
        s_type: unsafe { std::mem::transmute::<i32, vk::StructureType>(1000685000) },
        p_next: std::ptr::null(),
        flags: 0,
        window: window.native_window,
    };
    let mut surface = vk::SurfaceKHR::null();
    let res =
        unsafe { vkCreateSurfaceOHOS(instance.handle(), &info, std::ptr::null(), &mut surface) };
    if res == vk::Result::SUCCESS {
        Ok(surface)
    } else {
        Err(res)
    }
}

#[cfg(not(any(target_os = "windows", ohos)))]
pub fn create_surface(
    entry: &Entry,
    instance: &Instance,
    window: &Window,
) -> VkResult<vk::SurfaceKHR> {
    unsafe {
        use winit::raw_window_handle::{HasDisplayHandle, HasWindowHandle};

        ash_window::create_surface(
            entry,
            instance,
            window
                .display_handle()
                .map_err(|_| vk::Result::ERROR_SURFACE_LOST_KHR)?
                .as_raw(),
            window
                .window_handle()
                .map_err(|_| vk::Result::ERROR_SURFACE_LOST_KHR)?
                .as_raw(),
            None,
        )
    }
}

pub fn get_graphics_queue_family_index(
    instance: &Instance,
    physical_device: PhysicalDevice,
    surface_entry: &Surface,
    surface: SurfaceKHR,
) -> Result<u32, Box<dyn Error>> {
    let queue_properties =
        unsafe { instance.get_physical_device_queue_family_properties(physical_device) };
    for (index, properties) in queue_properties.iter().enumerate() {
        if properties.queue_flags.contains(vk::QueueFlags::GRAPHICS)
            && unsafe {
                surface_entry.get_physical_device_surface_support(
                    physical_device,
                    index as u32,
                    surface,
                )?
            }
        {
            return Ok(index as u32);
        }
    }
    Err(VulkanBackendError::NoGraphicQueueFound.into())
}

pub fn create_device(
    instance: &Instance,
    physical_device: PhysicalDevice,
    graphic_queue_family_index: u32,
) -> VkResult<Device> {
    let priorities = [0.5 as f32];
    let queue_create_info = vk::DeviceQueueCreateInfo::default()
        .queue_family_index(graphic_queue_family_index)
        .queue_priorities(&priorities);
    let extension_names = helpers::device_extension_names();
    let queue_create_info = [queue_create_info];
    let physical_device_features = vk::PhysicalDeviceFeatures::default().sampler_anisotropy(true);
    let create_info = vk::DeviceCreateInfo::default()
        .queue_create_infos(&queue_create_info)
        .enabled_extension_names(&extension_names)
        .enabled_features(&physical_device_features);
    unsafe { instance.create_device(physical_device, &create_info, None) }
}

pub fn get_surface_format(
    physical_device: PhysicalDevice,
    surface_entry: &Surface,
    surface: SurfaceKHR,
) -> Result<SurfaceFormatKHR, Box<dyn Error>> {
    let formats =
        unsafe { surface_entry.get_physical_device_surface_formats(physical_device, surface)? };

    if formats.len() == 0 {
        return Err(VulkanBackendError::NoSurfaceFormatSupported)?;
    }

    let default = formats[0];
    Ok(formats
        .into_iter()
        .find(|f| {
            f.color_space == vk::ColorSpaceKHR::SRGB_NONLINEAR
                && f.format == vk::Format::B8G8R8A8_UNORM
        })
        .unwrap_or(default))
}

pub fn get_present_mode(
    physical_device: PhysicalDevice,
    surface_entry: &Surface,
    surface: SurfaceKHR,
) -> Result<PresentModeKHR, Box<dyn Error>> {
    let present_modes = unsafe {
        surface_entry.get_physical_device_surface_present_modes(physical_device, surface)?
    };

    if present_modes.len() == 0 {
        return Err(VulkanBackendError::NoSurfacePresentModeSupported)?;
    }

    Ok(present_modes
        .into_iter()
        .find(|f| f == &vk::PresentModeKHR::MAILBOX)
        .unwrap_or(vk::PresentModeKHR::FIFO))
}

pub fn create_image_views(
    device: &Rc<super::device::Device>,
    images: &Vec<vk::Image>,
    format: SurfaceFormatKHR,
) -> VkResult<Vec<ImageView>> {
    images
        .iter()
        .map(|image| ImageView::new_color_image_view(device.clone(), *image, format.format, 1))
        .collect()
}

pub fn _create_shader_module(
    device: &Device,
    shader_path: &str,
) -> Result<vk::ShaderModule, Box<dyn Error>> {
    let code = std::fs::read(shader_path)?;
    let code_u32 =
        unsafe { std::slice::from_raw_parts::<u32>(code.as_ptr().cast(), code.len() / 4) };
    let create_info = vk::ShaderModuleCreateInfo::default().code(code_u32);
    unsafe { Ok(device.create_shader_module(&create_info, None)?) }
}

pub fn create_framebuffers(
    device: &super::device::Device,
    image_views: &Vec<ImageView>,
    depth_image_views: &[ImageView],
    extent: &Extent2D,
    render_pass: vk::RenderPass,
) -> VkResult<Vec<vk::Framebuffer>> {
    // Each swapchain color image gets its own depth image so two
    // in-flight frames never share (and race on) a single depth buffer.
    create_framebuffer_set(
        device,
        image_views.iter().zip(depth_image_views),
        |(view, depth_view)| {
            let attachments = [view.vk_image_view(), depth_view.vk_image_view()];
            let create_info = vk::FramebufferCreateInfo::default()
                .render_pass(render_pass)
                .attachments(&attachments)
                .layers(1)
                .width(extent.width)
                .height(extent.height);
            device.create_framebuffer(&create_info)
        },
    )
}

/// Color-only framebuffers (no depth attachment) for use with the
/// imgui-only render pass in `SceneScaleMode::Logical`. Each output
/// framebuffer wraps exactly one swapchain image view.
pub fn create_color_only_framebuffers(
    device: &super::device::Device,
    image_views: &Vec<ImageView>,
    extent: &Extent2D,
    render_pass: vk::RenderPass,
) -> VkResult<Vec<vk::Framebuffer>> {
    create_framebuffer_set(device, image_views.iter(), |view| {
        let attachments = [view.vk_image_view()];
        let create_info = vk::FramebufferCreateInfo::default()
            .render_pass(render_pass)
            .attachments(&attachments)
            .layers(1)
            .width(extent.width)
            .height(extent.height);
        device.create_framebuffer(&create_info)
    })
}

fn create_framebuffer_set<T>(
    device: &super::device::Device,
    attachments: impl ExactSizeIterator<Item = T>,
    create: impl Fn(T) -> VkResult<vk::Framebuffer>,
) -> VkResult<Vec<vk::Framebuffer>> {
    let mut framebuffers = Vec::with_capacity(attachments.len());
    for attachment in attachments {
        match create(attachment) {
            Ok(framebuffer) => framebuffers.push(framebuffer),
            Err(error) => {
                for framebuffer in framebuffers {
                    device.destroy_framebuffer(framebuffer);
                }
                return Err(error);
            }
        }
    }
    Ok(framebuffers)
}

/// Creates a swapchain, letting the caller add extra usage flags beyond `COLOR_ATTACHMENT`. Used by the Logical-extent
/// scene path, which needs `TRANSFER_DST` on swapchain images so the
/// offscreen color result can be `vkCmdBlitImage`'d into them. Caller
/// is responsible for verifying the flags against
/// `surface_capabilities.supported_usage_flags`.
pub fn create_swapchain_with_usage(
    swapchain_device: &Swapchain,
    surface: SurfaceKHR,
    capabilities: SurfaceCapabilitiesKHR,
    format: SurfaceFormatKHR,
    present_mode: PresentModeKHR,
    extra_usage: vk::ImageUsageFlags,
) -> VkResult<SwapchainKHR> {
    // On HarmonyOS the surface reports a rotated current_transform while
    // current_extent is already in display (landscape) coordinates. Using
    // current_transform makes the compositor rotate the rendered image by 90
    // degrees; forcing IDENTITY (as in the T1a OHOS Vulkan host) keeps the
    // image upright and full-screen.
    let pre_transform = if cfg!(ohos)
        && capabilities
            .supported_transforms
            .contains(vk::SurfaceTransformFlagsKHR::IDENTITY)
    {
        vk::SurfaceTransformFlagsKHR::IDENTITY
    } else {
        capabilities.current_transform
    };
    let create_info = vk::SwapchainCreateInfoKHR::default()
        .surface(surface)
        .min_image_count(capabilities.min_image_count + 1)
        .image_format(format.format)
        .image_color_space(format.color_space)
        .image_array_layers(1)
        .image_extent(capabilities.current_extent)
        .image_usage(vk::ImageUsageFlags::COLOR_ATTACHMENT | extra_usage)
        .image_sharing_mode(vk::SharingMode::EXCLUSIVE)
        .pre_transform(pre_transform)
        .composite_alpha(vk::CompositeAlphaFlagsKHR::OPAQUE)
        .present_mode(present_mode)
        .clipped(true)
        .old_swapchain(vk::SwapchainKHR::default());
    unsafe { swapchain_device.create_swapchain(&create_info, None) }
}

fn enabled_layer_names() -> Vec<*const c_char> {
    vec![
        // Use $env:VK_INSTANCE_LAYERS="VK_LAYER_LUNARG_standard_validation" to enable the validation layer
        // instead of doing so here.
        //
        // std::ffi::CStr::from_bytes_with_nul_unchecked(b"VK_LAYER_LUNARG_standard_validation\0")
        //     .as_ptr() as *const i8,
    ]
}
