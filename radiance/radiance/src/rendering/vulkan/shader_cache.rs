use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use crate::rendering::{ProgramHandle, ProgramKey, ProgramSpec};

use super::device::Device;
use super::shader::VulkanShader;

/// Device-local cache of `VulkanShader` instances keyed by [`ProgramKey`].
/// Each installed program's two `vk::ShaderModule` objects are created once
/// and assigned a monotonic [`ProgramHandle`] for draw-call sorting.
pub struct VulkanShaderCache {
    device: Rc<Device>,
    next_handle: Cell<u32>,
    shaders: RefCell<HashMap<ProgramKey, (ProgramHandle, Rc<VulkanShader>)>>,
}

impl VulkanShaderCache {
    pub fn new(device: Rc<Device>) -> Self {
        Self {
            device,
            next_handle: Cell::new(0),
            shaders: RefCell::new(HashMap::new()),
        }
    }

    pub fn get_or_create(&self, spec: impl Into<ProgramSpec>) -> (ProgramHandle, Rc<VulkanShader>) {
        let spec = spec.into();
        let key = spec.key();
        let mut shaders = self.shaders.borrow_mut();
        if let Some(entry) = shaders.get(&key) {
            return (entry.0, entry.1.clone());
        }

        let handle = ProgramHandle(self.next_handle.get());
        self.next_handle.set(handle.0 + 1);
        let shader = Rc::new(VulkanShader::from_spec(spec, self.device.clone()).unwrap());
        shaders.insert(key, (handle, shader.clone()));
        (handle, shader)
    }

    #[cfg(test)]
    pub fn handle_for(&self, key: ProgramKey) -> Option<ProgramHandle> {
        self.shaders.borrow().get(&key).map(|entry| entry.0)
    }
}
