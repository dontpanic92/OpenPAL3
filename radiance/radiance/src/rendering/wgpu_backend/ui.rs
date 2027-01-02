use super::*;
use imgui::{DrawCmd, DrawData, DrawIdx, TextureId};
use wgpu::util::DeviceExt;
pub(super) struct UiRenderer {
    pipeline: RenderPipeline,
    layout: BindGroupLayout,
    font: Option<TextureId>,
}
impl UiRenderer {
    pub fn new(f: &GpuFactory, format: TextureFormat) -> Self {
        let d = &f.device;
        let layout = d.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: None,
            entries: &[
                BindGroupLayoutEntry {
                    binding: 0,
                    visibility: ShaderStages::VERTEX_FRAGMENT,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 1,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Texture {
                        sample_type: TextureSampleType::Float { filterable: true },
                        view_dimension: TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 2,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Sampler(SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let shader = d.create_shader_module(ShaderModuleDescriptor {
            label: Some("ImGui"),
            source: ShaderSource::Wgsl(
                r#"
struct Screen { origin: vec2f, size: vec2f, glyph: vec4f };
@group(0) @binding(0) var<uniform> screen:Screen;
@group(0) @binding(1) var tex:texture_2d<f32>;
@group(0) @binding(2) var samp:sampler;
struct VOut { @builtin(position) pos: vec4f, @location(0) uv: vec2f, @location(1) col:vec4f };
@vertex fn vs(@location(0) p:vec2f,@location(1) uv:vec2f,@location(2) col:vec4f)->VOut {
 let xy=(p-screen.origin)/screen.size;
 return VOut(vec4f(xy.x*2.-1.,1.-xy.y*2.,0.,1.),uv,col);
}
@fragment fn fs(v: VOut)->@location(0) vec4f {
 let texel = textureSample(tex,samp,v.uv);
 return select(texel, vec4f(1., 1., 1., texel.r), screen.glyph.x != 0.) * v.col;
}
"#
                .into(),
            ),
        });
        let pl = d.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = d.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("ImGui"),
            layout: Some(&pl),
            vertex: VertexState {
                module: &shader,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[Some(VertexBufferLayout {
                    array_stride: std::mem::size_of::<imgui::DrawVert>() as u64,
                    step_mode: VertexStepMode::Vertex,
                    attributes: &vertex_attr_array![0=>Float32x2,1=>Float32x2,2=>Unorm8x4],
                })],
            },
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(FragmentState {
                module: &shader,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[Some(ColorTargetState {
                    format,
                    blend: Some(BlendState::ALPHA_BLENDING),
                    write_mask: ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        Self {
            pipeline,
            layout,
            font: None,
        }
    }
    pub fn font(&mut self, f: &GpuFactory, ctx: &ImguiContext) {
        let mut context = ctx.raw_context_mut();
        let atlas = context.fonts();
        let data = atlas.build_rgba32_texture();
        let (_, id) =
            f.create_imgui_texture(data.data, data.width, data.width, data.height, self.font);
        atlas.tex_id = id;
        atlas.clear_tex_data();
        self.font = Some(id);
    }
    pub fn render(
        &self,
        f: &GpuFactory,
        encoder: &mut CommandEncoder,
        target: &TextureView,
        size: (u32, u32),
    ) {
        let data = unsafe {
            imgui::sys::igRender();
            &*(imgui::sys::igGetDrawData() as *const DrawData)
        };
        if data.total_vtx_count <= 0 || data.display_size[0] <= 0. || data.display_size[1] <= 0. {
            return;
        }
        let d = &f.device;
        let screen = [
            data.display_pos[0],
            data.display_pos[1],
            data.display_size[0],
            data.display_size[1],
            0.,
            0.,
            0.,
            0.,
        ];
        let buffers = [false, true].map(|glyph| {
            let mut screen = screen;
            screen[4] = if glyph { 1. } else { 0. };
            d.create_buffer_init(&util::BufferInitDescriptor {
                label: None,
                contents: bytes(&screen),
                usage: BufferUsages::UNIFORM,
            })
        });
        let images = f.images.borrow();
        let mut groups = std::collections::HashMap::new();
        for list in data.draw_lists() {
            for command in list.commands() {
                if let DrawCmd::Elements { cmd_params, .. } = command {
                    let id = cmd_params.texture_id;
                    groups.entry(id).or_insert_with(|| {
                        let t = images.get(&id.id()).unwrap_or(&f.white);
                        let glyph = t.texture.format() == TextureFormat::R8Unorm;
                        d.create_bind_group(&BindGroupDescriptor {
                            label: None,
                            layout: &self.layout,
                            entries: &[
                                BindGroupEntry {
                                    binding: 0,
                                    resource: buffers[usize::from(glyph)].as_entire_binding(),
                                },
                                BindGroupEntry {
                                    binding: 1,
                                    resource: BindingResource::TextureView(&t.view),
                                },
                                BindGroupEntry {
                                    binding: 2,
                                    resource: BindingResource::Sampler(&f.default_sampler),
                                },
                            ],
                        })
                    });
                }
            }
        }
        let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
            label: Some("ImGui"),
            color_attachments: &[Some(RenderPassColorAttachment {
                view: target,
                resolve_target: None,
                depth_slice: None,
                ops: Operations {
                    load: wgpu::LoadOp::Load,
                    store: StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&self.pipeline);
        for list in data.draw_lists() {
            if list.vtx_buffer().is_empty() || list.idx_buffer().is_empty() {
                continue;
            }
            let vb = d.create_buffer_init(&util::BufferInitDescriptor {
                label: None,
                contents: slice_bytes(list.vtx_buffer()),
                usage: BufferUsages::VERTEX,
            });
            let ib = d.create_buffer_init(&util::BufferInitDescriptor {
                label: None,
                contents: slice_bytes(list.idx_buffer()),
                usage: BufferUsages::INDEX,
            });
            pass.set_vertex_buffer(0, vb.slice(..));
            pass.set_index_buffer(
                ib.slice(..),
                if std::mem::size_of::<DrawIdx>() == 2 {
                    IndexFormat::Uint16
                } else {
                    IndexFormat::Uint32
                },
            );
            for cmd in list.commands() {
                if let DrawCmd::Elements { count, cmd_params } = cmd {
                    let rect = cmd_params.clip_rect;
                    let x = ((rect[0] - data.display_pos[0]) * data.framebuffer_scale[0])
                        .max(0.)
                        .min(size.0 as f32) as u32;
                    let y = ((rect[1] - data.display_pos[1]) * data.framebuffer_scale[1])
                        .max(0.)
                        .min(size.1 as f32) as u32;
                    let r = ((rect[2] - data.display_pos[0]) * data.framebuffer_scale[0])
                        .max(0.)
                        .min(size.0 as f32) as u32;
                    let b = ((rect[3] - data.display_pos[1]) * data.framebuffer_scale[1])
                        .max(0.)
                        .min(size.1 as f32) as u32;
                    if r <= x || b <= y {
                        continue;
                    }
                    pass.set_scissor_rect(x, y, r - x, b - y);
                    pass.set_bind_group(0, &groups[&cmd_params.texture_id], &[]);
                    pass.draw_indexed(
                        cmd_params.idx_offset as u32..(cmd_params.idx_offset + count) as u32,
                        cmd_params.vtx_offset as i32,
                        0..1,
                    );
                }
            }
        }
    }
}
