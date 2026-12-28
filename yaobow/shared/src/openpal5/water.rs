//! PAL5 animated water planes (`envinfo.env` + `Shader/waterX2.*` + `wavesbump.tga`).
//!
//! Each `EnvWater` record in `envinfo.env` defines a horizontal water plane
//! centered at `position`, rotated by `rotation_deg`, and scaled by `scale`.
//! Axis-aligned planes carry authored X/Z bounds; their size is not fixed.

use anyhow::{Context, Result, ensure};
use common::store_ext::StoreExt2;
use crosscom::ComRc;
use fileformats::pal5::env::EnvWater;
use fileformats::rwbs::{clump::Clump, geometry::Geometry as DffGeometry, read_dff};
use radiance::comdef::{IEntity, IEntityExt, IStaticMeshComponent};
use radiance::components::mesh::{Geometry, StaticMeshComponent, TexCoord};
use radiance::math::{Transform, Vec3};
use radiance::rendering::{
    AddressMode, BlendMode, CullMode, DepthMode, MaterialDef, MaterialParams, MipmapMode,
    SamplerDef, TextureDef, TextureStore,
};
use radiance::scene::CoreEntity;
use std::sync::Arc;

use super::asset_loader::AssetLoader;

const WAVES_BUMP_PATH: &str = "/Shader/wavesbump.tga";
const PREQUEL_WAVES_BUMP_PATH: &str = "/Texture/shader/wavesbump.tga";
const ORIGINAL_WATER_MODEL: u32 = 29001;

fn load_water_texture(
    asset_loader: &AssetLoader,
    path: &str,
    format: image::ImageFormat,
) -> Arc<TextureDef> {
    TextureStore::get_or_update_raw(path, || {
        let result = asset_loader
            .vfs()
            .read_to_end(path)
            .map_err(image::ImageError::IoError)
            .and_then(|raw| image::load_from_memory_with_format(&raw, format));
        match result {
            Ok(img) => Some(img.to_rgba8()),
            Err(err) => {
                log::warn!("Failed to load PAL5 water texture {path}: {err}");
                None
            }
        }
    })
}

fn local_water_bounds(water: &EnvWater) -> ([f32; 2], [f32; 2]) {
    let bounds = |axis| {
        let min: f32 = water.aabb_min[axis];
        let max: f32 = water.aabb_max[axis];
        (min.is_finite() && max.is_finite() && min < max)
            .then(|| [min / water.scale[axis], max / water.scale[axis]])
    };
    // Rotated records can store axis-aligned bounds of the transformed
    // plane. Do not treat those bounds as dimensions and rotate them again.
    if water.rotation_deg == [0.0; 3]
        && let (Some(x), Some(z)) = (bounds(0), bounds(2))
    {
        return (x, z);
    }
    ([-74.7, 74.7], [-69.6, 69.6])
}

struct WaterMesh {
    positions: Vec<Vec3>,
    colors: Vec<u32>,
    uvs: Vec<TexCoord>,
    indices: Vec<u32>,
}

fn read_water_clumps(loader: &AssetLoader, id: u32) -> Result<Vec<Clump>> {
    let asset = loader
        .index
        .get(&id)
        .context("water model ID is not indexed")?;
    let path = format!("/Model/{}", asset.file_path.to_string().replace('\\', "/"));
    let bytes = loader.vfs().read_to_end(&path)?;
    read_dff(&bytes).with_context(|| format!("reading {path}"))
}

fn load_prequel_water_mesh(loader: &AssetLoader, id: u32) -> Result<WaterMesh> {
    let clumps = read_water_clumps(loader, id)?;
    // The harbor model also contains an untextured quad; only the surface grid
    // carries the prelight alpha and mask UVs consumed by waterX2.
    let geo = clumps
        .iter()
        .flat_map(|clump| &clump.geometries)
        .find(|geo| geo.prelit.is_some() && !geo.texcoord_sets.is_empty())
        .context("water model has no prelit, textured surface")?;
    water_mesh(geo)
}

fn water_mesh(geo: &DffGeometry) -> Result<WaterMesh> {
    let colors = geo
        .prelit
        .as_ref()
        .context("water surface has no prelight")?;
    let uv = geo
        .texcoord_sets
        .first()
        .context("water surface has no UVs")?;
    let vertices = geo
        .morph_targets
        .first()
        .and_then(|target| target.vertices.as_ref())
        .context("water surface has no vertices")?;
    ensure!(
        !vertices.is_empty() && vertices.len() == uv.len() && vertices.len() == colors.len(),
        "water surface has inconsistent vertex attributes"
    );
    let indices: Vec<_> = geo
        .triangles
        .iter()
        .flat_map(|tri| tri.index.map(u32::from))
        .collect();
    ensure!(
        !indices.is_empty()
            && indices
                .iter()
                .all(|&index| (index as usize) < vertices.len()),
        "water surface has invalid triangle indices"
    );
    Ok(WaterMesh {
        positions: vertices.iter().map(|p| Vec3::new(p.x, p.y, p.z)).collect(),
        colors: colors.clone(),
        uvs: uv.iter().map(|uv| TexCoord::new(uv.u, uv.v)).collect(),
        indices,
    })
}

fn load_original_water_mesh(loader: &AssetLoader) -> Result<(WaterMesh, Vec3)> {
    let clumps = read_water_clumps(loader, ORIGINAL_WATER_MODEL)?;
    let [clump] = clumps.as_slice() else {
        anyhow::bail!("original water model must have one clump");
    };
    let [atomic] = clump.atomics.as_slice() else {
        anyhow::bail!("original water clump must have one atomic");
    };
    let frame = clump
        .frames
        .get(atomic.frame as usize)
        .context("water atomic frame missing")?;
    let parent = usize::try_from(frame.parent).context("water atomic has no root frame")?;
    let root = clump
        .frames
        .get(parent)
        .context("water root frame missing")?;
    let xyz = |v: &fileformats::rwbs::Vec3f| [v.x, v.y, v.z];
    let identity_basis = |f: &fileformats::rwbs::frame::Frame| {
        xyz(&f.right) == [1., 0., 0.] && xyz(&f.up) == [0., 1., 0.] && xyz(&f.at) == [0., 0., 1.]
    };
    let offset = xyz(&root.pos);
    ensure!(
        root.parent == -1
            && identity_basis(root)
            && identity_basis(frame)
            && xyz(&frame.pos) == [0.; 3]
            && offset.iter().all(|v| v.is_finite()),
        "unexpected original water frame layout"
    );
    let geo = clump
        .geometries
        .get(atomic.geometry as usize)
        .context("water atomic geometry missing")?;
    Ok((water_mesh(geo)?, Vec3::new(offset[0], offset[1], offset[2])))
}

fn original_water_transform(
    offset: Vec3,
    position: [f32; 3],
    scale: [f32; 3],
    rotation: [f32; 3],
) -> Transform {
    let [x, y, z] = rotation.map(f32::to_radians);
    let mut transform = Transform::new();
    transform
        .set_position(&offset)
        .scale_local(&Vec3::new(scale[0], scale[1], scale[2]))
        .rotate_axis_angle(&Vec3::UP, y)
        .rotate_axis_angle(&Vec3::EAST, x)
        .rotate_axis_angle(&Vec3::BACK, z)
        .translate(&Vec3::new(position[0], position[1], position[2]));
    transform
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct FullWaterPass {
    pub low_shader: bool,
    pub refraction_mask: bool,
    pub reflection_far_scale: f32,
    pub reflection_scope: radiance::scene::WaterReflectionScope,
}

/// Build animated water-plane entities for all [`EnvWater`] records in a scene.
pub(super) fn build_water_entities(
    asset_loader: &AssetLoader,
    waters: &[EnvWater],
    full_pass: Option<FullWaterPass>,
) -> Vec<ComRc<IEntity>> {
    if waters.is_empty() {
        return Vec::new();
    }

    let prequel = asset_loader.game == crate::GameType::PAL5Q;
    let original_mesh = (asset_loader.game == crate::GameType::PAL5
        && std::env::var_os("YAOBOW_PAL5_AUTHORED_WATER_GRID").is_some_and(|v| v == "1"))
    .then(|| load_original_water_mesh(asset_loader))
    .and_then(|result| match result {
        Ok((mesh, offset)) => {
            log::info!(
                "PAL5 experimental water grid: {} vertices, {} triangles",
                mesh.positions.len(),
                mesh.indices.len() / 3
            );
            Some((mesh, offset))
        }
        Err(error) => {
            log::warn!("Failed to load original PAL5 water grid: {error:#}; using fallback quad");
            None
        }
    });
    let use_original_low = original_mesh.is_some() && asset_loader.original_low_water_enabled();
    let mut sampler = SamplerDef {
        address_u: AddressMode::Repeat,
        address_v: AddressMode::Repeat,
        ..SamplerDef::default()
    };
    if prequel {
        // Mip averaging flattens the slopes before the narrow crest highlight.
        sampler.mipmap_mode = MipmapMode::Disabled;
    }

    let texcoords = vec![
        TexCoord::new(0.0, 0.0),
        TexCoord::new(1.0, 0.0),
        TexCoord::new(1.0, 1.0),
        TexCoord::new(0.0, 1.0),
    ];
    let indices: Vec<u32> = vec![0, 1, 2, 0, 2, 3];

    let mut out = Vec::with_capacity(waters.len());
    for (idx, w) in waters.iter().enumerate() {
        if !w.scale.iter().all(|s| s.is_finite() && *s > 0.0)
            || !w.position.iter().all(|p| p.is_finite())
        {
            continue;
        }
        let ([x0, x1], [z0, z1]) = local_water_bounds(w);
        let verts = [
            Vec3::new(x0, 0.0, z0),
            Vec3::new(x1, 0.0, z0),
            Vec3::new(x1, 0.0, z1),
            Vec3::new(x0, 0.0, z1),
        ];

        let profile = w.prequel.filter(|_| prequel);
        let authored_mesh = profile
            .filter(|profile| profile.mesh_id != 0)
            .and_then(
                |profile| match load_prequel_water_mesh(asset_loader, profile.mesh_id) {
                    Ok(mesh) => Some(mesh),
                    Err(error) => {
                        log::warn!(
                            "Failed to load PAL5Q water mesh {}: {error:#}",
                            profile.mesh_id
                        );
                        None
                    }
                },
            );
        let normal_path = match profile {
            Some(profile) => format!("/Texture/shader/wavesbump{}.tga", profile.wave_texture),
            None if prequel => PREQUEL_WAVES_BUMP_PATH.to_string(),
            None => WAVES_BUMP_PATH.to_string(),
        };
        let bump_tex = load_water_texture(asset_loader, &normal_path, image::ImageFormat::Tga);
        let original_low = use_original_low && bump_tex.is_loaded();
        let original_refraction_mask =
            original_mesh.is_some() && asset_loader.original_refraction_mask_enabled(original_low);
        if original_low {
            log::info!("PAL5 experimental low water shader for water {}", w.id);
        }
        let mask = profile
            .map(|profile| format!("/Texture/shader/mask{}.dds", profile.coverage_mask))
            .map(|path| load_water_texture(asset_loader, &path, image::ImageFormat::Dds))
            .filter(|texture| texture.is_loaded());
        let has_mask = mask.is_some();
        let specular = profile.map_or([0.0; 3], |profile| profile.specular_color);
        let params = MaterialParams {
            tint: [
                w.water_color[0],
                w.water_color[1],
                w.water_color[2],
                w.fresnel_bias,
            ],
            ambient: [
                w.wave_color[0],
                w.wave_color[1],
                w.wave_color[2],
                if profile.is_some() {
                    w.wave_uv_scale
                } else {
                    w.refl_bump
                },
            ],
            alpha_ref: if has_mask { 1.0 } else { 0.0 },
            intensity: w.trans_scale,
            ambient_floor: w.refr_bump,
            uv_scale: if profile.is_some() {
                // Prequel waterX2 c5.y scales XZ; c5.x scales the time offset.
                [w.refl_bump, w.refr_bump]
            } else {
                [w.wave_uv_scale.max(1e-4), w.wave_speed]
            },
            emissive: [
                // The positive original lane is separate from the Prequel shader modes.
                if original_low { 1.0 } else { specular[0] },
                specular[1],
                specular[2],
                if authored_mesh.is_some() {
                    // 3 = waterX2 + refraction mask; 4 = waterX2 without mask;
                    // 5 = waterX2Low (1 bump tap, c0 = WaterColor, alpha = 1, no mask).
                    full_pass.as_ref().map_or(2.5, |pass| {
                        if pass.low_shader {
                            5.0
                        } else if pass.refraction_mask {
                            3.0
                        } else {
                            4.0
                        }
                    })
                } else if profile.is_some() {
                    2.0
                } else if prequel {
                    1.0
                } else if original_refraction_mask {
                    // -1 retains the original color fallback and opts into the planar mask.
                    -1.0
                } else {
                    0.0
                },
            ],
            ..MaterialParams::default()
        };

        let material = MaterialDef::builder(&crate::programs::PAL5_WATER_PROGRAM)
            .debug_name(format!("pal5_water_{}_{}", idx, w.id))
            .textures_with_samplers(
                vec![bump_tex.clone(), mask.unwrap_or(bump_tex)],
                if original_low {
                    vec![
                        SamplerDef {
                            anisotropy: false,
                            mipmap_mode: MipmapMode::Disabled,
                            ..sampler.clone()
                        },
                        SamplerDef::default(),
                    ]
                } else if authored_mesh.is_some() {
                    // The authored waterX2 uses linear min/mag without mip filtering.
                    vec![
                        SamplerDef {
                            anisotropy: false,
                            ..sampler.clone()
                        },
                        SamplerDef {
                            address_u: AddressMode::Clamp,
                            address_v: AddressMode::Clamp,
                            mipmap_mode: MipmapMode::Disabled,
                            anisotropy: false,
                            ..SamplerDef::default()
                        },
                    ]
                } else {
                    vec![sampler.clone(), SamplerDef::default()]
                },
            )
            .blend(BlendMode::AlphaBlend)
            .depth(if authored_mesh.is_some() || original_low {
                DepthMode::TestOnlyLessEqual
            } else {
                DepthMode::TestOnly
            })
            .cull(CullMode::None)
            .params(params)
            .build();

        let geometry = match authored_mesh {
            Some(mesh) => Geometry::new_with_colors(
                &mesh.positions,
                None,
                &mesh.colors,
                &[mesh.uvs],
                mesh.indices,
                material,
            ),
            None => match &original_mesh {
                Some((mesh, _)) => Geometry::new_with_colors(
                    &mesh.positions,
                    None,
                    &mesh.colors,
                    std::slice::from_ref(&mesh.uvs),
                    mesh.indices.clone(),
                    material,
                ),
                None => Geometry::new_with_colors(
                    &verts,
                    None,
                    &[u32::MAX; 4],
                    std::slice::from_ref(&texcoords),
                    indices.clone(),
                    material,
                ),
            },
        };

        let entity = CoreEntity::create(format!("PAL5_WATER_{}_{}", idx, w.id), true);
        let mesh = StaticMeshComponent::new(
            entity.clone(),
            vec![geometry],
            asset_loader.component_factory(),
        );
        entity.add_component(IStaticMeshComponent::uuid(), ComRc::from_object(mesh));

        let transform = entity.transform();
        let mut transform = transform.borrow_mut();
        if let Some((_, offset)) = &original_mesh {
            *transform = original_water_transform(*offset, w.position, w.scale, w.rotation_deg);
        } else {
            transform
                .scale_local(&Vec3::new(w.scale[0], w.scale[1], w.scale[2]))
                .rotate_axis_angle_local(&Vec3::BACK, -w.rotation_deg[0].to_radians())
                .rotate_axis_angle_local(&Vec3::UP, w.rotation_deg[1].to_radians())
                .rotate_axis_angle_local(&Vec3::EAST, -w.rotation_deg[2].to_radians())
                .set_position(&Vec3::new(w.position[0], w.position[1], w.position[2]));
        }

        out.push(entity);
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn original_grid_reproduces_kuangfeng_root_basis_and_origin() {
        let transform = original_water_transform(
            Vec3::new(7.19804, 0., 1.393158),
            [2186.398, 576.61456, 4536.7715],
            [7., 5., 9.],
            [0., -100., 0.],
        );
        let expected = [
            [-1.2155377, 0., -8.86327, 2183.7761],
            [0., 5., 0., 576.61456],
            [6.893654, 0., -1.5628341, 4543.618],
        ];
        for (row, expected) in transform.matrix().floats().iter().zip(expected) {
            for (i, (&a, b)) in row.iter().zip(expected).enumerate() {
                let tolerance = if i == 3 { 0.001 } else { 1e-5 };
                assert!((a - b).abs() < tolerance, "{a} != {b}");
            }
        }
    }
}
