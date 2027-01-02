#[cfg(not(vita))]
mod clip_quad;
mod engine;
mod factory;
#[cfg(any(vulkan, vitagl))]
mod frame_history;
mod frame_plan;
mod material;
mod pal4_shadow;
mod platform;
mod program;
mod render_object;
mod render_target;
mod rendering_component;
mod sampler;
mod scene_preparer;
mod shader;
mod sprite;
mod texture;
mod vertex_buffer;
mod video_player;

#[cfg(vulkan)]
mod vulkan;

#[cfg(vitagl)]
mod vitagl;
#[cfg(all(test, not(vitagl)))]
#[path = "vitagl/preview_viewport.rs"]
mod vitagl_preview_viewport;

#[cfg(not(vita))]
pub use clip_quad::ClipSpaceQuadDraw;
pub use engine::{CapturedFrame, FrameOutcome, RenderingEngine};
pub use factory::{
    ComponentFactory, GlyphAtlasPage, GlyphAtlasTextureId, ProgramError, ProgramSupport,
    UploadBatchError, UploadBatchGuard,
};
pub use frame_plan::{
    BackendCapabilities, DepthPolicy, DrawListKind, FramePass, FramePlan, FramePlanError,
    FullscreenEffect, LoadOp, RenderTargetId,
};
pub use material::UvTransform;
pub use material::{
    BlendMode, CullMode, DepthMode, GradientYMaterialDef, LightMapMaterialDef, LitMaterialDef,
    MaterialDef, MaterialDefBuilder, MaterialKey, MaterialParams, SimpleMaterialDef,
    StageZeroAddressing, TextureAnimation, decode_texture_data,
};
pub use pal4_shadow::{
    PAL4_SHADOW_MASK_SIZE, Pal4ProjectedShadow, Pal4ShadowMaskBatch, Pal4ShadowMaskVertex,
    Pal4ShadowReceiverVertex, Pal4WorldShadow, Pal4WorldShadowSource, VitaGlProjectedMask,
};
pub use platform::Window;
pub use program::{
    BillboardMode, BlendAlphaPolicy, ColorOverridePolicy, CustomFullscreenEffect,
    FullscreenHistory, FullscreenSource, ProgramDesc, ProgramHandle, ProgramKey, ProgramSpec,
    ShadowCasterPolicy, SurfaceRole, VitaGlProgramArtifacts, VulkanProgramArtifacts,
};
pub use render_object::{
    CameraClipSample, DrawResourceError, RenderObject, RenderObjectHandle, SharedColorCameraClip,
    SharedColorClipDecision, SharedColorClipDepth, SharedColorClipEvaluator, SharedColorClipPolicy,
};
pub use render_target::{RenderTarget, RenderTargetError};
pub use rendering_component::RenderingComponent;
pub use sampler::{AddressMode, FilterMode, MipmapMode, SamplerDef};
pub use scene_preparer::{
    BucketedDraws, DefaultScenePreparer, DeferredEntityDecision, FrameClocks,
    ImmediatePacketMember, MainImmediateProbe, MainTransparentDraw, PreparedDraw, PreparedView,
    ReflectionImmediateProbe, ReflectionImmediateSectionsProbe, ReflectionPacketProbe,
    ReflectionRole, ReflectionSectionRaster, RenderCandidate, ScenePrepareContext, ScenePreparer,
    SecondaryViewKind, SecondaryViewRequest, TransparentPacketMember,
    TransparentPacketNeighborProbe, TransparentPacketProbe, ViewPurpose,
    WaterReflectionCameraPolicy, bucketize_candidates, build_default_frame_plan,
    frustum_cull_candidates, plan_shadow_cascades,
};
pub use shader::{
    GRADIENT_Y_PROGRAM, Shader, TEXTURED_DUAL_UV_PROGRAM, TEXTURED_DYNAMIC_LIT_PROGRAM,
    TEXTURED_LIGHTMAP_PROGRAM, TEXTURED_NO_LIGHT_PROGRAM,
};
pub use sprite::Sprite;
pub use texture::{AlphaKind, ResolvedTexture, Texture, TextureDef, TextureStore};
pub use vertex_buffer::{VertexBuffer, VertexComponents};
pub use video_player::VideoPlayer;

#[cfg(vulkan)]
pub use vulkan::{HeadlessSceneRenderer, HostSceneRenderer};

#[cfg(vitagl)]
pub use vitagl::VitaGLRenderingEngine;
#[cfg(vulkan)]
pub use vulkan::VulkanRenderingEngine;

/// Engine-side mirror of the user-facing `SceneScaleMode` flag. Lives
/// here (rather than in the downstream `shared` crate) so the radiance
/// engine has no upward dependency. The host application is expected
/// to translate its user config into this enum at engine construction.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum SceneScaleMode {
    /// Render the 3D scene at the physical swapchain extent. Default.
    #[default]
    Native,
    /// Render the 3D scene at the supplied logical extent and upscale
    /// (LINEAR blit) to the swapchain image. Imgui still renders at
    /// the native swapchain extent.
    Logical,
}

/// Rendering-engine construction options. Forwarded by
/// `radiance::create_radiance_engine` into the active backend.
#[derive(Copy, Clone, Debug, Default)]
pub struct RenderingEngineOptions {
    pub scene_scale_mode: SceneScaleMode,
    /// Logical extent in pixels for `SceneScaleMode::Logical`. Must
    /// be `Some` when `scene_scale_mode == Logical`; ignored
    /// otherwise. The host application is responsible for deriving
    /// this from its windowing system (e.g.
    /// `window.inner_size() / scale_factor` on winit).
    pub logical_extent: Option<(u32, u32)>,
    /// Optional cache directory namespace for persistent GPU caches
    /// (such as Vulkan's on-disk `vk::PipelineCache`). Defaults to
    /// `"radiance"` when `None`.
    pub pipeline_cache_namespace: Option<&'static str>,
    /// Prefer the bounded UI glyph cache over eager CJK and icon baking.
    /// `YAOBOW_MINIMAL_IMGUI_ATLAS=0` or `=1` overrides this preference.
    pub minimal_ui_atlas: bool,
}


#[cfg(wgpu_web)]
mod wgpu_backend;
#[cfg(wgpu_web)]
pub use wgpu_backend::{initialize_webgpu, WgpuRenderingEngine};
#[cfg(wgpu_web)]
pub use wgpu_backend::test_webgpu_renderer;
