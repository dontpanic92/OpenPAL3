use imgui::TextureId;

use super::{
    MaterialDef, RenderObjectHandle, RenderTarget, RenderingComponent, Texture, VertexBuffer,
    VideoPlayer, texture::TextureDef,
};

pub trait ComponentFactory {
    fn supports_pal4_effects(&self) -> bool {
        false
    }

    fn supports_camera_clip(&self) -> bool {
        false
    }

    fn supports_alpha_override(&self, _material: &MaterialDef) -> bool {
        false
    }

    fn supports_color_override(&self, _material: &MaterialDef) -> bool {
        false
    }

    fn create_texture(&self, texture_def: &TextureDef) -> Box<dyn Texture>;

    fn create_imgui_texture(
        &self,
        buffer: &[u8],
        row_length: u32,
        width: u32,
        height: u32,
        texture_id: Option<TextureId>,
    ) -> (Box<dyn Texture>, TextureId);

    fn remove_imgui_texture(&self, texture_id: Option<TextureId>);

    fn create_render_object(
        &self,
        vertices: VertexBuffer,
        indices: Vec<u32>,
        material_def: &MaterialDef,
        host_dynamic: bool,
    ) -> RenderObjectHandle;

    fn create_rendering_component(&self, objects: Vec<RenderObjectHandle>) -> RenderingComponent;

    fn create_video_player(&self) -> Box<VideoPlayer>;

    /// Allocate a fresh offscreen color target sized `width` x `height`.
    /// The returned target is owned by the caller; the engine renders into
    /// it via [`RenderingEngine::render_scene_to_target`](super::RenderingEngine::render_scene_to_target).
    ///
    /// Backends that don't yet support offscreen rendering (vitagl) panic
    /// with a clear message — see the per-backend impl for status.
    fn create_render_target(&self, width: u32, height: u32) -> Box<dyn RenderTarget>;
}
