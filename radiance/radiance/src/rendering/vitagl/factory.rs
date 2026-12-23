use std::{cell::RefCell, collections::HashMap, rc::Rc};

use imgui::TextureId;

use crate::rendering::{
    ComponentFactory, MaterialDef, ProgramDesc, ProgramKey, ProgramSpec, RenderObjectHandle,
    RenderingComponent, Shader, Texture, TextureDef, VertexBuffer, VideoPlayer,
    VitaGlProgramArtifacts,
};

use super::{
    material::VitaGLMaterial, render_object::VitaGLRenderObject, shader::VitaGLShader,
    texture::VitaGLTexture,
};

pub struct VitaGLComponentFactory {
    shaders: RefCell<HashMap<ProgramKey, Rc<VitaGLShader>>>,
}

impl ComponentFactory for VitaGLComponentFactory {
    fn supports_program(&self, desc: &ProgramDesc) -> bool {
        matches!(desc.vitagl, VitaGlProgramArtifacts::Cg { .. })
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
        let material = Rc::new(VitaGLMaterial::new(
            material_def,
            self.create_shader(material_def.program_spec()),
        ));
        let vro =
            Rc::new(VitaGLRenderObject::new(vertices, indices, material, host_dynamic).unwrap());
        RenderObjectHandle::from_vitagl(vro)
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

    fn create_render_target(
        &self,
        _width: u32,
        _height: u32,
    ) -> Box<dyn crate::rendering::RenderTarget> {
        // vitagl backend does not yet support offscreen render targets.
        // Tracked in plan.md under todo `vitagl-stub` — once the editor
        // ships on Vita this will need a real FBO-backed implementation.
        unimplemented!("vitagl backend does not yet support offscreen render targets");
    }
}

impl VitaGLComponentFactory {
    pub fn new() -> Self {
        Self {
            shaders: RefCell::new(HashMap::new()),
        }
    }

    fn create_shader(&self, spec: ProgramSpec) -> Rc<VitaGLShader> {
        self.shaders
            .borrow_mut()
            .entry(spec.key())
            .or_insert_with(|| Rc::new(VitaGLShader::from_spec(spec).unwrap()))
            .clone()
    }
}

lazy_static::lazy_static! {
    static ref TEXTURE_MISSING_IMAGE: image::RgbaImage
         = image::load_from_memory(radiance_assets::TEXTURE_MISSING_TEXTURE_FILE).unwrap().to_rgba8();
}
