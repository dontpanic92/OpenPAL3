use super::water_reflection::is_harbor_water;
use super::{device::Device, material::VulkanMaterial};
use super::{
    pipeline::{Pipeline, SkinAlphaPass},
    render_pass::RenderPass,
};
use crate::rendering::MaterialKey;
use crate::rendering::vulkan::descriptor_managers::DescriptorManager;
use ash::vk;
use std::collections::HashMap;
use std::rc::Rc;

pub struct PipelineManager {
    device: Rc<Device>,
    descriptor_manager: Rc<DescriptorManager>,
    _color_format: vk::Format,
    _depth_format: vk::Format,
    extent: vk::Extent2D,
    render_pass: RenderPass,
    pipelines: HashMap<(MaterialKey, bool, bool, SkinAlphaPass), Pipeline>,
    scatter_source: bool,
    water_mask: bool,
}

impl PipelineManager {
    pub fn new(
        device: Rc<Device>,
        descriptor_manager: &Rc<DescriptorManager>,
        color_format: vk::Format,
        depth_format: vk::Format,
        extent: vk::Extent2D,
    ) -> Self {
        let render_pass = RenderPass::new(device.clone(), color_format, depth_format);
        Self::with_render_pass(
            device,
            descriptor_manager,
            color_format,
            depth_format,
            extent,
            render_pass,
        )
    }

    pub(super) fn with_render_pass(
        device: Rc<Device>,
        descriptor_manager: &Rc<DescriptorManager>,
        color_format: vk::Format,
        depth_format: vk::Format,
        extent: vk::Extent2D,
        render_pass: RenderPass,
    ) -> Self {
        Self {
            device,
            descriptor_manager: descriptor_manager.clone(),
            _color_format: color_format,
            _depth_format: depth_format,
            extent,
            render_pass,
            pipelines: HashMap::new(),
            scatter_source: false,
            water_mask: false,
        }
    }

    pub(super) fn for_scatter_source(mut self) -> Self {
        self.scatter_source = true;
        self
    }

    pub(super) fn for_water_mask(mut self) -> Self {
        self.water_mask = true;
        self
    }

    pub(super) fn skin_alpha_split(&self, material: &VulkanMaterial) -> Option<u8> {
        if self.water_mask || self.scatter_source {
            return None;
        }
        material.params().pal5_skin_alpha_split
    }

    pub(super) fn pipeline_key(
        &self,
        material: &VulkanMaterial,
        split_tail: bool,
    ) -> (MaterialKey, bool, bool, SkinAlphaPass) {
        let alpha = match self.skin_alpha_split(material) {
            None => SkinAlphaPass::Unsplit,
            Some(reference) if split_tail => SkinAlphaPass::DepthRead(reference),
            Some(reference) => SkinAlphaPass::DepthWrite(reference),
        };
        (
            *material.key(),
            self.scatter_source,
            is_harbor_water(material),
            alpha,
        )
    }

    pub fn create_pipeline_if_not_exist(&mut self, material: &VulkanMaterial) -> &Pipeline {
        self.pipeline_for_draw(material, false)
    }

    pub(super) fn pipeline_for_draw(
        &mut self,
        material: &VulkanMaterial,
        split_tail: bool,
    ) -> &Pipeline {
        let key = self.pipeline_key(material, split_tail);
        let (_, scatter_source, _, skin_alpha_pass) = key;
        if !self.pipelines.contains_key(&key) {
            self.pipelines.insert(
                key,
                Pipeline::new(
                    self.device.clone(),
                    &self.descriptor_manager,
                    &self.render_pass,
                    material,
                    self.extent,
                    scatter_source,
                    self.water_mask,
                    skin_alpha_pass,
                ),
            );
        }

        self.pipelines.get(&key).unwrap()
    }

    pub fn render_pass(&self) -> &RenderPass {
        &self.render_pass
    }

    pub(super) fn set_extent(&mut self, extent: vk::Extent2D) {
        if self.extent != extent {
            self.pipelines.clear();
            self.extent = extent;
        }
    }
}
