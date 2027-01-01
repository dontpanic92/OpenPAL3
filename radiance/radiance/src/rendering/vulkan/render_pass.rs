use ash::{prelude::VkResult, vk};
use std::rc::Rc;

use super::device::Device;

pub struct RenderPass {
    device: Rc<Device>,
    render_pass: vk::RenderPass,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum SceneSplit {
    Capture,
    Resume,
    Composite,
}

impl RenderPass {
    pub(super) fn try_new_host_color(
        device: Rc<Device>,
        color_format: vk::Format,
        depth_format: vk::Format,
    ) -> VkResult<Self> {
        Self::new_with_color_final_layout(
            device,
            color_format,
            depth_format,
            vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
            false,
        )
    }

    pub fn try_new(
        device: Rc<Device>,
        color_format: vk::Format,
        depth_format: vk::Format,
    ) -> VkResult<Self> {
        Self::new_with_color_final_layout(
            device,
            color_format,
            depth_format,
            vk::ImageLayout::PRESENT_SRC_KHR,
            false,
        )
    }

    /// Render pass whose color attachment ends in `SHADER_READ_ONLY_OPTIMAL`.
    pub(super) fn try_new_offscreen(
        device: Rc<Device>,
        color_format: vk::Format,
        depth_format: vk::Format,
    ) -> VkResult<Self> {
        let render_pass = Self::create_render_pass(
            &device,
            color_format,
            depth_format,
            vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
            false,
            None,
            false,
            false,
        )?;
        Ok(Self {
            device,
            render_pass,
        })
    }

    pub(super) fn new_offscreen_scene(
        device: Rc<Device>,
        color_format: vk::Format,
        depth_format: vk::Format,
    ) -> VkResult<Self> {
        Self::new_with_color_final_layout(
            device,
            color_format,
            depth_format,
            vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
            true,
        )
    }

    /// Render pass whose color attachment ends in
    /// `TRANSFER_SRC_OPTIMAL` so the immediate next command can
    /// `vkCmdBlitImage` it into the swapchain image without an
    /// intermediate layout-transition barrier. Used by the
    /// Logical-extent scene pass in `SwapChain` when
    /// `SceneScaleMode::Logical` is active.
    pub fn new_offscreen_blit_src(
        device: Rc<Device>,
        color_format: vk::Format,
        depth_format: vk::Format,
    ) -> VkResult<Self> {
        Self::new_with_color_final_layout(
            device,
            color_format,
            depth_format,
            vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
            true,
        )
    }

    pub(super) fn new_color_visibility(
        device: Rc<Device>,
        color_format: vk::Format,
        depth_format: vk::Format,
    ) -> VkResult<Self> {
        let render_pass = Self::create_render_pass(
            &device,
            color_format,
            depth_format,
            vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
            true,
            None,
            false,
            false,
        )?;
        Ok(Self {
            device,
            render_pass,
        })
    }

    pub(super) fn for_scene_split(
        device: Rc<Device>,
        color_format: vk::Format,
        depth_format: vk::Format,
        final_layout: vk::ImageLayout,
        split: SceneSplit,
    ) -> VkResult<Self> {
        let render_pass = Self::create_render_pass(
            &device,
            color_format,
            depth_format,
            final_layout,
            false,
            Some(split),
            false,
            split == SceneSplit::Resume,
        )?;
        Ok(Self {
            device,
            render_pass,
        })
    }

    pub(super) fn for_scatter_source(
        device: Rc<Device>,
        color_format: vk::Format,
        depth_format: vk::Format,
    ) -> VkResult<Self> {
        let render_pass = Self::create_render_pass(
            &device,
            color_format,
            depth_format,
            vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
            false,
            None,
            true,
            false,
        )?;
        Ok(Self {
            device,
            render_pass,
        })
    }

    pub(super) fn begin_scene_composite(
        &self,
        command: vk::CommandBuffer,
        framebuffer: vk::Framebuffer,
        extent: vk::Extent2D,
    ) {
        let stages = vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT
            | vk::PipelineStageFlags::EARLY_FRAGMENT_TESTS
            | vk::PipelineStageFlags::LATE_FRAGMENT_TESTS;
        self.device.cmd_pipeline_barrier(
            command,
            stages,
            stages,
            vk::DependencyFlags::BY_REGION,
            &[vk::MemoryBarrier::default()
                .src_access_mask(
                    vk::AccessFlags::COLOR_ATTACHMENT_WRITE
                        | vk::AccessFlags::DEPTH_STENCIL_ATTACHMENT_WRITE,
                )
                .dst_access_mask(
                    vk::AccessFlags::COLOR_ATTACHMENT_READ
                        | vk::AccessFlags::COLOR_ATTACHMENT_WRITE
                        | vk::AccessFlags::DEPTH_STENCIL_ATTACHMENT_WRITE,
                )],
            &[],
            &[],
        );
        self.device.cmd_begin_render_pass(
            command,
            &vk::RenderPassBeginInfo::default()
                .render_pass(self.render_pass)
                .framebuffer(framebuffer)
                .render_area(vk::Rect2D::default().extent(extent)),
            vk::SubpassContents::INLINE,
        );
    }

    /// Render pass for an imgui-only pass that draws on top of an
    /// already-populated swapchain image. Color attachment uses
    /// `LOAD` op (preserve the underlying blit result),
    /// `initial_layout = COLOR_ATTACHMENT_OPTIMAL` (caller barriers
    /// from `TRANSFER_DST_OPTIMAL`), `final_layout = PRESENT_SRC_KHR`.
    /// No depth attachment — imgui doesn't sample depth and skipping
    /// the depth attach saves memory + recreate cost.
    pub fn new_imgui_only(device: Rc<Device>, color_format: vk::Format) -> VkResult<Self> {
        let render_pass = Self::create_imgui_only_render_pass(
            &device,
            color_format,
            vk::ImageLayout::PRESENT_SRC_KHR,
        )?;
        Ok(Self {
            device,
            render_pass,
        })
    }

    pub(super) fn for_fullscreen_ui(
        device: Rc<Device>,
        color_format: vk::Format,
        depth_format: Option<vk::Format>,
    ) -> VkResult<Self> {
        // Match the presentation ImGui pipeline's render pass compatibility
        // in each scaling mode, changing only the attachment load/layouts.
        match depth_format {
            Some(depth_format) => Self::for_scene_split(
                device,
                color_format,
                depth_format,
                vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
                SceneSplit::Composite,
            ),
            None => {
                let render_pass = Self::create_imgui_only_render_pass(
                    &device,
                    color_format,
                    vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
                )?;
                Ok(Self {
                    device,
                    render_pass,
                })
            }
        }
    }

    pub fn vk_render_pass(&self) -> vk::RenderPass {
        self.render_pass
    }

    fn new_with_color_final_layout(
        device: Rc<Device>,
        color_format: vk::Format,
        depth_format: vk::Format,
        color_final_layout: vk::ImageLayout,
        store_depth: bool,
    ) -> VkResult<Self> {
        let render_pass = Self::create_render_pass(
            &device,
            color_format,
            depth_format,
            color_final_layout,
            false,
            None,
            false,
            store_depth,
        )?;
        Ok(Self {
            device,
            render_pass,
        })
    }

    fn create_imgui_only_render_pass(
        device: &Rc<Device>,
        color_format: vk::Format,
        final_layout: vk::ImageLayout,
    ) -> VkResult<vk::RenderPass> {
        let color_attachment = vk::AttachmentDescription::default()
            .format(color_format)
            .samples(vk::SampleCountFlags::TYPE_1)
            .load_op(vk::AttachmentLoadOp::LOAD)
            .store_op(vk::AttachmentStoreOp::STORE)
            .stencil_load_op(vk::AttachmentLoadOp::DONT_CARE)
            .stencil_store_op(vk::AttachmentStoreOp::DONT_CARE)
            .initial_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
            .final_layout(final_layout);

        let color_attachment_reference = vk::AttachmentReference::default()
            .layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
            .attachment(0);

        let color_attachments = [color_attachment_reference];
        let subpass_description = vk::SubpassDescription::default()
            .pipeline_bind_point(vk::PipelineBindPoint::GRAPHICS)
            .color_attachments(&color_attachments);

        // External → subpass: wait for the prior blit (TRANSFER stage,
        // TRANSFER_WRITE access) to finish before any color writes from
        // imgui draws begin.
        let subpass_dependency = vk::SubpassDependency::default()
            .src_subpass(vk::SUBPASS_EXTERNAL)
            .dst_subpass(0)
            .src_stage_mask(vk::PipelineStageFlags::TRANSFER)
            .src_access_mask(vk::AccessFlags::TRANSFER_WRITE)
            .dst_stage_mask(vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT)
            .dst_access_mask(
                vk::AccessFlags::COLOR_ATTACHMENT_READ | vk::AccessFlags::COLOR_ATTACHMENT_WRITE,
            );

        let attachments = [color_attachment];
        let subpasses = [subpass_description];
        let dependencies = [subpass_dependency];
        let render_pass_create_info = vk::RenderPassCreateInfo::default()
            .attachments(&attachments)
            .subpasses(&subpasses)
            .dependencies(&dependencies);

        device.create_render_pass(&render_pass_create_info)
    }

    fn create_render_pass(
        device: &Rc<Device>,
        color_format: vk::Format,
        depth_format: vk::Format,
        color_final_layout: vk::ImageLayout,
        color_visibility: bool,
        split: Option<SceneSplit>,
        load_depth: bool,
        store_depth: bool,
    ) -> VkResult<vk::RenderPass> {
        let resume = split == Some(SceneSplit::Resume);
        let capture = split == Some(SceneSplit::Capture);
        let composite = split == Some(SceneSplit::Composite);
        let hosted =
            split.is_none() && color_final_layout == vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL;
        let load = if resume || composite {
            vk::AttachmentLoadOp::LOAD
        } else {
            vk::AttachmentLoadOp::CLEAR
        };
        let color_attachment = vk::AttachmentDescription::default()
            .format(color_format)
            .samples(vk::SampleCountFlags::TYPE_1)
            .load_op(load)
            .store_op(vk::AttachmentStoreOp::STORE)
            .stencil_load_op(vk::AttachmentLoadOp::DONT_CARE)
            .stencil_store_op(vk::AttachmentStoreOp::DONT_CARE)
            .initial_layout(if resume || composite || hosted {
                vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL
            } else {
                vk::ImageLayout::UNDEFINED
            })
            .final_layout(if capture {
                vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL
            } else {
                color_final_layout
            });

        let depth_attachment = vk::AttachmentDescription::default()
            .format(depth_format)
            .samples(vk::SampleCountFlags::TYPE_1)
            .load_op(if composite {
                vk::AttachmentLoadOp::DONT_CARE
            } else if load_depth {
                vk::AttachmentLoadOp::LOAD
            } else {
                load
            })
            .store_op(if capture || store_depth {
                vk::AttachmentStoreOp::STORE
            } else {
                vk::AttachmentStoreOp::DONT_CARE
            })
            .stencil_load_op(vk::AttachmentLoadOp::DONT_CARE)
            .stencil_store_op(vk::AttachmentStoreOp::DONT_CARE)
            .initial_layout(if resume || composite || load_depth || hosted {
                vk::ImageLayout::DEPTH_STENCIL_ATTACHMENT_OPTIMAL
            } else {
                vk::ImageLayout::UNDEFINED
            })
            .final_layout(vk::ImageLayout::DEPTH_STENCIL_ATTACHMENT_OPTIMAL);

        let color_attachment_reference = vk::AttachmentReference::default()
            .layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
            .attachment(0);
        let depth_attachment_reference = vk::AttachmentReference::default()
            .layout(vk::ImageLayout::DEPTH_STENCIL_ATTACHMENT_OPTIMAL)
            .attachment(1);

        let color_attachments = [color_attachment_reference];
        let subpass_description = vk::SubpassDescription::default()
            .pipeline_bind_point(vk::PipelineBindPoint::GRAPHICS)
            .color_attachments(&color_attachments)
            .depth_stencil_attachment(&depth_attachment_reference);

        let subpass_dependency = vk::SubpassDependency::default()
            .src_subpass(vk::SUBPASS_EXTERNAL)
            .dst_subpass(0)
            .src_stage_mask(vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT)
            .src_access_mask(vk::AccessFlags::default())
            .dst_stage_mask(vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT)
            .dst_access_mask(
                vk::AccessFlags::COLOR_ATTACHMENT_READ | vk::AccessFlags::COLOR_ATTACHMENT_WRITE,
            );

        let attachments = [color_attachment, depth_attachment];
        let subpasses = [subpass_description];
        let dependencies = if color_visibility {
            let depth_stages = vk::PipelineStageFlags::EARLY_FRAGMENT_TESTS
                | vk::PipelineStageFlags::LATE_FRAGMENT_TESTS;
            vec![
                vk::SubpassDependency::default()
                    .src_subpass(vk::SUBPASS_EXTERNAL)
                    .dst_subpass(0)
                    .src_stage_mask(vk::PipelineStageFlags::TRANSFER | depth_stages)
                    .src_access_mask(
                        vk::AccessFlags::TRANSFER_READ
                            | vk::AccessFlags::DEPTH_STENCIL_ATTACHMENT_WRITE,
                    )
                    .dst_stage_mask(vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT | depth_stages)
                    .dst_access_mask(
                        vk::AccessFlags::COLOR_ATTACHMENT_WRITE
                            | vk::AccessFlags::COLOR_ATTACHMENT_READ
                            | vk::AccessFlags::DEPTH_STENCIL_ATTACHMENT_WRITE
                            | vk::AccessFlags::DEPTH_STENCIL_ATTACHMENT_READ,
                    ),
                vk::SubpassDependency::default()
                    .src_subpass(0)
                    .dst_subpass(vk::SUBPASS_EXTERNAL)
                    .src_stage_mask(vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT)
                    .src_access_mask(vk::AccessFlags::COLOR_ATTACHMENT_WRITE)
                    .dst_stage_mask(vk::PipelineStageFlags::TRANSFER)
                    .dst_access_mask(vk::AccessFlags::TRANSFER_READ),
            ]
        } else if color_final_layout == vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL {
            // The previous pass may still be sampling color or writing depth
            // when the next offscreen pass reuses these attachments.
            let depth_stages = vk::PipelineStageFlags::EARLY_FRAGMENT_TESTS
                | vk::PipelineStageFlags::LATE_FRAGMENT_TESTS;
            vec![
                vk::SubpassDependency::default()
                    .src_subpass(vk::SUBPASS_EXTERNAL)
                    .dst_subpass(0)
                    .src_stage_mask(
                        vk::PipelineStageFlags::FRAGMENT_SHADER
                            | vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT
                            | depth_stages,
                    )
                    .src_access_mask(
                        vk::AccessFlags::SHADER_READ
                            | vk::AccessFlags::COLOR_ATTACHMENT_WRITE
                            | vk::AccessFlags::DEPTH_STENCIL_ATTACHMENT_WRITE,
                    )
                    .dst_stage_mask(vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT | depth_stages)
                    .dst_access_mask(
                        vk::AccessFlags::COLOR_ATTACHMENT_READ
                            | vk::AccessFlags::COLOR_ATTACHMENT_WRITE
                            | vk::AccessFlags::DEPTH_STENCIL_ATTACHMENT_READ
                            | vk::AccessFlags::DEPTH_STENCIL_ATTACHMENT_WRITE,
                    ),
                vk::SubpassDependency::default()
                    .src_subpass(0)
                    .dst_subpass(vk::SUBPASS_EXTERNAL)
                    .src_stage_mask(vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT)
                    .src_access_mask(vk::AccessFlags::COLOR_ATTACHMENT_WRITE)
                    .dst_stage_mask(vk::PipelineStageFlags::FRAGMENT_SHADER)
                    .dst_access_mask(vk::AccessFlags::SHADER_READ),
            ]
        } else {
            vec![subpass_dependency]
        };
        let render_pass_create_info = vk::RenderPassCreateInfo::default()
            .attachments(&attachments)
            .subpasses(&subpasses)
            .dependencies(&dependencies);

        device.create_render_pass(&render_pass_create_info)
    }
}

impl Drop for RenderPass {
    fn drop(&mut self) {
        self.device.destroy_render_pass(self.render_pass);
    }
}
