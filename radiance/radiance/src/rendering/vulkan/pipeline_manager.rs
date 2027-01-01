use super::water_reflection::is_harbor_water;
use super::{device::Device, material::VulkanMaterial};
use super::{
    pipeline::{Pipeline, SkinAlphaPass},
    render_pass::RenderPass,
};
use crate::rendering::vulkan::descriptor_managers::DescriptorManager;
use crate::rendering::{BlendMode, MaterialKey, ProgramDesc, ProgramKey};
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
    pipelines: HashMap<(MaterialKey, bool, bool, SkinAlphaPass, bool), Pipeline>,
    projected_pipelines: HashMap<(MaterialKey, ProgramKey, SkinAlphaPass, bool), Pipeline>,
    scatter_source: bool,
    water_mask: bool,
    #[cfg(test)]
    fail_next_creation: Option<vk::Result>,
}

impl PipelineManager {
    pub fn try_new(
        device: Rc<Device>,
        descriptor_manager: &Rc<DescriptorManager>,
        color_format: vk::Format,
        depth_format: vk::Format,
        extent: vk::Extent2D,
    ) -> ash::prelude::VkResult<Self> {
        let render_pass = RenderPass::try_new(device.clone(), color_format, depth_format)?;
        Ok(Self::with_render_pass(
            device,
            descriptor_manager,
            color_format,
            depth_format,
            extent,
            render_pass,
        ))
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
            projected_pipelines: HashMap::new(),
            scatter_source: false,
            water_mask: false,
            #[cfg(test)]
            fail_next_creation: None,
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

    fn skin_alpha_split(&self, material: &VulkanMaterial) -> Option<u8> {
        if self.water_mask || self.scatter_source {
            return None;
        }
        material.params().two_pass_alpha_split
    }

    pub(super) fn strict_alpha_coverage(&self, material: &VulkanMaterial) -> Option<u8> {
        if self.water_mask || self.scatter_source || material.key().blend != BlendMode::AlphaBlend {
            return None;
        }
        material.params().strict_alpha_coverage
    }

    pub(super) fn pipeline_key(
        &self,
        material: &VulkanMaterial,
        split_tail: bool,
        weighted: bool,
        alpha_override: Option<SkinAlphaPass>,
    ) -> (MaterialKey, bool, bool, SkinAlphaPass, bool) {
        let alpha = alpha_override.unwrap_or_else(|| {
            match (
                self.strict_alpha_coverage(material),
                self.skin_alpha_split(material),
            ) {
                (Some(reference), _) if split_tail => SkinAlphaPass::StrictBlend(reference),
                (Some(reference), _) => SkinAlphaPass::StrictCoverage(reference),
                (None, Some(reference)) if split_tail => SkinAlphaPass::DepthRead(reference),
                (None, Some(reference)) => SkinAlphaPass::DepthWrite(reference),
                (None, None) => SkinAlphaPass::Unsplit,
            }
        });
        (
            *material.key(),
            self.scatter_source,
            is_harbor_water(material),
            alpha,
            weighted,
        )
    }

    pub(super) fn has_inline_alpha_tail(&self, material: &VulkanMaterial) -> bool {
        self.skin_alpha_split(material).is_some() && self.strict_alpha_coverage(material).is_none()
    }

    pub fn create_pipeline_if_not_exist(
        &mut self,
        material: &VulkanMaterial,
    ) -> ash::prelude::VkResult<&Pipeline> {
        self.pipeline_for_draw(material, false, false, None)
    }

    /// Eagerly create every draw pipeline variant a material may need (the
    /// normal draw plus its strict-alpha tail pass) so the vendor compiler
    /// runs now, while the GPU queue is quiet, and the compiled pipelines are
    /// stored in the persistent VkPipelineCache.
    pub(super) fn prewarm_material(
        &mut self,
        material: &VulkanMaterial,
    ) -> ash::prelude::VkResult<()> {
        self.pipeline_for_draw(material, false, false, None)?;
        if self.strict_alpha_coverage(material).is_some() {
            self.pipeline_for_draw(material, true, false, None)?;
        }
        Ok(())
    }

    pub(super) fn pipeline_for_draw(
        &mut self,
        material: &VulkanMaterial,
        split_tail: bool,
        weighted: bool,
        alpha_override: Option<SkinAlphaPass>,
    ) -> ash::prelude::VkResult<&Pipeline> {
        let key = self.pipeline_key(material, split_tail, weighted, alpha_override);
        let (_, scatter_source, _, skin_alpha_pass, _) = key;
        if !self.pipelines.contains_key(&key) {
            #[cfg(test)]
            if let Some(error) = self.fail_next_creation.take() {
                return Err(error);
            }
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
                    weighted,
                    None,
                )?,
            );
        }

        Ok(&self.pipelines[&key])
    }

    pub(super) fn pipeline_for_projected_draw(
        &mut self,
        material: &VulkanMaterial,
        split_tail: bool,
        weighted: bool,
        program: &'static ProgramDesc,
        layout: vk::DescriptorSetLayout,
    ) -> ash::prelude::VkResult<&Pipeline> {
        let alpha = self.pipeline_key(material, split_tail, weighted, None).3;
        Ok(
            match self
                .projected_pipelines
                .entry((*material.key(), program.key(), alpha, weighted))
            {
                std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
                std::collections::hash_map::Entry::Vacant(entry) => entry.insert(Pipeline::new(
                    self.device.clone(),
                    &self.descriptor_manager,
                    &self.render_pass,
                    material,
                    self.extent,
                    self.scatter_source,
                    self.water_mask,
                    alpha,
                    weighted,
                    Some((program, layout)),
                )?),
            },
        )
    }

    pub fn render_pass(&self) -> &RenderPass {
        &self.render_pass
    }

    #[cfg(test)]
    pub(super) fn fail_next_creation(&mut self, error: vk::Result) {
        self.fail_next_creation = Some(error);
    }

    pub(super) fn set_extent(&mut self, extent: vk::Extent2D) {
        if self.extent != extent {
            self.pipelines.clear();
            self.projected_pipelines.clear();
            self.extent = extent;
        }
    }
}
