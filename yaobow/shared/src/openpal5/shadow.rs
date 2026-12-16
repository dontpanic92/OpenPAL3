//! PAL5 character blob shadow.
//!
//! Under PAL5's default/medium shadow mode (captured in `kuangfengzhai.rdc`),
//! directional shadow maps are disabled and every character casts a soft dark
//! circular blob (`Texture/Effect/EX/Yingzi/yingzi01.dds`, 64×64 DXT5 black
//! disc with radial alpha `0..124`) on the ground beneath their feet.
//!
//! We attach a horizontal, double-sided, alpha-blended ground quad as a child
//! entity of each skinned actor at local `y = Y_BIAS` so it inherits the
//! actor's world position and visibility without deforming with bone
//! animation.

use common::store_ext::StoreExt2;
use crosscom::ComRc;
use radiance::comdef::{IEntity, IStaticMeshComponent};
use radiance::components::mesh::{Geometry, StaticMeshComponent, TexCoord};
use radiance::math::Vec3;
use radiance::rendering::{BlendMode, SimpleMaterialDef};
use radiance::scene::CoreEntity;

use super::asset_loader::AssetLoader;

/// Virtual filesystem path to PAL5's shipped soft-disc blob shadow texture.
const SHADOW_TEXTURE_PATH: &str = "/Texture/Effect/EX/Yingzi/yingzi01.dds";

/// Half-width of the shadow quad in actor local space (diameter = 40 units,
/// matching a PAL5 humanoid's footprint in `kuangfengzhai`).
const RADIUS: f32 = 20.0;

/// Small upward bias above `y = 0` to avoid z-fighting with the terrain.
const Y_BIAS: f32 = 1.0;

/// Build a flat soft-disc blob shadow child entity from `yingzi01.dds`.
/// Returns `None` if the texture cannot be loaded so actors still spawn
/// cleanly without shadows.
pub fn build_actor_shadow(asset_loader: &AssetLoader) -> Option<ComRc<IEntity>> {
    let raw = asset_loader.vfs().read_to_end(SHADOW_TEXTURE_PATH).ok()?;
    let image = image::load_from_memory_with_format(&raw, image::ImageFormat::Dds)
        .ok()?
        .to_rgba8();

    let verts = vec![
        Vec3::new(-RADIUS, Y_BIAS, -RADIUS),
        Vec3::new(RADIUS, Y_BIAS, -RADIUS),
        Vec3::new(RADIUS, Y_BIAS, RADIUS),
        Vec3::new(-RADIUS, Y_BIAS, RADIUS),
    ];
    let texcoords = vec![
        TexCoord::new(0.0, 0.0),
        TexCoord::new(1.0, 0.0),
        TexCoord::new(1.0, 1.0),
        TexCoord::new(0.0, 1.0),
    ];
    // Double-sided so the disc renders regardless of face-cull winding.
    let indices: Vec<u32> = vec![0, 1, 2, 0, 2, 3, 0, 2, 1, 0, 3, 2];

    let material = SimpleMaterialDef::create_with_image("pal5_actor_shadow", Some(image))
        .with_blend(BlendMode::AlphaBlend);
    let geometry = Geometry::new(
        &verts,
        None,
        std::slice::from_ref(&texcoords),
        indices,
        material,
    );

    let entity = CoreEntity::create("PAL5_ACTOR_SHADOW".to_string(), true);
    let mesh = StaticMeshComponent::new(
        entity.clone(),
        vec![geometry],
        asset_loader.component_factory(),
    );
    entity.add_component(IStaticMeshComponent::uuid(), ComRc::from_object(mesh));
    Some(entity)
}
