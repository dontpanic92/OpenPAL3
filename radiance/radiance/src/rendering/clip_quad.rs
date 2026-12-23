use std::{cell::Cell, rc::Rc};

use super::{
    BlendMode, CullMode, DepthMode, MaterialDef, ProgramSpec, TextureStore, VertexBuffer,
    VertexComponents,
};
use crate::math::Vec3;

/// Owned clip-space quad/particle transient packet. The main scene pass draws
/// in submission order, after scene transparency and before UI, without sorting
/// or scene culling.
pub struct ClipSpaceQuadDraw {
    pub(crate) vertices: VertexBuffer,
    pub(crate) material: MaterialDef,
    pub(crate) local_to_clip: [[f32; 4]; 4],
    pub(crate) eye_depth: [f32; 4],
    pub(crate) visibility: Option<Rc<Cell<Option<bool>>>>,
}

impl ClipSpaceQuadDraw {
    pub fn vertices(&self) -> &VertexBuffer {
        &self.vertices
    }

    pub fn material(&self) -> &MaterialDef {
        &self.material
    }

    pub fn local_to_clip(&self) -> &[[f32; 4]; 4] {
        &self.local_to_clip
    }

    pub fn eye_depth(&self) -> &[f32; 4] {
        &self.eye_depth
    }

    /// Optional row-major model/view Z lane, reflected to positive eye depth.
    pub fn with_eye_depth(mut self, eye_depth: [f32; 4]) -> Result<Self, &'static str> {
        if eye_depth.iter().any(|value| !value.is_finite()) {
            return Err("invalid clip-space quad eye depth");
        }
        self.eye_depth = eye_depth;
        Ok(self)
    }

    /// `local_to_clip` contains raw row-major clip-transform rows including
    /// projection. The vertex buffer must use `POSITION | DIFFUSE_ARGB | TEXCOORD`
    /// with a multiple of 6 vertices.
    pub fn new(
        vertices: VertexBuffer,
        material: MaterialDef,
        local_to_clip: [[f32; 4]; 4],
    ) -> Result<Self, &'static str> {
        if vertices.components()
            != VertexComponents::POSITION
                | VertexComponents::DIFFUSE_ARGB
                | VertexComponents::TEXCOORD
            || vertices.count() % 6 != 0
            || u32::try_from(vertices.count()).is_err()
            || vertices.data().chunks_exact(24).any(|vertex| {
                [0, 4, 8, 16, 20].into_iter().any(|offset| {
                    !f32::from_le_bytes(vertex[offset..offset + 4].try_into().unwrap()).is_finite()
                })
            })
        {
            return Err("invalid clip-space quad vertex stream");
        }

        if !matches!(material.depth(), DepthMode::TestOnly | DepthMode::Disabled)
            || material.textures().len() != 1
            || material.samplers().len() != 1
        {
            return Err("invalid clip-space quad material");
        }
        if local_to_clip
            .iter()
            .flatten()
            .any(|value| !value.is_finite())
        {
            return Err("invalid clip-space quad clip transform");
        }
        Ok(Self {
            vertices,
            material,
            local_to_clip,
            eye_depth: [0., 0., -1., 0.],
            visibility: None,
        })
    }

    /// A one-pixel depth test that leaves color and depth unchanged. All
    /// coordinates use clip space with Y up and zero-to-one depth.
    pub fn visibility_probe(
        program: impl Into<ProgramSpec>,
        center: Vec3,
        viewport: [f32; 2],
        result: Rc<Cell<Option<bool>>>,
    ) -> Option<Self> {
        if !viewport.into_iter().all(|v| v.is_finite() && v >= 1.0)
            || !(-1.0..1.0).contains(&center.x)
            || !(-1.0..1.0).contains(&center.y)
            || !(0.0..1.0).contains(&center.z)
        {
            return None;
        }
        let snap = |value: f32, extent: f32| {
            (((value + 1.0) * 0.5 * extent).floor() + 0.5) * 2.0 / extent - 1.0
        };
        let x = snap(center.x, viewport[0]);
        let y = -snap(-center.y, viewport[1]);
        let (w, h) = (1.0 / viewport[0], 1.0 / viewport[1]);
        let mut vertices = VertexBuffer::new(
            VertexComponents::POSITION
                | VertexComponents::DIFFUSE_ARGB
                | VertexComponents::TEXCOORD,
            6,
        );
        for (i, (dx, dy)) in [(-w, -h), (w, -h), (w, h), (-w, -h), (w, h), (-w, h)]
            .into_iter()
            .enumerate()
        {
            vertices.set_component(i, VertexComponents::POSITION, |out: &mut Vec3| {
                *out = Vec3::new(x + dx, y + dy, center.z);
            });
        }
        let material = MaterialDef::builder(program)
            .debug_name("depth visibility probe")
            .textures(vec![TextureStore::get_or_update_straight(
                "radiance::visibility_probe",
                || Some(image::RgbaImage::new(1, 1)),
            )])
            .blend(BlendMode::Additive)
            .depth(DepthMode::TestOnly)
            .cull(CullMode::None)
            .build();
        let mut draw = Self::new(
            vertices,
            material,
            *crate::math::Mat44::new_identity().floats(),
        )
        .ok()?;
        draw.visibility = Some(result);
        Some(draw)
    }
}
