use std::cell::RefMut;
use std::rc::Rc;

use super::{BlendMode, UvTransform, VertexBuffer};
use crate::math::{Mat44, Vec3};

/// State transition for a registered shared-color clip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SharedColorClipDecision {
    pub latch: bool,
    pub color: Option<[u8; 4]>,
    pub culled: bool,
}

/// Optional less-equal, depth-writing base pass for the resolved instance color.
#[derive(Clone, Copy)]
pub enum SharedColorClipDepth {
    Opaque,
    Blended { alpha_ref: f32 },
}

pub type SharedColorClipEvaluator =
    fn(&Mat44, &Vec3, [f32; 3], f32, bool) -> SharedColorClipDecision;

#[derive(Clone, Copy)]
pub struct SharedColorClipPolicy {
    /// State to install and RGBA to publish when attaching or removing the policy.
    pub initial_latch: bool,
    pub reset_color: [u8; 4],
    pub evaluate: SharedColorClipEvaluator,
    /// Evaluated only on materials that opt in to depth-writing clipping.
    pub depth: fn(BlendMode, [u8; 4]) -> Option<SharedColorClipDepth>,
}

#[derive(Clone, Copy)]
pub struct SharedColorCameraClip {
    pub center: [f32; 3],
    pub distance: f32,
    pub policy: SharedColorClipPolicy,
}

pub trait RenderObject {
    fn update_vertices(&self, updater: &dyn Fn(RefMut<VertexBuffer>));

    /// Draw only the first `count` indices of the existing buffer.
    /// Unsupported backends and out-of-range counts return false without mutation.
    fn set_active_index_count(&self, _count: u32) -> bool {
        false
    }

    /// Optional alternate vertex pose for shadow depth. Backends without
    /// shadow maps do not need to evaluate the updater.
    fn update_shadow_vertices(&self, _updater: &dyn Fn(RefMut<VertexBuffer>)) {}

    /// Coarse local-space sort key for translucent draws — typically the
    /// midpoint of the source vertex AABB. Defaults to the origin so
    /// non-Vulkan backends and synthetic render objects keep working;
    /// each backend that participates in transparent sorting overrides
    /// this with the real centroid computed at construction time.
    fn local_centroid(&self) -> [f32; 3] {
        [0.0, 0.0, 0.0]
    }

    /// Local-space axis-aligned bounding box `(min, max)` of the
    /// render object's vertex positions, or `None` if the backend
    /// doesn't track it. Used by the engine-side frustum culler to
    /// reject offscreen render objects before bucketing.
    ///
    /// Returning `None` is the conservative "always visible" choice
    /// — backends that don't compute bounds (or render objects built
    /// from synthetic / dynamic geometry where bounds would lie) keep
    /// being drawn unconditionally, matching pre-culling behaviour.
    fn local_aabb(&self) -> Option<([f32; 3], [f32; 3])> {
        None
    }

    /// Re-upload the underlying material's UV affine
    /// (`scale = (sx, sy)`, `offset = (tx, ty)`) so the vertex shader's
    /// `uv = inTexCoord * scale + offset` produces the requested
    /// transform on the next draw.
    ///
    /// The default implementation is a no-op for backends without UV animation.
    fn set_uv_xform(&self, _scale: [f32; 2], _offset: [f32; 2]) {}

    fn set_uv_affine(&self, transform: UvTransform) {
        self.set_uv_xform(transform.scale, transform.offset);
    }

    /// Restart a material UV clock that consumes a tick only after a color draw.
    fn reset_uv_draw_clock(&self) {}

    /// Return the new sample time, or `None` if the material hasn't drawn since its last tick.
    fn advance_uv_draw_clock(&self, _delta: f32) -> Option<f32> {
        None
    }

    /// Enable camera-distance clipping around an authored local sphere center.
    /// Unsupported backends return false so callers can keep the feature gated.
    fn set_camera_clip(&self, clip: Option<([f32; 3], f32)>) -> bool {
        clip.is_none()
    }

    /// Camera clipping with a caller-provided sampler and shared instance RGBA.
    fn set_camera_clip_shared_color(&self, clip: Option<SharedColorCameraClip>) -> bool {
        clip.is_none()
    }

    /// Instance-local model alpha; None restores the authored material.
    /// Unsupported backends/materials reject an override without mutation.
    fn set_alpha_override(&self, alpha: Option<f32>) -> bool {
        alpha.is_none()
    }

    /// Scale the visible alpha gain of this grass patch without changing its caster cutoff.
    fn set_grass_opacity(&self, _opacity: f32) {}

    /// Instance-local custom material scalar (lane `y` of `custom_flags`).
    fn set_custom_material_flag_y(&self, _value: f32) {}

    /// Instance-local RGB tint multiplier for PAL3 actor materials; None restores
    /// the authored tint. Unsupported backends/materials reject without mutation.
    fn set_tint_override(&self, tint: Option<[f32; 3]>) -> bool {
        tint.is_none()
    }

    /// Instance-local material RGBA, independent of texture and vertex colors.
    fn set_color_override(&self, color: Option<[u8; 4]>) -> bool {
        color.is_none()
    }

    /// Returns the source material's `debug_name`, when available.
    fn material_debug_name(&self) -> Option<&str> {
        None
    }

    /// The authored track binding, independent of diagnostic names.
    fn uv_animation_binding(&self) -> Option<&str> {
        None
    }

    /// Returns the underlying material's first texture name, when
    /// available. Diagnostic-only — exposed so debug overlays and the
    /// PAL4 `UvAnimationComponent` inventory dump can answer questions like
    /// "what texture does material `Material #6662332` actually use?"
    /// (water? foliage?). Default `None` for backends that don't track
    /// material textures distinctly.
    fn material_texture_name(&self) -> Option<&str> {
        None
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CameraClipSample {
    Near,
    Fade(u8),
    Culled,
}

pub(super) fn camera_clip_sample(distance: f64, cutoff: f32) -> CameraClipSample {
    let remaining = f64::from(cutoff) - distance;
    if remaining < 0. {
        return CameraClipSample::Culled;
    }
    if remaining > 50. {
        return CameraClipSample::Near;
    }
    let byte = (remaining * f64::from(0.02_f32) * 255. + 0.5) as u8;
    CameraClipSample::Fade(byte)
}

#[cfg(test)]
mod tests {
    use super::{CameraClipSample::*, camera_clip_sample};

    #[test]
    fn camera_clip_uses_a_fifty_unit_quantized_ramp() {
        for cutoff in [1200., 1800.] {
            let distance = f64::from(cutoff);
            assert_eq!(camera_clip_sample(distance - 51., cutoff), Near);
            assert_eq!(camera_clip_sample(distance - 50., cutoff), Fade(255));
            assert_eq!(camera_clip_sample(distance - 25., cutoff), Fade(127));
            assert_eq!(camera_clip_sample(distance, cutoff), Fade(0));
            assert_eq!(camera_clip_sample(distance + 0.001, cutoff), Culled);
        }
    }
}

/// Owning handle to a render object that pairs the cross-backend trait
/// object view with an optional backend-typed `Rc` to the same underlying
/// instance.
///
/// The factory constructs one of these per render object at *insertion*
/// time, so the rendering engine can iterate backend-typed handles in the
/// per-frame draw loop without ever calling `downcast_ref`. Mirrors how
/// `VulkanMaterial` already holds `Rc<VulkanShader>` / `Vec<Rc<VulkanTexture>>`
/// directly rather than going through `dyn Shader` / `dyn Texture`.
///
/// The `dyn_view` field stays in sync with the backend-typed slot — both
/// reference the same heap allocation — so polymorphic callers like
/// `UvAnimationComponent` keep working unchanged through [`Self::as_dyn`].
pub struct RenderObjectHandle {
    dyn_view: Rc<dyn RenderObject>,
    #[cfg(wgpu_web)]
    wgpu: Option<Rc<super::wgpu_backend::WgpuRenderObject>>,
    #[cfg(vulkan)]
    vulkan: Option<Rc<super::vulkan::VulkanRenderObject>>,
    #[cfg(vitagl)]
    vitagl: Option<Rc<super::vitagl::VitaGLRenderObject>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DrawResourceError {
    WrongBackend { entity_index: usize },
    WrongOwner { entity_index: usize },
}

impl std::fmt::Display for DrawResourceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::WrongBackend { entity_index } => {
                write!(
                    f,
                    "entity {entity_index} has a draw resource from another backend"
                )
            }
            Self::WrongOwner { entity_index } => {
                write!(
                    f,
                    "entity {entity_index} has a draw resource from another GPU resource owner"
                )
            }
        }
    }
}

impl std::error::Error for DrawResourceError {}

impl RenderObjectHandle {
    #[cfg(wgpu_web)]
    pub(super) fn from_wgpu(obj: Rc<super::wgpu_backend::WgpuRenderObject>) -> Self {
        Self { dyn_view: obj.clone(), wgpu: Some(obj) }
    }
    #[cfg(wgpu_web)]
    pub(super) fn as_wgpu(&self) -> Option<&Rc<super::wgpu_backend::WgpuRenderObject>> {
        self.wgpu.as_ref()
    }

    /// Construct a handle from a backend-erased `Rc<dyn RenderObject>`.
    /// Backends that don't have a typed-handle pathway (test doubles)
    /// use this; the engine then has no typed view available for these
    /// handles.
    pub fn from_dyn(obj: Rc<dyn RenderObject>) -> Self {
        Self {
            dyn_view: obj,
            #[cfg(wgpu_web)]
            wgpu: None,
            #[cfg(vulkan)]
            vulkan: None,
            #[cfg(vitagl)]
            vitagl: None,
        }
    }

    /// Construct a handle from a typed `Rc<VulkanRenderObject>`. The
    /// trait-object view shares the same allocation, so polymorphic
    /// readers and the engine's typed iteration both see the same
    /// underlying object.
    #[cfg(vulkan)]
    pub fn from_vulkan(obj: Rc<super::vulkan::VulkanRenderObject>) -> Self {
        Self {
            dyn_view: obj.clone(),
            vulkan: Some(obj),
            #[cfg(vitagl)]
            vitagl: None,
        }
    }

    /// Construct a handle from a typed `Rc<VitaGLRenderObject>`. See
    /// [`Self::from_vulkan`] for the design rationale; this is the
    /// symmetric VitaGL constructor.
    #[cfg(vitagl)]
    pub fn from_vitagl(obj: Rc<super::vitagl::VitaGLRenderObject>) -> Self {
        Self {
            dyn_view: obj.clone(),
            #[cfg(vulkan)]
            vulkan: None,
            vitagl: Some(obj),
        }
    }

    /// Borrow as the cross-backend trait surface. Used by callers that
    /// only need the neutral trait methods (`update_vertices`,
    /// `material_debug_name`, `set_uv_xform`, …).
    pub fn as_dyn(&self) -> &dyn RenderObject {
        &*self.dyn_view
    }

    /// Borrow the backend-typed handle, when present. The Vulkan
    /// rendering engine uses this in its per-frame loop instead of
    /// downcasting through `Any`.
    #[cfg(vulkan)]
    pub fn as_vulkan(&self) -> Option<&Rc<super::vulkan::VulkanRenderObject>> {
        self.vulkan.as_ref()
    }

    /// VitaGL counterpart to [`Self::as_vulkan`].
    #[cfg(vitagl)]
    pub fn as_vitagl(&self) -> Option<&Rc<super::vitagl::VitaGLRenderObject>> {
        self.vitagl.as_ref()
    }
}
