use super::creation_helpers;
use crate::rendering::Window;
use ash::{
    Entry,
    vk::{PhysicalDevice, PhysicalDeviceProperties},
};
use std::rc::Rc;

pub struct Instance {
    _owner: Rc<dyn std::any::Any>,
    instance: ash::Instance,
    owned: bool,
}

impl Instance {
    #[cfg(test)]
    pub fn new(entry: Rc<Entry>) -> Self {
        Self::try_new(entry).expect("create Vulkan instance")
    }

    pub fn try_new(entry: Rc<Entry>) -> Result<Self, Box<dyn std::error::Error>> {
        let instance = creation_helpers::create_instance(&entry, &[])?;
        Ok(Self {
            _owner: entry,
            instance,
            owned: true,
        })
    }

    pub fn new_for_window(
        entry: Rc<Entry>,
        _window: &Window,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        #[cfg(linux)]
        let surface_extensions = {
            use winit::raw_window_handle::HasDisplayHandle;

            ash_window::enumerate_required_extensions(_window.display_handle()?.as_raw())?
        };
        #[cfg(not(linux))]
        let surface_extensions = &[];

        let instance = creation_helpers::create_instance(&entry, surface_extensions)?;
        Ok(Self {
            _owner: entry,
            instance,
            owned: true,
        })
    }

    pub(super) fn hosted(instance: ash::Instance, owner: Rc<dyn std::any::Any>) -> Self {
        Self {
            _owner: owner,
            instance,
            owned: false,
        }
    }

    pub fn vk_instance(&self) -> &ash::Instance {
        &self.instance
    }

    pub fn get_physical_device_properties(
        &self,
        physical_device: PhysicalDevice,
    ) -> PhysicalDeviceProperties {
        unsafe {
            self.instance
                .get_physical_device_properties(physical_device)
        }
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        if self.owned {
            unsafe { self.instance.destroy_instance(None) };
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use winit::{
        application::ApplicationHandler,
        event::WindowEvent,
        event_loop::{ActiveEventLoop, EventLoop},
        platform::x11::EventLoopBuilderExtX11,
        window::WindowId,
    };

    #[test]
    #[ignore = "requires a running X11 or Wayland display and Vulkan"]
    fn creates_vulkan_surface_for_active_linux_display() {
        struct SurfaceProbe;

        impl ApplicationHandler for SurfaceProbe {
            fn resumed(&mut self, event_loop: &ActiveEventLoop) {
                let window = event_loop
                    .create_window(Window::default_attributes().with_visible(false))
                    .unwrap();
                let entry = Rc::new(unsafe { Entry::load().unwrap() });
                let instance = Instance::new_for_window(entry.clone(), &window).unwrap();
                let surface =
                    creation_helpers::create_surface(&entry, instance.vk_instance(), &window)
                        .unwrap();
                let surface_loader =
                    ash::khr::surface::Instance::new(&entry, instance.vk_instance());
                unsafe { surface_loader.destroy_surface(surface, None) };
                event_loop.exit();
            }

            fn window_event(&mut self, _: &ActiveEventLoop, _: WindowId, _: WindowEvent) {}
        }

        EventLoop::builder()
            .with_any_thread(true)
            .build()
            .unwrap()
            .run_app(&mut SurfaceProbe)
            .unwrap();
    }
}
