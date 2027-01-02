use std::{
    cell::RefCell,
    collections::HashMap,
    rc::{Rc, Weak},
};

use imgui::TextureId;

use crate::rendering::{
    ComponentFactory, MaterialDef, ProgramDesc, ProgramError, ProgramKey, ProgramSpec,
    ProgramSupport, RenderObjectHandle, RenderTarget, RenderTargetError, RenderingComponent,
    SamplerDef, StageZeroAddressing, Texture, TextureDef, VertexBuffer, VideoPlayer,
};

use super::{
    material::VitaGLMaterial,
    render_object::{VitaGLRenderObject, VitaGlResourceOwner},
    render_target::{PreviewResolve, VitaGLRenderTarget},
    shader::VitaGLShader,
    texture::VitaGLTexture,
};

pub struct VitaGLComponentFactory {
    owner: Rc<VitaGlResourceOwner>,
    shaders: RefCell<HashMap<ProgramKey, (ProgramSpec, Rc<VitaGLShader>)>>,
    textures: RefCell<HashMap<(String, SamplerDef, bool), Weak<VitaGLTexture>>>,
    preview_resolve: RefCell<Option<Rc<PreviewResolve>>>,
}

impl ComponentFactory for VitaGLComponentFactory {
    fn create_glyph_atlas_page(
        &self,
        extent: [u16; 2],
    ) -> Result<Box<dyn crate::rendering::GlyphAtlasPage>, Box<dyn std::error::Error>> {
        Ok(Box::new(super::glyph_atlas::VitaGlyphAtlasPage::new(
            extent,
        )?))
    }

    fn supports_preview_targets(&self) -> bool {
        true
    }

    fn try_create_preview_target(
        &self,
        width: u32,
        height: u32,
    ) -> Result<Box<dyn RenderTarget>, RenderTargetError> {
        let mut resolve = self.preview_resolve.borrow_mut();
        let target = VitaGLRenderTarget::new(self.owner.clone(), width, height, resolve.as_ref())?;
        if resolve.is_none() {
            *resolve = Some(target.resolver().clone());
        }
        Ok(Box::new(target))
    }

    fn program_support(&self, desc: &ProgramDesc) -> ProgramSupport {
        VitaGLShader::program_support(desc)
    }

    fn try_prepare_program(&self, spec: ProgramSpec) -> Result<ProgramSupport, ProgramError> {
        self.create_shader(spec)?;
        Ok(self.program_support(spec.desc()))
    }

    fn create_texture(&self, texture_def: &TextureDef) -> Box<dyn Texture> {
        texture_def.with_image(|img| {
            let rgba_image = img.unwrap_or(&TEXTURE_MISSING_IMAGE);
            Box::new(VitaGLTexture::new(
                rgba_image.width(),
                rgba_image.height(),
                &rgba_image,
            )) as Box<dyn Texture>
        })
    }

    fn create_imgui_texture(
        &self,
        buffer: &[u8],
        row_length: u32,
        width: u32,
        height: u32,
        texture_id: Option<TextureId>,
    ) -> (Box<dyn Texture>, TextureId) {
        let texture = VitaGLTexture::new(width, height, buffer);
        let texture_id = texture.texture_id();
        (Box::new(texture), TextureId::new(texture_id as usize))
    }

    fn remove_imgui_texture(&self, texture_id: Option<TextureId>) {}

    fn create_render_object(
        &self,
        vertices: VertexBuffer,
        indices: Vec<u32>,
        material_def: &MaterialDef,
        host_dynamic: bool,
    ) -> RenderObjectHandle {
        self.try_create_render_object(vertices, indices, material_def, host_dynamic)
            .unwrap_or_else(|error| panic!("prepare mesh '{}': {error}", material_def.debug_name()))
    }

    fn try_create_render_object(
        &self,
        vertices: VertexBuffer,
        indices: Vec<u32>,
        material_def: &MaterialDef,
        host_dynamic: bool,
    ) -> Result<RenderObjectHandle, Box<dyn std::error::Error>> {
        let material = self.create_material(material_def)?;
        let follow_up = material_def
            .follow_up()
            .map(|def| {
                self.create_material(def)
                    .map(|material| (material, material_def.follow_up_requires_translucency()))
            })
            .transpose()?;
        let vro = Rc::new(
            VitaGLRenderObject::new(
                self.owner.clone(),
                vertices,
                indices,
                material,
                follow_up,
                host_dynamic,
            )
            .map_err(|error| -> Box<dyn std::error::Error> { error.into() })?,
        );
        Ok(RenderObjectHandle::from_vitagl(vro))
    }

    fn create_rendering_component(&self, objects: Vec<RenderObjectHandle>) -> RenderingComponent {
        let mut component = RenderingComponent::new();
        for o in objects {
            component.push_render_object(o);
        }

        component
    }

    fn create_video_player(&self) -> Box<VideoPlayer> {
        Box::new(VideoPlayer::new())
    }
}

impl VitaGLComponentFactory {
    pub fn new() -> Self {
        Self {
            owner: Rc::new(VitaGlResourceOwner),
            shaders: RefCell::new(HashMap::new()),
            textures: RefCell::new(HashMap::new()),
            preview_resolve: RefCell::new(None),
        }
    }

    pub(super) fn resource_owner(&self) -> &Rc<VitaGlResourceOwner> {
        &self.owner
    }

    fn create_material(&self, def: &MaterialDef) -> anyhow::Result<Rc<VitaGLMaterial>> {
        let shader = self.create_shader(def.program_spec())?;
        let textures = def
            .textures()
            .iter()
            .zip(def.samplers())
            .take(super::shader::MATERIAL_TEXTURE_UNITS)
            .enumerate()
            .map(|(unit, (texture, sampler))| {
                self.material_texture(
                    texture,
                    *sampler,
                    unit == 0 && def.stage_zero_addressing() == StageZeroAddressing::Inherited,
                )
            })
            .collect::<Result<Vec<_>, _>>()?;
        let animation = def
            .texture_animation()
            .filter(|animation| animation.slot < textures.len() && !animation.frames.is_empty())
            .map(|animation| -> anyhow::Result<_> {
                let frames = animation
                    .frames
                    .iter()
                    .map(|texture| {
                        self.material_texture(
                            texture,
                            def.samplers()[animation.slot],
                            animation.slot == 0
                                && def.stage_zero_addressing() == StageZeroAddressing::Inherited,
                        )
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                Ok(super::material::NativeTextureAnimation {
                    slot: animation.slot,
                    frame_ms: animation.frame_ms,
                    frames,
                })
            })
            .transpose()?;
        Ok(Rc::new(VitaGLMaterial::new(
            def, shader, textures, animation,
        )))
    }

    fn material_texture(
        &self,
        def: &TextureDef,
        sampler: SamplerDef,
        mutable_address: bool,
    ) -> anyhow::Result<Rc<VitaGLTexture>> {
        let key = (def.cache_key().to_owned(), sampler, mutable_address);
        let mut textures = self.textures.borrow_mut();
        if let Some(texture) = textures.get(&key).and_then(Weak::upgrade) {
            return Ok(texture);
        }
        let texture = Rc::new(def.with_image(|image| {
            let image = image.unwrap_or(&TEXTURE_MISSING_IMAGE);
            VitaGLTexture::try_with_sampler(image.width(), image.height(), image, sampler)
        })?);
        textures.insert(key, Rc::downgrade(&texture));
        Ok(texture)
    }

    fn create_shader(&self, spec: ProgramSpec) -> Result<Rc<VitaGLShader>, ProgramError> {
        let desc = spec.desc();
        if self.program_support(desc) == ProgramSupport::Unsupported {
            return Err(ProgramError::Unsupported(desc.id));
        }
        let key = spec.key();
        let mut shaders = self.shaders.borrow_mut();
        if let Some((previous, shader)) = shaders.get(&key) {
            if previous.desc() != desc {
                return Err(ProgramError::CreationFailed {
                    program: desc.id,
                    reason: format!("conflicting ProgramDesc registered for {key:?}"),
                });
            }
            return Ok(shader.clone());
        }
        let shader = Rc::new(VitaGLShader::from_spec(spec).map_err(|error| {
            ProgramError::CreationFailed {
                program: desc.id,
                reason: error.to_string(),
            }
        })?);
        shaders.insert(key, (spec, shader.clone()));
        Ok(shader)
    }
}

lazy_static::lazy_static! {
    static ref TEXTURE_MISSING_IMAGE: image::RgbaImage
         = image::load_from_memory(radiance_assets::TEXTURE_MISSING_TEXTURE_FILE).unwrap().to_rgba8();
}
