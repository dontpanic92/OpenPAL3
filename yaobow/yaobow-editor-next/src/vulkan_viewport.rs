use std::{
    sync::{Arc, Mutex},
    time::Instant,
};

use anyhow::{Context, Result, ensure};
use ash::vk;
use gpui::{DevicePixels, Size};
use gpui_renderer_wgpu::{PreparedGpuSurface, WgpuGpuSurface};
use wgpu::hal::api::Vulkan;

pub fn diagnostic() -> Arc<WgpuGpuSurface> {
    let start = Instant::now();
    let target = Mutex::new(None);
    Arc::new(WgpuGpuSurface(Box::new(move |device, size| {
        let mut target = target
            .lock()
            .map_err(|_| anyhow::anyhow!("viewport lock poisoned"))?;
        let color = if (start.elapsed().as_millis() / 500).is_multiple_of(2) {
            [0.9, 0.15, 0.05, 1.0]
        } else {
            [0.05, 0.4, 0.9, 1.0]
        };
        prepare(device, size, &mut target, color)
    })))
}

fn prepare(
    device: &wgpu::Device,
    size: Size<DevicePixels>,
    target: &mut Option<wgpu::Texture>,
    color: [f32; 4],
) -> Result<PreparedGpuSurface> {
    let (width, height) = extent(device, size)?;
    if target
        .as_ref()
        .is_none_or(|texture| texture.width() != width || texture.height() != height)
    {
        *target = Some(create_target(
            device,
            width,
            height,
            wgpu::TextureUsages::COPY_DST,
        ));
    }

    let texture = target.as_ref().context("missing shared viewport texture")?;
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    let mut tracked = tracked_clear(device, &view);
    tracked.transition_resources(
        std::iter::empty(),
        std::iter::once(wgpu::TextureTransition {
            texture,
            selector: None,
            state: wgpu::TextureUses::COPY_DST,
        }),
    );

    let mut raw = encoder(device, "Ash clear into the shared viewport");
    // SAFETY: wgpu owns both handles. The tracked preparation and sampling
    // commands retain the texture through the same queue submission. This
    // command leaves it in the tracked transfer-destination layout; the
    // sampling pass's wgpu transition synchronizes the write before reading.
    unsafe {
        let ash_device = device
            .as_hal::<Vulkan>()
            .context("shared viewport requires GPUI's Vulkan device")?
            .raw_device()
            .clone();
        let image = texture
            .as_hal::<Vulkan>()
            .context("shared viewport texture is not Vulkan")?
            .raw_handle();
        raw.as_hal_mut::<Vulkan, _, _>(|raw| {
            let raw = raw.context("shared viewport encoder is not Vulkan")?;
            ash_device.cmd_clear_color_image(
                raw.raw_handle(),
                image,
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                &vk::ClearColorValue { float32: color },
                &[vk::ImageSubresourceRange::default()
                    .aspect_mask(vk::ImageAspectFlags::COLOR)
                    .level_count(1)
                    .layer_count(1)],
            );
            Ok::<_, anyhow::Error>(())
        })?;
    }

    Ok(PreparedGpuSurface {
        commands: vec![tracked.finish(), raw.finish()],
        view,
        on_complete: None,
    })
}

pub(super) fn extent(device: &wgpu::Device, size: Size<DevicePixels>) -> Result<(u32, u32)> {
    let width = u32::try_from(size.width.0)?;
    let height = u32::try_from(size.height.0)?;
    let max_extent = device.limits().max_texture_dimension_2d;
    ensure!(
        width > 0 && height > 0 && width <= max_extent && height <= max_extent,
        "invalid shared viewport extent {width}x{height} (maximum {max_extent})"
    );
    Ok((width, height))
}

pub(super) fn create_target(
    device: &wgpu::Device,
    width: u32,
    height: u32,
    extra_usage: wgpu::TextureUsages,
) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("shared Vulkan viewport"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        texture_binding_view_dimension: None,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::TEXTURE_BINDING
            | extra_usage,
        view_formats: &[],
    })
}

pub(super) fn tracked_clear(
    device: &wgpu::Device,
    view: &wgpu::TextureView,
) -> wgpu::CommandEncoder {
    let mut tracked = encoder(device, "initialize shared viewport");
    // Raw writes don't update wgpu's initialization tracker.
    drop(tracked.begin_render_pass(&wgpu::RenderPassDescriptor {
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                store: wgpu::StoreOp::Store,
            },
        })],
        ..Default::default()
    }));
    tracked
}

pub(super) fn encoder(device: &wgpu::Device, label: &str) -> wgpu::CommandEncoder {
    device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some(label) })
}
