#![cfg(feature = "pal4")]

use std::{cell::RefCell, rc::Rc};

use packfs::init_virtual_fs;
use shared::openpal4::{
    gameplay::{GameplayCatalog, ShopCatalog, ShopGoodsKind},
    menu_state::Pal4MenuState,
    session::Pal4Session,
    states::persistent_state::{PAL4_APP_NAME, Pal4PersistentState},
    trade::{PropertyTrade, buy_single, trade_properties},
};

#[test]
#[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
fn original_shop_stock_uses_signed_story_slot_thresholds() {
    let root = std::env::var("PAL4_ASSET_ROOT").expect("set PAL4_ASSET_ROOT");
    let shops = ShopCatalog::load(&init_virtual_fs(&root, None)).unwrap();
    let kind = ShopGoodsKind::Property;
    let stock = |globals: &[u32]| {
        shops
            .unlocked_stock("shop004", kind, globals)
            .collect::<Vec<_>>()
    };
    assert!(shops.has_category("shop004", kind));
    assert!(!shops.has_category("SHOP004", kind));
    assert!(stock(&[]).is_empty());

    let mut globals = [0; 34];
    globals[0] = 30_201;
    globals[26] = 1;
    let locked = stock(&globals);
    assert!(!locked.is_empty());
    assert!(!locked.contains(&3003));
    globals[26] = 2;
    let unlocked = stock(&globals);
    let additions: Vec<_> = unlocked
        .into_iter()
        .filter(|id| !locked.contains(id))
        .collect();
    assert_eq!(additions, [3003, 3005, 3009, 3028, 3031]);
    globals[26] = u32::MAX;
    assert_eq!(stock(&globals), locked);
}

#[test]
#[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
fn original_shop_transactions_check_stock_money_and_ownership_before_mutating() {
    let root = std::env::var("PAL4_ASSET_ROOT").expect("set PAL4_ASSET_ROOT");
    let vfs = init_virtual_fs(&root, None);
    let shops = ShopCatalog::load(&vfs).unwrap();
    let catalog = GameplayCatalog::load(&vfs).unwrap();
    let mut state = Pal4PersistentState::new(PAL4_APP_NAME.to_string());
    state.add_money(-state.money());
    let mut globals = [0; 34];
    let items = [(3003, 2), (3005, 1)];
    let first = catalog.properties[&3003].price;
    let second = catalog.properties[&3005].price;
    let cost = first * 2 + second;
    let buy = |state: &mut Pal4PersistentState, globals: &[u32]| {
        trade_properties(
            &catalog,
            state,
            PropertyTrade::Buy {
                shops: &shops,
                shop: "shop004",
                globals,
            },
            &items,
        )
    };
    state.add_money(cost - 1);
    globals[26] = 2;
    assert!(buy(&mut state, &globals).is_err());
    assert_eq!(state.money(), cost - 1);
    assert_eq!(state.equipment_count(3003), 0);
    state.add_money(1);
    globals[26] = 1;
    assert!(buy(&mut state, &globals).is_err());
    assert_eq!(state.money(), cost);
    globals[26] = 2;
    buy(&mut state, &globals).unwrap();
    assert_eq!(state.money(), 0);

    assert!(
        trade_properties(
            &catalog,
            &mut state,
            PropertyTrade::Sell,
            &[(3003, 2), (3005, 2)]
        )
        .is_err()
    );
    assert_eq!(state.equipment_count(3003), 2);
    assert_eq!(state.money(), 0);
    trade_properties(&catalog, &mut state, PropertyTrade::Sell, &items).unwrap();
    assert_eq!(state.equipment_count(3003), 0);
    assert_eq!(state.equipment_count(3005), 0);
    assert_eq!(state.money(), (first / 4) * 2 + second / 4);

    let kind = ShopGoodsKind::Recipe;
    let (shop, recipe) = ["shop035", "shop026", "shop005", "shop015"]
        .into_iter()
        .find_map(|shop| {
            shops
                .unlocked_stock(shop, kind, &globals)
                .find(|id| {
                    catalog
                        .prescriptions
                        .get(id)
                        .is_some_and(|row| row.price > 0)
                })
                .map(|id| (shop, id))
        })
        .expect("a priced recipe in the authored Q09 shops");
    let price = catalog.prescriptions[&recipe].price;
    state.add_money(price * 2);
    let before = state.money();
    buy_single(&shops, &catalog, &mut state, shop, kind, recipe, &globals).unwrap();
    assert_eq!(state.money(), before - price);
    assert!(buy_single(&shops, &catalog, &mut state, shop, kind, recipe, &globals).is_err());
    assert_eq!(state.money(), before - price);

    let kind = ShopGoodsKind::Equipment;
    let (shop, equipment) = ["shop026", "shop015", "shop035", "shop005"]
        .into_iter()
        .find_map(|shop| {
            shops
                .unlocked_stock(shop, kind, &globals)
                .find(|id| catalog.equipment.get(id).is_some_and(|row| row.price > 0))
                .map(|id| (shop, id))
        })
        .expect("priced equipment in the authored Q09 shops");
    let price = catalog.equipment[&equipment].price;
    state.add_money(price - state.money());
    buy_single(
        &shops, &catalog, &mut state, shop, kind, equipment, &globals,
    )
    .unwrap();
    assert_eq!(state.money(), 0);
    assert_eq!(state.equipment_count(equipment), 1);
}

#[test]
#[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
fn original_database_initializes_and_persists_gameplay() {
    let root = std::env::var("PAL4_ASSET_ROOT").expect("set PAL4_ASSET_ROOT");
    let vfs = init_virtual_fs(&root, None);
    let catalog = Rc::new(GameplayCatalog::load(&vfs).unwrap());
    assert_eq!((catalog.roles.len(), catalog.levels.len()), (4, 396));
    assert_eq!(
        (catalog.properties.len(), catalog.equipment.len()),
        (246, 188)
    );
    assert_eq!(
        (
            catalog.magics.len(),
            catalog.stunts.len(),
            catalog.missions.len(),
            catalog.stories.len(),
            catalog.prescriptions.len(),
            catalog.tutorials.len(),
        ),
        (143, 218, 195, 33, 150, 26)
    );
    assert!(catalog.tutorials[&1].contains("队列界面"));
    assert_eq!(catalog.roles[&0].stats.integer("CA_MAX_HP"), 90);
    // Native 0x4d2410 equipment StaticProperty formatting uses real GameString labels.
    let sword_prop = catalog.format_equipment_effect(&catalog.equipment[&3501]);
    assert!(
        sword_prop.contains("武+"),
        "expected native 武+ stat in 3501 property text, got {sword_prop:?}"
    );
    let body_prop = catalog.format_equipment_effect(&catalog.equipment[&3586]);
    assert!(
        body_prop.contains("防+"),
        "expected native 防+ stat in 3586 property text, got {body_prop:?}"
    );
    let minimap_bytes = common::store_ext::StoreExt2::read_to_end(
        &vfs,
        "/gamedata/scenedata/Q01/Q01/MiniMap_0.png",
    )
    .expect("Q01 MiniMap_0.png in scenedata.cpk");
    let minimap_rgba = image::load_from_memory(&minimap_bytes)
        .expect("decode Q01 MiniMap_0.png")
        .to_rgba8();
    assert!(minimap_rgba.width() > 0 && minimap_rgba.height() > 0);
    assert!(minimap_rgba.pixels().all(|pixel| pixel[3] == 0));
    assert!(
        minimap_rgba
            .pixels()
            .any(|pixel| pixel[0] != 0 || pixel[1] != 0 || pixel[2] != 0),
        "the unrevealed map still contains its authored RGB"
    );
    let minimap_df =
        common::store_ext::StoreExt2::read_to_end(&vfs, "/gamedata/scenedata/Q01/Q01/MiniMap.df")
            .expect("Q01 MiniMap.df in scenedata.cpk");
    let def =
        shared::openpal4::menu_state::parse_minimap_df(&minimap_df).expect("parse Q01 MiniMap.df");
    assert_eq!(def.scale, 18.0);
    let actor_bytes =
        common::store_ext::StoreExt2::read_to_end(&vfs, "/gamedata/ui/minimapIcon/actor.png")
            .expect("minimapIcon/actor.png in ui.cpk");
    let actor_rgba = image::load_from_memory(&actor_bytes)
        .expect("decode minimapIcon/actor.png")
        .to_rgba8();
    assert_eq!(actor_rgba.dimensions(), (16, 16));
    let minimap_xml =
        common::store_ext::StoreExt2::read_to_end(&vfs, "/gamedata/ui/layouts/minimap.xml")
            .expect("minimap.xml in ui.cpk");
    let xml_str = String::from_utf8_lossy(&minimap_xml);
    assert!(xml_str.contains("ImgMinimap") && xml_str.contains("StaticScene"));
    assert_eq!(catalog.scene_names[&("Q01".into(), "Q01".into())], "青鸾峰");
    let (_, (chapter, memo)) = catalog
        .story_descriptions
        .range(..=10600)
        .next_back()
        .unwrap();
    assert_eq!(chapter, "序章");
    assert!(memo.starts_with("1-2-3."));

    let mut session = Pal4Session::new();
    session.install_catalog(catalog.clone()).unwrap();
    let state = session.state_mut();
    assert_eq!(
        (state.player(0).unwrap().hp, state.player(0).unwrap().mp),
        (210, 30)
    );
    state.add_property(3000, i32::MAX, &catalog).unwrap();
    assert_eq!(state.equipment_count(3000), 99);
    state.add_property(3000, -1, &catalog).unwrap();
    assert_eq!(state.equipment_count(3000), 98);
    state.add_property(3000, i32::MIN, &catalog).unwrap();
    assert!(!state.has_equipment(3000));
    assert!(state.add_property(3501, 1, &catalog).is_err());
    assert!(state.add_property(9999, 1, &catalog).is_err());
    state.add_player_equip(0, 3586, &catalog).unwrap();
    state.add_player_equip(0, 3501, &catalog).unwrap();
    assert_eq!(
        state
            .player(0)
            .unwrap()
            .effective_stats
            .integer("CA_PHYSICAL"),
        34
    );
    state.set_in_team(1, true);
    state.set_player_level(1, 2, &catalog).unwrap();
    state.add_money(250);
    state.set_player_resource_percent(-1, -1, 50);
    let restored: Pal4PersistentState =
        serde_json::from_str(&serde_json::to_string(state).unwrap()).unwrap();
    assert_eq!(restored.app_name(), PAL4_APP_NAME);

    // Real worldMap.csb evaluation: init() unlocks destinations from script_globals
    // and destination callbacks resolve their (scene, block) via giArenaLoad.
    let bytes = common::store_ext::StoreExt2::read_to_end(&vfs, "/gamedata/script/worldMap.csb")
        .expect("worldMap.csb in original PAL4 assets");
    let module = Rc::new(RefCell::new(
        shared::scripting::angelscript::ScriptModule::read_from_buffer(&bytes).unwrap(),
    ));
    let mut globals = vec![0u32; 64];
    globals[0] = 70600;
    let (states, _) =
        shared::openpal4::scripting::eval_world_map_script(module.clone(), "init", &globals);
    assert!(
        !states.is_empty(),
        "worldMap.csb::init() must emit giWorldMapSetState calls at plot 70600"
    );
    let (_, dest) = shared::openpal4::scripting::eval_world_map_script(module, "Q02", &globals);
    assert!(
        dest.as_ref()
            .is_some_and(|(scene, _)| scene.eq_ignore_ascii_case("Q02")),
        "worldMap.csb::Q02() must resolve a Q02 destination, got {dest:?}"
    );
    assert_eq!(restored.money(), 250);
    assert!(restored.player(1).unwrap().in_team);
    assert_eq!(restored.player(1).unwrap().level, 2);
    assert_eq!(
        restored.player(0).unwrap().equipment,
        state.player(0).unwrap().equipment
    );
    assert_eq!(restored.player(0).unwrap().hp, state.player(0).unwrap().hp);
    let mut session = Pal4Session::from_state(restored);
    session.install_catalog(catalog).unwrap();
    assert_eq!(session.state().player(0).unwrap().hp, 105);
    session.new_game().unwrap();
    assert_eq!(session.state().money(), 0);
    assert_eq!(session.state().player(0).unwrap().hp, 210);
    assert_eq!(
        session.state().player(0).unwrap().equipment.ids().count(),
        0
    );
}

#[test]
#[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
fn original_recovery_skills_use_verified_parameters_and_consume_once() {
    let root = std::env::var("PAL4_ASSET_ROOT").unwrap();
    let catalog = GameplayCatalog::load(&init_virtual_fs(&root, None)).unwrap();
    let mut state = Pal4PersistentState::new(PAL4_APP_NAME.into());
    state.initialize_players(&catalog).unwrap();
    state.set_in_team(1, true);
    for id in [3000, 3003, 3004, 3006] {
        state.add_property(id, 2, &catalog).unwrap();
    }

    state.set_player_resource_percent(-1, -1, 0);
    assert!(!state.use_property(0, 3000, &catalog)); // Not a revival effect.
    assert_eq!(state.equipment_count(3000), 2);
    state.player_mut(0).hp = 1;
    assert!(state.use_property(0, 3000, &catalog));
    assert_eq!(state.player(0).unwrap().hp, 210);
    assert_eq!(state.equipment_count(3000), 1);
    assert!(!state.use_property(0, 3000, &catalog));
    assert!(state.use_property(0, 3006, &catalog));
    assert_eq!(state.player(0).unwrap().mp, 30);
    state.player_mut(0).hp = 1;
    assert!(state.use_property(0, 3003, &catalog));
    assert_eq!(state.player(0).unwrap().hp, 210);
    state.player_mut(0).hp = 1;
    state.player_mut(1).hp = 1;
    assert!(state.use_property(0, 3004, &catalog));
    assert_eq!(state.player(0).unwrap().hp, 210);
    assert_eq!(state.player(1).unwrap().hp, state.player(1).unwrap().max_hp);
    assert_eq!(state.player(2).unwrap().hp, 0);
    assert_eq!(state.equipment_count(3004), 1);
    state.grant_menu(1, false);
    let restored: Pal4PersistentState =
        serde_json::from_str(&serde_json::to_string(&state).unwrap()).unwrap();
    assert!(!restored.menu_enabled(1));
    assert!(restored.menu_enabled(2));
    assert_eq!(restored.equipment_count(3004), 1);
}

#[test]
#[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
fn original_smithery_recipe_is_free_in_the_adventure_menu() {
    let root = std::env::var("PAL4_ASSET_ROOT").unwrap();
    let catalog = Rc::new(GameplayCatalog::load(&init_virtual_fs(&root, None)).unwrap());
    let recipe = &catalog.prescriptions[&8000];
    assert_eq!(recipe.kind, 1);
    assert_eq!(recipe.price, 20);
    assert_eq!(recipe.need_potential, 1);
    assert_eq!(recipe.materials[0], (3131, 2));
    let session = Rc::new(RefCell::new(Pal4Session::new()));
    {
        let mut session = session.borrow_mut();
        session.install_catalog(catalog.clone()).unwrap();
        session.set_menu_host_available(true);
        let state = session.state_mut();
        state.set_player_locked(false);
        state.grant_smith_system(false, true, false, false);
        state.add_prescription(8000);
        state.add_player_equip(0, 3505, &catalog).unwrap();
        state.add_property(3131, 2, &catalog).unwrap();
    }
    let menu = Pal4MenuState::create(session);
    menu.inner::<Pal4MenuState>().set_available(true);
    assert!(menu.open(4));
    let before = menu.equipped_potential_remaining(0, 0);
    assert!(before > 0);
    assert!(menu.apply_smith(0, 0, 8000));
    assert_eq!(menu.equipped_potential_remaining(0, 0), before - 1);
    assert_eq!(menu.equipped_forged_count(0, 0), 1);
    assert_eq!(menu.item_quantity(3131), 0);
    assert_eq!(menu.money(), 0);
}

#[test]
#[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
fn original_adventure_items_route_portable_save_without_enabling_battle_only_cures() {
    let root = std::env::var("PAL4_ASSET_ROOT").unwrap();
    let mut catalog = GameplayCatalog::load(&init_virtual_fs(&root, None)).unwrap();
    assert!(catalog.is_portable_save_item(3182));
    catalog.skills.get_mut(&7294).unwrap().attached = 7200;
    assert!(
        !catalog.is_portable_save_item(3182),
        "unknown attached effects must not be discarded"
    );
    catalog.skills.get_mut(&7294).unwrap().attached = 0;
    let catalog = Rc::new(catalog);
    let session = Rc::new(RefCell::new(Pal4Session::new()));
    {
        let mut session = session.borrow_mut();
        session.install_catalog(catalog.clone()).unwrap();
        session.set_menu_host_available(true);
        session.state_mut().set_player_locked(false);
        for id in [
            3029, 3030, 3031, 3032, 3033, 3035, 3036, 3037, 3038, 3039, 3040, 3049, 3050, 3051,
            3052, 3053, 3054, 3055, 3067, 3182,
        ] {
            session.state_mut().add_property(id, 2, &catalog).unwrap();
        }
    }
    let menu = Pal4MenuState::create(session.clone());
    menu.inner::<Pal4MenuState>().set_available(true);
    assert!(menu.open(1));
    for id in [
        3029, 3030, 3031, 3032, 3033, 3035, 3036, 3037, 3038, 3039, 3040, 3049, 3050, 3051, 3052,
        3053, 3054, 3055, 3067,
    ] {
        assert!(
            !menu.can_use(0, id),
            "battle-only or unimplemented adventure item {id}"
        );
        assert!(!menu.use_item(0, id));
        assert_eq!(menu.item_quantity(id), 2);
    }
    assert!(menu.use_item(0, 3182));
    assert_eq!(menu.active_tab(), 6);
    assert_eq!(menu.item_quantity(3182), 1);
    menu.close();
    assert_eq!(menu.item_quantity(3182), 1);
}
