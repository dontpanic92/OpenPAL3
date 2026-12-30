use super::*;
use crate::openpal4::gameplay::{
    EquipmentDefinition, EquipmentType, LevelDefinition, RoleDefinition,
};

#[test]
fn camera_presets_match_native_spherical_offsets_and_survive_controller_adjustments() {
    let mut state = Pal4PersistentState::new("OpenPAL4".into());
    for (mode, yaw, pitch, radius) in [
        (0, 225_f32, 26_f32, 538_f32),
        (1, 180., 18., 249.6),
        (2, 240., 18., 249.6),
        (3, 120., 18., 249.6),
        (4, 180., 18., 480.),
        (5, 225., 7., 293.),
    ] {
        assert!(state.set_camera_mode(mode));
        let [rotation, height, distance] = state.camera_orbit();
        let eye = Vec3::new(
            distance * (rotation.cos() + rotation.sin()),
            height,
            distance * (rotation.cos() - rotation.sin()),
        );
        let native_eye = Vec3::new(
            -yaw.to_radians().sin() * pitch.to_radians().cos() * radius,
            pitch.to_radians().sin() * radius,
            -yaw.to_radians().cos() * pitch.to_radians().cos() * radius,
        );
        assert!(Vec3::sub(&eye, &native_eye).norm() < 0.0002);
        assert_eq!(state.camera_mode(), Some(mode));
        state.set_camera_orbit(rotation + 0.2, height + 5., distance + 10.);
        let restored: Pal4PersistentState =
            serde_json::from_str(&serde_json::to_string(&state).unwrap()).unwrap();
        assert_eq!(restored.camera_orbit(), state.camera_orbit());
        assert_eq!(restored.camera_mode(), Some(mode));
    }
    let before = state.camera_orbit();
    assert!(!state.set_camera_mode(-1));
    assert!(!state.set_camera_mode(6));
    state.set_camera_orbit(f32::NAN, 1., 1.);
    state.set_camera_orbit(1., f32::INFINITY, 1.);
    state.set_camera_orbit(1., 0., 0.);
    assert_eq!(state.camera_orbit(), before);
    assert_eq!(state.camera_mode(), Some(5));
}

#[test]
fn camera_auto_seek_selects_only_current_leader_and_preserves_control_across_save() {
    let mut state = Pal4PersistentState::new("OpenPAL4".into());
    state.set_player_locked(false);
    state.set_camera_auto_seek(false);
    assert!((0..PLAYER_COUNT).all(|player| !state.camera_follows_player(player)));
    assert!(!state.player_locked());
    state.set_leader(2);
    state.set_camera_auto_seek(true);
    assert!((0..PLAYER_COUNT).all(|player| state.camera_follows_player(player) == (player == 2)));
    state.set_leader(1);
    assert!(!state.camera_follows_player(state.leader()));
    state.set_player_locked(true);
    state.set_camera_auto_seek(true);
    assert!((0..PLAYER_COUNT).all(|player| state.camera_follows_player(player) == (player == 1)));
    let mut restored: Pal4PersistentState =
        serde_json::from_str(&serde_json::to_string(&state).unwrap()).unwrap();
    assert!(restored.player_locked());
    assert!(
        (0..PLAYER_COUNT).all(|player| restored.camera_follows_player(player) == (player == 1))
    );
    restored.set_camera_auto_seek(false);
    assert!(restored.player_locked());
    assert!((0..PLAYER_COUNT).all(|player| !restored.camera_follows_player(player)));
}

fn catalog() -> GameplayCatalog {
    let mut catalog = GameplayCatalog::default();
    let stats = |hp, mp, physical| CharacterStats {
        integers: [
            ("CA_MAX_HP".to_string(), hp),
            ("CA_MAX_MP".to_string(), mp),
            ("CA_PHYSICAL".to_string(), physical),
            ("EFE_WATER".to_string(), 0),
        ]
        .into(),
        ..Default::default()
    };
    for slot in 0..PLAYER_COUNT {
        catalog.roles.insert(
            slot,
            RoleDefinition {
                id: 1001 + slot as i32,
                name: format!("role {slot}"),
                model: String::new(),
                physical_atk_target: 0,
                physical_atk_range: 0,
                stats: stats(90, 30, 18),
            },
        );
        for (level, hp, mp, physical, experience) in [(1, 210, 30, 24, 54), (2, 250, 40, 30, 150)] {
            catalog.levels.insert(
                (slot, level),
                LevelDefinition {
                    experience,
                    stats: stats(hp, mp, physical),
                },
            );
        }
    }
    for (id, kind, hp, physical) in [
        (3501, EquipmentType::Sword, 0, 10),
        (3502, EquipmentType::Sword, 0, 20),
        (3671, EquipmentType::Accessory, 50, 0),
        (3672, EquipmentType::Accessory, 20, 0),
    ] {
        catalog.equipment.insert(
            id,
            EquipmentDefinition {
                id,
                kind,
                name: String::new(),
                description: String::new(),
                model: String::new(),
                texture: String::new(),
                level_limits: [1, 0, 0, 1],
                price: 0,
                skill_id: 0,
                forge_potential: 3,
                ling_info: String::new(),
                stats: stats(hp, 0, physical),
            },
        );
    }
    catalog
}

#[test]
fn progression_replaces_role_stats_and_refills_without_losing_affinity_or_equipment() {
    let catalog = catalog();
    let mut state = Pal4PersistentState::new(PAL4_APP_NAME.to_string());
    state.initialize_players(&catalog).unwrap();
    assert_eq!(
        (state.player(0).unwrap().hp, state.player(0).unwrap().mp),
        (210, 30)
    );
    assert!(state.player(0).unwrap().in_team);
    assert!(!state.player(1).unwrap().in_team);
    state.add_player_equip(0, 3501, &catalog).unwrap();
    let player = state.player_mut(0);
    player
        .base_stats
        .integers
        .insert("EFE_WATER".to_string(), 12);
    player.hp = 1;
    player.mp = 2;
    player.rage = 37;
    state.set_player_level(0, 2, &catalog).unwrap();
    let player = state.player(0).unwrap();
    assert_eq!(
        (player.hp, player.max_hp, player.mp, player.experience),
        (250, 250, 40, 54)
    );
    assert_eq!(player.effective_stats.integer("CA_PHYSICAL"), 40);
    assert_eq!(player.effective_stats.integer("EFE_WATER"), 12);
    assert_eq!(player.rage, 37);
    assert!(state.set_player_level(0, 100, &catalog).is_err());
    assert!(state.set_player_level(usize::MAX, 1, &catalog).is_err());
    assert_eq!(state.player(0).unwrap().level, 2);
}

#[test]
fn script_equipment_uses_six_slots_without_consuming_backpack_copies() {
    let catalog = catalog();
    let mut state = Pal4PersistentState::new(PAL4_APP_NAME.to_string());
    state.initialize_players(&catalog).unwrap();
    state.add_equipment(3501, 2);
    state.add_player_equip(0, 3501, &catalog).unwrap();
    state.add_player_equip(0, 3502, &catalog).unwrap();
    state.add_player_equip(0, 3671, &catalog).unwrap();
    state.add_player_equip(0, 3671, &catalog).unwrap();
    let player = state.player(0).unwrap();
    assert_eq!(player.equipment.weapon, Some(3502));
    assert_eq!(player.equipment.accessories, [Some(3671), Some(3671)]);
    assert_eq!(player.effective_stats.integer("CA_PHYSICAL"), 44);
    assert_eq!((player.hp, player.max_hp), (210, 310));
    assert_eq!(state.equipment_count(3501), 3);
    state.add_player_equip(0, 3672, &catalog).unwrap();
    assert_eq!(
        state.player(0).unwrap().equipment.accessories,
        [Some(3672), Some(3671)]
    );
    assert_eq!(state.player(0).unwrap().max_hp, 280);
    assert!(state.add_player_equip(0, 123, &catalog).is_err());
    let restored: Pal4PersistentState =
        serde_json::from_str(&serde_json::to_string(&state).unwrap()).unwrap();
    assert_eq!(
        restored.player(0).unwrap().equipment,
        state.player(0).unwrap().equipment
    );
    assert_eq!(
        restored.player(0).unwrap().effective_stats,
        state.player(0).unwrap().effective_stats
    );
    assert_eq!(restored.equipment_count(3501), 3);
}

#[test]
fn property_base_order_and_recency_have_distinct_saved_stack_lifetimes() {
    use crate::openpal4::gameplay::PropertyDefinition;
    let mut catalog = catalog();
    for id in 3000..3008 {
        catalog.properties.insert(
            id,
            PropertyDefinition {
                id,
                name: String::new(),
                description: String::new(),
                detail: String::new(),
                category: 0,
                ai_cmd_type: 0,
                target: 1,
                model: String::new(),
                texture: String::new(),
                usable_by: [true; 4],
                usable_in_menu: true,
                droppable: true,
                price: 0,
                skill_id: 0,
            },
        );
    }
    let mut state = Pal4PersistentState::new(PAL4_APP_NAME.into());
    for id in 3000..3008 {
        let count = if id == 3000 { 99 } else { 2 };
        state.add_property(id, count, &catalog).unwrap();
    }
    let original_order: Vec<_> = (3000..3008).rev().collect();
    assert_eq!(
        state.property_inventory_ids().collect::<Vec<_>>(),
        original_order
    );
    assert_eq!(
        state.recent_inventory_ids(false),
        [3007, 3006, 3005, 3004, 3003, 3002]
    );
    state.add_property(3003, 100, &catalog).unwrap();
    state.add_property(3003, 1, &catalog).unwrap();
    assert_eq!(state.equipment_count(3003), 99);
    assert_eq!(
        state.property_inventory_ids().collect::<Vec<_>>(),
        original_order
    );
    assert_eq!(
        state.recent_inventory_ids(false),
        [3003, 3007, 3006, 3005, 3004, 3002]
    );
    state.add_property(3003, -1, &catalog).unwrap();
    assert_eq!(state.recent_inventory_ids(false)[0], 3003);
    assert_eq!(
        state.property_inventory_ids().collect::<Vec<_>>(),
        original_order
    );
    state.add_property(3003, -98, &catalog).unwrap();
    state.add_property(3000, 0, &catalog).unwrap();
    let mut restored: Pal4PersistentState =
        serde_json::from_str(&serde_json::to_string(&state).unwrap()).unwrap();
    assert_eq!(
        restored.recent_inventory_ids(false),
        [3007, 3006, 3005, 3004, 3002]
    );
    assert_eq!(
        restored.property_inventory_ids().collect::<Vec<_>>(),
        [3007, 3006, 3005, 3004, 3002, 3001, 3000]
    );
    restored.add_property(3003, 1, &catalog).unwrap();
    assert_eq!(
        restored.property_inventory_ids().collect::<Vec<_>>(),
        [3003, 3007, 3006, 3005, 3004, 3002, 3001, 3000]
    );
    let unchanged = serde_json::to_value(&restored).unwrap();
    assert!(restored.add_property(9999, 1, &catalog).is_err());
    restored.add_property(3003, 0, &catalog).unwrap();
    assert_eq!(serde_json::to_value(&restored).unwrap(), unchanged);
    assert_eq!(
        restored.recent_inventory_ids(false),
        [3003, 3007, 3006, 3005, 3004, 3002]
    );
    restored.add_property(3000, 1, &catalog).unwrap();
    assert_eq!(restored.equipment_count(3000), 99);
    assert_eq!(
        restored.recent_inventory_ids(false),
        [3000, 3003, 3007, 3006, 3005, 3004]
    );
}

#[test]
fn equipment_recency_counts_grants_not_transfers_and_persists_rage() {
    let catalog = catalog();
    let mut state = Pal4PersistentState::new(PAL4_APP_NAME.into());
    state.initialize_players(&catalog).unwrap();
    state.add_equipment(3502, 1);
    state.add_equipment(3501, 6);
    assert_eq!(state.recent_inventory_ids(true), [3501]);
    state.add_equipment(3671, 1);
    assert_eq!(state.recent_inventory_ids(true), [3671, 3501]);
    state.equip_from_inventory(0, 3501, &catalog).unwrap();
    state.equip_from_inventory(0, 3502, &catalog).unwrap();
    assert_eq!(state.recent_inventory_ids(true), [3671, 3501]);
    state.player_mut(1).in_team = true;
    state.player_mut(2).rage = 37;
    state.restore_party_rage();
    let restored: Pal4PersistentState =
        serde_json::from_str(&serde_json::to_string(&state).unwrap()).unwrap();
    assert_eq!(restored.player(0).unwrap().rage, 100);
    assert_eq!(restored.player(1).unwrap().rage, 100);
    assert_eq!(restored.player(2).unwrap().rage, 37);
    assert_eq!(restored.recent_inventory_ids(true), [3671, 3501]);
}

#[test]
fn recent_equipment_distinguishes_equipped_new_copies_from_old_backpack_copies() {
    let catalog = catalog();
    let mut state = Pal4PersistentState::new(PAL4_APP_NAME.into());
    state.initialize_players(&catalog).unwrap();
    state.add_equipment(3501, 1);
    state.add_player_equip(0, 3502, &catalog).unwrap();
    state.add_player_equip(0, 3501, &catalog).unwrap();
    assert_eq!(state.recent_inventory_ids(true), [3502, 3501]);
    state.equip_from_inventory(0, 3502, &catalog).unwrap();
    assert_eq!(state.recent_inventory_ids(true), [3501]);
    state.remove_equipment(3501, 2);
    assert!(state.recent_inventory_ids(true).is_empty());
    state.add_player_equip(0, 3501, &catalog).unwrap();
    assert_eq!(state.recent_inventory_ids(true), [3502]);
}

fn backpack_handles(state: &mut Pal4PersistentState, catalog: &GameplayCatalog) -> Vec<(u64, i32)> {
    state
        .backpack_equipment_ranges(catalog)
        .into_iter()
        .flat_map(|(range, id)| range.map(move |handle| (handle, id)))
        .collect()
}

#[test]
fn equipment_sale_removes_the_selected_copy_and_rejects_reusing_its_handle() {
    let mut catalog = catalog();
    catalog.equipment.get_mut(&3501).unwrap().price = 19;
    let mut state = Pal4PersistentState::new(PAL4_APP_NAME.into());
    state.add_equipment(3501, 2);
    let handles = backpack_handles(&mut state, &catalog);
    let [(first, 3501), (second, 3501)] = handles.as_slice() else {
        panic!("expected two distinct backpack rows for the same equipment");
    };
    assert_ne!(first, second);
    state.sell_equipment_instance(*second, &catalog).unwrap();
    assert_eq!(backpack_handles(&mut state, &catalog), [(*first, 3501)]);
    assert_eq!(state.equipment_count(3501), 1);
    assert_eq!(state.money(), catalog.equipment[&3501].price / 4);
    let before = serde_json::to_value(&state).unwrap();
    assert!(state.sell_equipment_instance(*second, &catalog).is_err());
    assert_eq!(serde_json::to_value(&state).unwrap(), before);
}

#[test]
fn scripted_equipment_remove_erases_the_oldest_eligible_copy_not_the_recent_one() {
    let catalog = catalog();
    let mut state = Pal4PersistentState::new(PAL4_APP_NAME.into());
    state.initialize_players(&catalog).unwrap();
    state.add_player_equip(0, 3501, &catalog).unwrap();
    let worn = state.player(0).unwrap().equipment_instances[0].unwrap();
    state.add_equipment(3501, 8);
    let before = backpack_handles(&mut state, &catalog);
    let (oldest, _) = before[0];
    state.forged_instances.insert(
        oldest,
        ForgedEquipmentInstance {
            id: oldest,
            item_id: 3501,
            ..Default::default()
        },
    );
    assert!(state.remove_first_script_equipment(3501));
    assert_eq!(backpack_handles(&mut state, &catalog), before[1..]);
    assert!(!state.forged_instances.contains_key(&oldest));
    assert_eq!(state.player(0).unwrap().equipment_instances[0], Some(worn));
}

#[test]
fn scripted_equipment_remove_retains_inactive_reference_until_rejoin_without_resurrection() {
    let catalog = catalog();
    let mut state = Pal4PersistentState::new(PAL4_APP_NAME.into());
    state.initialize_players(&catalog).unwrap();
    state.add_player_equip(1, 3501, &catalog).unwrap();
    let old = state.player(1).unwrap().equipment_instances[0].unwrap();
    state.add_equipment(3501, 1);
    let backpack = backpack_handles(&mut state, &catalog);
    assert!(state.remove_first_script_equipment(3501));
    assert_eq!(backpack_handles(&mut state, &catalog), backpack);
    assert_eq!(state.player(1).unwrap().equipment_instances[0], Some(old));
    assert_eq!(state.player(1).unwrap().equipment.weapon, Some(3501));
    assert_eq!(state.equipped_item_at(1, 0), None);

    let mut restored: Pal4PersistentState =
        serde_json::from_value(serde_json::to_value(&state).unwrap()).unwrap();
    assert!(
        restored
            .change_script_team_membership(1, true, &catalog)
            .unwrap()
    );
    assert_eq!(restored.player(1).unwrap().equipment_instances[0], None);
    assert_eq!(restored.player(1).unwrap().equipment.weapon, None);
    assert_eq!(backpack_handles(&mut restored, &catalog), backpack);

    state.add_player_equip(1, 3501, &catalog).unwrap();
    assert_eq!(backpack_handles(&mut state, &catalog), backpack);
    assert_ne!(state.player(1).unwrap().equipment_instances[0], Some(old));
}

#[test]
fn scripted_equipment_remove_protects_an_instance_referenced_by_any_active_role() {
    let catalog = catalog();
    let mut state = Pal4PersistentState::new(PAL4_APP_NAME.into());
    state.initialize_players(&catalog).unwrap();
    state.add_player_equip(0, 3501, &catalog).unwrap();
    let worn = state.player(0).unwrap().equipment_instances[0];
    state.player_mut(1).equipment.weapon = Some(3501);
    state.player_mut(1).equipment_instances[0] = worn;

    assert!(!state.remove_first_script_equipment(3501));
    state.add_equipment(3501, 1);
    assert!(state.remove_first_script_equipment(3501));
    assert_eq!(state.equipment_count(3501), 0);
    assert_eq!(state.equipped_item_at(0, 0), Some(3501));
    assert_eq!(state.equipped_item_at(1, 0), Some(3501));
}

#[test]
fn sale_keeps_a_forged_copy_when_its_plain_twin_is_selected_and_refuses_equipped_handles() {
    let catalog = catalog();
    let mut state = Pal4PersistentState::new(PAL4_APP_NAME.into());
    state.initialize_players(&catalog).unwrap();
    state.add_equipment(3671, 2);
    state.equip_from_inventory(0, 3671, &catalog).unwrap();
    let forged = state.player(0).unwrap().equipment_instances[4].unwrap();
    state.forged_instances.insert(
        forged,
        ForgedEquipmentInstance {
            id: forged,
            item_id: 3671,
            ..Default::default()
        },
    );
    let [(plain, 3671)] = backpack_handles(&mut state, &catalog)[..] else {
        panic!("equipped instance must not be listed");
    };
    assert!(state.sell_equipment_instance(forged, &catalog).is_err());
    state.unequip_to_inventory(0, 4, &catalog).unwrap();
    state.sell_equipment_instance(plain, &catalog).unwrap();
    assert_eq!(
        state.backpack_forged_instance(3671).map(|item| item.id),
        Some(forged)
    );
    state.sell_equipment_instance(forged, &catalog).unwrap();
    assert!(state.backpack_forged_instance(3671).is_none());
    assert_eq!(state.equipment_count(3671), 0);
}

#[test]
fn legacy_backpack_migration_preserves_retained_handles_and_persists_the_new_ones() {
    let catalog = catalog();
    let mut state = Pal4PersistentState::new(PAL4_APP_NAME.into());
    state.initialize_players(&catalog).unwrap();
    state.add_player_equip(0, 3671, &catalog).unwrap();
    let forged = state.player(0).unwrap().equipment_instances[4].unwrap();
    state.forged_instances.insert(
        forged,
        ForgedEquipmentInstance {
            id: forged,
            item_id: 3671,
            ..Default::default()
        },
    );
    state.unequip_to_inventory(0, 4, &catalog).unwrap();
    state.add_equipment(3501, 9);
    state.equip_from_inventory(0, 3501, &catalog).unwrap();
    let equipped = state.player(0).unwrap().equipment_instances[0].unwrap();
    let retained: Vec<_> = state
        .recent_equipment
        .iter()
        .map(|item| item.instance)
        .filter(|&handle| handle != equipped)
        .collect();
    let mut legacy = serde_json::to_value(&state).unwrap();
    legacy.as_object_mut().unwrap().remove("backpack_equipment");
    legacy
        .as_object_mut()
        .unwrap()
        .remove("next_equipment_instance");
    let mut state: Pal4PersistentState = serde_json::from_value(legacy.clone()).unwrap();
    let mut second_load: Pal4PersistentState = serde_json::from_value(legacy).unwrap();
    state.restore_equipment_handle_cursor().unwrap();
    second_load.restore_equipment_handle_cursor().unwrap();
    let handles = backpack_handles(&mut state, &catalog);
    assert_eq!(handles.len(), 9);
    assert!(handles.contains(&(forged, 3671)));
    assert_eq!(handles, backpack_handles(&mut second_load, &catalog));
    assert!(
        retained
            .iter()
            .all(|&handle| handles.contains(&(handle, 3501)))
    );
    assert!(!handles.contains(&(equipped, 3501)));
    let synthetic = handles
        .iter()
        .find(|(handle, id)| *id == 3501 && !retained.contains(handle))
        .unwrap()
        .0;
    state.sell_equipment_instance(synthetic, &catalog).unwrap();
    let mut restored: Pal4PersistentState =
        serde_json::from_value(serde_json::to_value(&state).unwrap()).unwrap();
    assert_eq!(
        backpack_handles(&mut restored, &catalog),
        handles
            .into_iter()
            .filter(|(handle, _)| *handle != synthetic)
            .collect::<Vec<_>>()
    );
}

#[test]
fn script_team_appends_and_compacts_by_existing_signed_rank_without_changing_leader() {
    let catalog = catalog();
    let mut state = Pal4PersistentState::new(PAL4_APP_NAME.to_string());
    state.set_leader(2);
    for (slot, rank) in [(0, 12), (2, -1), (3, 4)] {
        state.set_in_team(slot, true);
        state.player_mut(slot).team_rank = Some(rank);
    }
    let change = |state: &mut Pal4PersistentState, slot, joining| {
        state
            .change_script_team_membership(slot, joining, &catalog)
            .unwrap()
    };
    assert!(change(&mut state, 1, true));
    let ranks = |state: &Pal4PersistentState| {
        std::array::from_fn::<_, PLAYER_COUNT, _>(|role| state.player(role).unwrap().team_rank)
    };
    assert_eq!(ranks(&state), [Some(2), Some(3), Some(0), Some(1)]);
    assert!(!change(&mut state, 1, true));
    let mut state: Pal4PersistentState =
        serde_json::from_str(&serde_json::to_string(&state).unwrap()).unwrap();
    assert!(change(&mut state, 3, false));
    assert_eq!(ranks(&state), [Some(1), Some(2), Some(0), Some(1)]);
    assert!(!state.player(3).unwrap().in_team);
    assert!(!change(&mut state, 3, false));
    assert_eq!(state.leader(), 2);
}

#[test]
fn script_team_join_clears_missing_and_owned_equipment_but_not_distinct_copies() {
    let catalog = catalog();
    let mut state = Pal4PersistentState::new(PAL4_APP_NAME.to_string());
    state.initialize_players(&catalog).unwrap();
    state.add_player_equip(0, 3501, &catalog).unwrap();
    state.add_player_equip(0, 3671, &catalog).unwrap();
    state.add_player_equip(1, 3501, &catalog).unwrap();
    let owned = state.player(0).unwrap().equipment_instances[4];
    let distinct = state.player(1).unwrap().equipment_instances[0];
    assert_ne!(state.player(0).unwrap().equipment_instances[0], distinct);
    state.player_mut(1).equipment.accessories[0] = Some(3671);
    state.player_mut(1).equipment_instances[4] = owned;
    state.player_mut(1).equipment.head = Some(9999);
    state.player_mut(1).equipment.accessories[1] = Some(3672);

    assert!(
        state
            .change_script_team_membership(1, true, &catalog)
            .unwrap()
    );
    let joined = state.player(1).unwrap();
    assert_eq!(joined.equipment.weapon, Some(3501));
    assert_eq!(joined.equipment_instances[0], distinct);
    assert_eq!(joined.equipment.accessories, [None, Some(3672)]);
    assert_eq!(joined.equipment_instances[4], None);
    assert_eq!(joined.equipment.head, None);
    assert_eq!(state.player(0).unwrap().equipment_instances[4], owned);
    assert_eq!(state.equipment_count(3671), 0);

    state.player_mut(1).equipment.head = Some(9999);
    assert!(
        state
            .change_script_team_membership(1, false, &catalog)
            .unwrap()
    );
    assert_eq!(state.player(1).unwrap().equipment.head, Some(9999));
}

#[test]
fn percentages_target_all_characters_but_full_restoration_targets_only_party() {
    let catalog = catalog();
    let mut state = Pal4PersistentState::new(PAL4_APP_NAME.to_string());
    state.initialize_players(&catalog).unwrap();
    state.set_in_team(1, true);
    state.set_player_resource_percent(-1, -1, 50);
    for slot in 0..PLAYER_COUNT {
        let player = state.player(slot).unwrap();
        assert_eq!((player.hp, player.mp), (105, 15));
    }
    state.restore_party_resources(true);
    state.restore_party_resources(false);
    assert_eq!(
        (state.player(1).unwrap().hp, state.player(1).unwrap().mp),
        (210, 30)
    );
    assert_eq!(
        (state.player(2).unwrap().hp, state.player(2).unwrap().mp),
        (105, 15)
    );
    state.set_player_resource_percent(2, 0, 200);
    state.set_player_resource_percent(2, 1, -10);
    assert_eq!(
        (state.player(2).unwrap().hp, state.player(2).unwrap().mp),
        (210, 0)
    );
    let before = serde_json::to_string(&state.player(2)).unwrap();
    state.set_player_resource_percent(2, 9, 0);
    state.set_player_resource_percent(99, -1, 0);
    state.set_in_team(99, true);
    assert_eq!(serde_json::to_string(&state.player(2)).unwrap(), before);
    assert!(state.player(99).is_none());
}

#[test]
fn inventory_arithmetic_cannot_overflow_or_create_negative_stacks() {
    let mut state = Pal4PersistentState::new(PAL4_APP_NAME.to_string());
    state.add_equipment(3501, i32::MAX);
    state.add_equipment(3501, 1);
    assert_eq!(state.equipment_count(3501), i32::MAX);
    let ranges = state.backpack_equipment_ranges(&catalog());
    assert_eq!(ranges, [(0..=i32::MAX as u64 - 1, 3501)]);
    state.remove_equipment(3501, i32::MAX);
    assert!(!state.has_equipment(3501));
    assert!(state.inventory_iter().next().is_none());
}

#[test]
fn backpack_equipping_checks_eligibility_and_swaps_owned_copies_atomically() {
    let mut catalog = catalog();
    catalog.equipment.get_mut(&3502).unwrap().level_limits[0] = 2;
    let mut state = Pal4PersistentState::new(PAL4_APP_NAME.to_string());
    state.initialize_players(&catalog).unwrap();
    state.add_player_equip(0, 3501, &catalog).unwrap();
    state.add_equipment(3502, 1);
    assert!(state.equip_from_inventory(0, 3502, &catalog).is_err());
    assert!(state.equip_from_inventory(1, 3502, &catalog).is_err());
    assert!(state.equip_from_inventory(99, 3502, &catalog).is_err());
    assert_eq!(state.equipment_count(3502), 1);
    assert_eq!(state.player(0).unwrap().equipment.weapon, Some(3501));

    state.set_player_level(0, 2, &catalog).unwrap();
    state.equip_from_inventory(0, 3502, &catalog).unwrap();
    assert_eq!(state.player(0).unwrap().equipment.weapon, Some(3502));
    assert_eq!(state.equipment_count(3501), 1);
    assert_eq!(state.equipment_count(3502), 0);
    assert_eq!(
        state
            .player(0)
            .unwrap()
            .effective_stats
            .integer("CA_PHYSICAL"),
        50
    );
    assert!(state.equip_from_inventory(0, 3502, &catalog).is_err());

    state.add_equipment(3501, 1);
    state.add_equipment(3502, i32::MAX);
    let before = serde_json::to_string(state.player(0).unwrap()).unwrap();
    assert!(state.equip_from_inventory(0, 3501, &catalog).is_err());
    assert_eq!(
        serde_json::to_string(state.player(0).unwrap()).unwrap(),
        before
    );
    assert_eq!(state.equipment_count(3501), 2);
    assert_eq!(state.equipment_count(3502), i32::MAX);
}

#[test]
fn summary_with_scene_and_block() {
    let mut state = Pal4PersistentState::new("OpenPAL4".to_string());
    state.set_scene("m01".to_string(), "1".to_string());
    state.add_quest_percentage(42);
    assert_eq!(state.summary(), "m01/1 - Quest 42%");
}

#[test]
fn magic_learning_rules_points_affinity_mastery_and_persistence() {
    use crate::openpal4::gameplay::MagicDefinition;
    let mut catalog = catalog();
    catalog.magics.insert(
        5000,
        MagicDefinition {
            id: 5000,
            name: "冰咒".into(),
            description: "desc".into(),
            prop: "prop".into(),
            element: 0,
            need_total_used_point: 0,
            need_point: 5,
            parent_magic: 0,
            attached_skill: 7500,
            consumed_mp: 15,
            target: 2,
            ai_cmd_type: 0,
        },
    );
    catalog.magics.insert(
        5001,
        MagicDefinition {
            id: 5001,
            name: "雨润".into(),
            description: "desc".into(),
            prop: "prop".into(),
            element: 0,
            need_total_used_point: 5,
            need_point: 5,
            parent_magic: 0,
            attached_skill: 7501,
            consumed_mp: 25,
            target: 1,
            ai_cmd_type: 2,
        },
    );
    catalog.magics.insert(
        5030,
        MagicDefinition {
            id: 5030,
            name: "冰刺".into(),
            description: "enemy".into(),
            prop: "enemy".into(),
            element: 0,
            need_total_used_point: 0,
            need_point: 0,
            parent_magic: 0,
            attached_skill: 0,
            consumed_mp: 0,
            target: 2,
            ai_cmd_type: 0,
        },
    );

    let mut state = Pal4PersistentState::new(PAL4_APP_NAME.to_string());
    state.initialize_players(&catalog).unwrap();
    assert!(state.magic_elements_granted());
    assert!(state.magic_learn_granted());
    state.grant_magic_system(false, false);
    assert!(!state.magic_elements_granted());
    assert!(!state.magic_learn_granted());
    state.grant_magic_system(true, false);
    assert!(state.magic_elements_granted());
    assert!(!state.magic_learn_granted());

    // Native 0x584580: level + 4 for Tianhe/Lingsha/Ziying, level + 9 for Mengli (role 2).
    assert_eq!(state.magic_total_points(0), 5);
    assert_eq!(state.magic_total_points(1), 5);
    assert_eq!(state.magic_total_points(2), 10);
    assert_eq!(state.magic_total_points(3), 5);
    assert!(!state.any_party_magic_mastered());

    // Prerequisite, absent role, and enemy spell (need_point == 0) are rejected.
    assert!(!state.learn_magic(0, 5001, &catalog));
    assert!(!state.learn_magic(2, 5000, &catalog));
    assert!(!state.learn_magic(0, 5030, &catalog));

    // Tianhe learns 5000 (costs 5 -> 0 remaining, EFE_WATER += 5, mastery becomes true).
    let water_before = state
        .player(0)
        .unwrap()
        .effective_stats
        .integer("EFE_WATER");
    assert!(state.learn_magic(0, 5000, &catalog));
    assert!(state.magic_is_learned(0, 5000));
    assert_eq!(state.magic_element_used_points(0, 0), 5);
    assert_eq!(state.magic_remaining_points(0), 0);
    assert_eq!(
        state
            .player(0)
            .unwrap()
            .effective_stats
            .integer("EFE_WATER"),
        water_before + 5
    );
    assert!(state.any_party_magic_mastered());

    // Duplicate learn and insufficient points for tier 2 are rejected.
    assert!(!state.learn_magic(0, 5000, &catalog));
    assert!(!state.learn_magic(0, 5001, &catalog));

    // Mengli joins at level 1 with 10 points -> can learn both 5000 and 5001.
    state.set_in_team(2, true);
    assert!(state.learn_magic(2, 5000, &catalog));
    assert!(state.learn_magic(2, 5001, &catalog));
    assert_eq!(state.magic_element_used_points(2, 0), 10);
    assert_eq!(state.magic_remaining_points(2), 0);

    // Leveling up preserves learned magic element affinities.
    state.set_player_level(0, 2, &catalog).unwrap();
    assert_eq!(state.magic_total_points(0), 6);
    assert_eq!(state.magic_remaining_points(0), 1);
    assert_eq!(
        state
            .player(0)
            .unwrap()
            .effective_stats
            .integer("EFE_WATER"),
        catalog.levels[&(0, 2)].stats.integer("EFE_WATER") + 5
    );

    // Save/reload JSON round-trip preserves grants, learned spells, and investments.
    let json = serde_json::to_string(&state).unwrap();
    let restored: Pal4PersistentState = serde_json::from_str(&json).unwrap();
    assert!(restored.magic_elements_granted());
    assert!(!restored.magic_learn_granted());
    assert!(restored.magic_is_learned(0, 5000));
    assert!(restored.magic_is_learned(2, 5001));
    assert_eq!(restored.magic_element_used_points(2, 0), 10);
    assert!(restored.any_party_magic_mastered());
}

#[test]
fn unequipping_preserves_instances_and_recency_and_clamps_resources_after_reload() {
    let catalog = catalog();
    let mut state = Pal4PersistentState::new(PAL4_APP_NAME.into());
    state.initialize_players(&catalog).unwrap();
    for id in [3501, 3671, 3672] {
        state.add_player_equip(0, id, &catalog).unwrap();
    }
    state.player_mut(0).hp = 280;
    let first_instance = state.player(0).unwrap().equipment_instances[4];
    state.unequip_to_inventory(0, 5, &catalog).unwrap();
    assert_eq!(
        state.player(0).unwrap().equipment.accessories,
        [Some(3671), None]
    );
    assert_eq!(
        state.player(0).unwrap().equipment_instances[4],
        first_instance
    );
    assert_eq!(
        (state.player(0).unwrap().hp, state.player(0).unwrap().max_hp),
        (260, 260)
    );
    assert_eq!(state.equipment_count(3672), 1);
    assert_eq!(state.recent_inventory_ids(true), [3672]);
    let mut restored: Pal4PersistentState =
        serde_json::from_value(serde_json::to_value(&state).unwrap()).unwrap();
    restored.unequip_to_inventory(0, 4, &catalog).unwrap();
    assert_eq!(
        restored.player(0).unwrap().equipment.accessories,
        [None, None]
    );
    assert_eq!(
        (
            restored.player(0).unwrap().hp,
            restored.player(0).unwrap().max_hp
        ),
        (210, 210)
    );
    assert_eq!(restored.recent_inventory_ids(true), [3672, 3671]);
    let before = serde_json::to_value(&restored).unwrap();
    for (role, position) in [(0, 0), (0, 4), (1, 4), (99, 4), (0, 6)] {
        assert!(
            restored
                .unequip_to_inventory(role, position, &catalog)
                .is_err()
        );
        assert_eq!(serde_json::to_value(&restored).unwrap(), before);
    }
    state.add_equipment(3671, i32::MAX);
    let before = serde_json::to_value(&state).unwrap();
    assert!(state.unequip_to_inventory(0, 4, &catalog).is_err());
    assert_eq!(serde_json::to_value(&state).unwrap(), before);
    restored.player_mut(0).equipment.head = Some(9999);
    let before = serde_json::to_value(&restored).unwrap();
    assert!(restored.unequip_to_inventory(0, 1, &catalog).is_err());
    assert_eq!(serde_json::to_value(&restored).unwrap(), before);
}

#[test]
fn summary_with_scene_no_block() {
    let mut state = Pal4PersistentState::new("OpenPAL4".to_string());
    state.set_scene("m01".to_string(), String::new());
    assert_eq!(state.summary(), "m01 - Quest 0%");
}

#[test]
fn summary_without_scene() {
    let state = Pal4PersistentState::new("OpenPAL4".to_string());
    assert_eq!(state.summary(), "Quest 0%");
}

#[test]
fn camera_transform_survives_json_round_trip() {
    let mut transform = Transform::new();
    transform
        .set_position(&Vec3::new(12.0, 34.0, 56.0))
        .look_at(&Vec3::new(0.0, 5.0, 0.0));

    let mut state = Pal4PersistentState::new("OpenPAL4".to_string());
    state.set_camera(Some(transform.clone()));

    let json = serde_json::to_string(&state).unwrap();
    let restored: Pal4PersistentState = serde_json::from_str(&json).unwrap();

    let restored_cam = restored.camera().expect("camera persisted");
    // The full 4x4 matrix (position + orientation) must match
    // exactly so the loaded view is identical to the saved one.
    let a = restored_cam.matrix();
    let b = transform.matrix();
    for r in 0..4 {
        for c in 0..4 {
            assert_eq!(a[r][c], b[r][c], "matrix mismatch at [{}][{}]", r, c);
        }
    }
}

#[test]
fn camera_defaults_to_none_for_legacy_saves() {
    // A save JSON without the `camera` field (older format) must
    // still deserialize, leaving the camera unset so the loaded
    // scene keeps its default view.
    let json = r#"{"app_name":"OpenPAL4","scene_name":"m01","block_name":"1"}"#;
    let state: Pal4PersistentState = serde_json::from_str(json).unwrap();
    assert!(state.camera().is_none());
}

#[test]
fn new_game_starts_player_locked() {
    // A fresh playthrough must start control-locked so the new-game
    // opening cutscene runs before the player gets control. This is
    // also the value `giNewGame` resets to (it calls `new`).
    let state = Pal4PersistentState::new("OpenPAL4".to_string());
    assert!(state.player_locked());
}

#[test]
fn legacy_save_without_player_locked_deserializes_unlocked() {
    // The `new()` default (locked) must NOT leak into deserialization:
    // older saves that predate the `player_locked` field were taken
    // during free movement, so the serde default keeps them
    // controllable (`false`) after load.
    let json = r#"{"app_name":"OpenPAL4","scene_name":"m01","block_name":"1"}"#;
    let state: Pal4PersistentState = serde_json::from_str(json).unwrap();
    assert!(!state.player_locked());
}
#[test]
fn save_publication_overwrites_atomically_and_preserves_previous_file_on_failure() {
    let dir = std::env::temp_dir().join(format!(
        "yaobow-pal4-save-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let path = dir.join("1.json");
    let mut state = Pal4PersistentState::new(PAL4_APP_NAME.into());
    state.set_scene("M02".into(), "1".into());
    state.save_to_path(&path).unwrap();
    state.add_money(123);
    state.save_to_path(&path).unwrap();
    let content = std::fs::read(&path).unwrap();
    let restored: Pal4PersistentState = serde_json::from_slice(&content).unwrap();
    assert_eq!(restored.money(), 123);
    let temporary = path.with_extension(format!("json.{}.tmp", std::process::id()));
    std::fs::create_dir(&temporary).unwrap();
    state.add_money(333);
    assert!(state.save_to_path(&path).is_err());
    assert_eq!(std::fs::read(&path).unwrap(), content);
    std::fs::remove_dir(&temporary).unwrap();
    std::fs::remove_file(&path).unwrap();
    std::fs::remove_dir(&dir).unwrap();
}

#[test]
fn equipment_comparison_preserves_magic_affinity_and_unrelated_forged_bonuses() {
    let mut catalog = GameplayCatalog::default();
    let mut weapon_a_stats = CharacterStats::default();
    weapon_a_stats.integers.insert("CA_PHYSICAL".into(), 20);
    catalog.equipment.insert(
        3501,
        EquipmentDefinition {
            id: 3501,
            kind: EquipmentType::Sword,
            name: "剑甲".into(),
            description: String::new(),
            model: String::new(),
            texture: String::new(),
            level_limits: [1, 0, 0, 0],
            price: 100,
            skill_id: 0,
            forge_potential: 3,
            ling_info: String::new(),
            stats: weapon_a_stats,
        },
    );
    let mut weapon_b_stats = CharacterStats::default();
    weapon_b_stats.integers.insert("CA_PHYSICAL".into(), 30);
    catalog.equipment.insert(
        3502,
        EquipmentDefinition {
            id: 3502,
            kind: EquipmentType::Sword,
            name: "剑乙".into(),
            description: String::new(),
            model: String::new(),
            texture: String::new(),
            level_limits: [1, 0, 0, 0],
            price: 200,
            skill_id: 0,
            forge_potential: 3,
            ling_info: String::new(),
            stats: weapon_b_stats,
        },
    );
    let mut body_stats = CharacterStats::default();
    body_stats.integers.insert("CA_TOUGHNESS".into(), 15);
    catalog.equipment.insert(
        3586,
        EquipmentDefinition {
            id: 3586,
            kind: EquipmentType::Body,
            name: "布衣".into(),
            description: String::new(),
            model: String::new(),
            texture: String::new(),
            level_limits: [1, 0, 0, 0],
            price: 100,
            skill_id: 0,
            forge_potential: 3,
            ling_info: String::new(),
            stats: body_stats,
        },
    );
    catalog.magics.insert(
        5000,
        crate::openpal4::gameplay::MagicDefinition {
            id: 5000,
            name: "冰咒".into(),
            description: String::new(),
            prop: String::new(),
            element: 0,
            need_point: 5,
            need_total_used_point: 0,
            parent_magic: 0,
            attached_skill: 0,
            consumed_mp: 15,
            target: 0,
            ai_cmd_type: 0,
        },
    );
    let mut weapon_forge_bonus = CharacterStats::default();
    weapon_forge_bonus.integers.insert("CA_PHYSICAL".into(), 12);
    catalog.prescriptions.insert(
        8000,
        crate::openpal4::gameplay::PrescriptionDefinition {
            id: 8000,
            name: String::new(),
            description: String::new(),
            property: String::new(),
            kind: 1,
            equip_types: [true; 7],
            product_id: 0,
            need_potential: 1,
            skill_id: 0,
            price: 0,
            materials: [(0, 0); 4],
            bonus_stats: weapon_forge_bonus,
        },
    );
    let mut body_forge_bonus = CharacterStats::default();
    body_forge_bonus.integers.insert("CA_TOUGHNESS".into(), 10);
    catalog.prescriptions.insert(
        8001,
        crate::openpal4::gameplay::PrescriptionDefinition {
            id: 8001,
            name: String::new(),
            description: String::new(),
            property: String::new(),
            kind: 1,
            equip_types: [true; 7],
            product_id: 0,
            need_potential: 1,
            skill_id: 0,
            price: 0,
            materials: [(0, 0); 4],
            bonus_stats: body_forge_bonus,
        },
    );

    let mut state = Pal4PersistentState::new(PAL4_APP_NAME.into());
    state.player_mut(0).in_team = true;
    state.player_mut(0).level = 5;
    state.add_equipment(3501, 2);
    state.add_equipment(3502, 1);
    state.add_equipment(3586, 1);
    state.equip_from_inventory(0, 3501, &catalog).unwrap();
    state.equip_from_inventory(0, 3586, &catalog).unwrap();
    assert!(state.learn_magic(0, 5000, &catalog));
    state.grant_smith_system(true, true, true, true);
    state.add_prescription(8000);
    state.add_prescription(8001);
    let random = Pal4CrtRandom::new();
    assert!(state.apply_smith_to_equipped(0, 0, 8000, &catalog, &random));
    assert!(state.apply_smith_to_equipped(0, 2, 8001, &catalog, &random));

    // Magic affinity (EFE_WATER +5) and unrelated forged body (+10 CA_TOUGHNESS)
    // must remain 0 delta when comparing a weapon candidate.
    assert_eq!(
        state.compare_equipment_stat(0, 3502, "EFE_WATER", &catalog),
        0
    );
    assert_eq!(
        state.compare_equipment_stat(0, 3502, "CA_TOUGHNESS", &catalog),
        0
    );
    // Replacing forged weapon 3501 (20 + 12 = 32) with plain 3502 (30) is -2,
    // and with plain 3501 (20) is -12.
    assert_eq!(
        state.compare_equipment_stat(0, 3502, "CA_PHYSICAL", &catalog),
        -2
    );
    assert_eq!(
        state.compare_equipment_stat(0, 3501, "CA_PHYSICAL", &catalog),
        -12
    );

    state.equip_from_inventory(0, 3502, &catalog).unwrap();
    let forged = state.backpack_forged_instance(3501).unwrap().id;
    let plain = state
        .backpack_equipment_ranges(&catalog)
        .into_iter()
        .filter(|(_, item)| *item == 3501)
        .flat_map(|(handles, _)| handles)
        .find(|&handle| handle != forged)
        .unwrap();
    assert_eq!(
        state.project_equipment_delta(0, 3501, None, "CA_PHYSICAL", &catalog),
        -10
    );
    assert_eq!(
        state.project_equipment_delta(0, 3501, Some(plain), "CA_PHYSICAL", &catalog),
        -10
    );
    assert_eq!(
        state.project_equipment_delta(0, 3501, Some(forged), "CA_PHYSICAL", &catalog),
        2
    );
    assert_eq!(
        state.compare_equipment_stat(0, 3501, "CA_PHYSICAL", &catalog),
        2
    );
}

#[test]
fn smithery_spends_potential_and_materials_before_resolving_the_native_roll() {
    use crate::openpal4::gameplay::{PrescriptionDefinition, PropertyDefinition};
    let mut catalog = catalog();
    catalog.properties.insert(
        3100,
        PropertyDefinition {
            id: 3100,
            name: String::new(),
            description: String::new(),
            detail: String::new(),
            category: 0,
            ai_cmd_type: 0,
            target: 0,
            model: String::new(),
            texture: String::new(),
            usable_by: [false; 4],
            usable_in_menu: false,
            droppable: true,
            price: 0,
            skill_id: 0,
        },
    );
    let mut bonus = CharacterStats::default();
    bonus.integers.insert("CA_PHYSICAL".into(), 20);
    catalog.prescriptions.insert(
        8000,
        PrescriptionDefinition {
            id: 8000,
            name: String::new(),
            description: String::new(),
            property: String::new(),
            kind: 1,
            equip_types: [true; 7],
            product_id: 0,
            need_potential: 0,
            skill_id: 0,
            price: 20,
            materials: [(3100, 1), (3100, 1), (0, 0), (0, 0)],
            bonus_stats: bonus,
        },
    );

    for (remaining, seconds, succeeded, next_draw) in [
        (0, 80, true, 24),
        (-1, 83, true, 1),
        (-1, 22, false, 8),
        (-2, 52, true, 80),
        (-2, 83, false, 1),
        (-3, 21, true, 60),
        (-3, 52, false, 80),
        (-4, 82, true, 52),
        (-4, 21, false, 60),
        (-5, 51, true, 0),
        (-5, 82, false, 52),
        (-99, 51, true, 0),
        (-99, 82, false, 52),
    ] {
        catalog.prescriptions.get_mut(&8000).unwrap().need_potential = 3 - remaining;
        let mut state = Pal4PersistentState::new(PAL4_APP_NAME.into());
        state.player_mut(0).in_team = true;
        state.player_mut(0).level = 5;
        state.add_equipment(3501, 1);
        state.equip_from_inventory(0, 3501, &catalog).unwrap();
        state.grant_smith_system(false, true, false, false);
        state.add_prescription(8000);
        state.add_property(3100, 1, &catalog).unwrap();

        let random = Pal4CrtRandom::new();
        random.set_seed_override(Some(seconds));
        *random.state() = 0x1234_5678;
        assert!(!state.apply_smith_to_equipped(0, 0, 8000, &catalog, &random));
        assert_eq!(*random.state(), 0x1234_5678);
        assert_eq!(state.equipment_count(3100), 1);

        state.add_property(3100, 1, &catalog).unwrap();
        assert_eq!(
            state.apply_smith_to_equipped(0, 0, 8000, &catalog, &random),
            succeeded,
            "remaining={remaining}, seconds={seconds}"
        );
        assert_eq!(state.equipment_count(3100), 0);
        assert_eq!(state.money(), 0);
        assert_eq!(
            state.equipped_potential_remaining(0, 0, &catalog),
            remaining
        );
        let forged = state.equipped_forged_instance(0, 0).unwrap();
        assert_eq!(forged.smith_prescriptions.len(), usize::from(succeeded));
        assert_eq!(
            forged.bonus_stats.integers.get("CA_PHYSICAL").copied(),
            succeeded.then_some(20)
        );
        assert_eq!(random.script_integer(0, 100), next_draw);

        state.add_property(3100, 2, &catalog).unwrap();
        let after = *random.state();
        assert!(!state.apply_smith_to_equipped(0, 0, 8000, &catalog, &random));
        assert_eq!(*random.state(), after);
        assert_eq!(state.equipment_count(3100), 2);
    }
}

#[test]
fn forged_equipment_effect_combines_bonus_stats_and_native_ling_info() {
    let mut catalog = GameplayCatalog::default();
    catalog.game_strings.insert(0x0c, "武".into());
    catalog.game_strings.insert(0x54, "暴击".into());

    let mut base = CharacterStats::default();
    base.integers.insert("CA_PHYSICAL".into(), 10);
    catalog.equipment.insert(
        3501,
        EquipmentDefinition {
            id: 3501,
            kind: EquipmentType::Sword,
            name: "木剑".into(),
            description: String::new(),
            model: String::new(),
            texture: String::new(),
            level_limits: [1, 0, 0, 0],
            price: 100,
            skill_id: 0,
            forge_potential: 3,
            ling_info: "基础灵蕴".into(),
            stats: base,
        },
    );

    let mut forge_bonus = CharacterStats::default();
    forge_bonus.integers.insert("CA_PHYSICAL".into(), 15);
    forge_bonus
        .rates
        .insert("CA_ADDITIONAL_CRITICAL".into(), 0.25);
    catalog.prescriptions.insert(
        8100,
        crate::openpal4::gameplay::PrescriptionDefinition {
            id: 8100,
            name: "真武".into(),
            description: String::new(),
            property: "武+15 暴击+25%".into(),
            kind: 1,
            equip_types: [true; 7],
            product_id: 0,
            need_potential: 2,
            skill_id: 0,
            price: 0,
            materials: [(0, 0); 4],
            bonus_stats: forge_bonus,
        },
    );
    catalog.prescriptions.insert(
        8101,
        crate::openpal4::gameplay::PrescriptionDefinition {
            id: 8101,
            name: "武魂".into(),
            description: String::new(),
            property: "攻击力提升".into(),
            kind: 2,
            equip_types: [true; 7],
            product_id: 0,
            need_potential: 0,
            skill_id: 0,
            price: 0,
            materials: [(0, 0); 4],
            bonus_stats: CharacterStats::default(),
        },
    );

    let mut state = Pal4PersistentState::new(PAL4_APP_NAME.into());
    state.player_mut(0).in_team = true;
    state.player_mut(0).level = 5;
    state.add_equipment(3501, 1);
    state.equip_from_inventory(0, 3501, &catalog).unwrap();
    state.grant_smith_system(true, true, true, true);
    state.add_prescription(8100);
    state.add_prescription(8101);

    let equip_ref = &catalog.equipment[&3501];
    assert_eq!(
        catalog.format_equipment_effect(equip_ref),
        "武+10 <br/><colour red=0 green=0 blue=0 alpha=255>(基础灵蕴) </colour>"
    );

    let random = Pal4CrtRandom::new();
    assert!(state.apply_smith_to_equipped(0, 0, 8100, &catalog, &random));
    let after_smithery = *random.state();
    assert!(state.apply_smith_to_equipped(0, 0, 8101, &catalog, &random));
    assert_eq!(*random.state(), after_smithery);
    let forged = state.equipped_forged_instance(0, 0).unwrap();
    let extra = forged
        .magic_prescription
        .and_then(|id| catalog.prescriptions.get(&id))
        .map(|rx| rx.property.as_str());
    assert_eq!(
        catalog.format_equipment_effect_for(equip_ref, Some(&forged.bonus_stats), extra),
        "武+25 暴击+25% <br/><colour red=0 green=0 blue=0 alpha=255>(攻击力提升) </colour>"
    );
}

#[test]
fn forged_equipment_survives_unequip_swap_preview_and_prunes_on_discard() {
    let mut catalog = GameplayCatalog::default();
    let mut body_stats = CharacterStats::default();
    body_stats.integers.insert("CA_TOUGHNESS".into(), 10);
    catalog.equipment.insert(
        3601,
        EquipmentDefinition {
            id: 3601,
            kind: EquipmentType::Body,
            name: "TestArmor".into(),
            description: String::new(),
            model: String::new(),
            texture: String::new(),
            level_limits: [1, 1, 1, 1],
            price: 100,
            skill_id: 0,
            forge_potential: 3,
            ling_info: String::new(),
            stats: body_stats,
        },
    );
    let mut weapon_a = CharacterStats::default();
    weapon_a.integers.insert("CA_PHYSICAL".into(), 20);
    catalog.equipment.insert(
        3501,
        EquipmentDefinition {
            id: 3501,
            kind: EquipmentType::Sword,
            name: "SwordA".into(),
            description: String::new(),
            model: String::new(),
            texture: String::new(),
            level_limits: [1, 0, 0, 1],
            price: 100,
            skill_id: 0,
            forge_potential: 3,
            ling_info: String::new(),
            stats: weapon_a,
        },
    );
    let mut weapon_b = CharacterStats::default();
    weapon_b.integers.insert("CA_PHYSICAL".into(), 30);
    catalog.equipment.insert(
        3502,
        EquipmentDefinition {
            id: 3502,
            kind: EquipmentType::Sword,
            name: "SwordB".into(),
            description: String::new(),
            model: String::new(),
            texture: String::new(),
            level_limits: [1, 0, 0, 1],
            price: 100,
            skill_id: 0,
            forge_potential: 3,
            ling_info: String::new(),
            stats: weapon_b,
        },
    );
    let mut bonus_def = CharacterStats::default();
    bonus_def.integers.insert("CA_TOUGHNESS".into(), 15);
    catalog.prescriptions.insert(
        8200,
        crate::openpal4::gameplay::PrescriptionDefinition {
            id: 8200,
            name: "ForgeDef".into(),
            description: String::new(),
            property: "防+15".into(),
            kind: 1,
            equip_types: [true; 7],
            product_id: 0,
            need_potential: 1,
            skill_id: 0,
            price: 0,
            materials: [(0, 0); 4],
            bonus_stats: bonus_def,
        },
    );
    let mut bonus_atk = CharacterStats::default();
    bonus_atk.integers.insert("CA_PHYSICAL".into(), 12);
    catalog.prescriptions.insert(
        8201,
        crate::openpal4::gameplay::PrescriptionDefinition {
            id: 8201,
            name: "ForgeAtk".into(),
            description: String::new(),
            property: "武+12".into(),
            kind: 1,
            equip_types: [true; 7],
            product_id: 0,
            need_potential: 1,
            skill_id: 0,
            price: 0,
            materials: [(0, 0); 4],
            bonus_stats: bonus_atk,
        },
    );

    let mut state = Pal4PersistentState::new(PAL4_APP_NAME.into());
    state.player_mut(0).in_team = true;
    state.player_mut(0).level = 5;
    state.grant_smith_system(true, true, true, true);
    state.add_prescription(8200);
    state.add_prescription(8201);

    // 1. Forge equipped body armor (+15 defense), unequip -> preview delta includes +15 -> re-equip preserves it.
    state.add_equipment(3601, 1);
    state.equip_from_inventory(0, 3601, &catalog).unwrap();
    let random = Pal4CrtRandom::new();
    assert!(state.apply_smith_to_equipped(0, 2, 8200, &catalog, &random));
    assert_eq!(
        state
            .player(0)
            .unwrap()
            .effective_stats
            .integer("CA_TOUGHNESS"),
        25
    );

    state.unequip_to_inventory(0, 2, &catalog).unwrap();
    assert_eq!(
        state
            .player(0)
            .unwrap()
            .effective_stats
            .integer("CA_TOUGHNESS"),
        0
    );
    assert!(state.backpack_forged_instance(3601).is_some());
    assert_eq!(
        state.compare_equipment_stat(0, 3601, "CA_TOUGHNESS", &catalog),
        25
    );

    state.equip_from_inventory(0, 3601, &catalog).unwrap();
    assert_eq!(
        state
            .player(0)
            .unwrap()
            .effective_stats
            .integer("CA_TOUGHNESS"),
        25
    );
    assert!(state.equipped_forged_instance(0, 2).is_some());

    // 2. Forge weapon 3501 (+12 power => 32), swap to plain 3502 (30), preview 3501 => +2, swap back => 32.
    state.add_equipment(3501, 1);
    state.add_equipment(3502, 1);
    state.equip_from_inventory(0, 3501, &catalog).unwrap();
    assert!(state.apply_smith_to_equipped(0, 0, 8201, &catalog, &random));
    assert_eq!(
        state
            .player(0)
            .unwrap()
            .effective_stats
            .integer("CA_PHYSICAL"),
        32
    );

    state.equip_from_inventory(0, 3502, &catalog).unwrap();
    assert_eq!(
        state
            .player(0)
            .unwrap()
            .effective_stats
            .integer("CA_PHYSICAL"),
        30
    );
    assert_eq!(
        state.compare_equipment_stat(0, 3501, "CA_PHYSICAL", &catalog),
        2
    );

    state.equip_from_inventory(0, 3501, &catalog).unwrap();
    assert_eq!(
        state
            .player(0)
            .unwrap()
            .effective_stats
            .integer("CA_PHYSICAL"),
        32
    );

    // 3. Unequip forged 3601 and discard it -> forged instance pruned so a newly granted plain 3601 is plain (+10).
    state.unequip_to_inventory(0, 2, &catalog).unwrap();
    state.discard_item(3601, &catalog).unwrap();
    assert!(state.backpack_forged_instance(3601).is_none());
    state.add_equipment(3601, 1);
    assert_eq!(
        state.compare_equipment_stat(0, 3601, "CA_TOUGHNESS", &catalog),
        10
    );
    state.equip_from_inventory(0, 3601, &catalog).unwrap();
    assert_eq!(
        state
            .player(0)
            .unwrap()
            .effective_stats
            .integer("CA_TOUGHNESS"),
        10
    );
}

#[test]
fn equipment_acquisition_order_preserves_oldest_first_across_equip_unequip_and_reload() {
    let catalog = catalog();
    let mut state = Pal4PersistentState::new(PAL4_APP_NAME.into());
    state.initialize_players(&catalog).unwrap();

    state.add_equipment(3502, 1);
    state.add_equipment(3501, 1);
    state.add_equipment(3671, 1);
    assert_eq!(state.equipment_inventory_ids(), vec![3502, 3501, 3671]);

    // Additional copies of an existing item do not move it in grant order.
    state.add_equipment(3502, 2);
    assert_eq!(state.equipment_inventory_ids(), vec![3502, 3501, 3671]);

    // Equipping and swapping/unequipping preserves original grant order rather than appending.
    state.equip_from_inventory(0, 3501, &catalog).unwrap();
    assert_eq!(state.equipment_inventory_ids(), vec![3502, 3671]);
    state.equip_from_inventory(0, 3502, &catalog).unwrap();
    assert_eq!(state.equipment_inventory_ids(), vec![3502, 3501, 3671]);
    state.equip_from_inventory(0, 3671, &catalog).unwrap();
    assert_eq!(state.equipment_inventory_ids(), vec![3502, 3501]);
    state.unequip_to_inventory(0, 4, &catalog).unwrap();
    assert_eq!(state.equipment_inventory_ids(), vec![3502, 3501, 3671]);

    // Save/load round-trip preserves oldest-first grant order.
    let mut restored: Pal4PersistentState =
        serde_json::from_str(&serde_json::to_string(&state).unwrap()).unwrap();
    assert_eq!(restored.equipment_inventory_ids(), vec![3502, 3501, 3671]);

    // Removing all backpack copies while still equipped retains grant order.
    restored.remove_equipment(3502, 2);
    assert_eq!(restored.equipment_inventory_ids(), vec![3501, 3671]);
    restored.equip_from_inventory(0, 3501, &catalog).unwrap();
    assert_eq!(restored.equipment_inventory_ids(), vec![3502, 3671]);

    // Removing all copies (and not equipped) clears position; reacquisition appends at end.
    restored.remove_equipment(3502, 1);
    assert_eq!(restored.equipment_inventory_ids(), vec![3671]);
    restored.add_equipment(3502, 1);
    assert_eq!(restored.equipment_inventory_ids(), vec![3671, 3502]);
}

#[test]
fn player_favor_clamps_ignores_out_of_range_and_persists_across_saves() {
    let mut state = Pal4PersistentState::new(PAL4_APP_NAME.into());
    assert_eq!(state.player_favor(0, 1), 0);

    state.add_player_favor(0, 1, 15);
    state.add_player_favor(0, 2, 8);
    state.add_player_favor(1, 0, 20);
    assert_eq!(state.player_favor(0, 1), 15);
    assert_eq!(state.player_favor(0, 2), 8);
    assert_eq!(state.player_favor(1, 0), 20);

    // Native 0x5d79d0 clamps negative totals to 0 and ignores invalid player IDs.
    state.add_player_favor(0, 1, -40);
    assert_eq!(state.player_favor(0, 1), 0);
    state.add_player_favor(-1, 1, 10);
    state.add_player_favor(0, 4, 10);
    assert_eq!(state.player_favor(-1, 1), 0);
    assert_eq!(state.player_favor(0, 4), 0);

    let restored: Pal4PersistentState =
        serde_json::from_str(&serde_json::to_string(&state).unwrap()).unwrap();
    assert_eq!(restored.player_favor(0, 1), 0);
    assert_eq!(restored.player_favor(0, 2), 8);
    assert_eq!(restored.player_favor(1, 0), 20);
}
