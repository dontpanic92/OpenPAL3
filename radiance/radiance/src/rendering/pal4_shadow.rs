use std::{ffi::CStr, rc::Rc};

use super::{AddressMode, ProgramDesc, ProgramKey, SamplerDef};
use crate::{comdef::IEntity, math::Mat44, scene::CoreScene};
use crosscom::ComRc;

pub const PAL4_SHADOW_MASK_SIZE: u32 = 64;

#[repr(C)]
pub struct Pal4ShadowMaskVertex {
    pub position: [f32; 3],
    pub uv: [f32; 2],
}

/// One ordered batch of the ordinary PAL4 shadow proxy path.
pub struct Pal4ShadowMaskBatch {
    pub vertices: Rc<[Pal4ShadowMaskVertex]>,
    pub indices: Vec<u16>,
    /// `None` represents an opaque black batch; texture RGB is never used.
    pub texture: Option<Rc<image::RgbaImage>>,
    pub sampler: SamplerDef,
    /// From the mesh's local frame to actor space.
    pub model: Mat44,
}

/// One world-space vertex of a projected PAL4 collision triangle.
#[derive(Debug, PartialEq)]
#[repr(C)]
pub struct Pal4ShadowReceiverVertex {
    pub position: [f32; 3],
    pub uv: [f32; 2],
    /// Retail's receiver intensity byte normalized to 0–1.
    pub intensity: f32,
}

/// One unfogged PAL4 world-triangle projection for the current frame.
/// Publish a `Vec<Pal4WorldShadow>` or a `Pal4WorldShadowSource` in scene user data.
pub struct Pal4WorldShadow {
    /// Keep the same allocation while the proxy model is unchanged.
    pub batches: Rc<[Pal4ShadowMaskBatch]>,
    pub actor_to_clip: Mat44,
    pub receivers: Vec<Pal4ShadowReceiverVertex>,
    pub filter_address: AddressMode,
    pub projected: Option<Pal4ProjectedShadow>,
}

/// Replacement programs and admitted BSP draw owners for a single projection.
/// The programs preserve the original vertex and material descriptor layouts and
/// receive the mask and projection uniforms in descriptor set 4.
pub struct Pal4ProjectedShadow {
    pub sectors: Vec<ComRc<IEntity>>,
    pub variants: &'static [(ProgramKey, &'static ProgramDesc)],
    pub world_to_uv: [[f32; 4]; 2],
    pub strength: f32,
    /// Projector reach and visible actor's local sphere radius.
    pub depth_fade: Option<(f32, f32)>,
}

impl Pal4WorldShadow {
    pub fn for_scene(scene: &CoreScene) -> Option<Rc<Vec<Self>>> {
        scene
            .user_data::<Pal4WorldShadowSource>()
            .map(|source| Rc::new((source.collect)(scene)))
            .or_else(|| scene.user_data::<Vec<Self>>())
    }
}

/// Produces ordered shadow projections from the world transforms used for this render.
pub struct Pal4WorldShadowSource {
    collect: Box<dyn Fn(&CoreScene) -> Vec<Pal4WorldShadow>>,
    pub(crate) first_effect_pass: Option<u8>,
    #[cfg_attr(not(vitagl), allow(dead_code))]
    pub(crate) native_mask: Option<VitaGlProjectedMask>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct VitaGlProjectedMask {
    pub extent: u32,
    pub mask: [&'static CStr; 2],
    pub filter_extent: u32,
    pub filter: &'static CStr,
    pub filter_offsets_half_texels: &'static [[i8; 2]],
    pub receiver: [&'static CStr; 2],
}

impl Pal4WorldShadowSource {
    pub fn new(collect: impl Fn(&CoreScene) -> Vec<Pal4WorldShadow> + 'static) -> Self {
        Self {
            collect: Box::new(collect),
            first_effect_pass: None,
            native_mask: None,
        }
    }

    /// Draw receivers before this and later explicitly ordered transparent passes.
    pub fn before_effect_pass(mut self, first_effect_pass: u8) -> Self {
        self.first_effect_pass = Some(first_effect_pass);
        self
    }

    pub fn with_vitagl_mask(mut self, mask: VitaGlProjectedMask) -> Self {
        self.native_mask = Some(mask);
        self
    }
}
