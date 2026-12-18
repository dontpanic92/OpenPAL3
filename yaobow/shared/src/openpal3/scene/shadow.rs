//! Character blob shared by adventure roles and battle-stage shadows.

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

/// Reference half-width of the mesh before the role or stage sizes it.
const RADIUS: f32 = 30.0;

/// Small upward bias so the disc renders just above the ground plane and
/// doesn't z-fight with the terrain it sits on.
const Y_BIAS: f32 = 1.0;

/// Native `CCBStageShadow::FillShadowQuad` (`0x512240`) ground clearance (`0.5`).
const BATTLE_Y_BIAS: f32 = 0.5;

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

/// Model bind (PAL3 0x41262c, PAL3A 0x410877) caches 0.4 times the horizontal
/// collision diagonal. The adventure draw caps that value at 24, then scales by 2.5.
pub(super) fn fit_world_role_shadow(shadow: &ComRc<IEntity>, min: Vec3, max: Vec3) {
    let extent_x = max.x - min.x;
    let extent_z = max.z - min.z;
    if !extent_x.is_finite() || !extent_z.is_finite() || extent_x < 0. || extent_z < 0. {
        return;
    }
    let radius = (0.4 * extent_x.hypot(extent_z)).min(24.) * 2.5;
    set_blob_radius(shadow, radius);
}

/// Stage setup (PAL3 0x511fc0, PAL3A 0x505ed6) uses full OBBox widths as inputs.
/// The absent-slot default is not a minimum for an occupied slot.
pub(crate) fn fit_battle_role_shadow(shadow: &ComRc<IEntity>, min: Vec3, max: Vec3) {
    let extent_x = max.x - min.x;
    let extent_z = max.z - min.z;
    if !extent_x.is_finite() || !extent_z.is_finite() || extent_x < 0. || extent_z < 0. {
        return;
    }
    set_blob_radius(shadow, extent_x.min(extent_z));
}

fn set_blob_radius(shadow: &ComRc<IEntity>, radius: f32) {
    let scale = radius / RADIUS;
    let mut matrix = Mat44::new_identity();
    matrix[0][0] = scale;
    matrix[2][2] = scale;
    shadow.transform().borrow_mut().set_matrix(matrix);
}

/// Stage drawing adds only the slot's position to its cached, axis-aligned quad.
pub(crate) fn place_battle_role_shadow(shadow: &ComRc<IEntity>, mut position: Vec3) {
    position.y += BATTLE_Y_BIAS - Y_BIAS;
    shadow.transform().borrow_mut().set_position(&position);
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
    fn battle_shadow_does_not_clamp_small_occupied_slots() {
        let shadow = CoreEntity::create(ROLE_SHADOW_ENTITY_NAME.to_string(), true);
        fit_battle_role_shadow(&shadow, Vec3::new(-0.2, 0., -0.1), Vec3::new(0.2, 1., 0.1));
        place_battle_role_shadow(&shadow, Vec3::new(10., 20., 30.));
        let matrix = *shadow.transform().borrow().matrix();
        assert!((matrix[0][0] * RADIUS - 0.2).abs() < 1e-6);
        assert!((matrix[2][2] * RADIUS - 0.2).abs() < 1e-6);
        assert_eq!(matrix[1][3] + matrix[1][1] * Y_BIAS, 20.5);
    }

    #[test]
    fn world_shadow_uses_the_bound_diagonal_and_caps_large_roles() {
        let shadow = CoreEntity::create(ROLE_SHADOW_ENTITY_NAME.to_string(), true);
        for (extent_x, extent_z, expected) in [(12., 16., 20.), (80., 60., 60.)] {
            fit_world_role_shadow(
                &shadow,
                Vec3::new(0., 0., 0.),
                Vec3::new(extent_x, 100., extent_z),
            );
            let m = *shadow.transform().borrow().matrix();
            assert!((m[0][0] * RADIUS - expected).abs() < 1e-5);
            assert!((m[2][2] * RADIUS - expected).abs() < 1e-5);
            assert_eq!(m[1][1] * Y_BIAS + m[1][3], 1.);
        }
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH and PAL3A_ASSET_PATH"]
    fn shipped_world_roles_keep_their_bind_shadow_when_the_clip_changes() {
        use super::super::{RoleController, create_mv3_entity, mechanism_tests::UnusedFactory};
        use crate::{GameType, openpal3::asset_manager::AssetManager};

        for (game, path) in [
            (GameType::PAL3, "PAL3_ASSET_PATH"),
            (GameType::PAL3A, "PAL3A_ASSET_PATH"),
        ] {
            let assets = Rc::new(AssetManager::new_for_game(
                Rc::new(UnusedFactory),
                Rc::new(packfs::init_virtual_fs(std::env::var(path).unwrap(), None)),
                game,
            ));
            let entity = create_mv3_entity(assets, "101", "c01", "player".into(), true).unwrap();
            let controller = RoleController::get_role_controller(entity.clone()).unwrap();
            let role = controller.inner::<RoleController>();
            let (min, max) = role.collision_bounds().unwrap();
            let expected = (max.x - min.x).hypot(max.z - min.z).min(60.);
            let shadow = entity
                .children()
                .into_iter()
                .find(|child| child.name() == ROLE_SHADOW_ENTITY_NAME)
                .expect("shipped blob texture");
            let radius = || shadow.transform().borrow().matrix()[0][0] * RADIUS;
            assert!((radius() - expected).abs() < 1e-5, "{path}");
            role.set_active(true);
            role.walk();
            assert_eq!(role.active_animation_name(), "c02");
            assert!((radius() - expected).abs() < 1e-5, "{path}");
        }
    }
}
