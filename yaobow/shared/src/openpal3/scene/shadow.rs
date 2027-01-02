//! Character blob shared by adventure roles and battle-stage shadows.

use std::path::Path;
use std::rc::Rc;

use crosscom::ComRc;
use mini_fs::{MiniFs, StoreExt};
use radiance::comdef::{IEntity, IEntityExt, IStaticMeshComponent};
use radiance::components::mesh::{Geometry, StaticMeshComponent, TexCoord};
use radiance::math::{Mat44, Vec3};
use radiance::rendering::{
    BlendMode, ComponentFactory, MaterialDef, SimpleMaterialDef, TextureStore,
};
#[cfg(any(vulkan, vitagl, wgpu_web))]
use radiance::rendering::{CullMode, MaterialParams, RenderingComponent, UploadBatchGuard};
use radiance::scene::CoreEntity;

use crate::GameType;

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
    game: GameType,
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

    let material = if game == GameType::PAL3A {
        let texture = TextureStore::get_or_update_straight("pal3a_role_shadow", || Some(image));
        #[cfg(any(vulkan, vitagl, wgpu_web))]
        let program = &crate::openpal3::presentation::PAL3A_SHADOW_PROGRAM;
        #[cfg(not(any(vulkan, vitagl, wgpu_web)))]
        let program = &radiance::rendering::TEXTURED_NO_LIGHT_PROGRAM;
        MaterialDef::builder(program)
            .textures(vec![texture])
            .blend(BlendMode::InverseAlphaBlend)
            .build()
    } else {
        SimpleMaterialDef::create_with_image("role_shadow", Some(image))
            .with_blend(BlendMode::Multiply)
    }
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

/// One Ghost Hunt action 6705. The frame effect replaces the controlled role's
/// blob until it expires, and uses the same quad and inherited role transform.
#[cfg(any(vulkan, vitagl, wgpu_web))]
pub struct Pal3aShadowFrames {
    shadow: ComRc<IEntity>,
    authored: Option<Rc<RenderingComponent>>,
    draws: [Rc<RenderingComponent>; 8],
    frame: usize,
    frame_elapsed: f32,
    remaining: f32,
}

#[cfg(any(vulkan, vitagl, wgpu_web))]
impl Pal3aShadowFrames {
    const DURATION: f32 = 2.5;

    pub(crate) fn start(
        factory: &Rc<dyn ComponentFactory>,
        vfs: &MiniFs,
        basedata_path: &Path,
        role: &ComRc<IEntity>,
    ) -> Option<Self> {
        let shadow = role
            .children()
            .into_iter()
            .find(|child| child.name() == ROLE_SHADOW_ENTITY_NAME)?;
        let authored = shadow.get_rendering_component()?;
        let mesh = shadow.get_component(IStaticMeshComponent::uuid())?;
        let geometries = mesh.inner::<StaticMeshComponent>().get_geometries();
        let quad = geometries.first()?;
        let indices = quad.indices.get(..6)?;
        let frame_dir = basedata_path.join("ui/cg_FrameShadow");
        let first = usize::from(vfs.open(frame_dir.join("0.tga")).is_err());
        let textures = (first..first + 8)
            .map(|index| {
                let path = frame_dir.join(format!("{index}.tga"));
                let image = load_texture(vfs, &path)?;
                Some(TextureStore::get_or_update_straight(
                    &path.to_string_lossy(),
                    || Some(image),
                ))
            })
            .collect::<Option<Vec<_>>>()?;

        let batch = UploadBatchGuard::try_new(factory)
            .map_err(|error| log::warn!("prepare PAL3A shadow effect: {error}"))
            .ok()?;
        let mut draws = Vec::with_capacity(textures.len());
        for texture in textures {
            let material =
                MaterialDef::builder(&crate::openpal3::presentation::PAL3A_SHADOW_PROGRAM)
                    .textures(vec![texture])
                    .blend(BlendMode::AlphaBlend)
                    .cull(CullMode::None)
                    .params(MaterialParams {
                        fog_exempt: true,
                        ..Default::default()
                    })
                    .build();
            let object = factory
                .try_create_render_object(quad.vertices.clone(), indices.to_vec(), &material, false)
                .map_err(|error| log::warn!("prepare PAL3A shadow mesh: {error}"))
                .ok()?;
            draws.push(Rc::new(factory.create_rendering_component(vec![object])));
        }
        let draws: [_; 8] = draws.try_into().ok()?;
        batch
            .finish()
            .map_err(|error| log::warn!("prepare PAL3A shadow effect: {error}"))
            .ok()?;
        shadow.set_rendering_component(Some(draws[0].clone()));
        Some(Self {
            shadow,
            authored: Some(authored),
            draws,
            frame: 0,
            frame_elapsed: 0.,
            remaining: Self::DURATION,
        })
    }

    /// The retail tool-use path refreshes the timer without restarting the atlas clock.
    pub fn refresh(&mut self) -> bool {
        if self.authored.is_none() || !self.owns_current_draw() {
            return false;
        }
        self.remaining = Self::DURATION;
        true
    }

    /// Advance the minigame's simulation clock; false means the blob is restored.
    pub fn update(&mut self, delta_sec: f32) -> bool {
        if self.authored.is_none() {
            return false;
        }
        if !self.owns_current_draw() {
            self.authored = None;
            return false;
        }
        if !delta_sec.is_finite() || delta_sec <= 0. {
            return true;
        }
        self.remaining -= delta_sec;
        if self.remaining <= 0. {
            self.restore();
            return false;
        }
        self.frame_elapsed += delta_sec;
        // Native 0x41d0f6 advances once above the interval and discards overshoot.
        if self.frame_elapsed > 0.1 {
            self.frame_elapsed = 0.;
            self.frame = (self.frame + 1) % self.draws.len();
            self.shadow
                .set_rendering_component(Some(self.draws[self.frame].clone()));
        }
        true
    }

    fn owns_current_draw(&self) -> bool {
        self.shadow
            .get_rendering_component()
            .is_some_and(|current| Rc::ptr_eq(&current, &self.draws[self.frame]))
    }

    fn restore(&mut self) {
        if let Some(authored) = self.authored.take()
            && self.owns_current_draw()
        {
            self.shadow.set_rendering_component(Some(authored));
        }
    }
}

#[cfg(any(vulkan, vitagl, wgpu_web))]
impl Drop for Pal3aShadowFrames {
    fn drop(&mut self) {
        self.restore();
    }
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

    #[cfg(vulkan)]
    #[test]
    #[ignore = "requires PAL3A_ASSET_PATH"]
    fn shipped_ghost_hunt_frames_replace_and_restore_the_player_blob() {
        use super::super::alpha_test_factory;
        use crate::openpal3::asset_manager::AssetManager;

        let assets = AssetManager::new_for_game(
            alpha_test_factory(),
            Rc::new(packfs::init_virtual_fs(
                std::env::var("PAL3A_ASSET_PATH").unwrap(),
                None,
            )),
            GameType::PAL3A,
        );
        let role = CoreEntity::create("player".into(), true);
        let shadow = assets.build_role_shadow().unwrap();
        role.attach(shadow.clone());
        role.load();
        let authored = shadow.get_rendering_component().unwrap();
        let mut frames = assets
            .start_ghost_hunt_shadow(&role)
            .expect("all eight frames");
        let first = shadow.get_rendering_component().unwrap();
        assert!(!Rc::ptr_eq(&first, &authored));
        assert!(frames.update(0.1));
        assert!(Rc::ptr_eq(
            &first,
            &shadow.get_rendering_component().unwrap()
        ));
        // A long tick still advances one frame; seven further ticks wrap to frame zero.
        assert!(frames.update(0.3));
        let second = shadow.get_rendering_component().unwrap();
        assert!(!Rc::ptr_eq(&first, &second));
        assert!(frames.update(0.09));
        assert!(frames.refresh());
        assert!(Rc::ptr_eq(
            &second,
            &shadow.get_rendering_component().unwrap()
        ));
        assert!(frames.update(0.02));
        assert!(!Rc::ptr_eq(
            &second,
            &shadow.get_rendering_component().unwrap()
        ));
        for _ in 0..6 {
            assert!(frames.update(0.11));
        }
        assert!(Rc::ptr_eq(
            &first,
            &shadow.get_rendering_component().unwrap()
        ));
        assert!(frames.update(1.81));
        assert!(!frames.update(0.02));
        assert!(!frames.refresh());
        assert!(Rc::ptr_eq(
            &authored,
            &shadow.get_rendering_component().unwrap()
        ));

        let frames = assets.start_ghost_hunt_shadow(&role).unwrap();
        drop(frames);
        assert!(Rc::ptr_eq(
            &authored,
            &shadow.get_rendering_component().unwrap()
        ));
        role.unload();
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH and PAL3A_ASSET_PATH"]
    fn shipped_world_roles_keep_their_bind_shadow_when_the_clip_changes() {
        use super::super::{RoleController, create_mv3_entity, mechanism_tests::UnusedFactory};
        use crate::openpal3::asset_manager::AssetManager;

        for (game, path, blend) in [
            (GameType::PAL3, "PAL3_ASSET_PATH", BlendMode::Multiply),
            (
                GameType::PAL3A,
                "PAL3A_ASSET_PATH",
                BlendMode::InverseAlphaBlend,
            ),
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
            let mesh = shadow.get_component(IStaticMeshComponent::uuid()).unwrap();
            let geometries = mesh.inner::<StaticMeshComponent>().get_geometries();
            assert_eq!(geometries[0].material.blend(), blend);
            assert_eq!(
                geometries[0].material.depth(),
                radiance::rendering::DepthMode::TestOnly
            );
            let radius = || shadow.transform().borrow().matrix()[0][0] * RADIUS;
            assert!((radius() - expected).abs() < 1e-5, "{path}");
            role.set_active(true);
            role.walk();
            assert_eq!(role.active_animation_name(), "c02");
            assert!((radius() - expected).abs() < 1e-5, "{path}");
        }
    }
}
