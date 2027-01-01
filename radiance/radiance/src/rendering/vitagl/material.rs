use std::rc::Rc;

use image::RgbaImage;

use crate::rendering::{MaterialDef, MaterialKey, MaterialParams, ProgramSpec};

use super::{shader::VitaGLShader, texture::VitaGLTexture};

pub struct VitaGLMaterial {
    key: MaterialKey,
    params: MaterialParams,
    program: ProgramSpec,
    shader: Rc<VitaGLShader>,
    textures: Vec<Rc<VitaGLTexture>>,
}

impl std::fmt::Debug for VitaGLMaterial {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_fmt(format_args!("VitaGLMaterial"))
    }
}

impl VitaGLMaterial {
    pub fn new(def: &MaterialDef, shader: Rc<VitaGLShader>) -> Self {
        let textures = def
            .textures()
            .iter()
            .map(|t| {
                t.with_image(|img| {
                    let image = img.unwrap_or(&TEXTURE_MISSING);
                    Rc::new(VitaGLTexture::new(image.width(), image.height(), image))
                })
            })
            .collect();

        Self {
            key: def.key(),
            params: *def.params(),
            program: def.program_spec(),
            shader,
            textures,
        }
    }

    pub fn shader(&self) -> &VitaGLShader {
        &self.shader
    }

    pub fn textures(&self) -> &[Rc<VitaGLTexture>] {
        &self.textures
    }

    pub fn key(&self) -> MaterialKey {
        self.key
    }

    pub fn params(&self) -> &MaterialParams {
        &self.params
    }

    pub fn program_spec(&self) -> ProgramSpec {
        self.program
    }
}

lazy_static::lazy_static! {
static ref TEXTURE_MISSING: RgbaImage =
image::load_from_memory(radiance_assets::TEXTURE_MISSING_TEXTURE_FILE)
    .unwrap()
    .to_rgba8();
}
