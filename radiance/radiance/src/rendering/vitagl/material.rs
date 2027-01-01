use std::{num::NonZeroU32, rc::Rc};

use crate::rendering::{
    AddressMode, MaterialDef, MaterialKey, MaterialParams, ProgramSpec, StageZeroAddressing,
};
use vitagl_sys::*;

use super::{
    shader::{MATERIAL_TEXTURE_UNITS, VitaGLShader},
    texture::VitaGLTexture,
};

pub struct VitaGLMaterial {
    key: MaterialKey,
    params: MaterialParams,
    program: ProgramSpec,
    shader: Rc<VitaGLShader>,
    textures: Vec<Rc<VitaGLTexture>>,
    animation: Option<NativeTextureAnimation>,
    stage_zero_addressing: StageZeroAddressing,
    stage_zero_address: Option<[AddressMode; 2]>,
}

pub(super) struct NativeTextureAnimation {
    pub slot: usize,
    pub frame_ms: NonZeroU32,
    pub frames: Vec<Rc<VitaGLTexture>>,
}

impl std::fmt::Debug for VitaGLMaterial {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_fmt(format_args!("VitaGLMaterial"))
    }
}

impl VitaGLMaterial {
    pub(super) fn new(
        def: &MaterialDef,
        shader: Rc<VitaGLShader>,
        textures: Vec<Rc<VitaGLTexture>>,
        animation: Option<NativeTextureAnimation>,
    ) -> Self {
        Self {
            key: def.key(),
            params: *def.params(),
            program: def.program_spec(),
            shader,
            textures,
            animation,
            stage_zero_addressing: def.stage_zero_addressing(),
            stage_zero_address: def.samplers().first().map(|s| [s.address_u, s.address_v]),
        }
    }

    pub fn shader(&self) -> &VitaGLShader {
        &self.shader
    }

    pub(super) fn bind_textures(&self, stage_zero_address: &mut [AddressMode; 2], elapsed_ms: u64) {
        let animated = self.animation.as_ref().and_then(|animation| {
            let frame = (elapsed_ms / u64::from(animation.frame_ms.get()))
                % (animation.frames.len() as u64 + 1);
            Some((
                animation.slot,
                animation.frames.get(frame.checked_sub(1)? as usize)?,
            ))
        });
        unsafe {
            for unit in 0..MATERIAL_TEXTURE_UNITS {
                glActiveTexture(GL_TEXTURE0 + unit as u32);
                let texture = animated
                    .filter(|(slot, _)| *slot == unit)
                    .map(|(_, texture)| texture)
                    .or_else(|| self.textures.get(unit));
                glBindTexture(GL_TEXTURE_2D, texture.map_or(0, |t| t.texture_id()));
                if unit == 0
                    && let (Some(texture), Some(authored)) = (texture, self.stage_zero_address)
                {
                    match self.stage_zero_addressing {
                        StageZeroAddressing::Authored => *stage_zero_address = authored,
                        StageZeroAddressing::Inherited => texture.bind_address(*stage_zero_address),
                        StageZeroAddressing::Unbound => {}
                    }
                }
            }
            glActiveTexture(GL_TEXTURE0);
        }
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
