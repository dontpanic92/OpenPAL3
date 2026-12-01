use super::{
    BlendMode, CullMode, DepthMode, MaterialDef, ShaderProgram, VertexBuffer, VertexComponents,
};

/// Owned native quad packet. The main scene pass draws packets in submission
/// order, after scene transparency and before UI, without sorting or culling.
pub struct Pal3QuadDraw {
    pub(crate) vertices: VertexBuffer,
    pub(crate) material: MaterialDef,
    pub(crate) local_to_clip: [[f32; 4]; 4],
}

impl Pal3QuadDraw {
    pub fn vertices(&self) -> &VertexBuffer {
        &self.vertices
    }

    pub fn material(&self) -> &MaterialDef {
        &self.material
    }

    pub fn local_to_clip(&self) -> &[[f32; 4]; 4] {
        &self.local_to_clip
    }

    /// `local_to_clip` contains raw native row-major D3D clip-transform rows,
    /// including projection. Camera-space vertices must not receive view again.
    /// The material must reference straight-alpha texture data.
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
            return Err("invalid native quad vertex stream");
        }

        if material.program() != ShaderProgram::Pal3Quad
            || !matches!(
                material.blend(),
                BlendMode::AlphaBlend | BlendMode::Additive
            )
            || !matches!(material.depth(), DepthMode::TestOnly | DepthMode::Disabled)
            || material.cull() != CullMode::None
            || material.textures().len() != 1
            || material.samplers().len() != 1
        {
            return Err("invalid native quad material");
        }
        if local_to_clip
            .iter()
            .flatten()
            .any(|value| !value.is_finite())
        {
            return Err("invalid native quad clip transform");
        }
        Ok(Self {
            vertices,
            material,
            local_to_clip,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rendering::TextureStore;

    #[test]
    fn packets_reject_incompatible_or_nonfinite_data_but_keep_empty_submissions() {
        let components = VertexComponents::POSITION
            | VertexComponents::DIFFUSE_ARGB
            | VertexComponents::TEXCOORD;
        let texture = TextureStore::get_or_update_straight("test::quad-owned-packet", || {
            Some(image::RgbaImage::from_pixel(1, 1, image::Rgba([255; 4])))
        });
        let material = MaterialDef::builder(ShaderProgram::Pal3Quad)
            .textures(vec![texture])
            .blend(BlendMode::AlphaBlend)
            .cull(CullMode::None)
            .build();
        let mut matrix = [[0f32; 4]; 4];
        for i in 0..4 {
            matrix[i][i] = 1.;
        }
        for count in [0, 6, 12] {
            assert!(
                Pal3QuadDraw::new(
                    VertexBuffer::new(components, count),
                    material.clone(),
                    matrix,
                )
                .is_ok()
            );
        }
        let mut nonfinite = VertexBuffer::new(components, 6);
        nonfinite.set_vertex_blob(0, |bytes| {
            bytes[16..20].copy_from_slice(&f32::NAN.to_le_bytes());
        });
        for vertices in [
            VertexBuffer::new(VertexComponents::POSITION, 6),
            VertexBuffer::new(components, 3),
            nonfinite,
        ] {
            assert!(Pal3QuadDraw::new(vertices, material.clone(), matrix).is_err());
        }
        for invalid in [
            material.clone().with_blend(BlendMode::Opaque),
            material.clone().with_depth(DepthMode::TestWrite),
            material.clone().with_cull(CullMode::Back),
            MaterialDef::builder(ShaderProgram::Pal3Quad).build(),
        ] {
            assert!(Pal3QuadDraw::new(VertexBuffer::new(components, 6), invalid, matrix).is_err());
        }
        matrix[3][0] = f32::INFINITY;
        assert!(Pal3QuadDraw::new(VertexBuffer::new(components, 6), material, matrix).is_err());
    }
}
