use std::cell::Cell;

use crate::rendering::{AddressMode, FilterMode, SamplerDef, Texture};
use vitagl_sys::*;

pub struct VitaGLTexture {
    texture_id: u32,
    width: u32,
    height: u32,
    address: Cell<[AddressMode; 2]>,
}

impl Texture for VitaGLTexture {
    fn width(&self) -> u32 {
        self.width
    }

    fn height(&self) -> u32 {
        self.height
    }
}

impl VitaGLTexture {
    pub fn new(width: u32, height: u32, pixels: &[u8]) -> Self {
        Self::try_with_sampler(width, height, pixels, SamplerDef::default())
            .expect("upload VitaGL texture")
    }

    pub(super) fn try_with_sampler(
        width: u32,
        height: u32,
        pixels: &[u8],
        sampler: SamplerDef,
    ) -> anyhow::Result<Self> {
        let expected = (width as usize)
            .checked_mul(height as usize)
            .and_then(|len| len.checked_mul(4));
        anyhow::ensure!(
            width != 0 && height != 0 && expected.is_some_and(|len| len <= pixels.len()),
            "invalid VitaGL RGBA texture size {width}x{height}"
        );
        let (gl_width, gl_height) = (i32::try_from(width)?, i32::try_from(height)?);
        let mut texture_id = 0;
        let address = [sampler.address_u, sampler.address_v];
        let filter = |mode| match mode {
            FilterMode::Nearest => GL_NEAREST,
            FilterMode::Linear => GL_LINEAR,
        } as i32;

        unsafe {
            let _ = glGetError();
            glGenTextures(1, &mut texture_id);
            let texture = Self {
                texture_id,
                width,
                height,
                address: Cell::new(address),
            };
            let error = glGetError();
            anyhow::ensure!(
                texture_id != 0 && error == GL_NO_ERROR,
                "allocate VitaGL texture: GL error {error:#x}"
            );
            glBindTexture(GL_TEXTURE_2D, texture_id);

            glTexParameteri(
                GL_TEXTURE_2D,
                GL_TEXTURE_MIN_FILTER,
                filter(sampler.min_filter),
            );
            glTexParameteri(
                GL_TEXTURE_2D,
                GL_TEXTURE_MAG_FILTER,
                filter(sampler.mag_filter),
            );
            Self::set_bound_address(address);
            glTexImage2D(
                GL_TEXTURE_2D,
                0,
                GL_RGBA as i32,
                gl_width,
                gl_height,
                0,
                GL_RGBA,
                GL_UNSIGNED_BYTE,
                pixels.as_ptr() as *const _,
            );
            let error = glGetError();
            anyhow::ensure!(
                error == GL_NO_ERROR,
                "upload VitaGL texture: GL error {error:#x}"
            );
            Ok(texture)
        }
    }

    pub fn texture_id(&self) -> u32 {
        self.texture_id
    }

    pub(super) fn bind_address(&self, address: [AddressMode; 2]) {
        if self.address.get() != address {
            Self::set_bound_address(address);
            self.address.set(address);
        }
    }

    fn set_bound_address([u, v]: [AddressMode; 2]) {
        let wrap = |mode| match mode {
            AddressMode::Repeat => GL_REPEAT,
            AddressMode::Mirror => GL_MIRRORED_REPEAT,
            // VitaGL has no clamp-to-border mode.
            AddressMode::Clamp | AddressMode::Border => GL_CLAMP_TO_EDGE,
        } as i32;
        unsafe {
            glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, wrap(u));
            glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, wrap(v));
        }
    }
}

impl Drop for VitaGLTexture {
    fn drop(&mut self) {
        if self.texture_id != 0 {
            unsafe { glDeleteTextures(1, &self.texture_id) };
        }
    }
}
