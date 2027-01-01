use anyhow::{Context, Result, ensure};

pub fn run() -> Result<()> {
    gpui::block_on(async {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::VULKAN,
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });
        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions::default())
            .await
            .context("no Vulkan adapter (check the Vulkan loader and installed ICD)")?;
        let info = adapter.get_info();
        ensure!(info.backend == wgpu::Backend::Vulkan, "expected Vulkan");

        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor::default())
            .await
            .context("create Vulkan probe device")?;
        let target = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("viewport probe"),
            size: wgpu::Extent3d {
                width: 64,
                height: 64,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            texture_binding_view_dimension: None,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let view = target.create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        drop(encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("viewport probe clear"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::GREEN),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        }));
        let submission = queue
            .submit([encoder.finish()])
            .context("submit offscreen Vulkan probe commands")?;
        device
            .poll(wgpu::PollType::Wait {
                submission_index: Some(submission),
                timeout: Some(std::time::Duration::from_secs(10)),
            })
            .context("wait for offscreen Vulkan probe submission")?;

        println!(
            "{:?}: {} ({:?}, {} {}) — offscreen clear completed",
            info.backend, info.name, info.device_type, info.driver, info.driver_info
        );
        Ok(())
    })
}
