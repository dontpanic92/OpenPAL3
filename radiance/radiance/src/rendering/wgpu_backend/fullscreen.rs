//! Fullscreen effects reuse the game's lowered SPIR-V fragment and the same
//! scene image; UI is composed before or after the effect as requested.
use super::*;
use std::{borrow::Cow, collections::HashMap};
use wgpu::util::DeviceExt;
pub(super) struct Fullscreen {
    source: GpuTexture,
    layouts: [BindGroupLayout; 2],
    layout: PipelineLayout,
    sampler: Sampler,
    vertex: ShaderModule,
    cache: HashMap<&'static str, RenderPipeline>,
    format: TextureFormat,
}
impl Fullscreen {
    pub fn new(device: &Device, format: TextureFormat, w: u32, h: u32) -> Self {
        let source = GpuTexture::new(
            device,
            w,
            h,
            format,
            TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING,
        );
        let create = |entries: &[BindGroupLayoutEntry]| {
            device.create_bind_group_layout(&BindGroupLayoutDescriptor {
                label: None,
                entries,
            })
        };
        let layouts = [
            create(&[
                BindGroupLayoutEntry {
                    binding: 0,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Texture {
                        sample_type: TextureSampleType::Float { filterable: true },
                        view_dimension: TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 16,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Sampler(SamplerBindingType::Filtering),
                    count: None,
                },
            ]),
            create(&[BindGroupLayoutEntry {
                binding: 2,
                visibility: ShaderStages::FRAGMENT,
                ty: BindingType::Buffer {
                    ty: BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }]),
        ];
        let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[Some(&layouts[0]), None, None, Some(&layouts[1])],
            immediate_size: 0,
        });
        let sampler = device.create_sampler(&SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let vertex = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("Fullscreen triangle"),
            source: ShaderSource::Wgsl(
                r#"
struct Out {@builtin(position) pos:vec4f,@location(0) uv:vec2f}
@vertex fn main(@builtin(vertex_index) i:u32)->Out {
    let uv=vec2f(f32((i<<1u)&2u),f32(i&2u));
    return Out(vec4f(uv.x*2.-1.,1.-uv.y*2.,0.,1.),uv);
}
"#
                .into(),
            ),
        });
        Self {
            source,
            layouts,
            layout,
            sampler,
            vertex,
            cache: HashMap::new(),
            format,
        }
    }
    pub fn view(&self) -> &TextureView {
        &self.source.view
    }
    pub fn prepare(&mut self, d: &Device, e: &CustomFullscreenEffect) -> bool {
        if self.cache.contains_key(e.id) {
            return true;
        }
        let Some(src) = e.source.shader_bytes().filter(|s| !s.is_empty()) else {
            return false;
        };
        let module = match naga::front::spv::parse_u8_slice(
            src,
            &naga::front::spv::Options {
                adjust_coordinate_space: true,
                strict_capabilities: true,
                block_ctx_dump_prefix: None,
            },
        ) {
            Ok(m) => m,
            Err(e) => {
                log::warn!("WebGPU fullscreen shader: {e}");
                return false;
            }
        };
        let frag = d.create_shader_module(ShaderModuleDescriptor {
            label: Some(e.id),
            source: ShaderSource::Naga(Cow::Owned(module)),
        });
        let p = d.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some(e.id),
            layout: Some(&self.layout),
            vertex: VertexState {
                module: &self.vertex,
                entry_point: Some("main"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(FragmentState {
                module: &frag,
                entry_point: Some("main"),
                compilation_options: Default::default(),
                targets: &[Some(self.format.into())],
            }),
            primitive: Default::default(),
            multisample: Default::default(),
            depth_stencil: None,
            multiview_mask: None,
            cache: None,
        });
        self.cache.insert(e.id, p);
        true
    }
    pub fn draw(
        &self,
        d: &Device,
        encoder: &mut CommandEncoder,
        target: &TextureView,
        e: &CustomFullscreenEffect,
    ) {
        let group = d.create_bind_group(&BindGroupDescriptor {
            label: None,
            layout: &self.layouts[0],
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: BindingResource::TextureView(self.view()),
                },
                BindGroupEntry {
                    binding: 16,
                    resource: BindingResource::Sampler(&self.sampler),
                },
            ],
        });
        let uniforms = d.create_buffer_init(&util::BufferInitDescriptor {
            label: None,
            contents: bytes(&e.push_constants),
            usage: BufferUsages::UNIFORM,
        });
        let params = d.create_bind_group(&BindGroupDescriptor {
            label: None,
            layout: &self.layouts[1],
            entries: &[BindGroupEntry {
                binding: 2,
                resource: uniforms.as_entire_binding(),
            }],
        });
        let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
            label: Some(e.id),
            color_attachments: &[Some(RenderPassColorAttachment {
                view: target,
                resolve_target: None,
                depth_slice: None,
                ops: Operations {
                    load: wgpu::LoadOp::Clear(Color::BLACK),
                    store: StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&self.cache[e.id]);
        pass.set_bind_group(0, &group, &[]);
        pass.set_bind_group(3, &params, &[]);
        pass.draw(0..3, 0..1);
    }
}
