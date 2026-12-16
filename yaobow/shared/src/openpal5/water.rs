//! PAL5 animated water planes (`envinfo.env` + `Shader/waterX2.*` + `Shader/wavesbump.tga`).
//!
//! Each `EnvWater` record in `envinfo.env` defines a horizontal water plane
//! centered at `position`, rotated by `rotation_deg`, and scaled by `scale`
//! from a base `149.4 × 139.2` unit quad (derived from the shipped `aabb_min` /
//! `aabb_max` extents across `kuangfengzhai`, `kaifeng`, `sn_shushan`, and
//! `quanshuiyuantou1`).

use common::store_ext::StoreExt2;
use crosscom::ComRc;
use fileformats::pal5::env::EnvWater;
use radiance::comdef::{IEntity, IEntityExt, IStaticMeshComponent};
use radiance::components::mesh::{Geometry, StaticMeshComponent, TexCoord};
use radiance::math::Vec3;
use radiance::rendering::{
    AddressMode, BlendMode, CullMode, MaterialDef, MaterialParams, SamplerDef, ShaderProgram,
    TextureStore,
};
use radiance::scene::CoreEntity;

use super::asset_loader::AssetLoader;

/// Virtual filesystem path to PAL5's shipped tiling water wave normal map.
const WAVES_BUMP_PATH: &str = "/Shader/wavesbump.tga";

/// Base half-extents of PAL5's unscaled water quad (world units).
/// Verified against `aabb_max / scale` across shipped `envinfo.env` files:
/// X ≈ ±74.7, Z ≈ ±69.6.
const BASE_HALF_X: f32 = 74.7;
const BASE_HALF_Z: f32 = 69.6;

/// Build animated water-plane entities for all [`EnvWater`] records in a scene.
pub fn build_water_entities(
    asset_loader: &AssetLoader,
    waters: &[EnvWater],
) -> Vec<ComRc<IEntity>> {
    if waters.is_empty() {
        return Vec::new();
    }

    let bump_tex = TextureStore::get_or_update_straight("pal5_wavesbump", || {
        let raw = asset_loader.vfs().read_to_end(WAVES_BUMP_PATH).ok()?;
        image::load_from_memory_with_format(&raw, image::ImageFormat::Tga)
            .ok()
            .map(|img| img.to_rgba8())
    });

    let sampler = SamplerDef {
        address_u: AddressMode::Repeat,
        address_v: AddressMode::Repeat,
        ..SamplerDef::default()
    };

    let verts = vec![
        Vec3::new(-BASE_HALF_X, 0.0, -BASE_HALF_Z),
        Vec3::new(BASE_HALF_X, 0.0, -BASE_HALF_Z),
        Vec3::new(BASE_HALF_X, 0.0, BASE_HALF_Z),
        Vec3::new(-BASE_HALF_X, 0.0, BASE_HALF_Z),
    ];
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
                w.refl_bump,
            ],
            alpha_ref: 0.0,
            intensity: w.trans_scale,
            ambient_floor: w.refr_bump,
            uv_scale: [w.wave_uv_scale.max(1e-4), w.wave_speed],
            ..MaterialParams::default()
        };

        let material = MaterialDef::builder(ShaderProgram::Pal5Water)
            .debug_name(format!("pal5_water_{}_{}", idx, w.id))
            .textures_with_samplers(vec![bump_tex.clone()], vec![sampler.clone()])
            .blend(BlendMode::AlphaBlend)
            .cull(CullMode::None)
            .params(params)
            .build();

        let geometry = Geometry::new(
            &verts,
            None,
            std::slice::from_ref(&texcoords),
            indices.clone(),
            material,
        );

        let entity = CoreEntity::create(format!("PAL5_WATER_{}_{}", idx, w.id), true);
        let mesh = StaticMeshComponent::new(
            entity.clone(),
            vec![geometry],
            asset_loader.component_factory(),
        );
        entity.add_component(IStaticMeshComponent::uuid(), ComRc::from_object(mesh));

        entity
            .transform()
            .borrow_mut()
            .scale_local(&Vec3::new(w.scale[0], w.scale[1], w.scale[2]))
            .rotate_axis_angle_local(&Vec3::BACK, -w.rotation_deg[0].to_radians())
            .rotate_axis_angle_local(&Vec3::UP, w.rotation_deg[1].to_radians())
            .rotate_axis_angle_local(&Vec3::EAST, -w.rotation_deg[2].to_radians())
            .set_position(&Vec3::new(w.position[0], w.position[1], w.position[2]));

        out.push(entity);
    }

    out
}
