use std::rc::Rc;

use imgui::TextureId;

use super::{
    MaterialDef, ProgramDesc, ProgramSpec, RenderObjectHandle, RenderTarget, RenderTargetError,
    RenderingComponent, Texture, VertexBuffer, VideoPlayer, texture::TextureDef,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProgramSupport {
    Native,
    TexturedFallback,
    Unsupported,
}

#[derive(Debug)]
pub enum ProgramError {
    Unsupported(&'static str),
    CreationFailed {
        program: &'static str,
        reason: String,
    },
}

impl std::fmt::Display for ProgramError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unsupported(program) => write!(f, "program '{program}' is not supported"),
            Self::CreationFailed { program, reason } => {
                write!(f, "prepare program '{program}': {reason}")
            }
        }
    }
}

impl std::error::Error for ProgramError {}

pub trait ComponentFactory {
    /// Begin batching GPU buffer/texture upload commands into a single
    /// submission. Calls may nest; the batch flushes when the outermost
    /// [`end_upload_batch`](Self::end_upload_batch) runs (or earlier if staged
    /// upload memory exceeds the backend's cap). Backends without batching
    /// ignore these calls.
    fn begin_upload_batch(&self) {}

    /// Finish a batched upload scope started by
    /// [`begin_upload_batch`](Self::begin_upload_batch).
    fn end_upload_batch(&self) {}

    /// Reports the declared implementation, not whether native compilation succeeded.
    fn program_support(&self, _desc: &ProgramDesc) -> ProgramSupport {
        ProgramSupport::Unsupported
    }

    fn supports_program(&self, desc: &ProgramDesc) -> bool {
        self.program_support(desc) == ProgramSupport::Native
    }

    /// Resolve and cache the shader implementation before creating draw objects.
    /// This does not compile pipeline variants that depend on render pass state.
    fn try_prepare_program(&self, spec: ProgramSpec) -> Result<ProgramSupport, ProgramError> {
        Err(ProgramError::Unsupported(spec.desc().id))
    }

    fn supports_camera_clip(&self) -> bool {
        false
    }

    fn supports_alpha_override(&self, _material: &MaterialDef) -> bool {
        false
    }

    fn supports_custom_material_params(&self) -> bool {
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
    /// Legacy entry point for callers that require preview support.
    fn create_render_target(&self, width: u32, height: u32) -> Box<dyn RenderTarget> {
        self.try_create_preview_target(width, height)
            .expect("create preview target")
    }

    fn supports_preview_targets(&self) -> bool {
        false
    }

    fn try_create_preview_target(
        &self,
        _width: u32,
        _height: u32,
    ) -> Result<Box<dyn RenderTarget>, RenderTargetError> {
        Err(RenderTargetError::Unsupported)
    }
}

/// RAII scope guard that calls `begin_upload_batch` on creation and
/// `end_upload_batch` on drop, ensuring batches flush even on early `?` returns.
pub struct UploadBatchGuard {
    factory: Rc<dyn ComponentFactory>,
}

impl UploadBatchGuard {
    pub fn new(factory: &Rc<dyn ComponentFactory>) -> Self {
        factory.begin_upload_batch();
        Self {
            factory: factory.clone(),
        }
    }
}

impl Drop for UploadBatchGuard {
    fn drop(&mut self) {
        self.factory.end_upload_batch();
    }
}
