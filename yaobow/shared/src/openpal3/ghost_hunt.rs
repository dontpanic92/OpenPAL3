use std::rc::Rc;

use crosscom::ComRc;
use fileformats::pal3::ghost_hunt::{GhostHuntCatalog, GhostHuntGhost};
use radiance::{
    comdef::{IEntity, IEntityExt, IScene, ISceneExt, ISceneManager},
    math::Vec3,
};
use rand::{Rng, seq::SliceRandom};

use super::{
    asset_manager::AssetManager,
    comdef::IScnSceneComponent,
    directors::SceneManagerExtensions,
    loaders::scn_loader::ScnFile,
    scene::{RoleController, ScnScene},
    states::inventory::InventoryState,
};

pub const ARENA: (&str, &str) = ("y01", "1");

// PAL3A 0x517126 and 0x517162 choose different layer-zero cells from 0x5f4338.
const ROUND_SPAWNS: [(i32, i32); 6] = [
    (72, 7),
    (89, 97),
    (203, 99),
    (6, 182),
    (181, 212),
    (107, 271),
];
const FIRST_ROUND_GHOST_COUNT: usize = 6; // PAL3A 0x515e05, read at 0x516761.
const NAV_CELL_SIZE: f32 = 12.;
pub(crate) const SHADOW_TOOL: u32 = 6705;

pub(crate) struct GhostHuntArena {
    scene: ComRc<IScene>,
    component: ComRc<IScnSceneComponent>,
    adventure: ComRc<IScene>,
    adventure_active: bool,
    data: GhostHuntData,
    tools: Option<GhostHuntToolSession>,
}

impl GhostHuntArena {
    pub(crate) fn enter(
        assets: &Rc<AssetManager>,
        scenes: &ComRc<ISceneManager>,
    ) -> anyhow::Result<Self> {
        let adventure = scenes
            .scene()
            .ok_or_else(|| anyhow::anyhow!("No adventure scene to return to"))?;
        let (scene, data) = assets.load_ghost_hunt_arena()?;
        let adventure_active = adventure.is_active();
        adventure.set_active(false);
        scenes.push_scene(scene.clone());

        let component = scenes.scn_scene().unwrap();
        let scn = component.inner::<ScnScene>();
        let region = &data.regions[0];
        let target = scn.nav_coord_to_scene_coord(
            0,
            (region.min.0 as f32 + region.max.0 as f32) * 0.5,
            (region.min.1 as f32 + region.max.1 as f32) * 0.5,
        );
        scene
            .camera_mut()
            .transform_mut()
            .set_position(&Vec3::add(&target, &Vec3::new(400., 400., 400.)))
            .look_at(&target);

        Ok(Self {
            scene,
            component,
            adventure,
            adventure_active,
            data,
            tools: None,
        })
    }

    pub(crate) fn scene(&self) -> ComRc<IScene> {
        self.scene.clone()
    }

    pub(crate) fn started(&self) -> bool {
        self.tools.is_some()
    }

    pub(crate) fn start(&mut self, assets: Rc<AssetManager>) -> anyhow::Result<()> {
        if self.started() {
            return Ok(());
        }
        let scn = self.component.inner::<ScnScene>();
        let nav = scn.nav();
        let mut rng = rand::thread_rng();
        let mut spawns: Vec<_> = ROUND_SPAWNS
            .into_iter()
            .filter_map(|cell| nav.role_grid_position(0, cell))
            .collect();
        spawns.shuffle(&mut rng);
        let [position, boss_position, ..] = spawns.as_slice() else {
            anyhow::bail!("Ghost Hunt requires distinct player and boss spawns on arena NAV");
        };
        let player = scn
            .get_role_entity(0)
            .ok_or_else(|| anyhow::anyhow!("Ghost Hunt player role is missing"))?;
        let controller = RoleController::get_role_controller(player.clone())
            .ok_or_else(|| anyhow::anyhow!("Ghost Hunt player role has no controller"))?;
        let tools = GhostHuntToolSession::new(assets.clone(), player.clone())
            .ok_or_else(|| anyhow::anyhow!("Ghost Hunt requires PAL3A"))?;
        let mut ghosts =
            vec![self.build_ghost(&assets, 0, "GHOST_HUNT_BOSS".into(), *boss_position)?];
        let (width, height) = nav.get_map_size(0);
        // PAL3A 0x5169f6 retries cells below clearance 3 or inside FreeRangeL
        // of a preserved arena object. Enumerating eligible cells avoids unbounded retries.
        let mut eligible = Vec::new();
        for z in 0..height as i32 {
            for x in 0..width as i32 {
                if nav
                    .get(0, x, z)
                    .is_some_and(|point| point.distance_to_border >= 3)
                    && let Some(candidate) = nav.role_grid_position(0, (x, z))
                    && self.data.spawn_anchors.iter().all(|anchor| {
                        Vec3::sub(&candidate, anchor).norm() >= self.data.spawn_exclusion_radius
                    })
                {
                    eligible.push(candidate);
                }
            }
        }
        for slot in 0..FIRST_ROUND_GHOST_COUNT {
            let position = *eligible.choose(&mut rng).ok_or_else(|| {
                anyhow::anyhow!("No eligible Ghost Hunt ghost spawn on arena NAV")
            })?;
            let kind = rng.gen_range(1..=3);
            ghosts.push(self.build_ghost(&assets, kind, format!("GHOST_HUNT_{slot}"), position)?);
        }
        let controller = controller.inner::<RoleController>();
        player.transform().borrow_mut().set_position(position);
        controller.set_nav_layer(0);
        controller.sync_external_position(*position);
        controller.set_active(true);
        controller.idle();
        for ghost in ghosts {
            self.scene.add_entity(ghost);
        }
        self.tools = Some(tools);
        self.follow_player(*position);
        Ok(())
    }

    fn build_ghost(
        &self,
        assets: &Rc<AssetManager>,
        kind: i32,
        name: String,
        position: Vec3,
    ) -> anyhow::Result<ComRc<IEntity>> {
        let GhostHuntGhost {
            name: model, id, ..
        } = self
            .data
            .catalog
            .ghosts
            .get(kind as usize)
            .filter(|ghost| ghost.kind == kind)
            .ok_or_else(|| anyhow::anyhow!("Missing Ghost Hunt ghost archetype {kind}"))?;
        // PAL3A 0x4151f1 selects the idle clip from the archetype ID
        // passed through 0x516af7, not its attack rating.
        let action = if *id > 0 { "Z1" } else { "C01" };
        let entity = assets
            .load_role(model, action, name, false)
            .ok_or_else(|| anyhow::anyhow!("Cannot load Ghost Hunt role {model}/{action}"))?;
        entity.transform().borrow_mut().set_position(&position);
        let controller = RoleController::get_role_controller(entity.clone()).unwrap();
        let controller = controller.inner::<RoleController>();
        controller.sync_external_position(position);
        controller.set_active(true);
        controller.idle();
        Ok(entity)
    }

    fn follow_player(&self, position: Vec3) {
        // PAL3A 0x5171a2 selects camera preset 0 (0x41ab04).
        let pitch = 0.53_f32;
        let yaw = f32::from_bits(0xbf6b3e12);
        let horizontal = 1144. * pitch.cos();
        let offset = Vec3::new(
            -horizontal * yaw.sin(),
            1144. * pitch.sin(),
            horizontal * yaw.cos(),
        );
        let mut camera = self.scene.camera_mut();
        camera.set_fov43(26_f32.to_radians());
        camera
            .transform_mut()
            .set_position(&Vec3::add(&position, &offset))
            .look_at(&position);
    }

    pub(crate) fn update_player(&mut self, direction: Vec3, delta_sec: f32) {
        let Some(tools) = &mut self.tools else {
            return;
        };
        tools.update(delta_sec);
        let player = tools.role.clone();
        let controller = RoleController::get_role_controller(player.clone()).unwrap();
        let controller = controller.inner::<RoleController>();
        let mut position = player.transform().borrow().position();
        let start = position;
        if delta_sec > 0. && direction.norm() > 0.5 {
            let scn = self.component.inner::<ScnScene>();
            let origin = scn.nav_min_coord(0);
            let distance = 175. * delta_sec.min(0.1);
            let steps = (distance / (NAV_CELL_SIZE * 0.5)).ceil() as u32;
            let step = Vec3::scalar_mul(distance / steps.max(1) as f32, &direction);
            for _ in 0..steps {
                let mut next = Vec3::add(&position, &step);
                let x = ((next.x - origin.x) / NAV_CELL_SIZE).floor() as i32;
                let z = ((next.z - origin.z) / NAV_CELL_SIZE).floor() as i32;
                let Some(point) = scn.nav().get(0, x, z).filter(|p| p.distance_to_border >= 2)
                else {
                    break;
                };
                next.y = point.height;
                position = next;
            }
        }
        if Vec3::sub(&position, &start).norm() > 0. {
            let target = Vec3::new(position.x, start.y, position.z);
            player
                .transform()
                .borrow_mut()
                .look_at(&target)
                .set_position(&position);
            controller.sync_external_position(position);
            controller.run();
        } else {
            controller.idle();
        }
        self.follow_player(position);
    }

    pub(crate) fn use_shadow_tool(&mut self, inventory: &mut InventoryState) -> bool {
        let Some(tools) = &mut self.tools else {
            return false;
        };
        tools.select_slot(4);
        tools.use_counted_tool(inventory) == Some(SHADOW_TOOL)
    }

    pub(crate) fn owns_current_scene(&self, scenes: &ComRc<ISceneManager>) -> bool {
        scenes
            .scene()
            .is_some_and(|scene| std::ptr::eq(&*scene, &*self.scene))
    }

    pub(crate) fn leave(mut self, scenes: &ComRc<ISceneManager>) {
        drop(self.tools.take());
        if self.owns_current_scene(scenes) {
            scenes.pop_scene();
        }
        self.adventure.set_active(self.adventure_active);
    }
}

// PAL3A tool table 0x55edf4: slot zero is not a counted item.
const COUNTED_TOOLS: [u32; 4] = [6702, 6703, 6704, 6705];

/// Counted tools and their presentation for one Ghost Hunt run. Slot zero is
/// the separate, uncounted action; its mechanics belong to the arena controller.
pub struct GhostHuntToolSession {
    #[cfg(vulkan)]
    assets: Rc<AssetManager>,
    role: ComRc<IEntity>,
    selected_slot: usize,
    #[cfg(vulkan)]
    shadow: Option<super::scene::Pal3aShadowFrames>,
}

impl GhostHuntToolSession {
    pub fn new(assets: Rc<AssetManager>, role: ComRc<IEntity>) -> Option<Self> {
        (assets.game() == crate::GameType::PAL3A).then(|| Self {
            #[cfg(vulkan)]
            assets,
            role,
            selected_slot: 0,
            #[cfg(vulkan)]
            shadow: None,
        })
    }

    pub fn select_slot(&mut self, slot: usize) -> bool {
        if slot > COUNTED_TOOLS.len() {
            return false;
        }
        self.selected_slot = slot;
        true
    }

    /// Spend the selected counted tool and report its ID to the arena action
    /// dispatcher. The shadow is the only action presented by this owner.
    pub fn use_counted_tool(&mut self, inventory: &mut InventoryState) -> Option<u32> {
        let index = self.selected_slot.checked_sub(1)?;
        let item_id = COUNTED_TOOLS[index];
        // PAL3A 0x51ac8c and 0x51d8d3 read and spend from the party bag.
        if inventory.quantity(item_id) <= 0 {
            return None;
        }
        inventory.remove_one(item_id);
        #[cfg(vulkan)]
        if item_id == SHADOW_TOOL && !self.shadow.as_mut().is_some_and(|frames| frames.refresh()) {
            self.shadow = self.assets.start_ghost_hunt_shadow(&self.role);
        }
        Some(item_id)
    }

    pub fn set_controlled_role(&mut self, role: ComRc<IEntity>) {
        if std::ptr::eq(&*self.role, &*role) {
            return;
        }
        #[cfg(vulkan)]
        {
            self.shadow = None;
        }
        self.role = role;
    }

    /// Advance only while the Ghost Hunt simulation is running.
    pub fn update(&mut self, _delta: f32) {
        #[cfg(vulkan)]
        if self
            .shadow
            .as_mut()
            .is_some_and(|frames| !frames.update(_delta))
        {
            self.shadow = None;
        }
    }
}

pub struct GhostHuntData {
    pub catalog: GhostHuntCatalog,
    pub regions: Vec<GhostHuntRegion>,
    spawn_anchors: Vec<Vec3>,
    spawn_exclusion_radius: f32,
}

#[derive(Debug, PartialEq, Eq)]
pub struct GhostHuntRegion {
    pub min: (i32, i32),
    pub max: (i32, i32),
}

impl GhostHuntData {
    pub(super) fn from_scene(
        catalog: GhostHuntCatalog,
        arena: &ScnFile,
        scene_config: &str,
    ) -> Self {
        // Native 0x519680 filters by kind byte and reads SCN +0x4c as a float
        // here, although ladder nodes use the same word as an integer.
        let regions = arena
            .nodes
            .iter()
            .filter(|node| {
                node.node_type as u8 == 0 && f32::from_bits(node.ladder_nav_coord1.0 as u32) == 10.
            })
            .map(|node| GhostHuntRegion {
                min: node.nav_trigger_coord_min,
                max: node.nav_trigger_coord_max,
            })
            .collect();
        // Round reset at 0x41f6c9 preserves these nodes; 0x51670c snapshots
        // their world anchors before any trap or ghost placement.
        let spawn_anchors = arena
            .nodes
            .iter()
            .filter(|node| matches!(node.node_type as u8, 57 | 58))
            .map(|node| node.position)
            .collect();
        let spawn_exclusion_radius = scene_config
            .lines()
            .map(|line| line.split(';').next().unwrap_or_default().trim())
            .skip_while(|line| !line.eq_ignore_ascii_case("Begin,monster"))
            .skip(1)
            .take_while(|line| !line.eq_ignore_ascii_case("End"))
            .find_map(|line| {
                let (key, value) = line.split_once('$')?;
                key.trim()
                    .eq_ignore_ascii_case("FreeRangeL")
                    .then_some(())?;
                value.split_once('&')?.0.trim().parse::<f32>().ok()
            })
            .filter(|radius| radius.is_finite() && *radius > 0.)
            .unwrap_or_default();
        Self {
            catalog,
            regions,
            spawn_anchors,
            spawn_exclusion_radius,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{GameType, openpal3::asset_manager::AssetManager};

    #[test]
    #[ignore = "requires PAL3A_ASSET_PATH"]
    fn shipped_ghost_hunt_arena_round_trip_preserves_the_field() {
        use radiance::{
            comdef::IEntityExt,
            scene::{CoreEntity, CoreScene, DefaultSceneManager},
        };

        let assets = Rc::new(AssetManager::new_for_game(
            super::super::scene::alpha_test_factory(),
            Rc::new(packfs::init_virtual_fs(
                std::env::var("PAL3A_ASSET_PATH").unwrap(),
                None,
            )),
            GameType::PAL3A,
        ));
        let scenes = ComRc::<ISceneManager>::from_object(DefaultSceneManager::new());
        let field = CoreScene::create();
        let role = CoreEntity::create("adventure role".into(), true);
        let saved_position = Vec3::new(12., 3., -15.);
        role.transform().borrow_mut().set_position(&saved_position);
        field.add_entity(role.clone());
        scenes.push_scene(field.clone());

        let missing_assets = Rc::new(AssetManager::new_for_game(
            super::super::scene::alpha_test_factory(),
            Rc::new(mini_fs::MiniFs::new(true)),
            GameType::PAL3A,
        ));
        assert!(GhostHuntArena::enter(&missing_assets, &scenes).is_err());
        assert!(field.is_active());
        assert!(std::ptr::eq(&*scenes.scene().unwrap(), &*field));

        let mut arena = GhostHuntArena::enter(&assets, &scenes).unwrap();
        assert!(arena.owns_current_scene(&scenes));
        assert!(!field.is_active());
        assert!(!scenes.scene().unwrap().entities().is_empty());
        assert!(
            !arena
                .scene
                .entities()
                .iter()
                .any(|e| e.name().starts_with("GHOST_HUNT_"))
        );
        assert!(assets.stats_data().item(SHADOW_TOOL).is_some());
        let mut bag = InventoryState::default();
        bag.add_stack(SHADOW_TOOL, 1);
        assert!(!arena.use_shadow_tool(&mut bag));
        assert_eq!(bag.quantity(SHADOW_TOOL), 1);
        arena.start(assets.clone()).unwrap();
        let player = arena.tools.as_ref().unwrap().role.clone();
        let scn = arena.component.inner::<ScnScene>();
        let spawn = player.transform().borrow().position();
        assert!(player.visible());
        for cell in ROUND_SPAWNS {
            assert!(scn.nav().get(0, cell.0, cell.1).unwrap().distance_to_border >= 2);
        }
        assert!(ROUND_SPAWNS.into_iter().any(|cell| {
            let expected = scn.nav().role_grid_position(0, cell).unwrap();
            Vec3::sub(&spawn, &expected).norm() < 0.001
        }));
        let boss = arena
            .scene
            .entities()
            .into_iter()
            .find(|e| e.name() == "GHOST_HUNT_BOSS")
            .unwrap();
        let boss_spawn = boss.transform().borrow().position();
        assert!(boss.visible());
        assert!(boss.get_rendering_component().is_some());
        assert_eq!(
            RoleController::get_role_controller(boss)
                .unwrap()
                .inner::<RoleController>()
                .model_name(),
            arena.data.catalog.ghosts[0].name
        );
        assert!(Vec3::sub(&boss_spawn, &spawn).norm() > 0.001);
        assert!(ROUND_SPAWNS.into_iter().any(|cell| {
            let expected = scn.nav().role_grid_position(0, cell).unwrap();
            Vec3::sub(&boss_spawn, &expected).norm() < 0.001
        }));
        arena.start(assets.clone()).unwrap();
        assert_eq!(
            arena
                .scene
                .entities()
                .iter()
                .filter(|e| e.name() == "GHOST_HUNT_BOSS")
                .count(),
            1
        );
        let scn = arena.component.inner::<ScnScene>();
        let ghosts: Vec<_> = arena
            .scene
            .entities()
            .into_iter()
            .filter(|e| e.name().starts_with("GHOST_HUNT_") && e.name() != "GHOST_HUNT_BOSS")
            .collect();
        assert_eq!(ghosts.len(), 6);
        let origin = scn.nav_min_coord(0);
        for ghost in ghosts {
            assert!(ghost.visible());
            assert!(ghost.get_rendering_component().is_some());
            let position = ghost.transform().borrow().position();
            let model = RoleController::get_role_controller(ghost)
                .unwrap()
                .inner::<RoleController>()
                .model_name();
            assert!(
                arena.data.catalog.ghosts[1..]
                    .iter()
                    .any(|entry| entry.name == model)
            );
            let x = ((position.x - origin.x) / NAV_CELL_SIZE).floor() as i32;
            let z = ((position.z - origin.z) / NAV_CELL_SIZE).floor() as i32;
            assert!(scn.nav().get(0, x, z).unwrap().distance_to_border >= 3);
            assert!(arena.data.spawn_anchors.iter().all(|anchor| {
                Vec3::sub(&position, anchor).norm() >= arena.data.spawn_exclusion_radius
            }));
        }
        arena.update_player(Vec3::new(1., 0., 0.), 0.01);
        assert!(player.transform().borrow().position().x > spawn.x);
        #[cfg(vulkan)]
        {
            let shadow = player
                .children()
                .into_iter()
                .find(|e| e.name() == "ROLE_SHADOW")
                .unwrap();
            let blob = shadow.get_rendering_component().unwrap();
            assert!(arena.use_shadow_tool(&mut bag));
            assert_eq!(bag.quantity(SHADOW_TOOL), 0);
            assert!(!arena.use_shadow_tool(&mut bag));
            assert!(!Rc::ptr_eq(
                &blob,
                &shadow.get_rendering_component().unwrap()
            ));
            arena.update_player(Vec3::new(0., 0., 0.), 2.5);
            assert!(Rc::ptr_eq(
                &blob,
                &shadow.get_rendering_component().unwrap()
            ));
        }
        arena.leave(&scenes);
        assert!(std::ptr::eq(&*scenes.scene().unwrap(), &*field));
        assert!(field.is_active());
        assert_eq!(
            Vec3::sub(&role.transform().borrow().position(), &saved_position).norm(),
            0.
        );
        scenes.unload_all_scenes();
    }

    #[test]
    fn counted_tools_require_selection_and_spend_only_the_held_item() {
        let assets = Rc::new(AssetManager::new_for_game(
            super::super::scene::alpha_test_factory(),
            Rc::new(mini_fs::MiniFs::new(true)),
            GameType::PAL3A,
        ));
        let role = radiance::scene::CoreEntity::create("role".into(), true);
        let mut tools = GhostHuntToolSession::new(assets, role).unwrap();
        let mut bag = InventoryState::default();
        bag.add_stack(6701, 1);
        bag.add_stack(6702, 2);
        bag.add_stack(6705, 1);
        assert_eq!(tools.use_counted_tool(&mut bag), None);
        assert!(tools.select_slot(4));
        assert!(!tools.select_slot(5));
        assert_eq!(tools.use_counted_tool(&mut bag), Some(6705));
        assert_eq!(tools.use_counted_tool(&mut bag), None);
        assert_eq!(bag.quantity(6701), 1);
        assert_eq!(bag.quantity(6702), 2);
        assert!(tools.select_slot(1));
        assert_eq!(tools.use_counted_tool(&mut bag), Some(6702));
        assert_eq!(bag.quantity(6702), 1);
    }

    #[cfg(vulkan)]
    #[test]
    #[ignore = "requires PAL3A_ASSET_PATH"]
    fn shipped_ghost_hunt_tool_use_owns_refreshes_and_releases_the_shadow() {
        use radiance::{comdef::IEntityExt, scene::CoreEntity};

        let assets = Rc::new(AssetManager::new_for_game(
            super::super::scene::alpha_test_factory(),
            Rc::new(packfs::init_virtual_fs(
                std::env::var("PAL3A_ASSET_PATH").unwrap(),
                None,
            )),
            GameType::PAL3A,
        ));
        let build_role = |name: &str| {
            let role = CoreEntity::create(name.into(), true);
            let shadow = assets.build_role_shadow().unwrap();
            role.attach(shadow.clone());
            role.load();
            let blob = shadow.get_rendering_component().unwrap();
            (role, shadow, blob)
        };
        let (role, shadow, blob) = build_role("player");
        let (replacement, replacement_shadow, replacement_blob) = build_role("replacement");
        let mut tools = GhostHuntToolSession::new(assets, role.clone()).unwrap();
        let mut bag = InventoryState::default();

        assert!(tools.select_slot(4));
        assert_eq!(tools.use_counted_tool(&mut bag), None);
        bag.add_stack(6705, 4);
        tools.update(0.1);
        assert!(Rc::ptr_eq(
            &blob,
            &shadow.get_rendering_component().unwrap()
        ));
        assert_eq!(tools.use_counted_tool(&mut bag), Some(6705));
        let first = shadow.get_rendering_component().unwrap();
        assert!(!Rc::ptr_eq(&blob, &first));

        tools.update(0.11);
        let second = shadow.get_rendering_component().unwrap();
        assert!(!Rc::ptr_eq(&first, &second));
        tools.update(0.09);
        assert_eq!(tools.use_counted_tool(&mut bag), Some(6705));
        assert!(Rc::ptr_eq(
            &second,
            &shadow.get_rendering_component().unwrap()
        ));
        tools.update(0.02);
        assert!(!Rc::ptr_eq(
            &second,
            &shadow.get_rendering_component().unwrap()
        ));
        tools.update(2.30);
        assert!(!Rc::ptr_eq(
            &blob,
            &shadow.get_rendering_component().unwrap()
        ));
        tools.update(0.19);
        assert!(Rc::ptr_eq(
            &blob,
            &shadow.get_rendering_component().unwrap()
        ));

        assert_eq!(tools.use_counted_tool(&mut bag), Some(6705));
        tools.set_controlled_role(replacement.clone());
        assert!(Rc::ptr_eq(
            &blob,
            &shadow.get_rendering_component().unwrap()
        ));
        assert_eq!(tools.use_counted_tool(&mut bag), Some(6705));
        assert_eq!(bag.quantity(6705), 0);
        assert!(!Rc::ptr_eq(
            &replacement_blob,
            &replacement_shadow.get_rendering_component().unwrap()
        ));
        drop(tools);
        assert!(Rc::ptr_eq(
            &replacement_blob,
            &replacement_shadow.get_rendering_component().unwrap()
        ));
        role.unload();
        replacement.unload();
    }

    #[test]
    #[ignore = "requires PAL3A_ASSET_PATH"]
    fn shipped_ghost_hunt_catalog_and_arena_regions_load() {
        let vfs = Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3A_ASSET_PATH").unwrap(),
            None,
        ));
        let assets = AssetManager::new_for_game(
            super::super::scene::alpha_test_factory(),
            vfs,
            GameType::PAL3A,
        );
        let data = assets.load_ghost_hunt_data().unwrap();
        assert_eq!(
            data.catalog
                .traps
                .iter()
                .map(|trap| trap.id)
                .collect::<Vec<_>>(),
            (0..9).collect::<Vec<_>>()
        );
        assert_eq!(
            (data.catalog.traps[2].value, data.catalog.traps[2].effect),
            (-15, 0)
        );
        assert_eq!(
            data.catalog
                .ghosts
                .iter()
                .map(|ghost| (ghost.kind, ghost.id))
                .collect::<Vec<_>>(),
            [(0, 7817), (1, 7814), (2, 7815), (3, 7816)]
        );
        assert_eq!(data.regions.len(), 139);
        assert!(!data.spawn_anchors.is_empty());
        assert!(data.spawn_exclusion_radius > 0.);
        assert_eq!(
            data.regions[0],
            GhostHuntRegion {
                min: (78, 88),
                max: (80, 103),
            }
        );
        assert!(data.regions.iter().any(|region| region.min.0 < 0));
    }
}
