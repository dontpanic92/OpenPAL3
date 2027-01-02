use super::*;
use std::{borrow::Cow, collections::HashMap};
use uniform_buffers::MaterialParamsGpu;
use wgpu::util::DeviceExt;

pub(super) struct Draw {
    pub object: Rc<WgpuRenderObject>,
    pub instance: PerInstanceUniformBuffer,
    pub params: MaterialParams,
    pub key: MaterialKey,
    pub alpha_ref: i32,
}
impl Draw {
    pub fn new(
        object: Rc<WgpuRenderObject>,
        instance: PerInstanceUniformBuffer,
        params: MaterialParams,
    ) -> Self {
        let mut key = object.material.key();
        if object.material.program_spec().supports_actor_alpha_tint() && params.tint[3] < 1. {
            key.blend = BlendMode::AlphaBlend;
            key.depth = DepthMode::TestOnly;
        }
        let alpha_ref = if key.blend == BlendMode::AlphaBlend {
            params.strict_alpha_coverage.map_or(0, |a| -(a as i32))
        } else {
            0
        };
        Self {
            object,
            instance,
            params,
            key,
            alpha_ref,
        }
    }
    pub fn coverage(&self) -> Option<Self> {
        if self.alpha_ref >= 0 {
            return None;
        }
        let mut key = self.key;
        key.blend = BlendMode::Opaque;
        key.depth = DepthMode::TestWrite;
        Some(Self {
            object: self.object.clone(),
            instance: self.instance,
            params: self.params,
            key,
            alpha_ref: -self.alpha_ref,
        })
    }
}
pub(super) struct Pipelines {
    format: TextureFormat,
    layouts: [BindGroupLayout; 4],
    layout: PipelineLayout,
    cache: HashMap<(MaterialKey, u32), RenderPipeline>,
    shadow: TextureView,
    shadow_sampler: Sampler,
}
fn uniform(binding: u32, dynamic: bool, size: u64) -> BindGroupLayoutEntry {
    BindGroupLayoutEntry {
        binding,
        visibility: ShaderStages::VERTEX_FRAGMENT,
        ty: BindingType::Buffer {
            ty: BufferBindingType::Uniform,
            has_dynamic_offset: dynamic,
            min_binding_size: BufferSize::new(size),
        },
        count: None,
    }
}
fn texture(binding: u32, dimension: TextureViewDimension, depth: bool) -> BindGroupLayoutEntry {
    BindGroupLayoutEntry {
        binding,
        visibility: ShaderStages::FRAGMENT,
        ty: BindingType::Texture {
            sample_type: if depth {
                TextureSampleType::Depth
            } else {
                TextureSampleType::Float { filterable: true }
            },
            view_dimension: dimension,
            multisampled: false,
        },
        count: None,
    }
}
fn sampler(binding: u32, comparison: bool) -> BindGroupLayoutEntry {
    BindGroupLayoutEntry {
        binding,
        visibility: ShaderStages::FRAGMENT,
        ty: BindingType::Sampler(if comparison {
            SamplerBindingType::Comparison
        } else {
            SamplerBindingType::Filtering
        }),
        count: None,
    }
}
fn buffer<T>(device: &Device, v: &T) -> Buffer {
    device.create_buffer_init(&util::BufferInitDescriptor {
        label: None,
        contents: bytes(v),
        usage: BufferUsages::UNIFORM,
    })
}
fn entry(binding: u32, resource: BindingResource<'_>) -> BindGroupEntry<'_> {
    BindGroupEntry { binding, resource }
}
impl Pipelines {
    pub(super) fn cached_pipeline_count(&self) -> usize {
        self.cache.len()
    }
    pub fn new(f: &GpuFactory, format: TextureFormat) -> Self {
        let d = &f.device;
        let create = |entries: &[BindGroupLayoutEntry]| {
            d.create_bind_group_layout(&BindGroupLayoutDescriptor {
                label: None,
                entries,
            })
        };
        let layouts = [
            create(&[
                uniform(
                    0,
                    false,
                    std::mem::size_of::<PerFrameUniformBuffer>() as u64,
                ),
                texture(1, TextureViewDimension::D2Array, false),
                sampler(17, false),
            ]),
            create(&[uniform(
                0,
                true,
                std::mem::size_of::<PerInstanceUniformBuffer>() as u64,
            )]),
            create(&[
                texture(0, TextureViewDimension::D2, false),
                texture(1, TextureViewDimension::D2, false),
                sampler(16, false),
                sampler(17, false),
            ]),
            create(&[
                uniform(0, true, std::mem::size_of::<MaterialParamsGpu>() as u64),
                uniform(1, true, 64),
            ]),
        ];
        let layout = d.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &layouts.iter().map(Some).collect::<Vec<_>>(),
            immediate_size: 0,
        });
        let shadow = d
            .create_texture(&TextureDescriptor {
                label: Some("empty shadow"),
                size: Extent3d {
                    width: 1,
                    height: 1,
                    depth_or_array_layers: 3,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format: TextureFormat::Rgba8Unorm,
                usage: TextureUsages::TEXTURE_BINDING | TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
                texture_binding_view_dimension: None,
            })
            .create_view(&TextureViewDescriptor {
                dimension: Some(TextureViewDimension::D2Array),
                ..Default::default()
            });
        let shadow_sampler = d.create_sampler(&SamplerDescriptor {
            ..Default::default()
        });
        Self {
            format,
            layouts,
            layout,
            cache: Default::default(),
            shadow,
            shadow_sampler,
        }
    }
    fn build(&self, f: &GpuFactory, draw: &Draw) -> Result<RenderPipeline, String> {
        let object = &draw.object;
        let def = &object.material;
        let key = draw.key;
        let (vert, frag) = match def.program_desc().vulkan {
            VulkanProgramArtifacts::Spirv { vert, frag }
            | VulkanProgramArtifacts::SpirvWithWeightedSkin { vert, frag, .. } => (vert, frag),
            _ => return Err("no SPIR-V".into()),
        };
        let shader = |src: &[u8]| -> Result<ShaderModule, String> {
            let n = naga::front::spv::parse_u8_slice(
                src,
                &naga::front::spv::Options {
                    adjust_coordinate_space: true,
                    strict_capabilities: true,
                    block_ctx_dump_prefix: None,
                },
            )
            .map_err(|e| e.to_string())?;
            Ok(f.device.create_shader_module(ShaderModuleDescriptor {
                label: Some(def.debug_name()),
                source: ShaderSource::Naga(Cow::Owned(n)),
            }))
        };
        let vs = shader(vert)?;
        let fs = shader(frag)?;
        let cpu = object.cpu.borrow();
        let l = cpu.layout();
        let mut attributes = vec![];
        for (component, location, format) in [
            (VertexComponents::POSITION, 0, VertexFormat::Float32x3),
            (VertexComponents::NORMAL, 1, VertexFormat::Float32x3),
            (VertexComponents::TEXCOORD, 2, VertexFormat::Float32x2),
            (VertexComponents::TEXCOORD2, 3, VertexFormat::Float32x2),
            (VertexComponents::DIFFUSE_ARGB, 4, VertexFormat::Uint32),
            (VertexComponents::TANGENT, 3, VertexFormat::Float32x3),
        ] {
            if def.program_desc().vertex_components.contains(component) {
                let offset = l.get_offset(component).ok_or("missing vertex attribute")?;
                attributes.push(VertexAttribute {
                    format,
                    offset: offset as u64,
                    shader_location: location,
                });
            }
        }
        let write = matches!(
            key.depth,
            DepthMode::TestWrite | DepthMode::TestWriteLessEqual
        );
        let compare = match key.depth {
            DepthMode::Disabled => CompareFunction::Always,
            DepthMode::TestWriteLessEqual | DepthMode::TestOnlyLessEqual | DepthMode::Skybox => {
                CompareFunction::LessEqual
            }
            _ => CompareFunction::Less,
        };
        let cull = match key.cull {
            CullMode::Back => Some(Face::Back),
            CullMode::Front => Some(Face::Front),
            CullMode::None => None,
        };
        Ok(f.device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some(def.debug_name()),
            layout: Some(&self.layout),
            vertex: VertexState {
                module: &vs,
                entry_point: Some("main"),
                compilation_options: Default::default(),
                buffers: &[Some(VertexBufferLayout {
                    array_stride: l.size() as u64,
                    step_mode: VertexStepMode::Vertex,
                    attributes: &attributes,
                })],
            },
            primitive: PrimitiveState {
                front_face: FrontFace::Ccw,
                cull_mode: cull,
                ..Default::default()
            },
            depth_stencil: Some(DepthStencilState {
                format: TextureFormat::Depth24Plus,
                depth_write_enabled: Some(write),
                depth_compare: Some(compare),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: Default::default(),
            fragment: Some(FragmentState {
                module: &fs,
                entry_point: Some("main"),
                compilation_options: Default::default(),
                targets: &[Some(ColorTargetState {
                    format: self.format,
                    blend: blend(def, key.blend),
                    write_mask: ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        }))
    }
    pub fn render(
        &mut self,
        f: &GpuFactory,
        encoder: &mut CommandEncoder,
        target: &TextureView,
        depth: &TextureView,
        frame: &PerFrameUniformBuffer,
        draws: &[Draw],
        rect: (f32, f32, f32, f32),
        clear: [f32; 4],
        elapsed_ms: u64,
    ) {
        let d = &f.device;
        let frame_buffer = buffer(d, frame);
        let group = |index: usize, entries: &[BindGroupEntry]| {
            d.create_bind_group(&BindGroupDescriptor {
                label: None,
                layout: &self.layouts[index],
                entries,
            })
        };
        let g0 = group(
            0,
            &[
                entry(0, frame_buffer.as_entire_binding()),
                entry(1, BindingResource::TextureView(&self.shadow)),
                entry(17, BindingResource::Sampler(&self.shadow_sampler)),
            ],
        );
        let alignment = d.limits().min_uniform_buffer_offset_alignment as usize;
        let stride = |n: usize| n.div_ceil(alignment) * alignment;
        let si = stride(std::mem::size_of::<PerInstanceUniformBuffer>());
        let sm = stride(std::mem::size_of::<MaterialParamsGpu>());
        let ss = stride(64);
        let mut iv = vec![0; si * draws.len().max(1)];
        let mut mv = vec![0; sm * draws.len().max(1)];
        let mut sv = vec![0; ss * draws.len().max(1)];
        let mut textures = Vec::with_capacity(draws.len());
        for (i, draw) in draws.iter().enumerate() {
            let object = &draw.object;
            let material = &object.material;
            let key = (draw.key, object.cpu.borrow().components().bits());
            if !self.cache.contains_key(&key) {
                match self.build(f, draw) {
                    Ok(p) => {
                        self.cache.insert(key, p);
                    }
                    Err(e) => log::warn!("WebGPU program {}: {e}", material.debug_name()),
                }
            }
            let p = MaterialParamsGpu::from_params(&draw.params);
            let mut specs = [0u32; 16];
            specs[0] = u32::from(
                draw.key.blend == BlendMode::AlphaTest
                    || (draw.key.blend == BlendMode::AlphaBlend
                        && draw.key.depth == DepthMode::TestWriteLessEqual),
            );
            specs[1] = u32::from(draw.key.blend == BlendMode::AlphaBlend);
            specs[7] = u32::from(draw.key.depth == DepthMode::Skybox);
            specs[9] = draw.alpha_ref as u32;
            for &(id, value) in material.program_spec().custom_spec_constants() {
                if id < 16 {
                    specs[id as usize] = value;
                }
            }
            iv[i * si..i * si + bytes(&draw.instance).len()].copy_from_slice(bytes(&draw.instance));
            mv[i * sm..i * sm + bytes(&p).len()].copy_from_slice(bytes(&p));
            sv[i * ss..i * ss + 64].copy_from_slice(bytes(&specs));
            let t = |i: usize| {
                if let Some((slot, ms, frames)) = &object.animation {
                    if *slot == i {
                        return &frames[(elapsed_ms / u64::from(*ms)) as usize % frames.len()];
                    }
                }
                object.textures.get(i).unwrap_or(&f.white)
            };
            let s = |i: usize| object.samplers.get(i).unwrap_or(&f.default_sampler);
            textures.push(group(
                2,
                &[
                    entry(0, BindingResource::TextureView(&t(0).view)),
                    entry(1, BindingResource::TextureView(&t(1).view)),
                    entry(16, BindingResource::Sampler(s(0))),
                    entry(17, BindingResource::Sampler(s(1))),
                ],
            ));
        }
        let make = |data: &[u8]| {
            d.create_buffer_init(&util::BufferInitDescriptor {
                label: None,
                contents: data,
                usage: BufferUsages::UNIFORM,
            })
        };
        let ib = make(&iv);
        let mb = make(&mv);
        let sb = make(&sv);
        fn sized(b: &Buffer, size: usize) -> BindingResource<'_> {
            BindingResource::Buffer(BufferBinding {
                buffer: b,
                offset: 0,
                size: BufferSize::new(size as u64),
            })
        }
        let g1 = group(
            1,
            &[entry(
                0,
                sized(&ib, std::mem::size_of::<PerInstanceUniformBuffer>()),
            )],
        );
        let g3 = group(
            3,
            &[
                entry(0, sized(&mb, std::mem::size_of::<MaterialParamsGpu>())),
                entry(1, sized(&sb, 64)),
            ],
        );
        let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
            label: Some("scene"),
            color_attachments: &[Some(RenderPassColorAttachment {
                view: target,
                resolve_target: None,
                depth_slice: None,
                ops: Operations {
                    load: wgpu::LoadOp::Clear(Color {
                        r: clear[0] as f64,
                        g: clear[1] as f64,
                        b: clear[2] as f64,
                        a: clear[3] as f64,
                    }),
                    store: StoreOp::Store,
                },
            })],
            depth_stencil_attachment: Some(RenderPassDepthStencilAttachment {
                view: depth,
                depth_ops: Some(Operations {
                    load: wgpu::LoadOp::Clear(1.),
                    store: StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        if rect.2 <= 0. || rect.3 <= 0. {
            return;
        }
        pass.set_viewport(rect.0, rect.1, rect.2, rect.3, 0., 1.);
        pass.set_bind_group(0, &g0, &[]);
        for (i, draw) in draws.iter().enumerate() {
            let o = &draw.object;
            let k = (draw.key, o.cpu.borrow().components().bits());
            let Some(p) = self.cache.get(&k) else {
                continue;
            };
            pass.set_pipeline(p);
            pass.set_bind_group(1, &g1, &[(i * si) as u32]);
            pass.set_bind_group(2, &textures[i], &[]);
            pass.set_bind_group(3, &g3, &[(i * sm) as u32, (i * ss) as u32]);
            pass.set_vertex_buffer(0, o.vertex.slice(..));
            pass.set_index_buffer(o.index.slice(..), IndexFormat::Uint32);
            pass.draw_indexed(0..o.count.get(), 0, 0..1);
        }
    }
}
fn blend(m: &MaterialDef, mode: BlendMode) -> Option<BlendState> {
    use BlendFactor::*;
    let (mut sc, dc, mut sa, da) = match mode {
        BlendMode::Opaque => return None,
        BlendMode::AlphaTest if m.program_spec().alpha_test_disables_blend() => return None,
        BlendMode::AlphaTest | BlendMode::AlphaBlend => {
            (One, OneMinusSrcAlpha, One, OneMinusSrcAlpha)
        }
        BlendMode::Additive => (One, One, Zero, One),
        BlendMode::Multiply => (Dst, Zero, Zero, One),
        BlendMode::MultiplyInverseSourceColor => (Zero, OneMinusSrc, Zero, One),
        BlendMode::Screen => (One, OneMinusSrc, One, OneMinusSrcAlpha),
        BlendMode::InverseAlphaBlend => (OneMinusSrcAlpha, SrcAlpha, OneMinusSrcAlpha, SrcAlpha),
        BlendMode::SourceDestinationAlpha => (SrcAlpha, DstAlpha, SrcAlpha, DstAlpha),
        BlendMode::AlphaScreen => (SrcAlpha, OneMinusSrc, SrcAlpha, OneMinusSrcAlpha),
        BlendMode::ColorScreen => (Src, OneMinusSrc, SrcAlpha, OneMinusSrcAlpha),
    };
    match (m.program_spec().blend_alpha_policy(), mode) {
        (BlendAlphaPolicy::StraightAlpha, BlendMode::AlphaBlend | BlendMode::Additive)
        | (
            BlendAlphaPolicy::StraightAlphaOnly | BlendAlphaPolicy::StraightAlphaAdditiveOne,
            BlendMode::AlphaBlend,
        ) => {
            sc = SrcAlpha;
            sa = SrcAlpha
        }
        (
            BlendAlphaPolicy::StraightAlphaAdditiveOne | BlendAlphaPolicy::AdditiveOne,
            BlendMode::Additive,
        ) => {
            sc = One;
            sa = One
        }
        _ => {}
    }
    Some(BlendState {
        color: BlendComponent {
            src_factor: sc,
            dst_factor: dc,
            operation: BlendOperation::Add,
        },
        alpha: BlendComponent {
            src_factor: sa,
            dst_factor: da,
            operation: BlendOperation::Add,
        },
    })
}
