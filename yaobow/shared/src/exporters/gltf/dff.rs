use std::{collections::BTreeMap, io::Cursor, path::Path};

use anyhow::{Context as _, Result, ensure};
use fileformats::rwbs::{
    FormatFlag, Vec3f, clump::Clump, extension::Extension, geometry::Geometry, material::Texture,
};
use gltf_json::{
    Index, Material, Mesh, Node, Scene,
    accessor::Type,
    material::{AlphaMode, PbrBaseColorFactor, PbrMetallicRoughness, StrengthFactor},
    mesh::{Mode, Primitive, Semantic},
    texture::{Info, Sampler, WrappingMode},
    validation::Checked::Valid,
};
use mini_fs::MiniFs;

use super::glb::GlbBuilder;
use crate::loaders::{Pal4TextureResolver, TextureResolver, dff::apply_mask_alpha};

pub fn export_pal4_dff_to_glb(chunks: &[Clump], vfs: &MiniFs, path: &Path) -> Result<Vec<u8>> {
    let mut builder = GlbBuilder::new();
    let mut roots = Vec::new();
    let mut textures = BTreeMap::new();
    for clump in chunks {
        let mut meshes = BTreeMap::new();
        let mut draws = vec![Vec::new(); clump.frames.len()];
        for atomic in &clump.atomics {
            let frame = draws
                .get_mut(atomic.frame as usize)
                .context("Invalid DFF frame reference")?;
            let geometry = clump
                .geometries
                .get(atomic.geometry as usize)
                .context("Invalid DFF geometry reference")?;
            let mesh = match meshes.entry(atomic.geometry) {
                std::collections::btree_map::Entry::Occupied(entry) => *entry.get(),
                std::collections::btree_map::Entry::Vacant(entry) => *entry.insert(build_mesh(
                    &mut builder,
                    &mut textures,
                    geometry,
                    vfs,
                    path,
                )?),
            };
            if let Some(mesh) = mesh {
                frame.push(mesh);
            }
        }
        let mut nodes = Vec::new();
        for frame in &clump.frames {
            let matrix = [
                frame.right.x,
                frame.right.y,
                frame.right.z,
                0.,
                frame.up.x,
                frame.up.y,
                frame.up.z,
                0.,
                frame.at.x,
                frame.at.y,
                frame.at.z,
                0.,
                frame.pos.x,
                frame.pos.y,
                frame.pos.z,
                1.,
            ];
            ensure!(
                matrix.iter().all(|v| v.is_finite()),
                "Invalid DFF frame transform"
            );
            nodes.push(builder.root.push(Node {
                matrix: Some(matrix),
                ..Node::default()
            }));
        }
        for (i, (frame, meshes)) in clump.frames.iter().zip(draws).enumerate() {
            let mut parent = frame.parent;
            let mut depth = 0;
            while parent != -1 {
                depth += 1;
                ensure!(depth < nodes.len(), "Cyclic DFF frame hierarchy");
                parent = clump
                    .frames
                    .get(parent as usize)
                    .context("Invalid DFF parent frame reference")?
                    .parent;
            }
            if frame.parent == -1 {
                roots.push(nodes[i]);
            } else {
                builder.root.nodes[nodes[frame.parent as usize].value()]
                    .children
                    .get_or_insert_default()
                    .push(nodes[i]);
            }
            for mesh in meshes {
                let draw = builder.root.push(Node {
                    mesh: Some(mesh),
                    ..Node::default()
                });
                builder.root.nodes[nodes[i].value()]
                    .children
                    .get_or_insert_default()
                    .push(draw);
            }
        }
    }
    ensure!(
        !builder.root.meshes.is_empty(),
        "This DFF has no static triangles to export"
    );
    builder.root.scene = Some(builder.root.push(Scene {
        nodes: roots,
        extensions: None,
        extras: Default::default(),
    }));
    builder.pack()
}

type TextureCache = BTreeMap<(String, String, u32, u32), (Index<gltf_json::Texture>, bool)>;

fn build_mesh(
    builder: &mut GlbBuilder,
    textures: &mut TextureCache,
    geometry: &Geometry,
    vfs: &MiniFs,
    path: &Path,
) -> Result<Option<Index<Mesh>>> {
    ensure!(
        !geometry
            .extensions
            .iter()
            .any(|e| matches!(e, Extension::SkinPlugin(_))),
        "Skinned DFF models are not supported by static GLB export"
    );
    ensure!(
        !geometry.flags.contains(FormatFlag::NATIVE),
        "Native DFF geometry is not supported"
    );
    if geometry.triangles.is_empty() {
        return Ok(None);
    }
    let target = geometry
        .morph_targets
        .first()
        .context("DFF mesh is missing a morph target")?;
    let positions = target
        .vertices
        .as_ref()
        .context("DFF mesh is missing vertex positions")?;
    let xyz = |v: &Vec3f| [v.x, v.y, v.z];
    let pos: Vec<_> = positions.iter().flat_map(xyz).collect();
    ensure!(
        !pos.is_empty() && pos.iter().all(|v| v.is_finite()),
        "Invalid DFF vertex positions"
    );
    let mut attrs = BTreeMap::from([(
        Valid(Semantic::Positions),
        builder.push_f32_accessor(&pos, Type::Vec3, true),
    )]);
    if let Some(normals) = &target.normals {
        ensure!(normals.len() == positions.len(), "Invalid DFF normal count");
        let normals: Option<Vec<_>> = normals
            .iter()
            .map(|n| {
                let len = n.x.hypot(n.y).hypot(n.z);
                (len.is_finite() && len > 0.).then(|| xyz(n).map(|v| v / len))
            })
            .collect();
        if let Some(normals) = normals {
            attrs.insert(
                Valid(Semantic::Normals),
                builder.push_f32_accessor(normals.as_flattened(), Type::Vec3, false),
            );
        }
    }
    if let Some(uvs) = geometry.texcoord_sets.first() {
        ensure!(
            uvs.len() == positions.len()
                && uvs.iter().all(|uv| uv.u.is_finite() && uv.v.is_finite()),
            "Invalid DFF texture coordinates"
        );
        let uv: Vec<_> = uvs.iter().flat_map(|uv| [uv.u, uv.v]).collect();
        attrs.insert(
            Valid(Semantic::TexCoords(0)),
            builder.push_f32_accessor(&uv, Type::Vec2, false),
        );
    }
    let mut groups = BTreeMap::<_, Vec<u32>>::new();
    for triangle in &geometry.triangles {
        ensure!(
            triangle
                .index
                .iter()
                .all(|&i| (i as usize) < positions.len()),
            "Invalid DFF triangle index"
        );
        groups
            .entry(triangle.material)
            .or_default()
            .extend(triangle.index.map(u32::from));
    }
    let mut primitives = Vec::new();
    for (slot, indices) in groups {
        let material = geometry
            .materials
            .get(slot as usize)
            .context("Invalid DFF material index")?;
        let [r, g, b, a] = material.color.to_le_bytes().map(|c| f32::from(c) / 255.);
        let rgb = if geometry.flags.contains(FormatFlag::MODULATE_MATERIAL_COLOR) {
            [r, g, b]
        } else {
            [1.; 3]
        };
        let (base_color_texture, transparent) =
            if let Some(texture) = material.texture.as_ref().filter(|tex| !tex.name.is_empty()) {
                ensure!(
                    attrs.contains_key(&Valid(Semantic::TexCoords(0))),
                    "Textured DFF mesh is missing texture coordinates"
                );
                let (index, alpha) = embed_texture(builder, textures, vfs, path, texture)?;
                (
                    Some(Info {
                        index,
                        tex_coord: 0,
                        extensions: None,
                        extras: Default::default(),
                    }),
                    alpha,
                )
            } else {
                (None, false)
            };
        let material = builder.root.push(Material {
            pbr_metallic_roughness: PbrMetallicRoughness {
                base_color_factor: PbrBaseColorFactor([rgb[0], rgb[1], rgb[2], a]),
                base_color_texture,
                metallic_factor: StrengthFactor(0.),
                ..Default::default()
            },
            alpha_mode: Valid(if transparent || a < 1. {
                AlphaMode::Blend
            } else {
                AlphaMode::Opaque
            }),
            ..Default::default()
        });
        primitives.push(Primitive {
            attributes: attrs.clone(),
            indices: Some(builder.push_u32_indices(&indices)),
            material: Some(material),
            mode: Valid(Mode::Triangles),
            targets: None,
            extensions: None,
            extras: Default::default(),
        });
    }
    Ok(Some(builder.root.push(Mesh {
        primitives,
        weights: None,
        extensions: None,
        extras: Default::default(),
    })))
}

fn embed_texture(
    builder: &mut GlbBuilder,
    cache: &mut TextureCache,
    vfs: &MiniFs,
    path: &Path,
    texture: &Texture,
) -> Result<(Index<gltf_json::Texture>, bool)> {
    let key = (
        texture.name.clone(),
        texture.mask_name.clone(),
        texture.address_mode_u,
        texture.address_mode_v,
    );
    if let Some(&cached) = cache.get(&key) {
        return Ok(cached);
    }
    let load = |name: &str| {
        let bytes = Pal4TextureResolver
            .resolve_texture(vfs, path, name)
            .with_context(|| format!("Missing DFF texture '{name}'"))?;
        Pal4TextureResolver
            .decode_texture(bytes)
            .with_context(|| format!("Could not decode DFF texture '{name}'"))
    };
    let mut image = load(&texture.name)?;
    if !texture.mask_name.is_empty() {
        apply_mask_alpha(&mut image, &load(&texture.mask_name)?);
    }
    let alpha = image.pixels().any(|p| p[3] < 255);
    let mut bytes = Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(image).write_to(&mut bytes, image::ImageOutputFormat::Png)?;
    let source = builder.push_image(bytes.get_ref(), "image/png");
    let wrap = |mode| {
        Valid(match mode {
            2 => WrappingMode::MirroredRepeat,
            3 | 4 => WrappingMode::ClampToEdge,
            _ => WrappingMode::Repeat,
        })
    };
    let sampler = builder.root.push(Sampler {
        wrap_s: wrap(texture.address_mode_u),
        wrap_t: wrap(texture.address_mode_v),
        ..Default::default()
    });
    let index = builder.root.push(gltf_json::Texture {
        source,
        sampler: Some(sampler),
        extensions: None,
        extras: Default::default(),
    });
    cache.insert(key, (index, alpha));
    Ok((index, alpha))
}
