use std::{error::Error, rc::Rc};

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

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UploadBatchError {
    Begin(String),
    Finish(String),
    StillOpen,
}

impl std::fmt::Display for UploadBatchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Begin(reason) => write!(f, "begin upload batch: {reason}"),
            Self::Finish(reason) => write!(f, "finish upload batch: {reason}"),
            Self::StillOpen => f.write_str("cannot render while an upload batch is open"),
        }
    }
}

impl std::error::Error for UploadBatchError {}

/// Renderer-local binding for a glyph atlas page, not a script texture ID.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct GlyphAtlasTextureId(usize);

impl GlyphAtlasTextureId {
    pub const fn from_raw(id: usize) -> Self {
        Self(id)
    }

    pub const fn raw(self) -> usize {
        self.0
    }
}

/// One fixed-size Alpha8 texture, sampled as white RGB with coverage as alpha.
pub trait GlyphAtlasPage {
    fn texture_id(&self) -> GlyphAtlasTextureId;

    /// Write tightly packed Alpha8 coverage without replacing the texture.
    /// The backend orders the write against prior and subsequent sampling.
    fn upload(
        &mut self,
        origin: [u16; 2],
        extent: [u16; 2],
        coverage: &[u8],
    ) -> Result<(), Box<dyn Error>>;
}

pub(super) fn check_glyph_upload(
    page: [u16; 2],
    origin: [u16; 2],
    extent: [u16; 2],
    coverage: &[u8],
) -> Result<(), Box<dyn Error>> {
    if (0..2)
        .any(|i| extent[i] == 0 || u32::from(origin[i]) + u32::from(extent[i]) > u32::from(page[i]))
        || coverage.len() != usize::from(extent[0]) * usize::from(extent[1])
    {
        return Err("invalid glyph atlas upload region or coverage length".into());
    }
    Ok(())
}

pub trait ComponentFactory {
    fn create_glyph_atlas_page(
        &self,
        _extent: [u16; 2],
    ) -> Result<Box<dyn GlyphAtlasPage>, Box<dyn Error>> {
        Err("this renderer does not support glyph atlas pages".into())
    }

    /// Begin batching GPU buffer/texture upload commands into a single
    /// submission. Calls may nest; the batch flushes when the outermost
    /// [`try_end_upload_batch`](Self::try_end_upload_batch) runs (or earlier if staged
    /// upload memory exceeds the backend's cap). Backends without batching
    /// ignore these calls.
    fn try_begin_upload_batch(&self) -> Result<(), UploadBatchError> {
        Ok(())
    }

    /// Close a successfully opened scope. Only a successful outermost finish
    /// makes the batch's resources ready to render.
    fn try_end_upload_batch(&self) -> Result<(), UploadBatchError> {
        Ok(())
    }

    /// Glyph uploads may span UI callbacks that perform unrelated GPU work.
    fn try_begin_glyph_upload_batch(&self) -> Result<(), UploadBatchError> {
        self.try_begin_upload_batch()
    }

    fn try_end_glyph_upload_batch(&self) -> Result<(), UploadBatchError> {
        self.try_end_upload_batch()
    }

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

    fn try_create_render_object(
        &self,
        vertices: VertexBuffer,
        indices: Vec<u32>,
        material_def: &MaterialDef,
        host_dynamic: bool,
    ) -> Result<RenderObjectHandle, Box<dyn std::error::Error>> {
        Ok(self.create_render_object(vertices, indices, material_def, host_dynamic))
    }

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

/// An upload scope that closes on early returns. Call [`Self::finish`] before
/// exposing its results; `Drop` can only log a failure.
#[must_use = "finish the batch to observe upload errors"]
pub struct UploadBatchGuard {
    factory: Option<Rc<dyn ComponentFactory>>,
    glyphs: bool,
}

impl UploadBatchGuard {
    pub fn try_new(factory: &Rc<dyn ComponentFactory>) -> Result<Self, UploadBatchError> {
        factory.try_begin_upload_batch()?;
        Ok(Self {
            factory: Some(factory.clone()),
            glyphs: false,
        })
    }

    pub(crate) fn try_new_glyphs(
        factory: &Rc<dyn ComponentFactory>,
    ) -> Result<Self, UploadBatchError> {
        factory.try_begin_glyph_upload_batch()?;
        Ok(Self {
            factory: Some(factory.clone()),
            glyphs: true,
        })
    }

    pub fn finish(mut self) -> Result<(), UploadBatchError> {
        self.close()
    }

    fn close(&mut self) -> Result<(), UploadBatchError> {
        match self.factory.take() {
            Some(factory) if self.glyphs => factory.try_end_glyph_upload_batch(),
            Some(factory) => factory.try_end_upload_batch(),
            None => Ok(()),
        }
    }
}

impl Drop for UploadBatchGuard {
    fn drop(&mut self) {
        if let Err(error) = self.close() {
            log::warn!("{error}");
        }
    }
}
