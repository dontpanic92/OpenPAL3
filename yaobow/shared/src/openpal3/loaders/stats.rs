use std::collections::{BTreeMap, HashMap};

use anyhow::{Context, Result, bail};
use fileformats::pal3::gdb::{
    CombinedActionDefinition, ItemDefinition, MagicDefinition, RoleDefinition,
    read_combined_actions, read_items, read_magic, read_roles,
};
use ini::Ini;

pub struct StatsData {
    game: crate::GameType,
    experience: [i32; 100],
    items: HashMap<u32, ItemDefinition>,
    magic: BTreeMap<u32, MagicDefinition>,
    combat_roles: BTreeMap<u32, RoleDefinition>,
    combined_actions: Vec<CombinedActionDefinition>,
    combat_dialogs: [HashMap<String, String>; 5],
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
        for item in read_items(database)? {
            items.entry(item.id).or_insert(item);
        }
        let mut magic = BTreeMap::new();
        for definition in read_magic(database)? {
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
            magic,
            combat_roles,
            combined_actions: read_combined_actions(database, game == crate::GameType::PAL3A)?,
            combat_dialogs,
        })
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

    pub fn magic(&self, id: u32) -> Option<&MagicDefinition> {
        self.magic.get(&id)
    }

    pub fn magics(&self) -> impl Iterator<Item = &MagicDefinition> {
        self.magic.values()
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
        42, 6008, 6119, 6120, 6122, 6123, 6124, 6125, 6427, 6601, 6602, 6603, 8146, 8147, 8149,
        8150, 8151, 8152,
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
        items,
        magic: BTreeMap::new(),
        combat_roles: BTreeMap::new(),
        combined_actions: Vec::new(),
        combat_dialogs: std::array::from_fn(|_| HashMap::new()),
    }
}

#[cfg(test)]
pub(crate) fn test_data_with_magic(definitions: &[MagicDefinition]) -> StatsData {
    let mut data = test_data();
    for definition in definitions {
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
    fn pal3a_inventory_shares_stacking_without_pal3_story_weapon_and_linked_item_rules() {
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
        assert!(state.add_item(8146, 4, &data));
        assert!(state.remove_item(6119, &data));
        assert_eq!(state.inventory().quantity(6119), 2);
        assert_eq!(state.inventory().quantity(8146), 4);
        assert_eq!(state.stats(), &stats);
        assert!(!state.add_item(-1, 1, &data));
        assert!(!state.remove_item(-1, &data));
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
