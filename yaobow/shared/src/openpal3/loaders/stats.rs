use std::collections::{BTreeMap, HashMap};

use anyhow::{Context, Result, bail};
use fileformats::pal3::gdb::{
    CombinedActionDefinition, ItemDefinition, MagicDefinition, RoleDefinition,
    read_combined_actions, read_items, read_magic, read_roles,
};
use ini::Ini;

use crate::openpal3::completion::StatusTitleThresholds;
use crate::openpal3::task_journal::{TaskDefinition, read_tasks};

pub struct StatsData {
    game: crate::GameType,
    experience: [i32; 100],
    items: HashMap<u32, ItemDefinition>,
    item_record_ids: Vec<u32>,
    magic: BTreeMap<u32, MagicDefinition>,
    sword_spells: Vec<([bool; 5], u32)>,
    combat_roles: BTreeMap<u32, RoleDefinition>,
    combined_actions: Vec<CombinedActionDefinition>,
    combat_dialogs: [HashMap<String, String>; 5],
    tasks: BTreeMap<u32, TaskDefinition>,
    status_title_thresholds: Option<StatusTitleThresholds>,
}

impl StatsData {
    pub fn load(database: &[u8], combat_ini: &str) -> Result<Self> {
        Self::load_for_game(database, combat_ini, crate::GameType::PAL3)
    }

    pub fn load_for_game(database: &[u8], combat_ini: &str, game: crate::GameType) -> Result<Self> {
        let ini = Ini::load_from_str(combat_ini)?;
        let levels = ini
            .section(Some("Level"))
            .context("Missing PAL3 [Level] table")?;
        let mut experience = [i32::MAX; 100];
        for (index, threshold) in experience[..99].iter_mut().enumerate() {
            let key = (index + 1).to_string();
            *threshold = levels
                .get(&key)
                .with_context(|| format!("Missing PAL3 level {key}"))?
                .trim()
                .parse()
                .with_context(|| format!("Invalid PAL3 level {key} EXP"))?;
        }
        if experience[0] != 0 || experience.windows(2).any(|pair| pair[0] >= pair[1]) {
            bail!("Invalid PAL3 EXP threshold order");
        }
        let mut items = HashMap::new();
        let item_records = read_items(database)?;
        let item_record_ids = item_records.iter().map(|item| item.id).collect();
        for item in item_records {
            items.entry(item.id).or_insert(item);
        }
        let mut magic = BTreeMap::new();
        let mut sword_spells = Vec::new();
        for definition in read_magic(database)? {
            if game == crate::GameType::PAL3 && definition.kind == 4 {
                sword_spells.push((definition.elements, definition.id));
            }
            magic.entry(definition.id).or_insert(definition);
        }
        let mut combat_roles = BTreeMap::new();
        for definition in read_roles(database)? {
            combat_roles.entry(definition.id).or_insert(definition);
        }
        let mut combat_dialogs: [HashMap<String, String>; 5] =
            std::array::from_fn(|_| HashMap::new());
        for (slot, table) in combat_dialogs.iter_mut().enumerate() {
            if let Some(role_name) = Self::combat_dialog_role_name(game, slot) {
                let target_section = format!("{role_name}-CombatDialog");
                if let Some((_, props)) = ini.iter().find(|(sec, _)| {
                    sec.is_some_and(|name| name.eq_ignore_ascii_case(&target_section))
                }) {
                    for (key, value) in props.iter() {
                        let trimmed = value.trim();
                        if !trimmed.is_empty() {
                            table.insert(key.to_ascii_lowercase(), trimmed.to_string());
                        }
                    }
                }
            }
        }
        Ok(Self {
            game,
            experience,
            items,
            item_record_ids,
            magic,
            sword_spells,
            combat_roles,
            combined_actions: read_combined_actions(database, game == crate::GameType::PAL3A)?,
            combat_dialogs,
            tasks: BTreeMap::new(),
            status_title_thresholds: None,
        })
    }

    pub(crate) fn load_tasks(&mut self, text: &str) -> Result<()> {
        self.tasks = read_tasks(text)?;
        Ok(())
    }

    pub(crate) fn load_status_title_thresholds(&mut self, text: &str) -> Result<()> {
        let thresholds = StatusTitleThresholds::parse(text)?;
        for id in StatusTitleThresholds::reward_items() {
            anyhow::ensure!(self.item(id).is_some(), "Missing PAL3A award item {id}");
        }
        self.status_title_thresholds = Some(thresholds);
        Ok(())
    }

    pub(crate) fn status_title_thresholds(&self) -> Option<StatusTitleThresholds> {
        self.status_title_thresholds
    }

    pub(crate) fn task(&self, id: u32) -> Option<&TaskDefinition> {
        self.tasks.get(&id)
    }

    /// Native PAL3 `0x4fa560` and PAL3A `combat.ini` role short names for `[<Role>-CombatDialog]`.
    pub fn combat_dialog_role_name(game: crate::GameType, slot: usize) -> Option<&'static str> {
        const PAL3: [&str; 5] = ["Jingtian", "Xuejian", "Longkui", "Zixuan", "Changqing"];
        const PAL3A: [&str; 5] = [
            "NanGongHuang",
            "WenHui",
            "WangPengXu",
            "XingXuan",
            "LeiYuanGe",
        ];
        match game {
            crate::GameType::PAL3A => PAL3A.get(slot).copied(),
            _ => PAL3.get(slot).copied(),
        }
    }

    pub fn combat_dialog(&self, speaker: usize, key: &str) -> Option<&str> {
        self.combat_dialogs
            .get(speaker)?
            .get(&key.to_ascii_lowercase())
            .map(String::as_str)
    }

    pub fn game(&self) -> crate::GameType {
        self.game
    }

    #[cfg(test)]
    pub(crate) fn with_game_for_test(mut self, game: crate::GameType) -> Self {
        self.game = game;
        self
    }

    pub fn experience_threshold(&self, level: i32) -> i32 {
        self.experience[(level.clamp(1, 100) - 1) as usize]
    }

    pub fn level_for_experience(&self, experience: i32) -> i32 {
        self.experience
            .iter()
            .position(|&threshold| threshold as u32 > experience as u32)
            .unwrap_or(100) as i32
    }

    pub fn item(&self, id: u32) -> Option<&ItemDefinition> {
        self.items.get(&id)
    }

    pub fn items(&self) -> impl Iterator<Item = &ItemDefinition> {
        self.items.values()
    }

    pub(crate) fn items_in_database_order(&self) -> impl Iterator<Item = &ItemDefinition> {
        self.item_record_ids.iter().map(|id| &self.items[id])
    }

    pub fn magic(&self, id: u32) -> Option<&MagicDefinition> {
        self.magic.get(&id)
    }

    pub fn magics(&self) -> impl Iterator<Item = &MagicDefinition> {
        self.magic.values()
    }

    pub(crate) fn sword_spell(&self, completed: [bool; 5]) -> u32 {
        // The native kind-4 scan follows GDB order and starts with 残影剑.
        self.sword_spells
            .iter()
            .find_map(|&(elements, id)| (elements == completed).then_some(id))
            .unwrap_or(2224)
    }

    pub fn combat_role(&self, id: u32) -> Option<&RoleDefinition> {
        self.combat_roles.get(&id)
    }

    pub fn combat_roles(&self) -> impl Iterator<Item = &RoleDefinition> {
        self.combat_roles.values()
    }

    pub fn combined_actions(&self) -> &[CombinedActionDefinition] {
        &self.combined_actions
    }
}

#[cfg(test)]
pub(crate) fn test_data_with_combined_actions(
    mut data: StatsData,
    rules: Vec<CombinedActionDefinition>,
) -> StatsData {
    data.combined_actions = rules;
    data
}

#[cfg(test)]
pub(crate) fn test_data_with_items(items: &[ItemDefinition]) -> StatsData {
    let mut data = test_data();
    for item in items {
        data.items.insert(item.id, item.clone());
    }

    data
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH"]
fn shipped_pal3_smelting_recipes_use_native_item_fields() {
    use common::store_ext::StoreExt2;
    let vfs = packfs::init_virtual_fs(std::env::var("PAL3_ASSET_PATH").unwrap(), None);
    let bytes = vfs
        .read_to_end("/basedata/basedata/cbdata/PAL3_Softstar.gdb")
        .unwrap();
    let items = read_items(&bytes).unwrap();
    let recipes = items
        .iter()
        .filter(|item| item.category == 12 && item.smelt_input != 0 && item.smelt_output != 0)
        .collect::<Vec<_>>();
    assert!(!recipes.is_empty());
    assert!(recipes.iter().all(
        |recipe| items.iter().any(|item| item.id == recipe.smelt_input)
            && items.iter().any(|item| item.id == recipe.smelt_output)
    ));
}

#[cfg(test)]
pub(crate) fn test_data() -> StatsData {
    let mut experience = std::array::from_fn(|i| i as i32 * 100);
    experience[99] = i32::MAX;
    let mut items = HashMap::from([
        (
            82201,
            ItemDefinition {
                id: 82201,
                modes: [0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0],
                amounts: [5, 0, 99, 7, -2, -1, 0, 120, 0, -100, 0, 0],
                elements: [false, false, false, true, false],
                ..Default::default()
            },
        ),
        (
            99999,
            ItemDefinition {
                id: 99999,
                modes: [0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
                amounts: [20, 5, -3, -2, 0, 2, 1, -2, 0, 4, 0, 0],
                elements: [true, false, true, false, false],
                ..Default::default()
            },
        ),
    ]);
    for id in [
        42, 6008, 6119, 6120, 6121, 6122, 6123, 6124, 6125, 6427, 6601, 6602, 6603, 6646, 8146,
        8147, 8149, 8150, 8151, 8152,
    ] {
        items.insert(
            id,
            ItemDefinition {
                id,
                category: if [6601, 6602, 6603].contains(&id) {
                    11
                } else {
                    2
                },
                usable_by: [true; 5],
                ..Default::default()
            },
        );
    }
    StatsData {
        game: crate::GameType::PAL3,
        experience,
        item_record_ids: items.keys().copied().collect(),
        items,
        magic: BTreeMap::new(),
        sword_spells: Vec::new(),
        combat_roles: BTreeMap::new(),
        combined_actions: Vec::new(),
        tasks: BTreeMap::new(),
        status_title_thresholds: None,
        combat_dialogs: std::array::from_fn(|_| HashMap::new()),
    }
}

#[cfg(test)]
pub(crate) fn test_data_with_magic(definitions: &[MagicDefinition]) -> StatsData {
    let mut data = test_data();
    for definition in definitions {
        if definition.kind == 4 {
            data.sword_spells.push((definition.elements, definition.id));
        }
        data.magic.insert(definition.id, definition.clone());
    }
    data
}

#[cfg(test)]
pub(crate) fn test_data_with_combat(
    roles: &[RoleDefinition],
    magic: &[MagicDefinition],
) -> StatsData {
    let mut data = test_data_with_magic(magic);
    for role in roles {
        data.combat_roles.insert(role.id, role.clone());
    }
    data
}

#[cfg(test)]
pub(crate) fn test_data_with_combat_items(
    roles: &[RoleDefinition],
    magic: &[MagicDefinition],
    items: &[ItemDefinition],
) -> StatsData {
    let mut data = test_data_with_combat(roles, magic);
    for item in items {
        data.items.insert(item.id, item.clone());
    }
    data
}

#[cfg(test)]
pub(crate) fn test_data_with_combat_for_game(
    game: crate::GameType,
    roles: &[RoleDefinition],
    magic: &[MagicDefinition],
    items: &[ItemDefinition],
) -> StatsData {
    let mut data = test_data_with_combat_items(roles, magic, items);
    data.game = game;
    data
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires PAL3A_ASSET_PATH"]
    fn shipped_pal3a_status_titles_use_namesys_and_award_items() {
        use common::store_ext::StoreExt2;

        let vfs = packfs::init_virtual_fs(std::env::var("PAL3A_ASSET_PATH").unwrap(), None);
        let database = vfs
            .read_to_end("/basedata/basedata/cbdata/PAL3A_Softstar.gdb")
            .unwrap();
        let combat = vfs
            .read_to_end_from_gbk("/basedata/basedata/datascript/combat.ini")
            .unwrap();
        let mut data =
            StatsData::load_for_game(&database, &combat, crate::GameType::PAL3A).unwrap();
        let names = vfs
            .read_to_end_from_gbk("/basedata/basedata/datascript/NameSys.txt")
            .unwrap();
        data.load_status_title_thresholds(&names).unwrap();
        let thresholds = data.status_title_thresholds().unwrap();
        assert_eq!(
            (thresholds.level, thresholds.money, thresholds.hours),
            (99, 9_999_999, 100)
        );
        assert_eq!(data.item(6621).unwrap().category, 6);
        assert_eq!(
            data.item(StatusTitleThresholds::EMPLOYEE_CARD)
                .unwrap()
                .category,
            10
        );
    }

    #[test]
    #[ignore = "requires original assets via PAL3_ASSET_PATH and PAL3A_ASSET_PATH"]
    fn original_combined_action_catalog_uses_the_selected_titles_database() {
        use common::store_ext::StoreExt2;
        for (game, path, database) in [
            (
                crate::GameType::PAL3,
                "PAL3_ASSET_PATH",
                "PAL3_Softstar.gdb",
            ),
            (
                crate::GameType::PAL3A,
                "PAL3A_ASSET_PATH",
                "PAL3A_Softstar.gdb",
            ),
        ] {
            let vfs = packfs::init_virtual_fs(std::env::var(path).unwrap(), None);
            let database = vfs
                .read_to_end(&format!("/basedata/basedata/cbdata/{database}"))
                .unwrap();
            let combat = vfs
                .read_to_end_from_gbk("/basedata/basedata/datascript/combat.ini")
                .unwrap();
            let data = StatsData::load_for_game(&database, &combat, game).unwrap();
            if game == crate::GameType::PAL3 {
                assert_eq!(data.combined_actions().len(), 10);
                assert_eq!(
                    data.combined_actions()
                        .iter()
                        .filter(|rule| rule.action == 0)
                        .count(),
                    1
                );
                assert_eq!(
                    data.combined_actions()
                        .iter()
                        .find(|rule| rule.action == 0)
                        .unwrap()
                        .id,
                    508
                );
            } else {
                assert_eq!(data.combined_actions().len(), 10);
                assert!(data.combined_actions().iter().all(|rule| rule.action != 0));
            }
        }
    }

    #[test]
    fn pal3a_inventory_shares_stacking_without_pal3_story_weapon_rules() {
        use crate::openpal3::states::persistent_state::PersistentState;
        let mut data = test_data();
        data.game = crate::GameType::PAL3A;
        let mut state = PersistentState::new("OpenPAL3A".into());
        let stats = state.stats().clone();
        assert!(state.add_item(6602, 2, &data));
        assert_eq!(state.inventory().quantity(6602), 2);
        assert_eq!(state.stats(), &stats);
        assert!(state.add_item(6119, 3, &data));
        assert!(!state.inventory().contains(8146));
        assert_eq!(state.inventory().quantity(8152), 1);
        assert!(state.add_item(8146, 4, &data));
        assert!(state.remove_item(6119, &data));
        assert_eq!(state.inventory().quantity(6119), 2);
        assert_eq!(state.inventory().quantity(8146), 4);
        assert_eq!(state.inventory().quantity(8152), 1);
        assert_eq!(state.stats(), &stats);
        assert!(!state.add_item(-1, 1, &data));
        assert!(!state.remove_item(-1, &data));
    }

    #[test]
    #[ignore = "requires original assets via PAL3A_ASSET_PATH"]
    fn original_pal3a_inventory_links_books_and_starting_equipment_use_its_database() {
        use crate::openpal3::states::persistent_state::PersistentState;
        use common::store_ext::StoreExt2;
        let vfs = packfs::init_virtual_fs(std::env::var("PAL3A_ASSET_PATH").unwrap(), None);
        let database = vfs
            .read_to_end("/basedata/basedata/cbdata/PAL3A_Softstar.gdb")
            .unwrap();
        let combat = vfs
            .read_to_end_from_gbk("/basedata/basedata/datascript/combat.ini")
            .unwrap();
        let data = StatsData::load_for_game(&database, &combat, crate::GameType::PAL3A).unwrap();
        assert_eq!(data.items().count(), 501);
        assert_eq!(data.magics().count(), 159);
        let mut state = PersistentState::new("OpenPAL3A".into());
        for (primary, linked) in [
            (6119, 8152),
            (6120, 8153),
            (6121, 8154),
            (6122, 8155),
            (6123, 8156),
            (6124, 8157),
            (6646, 8158),
        ] {
            assert!(data.item(primary).is_some());
            assert!(data.item(linked).is_some());
            assert!(state.add_item(primary as i32, 2, &data));
            assert_eq!(state.inventory().quantity(linked), 1);
        }
        assert_eq!(state.inventory().quantity(6427), 1);
        assert!(!state.inventory().contains(8146));
        for (book, spell) in [
            (6409, 306),
            (6410, 311),
            (6411, 301),
            (6412, 316),
            (6413, 321),
        ] {
            assert!(data.item(book).is_some());
            assert!(data.magic(spell).is_some());
            state.grant_world_item(book as i32, &data);
            assert_eq!(state.item_use_scope(book as i32, &data), 1);
        }
        for (role, equipment) in [
            (0, [80001, 0, 83002, 0, 0, 82101]),
            (1, [0, 84101, 0, 0, 0, 82201]),
            (2, [80102, 84102, 83101, 0, 0, 82301]),
            (3, [80006, 84004, 83005, 0, 0, 82404]),
            (4, [80005, 84007, 83006, 0, 0, 82508]),
        ] {
            for (slot, id) in equipment.into_iter().enumerate() {
                assert_eq!(
                    state.stats().character(role).unwrap().equipment()[slot],
                    if id == 0 { None } else { Some(id) }
                );
                if id != 0 {
                    assert!(data.item(id).unwrap().usable_by[role as usize]);
                }
            }
        }
        let replacement = data
            .items()
            .find(|item| item.category == 7 && item.usable_by[0] && item.id != 80001)
            .unwrap()
            .id;
        assert!(state.grant_world_item(replacement as i32, &data));
        assert!(state.can_equip_item(0, 0, replacement as i32, &data));
        assert!(state.equip_item(0, 0, replacement as i32, &data));
        assert_eq!(
            state.stats().character(0).unwrap().equipment()[0],
            Some(replacement)
        );
        assert_eq!(state.inventory().quantity(80001), 1);
        assert!(state.equip_item(0, 0, 0, &data));
        assert_eq!(state.inventory().quantity(replacement), 1);
        assert_eq!(data.item(6603).unwrap().category, 6);
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH and PAL3_ROLE_LOCOMOTION_PROFILE_ORACLE"]
    fn original_world_locomotion_selectors_match_native_database_records() {
        use common::store_ext::StoreExt2;
        let vfs = packfs::init_virtual_fs(std::env::var("PAL3_ASSET_PATH").unwrap(), None);
        let database = vfs
            .read_to_end("/basedata/basedata/cbdata/PAL3_Softstar.gdb")
            .unwrap();
        let combat = vfs
            .read_to_end_from_gbk("/basedata/basedata/datascript/combat.ini")
            .unwrap();
        let data = StatsData::load(&database, &combat).unwrap();
        let native: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_ROLE_LOCOMOTION_PROFILE_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        let definitions = native["definitions"].as_array().unwrap();
        assert_eq!(definitions.len(), 167);
        for expected in definitions {
            let role = data
                .combat_role(expected["id"].as_u64().unwrap() as u32)
                .unwrap();
            assert_eq!(
                u64::from(role.free_speed_class),
                expected["free"].as_u64().unwrap(),
                "{expected}"
            );
            assert_eq!(
                u64::from(role.chase_speed_class),
                expected["attack"].as_u64().unwrap(),
                "{expected}"
            );
        }
    }

    #[test]
    #[ignore = "requires original game assets via PAL3_ASSET_PATH"]
    fn original_magic_catalog_preserves_names_roles_and_spell_book_mapping() {
        use common::store_ext::StoreExt2;
        let path = std::env::var("PAL3_ASSET_PATH").expect("PAL3_ASSET_PATH");
        let vfs = packfs::init_virtual_fs(path, None);
        let database = vfs
            .read_to_end("/basedata/basedata/cbdata/PAL3_Softstar.gdb")
            .unwrap();
        let combat = vfs
            .read_to_end_from_gbk("/basedata/basedata/datascript/combat.ini")
            .unwrap();
        let data = StatsData::load(&database, &combat).unwrap();
        assert_eq!(data.magics().count(), 187);
        assert_eq!(
            data.magics()
                .filter(|m| matches!(m.kind, 1..=3) && m.usable_by.contains(&true))
                .count(),
            33
        );
        assert_eq!(
            data.magics()
                .filter(|m| m.kind == 0 && m.usable_by.contains(&true))
                .count(),
            26
        );
        for (book, spell, excluded_role, element) in [
            (6409, 306, 2, 1),
            (6410, 311, 0, 3),
            (6411, 301, 1, 2),
            (6412, 316, 4, 0),
            (6413, 321, 3, 4),
        ] {
            let magic = data.magic(spell).unwrap();
            assert_eq!(magic.kind, 2);
            assert!(!magic.name.is_empty() && !magic.description.is_empty());
            assert_eq!(magic.elements, std::array::from_fn(|i| i == element));
            assert_eq!(magic.usable_by, std::array::from_fn(|i| i != excluded_role));
            let item = data.item(book).unwrap();
            assert_eq!(item.use_kind, (book - 6402) as u8);
            assert_eq!(item.usable_by, [false; 5]);
        }
        for (role, skill) in [
            (0, 4101),
            (0, 4103),
            (0, 4104),
            (0, 4106),
            (1, 4201),
            (2, 4305),
            (3, 4402),
        ] {
            let magic = data.magic(skill).unwrap();
            assert_eq!(magic.kind, 0);
            assert!(magic.usable_by[role]);
        }
    }

    #[test]
    #[ignore = "requires original assets and PAL3_EQUIPMENT_ELIGIBILITY_ORACLE"]
    fn original_equipment_eligibility_matches_native_party_indices() {
        use crate::openpal3::states::persistent_state::PersistentState;
        use common::store_ext::StoreExt2;
        let vfs = packfs::init_virtual_fs(std::env::var("PAL3_ASSET_PATH").unwrap(), None);
        let database = vfs
            .read_to_end("/basedata/basedata/cbdata/PAL3_Softstar.gdb")
            .unwrap();
        let combat = vfs
            .read_to_end_from_gbk("/basedata/basedata/datascript/combat.ini")
            .unwrap();
        let data = StatsData::load(&database, &combat).unwrap();
        let oracle: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_EQUIPMENT_ELIGIBILITY_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        let mut state = PersistentState::new("test".into());
        for role in 0..5 {
            state.party_mut().set_in_team(role, true);
            state.equip_item(role, 5, 0, &data);
        }
        for case in oracle["shipped"].as_array().unwrap() {
            let id = case["id"].as_u64().unwrap() as u32;
            let item = data.item(id).unwrap();
            assert!(state.grant_world_item(id as i32, &data));
            for role in 0..5 {
                let expected = case["eligible"][role].as_bool().unwrap();
                assert_eq!(item.usable_by[role], expected, "item {id}, role {role}");
                for native_slot in case["native_slots"].as_array().unwrap() {
                    let slot = [0, 5, 3, 1, 2, 4][native_slot.as_u64().unwrap() as usize];
                    assert_eq!(
                        state.can_equip_item(role as i32, slot, id as i32, &data),
                        expected,
                        "item {id}, role {role}, slot {slot}",
                    );
                }
            }
        }
        assert!(state.equip_item(2, 5, 82102, &data));
        assert_eq!(
            state.stats().character(2).unwrap().equipment()[5],
            Some(82102)
        );
    }

    #[test]
    fn loads_exp_thresholds_and_preserves_level_100_sentinel() {
        let mut database = vec![0; 0xa0];
        let magic = b"__PAL(Softstar_Ltd: Cool_J)_GameDataBase_OutFile__";
        database[..magic.len()].copy_from_slice(magic);
        database[0x90..0x94].copy_from_slice(&0xa0u32.to_le_bytes());
        let ini = format!(
            "[Level]\n{}",
            (1..=99)
                .map(|level| format!("{level}={}\n", (level - 1) * 100))
                .collect::<String>()
        );
        let data = StatsData::load(&database, &ini).unwrap();
        assert_eq!(data.experience_threshold(-1), 0);
        assert_eq!(data.experience_threshold(99), 9800);
        assert_eq!(data.experience_threshold(100), i32::MAX);
        assert_eq!(data.experience_threshold(105), i32::MAX);
        for (exp, level) in [(0, 1), (99, 1), (100, 2), (9800, 99), (i32::MAX, 100)] {
            assert_eq!(data.level_for_experience(exp), level);
        }
        assert!(StatsData::load(&database, "[Level]\n1=0\n").is_err());
        assert!(StatsData::load(&database, &ini.replace("2=100", "2=0")).is_err());
    }
}
