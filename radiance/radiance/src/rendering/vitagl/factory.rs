use std::{cell::RefCell, collections::HashMap, rc::Rc};

use imgui::TextureId;

use crate::rendering::{
    ComponentFactory, MaterialDef, ProgramDesc, ProgramError, ProgramKey, ProgramSpec,
    ProgramSupport, RenderObjectHandle, RenderingComponent, Texture, TextureDef, VertexBuffer,
    VideoPlayer,
};

use super::{
    material::VitaGLMaterial,
    render_object::{VitaGLRenderObject, VitaGlResourceOwner},
    shader::VitaGLShader,
    texture::VitaGLTexture,
};

pub struct VitaGLComponentFactory {
    owner: Rc<VitaGlResourceOwner>,
    shaders: RefCell<HashMap<ProgramKey, (ProgramSpec, Rc<VitaGLShader>)>>,
}

impl ComponentFactory for VitaGLComponentFactory {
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
        let material = Rc::new(VitaGLMaterial::new(
            material_def,
            self.create_shader(material_def.program_spec())?,
        ));
        let vro = Rc::new(
            VitaGLRenderObject::new(
                self.owner.clone(),
                vertices,
                indices,
                material,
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
        }
    }

    pub(super) fn resource_owner(&self) -> &Rc<VitaGlResourceOwner> {
        &self.owner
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
