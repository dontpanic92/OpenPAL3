//! Backend-neutral offscreen color target.
//!
//! A `RenderTarget` owns a GPU color image that the rendering engine writes
//! to via [`RenderingEngine::render_scene_to_target`](super::RenderingEngine::render_scene_to_target)
//! and that the editor's imgui layer samples for in-window scene previews.
//!
//! The trait is intentionally narrow: only the values the editor / scripting
//! bridge need cross the abstraction boundary. The Vulkan implementation
//! holds substantial state behind it (color/depth images, framebuffer,
//! per-frame UBOs, command buffer, the registered imgui texture id).
//!
//! `imgui_texture_id` is returned as a raw `u64` to keep this trait
//! independent of the `imgui` crate. The Vulkan backend stores the
//! `imgui::TextureId` value here; the scripting bridge forwards it to
//! `ui.image(...)` without inspection.

#[derive(Debug)]
pub enum RenderTargetError {
    Unsupported,
    InvalidExtent {
        width: u32,
        height: u32,
    },
    WrongBackend,
    WrongDevice,
    WrongOwner,
    DrawResource(super::DrawResourceError),
    SurfaceUnavailable,
    Backend {
        operation: &'static str,
        source: Box<dyn std::error::Error>,
    },
}

impl std::fmt::Display for RenderTargetError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unsupported => f.write_str("offscreen previews are not supported"),
            Self::InvalidExtent { width, height } => {
                write!(f, "invalid target extent {width}x{height}")
            }
            Self::WrongBackend => f.write_str("render target belongs to another backend"),
            Self::WrongDevice => f.write_str("render target belongs to another device"),
            Self::WrongOwner => f.write_str("render target belongs to another renderer"),
            Self::DrawResource(error) => error.fmt(f),
            Self::SurfaceUnavailable => {
                f.write_str("presentation surface is temporarily unavailable")
            }
            Self::Backend { operation, source } => write!(f, "{operation}: {source}"),
        }
    }
}

impl std::error::Error for RenderTargetError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::DrawResource(error) => Some(error),
            Self::Backend { source, .. } => Some(source.as_ref()),
            _ => None,
        }
    }
}

impl RenderTargetError {
    #[cfg(any(vulkan, vitagl))]
    pub(super) fn backend(
        operation: &'static str,
        source: impl Into<Box<dyn std::error::Error>>,
    ) -> Self {
        Self::Backend {
            operation,
            source: source.into(),
        }
    }
}

pub trait RenderTarget {
    /// Opaque black by default; transparent targets can composite over UI artwork.
    fn clear_color(&self) -> [f32; 4] {
        [0., 0., 0., 1.]
    }

    /// Offscreen background. Backends without configurable targets may ignore it.
    fn set_clear_color(&mut self, _color: [f32; 4]) {}

    /// Current target extent in pixels.
    fn extent(&self) -> (u32, u32);

    /// Recreate the backing color/depth images at the new extent. No-op if
    /// the size already matches. After a successful resize the value
    /// returned by [`imgui_texture_id`](Self::imgui_texture_id) may change,
    /// so callers should re-fetch it every frame rather than caching across
    /// resizes.
    fn resize(&mut self, width: u32, height: u32);

    fn try_resize(&mut self, _width: u32, _height: u32) -> Result<(), RenderTargetError> {
        Err(RenderTargetError::Unsupported)
    }

    /// Opaque handle the imgui renderer can sample via `ui.image(id, ...)`.
    /// Encodes an `imgui::TextureId` on backends that use imgui-rs.
    fn imgui_texture_id(&self) -> u64;

    /// Borrow as the backend-typed `VulkanRenderTarget`. Returns `None`
    /// on non-Vulkan backends. Lets `VulkanRenderingEngine::render_scene_to_target`
    /// recover the concrete type without going through `Any` /
    /// `downcast_rs` — mirrors the `RenderObjectHandle::as_vulkan` pattern
    /// on render objects.
    ///
    /// Default implementation returns `None`, so non-Vulkan backends and
    /// host test doubles don't need to override.
    #[cfg(vulkan)]
    fn as_vulkan_mut(&mut self) -> Option<&mut super::vulkan::VulkanRenderTarget> {
        None
    }

    #[cfg(wgpu_web)]
    fn as_wgpu_mut(&mut self) -> Option<&mut super::wgpu_backend::WgpuRenderTarget> {
        None
    }

    #[cfg(vitagl)]
    fn as_vitagl_mut(&mut self) -> Option<&mut super::vitagl::VitaGLRenderTarget> {
        None
    }
}
