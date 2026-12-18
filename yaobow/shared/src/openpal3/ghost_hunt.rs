use std::rc::Rc;

use crosscom::ComRc;
use fileformats::pal3::ghost_hunt::GhostHuntCatalog;
use radiance::comdef::IEntity;

use super::{asset_manager::AssetManager, loaders::scn_loader::ScnFile};

pub const ARENA: (&str, &str) = ("y01", "1");

// PAL3A tool table 0x55edf4: slot zero is not a counted item.
const COUNTED_TOOLS: [u32; 4] = [6702, 6703, 6704, 6705];
#[cfg(vulkan)]
const SHADOW_TOOL: u32 = 6705;

/// Counted tools and their presentation for one Ghost Hunt run. Slot zero is
/// the separate, uncounted action; its mechanics belong to the arena controller.
pub struct GhostHuntToolSession {
    #[cfg(vulkan)]
    assets: Rc<AssetManager>,
    role: ComRc<IEntity>,
    counts: [u32; COUNTED_TOOLS.len()],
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
            counts: [0; COUNTED_TOOLS.len()],
            selected_slot: 0,
            #[cfg(vulkan)]
            shadow: None,
        })
    }

    fn tool_index(item_id: u32) -> Option<usize> {
        COUNTED_TOOLS.iter().position(|&id| id == item_id)
    }

    /// Credit an item granted by this minigame, not by normal adventure inventory.
    pub fn grant(&mut self, item_id: u32, quantity: u32) -> bool {
        let Some(index) = Self::tool_index(item_id) else {
            return false;
        };
        let Some(count) = self.counts[index].checked_add(quantity) else {
            return false;
        };
        self.counts[index] = count;
        true
    }

    pub fn count(&self, item_id: u32) -> Option<u32> {
        Self::tool_index(item_id).map(|index| self.counts[index])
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
    pub fn use_counted_tool(&mut self) -> Option<u32> {
        let index = self.selected_slot.checked_sub(1)?;
        let count = &mut self.counts[index];
        *count = count.checked_sub(1)?;
        let item_id = COUNTED_TOOLS[index];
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
}

#[derive(Debug, PartialEq, Eq)]
pub struct GhostHuntRegion {
    pub min: (i32, i32),
    pub max: (i32, i32),
}

impl GhostHuntData {
    pub(super) fn from_scene(catalog: GhostHuntCatalog, arena: &ScnFile) -> Self {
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
        Self { catalog, regions }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{GameType, openpal3::asset_manager::AssetManager};

    #[test]
    fn counted_tools_require_selection_and_spend_only_the_held_item() {
        let assets = Rc::new(AssetManager::new_for_game(
            super::super::scene::alpha_test_factory(),
            Rc::new(mini_fs::MiniFs::new(true)),
            GameType::PAL3A,
        ));
        let role = radiance::scene::CoreEntity::create("role".into(), true);
        let mut tools = GhostHuntToolSession::new(assets, role).unwrap();
        assert!(tools.grant(6702, 2));
        assert!(tools.grant(6705, 1));
        assert!(!tools.grant(6701, 1));
        assert_eq!(tools.use_counted_tool(), None);
        assert!(tools.select_slot(4));
        assert!(!tools.select_slot(5));
        assert_eq!(tools.use_counted_tool(), Some(6705));
        assert_eq!(tools.use_counted_tool(), None);
        assert_eq!(tools.count(6702), Some(2));
        assert!(tools.select_slot(1));
        assert_eq!(tools.use_counted_tool(), Some(6702));
        assert_eq!(tools.count(6702), Some(1));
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

        assert!(tools.select_slot(4));
        assert_eq!(tools.use_counted_tool(), None);
        assert!(tools.grant(6705, 4));
        tools.update(0.1);
        assert!(Rc::ptr_eq(
            &blob,
            &shadow.get_rendering_component().unwrap()
        ));
        assert_eq!(tools.use_counted_tool(), Some(6705));
        let first = shadow.get_rendering_component().unwrap();
        assert!(!Rc::ptr_eq(&blob, &first));

        tools.update(0.11);
        let second = shadow.get_rendering_component().unwrap();
        assert!(!Rc::ptr_eq(&first, &second));
        tools.update(0.09);
        assert_eq!(tools.use_counted_tool(), Some(6705));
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

        assert_eq!(tools.use_counted_tool(), Some(6705));
        tools.set_controlled_role(replacement.clone());
        assert!(Rc::ptr_eq(
            &blob,
            &shadow.get_rendering_component().unwrap()
        ));
        assert_eq!(tools.use_counted_tool(), Some(6705));
        assert_eq!(tools.count(6705), Some(0));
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
