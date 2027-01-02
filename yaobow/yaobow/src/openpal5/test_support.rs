use std::{cell::Cell, error::Error};

use imgui::TextureId;
use radiance::rendering::{
    ComponentFactory, GlyphAtlasPage, GlyphAtlasTextureId, MaterialDef, RenderObjectHandle,
    RenderingComponent, Texture, TextureDef, VertexBuffer, VideoPlayer,
};

#[derive(Default)]
pub(super) struct TestFactory {
    next_glyph_texture: Cell<usize>,
    next_sprite_texture: Cell<usize>,
}

pub(super) const FIRST_GLYPH_TEXTURE: usize = 100;
pub(super) const FIRST_SPRITE_TEXTURE: usize = 1000;

struct TestTexture(u32, u32);

impl Texture for TestTexture {
    fn width(&self) -> u32 {
        self.0
    }

    fn height(&self) -> u32 {
        self.1
    }
}

struct GlyphPage(GlyphAtlasTextureId);

impl GlyphAtlasPage for GlyphPage {
    fn texture_id(&self) -> GlyphAtlasTextureId {
        self.0
    }

    fn upload(&mut self, _: [u16; 2], _: [u16; 2], _: &[u8]) -> Result<(), Box<dyn Error>> {
        Ok(())
    }
}

impl ComponentFactory for TestFactory {
    fn create_glyph_atlas_page(
        &self,
        _: [u16; 2],
    ) -> Result<Box<dyn GlyphAtlasPage>, Box<dyn Error>> {
        let index = self.next_glyph_texture.get();
        self.next_glyph_texture.set(index + 1);
        Ok(Box::new(GlyphPage(GlyphAtlasTextureId::from_raw(
            FIRST_GLYPH_TEXTURE + index,
        ))))
    }

    fn create_texture(&self, _: &TextureDef) -> Box<dyn Texture> {
        unreachable!()
    }

    fn create_imgui_texture(
        &self,
        _: &[u8],
        _: u32,
        width: u32,
        height: u32,
        _: Option<TextureId>,
    ) -> (Box<dyn Texture>, TextureId) {
        let index = self.next_sprite_texture.get();
        self.next_sprite_texture.set(index + 1);
        (
            Box::new(TestTexture(width, height)),
            TextureId::new(FIRST_SPRITE_TEXTURE + index),
        )
    }

    fn remove_imgui_texture(&self, _: Option<TextureId>) {
        unreachable!()
    }

    fn create_render_object(
        &self,
        _: VertexBuffer,
        _: Vec<u32>,
        _: &MaterialDef,
        _: bool,
    ) -> RenderObjectHandle {
        unreachable!()
    }

    fn create_rendering_component(&self, _: Vec<RenderObjectHandle>) -> RenderingComponent {
        unreachable!()
    }

    fn create_video_player(&self) -> Box<VideoPlayer> {
        unreachable!()
    }
}
