use std::cell::RefCell;

use anyhow::{Context, Result, ensure};
use crosscom::ComRc;
use fileformats::pal3::gdb::ItemDefinition;
use radiance::{
    comdef::{IComponent, IComponentImpl, IEntity, IEntityExt, IScene, IStaticMeshComponent},
    components::mesh::StaticMeshComponent,
    math::Mat44,
    scene::CoreEntity,
};

use crate::openpal3::{
    asset_manager::AssetManager, comdef::IRoleController, loaders::pol::load_battle_weapon,
    scene::RoleController,
};

const SYSTEM_ID: uuid::Uuid = uuid::Uuid::from_u128(0xd91e7272_b3c7_451b_ae5a_963b50b443ed);
const CLIPS: [&str; 50] = [
    "c01", "c02", "c03", "c15", "c04", "c05", "c052", "c06", "c07", "c08", "c09", "c10", "c11",
    "c12", "c13", "c14", "j01", "j02", "j03", "j04", "j05", "j06", "j07", "j08", "j09", "j10",
    "j11", "j12", "j13", "z01", "z02", "z03", "z04", "z05", "z061", "z06", "z09", "z10", "z11",
    "z12", "z13", "z14", "z141", "z142", "z15", "z16", "z17", "z18", "z19", "z20",
];

#[cfg(test)]
fn visibility(slot: usize, clip: &str) -> [bool; 2] {
    visibility_for_game(crate::GameType::PAL3, slot, 0, clip, false)
}

fn visibility_for_game(
    game: crate::GameType,
    slot: usize,
    weapon_subtype: u8,
    clip: &str,
    transformed: bool,
) -> [bool; 2] {
    if game == crate::GameType::PAL3A {
        return visibility_pal3a(slot, weapon_subtype, clip, transformed);
    }
    if matches!(slot, 1 | 3) {
        return [true; 2];
    }
    let Some(animation) = CLIPS.iter().position(|&name| name == clip) else {
        return [false; 2];
    };
    if slot == 0 && matches!(animation, 39 | 49) {
        return [false; 2];
    }
    match animation {
        29..=37 | 39..=45 | 47 | 49 => [true, false],
        46 if matches!(slot, 2 | 4) => [true, false],
        46 => [false, true],
        _ => [false; 2],
    }
}

/// Native PAL3A `0x4fd285..0x4fd444`, `0x4fce74`, and `0x55e5e0`:
/// `[show_weapon1, show_weapon2]` (`tag_weapon1`, `tag_weapon2`) for party slots `0..=4`.
fn visibility_pal3a(slot: usize, weapon_subtype: u8, clip: &str, transformed: bool) -> [bool; 2] {
    // Native PAL3A `0x4fd320..0x4fd32d` (slot 0 Wolf) & `0x4fd384..0x4fd395` (slot 2 Peach-Beast):
    // transformed party actors hide both weapons.
    if transformed && matches!(slot, 0 | 2) {
        return [false, false];
    }
    let clips = super::action_clips::CombatActionClips::PAL3A;
    // Table `0x55e5e0[action_id]`: 1 -> [false, true] (ACT_Dying = z12),
    // 2 -> [true, false] (combat clips except UseItem_Recover/Flee/Dying),
    // 3 -> [false, false] (non-combat, ACT_UseItem_Recover = z09, ACT_Flee = z14).
    let mut vis = if clip == clips.dying {
        [false, true]
    } else if clip == clips.attack1
        || clip == clips.attack2
        || clip == clips.attack_move
        || clip == clips.pre_attack
        || clip == clips.be_attack
        || clip == clips.magic_wait
        || clip == clips.magic
        || clip == clips.skill1
        || clip == clips.skill2
        || clip == clips.use_item_attack
        || clip == clips.weapon_skill
        || clip == clips.start_defence
        || clip == clips.defence
        || clip == clips.defence_be_attack
        || clip == clips.dodge
        || clip == clips.sleep
        || clip == clips.dead
        || clip == clips.win
    {
        [true, false]
    } else {
        [false, false]
    };

    match slot {
        0 | 4 => {
            if clip == clips.dying {
                vis = [true, false];
            }
        }
        1 => {
            if weapon_subtype == 3 {
                vis = [true, true];
            } else if weapon_subtype == 4 {
                vis = [true, false];
            }
        }
        2 => {
            if weapon_subtype == 6 {
                vis = [true, true];
            } else if weapon_subtype == 5 {
                vis = [false, true];
            }
        }
        3 => {
            if weapon_subtype == 7 {
                vis = [true, false];
            }
            if weapon_subtype == 10 {
                vis = [false, true];
            }
        }
        _ => {}
    }
    vis
}

fn poses(visible: [bool; 2], mut tag: impl FnMut(&str) -> Option<Mat44>) -> [Option<Mat44>; 2] {
    // Native draw constructs one identity matrix and ignores failed tag queries.
    let mut matrix = Mat44::new_identity();
    matrix[0][0] = -1.;
    matrix[2][2] = -1.;
    std::array::from_fn(|index| {
        visible[index].then(|| {
            if let Some(pose) = tag(if index == 0 {
                "tag_weapon1"
            } else {
                "tag_weapon2"
            }) {
                matrix = pose;
            }
            matrix.clone()
        })
    })
}

struct WeaponPair {
    game: crate::GameType,
    weapon_subtype: u8,
    actor: ComRc<IEntity>,
    controller: ComRc<IRoleController>,
    nodes: [ComRc<IEntity>; 2],
}

impl WeaponPair {
    fn update(&self, slot: usize) {
        let role = self.controller.inner::<RoleController>();
        let poses = poses(
            visibility_for_game(
                self.game,
                slot,
                self.weapon_subtype,
                &role.active_animation_name(),
                false,
            ),
            |tag| role.attachment_transform(tag),
        );
        for (node, pose) in self.nodes.iter().zip(poses) {
            node.set_visible(role.is_active() && pose.is_some());
            if let Some(pose) = pose {
                node.transform().borrow_mut().set_matrix(pose);
                node.update_world_transform(&self.actor.world_transform());
            }
        }
    }
}

#[derive(Default)]
struct BattleWeapons {
    pairs: RefCell<Vec<(usize, WeaponPair)>>,
}

ComObject_BattleWeapons!(super::BattleWeapons);

impl IComponentImpl for BattleWeapons {
    fn on_loading(&self) {}
    fn on_unloading(&self) {}
    fn on_updating(&self, _: f32) {
        // Scene components run after actor poses and world transforms, unlike children.
        for (slot, pair) in self.pairs.borrow().iter() {
            pair.update(*slot);
        }
    }
}

pub(super) fn synchronize(scene: &ComRc<IScene>) {
    if let Some(system) = scene.get_component(SYSTEM_ID) {
        system.on_updating(0.);
    }
}

pub(super) fn detach(scene: &ComRc<IScene>, slot: usize) {
    if let Some(system) = scene.get_component(SYSTEM_ID) {
        system
            .inner::<BattleWeapons>()
            .pairs
            .borrow_mut()
            .retain(|(existing, _)| *existing != slot);
    }
}

pub(super) fn attach(
    assets: &AssetManager,
    scene: &ComRc<IScene>,
    slot: usize,
    actor: ComRc<IEntity>,
    item: &ItemDefinition,
) -> Result<()> {
    ensure!(slot < 5 && item.category == 11, "Invalid party weapon");
    let controller =
        RoleController::get_role_controller(actor.clone()).context("Missing weapon owner")?;
    let folder = format!("/basedata/basedata/weapon/{}", item.model);
    let geometries = load_battle_weapon(
        assets.texture_source(),
        &format!("{folder}/{}.pol", item.model),
        &format!("{folder}/{}{}.tga", item.model, item.image),
    )?;
    let nodes = std::array::from_fn(|index| {
        CoreEntity::create(format!("battle-weapon-{slot}-{}", index + 1), false)
    });
    let meshes: Vec<ComRc<IStaticMeshComponent>> = nodes
        .iter()
        .map(|node| {
            ComRc::from_object(StaticMeshComponent::new(
                node.clone(),
                geometries.clone(),
                assets.component_factory(),
            ))
        })
        .collect();
    ensure!(
        controller
            .inner::<RoleController>()
            .bind_weapon_meshes(meshes.clone()),
        "Cannot bind weapon opacity"
    );
    for (node, mesh) in nodes.iter().zip(meshes) {
        node.add_component(
            IStaticMeshComponent::uuid(),
            mesh.query_interface::<IComponent>().unwrap(),
        );
        node.load();
        actor.attach(node.clone());
    }
    let pair = WeaponPair {
        game: assets.game(),
        weapon_subtype: item.subtype,
        actor,
        controller,
        nodes,
    };
    pair.update(slot);
    let system = scene.get_component(SYSTEM_ID).unwrap_or_else(|| {
        let system: ComRc<IComponent> = ComRc::from_object(BattleWeapons::default());
        scene.add_component(SYSTEM_ID, system.clone());
        system
    });
    let mut pairs = system.inner::<BattleWeapons>().pairs.borrow_mut();
    pairs.retain(|(existing, _)| *existing != slot);
    pairs.push((slot, pair));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::openpal3::scene::{RoleAnimationRepeatMode, create_mv3_entity};
    use radiance::{
        comdef::ISceneExt,
        math::{Transform, Vec3},
        scene::CoreScene,
    };
    use std::rc::Rc;

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH; original bow/scythe geometry and textures"]
    fn shipped_long_kui_weapon_variants_load_the_selected_combat_texture() {
        let assets = AssetManager::new(
            crate::openpal3::scene::alpha_test_factory(),
            Rc::new(packfs::init_virtual_fs(
                std::env::var("PAL3_ASSET_PATH").unwrap(),
                None,
            )),
        );
        for item in assets
            .stats_data()
            .items()
            .filter(|item| item.category == 11 && matches!(item.subtype, 5 | 7))
        {
            let folder = format!("/basedata/basedata/weapon/{}", item.model);
            let geometries = load_battle_weapon(
                assets.texture_source(),
                &format!("{folder}/{}.pol", item.model),
                &format!("{folder}/{}{}.tga", item.model, item.image),
            )
            .unwrap();
            for geometry in geometries {
                let texture = geometry.material.textures()[0].name();
                assert!(texture.starts_with(&folder), "{texture}");
                assert_eq!(
                    std::path::Path::new(texture)
                        .file_stem()
                        .unwrap()
                        .to_str()
                        .unwrap(),
                    format!("{}{}", item.model, item.image),
                );
                assert!(geometry.material.textures()[0].with_image(|image| image.is_some()));
            }
        }
    }

    #[test]
    fn missing_weapon_tags_reuse_only_transforms_queried_in_this_draw() {
        let mut first = Mat44::new_identity();
        first[0][3] = 12.;
        let result = poses([true, true], |name| {
            (name == "tag_weapon1").then(|| first.clone())
        });
        assert_eq!(
            result[0].as_ref().unwrap().floats(),
            result[1].as_ref().unwrap().floats()
        );
        let result = poses([false, true], |name| {
            (name == "tag_weapon1").then(|| first.clone())
        });
        assert!(result[0].is_none());
        let fallback = result[1].as_ref().unwrap();
        assert_eq!(
            [fallback[0][0], fallback[1][1], fallback[2][2]],
            [-1., 1., -1.]
        );
        assert_eq!(fallback[0][3], 0.);
        assert!(
            poses([false; 2], |_| panic!("Hidden weapons must not query tags"))
                .iter()
                .all(Option::is_none)
        );
    }

    #[test]
    fn pal3a_weapon_visibility_matches_native_table_and_slot_rules() {
        let g = crate::GameType::PAL3A;
        // Slot 0 (Nan Gong Huang): visible during PAL3A guard/magic/win, hidden on UseItem_Recover/Flee, tag_weapon1 on Dying.
        assert_eq!(visibility_for_game(g, 0, 1, "z03", false), [true, false]);
        assert_eq!(visibility_for_game(g, 0, 1, "z062", false), [true, false]);
        assert_eq!(visibility_for_game(g, 0, 1, "z063", false), [true, false]);
        assert_eq!(visibility_for_game(g, 0, 1, "z08", false), [true, false]);
        assert_eq!(visibility_for_game(g, 0, 1, "z081", false), [true, false]);
        assert_eq!(visibility_for_game(g, 0, 1, "z15", false), [true, false]);
        assert_eq!(visibility_for_game(g, 0, 1, "z12", false), [true, false]);
        assert_eq!(visibility_for_game(g, 0, 1, "z09", false), [false, false]);
        assert_eq!(visibility_for_game(g, 0, 1, "z14", false), [false, false]);
        // Slot 0 Wolf form (PAL3A 0x4fd320..0x4fd32d): hides both weapons.
        assert_eq!(visibility_for_game(g, 0, 1, "z03", true), [false, false]);
        assert_eq!(visibility_for_game(g, 0, 1, "z12", true), [false, false]);
        // Slot 1 (Wen Hui): subtype 3 dual, subtype 4 weapon1.
        assert_eq!(visibility_for_game(g, 1, 3, "z03", false), [true, true]);
        assert_eq!(visibility_for_game(g, 1, 4, "z03", false), [true, false]);
        // Slot 2 (Wang Pengxu): subtype 6 dual, subtype 5 weapon2.
        assert_eq!(visibility_for_game(g, 2, 6, "z03", false), [true, true]);
        assert_eq!(visibility_for_game(g, 2, 5, "z03", false), [false, true]);
        // Slot 2 Peach-Beast form (PAL3A 0x4fd384..0x4fd395): hides both weapons.
        assert_eq!(visibility_for_game(g, 2, 6, "z03", true), [false, false]);
        assert_eq!(visibility_for_game(g, 2, 5, "z03", true), [false, false]);
        // Slot 3 (Lei Yuange): subtype 7 weapon1, subtype 10 weapon2.
        assert_eq!(visibility_for_game(g, 3, 7, "z03", false), [true, false]);
        assert_eq!(visibility_for_game(g, 3, 10, "z03", false), [false, true]);
        // Slot 4 (Xing Xuan): Dying overrides to tag_weapon1.
        assert_eq!(visibility_for_game(g, 4, 8, "z12", false), [true, false]);
        assert_eq!(visibility_for_game(g, 4, 8, "z14", false), [false, false]);
    }

    #[test]
    #[ignore = "requires PAL3_PARTY_WEAPON_ORACLE and PAL3_WEAPON_DRAW_ORACLE from local original"]
    fn ordinary_weapon_visibility_and_missing_tag_draws_match_original() {
        let visibility_oracle: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_PARTY_WEAPON_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        for case in visibility_oracle["normal_visibility_cases"]
            .as_array()
            .unwrap()
        {
            assert_eq!(
                visibility(
                    case["slot"].as_u64().unwrap() as usize,
                    CLIPS[case["animation"].as_u64().unwrap() as usize]
                ),
                [
                    case["tag_weapon1"].as_bool().unwrap(),
                    case["tag_weapon2"].as_bool().unwrap()
                ],
                "{case}",
            );
        }
        let oracle: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_WEAPON_DRAW_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        assert_eq!(
            CLIPS.to_vec(),
            serde_json::from_value::<Vec<String>>(oracle["clips"].clone()).unwrap()
        );
        for case in oracle["cases"].as_array().unwrap() {
            let actual = poses(
                visibility(
                    case["slot"].as_u64().unwrap() as usize,
                    CLIPS[case["animation"].as_u64().unwrap() as usize],
                ),
                |name| {
                    let tag = if name == "tag_weapon1" { 1 } else { 2 };
                    if !case["available"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|value| value.as_u64() == Some(tag))
                    {
                        return None;
                    }
                    let mut matrix = Mat44::new_identity();
                    matrix[0][0] = -1.;
                    matrix[2][2] = -1.;
                    matrix[0][3] = -11. * tag as f32;
                    matrix[1][3] = 22. * tag as f32;
                    matrix[2][3] = -33. * tag as f32;
                    Some(matrix)
                },
            );
            let rendered: Vec<_> = actual
                .iter()
                .enumerate()
                .filter_map(|(i, m)| m.as_ref().map(|m| (i + 1, m)))
                .collect();
            let expected = case["renders"].as_array().unwrap();
            assert_eq!(rendered.len(), expected.len(), "{case}");
            for ((tag, matrix), expected) in rendered.into_iter().zip(expected) {
                assert_eq!(tag, expected["tag"].as_u64().unwrap() as usize);
                for row in 0..4 {
                    for col in 0..4 {
                        let sign = if matches!(row, 0 | 2) { -1. } else { 1. };
                        assert_eq!(
                            matrix[row][col],
                            expected["matrix"][col * 4 + row].as_f64().unwrap() as f32 * sign,
                            "{case}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH; controlled alpha backend, not native GPU"]
    fn shipped_paired_weapons_follow_presented_pose_and_inherit_actor_transform() {
        let assets = AssetManager::new(
            crate::openpal3::scene::alpha_test_factory(),
            Rc::new(packfs::init_virtual_fs(
                std::env::var("PAL3_ASSET_PATH").unwrap(),
                None,
            )),
        );
        let assets = Rc::new(assets);
        for (slot, model, item) in [
            (0, "101", 6603),
            (1, "104", 82201),
            (2, "106", 82101),
            (2, "106", 82111),
            (4, "102", 82001),
        ] {
            let data = assets.stats_data();
            let item = data.item(item).unwrap();
            let scene = CoreScene::create();
            let actor =
                create_mv3_entity(assets.clone(), model, "z04", "weapon-owner".into(), true)
                    .unwrap();
            let controller = RoleController::get_role_controller(actor.clone()).unwrap();
            let role = controller.inner::<RoleController>();
            role.set_auto_play_idle(false);
            role.set_active(true);
            actor
                .transform()
                .borrow_mut()
                .set_position(&Vec3::new(50., 4., -12.))
                .rotate_axis_angle(&Vec3::new(0., 1., 0.), 0.7);
            scene.add_entity(actor.clone());
            attach(&assets, &scene, slot, actor.clone(), item).unwrap();
            scene.load();
            let system = scene.get_component(SYSTEM_ID).unwrap();
            let system = system.inner::<BattleWeapons>();
            let pairs = system.pairs.borrow();
            let pair = &pairs[0].1;
            assert!(!std::ptr::eq(&*pair.nodes[0], &*pair.nodes[1]));
            for node in &pair.nodes {
                let mesh = node.get_component(IStaticMeshComponent::uuid()).unwrap();
                for geometry in mesh.inner::<StaticMeshComponent>().get_geometries().iter() {
                    assert_eq!(
                        geometry.material.program(),
                        &crate::openpal3::presentation::PAL3_ACTOR_PROGRAM
                    );
                    assert!(
                        geometry.material.textures()[0]
                            .name()
                            .starts_with("/basedata/basedata/weapon/")
                    );
                    assert!(geometry.vertices.normal(0).is_some());
                }
            }
            for clip in [
                "z04",
                "z03",
                if slot == 2 { "z02" } else { "z01" },
                "z17",
                "z18",
                "z04",
            ] {
                assert!(
                    role.try_play_anim(clip, RoleAnimationRepeatMode::Repeat(1)),
                    "{slot}/{model}/{clip}"
                );
                for _ in 0..3 {
                    scene.update(0.1);
                    let expected =
                        poses(visibility(slot, clip), |tag| role.attachment_transform(tag));
                    for (node, expected) in pair.nodes.iter().zip(expected) {
                        assert_eq!(node.visible(), expected.is_some(), "{slot}/{clip}");
                        if let Some(expected) = expected {
                            assert_eq!(
                                node.transform().borrow().matrix().floats(),
                                expected.floats()
                            );
                            let world =
                                Mat44::multiplied(actor.world_transform().matrix(), &expected);
                            assert_eq!(
                                node.world_transform().matrix().floats(),
                                world.floats(),
                                "{slot}/{clip}"
                            );
                        }
                    }
                }
            }
            assert!(role.try_play_anim("z01", RoleAnimationRepeatMode::Repeat(1)));
            scene.set_active(false);
            synchronize(&scene);
            for (node, expected) in pair.nodes.iter().zip(poses(visibility(slot, "z01"), |tag| {
                role.attachment_transform(tag)
            })) {
                if let Some(expected) = expected {
                    assert_eq!(
                        node.transform().borrow().matrix().floats(),
                        expected.floats()
                    );
                }
            }
            assert!(role.set_model_alpha(Some(0.44)));
            let playback = role.playback_id();
            assert!(role.set_model_alpha(None));
            assert_eq!(role.playback_id(), playback);
            role.set_active(false);
            scene.set_active(true);
            scene.update(0.);
            assert!(pair.nodes.iter().all(|node| !node.visible()));
            scene.unload();
            actor.update_world_transform(&Transform::new());
        }
    }
}
