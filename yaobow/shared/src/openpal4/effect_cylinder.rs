//! Bounded non-star H_077 cylinder geometry. This does not admit a GOB effect.

use std::{path::PathBuf, sync::Arc};

use fileformats::utils::Pal4Node;
use radiance::{
    math::{Vec2, Vec3},
    rendering::{
        BlendMode, CullMode, DepthMode, MaterialDef, MaterialParams, TextureDef, VertexBuffer,
        VertexComponents,
    },
};

use super::effect_tasks::{integer, number, property, text};

pub struct CylinderDefinition {
    pub position: Vec3,
    pub scale: [f32; 3],
    pub texture_path: PathBuf,
    pub vertices: VertexBuffer,
    pub indices: Vec<u32>,
    color: [u8; 4],
}

impl CylinderDefinition {
    pub fn from_node(node: &Pal4Node, texture_size: [u32; 2]) -> Option<Self> {
        const KEYS: &[&str] = &[
            "Attr_Auto_AlphaBlend",
            "Attr_Class_Name",
            "Attr_Cylinder_Angel",
            "Attr_Cylinder_Asterialize",
            "Attr_Cylinder_BorderNumb",
            "Attr_Cylinder_Bottom_Raidus",
            "Attr_Cylinder_Center",
            "Attr_Cylinder_FlipUV",
            "Attr_Cylinder_Height",
            "Attr_Cylinder_Position_x",
            "Attr_Cylinder_Position_y",
            "Attr_Cylinder_Position_z",
            "Attr_Cylinder_Rotate_x",
            "Attr_Cylinder_Rotate_y",
            "Attr_Cylinder_Rotate_z",
            "Attr_Cylinder_Scale_x",
            "Attr_Cylinder_Scale_y",
            "Attr_Cylinder_Scale_z",
            "Attr_Cylinder_Shrink_Size",
            "Attr_Cylinder_Texture",
            "Attr_Cylinder_Top_Raidus",
            "Attr_Cylinder_Vertex_Col_Red",
            "Attr_Cylinder_Vertex_Col_Green",
            "Attr_Cylinder_Vertex_Col_Blue",
            "Attr_Cylinder_Vertex_Col_Alpha",
            "Attr_Label",
        ];
        if node.name != "CylinderObject"
            || !node.children.is_empty()
            || node.properties.len() != KEYS.len()
            || KEYS.iter().any(|key| property(node, key).is_none())
            || text(node, "Attr_Class_Name")? != "CylinderObject"
            || text(node, "Attr_Label")?.is_empty()
            || texture_size.contains(&0)
        {
            return None;
        }
        for key in [
            "Attr_Auto_AlphaBlend",
            "Attr_Cylinder_Asterialize",
            "Attr_Cylinder_Center",
            "Attr_Cylinder_FlipUV",
        ] {
            if integer(node, key)? != 0 {
                return None;
            }
        }
        for key in [
            "Attr_Cylinder_Rotate_x",
            "Attr_Cylinder_Rotate_y",
            "Attr_Cylinder_Rotate_z",
        ] {
            if number(node, key)? != 0. {
                return None;
            }
        }
        if number(node, "Attr_Cylinder_Angel")? != 360. {
            return None;
        }
        number(node, "Attr_Cylinder_Shrink_Size")?;
        let sides = integer(node, "Attr_Cylinder_BorderNumb")?;
        let height = number(node, "Attr_Cylinder_Height")?;
        let bottom = number(node, "Attr_Cylinder_Bottom_Raidus")?;
        let top = number(node, "Attr_Cylinder_Top_Raidus")?;
        if !(3..=128).contains(&sides)
            || height <= 0.
            || bottom < 0.
            || top < 0.
            || bottom.max(top) == 0.
        {
            return None;
        }
        let position = Vec3::new(
            number(node, "Attr_Cylinder_Position_x")?,
            number(node, "Attr_Cylinder_Position_y")?,
            number(node, "Attr_Cylinder_Position_z")?,
        );
        let scale = [
            number(node, "Attr_Cylinder_Scale_x")?,
            number(node, "Attr_Cylinder_Scale_y")?,
            number(node, "Attr_Cylinder_Scale_z")?,
        ];
        if scale.iter().any(|value| *value <= 0.) {
            return None;
        }
        let mut color = [0; 4];
        for (out, key) in color.iter_mut().zip([
            "Attr_Cylinder_Vertex_Col_Red",
            "Attr_Cylinder_Vertex_Col_Green",
            "Attr_Cylinder_Vertex_Col_Blue",
            "Attr_Cylinder_Vertex_Col_Alpha",
        ]) {
            *out = integer(node, key)?.try_into().ok()?;
        }
        let parts: Vec<_> = text(node, "Attr_Cylinder_Texture")?
            .split(['\\', '/'])
            .collect();
        if parts
            .iter()
            .any(|&part| part.is_empty() || part == "." || part == ".." || part.contains(':'))
        {
            return None;
        }
        let texture_path: PathBuf = [std::path::MAIN_SEPARATOR_STR, "gamedata", "effect", "tex"]
            .into_iter()
            .chain(parts)
            .collect();
        let texture_path = texture_path.with_extension("dds");
        let sides = sides as usize;
        let mut vertices = VertexBuffer::new(
            VertexComponents::POSITION
                | VertexComponents::DIFFUSE_ARGB
                | VertexComponents::TEXCOORD,
            sides * 4,
        );
        // Native stores the angular step and trig results as floats; it does
        // not snap the final pair back onto the first pair.
        let step = (360f64 * f64::from(std::f32::consts::PI / 180.) / sides as f64) as f32;
        let half_u = 0.5 / texture_size[0] as f32;
        let half_v = 0.5 / texture_size[1] as f32;
        let mut indices = Vec::with_capacity(sides * 6);
        for side in 0..sides {
            for corner in 0..4 {
                let pair = side + corner / 2;
                let upper = corner % 2 == 0;
                let theta = f64::from(pair as f32 * step);
                let radius = if upper { top } else { bottom };
                let point = Vec3::new(
                    theta.cos() as f32 * radius,
                    if upper { height } else { 0. },
                    theta.sin() as f32 * radius,
                );
                let uv = Vec2::new(
                    (pair as f64 / sides as f64 + f64::from(half_u)) as f32,
                    if upper { half_v } else { 1. + half_v },
                );
                let index = side * 4 + corner;
                vertices.set_component(index, VertexComponents::POSITION, |out: &mut Vec3| {
                    *out = point
                });
                vertices.set_component(index, VertexComponents::TEXCOORD, |out: &mut Vec2| {
                    *out = uv
                });
            }
            indices.extend([0, 1, 2, 1, 3, 2].map(|index| side as u32 * 4 + index));
        }
        let mut definition = Self {
            position,
            scale,
            texture_path,
            vertices,
            indices,
            color: [255; 4],
        };
        definition.set_color(color);
        Some(definition)
    }

    pub fn color(&self) -> [u8; 4] {
        self.color
    }

    pub fn set_color(&mut self, mut color: [u8; 4]) {
        color[3] = color[3].min(254);
        self.color = color;
        let [r, g, b, a] = color;
        let argb = u32::from_be_bytes([a, r, g, b]);
        for index in 0..self.vertices.count() {
            self.vertices
                .set_component(index, VertexComponents::DIFFUSE_ARGB, |out: &mut u32| {
                    *out = argb
                });
        }
    }

    pub fn material(texture: Arc<TextureDef>) -> Option<MaterialDef> {
        cylinder_material(texture, false)
    }
}

pub(super) fn cylinder_material(texture: Arc<TextureDef>, additive: bool) -> Option<MaterialDef> {
    #[cfg(vita)]
    {
        let _ = (texture, additive);
        None
    }
    #[cfg(not(vita))]
    {
        Some(
            MaterialDef::builder(radiance::rendering::ShaderProgram::Pal4Effect)
                .debug_name("PAL4 EFT cylinder")
                .textures(vec![texture])
                .params(MaterialParams {
                    alpha_ref: -1.,
                    ..Default::default()
                })
                .blend(if additive {
                    BlendMode::Additive
                } else {
                    BlendMode::AlphaBlend
                })
                .depth(DepthMode::TestOnly)
                .cull(CullMode::None)
                .build(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fileformats::utils::{Pal4NodeProperty as P, Pal4NodePropertyValue as V};
    use image::GenericImageView;

    fn fixture() -> Pal4Node {
        let mut properties: Vec<_> = [
            ("Attr_Auto_AlphaBlend", 0),
            ("Attr_Cylinder_Asterialize", 0),
            ("Attr_Cylinder_BorderNumb", 8),
            ("Attr_Cylinder_Center", 0),
            ("Attr_Cylinder_FlipUV", 0),
            ("Attr_Cylinder_Vertex_Col_Red", 251),
            ("Attr_Cylinder_Vertex_Col_Green", 238),
            ("Attr_Cylinder_Vertex_Col_Blue", 0),
            ("Attr_Cylinder_Vertex_Col_Alpha", 255),
        ]
        .map(|(name, value)| {
            P::Int(V {
                name: name.into(),
                value,
            })
        })
        .into();
        properties.extend(
            [
                ("Attr_Cylinder_Angel", 360.),
                ("Attr_Cylinder_Bottom_Raidus", 2.),
                ("Attr_Cylinder_Height", 20.),
                ("Attr_Cylinder_Position_x", 20.),
                ("Attr_Cylinder_Position_y", 8.),
                ("Attr_Cylinder_Position_z", 19.),
                ("Attr_Cylinder_Rotate_x", 0.),
                ("Attr_Cylinder_Rotate_y", 0.),
                ("Attr_Cylinder_Rotate_z", 0.),
                ("Attr_Cylinder_Scale_x", 0.2),
                ("Attr_Cylinder_Scale_y", 0.2),
                ("Attr_Cylinder_Scale_z", 0.2),
                ("Attr_Cylinder_Shrink_Size", 2.),
                ("Attr_Cylinder_Top_Raidus", 10.),
            ]
            .map(|(name, value)| {
                P::Float(V {
                    name: name.into(),
                    value,
                })
            }),
        );
        properties.extend(
            [
                ("Attr_Class_Name", "CylinderObject"),
                ("Attr_Label", "yzt3"),
                ("Attr_Cylinder_Texture", "HY\\914_1.png"),
            ]
            .map(|(name, value)| {
                P::String(V {
                    name: name.into(),
                    value: value.into(),
                })
            }),
        );
        Pal4Node {
            name: "CylinderObject".into(),
            property_count: properties.len() as u32,
            properties,
            children_count: 0,
            children: vec![],
        }
    }

    fn vertex(definition: &CylinderDefinition, index: usize) -> [f32; 5] {
        let position = definition.vertices.position(index).unwrap();
        let uv = definition.vertices.tex_coord(index).unwrap();
        [position.x, position.y, position.z, uv.x, uv.y]
    }

    #[test]
    fn cylinder_preserves_native_pairs_winding_half_texels_and_unwelded_seam() {
        let mut definition = CylinderDefinition::from_node(&fixture(), [128, 256]).unwrap();
        assert_eq!(definition.vertices.count(), 32);
        assert_eq!(definition.indices.len(), 48);
        assert_eq!(&definition.indices[..6], &[0, 1, 2, 1, 3, 2]);
        assert_eq!(&definition.indices[42..], &[28, 29, 30, 29, 31, 30]);
        assert_eq!(
            vertex(&definition, 0),
            [10., 20., 0., 0.00390625, 0.001953125]
        );
        assert_eq!(
            vertex(&definition, 1),
            [2., 0., 0., 0.00390625, 1.001953125]
        );
        for side in 0..7 {
            assert_eq!(
                vertex(&definition, side * 4 + 2),
                vertex(&definition, side * 4 + 4)
            );
            assert_eq!(
                vertex(&definition, side * 4 + 3),
                vertex(&definition, side * 4 + 5)
            );
        }
        let seam = vertex(&definition, 30);
        assert_eq!(&seam[3..], &[1.00390625, 0.001953125]);
        assert!(seam[2] > 0. && seam[2] < 0.000002);
        assert_eq!(definition.color(), [251, 238, 0, 254]);
        for color in [[12, 34, 56, 255], [251, 238, 0, 0]] {
            definition.set_color(color);
            let expected = [color[0], color[1], color[2], color[3].min(254)];
            assert_eq!(definition.color(), expected);
            for index in 0..32 {
                let [r, g, b, a] = expected;
                let offset = index * 24 + 12;
                assert_eq!(
                    &definition.vertices.data()[offset..offset + 4],
                    &u32::from_be_bytes([a, r, g, b]).to_le_bytes()
                );
            }
        }
    }

    #[test]
    #[cfg(not(vita))]
    fn cylinder_material_selects_blend_without_disabling_fog_or_promoting_draw_order() {
        use radiance::rendering::TextureStore;

        let texture = TextureStore::get_or_update_straight("pal4-cylinder-material-test", || None);
        for (flag, expected) in [(false, BlendMode::AlphaBlend), (true, BlendMode::Additive)] {
            let material = cylinder_material(texture.clone(), flag).unwrap();
            assert_eq!(material.blend(), expected);
            assert_eq!(material.depth(), DepthMode::TestOnly);
            assert_eq!(material.cull(), CullMode::None);
            assert!(!material.params().fog_exempt && !material.params().render_last);
        }
    }

    #[test]
    fn cylinder_rejects_unverified_modes_malformed_fields_and_unsafe_paths() {
        for (name, value) in [
            ("Attr_Auto_AlphaBlend", 1.),
            ("Attr_Cylinder_Asterialize", 1.),
            ("Attr_Cylinder_Center", 1.),
            ("Attr_Cylinder_FlipUV", 1.),
            ("Attr_Cylinder_BorderNumb", 2.),
            ("Attr_Cylinder_BorderNumb", 129.),
            ("Attr_Cylinder_Angel", 180.),
            ("Attr_Cylinder_Rotate_x", 1.),
            ("Attr_Cylinder_Height", f32::NAN),
            ("Attr_Cylinder_Scale_z", 0.),
            ("Attr_Cylinder_Vertex_Col_Red", 256.),
        ] {
            let mut node = fixture();
            let property = node
                .properties
                .iter_mut()
                .find(|p| *p.name() == name)
                .unwrap();
            match property {
                P::Int(p) => p.value = value as i32,
                P::Float(p) => p.value = value,
                _ => unreachable!(),
            }
            assert!(
                CylinderDefinition::from_node(&node, [128, 256]).is_none(),
                "{name}"
            );
        }
        for path in [
            "..\\escape.png",
            "C:\\file.png",
            "\\root.png",
            "HY//file.png",
            "",
        ] {
            let mut node = fixture();
            if let P::String(p) = node.properties.last_mut().unwrap() {
                p.value = path.into();
            }
            assert!(
                CylinderDefinition::from_node(&node, [128, 256]).is_none(),
                "{path}"
            );
        }
        assert!(CylinderDefinition::from_node(&fixture(), [0, 256]).is_none());
        let mut duplicate = fixture();
        duplicate.properties[0] = fixture().properties.remove(1);
        assert!(CylinderDefinition::from_node(&duplicate, [128, 256]).is_none());
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn original_h077_cylinder_decodes_its_texture_and_builds_the_native_mesh() {
        use common::store_ext::StoreExt2;
        let vfs = packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
        let path: PathBuf = [
            std::path::MAIN_SEPARATOR_STR,
            "gamedata",
            "effect",
            "script",
            "H_077.eft",
        ]
        .into_iter()
        .collect();
        let file = fileformats::pal4::eft::EftFile::read(&vfs.read_to_end(&path).unwrap()).unwrap();
        let node = &super::super::effect_tasks::child(&file.root, "OxnList")
            .unwrap()
            .children[3];
        let probe = CylinderDefinition::from_node(node, [1, 1]).unwrap();
        let image =
            image::load_from_memory(&vfs.read_to_end(&probe.texture_path).unwrap()).unwrap();
        let definition =
            CylinderDefinition::from_node(node, [image.width(), image.height()]).unwrap();
        assert_eq!(definition.vertices.count(), 32);
        assert_eq!(definition.indices.len(), 48);
        assert_eq!(definition.color(), [251, 238, 0, 254]);
        let first = vertex(&definition, 0);
        assert_eq!(&first[..3], &[10., 20., 0.]);
        assert_eq!(first[3], 0.5 / image.width() as f32);
        assert_eq!(first[4], 0.5 / image.height() as f32);
        eprintln!(
            "H_077 cylinder: {}x{} texture, 32 vertices, 16 triangles",
            image.width(),
            image.height()
        );

        use super::super::effect_dust_tasks::{DustTaskObjects, DustTaskPlan, DustTaskRuntime};
        struct Objects(CylinderDefinition);
        impl DustTaskObjects for Objects {
            fn show(&mut self, _: usize) {}
            fn hide(&mut self, _: usize) {}
            fn decrease(&mut self, _: usize, _: f32) {}
            fn scale(&self, object: usize) -> [f32; 3] {
                assert_eq!(object, 2);
                self.0.scale
            }
            fn set_scale(&mut self, object: usize, scale: [f32; 3]) {
                assert_eq!(object, 2);
                self.0.scale = scale;
            }
            fn color(&self, object: usize) -> [u8; 4] {
                assert_eq!(object, 2);
                self.0.color()
            }
            fn set_color(&mut self, object: usize, color: [u8; 4]) {
                assert_eq!(object, 2);
                self.0.set_color(color);
            }
        }
        let mut objects = Objects(definition);
        let mut tasks = DustTaskRuntime::new(DustTaskPlan::from_root(&file.root).unwrap());
        assert!(tasks.advance(0., &mut objects));
        assert!(tasks.advance(0.3, &mut objects));
        assert_eq!(objects.0.color(), [251, 238, 0, 254]);
        assert!(tasks.advance(0.05, &mut objects));
        assert_eq!(objects.0.color(), [251, 238, 0, 191]);
        assert!(tasks.advance(0.15, &mut objects));
        assert_eq!(objects.0.color(), [251, 238, 0, 0]);
        for (actual, expected) in objects.0.scale.into_iter().zip([10.2, 2.7, 10.2]) {
            assert!((actual - expected).abs() < 0.000002);
        }
    }
}
