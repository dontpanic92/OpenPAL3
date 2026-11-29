use anyhow::{Context, Result, bail};
use common::store_ext::StoreExt2;
use crosscom::ComRc;
use fileformats::pal3::scene_names::SceneNames;
use ini::Ini;
use radiance::{
    comdef::{IEntity, IEntityExt, IScene, ISceneExt},
    math::Vec3,
    scene::{Camera, CoreScene},
};

use crate::openpal3::{
    asset_manager::AssetManager, loaders::pol::try_create_entity_from_pol_model,
};

use super::camera::EntryCamera;
use super::timeline::ACTOR_SLOTS;

pub struct ArenaConfig {
    mappings: SceneNames,
    positions: [Vec3; ACTOR_SLOTS],
}

pub struct ArenaSelection {
    pub name: String,
    /// Water, fire, wind, thunder, earth, indexed like combat stat elements.
    pub element: usize,
}

impl ArenaConfig {
    pub fn load(assets: &AssetManager) -> Result<Self> {
        if assets.game() != crate::GameType::PAL3 {
            bail!("Battle arena configuration is only verified for PAL3");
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
        Ok(Self {
            mappings: SceneNames::parse(mapping),
            positions,
        })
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
        for (slot, entry) in formation.iter().enumerate() {
            let Some(entry) = entry else { continue };
            let (offset, limit) = if slot < 5 { (0, 5) } else { (5, 6) };
            if !(1..=limit).contains(entry) {
                bail!("Unsupported formation position {entry} for actor {slot}");
            }
            positions[slot] = Some(self.positions[offset + usize::from(*entry) - 1]);
        }
        Ok(positions)
    }
}

pub struct BattleArena {
    pub scene: ComRc<IScene>,
    pub selection: ArenaSelection,
    pub rest_positions: [Option<Vec3>; ACTOR_SLOTS],
    actors: [Option<ComRc<IEntity>>; ACTOR_SLOTS],
}

impl BattleArena {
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
        if assets.game() != crate::GameType::PAL3 {
            bail!("Battle arenas are only verified for PAL3");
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
        *scene.camera_mut() = camera;
        scene.set_active(false);
        scene.add_entity(ground);
        Ok(Self {
            scene,
            selection,
            rest_positions,
            actors: std::array::from_fn(|_| None),
        })
    }

    pub fn add_actor(&mut self, slot: usize, entity: ComRc<IEntity>) -> Result<()> {
        let position = self
            .rest_positions
            .get(slot)
            .copied()
            .flatten()
            .with_context(|| format!("No formation position for actor {slot}"))?;
        if self.actors[slot].is_some() {
            bail!("Actor {slot} already installed");
        }
        entity.transform().borrow_mut().set_position(&position);
        self.scene.add_entity(entity.clone());
        self.actors[slot] = Some(entity);
        Ok(())
    }

    pub fn actor(&self, slot: usize) -> Option<ComRc<IEntity>> {
        self.actors.get(slot)?.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn combat() -> String {
        let mut text = "[RolePos]\n".to_owned();
        for index in 0..ACTOR_SLOTS {
            text += &format!(
                "Role{index}-x={}\nRole{index}-z=-{} ; ignored\n",
                index + 1,
                index + 1
            );
        }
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
        for invalid in [0, 6, 255] {
            formation[0] = Some(invalid);
            assert!(config.rest_positions(&formation).is_err());
        }
        assert!(ArenaConfig::parse("", &combat().replace("Role0-x=1", "Role0-x=NaN")).is_err());
        assert!(ArenaConfig::parse("", "[RolePos]").is_err());
    }
}
