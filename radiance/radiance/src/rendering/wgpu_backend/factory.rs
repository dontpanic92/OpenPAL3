use super::*;
use crate::rendering::factory::{GlyphAtlasPage, GlyphAtlasTextureId, check_glyph_upload};
use imgui::TextureId;
use std::{
    cell::{Cell, RefMut},
    collections::HashMap,
    rc::Weak,
};
use wgpu::util::DeviceExt;

#[derive(Clone)]
pub(super) struct GpuTexture {
    pub texture: wgpu::Texture,
    pub view: TextureView,
    size: (u32, u32),
}
impl super::super::Texture for GpuTexture {
    fn width(&self) -> u32 {
        self.size.0
    }
    fn height(&self) -> u32 {
        self.size.1
    }
}
impl GpuTexture {
    pub fn new(
        device: &Device,
        w: u32,
        h: u32,
        format: TextureFormat,
        usage: TextureUsages,
    ) -> Self {
        let texture = device.create_texture(&TextureDescriptor {
            label: None,
            size: extent(w, h),
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format,
            usage,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let view = texture.create_view(&TextureViewDescriptor::default());
        Self {
            texture,
            view,
            size: (w, h),
        }
    }
    fn write(&self, queue: &Queue, data: &[u8], stride: u32) {
        queue.write_texture(
            TexelCopyTextureInfo {
                texture: &self.texture,
                mip_level: 0,
                origin: Origin3d::ZERO,
                aspect: TextureAspect::All,
            },
            data,
            TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(stride * 4),
                rows_per_image: Some(self.size.1),
            },
            extent(self.size.0, self.size.1),
        );
    }
}
struct GpuGlyphAtlasPage {
    texture: Rc<GpuTexture>,
    images: Rc<RefCell<HashMap<usize, Rc<GpuTexture>>>>,
    id: GlyphAtlasTextureId,
    extent: [u16; 2],
    queue: Queue,
}

impl GlyphAtlasPage for GpuGlyphAtlasPage {
    fn texture_id(&self) -> GlyphAtlasTextureId {
        self.id
    }

    fn upload(
        &mut self,
        origin: [u16; 2],
        size: [u16; 2],
        coverage: &[u8],
    ) -> Result<(), Box<dyn std::error::Error>> {
        check_glyph_upload(self.extent, origin, size, coverage)?;
        let [width, height] = size.map(u32::from);
        self.queue.write_texture(
            TexelCopyTextureInfo {
                texture: &self.texture.texture,
                mip_level: 0,
                origin: Origin3d {
                    x: origin[0].into(),
                    y: origin[1].into(),
                    z: 0,
                },
                aspect: TextureAspect::All,
            },
            coverage,
            TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(width),
                rows_per_image: Some(height),
            },
            extent(width, height),
        );
        Ok(())
    }
}

impl Drop for GpuGlyphAtlasPage {
    fn drop(&mut self) {
        self.images.borrow_mut().remove(&self.id.raw());
    }
}

pub struct WgpuRenderObject {
    pub(super) cpu: RefCell<VertexBuffer>,
    pub(super) vertex: Buffer,
    pub(super) index: Buffer,
    pub(super) material: MaterialDef,
    pub(super) params: Cell<MaterialParams>,
    pub(super) count: Cell<u32>,
    max_count: u32,
    centroid: Cell<[f32; 3]>,
    bounds: Cell<Option<([f32; 3], [f32; 3])>>,
    queue: Queue,
    pub(super) textures: Vec<Rc<GpuTexture>>,
    pub(super) samplers: Vec<Sampler>,
    pub(super) animation: Option<(usize, u32, Vec<Rc<GpuTexture>>)>,
}
impl RenderObject for WgpuRenderObject {
    fn update_vertices(&self, updater: &dyn Fn(RefMut<VertexBuffer>)) {
        updater(self.cpu.borrow_mut());
        let cpu = self.cpu.borrow();
        self.queue.write_buffer(&self.vertex, 0, cpu.data());
        self.centroid.set(cpu.aabb_centroid());
        self.bounds.set(None);
    }
    fn set_active_index_count(&self, n: u32) -> bool {
        if n > self.max_count {
            return false;
        }
        self.count.set(n);
        true
    }
    fn local_centroid(&self) -> [f32; 3] {
        self.centroid.get()
    }
    fn local_aabb(&self) -> Option<([f32; 3], [f32; 3])> {
        self.bounds.get()
    }
    fn set_uv_xform(&self, scale: [f32; 2], offset: [f32; 2]) {
        let mut p = self.params.get();
        p.uv_scale = scale;
        p.uv_offset = offset;
        self.params.set(p);
    }
    fn set_alpha_override(&self, alpha: Option<f32>) -> bool {
        if alpha.is_some_and(|a| {
            !a.is_finite() || !self.material.program_spec().supports_actor_alpha_tint()
        }) {
            return false;
        }
        let mut p = self.params.get();
        p.tint[3] = alpha.unwrap_or(self.material.params().tint[3]);
        self.params.set(p);
        true
    }
    fn set_tint_override(&self, tint: Option<[f32; 3]>) -> bool {
        if tint.is_some_and(|t| {
            t.iter().any(|c| !c.is_finite())
                || !self.material.program_spec().supports_actor_alpha_tint()
        }) {
            return false;
        }
        let mut p = self.params.get();
        p.tint[..3]
            .copy_from_slice(&tint.unwrap_or(self.material.params().tint[..3].try_into().unwrap()));
        self.params.set(p);
        true
    }
    fn set_color_override(&self, color: Option<[u8; 4]>) -> bool {
        let mut p = self.params.get();
        p.tint = color
            .map(|v| v.map(|b| b as f32 / 255.))
            .unwrap_or(self.material.params().tint);
        self.params.set(p);
        true
    }
    fn set_custom_material_flag_y(&self, value: f32) {
        let mut p = self.params.get();
        p.custom_opacity = Some(value);
        self.params.set(p);
    }
    fn material_debug_name(&self) -> Option<&str> {
        Some(self.material.debug_name())
    }
    fn material_texture_name(&self) -> Option<&str> {
        self.material.textures().first().map(|t| t.name())
    }
    fn uv_animation_binding(&self) -> Option<&str> {
        self.material.uv_animation_binding()
    }
}

pub(super) struct GpuFactory {
    pub device: Device,
    pub queue: Queue,
    pub format: TextureFormat,
    cache: RefCell<HashMap<String, Weak<GpuTexture>>>,
    pub images: Rc<RefCell<HashMap<usize, Rc<GpuTexture>>>>,
    next: Cell<usize>,
    pub white: Rc<GpuTexture>,
    pub default_sampler: Sampler,
}
impl GpuFactory {
    pub fn new(device: Device, queue: Queue, format: TextureFormat) -> Self {
        let white = Rc::new(GpuTexture::new(
            &device,
            1,
            1,
            TextureFormat::Rgba8Unorm,
            TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
        ));
        white.write(&queue, &[255; 4], 1);
        let default_sampler = device.create_sampler(&SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        Self {
            device,
            queue,
            format,
            cache: Default::default(),
            images: Default::default(),
            next: Cell::new(1),
            white,
            default_sampler,
        }
    }
    pub fn image(&self, def: &TextureDef) -> Rc<GpuTexture> {
        if let Some(t) = self
            .cache
            .borrow()
            .get(def.cache_key())
            .and_then(Weak::upgrade)
        {
            return t;
        }
        let t = def.with_image(|img| match img {
            Some(i) => {
                let t = GpuTexture::new(
                    &self.device,
                    i.width(),
                    i.height(),
                    TextureFormat::Rgba8Unorm,
                    TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
                );
                t.write(&self.queue, i.as_raw(), i.width());
                Rc::new(t)
            }
            None => self.white.clone(),
        });
        self.cache
            .borrow_mut()
            .insert(def.cache_key().into(), Rc::downgrade(&t));
        t
    }
    fn sampler(&self, d: &SamplerDef) -> Sampler {
        let f = |v| match v {
            super::super::FilterMode::Nearest => wgpu::FilterMode::Nearest,
            super::super::FilterMode::Linear => wgpu::FilterMode::Linear,
        };
        let a = |v| match v {
            super::super::AddressMode::Repeat => wgpu::AddressMode::Repeat,
            super::super::AddressMode::Mirror => wgpu::AddressMode::MirrorRepeat,
            _ => wgpu::AddressMode::ClampToEdge,
        };
        self.device.create_sampler(&SamplerDescriptor {
            mag_filter: f(d.mag_filter),
            min_filter: f(d.min_filter),
            address_mode_u: a(d.address_u),
            address_mode_v: a(d.address_v),
            address_mode_w: a(d.address_w),
            ..Default::default()
        })
    }
    pub fn object(
        &self,
        v: VertexBuffer,
        indices: Vec<u32>,
        m: &MaterialDef,
    ) -> Rc<WgpuRenderObject> {
        let vertex = self.device.create_buffer_init(&util::BufferInitDescriptor {
            label: None,
            contents: if v.data().is_empty() {
                &[0; 4]
            } else {
                v.data()
            },
            usage: BufferUsages::VERTEX | BufferUsages::COPY_DST,
        });
        let index = self.device.create_buffer_init(&util::BufferInitDescriptor {
            label: None,
            contents: if indices.is_empty() {
                &[0; 4]
            } else {
                slice_bytes(&indices)
            },
            usage: BufferUsages::INDEX,
        });
        let textures = m.textures().iter().map(|t| self.image(t)).collect();
        let samplers = m.samplers().iter().map(|s| self.sampler(s)).collect();
        let animation = m
            .texture_animation()
            .filter(|a| !a.frames.is_empty())
            .map(|a| {
                (
                    a.slot,
                    a.frame_ms.get(),
                    a.frames.iter().map(|t| self.image(t)).collect(),
                )
            });
        let n = indices.len() as u32;
        let centroid = Cell::new(v.aabb_centroid());
        let bounds = Cell::new(v.aabb_min_max());
        Rc::new(WgpuRenderObject {
            cpu: RefCell::new(v),
            vertex,
            index,
            material: m.clone(),
            params: Cell::new(*m.params()),
            count: Cell::new(n),
            max_count: n,
            centroid,
            bounds,
            queue: self.queue.clone(),
            textures,
            samplers,
            animation,
        })
    }
    pub fn register(&self, t: Rc<GpuTexture>, id: Option<TextureId>) -> TextureId {
        let id = id.unwrap_or_else(|| {
            let v = self.next.get();
            self.next.set(v + 1);
            TextureId::new(v)
        });
        self.images.borrow_mut().insert(id.id(), t);
        id
    }
}
impl ComponentFactory for GpuFactory {
    fn create_glyph_atlas_page(
        &self,
        size: [u16; 2],
    ) -> Result<Box<dyn GlyphAtlasPage>, Box<dyn std::error::Error>> {
        let [width, height] = size.map(u32::from);
        let limit = self.device.limits().max_texture_dimension_2d;
        if width == 0 || height == 0 || width > limit || height > limit {
            return Err("invalid WebGPU glyph atlas extent".into());
        }
        let texture = Rc::new(GpuTexture::new(
            &self.device,
            width,
            height,
            TextureFormat::R8Unorm,
            TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
        ));
        let id = self.register(texture.clone(), None);
        Ok(Box::new(GpuGlyphAtlasPage {
            texture,
            images: self.images.clone(),
            id: GlyphAtlasTextureId::from_raw(id.id()),
            extent: size,
            queue: self.queue.clone(),
        }))
    }

    fn program_support(&self, d: &ProgramDesc) -> ProgramSupport {
        if matches!(d.vulkan, VulkanProgramArtifacts::Unsupported) {
            ProgramSupport::Unsupported
        } else {
            ProgramSupport::Native
        }
    }
    fn try_prepare_program(&self, s: ProgramSpec) -> Result<ProgramSupport, ProgramError> {
        let p = self.program_support(s.desc());
        if p == ProgramSupport::Unsupported {
            Err(ProgramError::Unsupported(s.desc().id))
        } else {
            Ok(p)
        }
    }
    fn supports_alpha_override(&self, m: &MaterialDef) -> bool {
        m.program_desc().supports_actor_alpha_tint
    }
    fn supports_custom_material_params(&self) -> bool {
        true
    }
    fn supports_color_override(&self, _: &MaterialDef) -> bool {
        true
    }
    fn create_texture(&self, d: &TextureDef) -> Box<dyn super::super::Texture> {
        Box::new((*self.image(d)).clone())
    }
    fn create_imgui_texture(
        &self,
        buffer: &[u8],
        row_length: u32,
        width: u32,
        height: u32,
        texture_id: Option<TextureId>,
    ) -> (Box<dyn super::super::Texture>, TextureId) {
        let existing = texture_id
            .and_then(|id| self.images.borrow().get(&id.id()).cloned())
            .filter(|t| t.size == (width, height));
        let t = existing.unwrap_or_else(|| {
            Rc::new(GpuTexture::new(
                &self.device,
                width,
                height,
                TextureFormat::Rgba8Unorm,
                TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
            ))
        });
        t.write(
            &self.queue,
            buffer,
            if row_length == 0 { width } else { row_length },
        );
        let id = self.register(t.clone(), texture_id);
        (Box::new((*t).clone()), id)
    }
    fn remove_imgui_texture(&self, id: Option<TextureId>) {
        if let Some(id) = id {
            self.images.borrow_mut().remove(&id.id());
        }
    }
    fn create_render_object(
        &self,
        v: VertexBuffer,
        i: Vec<u32>,
        m: &MaterialDef,
        _dynamic: bool,
    ) -> RenderObjectHandle {
        RenderObjectHandle::from_wgpu(self.object(v, i, m))
    }
    fn create_rendering_component(&self, objects: Vec<RenderObjectHandle>) -> RenderingComponent {
        let mut c = RenderingComponent::new();
        for o in objects {
            c.push_render_object(o);
        }
        c
    }
    fn supports_preview_targets(&self) -> bool {
        true
    }
    fn try_create_preview_target(
        &self,
        w: u32,
        h: u32,
    ) -> Result<Box<dyn RenderTarget>, RenderTargetError> {
        Ok(Box::new(WgpuRenderTarget::new(self, w, h)?))
    }
    fn create_video_player(&self) -> Box<VideoPlayer> {
        Box::new(VideoPlayer::new())
    }
}
