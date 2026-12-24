use anyhow::{Context, Result, bail};
use common::store_ext::StoreExt2;
use crosscom::ComRc;
use fileformats::pal3::scene_names::SceneNames;
use ini::Ini;
use mini_fs::StoreExt;
use radiance::{
    comdef::{IEntity, IEntityExt, IScene, ISceneExt, IStaticMeshComponent},
    components::mesh::{Geometry, StaticMeshComponent, TexCoord},
    math::{Mat44, Vec3},
    rendering::{BlendMode, CullMode, DepthMode, SimpleMaterialDef},
    scene::{Camera, CoreEntity, CoreScene},
};
use std::path::Path;

use crate::openpal3::{
    asset_manager::AssetManager,
    loaders::pol::try_create_entity_from_pol_model,
    scene::{
        ROLE_SHADOW_ENTITY_NAME, RoleAnimationRepeatMode, RoleController, fit_battle_role_shadow,
        place_battle_role_shadow, try_create_entity_from_cvd_model,
    },
};

use super::{
    camera::EntryCamera,
    commands::{ActionId, BattleCommands},
    effect_playback::SpellVisualAnchors,
    melee_presentation::MeleePresentation,
    movement::{apply_heading, attack_contact_point, attack_contact_point_with_bonus},
    target_picking::PickRay,
    timeline::{ACTOR_SLOTS, Opening},
};

/// Native PAL3 `0x50a520` (slot 1 `-10`) / PAL3A `0x4fd952` (slot 3 `-10`)
/// reads the active clip's collision OBBox Z extent, not its sphere radius,
/// height, or a yaw-transformed world AABB.
fn contact_radius_for_game(
    game_type: crate::GameType,
    slot: usize,
    min: Vec3,
    max: Vec3,
) -> Result<f32> {
    if slot >= ACTOR_SLOTS
        || [min.x, min.y, min.z, max.x, max.y, max.z]
            .iter()
            .any(|value| !value.is_finite())
        || min.x > max.x
        || min.y > max.y
        || min.z > max.z
    {
        bail!("Invalid battle actor collision bounds");
    }
    let extent = max.z - min.z;
    let penalty = match game_type {
        crate::GameType::PAL3A if slot == 3 => 10.,
        crate::GameType::PAL3 if slot == 1 => 10.,
        _ => 0.,
    };
    let radius = (f64::from(extent) * 0.5 - penalty) as f32;
    if !radius.is_finite() {
        bail!("Invalid battle actor contact radius");
    }
    Ok(radius)
}

#[cfg(test)]
fn contact_radius(slot: usize, min: Vec3, max: Vec3) -> Result<f32> {
    contact_radius_for_game(crate::GameType::PAL3, slot, min, max)
}

pub(super) fn rest_yaw(slot: usize) -> f32 {
    if slot < 5 { 45. } else { -135. }
}

pub(super) fn spawn_yaw(slot: usize, opening: Opening) -> f32 {
    let reversed = (slot < 5 && opening == Opening::EnemiesReady)
        || (slot >= 5 && opening == Opening::PartyReady);
    rest_yaw(slot) + if reversed { 180. } else { 0. }
}

/// Native PAL3 `0x509540` and PAL3A `0x4fc853..0x4fc894` choose fixed battle
/// bodies per party slot, independently of adventure models.
pub(super) fn party_battle_model_for_game(
    game: crate::GameType,
    slot: usize,
) -> Option<&'static str> {
    match game {
        crate::GameType::PAL3 => ["101", "104", "106", "107", "102"].get(slot).copied(),
        crate::GameType::PAL3A => ["101", "102", "103", "104", "105"].get(slot).copied(),
        _ => None,
    }
}

#[cfg(test)]
pub(super) fn party_battle_model(slot: usize) -> Option<&'static str> {
    party_battle_model_for_game(crate::GameType::PAL3, slot)
}

pub struct ArenaConfig {
    mappings: SceneNames,
    positions: [Vec3; ACTOR_SLOTS],
    party_lineup: [f32; 3],
    party_lineup_radius: f32,
    party_lineup_roll: f32,
    enemy_lineup: [f32; 3],
    enemy_lineup_radius: f32,
    enemy_lineup_roll: f32,
}

pub struct ArenaSelection {
    pub name: String,
    /// Water, fire, wind, thunder, earth, indexed like combat stat elements.
    pub element: usize,
}

impl ArenaConfig {
    pub fn load(assets: &AssetManager) -> Result<Self> {
        if !matches!(
            assets.game(),
            crate::GameType::PAL3 | crate::GameType::PAL3A
        ) {
            bail!("Battle arena configuration is only verified for PAL3 and PAL3A");
        }
        Self::parse(
            &assets
                .vfs()
                .read_to_end_from_gbk("/basedata/basedata/datascript/combatScn.txt")
                .map_err(|error| anyhow::anyhow!("{error}"))?,
            &assets
                .vfs()
                .read_to_end_from_gbk("/basedata/basedata/datascript/combat.ini")
                .map_err(|error| anyhow::anyhow!("{error}"))?,
        )
    }

    pub fn parse(mapping: &str, combat: &str) -> Result<Self> {
        let ini = Ini::load_from_str(combat)?;
        let section = ini.section(Some("RolePos")).context("Missing [RolePos]")?;
        let mut positions = [Vec3::new(0., 0., 0.); ACTOR_SLOTS];
        for (index, position) in positions.iter_mut().enumerate() {
            let coordinate = |axis| -> Result<f32> {
                let key = format!("Role{index}-{axis}");
                let value: f32 = section
                    .get(&key)
                    .with_context(|| format!("Missing {key}"))?
                    .split(';')
                    .next()
                    .unwrap()
                    .trim()
                    .parse()
                    .with_context(|| format!("Invalid {key}"))?;
                if !value.is_finite() {
                    bail!("Nonfinite {key}");
                }
                Ok(value)
            };
            // Native 0x511835 initializes Y=0; POL/MV3 coordinates reflect X/Z.
            *position = Vec3::new(-coordinate("x")?, 0., -coordinate("z")?);
        }
        // Native 0x5118e8 swaps formation entries 3 and 4, not actor identities.
        positions.swap(2, 3);
        let lineup = ini
            .section(Some("FiveLineup"))
            .context("Missing [FiveLineup]")?;
        let mut party_lineup = [0.; 3];
        for (axis, key) in ["x", "y", "z"].into_iter().enumerate() {
            let value: f32 = lineup
                .get(key)
                .with_context(|| format!("Missing [FiveLineup] {key}"))?
                .split(';')
                .next()
                .unwrap()
                .trim()
                .parse()
                .with_context(|| format!("Invalid [FiveLineup] {key}"))?;
            if !value.is_finite() {
                bail!("Nonfinite [FiveLineup] {key}");
            }
            // Native 0x5119b0 stores original XYZ without POL/MV3 reflection.
            party_lineup[axis] = value;
        }
        let parse_optional_f32 = |key: &str| -> Result<f32> {
            let Some(raw) = lineup.get(key) else {
                return Ok(0.);
            };
            let value: f32 = raw
                .split(';')
                .next()
                .unwrap()
                .trim()
                .parse()
                .with_context(|| format!("Invalid [FiveLineup] {key}"))?;
            if !value.is_finite() {
                bail!("Nonfinite [FiveLineup] {key}");
            }
            Ok(value)
        };
        let party_lineup_radius = parse_optional_f32("radius")?;
        if party_lineup_radius < 0. {
            bail!("Negative [FiveLineup] radius");
        }
        let party_lineup_roll = parse_optional_f32("roll")?;
        let mut enemy_lineup = [0.; 3];
        let mut enemy_lineup_radius = 0.;
        let mut enemy_lineup_roll = 0.;
        if let Some(enemy_section) = ini.section(Some("EnemyFiveLineup")) {
            let parse_enemy_f32 = |key: &str| -> Result<f32> {
                let Some(raw) = enemy_section.get(key) else {
                    return Ok(0.);
                };
                let value: f32 = raw
                    .split(';')
                    .next()
                    .unwrap()
                    .trim()
                    .parse()
                    .with_context(|| format!("Invalid [EnemyFiveLineup] {key}"))?;
                if !value.is_finite() {
                    bail!("Nonfinite [EnemyFiveLineup] {key}");
                }
                Ok(value)
            };
            enemy_lineup = [
                parse_enemy_f32("x")?,
                parse_enemy_f32("y")?,
                parse_enemy_f32("z")?,
            ];
            enemy_lineup_radius = parse_enemy_f32("radius")?;
            if enemy_lineup_radius < 0. {
                bail!("Negative [EnemyFiveLineup] radius");
            }
            enemy_lineup_roll = parse_enemy_f32("roll")?;
        }
        Ok(Self {
            mappings: SceneNames::parse(mapping),
            positions,
            party_lineup,
            party_lineup_radius,
            party_lineup_roll,
            enemy_lineup,
            enemy_lineup_radius,
            enemy_lineup_roll,
        })
    }

    pub fn visual_anchors(
        &self,
        rest_positions: &[Option<Vec3>; ACTOR_SLOTS],
    ) -> SpellVisualAnchors {
        let enemy = self.positions[10];
        SpellVisualAnchors {
            party_lineup: self.party_lineup,
            enemy_reference: [-enemy.x, enemy.y, -enemy.z],
            actor_rest: rest_positions.map(|pos| pos.map(|p| [-p.x, p.y, -p.z])),
        }
    }

    pub fn select(&self, cpk: &str, block: &str, terrain: u8) -> Result<ArenaSelection> {
        let scene = format!("{cpk}_{block}");
        let name = self
            .mappings
            .lookup(&scene, &terrain.to_string())
            .with_context(|| format!("No battle arena mapping for {scene}/{terrain}"))?
            .trim()
            .to_ascii_lowercase();
        if name.is_empty() || !name.bytes().all(|byte| byte.is_ascii_alphanumeric()) {
            bail!("Invalid battle arena name");
        }
        let element: usize = self
            .mappings
            .lookup("fivemagic", &name)
            .with_context(|| format!("Missing arena element for {name}"))?
            .trim()
            .parse()?;
        if !(1..=5).contains(&element) {
            bail!("Invalid arena element for {name}");
        }
        Ok(ArenaSelection {
            name,
            element: element - 1,
        })
    }

    pub fn rest_positions(
        &self,
        formation: &[Option<u8>; ACTOR_SLOTS],
    ) -> Result<[Option<Vec3>; ACTOR_SLOTS]> {
        let mut positions = [None; ACTOR_SLOTS];
        let party_positions = self.party_positions();
        for (slot, entry) in formation.iter().enumerate() {
            let Some(entry) = entry else { continue };
            if !(1..=6).contains(entry) {
                bail!("Unsupported formation position {entry} for actor {slot}");
            }
            let index = usize::from(*entry) - 1;
            positions[slot] = Some(if slot < 5 {
                party_positions[index]
            } else {
                self.positions[5 + index]
            });
        }
        Ok(positions)
    }

    fn party_positions(&self) -> [Vec3; 6] {
        std::array::from_fn(|index| {
            if index < 5 {
                self.positions[index]
            } else {
                Vec3::new(-self.party_lineup[0], 0., -self.party_lineup[2])
            }
        })
    }
}

/// Native `CBStageScene::LoadPointer` (`PAL3 0x510540`, `PAL3A 0x50455b`) 3D
/// target-picking pointer model shared by both PAL3 and PAL3A.
pub(crate) const TARGET_POINTER_MODEL_PATH: &str =
    "/basedata/basedata/ui/combat/pointer/pointer.cvd";

/// Native `CCBScene::Create` (`PAL3 0x50fffc`/`0x510045`, `PAL3A 0x503ef7`/`0x503f3c`)
/// Five-Element Lineup ground array textures rendered with `gfxscript\additiveblend.gbf`
/// at alpha `0x3c` (`60`) during player command/lineup stages (`PAL3 0x4fc634..0x4fc66e`).
pub(crate) const FIVE_LINEUP_TEXTURE_PATH: &str = "/basedata/basedata/cbScene/fivelineup.tga";
pub(crate) const FIVE_LINEUP_CENTER_TEXTURE_PATH: &str =
    "/basedata/basedata/cbScene/fivelineup_center.tga";
pub(super) const FIVE_LINEUP_STAGE_ALPHA: u8 = 0x3c;

/// Native `CCBScene::UpdateFiveLineup` (`PAL3 0x5107c0..0x510a63`) outer & center
/// ground-quad vertices in OpenPAL3's X/Z-reflected arena coordinates.
pub(crate) fn five_lineup_quad_vertices(
    center: [f32; 3],
    radius: f32,
    roll: f32,
) -> ([Vec3; 4], [Vec3; 4]) {
    let sin = f64::from(roll).sin() as f32;
    let cos = f64::from(roll).cos() as f32;
    let outer_local = [
        [-radius, -radius],
        [radius, -radius],
        [radius, radius],
        [-radius, radius],
    ];
    // Native 0x5108ce..0x510a5d rotates (x, z) by `roll`, adds (center.x, center.z),
    // sets Y=0.5, then OpenPAL3 reflects X/Z to match POL/MV3 arena coordinates.
    let outer = outer_local.map(|[x, z]| {
        let rx = x * cos + z * sin + center[0];
        let rz = z * cos - x * sin + center[2];
        Vec3::new(-rx, 0.5, -rz)
    });
    // Native 0x5107fe..0x510876 builds an unrotated half-radius center quad; lift
    // slightly above the Y=0 arena floor to avoid z-fighting.
    let half = radius * 0.5;
    let center_quad = [
        Vec3::new(-(center[0] - half), 0.55, -(center[2] - half)),
        Vec3::new(-(center[0] + half), 0.55, -(center[2] - half)),
        Vec3::new(-(center[0] + half), 0.55, -(center[2] + half)),
        Vec3::new(-(center[0] - half), 0.55, -(center[2] + half)),
    ];
    (outer, center_quad)
}

fn build_five_lineup_quad(
    assets: &AssetManager,
    texture_path: &str,
    entity_name: &str,
    material_name: &str,
    verts: [Vec3; 4],
) -> Option<(ComRc<IEntity>, ComRc<IStaticMeshComponent>)> {
    use std::io::Read;
    let tga_path = std::path::Path::new(texture_path);
    let dds_path = tga_path.with_extension("dds");
    let mut file = assets
        .vfs()
        .open(&dds_path)
        .or_else(|_| assets.vfs().open(tga_path))
        .ok()?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).ok()?;
    let mut image = image::load_from_memory(&bytes)
        .or_else(|_| image::load_from_memory_with_format(&bytes, image::ImageFormat::Tga))
        .ok()?
        .to_rgba8();
    // Radiance `BlendMode::Additive` uses (ONE, ONE); premultiply RGB by pixel_alpha / 255
    // once at load time, then modulate per-frame intensity via `color_override = [a, a, a, 255]`.
    for px in image.pixels_mut() {
        let scale = f32::from(px[3]) / 255.0;
        px[0] = (f32::from(px[0]) * scale).round().clamp(0.0, 255.0) as u8;
        px[1] = (f32::from(px[1]) * scale).round().clamp(0.0, 255.0) as u8;
        px[2] = (f32::from(px[2]) * scale).round().clamp(0.0, 255.0) as u8;
        px[3] = 255;
    }
    let texcoords = vec![
        TexCoord::new(0.0, 0.0),
        TexCoord::new(1.0, 0.0),
        TexCoord::new(1.0, 1.0),
        TexCoord::new(0.0, 1.0),
    ];
    let indices = vec![0, 1, 2, 0, 2, 3, 0, 2, 1, 0, 3, 2];
    let material = SimpleMaterialDef::create_with_image(material_name, Some(image))
        .with_blend(BlendMode::Additive)
        .with_depth(DepthMode::TestOnly)
        .with_cull(CullMode::None)
        .make_unique();
    let geometry = Geometry::new(
        &verts,
        None,
        std::slice::from_ref(&texcoords),
        indices,
        material,
    );
    let entity = CoreEntity::create(entity_name.to_string(), true);
    let mesh = ComRc::<IStaticMeshComponent>::from_object(StaticMeshComponent::new(
        entity.clone(),
        vec![geometry],
        assets.component_factory(),
    ));
    mesh.inner::<StaticMeshComponent>()
        .set_color_override(Some([
            FIVE_LINEUP_STAGE_ALPHA,
            FIVE_LINEUP_STAGE_ALPHA,
            FIVE_LINEUP_STAGE_ALPHA,
            255,
        ]));
    entity.add_component(
        IStaticMeshComponent::uuid(),
        mesh.query_interface::<radiance::comdef::IComponent>()
            .unwrap(),
    );
    entity.set_visible(false);
    Some((entity, mesh))
}

/// Native `CBStage::Render` (`PAL3 0x4fc4a4..0x4fc57e`, `PAL3A 0x4ed8e3..0x4ed995`
/// and `0x4edac9..0x4edb7b`) world transform for a selected slot's 3D target pointer:
/// `Translate(anchor.x, anchor.y + 6.0 + 5.0 * s, anchor.z) * Scale(1.0, 1.0 + 0.2 * s, 1.0)`
/// where `s = sin(elapsed * 10.0 + slot as f32)`.
pub(crate) fn target_pointer_matrix(anchor: Vec3, slot: usize, elapsed: f32) -> Mat44 {
    let s = (f64::from(elapsed) * 10.0 + slot as f64).sin();
    let mut matrix = Mat44::new_identity();
    matrix[1][1] = (1.0 + 0.2 * s) as f32;
    matrix[0][3] = anchor.x;
    matrix[1][3] = (f64::from(anchor.y) + 6.0 + 5.0 * s) as f32;
    matrix[2][3] = anchor.z;
    matrix
}

// PAL3 0x5120e1..0x512112 and PAL3A 0x505fc2..0x506001.
fn battle_shadow_visible(
    game: crate::GameType,
    slot: usize,
    present: bool,
    model_visible: bool,
    hp: i32,
    alpha: f32,
) -> bool {
    present
        && (game != crate::GameType::PAL3A || alpha >= 0.5)
        && (model_visible || (slot < 5 && hp > 0))
}

pub struct BattleArena {
    pub scene: ComRc<IScene>,
    pub selection: ArenaSelection,
    pub rest_positions: [Option<Vec3>; ACTOR_SLOTS],
    game_type: crate::GameType,
    party_positions: [Vec3; 6],
    enemy_positions: [Vec3; 6],
    visual_anchors: SpellVisualAnchors,
    action_clips: super::action_clips::CombatActionClips,
    actors: [Option<ComRc<IEntity>>; ACTOR_SLOTS],
    shadows: [Option<ComRc<IEntity>>; ACTOR_SLOTS],
    target_pointers: [Option<ComRc<IEntity>>; ACTOR_SLOTS],
    five_lineup_quads: [Option<(ComRc<IEntity>, ComRc<IStaticMeshComponent>)>; 2],
    enemy_five_lineup_quad: Option<(ComRc<IEntity>, ComRc<IStaticMeshComponent>)>,
}

impl BattleArena {
    #[cfg(test)]
    pub(super) fn empty_for_test() -> Self {
        let scene = CoreScene::create();
        scene.set_active(false);
        Self {
            scene,
            selection: ArenaSelection {
                name: "test".to_string(),
                element: 0,
            },
            rest_positions: [None; ACTOR_SLOTS],
            game_type: crate::GameType::PAL3,
            party_positions: [Vec3::new(0., 0., 0.); 6],
            enemy_positions: [Vec3::new(0., 0., 0.); 6],
            visual_anchors: SpellVisualAnchors {
                party_lineup: [0.; 3],
                enemy_reference: [0.; 3],
                actor_rest: [None; ACTOR_SLOTS],
            },
            action_clips: super::action_clips::CombatActionClips::for_game(crate::GameType::PAL3),
            actors: std::array::from_fn(|_| None),
            shadows: std::array::from_fn(|_| None),
            target_pointers: std::array::from_fn(|_| None),
            five_lineup_quads: [None, None],
            enemy_five_lineup_quad: None,
        }
    }

    pub fn load_ordinary_entry(
        assets: &AssetManager,
        config: &ArenaConfig,
        selection: ArenaSelection,
        formation: &[Option<u8>; ACTOR_SLOTS],
        aspect: f32,
    ) -> Result<(Self, EntryCamera)> {
        let entry = EntryCamera::load(assets)?;
        let camera = entry.initial_camera(aspect)?;
        Ok((
            Self::load(assets, config, selection, formation, camera)?,
            entry,
        ))
    }

    /// The host supplies its camera; selecting the native entry camera is a
    /// separate lifecycle decision, not a guessed default of this loader.
    pub fn load(
        assets: &AssetManager,
        config: &ArenaConfig,
        selection: ArenaSelection,
        formation: &[Option<u8>; ACTOR_SLOTS],
        camera: Camera,
    ) -> Result<Self> {
        if !matches!(
            assets.game(),
            crate::GameType::PAL3 | crate::GameType::PAL3A
        ) {
            bail!("Battle arenas are only verified for PAL3 and PAL3A");
        }
        if selection.name.is_empty()
            || !selection
                .name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric())
            || selection.element >= 5
        {
            bail!("Invalid battle arena selection");
        }
        let rest_positions = config.rest_positions(formation)?;
        let visual_anchors = config.visual_anchors(&rest_positions);
        let path = format!("/basedata/basedata/cbScene/{0}/{0}.pol", selection.name,);
        let ground = try_create_entity_from_pol_model(
            &assets.component_factory(),
            assets.vfs(),
            &path,
            "battle-ground".into(),
            true,
        )
        .with_context(|| format!("Loading battle arena {}", selection.name))?;
        let scene = CoreScene::create();
        scene
            .inner::<CoreScene>()
            .set_scene_preparer(std::rc::Rc::new(
                crate::openpal3::presentation::Pal3ScenePreparer,
            ));
        // Native arena construction loads the light table alongside the POL.
        scene.set_lighting(assets.load_battle_lighting(Path::new(&path)));
        *scene.camera_mut() = camera;
        scene.set_active(false);
        scene.add_entity(ground);
        let party_positions = config.party_positions();
        let enemy_positions = [
            config.positions[5],
            config.positions[6],
            config.positions[7],
            config.positions[8],
            config.positions[9],
            config.positions[10],
        ];
        let target_pointers = std::array::from_fn(|slot| {
            let entity = try_create_entity_from_cvd_model(
                assets.component_factory(),
                assets.vfs(),
                TARGET_POINTER_MODEL_PATH,
                format!("battle-target-pointer-{slot}"),
                true,
            )
            .ok()?;
            entity.set_visible(false);
            scene.add_entity(entity.clone());
            Some(entity)
        });
        let five_lineup_quads = if config.party_lineup_radius > 0.0 {
            let (outer_verts, center_verts) = five_lineup_quad_vertices(
                config.party_lineup,
                config.party_lineup_radius,
                config.party_lineup_roll,
            );
            let outer = build_five_lineup_quad(
                assets,
                FIVE_LINEUP_TEXTURE_PATH,
                "battle-five-lineup",
                "battle_five_lineup",
                outer_verts,
            );
            let center = build_five_lineup_quad(
                assets,
                FIVE_LINEUP_CENTER_TEXTURE_PATH,
                "battle-five-lineup-center",
                "battle_five_lineup_center",
                center_verts,
            );
            for (entity, _) in [&outer, &center].into_iter().flatten() {
                scene.add_entity(entity.clone());
            }
            [outer, center]
        } else {
            [None, None]
        };
        // Native `RenderEnemyFiveLineup` (`PAL3 0x5110b0`) renders only the outer
        // `fivelineup` quad (no center quad) at `[EnemyFiveLineup]`.
        let enemy_five_lineup_quad = if config.enemy_lineup_radius > 0.0 {
            let (outer_verts, _) = five_lineup_quad_vertices(
                config.enemy_lineup,
                config.enemy_lineup_radius,
                config.enemy_lineup_roll,
            );
            let outer = build_five_lineup_quad(
                assets,
                FIVE_LINEUP_TEXTURE_PATH,
                "battle-enemy-five-lineup",
                "battle_enemy_five_lineup",
                outer_verts,
            );
            if let Some((entity, _)) = &outer {
                scene.add_entity(entity.clone());
            }
            outer
        } else {
            None
        };
        Ok(Self {
            scene,
            selection,
            rest_positions,
            game_type: assets.game(),
            party_positions,
            enemy_positions,
            visual_anchors,
            action_clips: super::action_clips::CombatActionClips::for_game(assets.game()),
            actors: std::array::from_fn(|_| None),
            shadows: std::array::from_fn(|_| None),
            target_pointers,
            five_lineup_quads,
            enemy_five_lineup_quad,
        })
    }

    /// Modulates and shows/hides the native party Five-Element Lineup ground array
    /// (`fivelineup` + `fivelineup_center`, `PAL3 0x511030`).
    pub(super) fn set_five_lineup_alpha(&self, alpha: u8) {
        let visible = alpha > 0;
        for (quad, mesh) in self.five_lineup_quads.iter().flatten() {
            if visible {
                mesh.inner::<StaticMeshComponent>()
                    .set_color_override(Some([alpha, alpha, alpha, 255]));
            }
            if quad.visible() != visible {
                quad.set_visible(visible);
            }
        }
    }

    /// Modulates and shows/hides the native enemy Five-Element Lineup ground array
    /// (`fivelineup` outer quad only, `PAL3 0x5110b0`).
    pub(super) fn set_enemy_five_lineup_alpha(&self, alpha: u8) {
        let Some((quad, mesh)) = &self.enemy_five_lineup_quad else {
            return;
        };
        let visible = alpha > 0;
        if visible {
            mesh.inner::<StaticMeshComponent>()
                .set_color_override(Some([alpha, alpha, alpha, 255]));
        }
        if quad.visible() != visible {
            quad.set_visible(visible);
        }
    }

    #[cfg(test)]
    pub(crate) fn five_lineup_quads(&self) -> [Option<ComRc<IEntity>>; 2] {
        [
            self.five_lineup_quads[0].as_ref().map(|(e, _)| e.clone()),
            self.five_lineup_quads[1].as_ref().map(|(e, _)| e.clone()),
        ]
    }

    #[cfg(test)]
    pub(crate) fn enemy_five_lineup_quad(&self) -> Option<ComRc<IEntity>> {
        self.enemy_five_lineup_quad.as_ref().map(|(e, _)| e.clone())
    }

    /// Shows or hides the native 3D target-picking pointer (`pointer.cvd`) for `slot`.
    pub(super) fn set_target_pointer(&self, slot: usize, active: Option<(Vec3, f32)>) {
        let Some(pointer) = self.target_pointers.get(slot).and_then(Option::as_ref) else {
            return;
        };
        if let Some((anchor, elapsed)) = active
            && anchor.x.is_finite()
            && anchor.y.is_finite()
            && anchor.z.is_finite()
            && elapsed.is_finite()
        {
            pointer
                .transform()
                .borrow_mut()
                .set_matrix(target_pointer_matrix(anchor, slot, elapsed));
            if !pointer.visible() {
                pointer.set_visible(true);
            }
        } else if pointer.visible() {
            pointer.set_visible(false);
        }
    }

    #[cfg(test)]
    pub(crate) fn target_pointer(&self, slot: usize) -> Option<ComRc<IEntity>> {
        self.target_pointers.get(slot).and_then(Clone::clone)
    }

    pub fn visual_anchors(&self) -> &SpellVisualAnchors {
        &self.visual_anchors
    }

    /// Immediately applies formation changes made by combat effects.
    pub fn sync_party_formations(&mut self, battle: &super::battle::BattleState) {
        let positions = self.update_party_formation_rest(battle);
        for (slot, pos) in positions.into_iter().enumerate() {
            if let (Some(pos), Some(entity)) = (pos, &self.actors[slot]) {
                entity.transform().borrow_mut().set_position(&pos);
            }
        }
    }

    pub(super) fn update_party_formation_rest(
        &mut self,
        battle: &super::battle::BattleState,
    ) -> [Option<Vec3>; 5] {
        let mut positions = [None; 5];
        for (slot, destination) in positions.iter_mut().enumerate() {
            let Some(actor) = battle.actor(slot) else {
                continue;
            };
            if !(1..=6).contains(&actor.formation) {
                continue;
            }
            let pos = self.party_positions[(actor.formation - 1) as usize];
            self.rest_positions[slot] = Some(pos);
            self.visual_anchors.actor_rest[slot] = Some([-pos.x, pos.y, -pos.z]);
            *destination = Some(pos);
        }
        positions
    }

    /// Native `0x4ff3d0` (Combined Action stage setup):
    /// - Snaps every living party member (`0..5`) to its formation coordinate and rest yaw.
    /// - For single-enemy Combined Actions (`target_mode == 2`) targeting an enemy slot other
    ///   than center slot `10`, hides slot `10` (if valid and visible) and moves `target` to
    ///   slot `10`'s center init position (`enemy_positions[5]`).
    /// Returns `true` if slot `10` was hidden and must be restored on completion.
    pub(super) fn apply_combined_action_layout(
        &mut self,
        battle: &super::battle::BattleState,
        target_mode: u8,
        primary_target: Option<usize>,
    ) -> bool {
        for slot in 0..5 {
            let Some(actor) = battle.actor(slot) else {
                continue;
            };
            if !actor.vitals.enabled
                || actor.vitals.removed
                || actor.vitals.current.hp <= 0
                || !(1..=6).contains(&actor.formation)
            {
                continue;
            }
            let pos = self.party_positions[(actor.formation - 1) as usize];
            if let Some(entity) = &self.actors[slot] {
                let transform = entity.transform();
                let mut transform = transform.borrow_mut();
                transform.clear_rotation().set_position(&pos);
                apply_heading(&mut transform, rest_yaw(slot));
            }
        }
        let mut hid_slot10 = false;
        if target_mode == 2
            && let Some(target) = primary_target
            && (5..ACTOR_SLOTS).contains(&target)
            && target != 10
        {
            let center = self.enemy_positions[5];
            if let Some(slot10_actor) = battle.actor(10)
                && slot10_actor.vitals.enabled
                && !slot10_actor.vitals.removed
                && let Some(slot10_entity) = &self.actors[10]
            {
                slot10_entity.transform().borrow_mut().set_position(&center);
                slot10_entity.set_visible(false);
                hid_slot10 = true;
            }
            if let Some(target_entity) = &self.actors[target] {
                target_entity.transform().borrow_mut().set_position(&center);
            }
        }
        hid_slot10
    }

    /// Native `0x4ff740` (Combined Action stage restore):
    /// - Restores every valid, non-removed actor (`0..11`) to its rest position and rest yaw.
    /// - Unhides slot `10` if it was hidden during single-enemy target relocation.
    pub(super) fn restore_combined_action_layout(
        &mut self,
        battle: &super::battle::BattleState,
        unhide_slot10: bool,
    ) {
        for slot in 0..ACTOR_SLOTS {
            let Some(actor) = battle.actor(slot) else {
                continue;
            };
            if !actor.vitals.enabled || actor.vitals.removed {
                continue;
            }
            if let (Some(pos), Some(entity)) = (self.rest_positions[slot], &self.actors[slot]) {
                let transform = entity.transform();
                let mut transform = transform.borrow_mut();
                transform.clear_rotation().set_position(&pos);
                apply_heading(&mut transform, rest_yaw(slot));
            }
        }
        if unhide_slot10
            && let Some(slot10_actor) = battle.actor(10)
            && slot10_actor.vitals.enabled
            && !slot10_actor.vitals.removed
            && let Some(slot10_entity) = &self.actors[10]
        {
            slot10_entity.set_visible(true);
        }
    }

    #[cfg(test)]
    pub(crate) fn center_enemy_position(&self) -> Vec3 {
        self.enemy_positions[5]
    }

    /// Install a role without applying the encounter's initial surprise pose.
    pub fn add_actor(&mut self, slot: usize, entity: ComRc<IEntity>) -> Result<()> {
        self.add_actor_with_opening(slot, entity, Opening::Normal)
    }

    pub(super) fn add_actor_with_opening(
        &mut self,
        slot: usize,
        entity: ComRc<IEntity>,
        opening: Opening,
    ) -> Result<()> {
        let position = self
            .rest_positions
            .get(slot)
            .copied()
            .flatten()
            .with_context(|| format!("No formation position for actor {slot}"))?;
        if self.actors[slot].is_some() {
            bail!("Actor {slot} already installed");
        }
        let controller = RoleController::get_role_controller(entity.clone())
            .context("Missing battle role controller")?;
        let role = controller.inner::<RoleController>();
        let clip = if slot < 5 {
            self.action_clips.pre_attack
        } else {
            "z1"
        };
        if !role.prepare_anim(clip) {
            bail!("Missing battle rest animation {clip}");
        }
        let (min, max) = role
            .animation_bounds(clip)
            .context("Missing battle rest collision bounds")?;
        contact_radius_for_game(self.game_type, slot, min, max)?;
        // Native `0x509903..0x509950` reverses the current yaw, not the saved rest yaw.
        role.set_auto_play_idle(false);
        role.set_active(true);
        role.play_anim(clip, RoleAnimationRepeatMode::Loop);
        let transform = entity.transform();
        let mut transform = transform.borrow_mut();
        transform.clear_rotation().set_position(&position);
        apply_heading(&mut transform, spawn_yaw(slot, opening));
        drop(transform);
        self.install_actor_shadow(slot, &entity, Some((min, max)));
        self.scene.add_entity(entity.clone());
        self.actors[slot] = Some(entity);
        Ok(())
    }

    /// Native `0x4f8f14..0x4f8f34`: installs a summoned enemy into an empty or
    /// previously defeated enemy slot (`5..=10`), hiding any superseded entity.
    pub fn replace_enemy_actor(&mut self, slot: usize, entity: ComRc<IEntity>) -> Result<Vec3> {
        if !(5..ACTOR_SLOTS).contains(&slot) {
            bail!("Invalid summoned enemy slot {slot}");
        }
        let position = self.enemy_positions[slot - 5];
        self.rest_positions[slot] = Some(position);
        if let Some(old) = self.actors[slot].take() {
            old.set_visible(false);
        }
        self.add_actor(slot, entity)?;
        Ok(position)
    }

    /// Native PAL3A `0x4f3463` / `0x4f34db`: swaps a party slot's (`0..5`) 3D MV3 entity
    /// in place (e.g. Wang Pengxu `"103"` <-> `"106"`), preserving its current transform.
    pub fn replace_party_actor(&mut self, slot: usize, entity: ComRc<IEntity>) -> Result<()> {
        if slot >= 5 {
            bail!("Invalid party transform slot {slot}");
        }
        let preserved = self.actors[slot]
            .as_ref()
            .map(|old| *old.transform().borrow().matrix());
        if let Some(old) = self.actors[slot].take() {
            old.set_visible(false);
        }
        if let Some(matrix) = preserved {
            let bounds =
                RoleController::get_role_controller(entity.clone()).and_then(|controller| {
                    let role = controller.inner::<RoleController>();
                    role.prepare_anim(self.action_clips.pre_attack)
                        .then(|| role.animation_bounds(self.action_clips.pre_attack))
                        .flatten()
                });
            entity.transform().borrow_mut().set_matrix(matrix);
            self.install_actor_shadow(slot, &entity, bounds);
            self.scene.add_entity(entity.clone());
            self.actors[slot] = Some(entity);
        } else {
            self.add_actor(slot, entity)?;
        }
        Ok(())
    }

    fn install_actor_shadow(
        &mut self,
        slot: usize,
        actor: &ComRc<IEntity>,
        bounds: Option<(Vec3, Vec3)>,
    ) {
        let child = actor
            .inner::<CoreEntity>()
            .detach_first(ROLE_SHADOW_ENTITY_NAME);
        if self.shadows[slot].is_none()
            && let Some(child) = child
        {
            self.scene.add_entity(child.clone());
            self.shadows[slot] = Some(child);
        }
        if let Some(shadow) = &self.shadows[slot] {
            if let Some((min, max)) = bounds {
                fit_battle_role_shadow(shadow, min, max);
            }
            place_battle_role_shadow(shadow, actor.transform().borrow().position());
            shadow.set_visible(actor.visible());
        }
    }

    pub(super) fn sync_actor_shadows(&self, battle: &super::battle::BattleState) {
        for (slot, shadow) in self.shadows.iter().enumerate() {
            let Some(shadow) = shadow else { continue };
            let visible = self.actors[slot]
                .as_ref()
                .zip(battle.actor(slot))
                .is_some_and(|(entity, actor)| {
                    let alpha = if self.game_type == crate::GameType::PAL3A {
                        RoleController::get_role_controller(entity.clone())
                            .and_then(|ctl| ctl.inner::<RoleController>().model_alpha())
                            .unwrap_or(1.)
                    } else {
                        1.
                    };
                    let visible = battle_shadow_visible(
                        self.game_type,
                        slot,
                        actor.vitals.enabled && !actor.vitals.removed,
                        entity.visible(),
                        actor.vitals.current.hp,
                        alpha,
                    );
                    if visible {
                        place_battle_role_shadow(shadow, entity.transform().borrow().position());
                    }
                    visible
                });
            shadow.set_visible(visible);
        }
    }

    pub fn actor(&self, slot: usize) -> Option<ComRc<IEntity>> {
        self.actors.get(slot)?.clone()
    }

    pub(super) fn target_hits(&self, size: [f32; 2], mouse: [f32; 2]) -> [bool; ACTOR_SLOTS] {
        let Some(ray) = PickRay::from_screen(&self.scene.camera(), size, mouse) else {
            return [false; ACTOR_SLOTS];
        };
        std::array::from_fn(|slot| {
            let Some(entity) = self.actor(slot) else {
                return false;
            };
            let Some(controller) = RoleController::get_role_controller(entity.clone()) else {
                return false;
            };
            let Some((min, max)) = controller.inner::<RoleController>().collision_bounds() else {
                return false;
            };
            ray.hits_actor(min, max, entity.transform().borrow().matrix())
        })
    }

    pub fn actor_contact_radius(&self, slot: usize) -> Result<f32> {
        let entity = self.actor(slot).context("Missing battle actor")?;
        let controller = RoleController::get_role_controller(entity)
            .context("Missing battle role controller")?;
        let (min, max) = controller
            .inner::<RoleController>()
            .collision_bounds()
            .context("Missing battle actor collision bounds")?;
        contact_radius_for_game(self.game_type, slot, min, max)
    }

    pub(super) fn label_anchor(&self, slot: usize, role: Option<u32>) -> Option<Vec3> {
        if slot >= 5 && !self.actor_at_rest(slot).ok()? {
            return None;
        }
        let entity = self.actor(slot)?;
        let controller = RoleController::get_role_controller(entity.clone())?;
        let (min, max) = controller.inner::<RoleController>().collision_bounds()?;
        super::target_label::anchor(min, max, entity.transform().borrow().matrix(), role)
    }

    /// Native 0x50a700 compares the current XYZ distance with 13, inclusively.
    pub fn actor_at_rest(&self, slot: usize) -> Result<bool> {
        let position = self
            .actor(slot)
            .context("Missing battle actor")?
            .transform()
            .borrow()
            .position();
        let rest = self
            .rest_positions
            .get(slot)
            .copied()
            .flatten()
            .context("Missing battle rest position")?;
        let delta = Vec3::sub(&position, &rest);
        if ![delta.x, delta.y, delta.z].into_iter().all(f32::is_finite) {
            bail!("Invalid battle actor position");
        }
        Ok(
            (f64::from(delta.x).powi(2) + f64::from(delta.y).powi(2) + f64::from(delta.z).powi(2))
                .sqrt()
                <= 13.,
        )
    }

    pub fn start_melee(
        &self,
        commands: &mut BattleCommands,
        id: ActionId,
    ) -> Result<MeleePresentation> {
        self.start_melee_with_tasks(commands, id, super::actor_tasks::ActorTaskQueue::default())
    }

    pub(super) fn start_melee_with_tasks(
        &self,
        commands: &mut BattleCommands,
        id: ActionId,
        tasks: super::actor_tasks::ActorTaskQueue<super::melee_presentation::Phase>,
    ) -> Result<MeleePresentation> {
        self.start_melee_with_tasks_and_owner(commands, id, id.task_owner(), tasks)
    }

    pub(super) fn start_melee_with_tasks_and_owner(
        &self,
        commands: &mut BattleCommands,
        id: ActionId,
        owner: u64,
        tasks: super::actor_tasks::ActorTaskQueue<super::melee_presentation::Phase>,
    ) -> Result<MeleePresentation> {
        let (source, target) = commands
            .melee_presentation_slots(id)
            .map_err(|error| anyhow::anyhow!("Invalid melee command: {error:?}"))?;
        let result = (|| {
            let entity = self.actor(source).context("Missing melee source")?;
            let contact = if tasks.is_idle() {
                self.melee_contact(commands.battle(), source, target)?
            } else {
                entity.transform().borrow().position()
            };
            MeleePresentation::start_with_tasks_and_owner(
                commands,
                id,
                owner,
                entity,
                contact,
                self.rest_positions[source].context("Missing source rest position")?,
                rest_yaw(source),
                tasks,
            )
        })();
        if result.is_err() {
            let _ = commands.cancel(id);
        }
        result
    }

    pub(super) fn melee_contact(
        &self,
        battle: &super::battle::BattleState,
        source: usize,
        target: usize,
    ) -> Result<Vec3> {
        let actor = battle.actor(source).context("Missing melee actor")?;
        resolve_melee_contact_point(
            self.game_type,
            source,
            actor.role_id,
            actor.transformed,
            actor.weapon_subtype,
            self.actor(source)
                .context("Missing melee source")?
                .transform()
                .borrow()
                .position(),
            self.rest_positions[target].context("Missing target rest position")?,
            self.actor_contact_radius(source)?,
            self.actor_contact_radius(target)?,
        )
    }
}

/// Pure single-target melee stand-point solver matching native PAL3 `0x503020`
/// and PAL3A `0x4f6373..0x4f6499`.
#[allow(clippy::too_many_arguments)]
fn resolve_melee_contact_point(
    game_type: crate::GameType,
    source: usize,
    role_id: Option<u32>,
    transformed: bool,
    weapon_subtype: u8,
    source_pos: Vec3,
    target_rest: Vec3,
    source_radius: f32,
    target_radius: f32,
) -> Result<Vec3> {
    if game_type == crate::GameType::PAL3A {
        if source == 0 && transformed {
            return attack_contact_point_with_bonus(
                source_pos,
                target_rest,
                source_radius,
                target_radius,
                56.0,
                false,
            );
        }
        if source < 5 && matches!(weapon_subtype, 2 | 10) {
            if ![
                source_pos.x,
                source_pos.y,
                source_pos.z,
                target_rest.x,
                target_rest.y,
                target_rest.z,
                source_radius,
                target_radius,
            ]
            .iter()
            .all(|v| v.is_finite())
            {
                bail!("Invalid attack contact geometry");
            }
            return Ok(target_rest);
        }
        let extra = match (source, weapon_subtype) {
            (1, 4) => 80.0,
            (4, 9) => 42.0,
            _ => 0.0,
        };
        return attack_contact_point_with_bonus(
            source_pos,
            target_rest,
            source_radius,
            target_radius,
            extra,
            false,
        );
    }
    attack_contact_point(
        source_pos,
        target_rest,
        source_radius,
        target_radius,
        matches!(role_id, Some(7364 | 7381)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn battle_shadow_follows_the_slot_without_inheriting_the_model_pose() {
        use crate::openpal3::combat::{
            battle::{BattleState, PhysicalActor},
            timeline::Opening,
        };
        use crate::openpal3::states::stats::{Attributes, Resources};

        let mut arena = BattleArena::empty_for_test();
        let actor = CoreEntity::create("actor".into(), true);
        let shadow = CoreEntity::create(ROLE_SHADOW_ENTITY_NAME.into(), true);
        actor.attach(shadow.clone());
        arena.install_actor_shadow(
            5,
            &actor,
            Some((Vec3::new(-45., 0., -30.), Vec3::new(45., 80., 30.))),
        );
        arena.scene.add_entity(actor.clone());
        arena.actors[5] = Some(actor.clone());
        assert!(actor.children().is_empty());
        arena.scene.set_active(true);
        actor
            .transform()
            .borrow_mut()
            .rotate_axis_angle(&Vec3::new(1., 0., 0.), 1.)
            .scale_local(&Vec3::new(3., 2., 4.))
            .set_position(&Vec3::new(10., 20., 30.));
        let battle = BattleState::new(
            std::array::from_fn(|slot| {
                (slot == 5).then(|| {
                    PhysicalActor::new(
                        1,
                        Attributes {
                            hp: 100,
                            ..Default::default()
                        },
                        Resources {
                            hp: 100,
                            ..Default::default()
                        },
                    )
                })
            }),
            Opening::Normal,
            0,
            0,
        );
        arena.sync_actor_shadows(&battle);
        arena.scene.update(0.);
        assert!(shadow.visible());
        assert_eq!(
            shadow.world_transform().matrix().floats(),
            &[
                [2., 0., 0., 10.],
                [0., 1., 0., 19.5],
                [0., 0., 2., 30.],
                [0., 0., 0., 1.],
            ]
        );
        actor.set_visible(false);
        arena.sync_actor_shadows(&battle);
        assert!(
            !shadow.visible(),
            "hidden enemies do not cast a stage shadow"
        );
    }

    #[test]
    fn battle_shadow_admission_uses_party_hp_and_pal3a_alpha() {
        use crate::GameType::{PAL3, PAL3A};

        assert!(battle_shadow_visible(PAL3, 0, true, false, 1, 0.1));
        assert!(!battle_shadow_visible(PAL3, 0, true, false, 0, 1.));
        assert!(!battle_shadow_visible(PAL3, 5, false, true, 1, 1.));
        assert!(battle_shadow_visible(PAL3A, 5, true, true, 1, 0.5));
        assert!(!battle_shadow_visible(PAL3A, 5, true, true, 1, 0.49));
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH and PAL3A_ASSET_PATH"]
    fn shipped_battle_roles_install_the_blob_as_a_stage_entity() {
        use crate::openpal3::scene::{create_mv3_entity, mechanism_tests::UnusedFactory};
        use std::rc::Rc;

        for (game, path, blend) in [
            (
                crate::GameType::PAL3,
                "PAL3_ASSET_PATH",
                BlendMode::Multiply,
            ),
            (
                crate::GameType::PAL3A,
                "PAL3A_ASSET_PATH",
                BlendMode::InverseAlphaBlend,
            ),
        ] {
            let assets = Rc::new(AssetManager::new_for_game(
                Rc::new(UnusedFactory),
                Rc::new(packfs::init_virtual_fs(std::env::var(path).unwrap(), None)),
                game,
            ));
            let mut arena = BattleArena::empty_for_test();
            arena.action_clips = super::super::action_clips::CombatActionClips::for_game(game);
            arena.game_type = game;
            arena.rest_positions[0] = Some(Vec3::new(10., 0., 20.));
            let actor = create_mv3_entity(assets, "101", "z1", "party".into(), true).unwrap();
            arena.add_actor(0, actor.clone()).unwrap();

            let shadow = arena.shadows[0].as_ref().expect("shipped shadow texture");
            let mesh = shadow.get_component(IStaticMeshComponent::uuid()).unwrap();
            let geometries = mesh.inner::<StaticMeshComponent>().get_geometries();
            assert_eq!(geometries[0].material.blend(), blend);
            assert!(
                arena
                    .scene
                    .entities()
                    .iter()
                    .any(|e| std::ptr::eq(&**e, &**shadow))
            );
            assert!(
                !actor
                    .children()
                    .iter()
                    .any(|e| e.name() == ROLE_SHADOW_ENTITY_NAME)
            );
            assert!(shadow.visible());
        }
    }

    #[test]
    fn party_battle_models_match_native_pal3_and_pal3a() {
        assert_eq!(
            (0..6)
                .map(|slot| party_battle_model_for_game(crate::GameType::PAL3, slot))
                .collect::<Vec<_>>(),
            vec![
                Some("101"),
                Some("104"),
                Some("106"),
                Some("107"),
                Some("102"),
                None,
            ]
        );
        assert_eq!(
            (0..6)
                .map(|slot| party_battle_model_for_game(crate::GameType::PAL3A, slot))
                .collect::<Vec<_>>(),
            vec![
                Some("101"),
                Some("102"),
                Some("103"),
                Some("104"),
                Some("105"),
                None,
            ]
        );
    }

    #[test]
    #[ignore = "requires PAL3_PARTY_BODY_ORACLE from the local original executable"]
    fn party_battle_bodies_match_native_construction() {
        let path = std::env::var("PAL3_PARTY_BODY_ORACLE").unwrap();
        let oracle: serde_json::Value =
            serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        for case in oracle["cases"].as_array().unwrap() {
            let slot = case["slot"].as_i64().unwrap();
            let expected = case["loads"][0]["model"].as_str();
            assert_eq!(party_battle_model(slot as usize), expected, "{case}");
        }
    }

    fn combat() -> String {
        let mut text = "[RolePos]\n".to_owned();
        for index in 0..ACTOR_SLOTS {
            text += &format!(
                "Role{index}-x={}\nRole{index}-z=-{} ; ignored\n",
                index + 1,
                index + 1
            );
        }
        text += "[FiveLineup]\nx=10 ; comment\ny=20\nz=-30\n";
        text
    }

    #[test]
    fn arena_selection_uses_terrain_then_default_and_validates_references() {
        let config = ArenaConfig::parse(
            "BEGIN,fivemagic\nz22 $3&\nz01 $5&\nEND\n\
             BEGIN,Q01_X\ndefault $z22&\n2 $z01&\nEND\n",
            &combat(),
        )
        .unwrap();
        let selected = config.select("q01", "x", 2).unwrap();
        assert_eq!((selected.name.as_str(), selected.element), ("z01", 4));
        let selected = config.select("Q01", "X", 99).unwrap();
        assert_eq!((selected.name.as_str(), selected.element), ("z22", 2));
        assert!(config.select("unknown", "x", 2).is_err());
        for value in ["../z22", "missing"] {
            let invalid =
                ArenaConfig::parse(&format!("BEGIN,q01_x\ndefault ${value}&\nEND"), &combat())
                    .unwrap();
            assert!(invalid.select("q01", "x", 0).is_err());
        }
    }

    #[test]
    fn five_lineup_quad_geometry_matches_native_rotation_and_config_parsing() {
        let with_radius = format!(
            "{}radius=120.0 ; native\nroll=1.5707964\n[EnemyFiveLineup]\nx=-40.0\ny=0.0\nz=80.0\nradius=95.0 ; enemy\nroll=0.5\n",
            combat()
        );
        let config = ArenaConfig::parse("", &with_radius).unwrap();
        assert!((config.party_lineup_radius - 120.0).abs() < 1e-5);
        assert!((config.party_lineup_roll - std::f32::consts::FRAC_PI_2).abs() < 1e-5);
        assert_eq!(config.enemy_lineup, [-40.0, 0.0, 80.0]);
        assert!((config.enemy_lineup_radius - 95.0).abs() < 1e-5);
        assert!((config.enemy_lineup_roll - 0.5).abs() < 1e-5);

        let neg = format!("{}radius=-5.0\n", combat());
        assert!(ArenaConfig::parse("", &neg).is_err());
        let neg_enemy = format!("{}[EnemyFiveLineup]\nradius=-1.0\n", combat());
        assert!(ArenaConfig::parse("", &neg_enemy).is_err());

        // Native 0x4fce70 / 0x4fcfb0 (75% rise, 25% fall over 4.0s) and 0x4fd0b0 / 0x4fd1a0.
        let mut pulse = super::super::presentation_host::FiveLineupPulse::show(4.0);
        assert_eq!(pulse.alpha(), 0);
        assert!(pulse.advance(1.5));
        assert_eq!(pulse.alpha(), 128);
        assert!(pulse.advance(1.5));
        assert_eq!(pulse.alpha(), 255);
        assert!(pulse.advance(0.5));
        assert_eq!(pulse.alpha(), 128);
        assert!(!pulse.advance(0.5));
        assert_eq!(pulse.alpha(), 0);

        let mut fade_in = super::super::presentation_host::FiveLineupPulse::fade_in(0.5);
        assert!(fade_in.advance(0.25));
        assert_eq!(fade_in.alpha(), 128);
        assert!(!fade_in.advance(0.25));
        assert_eq!(fade_in.alpha(), 255);

        let mut fade_out = super::super::presentation_host::FiveLineupPulse::fade_out(0.5);
        assert!(fade_out.advance(0.25));
        assert_eq!(fade_out.alpha(), 128);
        assert!(!fade_out.advance(0.25));
        assert_eq!(fade_out.alpha(), 0);

        // Native 0x5107c0..0x510a63: outer rotated by roll, center unrotated at half radius.
        let (outer, center) = five_lineup_quad_vertices([10.0, 0.0, -30.0], 100.0, 0.0);
        assert!((outer[0].x - 90.0).abs() < 1e-4);
        assert!((outer[0].y - 0.5).abs() < 1e-4);
        assert!((outer[0].z - 130.0).abs() < 1e-4);
        assert!((outer[2].x - -110.0).abs() < 1e-4);
        assert!((outer[2].z - -70.0).abs() < 1e-4);
        assert!((center[0].x - 40.0).abs() < 1e-4);
        assert!((center[0].z - 80.0).abs() < 1e-4);
        assert!((center[2].x - -60.0).abs() < 1e-4);
        assert!((center[2].z - -20.0).abs() < 1e-4);

        // 90-degree roll maps [-r, -r] -> [-r, +r] in native XZ, then reflects X/Z.
        let (rot, _) =
            five_lineup_quad_vertices([0.0, 0.0, 0.0], 100.0, std::f32::consts::FRAC_PI_2);
        assert!((rot[0].x - 100.0).abs() < 1e-3);
        assert!((rot[0].z - -100.0).abs() < 1e-3);
    }

    #[test]
    fn formation_positions_follow_native_permutation_and_saved_slots_not_actor_index() {
        let config = ArenaConfig::parse("", &combat()).unwrap();
        let mut formation = [None; ACTOR_SLOTS];
        formation[0] = Some(3);
        formation[4] = Some(4);
        formation[5] = Some(1);
        formation[10] = Some(6);
        let positions = config.rest_positions(&formation).unwrap();
        for (slot, value) in [(0, 4.), (4, 3.), (5, 6.), (10, 11.)] {
            let position = positions[slot].unwrap();
            assert_eq!((position.x, position.y, position.z), (-value, 0., value));
        }
        assert!(positions[1].is_none());
        formation[0] = Some(6);
        let center = config.rest_positions(&formation).unwrap()[0].unwrap();
        assert_eq!((center.x, center.y, center.z), (-10., 0., 30.));
        for invalid in [0, 7, 255] {
            formation[0] = Some(invalid);
            assert!(config.rest_positions(&formation).is_err());
        }
        assert!(ArenaConfig::parse("", &combat().replace("Role0-x=1", "Role0-x=NaN")).is_err());
        assert!(ArenaConfig::parse("", "[RolePos]").is_err());
    }

    #[test]
    fn five_lineup_and_visual_anchors_preserve_native_coordinates_and_reject_invalid_values() {
        let config = ArenaConfig::parse("", &combat()).unwrap();
        let mut formation = [None; ACTOR_SLOTS];
        formation[0] = Some(1);
        formation[5] = Some(1);
        let rest = config.rest_positions(&formation).unwrap();
        let anchors = config.visual_anchors(&rest);
        assert_eq!(anchors.party_lineup, [10., 20., -30.]);
        assert_eq!(anchors.enemy_reference, [11., 0., -11.]);
        assert_eq!(anchors.actor_rest[0], Some([1., 0., -1.]));
        assert_eq!(anchors.actor_rest[5], Some([6., 0., -6.]));
        assert_eq!(anchors.actor_rest[1], None);
        assert!(ArenaConfig::parse("", &combat().replace("x=10", "x=NaN")).is_err());
        assert!(ArenaConfig::parse("", &combat().replace("[FiveLineup]", "[Other]")).is_err());
    }

    #[test]
    fn contact_radius_uses_local_z_extent_and_preserves_small_slot_one_radii() {
        let min = Vec3::new(-100., -40., -4.);
        let max = Vec3::new(200., 2000., 6.);
        assert_eq!(contact_radius(0, min, max).unwrap(), 5.);
        assert_eq!(contact_radius(1, min, max).unwrap(), -5.);
        assert_eq!(contact_radius(10, min, max).unwrap(), 5.);
        assert!(contact_radius(11, min, max).is_err());
        assert!(contact_radius(0, max, min).is_err());
        assert!(contact_radius(0, Vec3::new(f32::NAN, 0., 0.), max).is_err());
    }

    #[test]
    fn pal3a_contact_radius_and_melee_stand_point_match_native() {
        // Native PAL3A `0x4fd952`: only slot 3 subtracts 10.0 (not slot 1).
        let min = Vec3::new(-10., 0., -10.);
        let max = Vec3::new(10., 100., 10.);
        assert_eq!(
            contact_radius_for_game(crate::GameType::PAL3A, 1, min, max).unwrap(),
            10.
        );
        assert_eq!(
            contact_radius_for_game(crate::GameType::PAL3A, 3, min, max).unwrap(),
            0.
        );

        let src = Vec3::new(0., 0., 0.);
        let dst = Vec3::new(200., 0., 0.);
        // Slot 0 transformed (Wolf): +56.0 clearance, even if weapon_subtype is 2.
        let wolf = resolve_melee_contact_point(
            crate::GameType::PAL3A,
            0,
            None,
            true,
            2,
            src,
            dst,
            10.,
            20.,
        )
        .unwrap();
        assert!((wolf.x - (200. - 86.)).abs() < 1e-4);

        // Untransformed party weapon_subtype 2 or 10 returns target_rest directly.
        for subtype in [2u8, 10u8] {
            let p = resolve_melee_contact_point(
                crate::GameType::PAL3A,
                0,
                None,
                false,
                subtype,
                src,
                dst,
                10.,
                20.,
            )
            .unwrap();
            assert_eq!(p.x, dst.x);
            assert_eq!(p.y, dst.y);
            assert_eq!(p.z, dst.z);
        }

        // Slot 1 weapon_subtype 4 adds +80.0; slot 4 weapon_subtype 9 adds +42.0.
        let s1 = resolve_melee_contact_point(
            crate::GameType::PAL3A,
            1,
            None,
            false,
            4,
            src,
            dst,
            10.,
            20.,
        )
        .unwrap();
        assert!((s1.x - (200. - 110.)).abs() < 1e-4);

        let s4 = resolve_melee_contact_point(
            crate::GameType::PAL3A,
            4,
            None,
            false,
            9,
            src,
            dst,
            10.,
            20.,
        )
        .unwrap();
        assert!((s4.x - (200. - 72.)).abs() < 1e-4);

        // PAL3A does not apply PAL3's 7364/7381 doubled-clearance rule.
        let enemy_pal3a = resolve_melee_contact_point(
            crate::GameType::PAL3A,
            5,
            Some(7364),
            false,
            0,
            src,
            dst,
            10.,
            20.,
        )
        .unwrap();
        let enemy_pal3 = resolve_melee_contact_point(
            crate::GameType::PAL3,
            5,
            Some(7364),
            false,
            0,
            src,
            dst,
            10.,
            20.,
        )
        .unwrap();
        assert!((enemy_pal3a.x - (200. - 30.)).abs() < 1e-4);
        assert!((enemy_pal3.x - (200. - 60.)).abs() < 1e-4);
    }

    #[test]
    #[ignore = "requires PAL3_SPAWN_GEOMETRY_ORACLE from the original executable/DLL"]
    fn contact_radius_and_rest_yaw_match_native_execution() {
        let oracle: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_SPAWN_GEOMETRY_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        for case in oracle["radii"].as_array().unwrap() {
            let bounds: Vec<f32> = case["bounds"]
                .as_array()
                .unwrap()
                .iter()
                .map(|value| value.as_f64().unwrap() as f32)
                .collect();
            let slot = case["slot"].as_u64().unwrap() as usize;
            assert_eq!(
                contact_radius(
                    slot,
                    Vec3::new(bounds[0], bounds[1], bounds[2]),
                    Vec3::new(bounds[3], bounds[4], bounds[5]),
                )
                .unwrap(),
                case["radius"].as_f64().unwrap() as f32,
            );
        }
        for case in oracle["spawns"].as_array().unwrap() {
            let slot = case["slot"].as_u64().unwrap() as usize;
            let yaw = rest_yaw(slot);
            assert_eq!(yaw, case["rest_yaw"].as_f64().unwrap() as f32);
            let reversed = case["reversed"].as_bool().unwrap();
            assert_eq!(
                yaw + if reversed { 180. } else { 0. },
                case["yaw"].as_f64().unwrap() as f32
            );
            assert_eq!(case["position"], case["rest"]);
        }
    }

    #[test]
    fn combined_action_restores_normal_facing_after_either_surprise_opening() {
        use super::super::battle::{BattleState, PhysicalActor};
        use crate::openpal3::states::stats::Resources;

        for (opening, party, enemy) in [
            (Opening::Normal, 45., -135.),
            (Opening::PartyReady, 45., 45.),
            (Opening::EnemiesReady, 225., -135.),
        ] {
            let mut arena = BattleArena::empty_for_test();
            let mut actors = std::array::from_fn(|_| None);
            for (slot, initial_yaw) in [(0, party), (5, enemy)] {
                let entity = CoreEntity::create(format!("actor-{slot}"), true);
                assert_eq!(spawn_yaw(slot, opening), initial_yaw);
                apply_heading(&mut entity.transform().borrow_mut(), initial_yaw);
                arena.actors[slot] = Some(entity);
                arena.rest_positions[slot] = Some(Vec3::new(0., 0., 0.));
                actors[slot] = Some(PhysicalActor::new(
                    1,
                    Default::default(),
                    Resources {
                        hp: 1,
                        qi: 0,
                        mp: 0,
                    },
                ));
            }
            let battle = BattleState::new(actors, opening, 1, 0);
            arena.restore_combined_action_layout(&battle, false);
            for (slot, expected) in [(0, 45.), (5, -135.)] {
                let entity = arena.actor(slot).unwrap();
                let matrix = *entity.transform().borrow().matrix().floats();
                let yaw = matrix[0][2].atan2(matrix[2][2]).to_degrees();
                assert!(
                    (yaw - expected).abs() < 0.01,
                    "{opening:?} slot {slot}: {yaw}"
                );
            }
        }
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH"]
    fn shipped_pal3_arenas_install_their_full_light_tables() {
        use crate::openpal3::scene::mechanism_tests::UnusedFactory;
        use std::rc::Rc;

        let assets = AssetManager::new(
            Rc::new(UnusedFactory),
            Rc::new(packfs::init_virtual_fs(
                std::env::var("PAL3_ASSET_PATH").unwrap(),
                None,
            )),
        );
        let config = ArenaConfig::load(&assets).unwrap();
        for (name, count) in [("z01", 3), ("z12", 19)] {
            let arena = BattleArena::load(
                &assets,
                &config,
                ArenaSelection {
                    name: name.into(),
                    element: 0,
                },
                &[None; ACTOR_SLOTS],
                Camera::new(),
            )
            .unwrap();
            let lighting = arena.scene.lighting();
            assert_eq!(lighting.lights.len(), count, "{name}");
            assert!(
                lighting
                    .lights
                    .iter()
                    .all(|light| { light.shading.is_some_and(|shading| !shading.affects_baked) })
            );
            assert_eq!(lighting.ambient, [0.2; 3]);
        }
    }

    #[test]
    #[ignore = "requires PAL3A_ASSET_PATH"]
    fn shipped_pal3a_arena_config_and_entry_load() {
        use crate::openpal3::scene::mechanism_tests::UnusedFactory;
        use std::rc::Rc;
        let vfs = Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3A_ASSET_PATH").unwrap(),
            None,
        ));
        let assets =
            AssetManager::new_for_game(Rc::new(UnusedFactory), vfs, crate::GameType::PAL3A);
        let config = ArenaConfig::load(&assets).expect("PAL3A ArenaConfig must load");
        // Verify PAL3A combatScn.txt resolves a shipped arena and its POL loads with EntryCamera.
        let selection = config
            .select("q01", "q01", 0)
            .expect("PAL3A q01_q01 arena selection");
        let mut formation = [None; ACTOR_SLOTS];
        formation[0] = Some(1);
        formation[5] = Some(1);
        let (arena, mut entry) =
            BattleArena::load_ordinary_entry(&assets, &config, selection, &formation, 4. / 3.)
                .expect("PAL3A BattleArena ordinary entry must load");
        assert!(arena.rest_positions[0].is_some());
        assert!(arena.rest_positions[5].is_some());
        assert!(!arena.scene.lighting().lights.is_empty());
        assert_eq!(arena.scene.lighting().ambient, [0.2; 3]);
        assert!(entry.advance_to(0.).is_ok());
    }
}
