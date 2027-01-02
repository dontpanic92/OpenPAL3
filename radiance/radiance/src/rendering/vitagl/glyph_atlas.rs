use std::{error::Error, ptr::NonNull};

use vitagl_sys::*;

use crate::rendering::{GlyphAtlasPage, GlyphAtlasTextureId, factory::check_glyph_upload};

pub(super) struct VitaGlyphAtlasPage {
    texture: u32,
    extent: [u16; 2],
}

impl VitaGlyphAtlasPage {
    pub(super) fn new(extent: [u16; 2]) -> Result<Self, Box<dyn Error>> {
        let [width, height] = extent;
        if width == 0 || height == 0 || width % 8 != 0 {
            return Err("VitaGL glyph atlas width must be a nonzero multiple of eight and height must be nonzero".into());
        }
        let mut texture = 0;
        let mut previous = 0;
        unsafe {
            glGetIntegerv(GL_TEXTURE_BINDING_2D, &mut previous);
            glGenTextures(1, &mut texture);
        }
        if texture == 0 {
            return Err("VitaGL could not allocate a glyph atlas texture name".into());
        }
        let page = Self { texture, extent };
        let data = vec![0u8; usize::from(width) * usize::from(height)];
        unsafe {
            glBindTexture(GL_TEXTURE_2D, texture);
            glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR as i32);
            glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR as i32);
            glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE as i32);
            glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE as i32);
            glTexImage2D(
                GL_TEXTURE_2D,
                0,
                GL_ALPHA as i32,
                i32::from(width),
                i32::from(height),
                0,
                GL_ALPHA,
                GL_UNSIGNED_BYTE,
                data.as_ptr().cast(),
            );
            let allocated = !vglGetTexDataPointer(GL_TEXTURE_2D).is_null();
            glBindTexture(GL_TEXTURE_2D, previous as u32);
            let error = glGetError();
            if error != GL_NO_ERROR || !allocated {
                return Err(format!("allocate VitaGL Alpha8 glyph page: GL error {error:#x}, storage allocated: {allocated}").into());
            }
        }
        Ok(page)
    }
}

impl GlyphAtlasPage for VitaGlyphAtlasPage {
    fn texture_id(&self) -> GlyphAtlasTextureId {
        GlyphAtlasTextureId::from_raw(self.texture as usize)
    }

    fn upload(
        &mut self,
        origin: [u16; 2],
        extent: [u16; 2],
        coverage: &[u8],
    ) -> Result<(), Box<dyn Error>> {
        check_glyph_upload(self.extent, origin, extent, coverage)?;
        let mut previous = 0;
        unsafe {
            // glTexSubImage2D can allocate replacement storage for recently used
            // textures. Wait for sampling and write to the fixed linear page instead.
            glFinish();
            glGetIntegerv(GL_TEXTURE_BINDING_2D, &mut previous);
            glBindTexture(GL_TEXTURE_2D, self.texture);
            let data = NonNull::new(vglGetTexDataPointer(GL_TEXTURE_2D).cast::<u8>());
            glBindTexture(GL_TEXTURE_2D, previous as u32);
            let error = glGetError();
            if error != GL_NO_ERROR {
                return Err(format!("map VitaGL glyph page: GL error {error:#x}").into());
            }
            let data = data.ok_or("VitaGL glyph page has no backing storage")?;
            let [x, y] = origin.map(usize::from);
            // Alpha8 has one byte per texel and vitaGL aligns linear rows to eight texels.
            let stride = usize::from(self.extent[0]);
            for (row, src) in coverage.chunks_exact(usize::from(extent[0])).enumerate() {
                src.as_ptr()
                    .copy_to_nonoverlapping(data.as_ptr().add((y + row) * stride + x), src.len());
            }
        }
        Ok(())
    }
}

impl Drop for VitaGlyphAtlasPage {
    fn drop(&mut self) {
        unsafe {
            glFinish();
            glDeleteTextures(1, &self.texture);
        }
    }
}
