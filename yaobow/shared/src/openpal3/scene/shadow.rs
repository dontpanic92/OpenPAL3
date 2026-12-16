//! PAL3 character blob shadow.
//!
//! The original game (`roleshadow.cpp` / `shadowquad.gbf` in basedata.cpk)
//! draws a fixed, soft-edged circle (`shadow.tga`) as a flat ground quad
//! under every role rather than computing real lighting. We reproduce that
//! faithful blob: a horizontal, double-sided, alpha-blended quad parented to
//! the role entity at its feet (local y ≈ 0). Because it is a child entity it
//! inherits the role's world transform but does not deform with the MV3
//! animation, and the scene renderer only collects children of a visible
//! parent, so the blob hides automatically when the role is hidden.

use std::path::Path;
use std::rc::Rc;

use crosscom::ComRc;
use mini_fs::{MiniFs, StoreExt};
use radiance::comdef::{IEntity, IEntityExt, IStaticMeshComponent};
use radiance::components::mesh::{Geometry, StaticMeshComponent, TexCoord};
use radiance::math::{Mat44, Vec3};
use radiance::rendering::{BlendMode, ComponentFactory, SimpleMaterialDef};
use radiance::scene::CoreEntity;

/// Entity name of the attached blob shadow child.
pub const ROLE_SHADOW_ENTITY_NAME: &str = "ROLE_SHADOW";

/// Half-width of the shadow quad, in role local space. The blob spans
/// `2 * RADIUS` on each axis; tuned to roughly cover a character footprint.
const RADIUS: f32 = 30.0;

/// Small upward bias so the disc renders just above the ground plane and
/// doesn't z-fight with the terrain it sits on.
const Y_BIAS: f32 = 1.0;

/// Native `CCBStageShadow::FillShadowQuad` (`0x512240`) ground clearance (`0.5`).
const BATTLE_Y_BIAS: f32 = 0.5;

/// Native `CCBStageShadow::Init` (`0x511ffd`) minimum / fallback shadow radius (`0.5`).
const MIN_BATTLE_RADIUS: f32 = 0.5;

/// Build a flat circle blob shadow child entity from `shadow.tga` (or `.dds`). Returns
/// `None` if the texture can't be loaded, so roles still render shadowless.
pub fn build_role_shadow(
    factory: &Rc<dyn ComponentFactory>,
    vfs: &MiniFs,
    basedata_path: &Path,
) -> Option<ComRc<IEntity>> {
    let image = load_texture(vfs, &basedata_path.join("shadow.tga"))
        .or_else(|| load_texture(vfs, &basedata_path.join("shadow.dds")))?;

    let verts = vec![
        Vec3::new(-RADIUS, Y_BIAS, -RADIUS),
        Vec3::new(RADIUS, Y_BIAS, -RADIUS),
        Vec3::new(RADIUS, Y_BIAS, RADIUS),
        Vec3::new(-RADIUS, Y_BIAS, RADIUS),
    ];
    let texcoords: Vec<TexCoord> = vec![
        TexCoord::new(0.0, 0.0),
        TexCoord::new(1.0, 0.0),
        TexCoord::new(1.0, 1.0),
        TexCoord::new(0.0, 1.0),
    ];
    // Double-sided so the disc shows regardless of cull winding / facing.
    let indices: Vec<u32> = vec![0, 1, 2, 0, 2, 3, 0, 2, 1, 0, 3, 2];

    let material = SimpleMaterialDef::create_with_image("role_shadow", Some(image))
        .with_blend(BlendMode::Multiply)
        .make_unique();
    let geometry = Geometry::new(
        &verts,
        None,
        std::slice::from_ref(&texcoords),
        indices,
        material,
    );

    let entity = CoreEntity::create(ROLE_SHADOW_ENTITY_NAME.to_string(), true);
    let mesh = StaticMeshComponent::new(entity.clone(), vec![geometry], factory.clone());
    entity.add_component(IStaticMeshComponent::uuid(), ComRc::from_object(mesh));
    Some(entity)
}

/// Native `CCBStageShadow::Init` (`0x511fc0`) & `FillShadowQuad` (`0x512240`):
/// rescales a role's attached `ROLE_SHADOW` child to match its battle OBBox
/// footprint (`min(obbox_x, obbox_z)`, floored to `0.5`) at `Y = 0.5`.
pub fn fit_battle_role_shadow(entity: &ComRc<IEntity>, min: Vec3, max: Vec3) -> Option<f32> {
    let extent_x = max.x - min.x;
    let extent_z = max.z - min.z;
    if !extent_x.is_finite() || !extent_z.is_finite() {
        return None;
    }
    let radius = extent_x.min(extent_z).max(MIN_BATTLE_RADIUS);
    let shadow = entity
        .children()
        .into_iter()
        .find(|child| child.name() == ROLE_SHADOW_ENTITY_NAME)?;
    let scale = radius / RADIUS;
    let mut matrix = Mat44::new_identity();
    matrix[0][0] = scale;
    matrix[2][2] = scale;
    matrix[1][3] = BATTLE_Y_BIAS - Y_BIAS;
    shadow.transform().borrow_mut().set_matrix(matrix);
    Some(radius)
}

/// Decode a PAL3 `.tga` texture upright (PAL3 textures are bottom-up D3D9).
fn load_texture(vfs: &MiniFs, path: &Path) -> Option<image::RgbaImage> {
    use std::io::Read;
    let mut file = vfs.open(path).ok()?;
    let mut bytes = vec![];
    file.read_to_end(&mut bytes).ok()?;
    let img = image::load_from_memory(&bytes)
        .or_else(|_| image::load_from_memory_with_format(&bytes, image::ImageFormat::Tga))
        .ok()?;
    Some(img.flipv().to_rgba8())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fit_battle_role_shadow_uses_min_obbox_xz_and_battle_y_bias() {
        let actor = CoreEntity::create("actor".to_string(), true);
        let shadow = CoreEntity::create(ROLE_SHADOW_ENTITY_NAME.to_string(), true);
        actor.attach(shadow.clone());

        // Large boss footprint: X=90, Z=60 -> min(90, 60) = 60 -> scale = 2.0
        let radius = fit_battle_role_shadow(
            &actor,
            Vec3::new(-45.0, 0.0, -30.0),
            Vec3::new(45.0, 80.0, 30.0),
        );
        assert_eq!(radius, Some(60.0));
        let m = *shadow.transform().borrow().matrix();
        assert!((m[0][0] - 2.0).abs() < 1e-6);
        assert!((m[1][1] - 1.0).abs() < 1e-6);
        assert!((m[2][2] - 2.0).abs() < 1e-6);
        assert!((m[1][3] - (BATTLE_Y_BIAS - Y_BIAS)).abs() < 1e-6);

        // Tiny footprint floors to native 0.5 minimum.
        let tiny =
            fit_battle_role_shadow(&actor, Vec3::new(-0.1, 0.0, -0.1), Vec3::new(0.1, 1.0, 0.1));
        assert_eq!(tiny, Some(MIN_BATTLE_RADIUS));
        let m2 = *shadow.transform().borrow().matrix();
        assert!((m2[0][0] - (MIN_BATTLE_RADIUS / RADIUS)).abs() < 1e-6);

        // Non-finite bounds return None without panicking.
        assert_eq!(
            fit_battle_role_shadow(
                &actor,
                Vec3::new(f32::NAN, 0.0, 0.0),
                Vec3::new(1.0, 1.0, 1.0)
            ),
            None
        );
    }
}
