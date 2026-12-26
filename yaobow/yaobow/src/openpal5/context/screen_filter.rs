use anyhow::{Context, Result};
use radiance::{
    math::{Mat44, Vec2, Vec3},
    rendering::{
        BlendAlphaPolicy, BlendMode, ClipSpaceQuadDraw, CullMode, DepthMode, MaterialDef,
        MaterialParams, ProgramDesc, SamplerDef, TextureStore, VertexBuffer,
    },
};

use super::Pal5ScriptContext;

static FILTER_PROGRAM: ProgramDesc = ProgramDesc {
    id: "openpal5.screen_filter",
    blend_alpha: BlendAlphaPolicy::StraightAlphaAdditiveOne,
    ..shared::programs::PAL3_QUAD_PROGRAM
};

impl Pal5ScriptContext {
    pub(in crate::openpal5) fn effect_set_filter_texture(&mut self, picture: f64, mode: f64) {
        self.screen_filter = None;
        if !picture.is_finite() || !mode.is_finite() {
            log::warn!("PAL5: invalid SetFilterTexture({picture}, {mode})");
            return;
        }
        let picture = picture as i32;
        if picture == 0 {
            return;
        }
        match self.load_screen_filter(picture as u16, mode as i32) {
            Ok(material) => self.screen_filter = Some(material),
            Err(error) => log::warn!("PAL5: unable to set filter texture {picture}: {error:#}"),
        }
    }

    fn load_screen_filter(&self, picture: u16, mode: i32) -> Result<MaterialDef> {
        let frame = u32::from(picture)
            .checked_sub(1)
            .and_then(|index| self.ui_atlas.uvlist.entries.get(&index))
            .and_then(|entry| entry.frames.first())
            .context("picture not found in uvlist.tb")?;
        let path = format!(
            "/Texture/{}",
            frame.atlas.replace('\\', "/").trim_start_matches('/')
        );
        let key = format!("{}:screen-filter:{path}", self.game.app_name());
        let image = crate::openpal5::ui::read_atlas_image(self.asset_loader.vfs(), &path)
            .with_context(|| path.clone())?;
        let texture = TextureStore::get_or_update_straight(&key, || Some(image));
        Ok(MaterialDef::builder(&FILTER_PROGRAM)
            .textures_with_samplers(vec![texture], vec![SamplerDef::UI])
            .params(MaterialParams {
                fog_exempt: true,
                ..Default::default()
            })
            .blend(filter_blend(mode))
            .depth(DepthMode::Disabled)
            .cull(CullMode::None)
            .build())
    }

    pub(super) fn submit_screen_filter(&mut self) {
        let Some(material) = self.screen_filter.as_ref() else {
            return;
        };
        let draw = ClipSpaceQuadDraw::new(
            filter_vertices(),
            material.clone(),
            *Mat44::new_identity().floats(),
        )
        .expect("valid screen filter quad");
        if self
            .rendering_engine
            .borrow_mut()
            .submit_quads(vec![draw])
            .is_err()
        {
            log::warn!("PAL5: renderer rejected the screen filter quad");
            self.screen_filter = None;
        }
    }
}

fn filter_blend(mode: i32) -> BlendMode {
    if mode == 1 {
        BlendMode::Additive
    } else {
        BlendMode::AlphaBlend
    }
}

fn filter_vertices() -> VertexBuffer {
    use radiance::rendering::VertexComponents as V;
    let mut vertices = VertexBuffer::new(FILTER_PROGRAM.vertex_components, 6);
    let corners = [[0., 0.], [1., 0.], [1., 1.], [0., 1.]];
    // The native draw uses the whole raster, not the atlas frame's UV rectangle.
    for (i, corner) in [0, 1, 2, 0, 2, 3].into_iter().enumerate() {
        let [u, v] = corners[corner];
        vertices.set_component(i, V::POSITION, |pos: &mut Vec3| {
            *pos = Vec3::new(u * 2.0 - 1.0, 1.0 - v * 2.0, 0.0);
        });
        vertices.set_component(i, V::TEXCOORD, |uv: &mut Vec2| *uv = Vec2::new(u, v));
        vertices.set_component(i, V::DIFFUSE_ARGB, |argb: &mut u32| *argb = u32::MAX);
    }
    vertices
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_native_mode_one_uses_unweighted_additive_blending() {
        assert_eq!(filter_blend(1), BlendMode::Additive);
        for mode in [0, -1, 2] {
            assert_eq!(filter_blend(mode), BlendMode::AlphaBlend);
        }
        assert_eq!(
            FILTER_PROGRAM.blend_alpha,
            BlendAlphaPolicy::StraightAlphaAdditiveOne
        );
    }
}
