use ash::vk;
use std::rc::Rc;

use super::device::Device;

pub struct DescriptorSetLayout {
    device: Rc<Device>,
    layout: vk::DescriptorSetLayout,
}

impl DescriptorSetLayout {
    pub fn try_new(
        device: Rc<Device>,
        descriptor_type: vk::DescriptorType,
        stage_flags: vk::ShaderStageFlags,
        descriptor_count: u32,
    ) -> ash::prelude::VkResult<Self> {
        let layout_binding = vk::DescriptorSetLayoutBinding::default()
            .binding(0)
            .descriptor_count(descriptor_count)
            .descriptor_type(descriptor_type)
            .stage_flags(stage_flags);

        Self::try_new_with_bindings(device, &[layout_binding])
    }

    pub(super) fn try_new_with_bindings(
        device: Rc<Device>,
        bindings: &[vk::DescriptorSetLayoutBinding<'_>],
    ) -> ash::prelude::VkResult<Self> {
        let create_info = vk::DescriptorSetLayoutCreateInfo::default().bindings(bindings);
        let layout = device.create_descriptor_set_layout(&create_info)?;
        Ok(Self { device, layout })
    }

    pub fn vk_layout(&self) -> vk::DescriptorSetLayout {
        self.layout
    }
}

impl Drop for DescriptorSetLayout {
    fn drop(&mut self) {
        self.device.destroy_descriptor_set_layout(self.layout);
    }
}
