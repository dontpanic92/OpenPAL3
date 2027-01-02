use super::ScnScene;
use super::mechanism::{ChestPhase, ChestReward, ChestState, Mechanism};
use crate::openpal3::{
    asset_manager::AssetManager,
    loaders::{
        nav_loader::{NavFile, NavMap, NavMapPoint},
        scn_loader::{ScnFile, ScnNode},
    },
    states::persistent_state::PersistentState,
};
use radiance::{
    comdef::{IAnimatedMeshComponent, IComponent, IEntityExt, ISceneExt, IStaticMeshComponent},
    components::mesh::{AnimatedMeshComponent, Geometry, MorphTarget, StaticMeshComponent},
    math::Vec3,
    rendering::{
        ComponentFactory, MaterialDef, RenderObjectHandle, RenderTarget, RenderingComponent,
        TEXTURED_NO_LIGHT_PROGRAM, Texture, TextureDef, VertexBuffer, VertexComponents,
        VideoPlayer,
    },
    scene::{CoreEntity, CoreScene},
};
use std::rc::Rc;

#[test]
#[ignore = "requires PAL3_ASSET_PATH and PAL3_EXP_GRAPHICS_ORACLE"]
fn shipped_exp_cards_draw_native_gauge_crops_and_bitmap_resource_numbers() {
    use crate::openpal3::{
        combat::{
            ending_exp::{ExpCharacter, ExpPanel, ExpPanelOverlay},
            ending_gains::GainLabels,
            ending_ui::EndingUiInput,
        },
        states::stats::Resources,
    };
    use common::store_ext::StoreExt2;
    use radiance_scripting::services::{
        sprite::SpriteUploader, texture_cache::ImguiTextureCache, texture_resolver::TextureResolver,
    };
    struct Textures;
    impl TextureResolver for Textures {
        fn resolve(&mut self, id: i64) -> Option<imgui::TextureId> {
            Some(imgui::TextureId::from(id as usize))
        }
    }
    let assets = AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    );
    for (file, dimensions) in [
        ("SLOT.tga", [128, 16]),
        ("HP.tga", [128, 8]),
        ("GP.tga", [128, 8]),
        ("MP.tga", [128, 8]),
    ] {
        let bytes = assets
            .vfs()
            .read_to_end(format!("/basedata/basedata/ui/combat/result/face/{file}",))
            .unwrap();
        let image = image::load_from_memory_with_format(&bytes, image::ImageFormat::Tga)
            .unwrap()
            .to_rgba8();
        assert_eq!([image.width(), image.height()], dimensions);
    }
    let labels = GainLabels::load(&assets).unwrap();
    let cache = ImguiTextureCache::new(Rc::new(UnusedFactory));
    let overlay = ExpPanelOverlay::load(&assets, &SpriteUploader::new(&cache)).unwrap();
    let oracle: serde_json::Value = serde_json::from_slice(
        &std::fs::read(std::env::var("PAL3_EXP_GRAPHICS_ORACLE").unwrap()).unwrap(),
    )
    .unwrap();
    let mut context = crate::test_imgui::context();
    context.set_ini_filename(None);
    context.io_mut().display_size = [1200., 900.];
    context.fonts().build_rgba32_texture();
    for (index, case) in oracle["numbers"].as_array().unwrap().iter().enumerate() {
        let value = case["value"].as_i64().unwrap() as i32;
        let snapshot = ExpCharacter {
            level: 14,
            earned_experience: 123,
            current: Resources {
                hp: value,
                qi: value,
                mp: value,
            },
            maximum: Resources {
                hp: value.max(1),
                qi: value.max(1),
                mp: value.max(1),
            },
            spell_uses: [1, 23, 45, 67, 89, 2040],
            conditions: [false, false, true, false, false],
        };
        let mut roster = [None; 5];
        roster[index % 5] = Some(snapshot);
        let mut panel = ExpPanel::new(roster, &labels, 0.).unwrap();
        {
            let mut textures = Textures;
            let surface = radiance::imgui::ImguiUiSurface::new(
                context.frame(),
                None,
                Some(&mut textures),
                radiance::ui::UiDrawLayer::Background,
                1.,
            );
            overlay
                .draw(&panel, &surface, [7., 11.], 1.5, None)
                .unwrap();
        }
        assert_eq!(context.render().total_vtx_count, 0);
        panel
            .advance_admission_to(0., EndingUiInput::default(), true)
            .unwrap();
        panel.advance_rows_to(0., true).unwrap();
        panel.advance_rows_to(0.75, true).unwrap();
        panel.advance_gauges(0.5, true).unwrap();
        {
            let mut textures = Textures;
            let surface = radiance::imgui::ImguiUiSurface::new(
                context.frame(),
                None,
                Some(&mut textures),
                radiance::ui::UiDrawLayer::Background,
                1.,
            );
            overlay
                .draw(&panel, &surface, [7., 11.], 1.5, None)
                .unwrap();
        }
        let draw = context.render();
        let list = draw.draw_lists().next().unwrap();
        let vertices = list.vtx_buffer();
        assert_eq!(vertices[8].pos, [132.25, 80.]);
        assert_eq!(vertices[10].pos, [259.75, 98.]);
        assert_eq!(vertices[8].uv, [0., 0.28125]);
        assert_eq!(vertices[10].uv, [0.66015625, 1.]);
        if value > 0 {
            assert_eq!(vertices[12].pos, [133.75, 83.]);
            assert_eq!(vertices[14].pos, [160.75, 93.5]);
            assert_eq!(vertices[12].uv, [0., 0.1875]);
            assert_eq!(vertices[14].uv, [0.13671875, 1.]);
        }
        panel.advance_gauges(100., true).unwrap();
        let before = (
            panel.rows()[0].position,
            panel.rows()[0].experience,
            panel.rows()[0].gauges[0].displayed_value(),
        );
        assert_eq!(before.2, value);
        {
            let mut textures = Textures;
            let surface = radiance::imgui::ImguiUiSurface::new(
                context.frame(),
                None,
                Some(&mut textures),
                radiance::ui::UiDrawLayer::Background,
                1.,
            );
            overlay
                .draw(&panel, &surface, [7., 11.], 1.5, None)
                .unwrap();
        }
        let draw = context.render();
        let list = draw.draw_lists().next().unwrap();
        let vertices = list.vtx_buffer();
        assert_eq!(vertices[0].pos, [7., 11.]);
        assert_eq!(vertices[2].pos, [391., 395.]);
        assert_eq!(vertices[4].col, [0x39, 0x9a, 0xad, 0xff]);
        // Three numeric strings are painted last; compare the corresponding
        // atlas quads against original EXE -> gbengine.dll execution.
        let native = case["quads"].as_array().unwrap();
        let resource = index % 3;
        let first = vertices.len() - native.len() * 12 + resource * native.len() * 4;
        for (digit, quad) in native.iter().enumerate() {
            let vertex = &vertices[first + digit * 4];
            let opposite = &vertices[first + digit * 4 + 2];
            for (actual, expected) in [
                (
                    vertex.pos[0],
                    7. + (quad[0].as_f64().unwrap() as f32 + 1.) * 400. * 1.5,
                ),
                (
                    vertex.pos[1],
                    11. + (1. - quad[3].as_f64().unwrap() as f32) * 300. * 1.5,
                ),
                (
                    opposite.pos[0],
                    7. + (quad[2].as_f64().unwrap() as f32 + 1.) * 400. * 1.5,
                ),
                (
                    opposite.pos[1],
                    11. + (1. - quad[1].as_f64().unwrap() as f32) * 300. * 1.5,
                ),
            ] {
                assert!((actual - expected).abs() < 0.001, "{case}");
            }
            assert!((vertex.uv[0] - quad[4].as_f64().unwrap() as f32).abs() < 0.0001);
            assert!((vertex.uv[1] - (1. - quad[7].as_f64().unwrap() as f32)).abs() < 0.0001);
            assert!((opposite.uv[0] - quad[6].as_f64().unwrap() as f32).abs() < 0.0001);
            assert!((opposite.uv[1] - (1. - quad[5].as_f64().unwrap() as f32)).abs() < 0.0001);
        }
        assert_eq!(
            (
                panel.rows()[0].position,
                panel.rows()[0].experience,
                panel.rows()[0].gauges[0].displayed_value()
            ),
            before
        );
    }
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH and PAL3_GAIN_NOTICE_ORACLE"]
fn shipped_gain_notices_draw_all_native_panels_and_dismiss_immediate_spell_ranks() {
    use crate::openpal3::combat::{
        ending_gains::{Gain, GainLabels, GainNotice, GainNoticeOverlay},
        ending_ui::EndingUiInput,
    };
    use radiance_scripting::services::{
        sprite::SpriteUploader, texture_cache::ImguiTextureCache, texture_resolver::TextureResolver,
    };
    struct Textures;
    impl TextureResolver for Textures {
        fn resolve(&mut self, _: i64) -> Option<imgui::TextureId> {
            Some(imgui::TextureId::from(42))
        }
    }
    let assets = AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    );
    let labels = GainLabels::load(&assets).unwrap();
    let data = assets.stats_data();
    for cue in ["wa014", "wa015"] {
        let wav = assets.load_snd_data(cue).unwrap();
        assert_eq!(&wav[..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
    }
    let cache = ImguiTextureCache::new(Rc::new(UnusedFactory));
    let mut overlay = GainNoticeOverlay::load(&assets, &SpriteUploader::new(&cache)).unwrap();
    let oracle: serde_json::Value = serde_json::from_slice(
        &std::fs::read(std::env::var("PAL3_GAIN_NOTICE_ORACLE").unwrap()).unwrap(),
    )
    .unwrap();
    let mut context = crate::test_imgui::context();
    context.set_ini_filename(None);
    context.io_mut().display_size = [1200., 900.];
    context.fonts().build_rgba32_texture();
    let mut seen = [false; 7];
    for case in oracle["cases"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|case| case["kind"] == "learned")
    {
        let gain = Gain::LearnedSpell {
            role: case["role"].as_i64().unwrap() as i32,
            spell: case["spell"].as_u64().unwrap() as u32,
        };
        let mut notice = GainNotice::new(gain, &labels, &data, 17.).unwrap();
        let index = notice.panel() as usize;
        if seen[index] {
            continue;
        }
        seen[index] = true;
        let step = notice
            .advance_to(17., EndingUiInput::default(), true)
            .unwrap();
        overlay.apply(&notice, &step);
        let ui = context.frame();
        let mut textures = Textures;
        let surface = radiance::imgui::ImguiUiSurface::new(
            ui,
            None,
            Some(&mut textures),
            radiance::ui::UiDrawLayer::Background,
            1.,
        );
        overlay.draw(&surface, [7., 11.], 1.5, None).unwrap();
        let draw = context.render();
        let list = draw.draw_lists().next().unwrap();
        let vertices = list.vtx_buffer();
        assert!(vertices.len() > 4);
        let id = case["frames"][0]["events"][0][1].as_i64().unwrap();
        let layout = oracle["layouts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|layout| layout["id"] == id)
            .unwrap();
        let rect: [f32; 4] = std::array::from_fn(|i| {
            [7., 11.][i % 2] + layout["rect"][i].as_i64().unwrap() as f32 * 1.5
        });
        assert_eq!(vertices[0].pos, [rect[0], rect[1]]);
        assert_eq!(vertices[2].pos, [rect[2], rect[3]]);
        assert_eq!(vertices[0].uv, [0., 0.]);
        assert_eq!(vertices[2].uv, [1., 1.]);
        let step = notice
            .advance_to(
                17.25,
                EndingUiInput {
                    pressed: true,
                    ..Default::default()
                },
                true,
            )
            .unwrap();
        overlay.apply(&notice, &step);
        let ui = context.frame();
        let mut textures = Textures;
        let surface = radiance::imgui::ImguiUiSurface::new(
            ui,
            None,
            Some(&mut textures),
            radiance::ui::UiDrawLayer::Background,
            1.,
        );
        overlay.draw(&surface, [7., 11.], 1.5, None).unwrap();
        assert_eq!(context.render().total_vtx_count, 0);
    }
    assert!(seen.into_iter().all(|seen| seen));
    let mut notice = GainNotice::new(
        Gain::SpellLevel {
            role: 0,
            spell: 301,
            level: 2,
        },
        &labels,
        &data,
        17.,
    )
    .unwrap();
    let step = notice
        .advance_to(
            17.,
            EndingUiInput {
                pressed: true,
                ..Default::default()
            },
            true,
        )
        .unwrap();
    assert!(step.finished);
    overlay.apply(&notice, &step);
    let ui = context.frame();
    let mut textures = Textures;
    let surface = radiance::imgui::ImguiUiSurface::new(
        ui,
        None,
        Some(&mut textures),
        radiance::ui::UiDrawLayer::Background,
        1.,
    );
    overlay.draw(&surface, [7., 11.], 1.5, None).unwrap();
    assert_eq!(context.render().total_vtx_count, 0);
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH and PAL3_REWARD_NOTICE_ORACLE"]
fn shipped_reward_notices_draw_real_art_and_item_names() {
    use crate::openpal3::combat::{
        ending_rewards::{Reward, RewardLabels, RewardNotice, RewardNoticeOverlay},
        ending_ui::EndingUiInput,
    };
    use radiance_scripting::services::{
        sprite::SpriteUploader, texture_cache::ImguiTextureCache, texture_resolver::TextureResolver,
    };
    struct Textures;
    impl TextureResolver for Textures {
        fn resolve(&mut self, _: i64) -> Option<imgui::TextureId> {
            Some(imgui::TextureId::from(42))
        }
    }
    let assets = AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    );
    let labels = RewardLabels::load(&assets).unwrap();
    let data = assets.stats_data();
    let definition = data.item(8147).unwrap();
    let mut notice =
        RewardNotice::new(Reward::Item { id: 8147, count: 2 }, &labels, &data, 17.).unwrap();
    assert!(notice.text().contains(&definition.name));
    let cache = ImguiTextureCache::new(Rc::new(UnusedFactory));
    let mut overlay = RewardNoticeOverlay::load(&assets, &SpriteUploader::new(&cache)).unwrap();
    let oracle: serde_json::Value = serde_json::from_slice(
        &std::fs::read(std::env::var("PAL3_REWARD_NOTICE_ORACLE").unwrap()).unwrap(),
    )
    .unwrap();
    let step = notice
        .advance_to(17., EndingUiInput::default(), true)
        .unwrap();
    overlay.apply(&notice, &step);
    let mut context = crate::test_imgui::context();
    context.set_ini_filename(None);
    context.io_mut().display_size = [1200., 900.];
    context.fonts().build_rgba32_texture();
    let ui = context.frame();
    let mut textures = Textures;
    let surface = radiance::imgui::ImguiUiSurface::new(
        ui,
        None,
        Some(&mut textures),
        radiance::ui::UiDrawLayer::Background,
        1.,
    );
    overlay.draw(&surface, [0., 0.], 1.5, None).unwrap();
    let data = context.render();
    let list = data.draw_lists().next().unwrap();
    let vertices = list.vtx_buffer();
    assert!(vertices.len() > 4);
    let rect: [f32; 4] =
        std::array::from_fn(|i| oracle["layout"]["rect"][i].as_i64().unwrap() as f32 * 1.5);
    assert_eq!(vertices[0].pos, [rect[0], rect[1]]);
    assert_eq!(vertices[2].pos, [rect[2], rect[3]]);
    assert_eq!(vertices[0].uv, [0., 0.]);
    assert_eq!(vertices[2].uv, [1., 1.]);
    let step = notice
        .advance_to(
            17.25,
            EndingUiInput {
                pressed: true,
                ..Default::default()
            },
            true,
        )
        .unwrap();
    overlay.apply(&notice, &step);
    let ui = context.frame();
    let mut textures = Textures;
    let surface = radiance::imgui::ImguiUiSurface::new(
        ui,
        None,
        Some(&mut textures),
        radiance::ui::UiDrawLayer::Background,
        1.,
    );
    overlay.draw(&surface, [0., 0.], 1.5, None).unwrap();
    assert_eq!(context.render().total_vtx_count, 0);
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH and PAL3_ENDING_UI_ORACLE"]
fn shipped_ending_banners_draw_native_rectangles_and_fade_above_ui() {
    use crate::openpal3::combat::{
        camera::Ending,
        ending_ui::{EndingOverlay, EndingUiInput, EndingUiKind, EndingUiTask},
    };
    use radiance_scripting::services::{
        sprite::SpriteUploader, texture_cache::ImguiTextureCache, texture_resolver::TextureResolver,
    };
    struct Textures;
    impl TextureResolver for Textures {
        fn resolve(&mut self, _: i64) -> Option<imgui::TextureId> {
            Some(imgui::TextureId::from(42))
        }
    }
    let assets = AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    );
    let cache = ImguiTextureCache::new(Rc::new(UnusedFactory));
    let mut overlay = EndingOverlay::load(&assets, &SpriteUploader::new(&cache)).unwrap();
    let oracle: serde_json::Value = serde_json::from_slice(
        &std::fs::read(std::env::var("PAL3_ENDING_UI_ORACLE").unwrap()).unwrap(),
    )
    .unwrap();
    let mut context = crate::test_imgui::context();
    context.set_ini_filename(None);
    context.io_mut().display_size = [1200., 900.];
    context.fonts().build_rgba32_texture();
    for (index, ending) in [Ending::Victory, Ending::Defeat].into_iter().enumerate() {
        let mut task = EndingUiTask::new(EndingUiKind::Banner(ending), 17., 3., [0; 3]).unwrap();
        overlay.apply(
            &task
                .advance_to(17., EndingUiInput::default(), true)
                .unwrap(),
        );
        let ui = context.frame();
        let mut bg_textures = Textures;
        let mut fg_textures = Textures;
        let background = radiance::imgui::ImguiUiSurface::new(
            ui,
            None,
            Some(&mut bg_textures),
            radiance::ui::UiDrawLayer::Background,
            1.,
        );
        let foreground = radiance::imgui::ImguiUiSurface::new(
            ui,
            None,
            Some(&mut fg_textures),
            radiance::ui::UiDrawLayer::Foreground,
            1.,
        );
        overlay
            .draw(&background, &foreground, [0., 0.], 1.5, None)
            .unwrap();
        let data = context.render();
        let vertices: Vec<_> = data
            .draw_lists()
            .flat_map(|list| list.vtx_buffer().iter())
            .collect();
        assert_eq!(vertices.len(), 4);
        let rect: [f32; 4] = std::array::from_fn(|i| {
            oracle["layouts"][index]["rect"][i].as_i64().unwrap() as f32 * 1.5
        });
        assert_eq!(vertices[0].pos, [rect[0], rect[1]]);
        assert_eq!(vertices[2].pos, [rect[2], rect[3]]);
        assert_eq!(vertices[0].uv, [0., 0.]);
        assert_eq!(vertices[2].uv, [1., 1.]);
        overlay.apply(
            &task
                .advance_to(
                    17.1,
                    EndingUiInput {
                        pressed: true,
                        ..Default::default()
                    },
                    true,
                )
                .unwrap(),
        );
    }
    let mut task = EndingUiTask::new(EndingUiKind::FadeOut, 17., 1., [0; 3]).unwrap();
    overlay.apply(
        &task
            .advance_to(17., EndingUiInput::default(), true)
            .unwrap(),
    );
    overlay.apply(
        &task
            .advance_to(17.5, EndingUiInput::default(), true)
            .unwrap(),
    );
    // Applying an unrelated callback does not reset the persistent curtain.
    let mut wait = EndingUiTask::new(EndingUiKind::Wait, 17.5, 5., [0; 3]).unwrap();
    overlay.apply(
        &wait
            .advance_to(17.5, EndingUiInput::default(), true)
            .unwrap(),
    );
    let ui = context.frame();
    ui.get_background_draw_list()
        .add_rect([100., 100.], [200., 200.], [1., 1., 1., 1.])
        .filled(true)
        .build();
    let mut bg_textures = Textures;
    let mut fg_textures = Textures;
    let background = radiance::imgui::ImguiUiSurface::new(
        ui,
        None,
        Some(&mut bg_textures),
        radiance::ui::UiDrawLayer::Background,
        1.,
    );
    let foreground = radiance::imgui::ImguiUiSurface::new(
        ui,
        None,
        Some(&mut fg_textures),
        radiance::ui::UiDrawLayer::Foreground,
        1.,
    );
    overlay
        .draw(&background, &foreground, [0., 0.], 1.5, None)
        .unwrap();
    let data = context.render();
    let last = data.draw_lists().last().unwrap();
    let vertices = last.vtx_buffer();
    assert_eq!(vertices[0].pos, [0., 0.]);
    assert_eq!(vertices[2].pos, [1200., 900.]);
    assert_eq!(vertices[0].col, [0, 0, 0, 127]);
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH and PAL3_ENDING_ORACLE"]
fn shipped_victory_survivors_wait_for_real_over_and_do_not_restore_stale_owners() {
    use super::{RoleAnimationRepeatMode, RoleController};
    use crate::openpal3::{
        combat::{
            battle::{BattleState, PhysicalActor},
            ending_presentation::VictoryPose,
            timeline::Opening,
        },
        states::stats::{Attributes, Resources},
    };
    let assets = Rc::new(AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    ));
    let oracle: serde_json::Value = serde_json::from_slice(
        &std::fs::read(std::env::var("PAL3_ENDING_ORACLE").unwrap()).unwrap(),
    )
    .unwrap();
    for (slot, model) in [(0, "101"), (4, "102")] {
        for (hp, defending, idle) in [(100, false, "z04"), (10, false, "z17"), (100, true, "z141")]
        {
            let entity =
                super::create_mv3_entity(assets.clone(), model, idle, "victory".into(), true)
                    .unwrap();
            let controller = RoleController::get_role_controller(entity.clone()).unwrap();
            let role = controller.inner::<RoleController>();
            role.set_active(true);
            role.set_auto_play_idle(false);
            role.play_anim(idle, RoleAnimationRepeatMode::Loop);
            entity.load();
            let make_battle = |hp, enabled, removed, unsupported| {
                let mut actor = PhysicalActor::new(
                    1,
                    Attributes {
                        hp: 100,
                        ..Default::default()
                    },
                    Resources { hp, qi: 0, mp: 0 },
                );
                actor.vitals.enabled = enabled;
                actor.vitals.removed = removed;
                actor.vitals.defending = defending;
                actor.unsupported_turn_effects = unsupported;
                let mut actors = std::array::from_fn(|_| None);
                actors[slot] = Some(actor);
                BattleState::new(actors, Opening::Normal, 1, 0)
            };
            let battle = make_battle(hp, true, false, false);
            let rendering = entity.get_rendering_component().unwrap();
            let playback = role.playback_id();
            VictoryPose::preflight(&battle, slot, &entity).unwrap();
            for invalid in [
                make_battle(0, true, false, false),
                make_battle(hp, false, false, false),
                make_battle(hp, true, true, false),
                make_battle(hp, true, false, true),
                BattleState::new(std::array::from_fn(|_| None), Opening::Normal, 1, 0),
            ] {
                assert!(VictoryPose::start(&invalid, slot, entity.clone(), 45.).is_err());
            }
            assert!(VictoryPose::start(&battle, slot, entity.clone(), f32::NAN).is_err());
            assert_eq!(role.playback_id(), playback);
            assert!(Rc::ptr_eq(
                &rendering,
                &entity.get_rendering_component().unwrap()
            ));

            entity
                .transform()
                .borrow_mut()
                .rotate_axis_angle(&Vec3::new(0., 1., 0.), 123f32.to_radians());
            let mut pose = VictoryPose::start(&battle, slot, entity.clone(), 45.).unwrap();
            let group = oracle["groups"]
                .as_array()
                .unwrap()
                .iter()
                .find(|case| {
                    case["slot"] == slot
                        && case["owned"] == true
                        && case["busy"] == false
                        && case["condition"] == 0
                })
                .unwrap();
            assert!(group["admitted"].as_bool().unwrap());
            assert!(!group["done"].as_bool().unwrap());
            assert_eq!(role.active_animation_name(), "z20");
            let matrix = entity.transform().borrow().matrix().clone();
            let yaw = matrix[0][2].atan2(matrix[2][2]).to_degrees();
            assert!((yaw - group["yaw"].as_f64().unwrap() as f32).abs() < 0.0001);
            assert!(VictoryPose::start(&battle, slot, entity.clone(), 45.).is_err());
            // Host time alone cannot complete a rendered animation.
            for _ in 0..100 {
                let step = pose.advance(&battle, true).unwrap();
                assert!(!step.over && !step.finished);
            }
            let mut over = false;
            for _ in 0..1000 {
                let step = pose.advance(&battle, true).unwrap();
                assert!(!step.finished);
                if step.over {
                    over = true;
                    break;
                }
                entity.update(1. / 60.);
            }
            assert!(over);
            assert!(pose.advance(&battle, true).unwrap().finished);
            assert_eq!(role.active_animation_name(), idle);
            assert_eq!(role.repeat_mode(), RoleAnimationRepeatMode::Loop);
            let playback = role.playback_id();
            assert!(pose.advance(&battle, true).unwrap().finished);
            assert_eq!(role.playback_id(), playback);
            assert!(entity.visible());

            let mut stale = VictoryPose::start(&battle, slot, entity.clone(), 45.).unwrap();
            role.play_anim(idle, RoleAnimationRepeatMode::Loop);
            let mut current = VictoryPose::start(&battle, slot, entity.clone(), 45.).unwrap();
            let playback = role.playback_id();
            assert!(stale.advance(&battle, true).is_err());
            drop(stale);
            assert_eq!(role.playback_id(), playback);
            assert!(current.advance(&battle, true).is_ok());
            assert!(current.advance(&battle, false).is_err());
            assert_eq!(role.playback_id(), playback);
            assert_eq!(role.active_animation_name(), "z20");
            drop(current);
            role.play_anim(idle, RoleAnimationRepeatMode::Loop);
            let mut stale = VictoryPose::start(&battle, slot, entity.clone(), 45.).unwrap();
            let mut over = false;
            for _ in 0..1000 {
                if stale.advance(&battle, true).unwrap().over {
                    over = true;
                    break;
                }
                entity.update(1. / 60.);
            }
            assert!(over);
            role.play_anim("z05", RoleAnimationRepeatMode::Repeat(1));
            let playback = role.playback_id();
            assert!(stale.advance(&battle, true).is_err());
            assert_eq!(role.playback_id(), playback);
            assert_eq!(role.active_animation_name(), "z05");
            drop(stale);
            entity.unload();
        }
    }
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH and PAL3_DEATH_VISUAL_ORACLE"]
fn shipped_death_reactions_follow_native_over_visibility_and_idle_rules() {
    use super::{RoleAnimationRepeatMode, RoleController};
    use crate::openpal3::{
        combat::{
            battle::{BattleState, PhysicalActor},
            reaction_presentation::HitReaction,
            timeline::Opening,
        },
        states::stats::{Attributes, Resources},
    };
    let assets = Rc::new(AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    ));
    let oracle: serde_json::Value = serde_json::from_slice(
        &std::fs::read(std::env::var("PAL3_DEATH_VISUAL_ORACLE").unwrap()).unwrap(),
    )
    .unwrap();
    for (slot, model, rest) in [(0, "101", "z04"), (4, "102", "z04"), (5, "B06", "z1")] {
        for (hp, enabled, defending) in [
            (0, false, false),
            (10, true, false),
            (100, true, false),
            (100, true, true),
        ] {
            let entity =
                super::create_mv3_entity(assets.clone(), model, rest, "reaction".into(), true)
                    .unwrap();
            let controller = RoleController::get_role_controller(entity.clone()).unwrap();
            let role = controller.inner::<RoleController>();
            role.set_active(true);
            role.set_auto_play_idle(false);
            entity.load();
            let mut actor = PhysicalActor::new(
                1,
                Attributes {
                    hp: 100,
                    ..Default::default()
                },
                Resources { hp, qi: 0, mp: 0 },
            );
            actor.vitals.enabled = enabled;
            actor.vitals.defending = defending;
            actor.role_id = (slot >= 5).then_some(706);
            let mut actors = std::array::from_fn(|_| None);
            actors[slot] = Some(actor);
            let battle = BattleState::new(actors, Opening::Normal, 1, 0);
            let old_playback = role.playback_id();
            let rendering = entity.get_rendering_component().unwrap();
            HitReaction::preflight(&battle, slot, &entity).unwrap();
            assert_eq!(role.playback_id(), old_playback);
            assert!(Rc::ptr_eq(
                &rendering,
                &entity.get_rendering_component().unwrap()
            ));
            let case = oracle["reactions"]
                .as_array()
                .unwrap()
                .iter()
                .find(|case| {
                    case["slot"] == slot
                        && case["enabled"] == enabled
                        && case["defending"] == defending
                        && case["event"] == 0x6f766572u32
                })
                .unwrap();
            let mut reaction = HitReaction::start(&battle, slot, entity.clone()).unwrap();
            assert_eq!(
                role.active_animation_name(),
                if slot >= 5 {
                    "b"
                } else if defending {
                    "z142"
                } else {
                    "z05"
                }
            );
            let mut over = false;
            for _ in 0..1000 {
                let report = reaction.advance(&battle, true).unwrap();
                assert!(!report.finished);
                if report.over {
                    over = true;
                    assert_eq!(
                        report.hidden,
                        slot >= 5 && !case["task_visible"].as_bool().unwrap()
                    );
                    assert_eq!(entity.visible(), !report.hidden);
                    break;
                }
                assert!(entity.visible());
                entity.update(1. / 60.);
            }
            assert!(over);
            assert!(role.is_active());
            assert_eq!(battle.actor(slot).unwrap().vitals.enabled, enabled);
            assert!(!battle.actor(slot).unwrap().vitals.removed);
            assert!(reaction.advance(&battle, true).unwrap().finished);
            assert_eq!(
                role.active_animation_name(),
                if slot >= 5 {
                    "z1"
                } else if hp == 0 {
                    "z18"
                } else if defending {
                    "z141"
                } else if hp == 10 {
                    "z17"
                } else {
                    "z04"
                }
            );
            assert_eq!(role.repeat_mode(), RoleAnimationRepeatMode::Loop);
            let playback = role.playback_id();
            assert!(reaction.advance(&battle, true).unwrap().finished);
            assert_eq!(role.playback_id(), playback);

            if slot == 0 && hp == 100 && !defending {
                let mut stale = HitReaction::start(&battle, slot, entity.clone()).unwrap();
                let mut current = HitReaction::start(&battle, slot, entity.clone()).unwrap();
                assert!(stale.advance(&battle, true).is_err());
                drop(stale);
                assert!(entity.visible());
                assert!(current.advance(&battle, true).is_ok());
                assert!(current.advance(&battle, false).is_err());
                drop(current);
            }
            entity.unload();
        }
    }
}

#[test]
#[ignore = "requires original game assets via PAL3_ASSET_PATH"]
fn shipped_presentation_host_drives_entry_melee_and_death_without_synthetic_completion() {
    use super::RoleController;
    use crate::openpal3::{
        combat::{
            arena::{ArenaConfig, BattleArena},
            battle::{BattleState, PhysicalActor},
            commands::BattleCommands,
            ending_music::EndingMusicState,
            ending_ui::EndingUiInput,
            lifecycle::{
                BattleOutcome, BattleSettings, BattleTerminal, TerminalPhase, TerminalSignals,
            },
            presentation_host::BattlePresentationHost,
            settlement::BattleSettlement,
            timeline::Opening,
        },
        states::persistent_state::PersistentState,
        states::stats::{Attributes, Resources},
    };
    use radiance::comdef::ISceneExt;
    let assets = Rc::new(AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    ));
    let config = ArenaConfig::load(&assets).unwrap();
    for (source, replay, stale_ending) in [
        (0, false, false),
        (5, false, false),
        (0, true, false),
        (0, false, true),
    ] {
        let target = if source == 0 { 5 } else { 0 };
        let mut actors = std::array::from_fn(|_| None);
        for slot in [0, 5] {
            let mut actor = PhysicalActor::new(
                20,
                Attributes {
                    hp: 10000,
                    attack: 350,
                    defense: 30,
                    speed: 3,
                    ..Default::default()
                },
                Resources {
                    hp: if slot == target { 1 } else { 10000 },
                    qi: 0,
                    mp: 0,
                },
            );
            actor.normal_attack = 924;
            actor.role_id = (slot == 5).then_some(706);
            actors[slot] = Some(actor);
        }
        let opening = if source == 0 {
            Opening::PartyReady
        } else {
            Opening::EnemiesReady
        };
        let commands = BattleCommands::new(BattleState::new(actors, opening, 1, 0));
        let mut formation = [None; 11];
        formation[0] = Some(3);
        formation[5] = Some(1);
        let (mut arena, entry) = BattleArena::load_ordinary_entry(
            &assets,
            &config,
            config.select("q01", "x", 0).unwrap(),
            &formation,
            4. / 3.,
        )
        .unwrap();
        for (slot, model, rest) in [(0, "101", "z04"), (5, "B06", "z1")] {
            arena
                .add_actor(
                    slot,
                    super::create_mv3_entity(
                        assets.clone(),
                        model,
                        rest,
                        format!("host-{slot}"),
                        true,
                    )
                    .unwrap(),
                )
                .unwrap();
        }
        let mut host = BattlePresentationHost::new(arena, commands, entry).unwrap();
        host.arena().scene.set_active(true);
        host.arena().scene.load();
        let victim = host.arena().actor(target).unwrap();
        let victim_controller = RoleController::get_role_controller(victim.clone()).unwrap();
        let victim_role = victim_controller.inner::<RoleController>();
        assert!(host.queue_attack(source, target).is_err());
        for _ in 0..120 {
            host.advance(1. / 60.).unwrap();
            host.arena().scene.update(1. / 60.);
            assert_eq!(
                host.commands()
                    .battle()
                    .actor(target)
                    .unwrap()
                    .vitals
                    .current
                    .hp,
                1
            );
            if host.entry_finished() {
                break;
            }
        }
        assert!(host.entry_finished());
        host.queue_attack(source, target).unwrap();
        assert!(host.queue_attack(source, target).is_err());
        if replay {
            host.advance(1. / 60.).unwrap();
            let source_entity = host.arena().actor(source).unwrap();
            let source_controller = RoleController::get_role_controller(source_entity).unwrap();
            let source_role = source_controller.inner::<RoleController>();
            source_role.play_anim("z04", super::RoleAnimationRepeatMode::Loop);
            let playback = source_role.playback_id();
            let cancelled = host
                .advance(1. / 60.)
                .unwrap()
                .melees
                .into_iter()
                .next()
                .unwrap()
                .1;
            assert!(cancelled.cancelled && cancelled.hits.is_empty());
            assert!(host.blocked().is_some());
            assert_eq!(source_role.playback_id(), playback);
            assert_eq!(
                host.commands()
                    .battle()
                    .actor(target)
                    .unwrap()
                    .vitals
                    .current
                    .hp,
                1
            );
            assert!(host.advance(1. / 60.).is_err());
            host.arena().scene.unload();
            continue;
        }
        let mut hits = 0;
        let mut hidden = false;
        let mut reaction_done = false;
        let mut completed = false;
        for _ in 0..1000 {
            let step = host.advance(1. / 60.).unwrap();
            assert!(host.blocked().is_none());
            if let Some((_, melee)) = step.melees.into_iter().next() {
                assert!(!melee.cancelled);
                hits += melee.hits.len();
                if !melee.hits.is_empty() {
                    assert_eq!(
                        host.commands()
                            .battle()
                            .actor(target)
                            .unwrap()
                            .vitals
                            .current
                            .hp,
                        0
                    );
                    assert!(
                        !host
                            .commands()
                            .battle()
                            .actor(target)
                            .unwrap()
                            .vitals
                            .enabled
                    );
                    assert!(victim.visible());
                    let admitted = host.advance(0.).unwrap();
                    assert!(
                        admitted
                            .reactions
                            .iter()
                            .any(|(slot, reaction)| *slot == target
                                && !reaction.over
                                && !reaction.finished)
                    );
                    assert_eq!(
                        victim_role.active_animation_name(),
                        if target < 5 { "z05" } else { "b" }
                    );
                }
            }
            for (slot, reaction) in step.reactions {
                assert_eq!(slot, target);
                if reaction.over {
                    hidden = reaction.hidden;
                    assert_eq!(hidden, target >= 5);
                    assert_eq!(victim.visible(), !hidden);
                }
                reaction_done |= reaction.finished;
            }
            if hits > 0 && !host.has_pending_presentations() {
                completed = true;
                break;
            }
            host.arena().scene.update(1. / 60.);
        }
        assert!(completed && reaction_done && hits == 1);
        assert_eq!(hidden, target >= 5);
        assert_eq!(
            victim_role.active_animation_name(),
            if target < 5 { "z18" } else { "z1" }
        );
        assert!(
            !host
                .commands()
                .battle()
                .actor(target)
                .unwrap()
                .vitals
                .removed
        );
        assert!(
            host.commands()
                .battle()
                .actor(target)
                .unwrap()
                .death_credit
                .is_some()
        );
        assert!(
            !host
                .commands()
                .battle()
                .timeline()
                .meter(source)
                .unwrap()
                .held()
        );
        assert!(host.queue_attack(source, target).is_err());
        let victim_playback = victim_role.playback_id();
        for _ in 0..3 {
            assert!(host.advance(1. / 60.).unwrap().melees.is_empty());
            host.arena().scene.update(1. / 60.);
        }
        assert_eq!(victim_role.playback_id(), victim_playback);

        let mut terminal = BattleTerminal::new(BattleSettings::default());
        assert_eq!(
            terminal.select(
                host.commands().battle(),
                TerminalSignals {
                    rounds: host.commands().rounds(),
                    blocking_hit_group: false,
                    victory_group_active: true,
                    active_presentations: 1,
                }
            ),
            Some(if source == 0 {
                TerminalPhase::Victory
            } else {
                TerminalPhase::Defeat
            }),
        );
        let outcome = if source == 0 {
            BattleOutcome::Victory
        } else {
            BattleOutcome::Defeat
        };
        let data = assets.stats_data();
        let mut state = PersistentState::new("OpenPAL3".into());
        state
            .stats_mut()
            .apply_battle_progress(0, data.experience_threshold(20), 20)
            .unwrap();
        let state_before = serde_json::to_string(&state).unwrap();
        let settlement =
            BattleSettlement::prepare(host.commands().battle(), &state, &data, outcome, true)
                .unwrap();
        let report_before = settlement.report().clone();
        let report = (source == 0).then_some(settlement.report());
        assert!(
            host.begin_ending(
                &assets,
                &terminal,
                if source == 0 {
                    None
                } else {
                    Some(settlement.report())
                },
                EndingMusicState::default(),
            )
            .is_err()
        );
        assert!(host.ending().is_none());
        if source == 0 {
            let mut mismatched = settlement.report().clone();
            mismatched.result_cards[0] = None;
            let playback = victim_role.playback_id();
            assert!(
                host.begin_ending(
                    &assets,
                    &terminal,
                    Some(&mismatched),
                    EndingMusicState::default(),
                )
                .is_err()
            );
            assert!(host.ending().is_none());
            assert_eq!(victim_role.playback_id(), playback);
        }
        host.begin_ending(&assets, &terminal, report, EndingMusicState::default())
            .unwrap();
        assert!(
            host.begin_ending(&assets, &terminal, report, EndingMusicState::default())
                .is_err()
        );
        assert!(host.queue_attack(source, target).is_err());
        assert!(
            terminal
                .finish(host.ending_terminal_signals().unwrap())
                .is_none()
        );
        let source_entity = host.arena().actor(source).unwrap();
        let source_controller = RoleController::get_role_controller(source_entity).unwrap();
        let source_role = source_controller.inner::<RoleController>();

        // No engine scene tick: press edges can dismiss the real central
        // callbacks, but cannot advance a rendered survivor or camera clock.
        let mut published = false;
        for _ in 0..100 {
            let step = host
                .advance_with_ending_input(
                    0.,
                    EndingUiInput {
                        pressed: true,
                        ..Default::default()
                    },
                    false,
                )
                .unwrap()
                .ending
                .unwrap();
            assert!(!step.camera_finished);
            assert!(
                step.survivors
                    .iter()
                    .all(|(_, step)| !step.over && !step.finished)
            );
            let signals = host.ending_terminal_signals().unwrap();
            if let Some(result) = terminal.finish(signals) {
                assert_eq!(result, outcome);
                assert!(!signals.victory_group_active);
                assert_eq!(signals.active_presentations, i32::from(source == 0));
                published = true;
                break;
            }
        }
        assert!(published);
        assert_eq!(settlement.report(), &report_before);
        assert_eq!(serde_json::to_string(&state).unwrap(), state_before);
        if source == 0 {
            assert_eq!(source_role.active_animation_name(), "z20");
            let panel = host
                .ending()
                .unwrap()
                .victory_presentation()
                .unwrap()
                .panel();
            assert!(panel.visible());
            assert_eq!(panel.rows()[0].experience, None);
            if stale_ending {
                source_role.play_anim("z05", super::RoleAnimationRepeatMode::Repeat(1));
                let playback = source_role.playback_id();
                assert!(host.advance(0.).is_err());
                assert!(host.ending_terminal_signals().is_none());
                assert_eq!(source_role.playback_id(), playback);
                host.arena().scene.unload();
                continue;
            }
            let ui_start = host.commands().battle().timeline().time();
            assert!(
                host.advance_ending_rows_to(ui_start)
                    .unwrap()
                    .unwrap()
                    .events
                    .is_empty()
            );
            host.advance_ending_gauges(0.5).unwrap();
            assert_eq!(source_role.active_animation_name(), "z20");
            let mut restored = false;
            for _ in 0..1000 {
                host.arena().scene.update(1. / 60.);
                let step = host.advance(1. / 60.).unwrap().ending.unwrap();
                if step.survivors.iter().any(|(_, step)| step.finished) {
                    restored = true;
                    assert_eq!(
                        host.ending_terminal_signals().unwrap().active_presentations,
                        1
                    );
                    break;
                }
            }
            assert!(restored);
            assert_eq!(source_role.active_animation_name(), "z04");
            host.advance(0.).unwrap();
            assert_eq!(
                host.ending_terminal_signals().unwrap().active_presentations,
                0
            );
            host.advance_ending_rows_to(ui_start + 2.).unwrap();
            assert_eq!(
                host.ending()
                    .unwrap()
                    .victory_presentation()
                    .unwrap()
                    .panel()
                    .rows()[0]
                    .experience,
                Some(report_before.result_cards[0].unwrap().earned_experience),
            );
        }
        assert!(
            terminal
                .finish(host.ending_terminal_signals().unwrap())
                .is_none()
        );
        host.arena().scene.set_active(false);
        assert!(host.advance(1. / 60.).is_err());
        assert!(host.blocked().is_some());
        assert!(host.queue_attack(source, target).is_err());
        host.arena().scene.unload();
    }
}

#[test]
#[ignore = "requires original game assets via PAL3_ASSET_PATH"]
fn shipped_victory_return_handoff_preserves_owners_reactions_and_staged_settlement() {
    use super::RoleController;
    use crate::openpal3::{
        combat::{
            arena::{ArenaConfig, BattleArena},
            battle::{BattleState, PhysicalActor},
            commands::BattleCommands,
            ending_music::EndingMusicState,
            ending_ui::EndingUiInput,
            lifecycle::{
                BattleOutcome, BattleSettings, BattleTerminal, TerminalPhase, TerminalSignals,
            },
            presentation_host::BattlePresentationHost,
            settlement::BattleSettlement,
            timeline::Opening,
        },
        states::persistent_state::PersistentState,
        states::stats::{Attributes, Resources},
    };
    use radiance::comdef::ISceneExt;
    let assets = Rc::new(AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    ));
    let config = ArenaConfig::load(&assets).unwrap();
    for (source, stale_return, low_hp) in [
        (0, false, false),
        (4, false, false),
        (0, true, false),
        (0, false, true),
    ] {
        let mut actors = std::array::from_fn(|_| None);
        for slot in [0, 4, 5] {
            let mut actor = PhysicalActor::new(
                20,
                Attributes {
                    hp: 10000,
                    attack: 350,
                    defense: 30,
                    speed: 3,
                    ..Default::default()
                },
                Resources {
                    hp: if slot == 5 {
                        1
                    } else if slot == source && low_hp {
                        1000
                    } else {
                        10000
                    },
                    qi: 0,
                    mp: 0,
                },
            );
            actor.normal_attack = 924;
            actor.role_id = (slot == 5).then_some(706);
            actors[slot] = Some(actor);
        }
        let commands = BattleCommands::new(BattleState::new(actors, Opening::PartyReady, 1, 0));
        let mut formation = [None; 11];
        formation[0] = Some(3);
        formation[4] = Some(4);
        formation[5] = Some(1);
        let (mut arena, entry) = BattleArena::load_ordinary_entry(
            &assets,
            &config,
            config.select("q01", "x", 0).unwrap(),
            &formation,
            4. / 3.,
        )
        .unwrap();
        for (slot, model, rest) in [(0, "101", "z04"), (4, "102", "z04"), (5, "B06", "z1")] {
            let rest = if slot == source && low_hp {
                "z17"
            } else {
                rest
            };
            arena
                .add_actor(
                    slot,
                    super::create_mv3_entity(
                        assets.clone(),
                        model,
                        rest,
                        format!("return-handoff-{slot}"),
                        true,
                    )
                    .unwrap(),
                )
                .unwrap();
        }
        let mut host = BattlePresentationHost::new(arena, commands, entry).unwrap();
        host.arena().scene.set_active(true);
        host.arena().scene.load();
        for _ in 0..120 {
            host.advance(1. / 60.).unwrap();
            host.arena().scene.update(1. / 60.);
            if host.entry_finished() {
                break;
            }
        }
        assert!(host.entry_finished());
        let entity = host.arena().actor(source).unwrap();
        let controller = RoleController::get_role_controller(entity.clone()).unwrap();
        let role = controller.inner::<RoleController>();
        let rest = host.arena().rest_positions[source].unwrap();
        let victim = host.arena().actor(5).unwrap();
        host.queue_attack(source, 5).unwrap();
        let mut hits = 0;
        let mut reaction_done = false;
        for _ in 0..1000 {
            let step = host.advance(1. / 60.).unwrap();
            hits += step.melees.into_iter().next().unwrap().1.hits.len();
            reaction_done |= step.reactions.iter().any(|(_, step)| step.finished);
            if hits > 0 {
                break;
            }
            host.arena().scene.update(1. / 60.);
        }
        assert_eq!(hits, 1);
        let mut terminal = BattleTerminal::new(BattleSettings::default());
        assert_eq!(
            terminal.select(
                host.commands().battle(),
                TerminalSignals {
                    rounds: host.commands().rounds(),
                    blocking_hit_group: false,
                    victory_group_active: true,
                    active_presentations: 1,
                },
            ),
            Some(TerminalPhase::Victory),
        );
        let data = assets.stats_data();
        let mut state = PersistentState::new("OpenPAL3".into());
        for slot in [0, 4] {
            state.party_mut().set_in_team(slot as i32, true);
            state
                .stats_mut()
                .apply_battle_progress(slot, data.experience_threshold(20), 20)
                .unwrap();
        }
        let state_before = serde_json::to_string(&state).unwrap();
        let settlement = BattleSettlement::prepare(
            host.commands().battle(),
            &state,
            &data,
            BattleOutcome::Victory,
            true,
        )
        .unwrap();
        let report_before = settlement.report().clone();
        // The attack still owns future marker polling: admission must fail
        // without touching its generation or the staged report.
        let playback = role.playback_id();
        assert!(
            host.begin_ending(
                &assets,
                &terminal,
                Some(settlement.report()),
                EndingMusicState::default(),
            )
            .is_err()
        );
        assert_eq!(role.playback_id(), playback);
        let mut admitted = false;
        for _ in 0..1000 {
            host.arena().scene.update(1. / 60.);
            let step = host.advance(1. / 60.).unwrap();
            assert!(step.melees.first().unwrap().1.hits.iter().all(|hit| {
                hit.recipient.is_none() && hit.hp_change == 0 && hit.qi_change == 0
            }));
            reaction_done |= step.reactions.iter().any(|(_, step)| step.finished);
            if host
                .begin_ending(
                    &assets,
                    &terminal,
                    Some(settlement.report()),
                    EndingMusicState::default(),
                )
                .is_ok()
            {
                admitted = true;
                break;
            }
        }
        assert!(admitted && host.has_pending_presentations());
        assert!(
            host.commands()
                .battle()
                .timeline()
                .meter(source)
                .unwrap()
                .held()
        );
        assert!(host.queue_attack(source, 5).is_err());
        let contact = entity.transform().borrow().position();
        assert!(Vec3::sub(&contact, &rest).norm() > 1.);
        if stale_return {
            role.play_anim("z05", super::RoleAnimationRepeatMode::Repeat(1));
            let playback = role.playback_id();
            let step = host.advance(0.).unwrap();
            assert!(step.melees.into_iter().next().unwrap().1.cancelled);
            assert!(step.ending.is_none());
            assert!(host.blocked().is_some());
            assert!(host.ending_terminal_signals().is_none());
            assert_eq!(role.playback_id(), playback);
            assert_eq!(settlement.report(), &report_before);
            assert_eq!(
                BattleSettlement::prepare(
                    host.commands().battle(),
                    &state,
                    &data,
                    BattleOutcome::Victory,
                    true,
                )
                .unwrap()
                .report(),
                &report_before,
            );
            assert_eq!(serde_json::to_string(&state).unwrap(), state_before);
            host.arena().scene.unload();
            continue;
        }
        let mut published = false;
        for _ in 0..100 {
            let step = host
                .advance_with_ending_input(
                    0.,
                    EndingUiInput {
                        pressed: true,
                        ..Default::default()
                    },
                    false,
                )
                .unwrap();
            assert!(!step.melees.first().unwrap().1.finished);
            assert!(step.melees.first().unwrap().1.hits.is_empty());
            let ending = step.ending.unwrap();
            assert!(ending.survivors.iter().all(|(slot, _)| *slot != source));
            assert_eq!(
                Vec3::sub(&entity.transform().borrow().position(), &contact).norm(),
                0.,
            );
            assert_eq!(role.active_animation_name(), "z03");
            let signals = host.ending_terminal_signals().unwrap();
            if terminal.finish(signals) == Some(BattleOutcome::Victory) {
                assert!(signals.active_presentations >= 2);
                published = true;
                break;
            }
        }
        assert!(published && host.has_pending_presentations());
        let mut released = false;
        for _ in 0..1000 {
            host.arena().scene.update(1. / 60.);
            let step = host.advance(1. / 60.).unwrap();
            assert!(host.blocked().is_none());
            reaction_done |= step.reactions.iter().any(|(_, step)| step.finished);
            if let Some((_, melee)) = step.melees.into_iter().next() {
                assert!(melee.hits.is_empty() && !melee.cancelled);
                if melee.finished {
                    released = true;
                    assert!(
                        Vec3::sub(&entity.transform().borrow().position(), &rest).norm() < 0.01
                    );
                    assert!(
                        !host
                            .commands()
                            .battle()
                            .timeline()
                            .meter(source)
                            .unwrap()
                            .held()
                    );
                }
            }
            if !released {
                assert!(
                    step.ending
                        .unwrap()
                        .survivors
                        .iter()
                        .all(|(slot, _)| *slot != source)
                );
            }
            if host.ending_terminal_signals().unwrap().active_presentations == 0 {
                break;
            }
        }
        assert!(released && reaction_done && !victim.visible());
        assert_eq!(
            role.active_animation_name(),
            if low_hp { "z17" } else { "z04" }
        );
        assert_eq!(
            host.ending_terminal_signals().unwrap().active_presentations,
            0
        );
        assert_eq!(settlement.report(), &report_before);
        assert_eq!(
            BattleSettlement::prepare(
                host.commands().battle(),
                &state,
                &data,
                BattleOutcome::Victory,
                true,
            )
            .unwrap()
            .report(),
            &report_before,
        );
        assert_eq!(serde_json::to_string(&state).unwrap(), state_before);
        host.arena().scene.unload();
    }
}

#[test]
#[ignore = "requires original game assets via PAL3_ASSET_PATH"]
fn shipped_melee_presentation_applies_hits_only_in_attack_and_releases_after_restoration() {
    use super::RoleController;
    use crate::openpal3::{
        combat::{
            arena::{ArenaConfig, BattleArena},
            battle::{BattleState, PhysicalActor},
            commands::{AttackMarkers, BattleCommands, CommandError},
            movement::attack_contact_point,
            timeline::Opening,
        },
        states::stats::{Attributes, Resources},
    };
    use radiance::comdef::ISceneExt;
    let assets = Rc::new(AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    ));
    for source in [0, 4, 5] {
        let actor = || {
            let mut actor = PhysicalActor::new(
                20,
                Attributes {
                    hp: 10000,
                    attack: 350,
                    defense: 30,
                    speed: 3,
                    ..Default::default()
                },
                Resources {
                    hp: 10000,
                    qi: 0,
                    mp: 0,
                },
            );
            actor.normal_attack = 924;
            actor
        };
        let mut actors = std::array::from_fn(|_| None);
        actors[0] = Some(actor());
        let mut alternate = actor();
        alternate.weapon_subtype = 2;
        actors[4] = Some(alternate);
        let mut enemy = actor();
        enemy.role_id = Some(706);
        actors[5] = Some(enemy);
        let opening = if source < 5 {
            Opening::PartyReady
        } else {
            Opening::EnemiesReady
        };
        let mut commands = BattleCommands::new(BattleState::new(actors, opening, 1, 0));
        let target = if source < 5 { 5 } else { 0 };
        let id = commands
            .queue_attack_with_markers(source, target, AttackMarkers::NATIVE)
            .unwrap();
        commands.advance_to(0.).unwrap();
        let (rest_clip, attack_clip) = match source {
            0 => ("z04", "z01"),
            4 => ("z04", "z02"),
            _ => ("z1", "g"),
        };
        let config = ArenaConfig::load(&assets).unwrap();
        let mut formation = [None; 11];
        formation[0] = Some(3);
        formation[4] = Some(4);
        formation[5] = Some(1);
        let (mut arena, _entry) = BattleArena::load_ordinary_entry(
            &assets,
            &config,
            config.select("q01", "x", 0).unwrap(),
            &formation,
            4. / 3.,
        )
        .unwrap();
        for (slot, model, clip) in [(0, "101", "z04"), (4, "102", "z04"), (5, "B06", "z1")] {
            let entity = super::create_mv3_entity(
                assets.clone(),
                model,
                clip,
                format!("melee-actor-{slot}"),
                true,
            )
            .unwrap();
            arena.add_actor(slot, entity).unwrap();
        }
        let entity = arena.actor(source).unwrap();
        let controller = RoleController::get_role_controller(entity.clone()).unwrap();
        let role = controller.inner::<RoleController>();
        arena.scene.set_active(true);
        arena.scene.load();
        let source_rest = arena.rest_positions[source].unwrap();
        let current = Vec3::new(source_rest.x + 12., source_rest.y, source_rest.z - 9.);
        entity.transform().borrow_mut().set_position(&current);
        let target_rest = arena.rest_positions[target].unwrap();
        arena
            .actor(target)
            .unwrap()
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(
                target_rest.x + 100.,
                target_rest.y,
                target_rest.z - 100.,
            ));
        let original_rendering = entity.get_rendering_component().unwrap();
        let original_playback = role.playback_id();
        let contact = attack_contact_point(
            current,
            target_rest,
            arena.actor_contact_radius(source).unwrap(),
            arena.actor_contact_radius(target).unwrap(),
            false,
        )
        .unwrap();
        let mut presentation = arena.start_melee(&mut commands, id).unwrap();
        assert_eq!(role.playback_id(), original_playback);
        assert!(Rc::ptr_eq(
            &original_rendering,
            &entity.get_rendering_component().unwrap()
        ));
        let mut hits = 0;
        let mut travel_starts = 0;
        let mut finished = false;
        for _ in 0..1000 {
            let before = commands.battle().actor(target).unwrap().vitals.current.hp;
            let report = presentation
                .advance(&mut commands, 1. / 60., true, || true)
                .unwrap();
            assert!(!report.cancelled && report.failure.is_none());
            if !report.hits.is_empty() {
                assert_eq!(role.active_animation_name(), attack_clip);
                hits += report.hits.len();
                assert!(commands.battle().actor(target).unwrap().vitals.current.hp < before);
            } else {
                assert_eq!(
                    commands.battle().actor(target).unwrap().vitals.current.hp,
                    before
                );
            }
            if report.travel.is_some_and(|step| step.start_animation) {
                travel_starts += 1;
            }
            if travel_starts == 1 && report.travel.is_some_and(|step| step.finished) {
                let position = entity.transform().borrow().position();
                assert_eq!(
                    (position.x, position.y, position.z),
                    (contact.x, contact.y, contact.z)
                );
            }
            if report.finished {
                finished = true;
                break;
            }
            assert!(commands.battle().timeline().meter(source).unwrap().held());
            arena.scene.update(1. / 60.);
        }
        assert!(finished);
        assert!(hits > 0);
        assert_eq!(travel_starts, 2);
        assert_eq!(role.active_animation_name(), rest_clip);
        let position = entity.transform().borrow().position();
        let rest = arena.rest_positions[source].unwrap();
        assert_eq!(
            (position.x, position.y, position.z),
            (rest.x, rest.y, rest.z)
        );
        let transform = entity.transform();
        let transform = transform.borrow();
        let yaw = transform.matrix()[0][2]
            .atan2(transform.matrix()[2][2])
            .to_degrees();
        assert!((yaw - if source < 5 { 45. } else { -135. }).abs() < 0.001);
        assert!(!commands.battle().timeline().meter(source).unwrap().held());
        assert_eq!(commands.complete(id), Err(CommandError::UnknownAction));
        let repeated = presentation
            .advance(&mut commands, 1., true, || true)
            .unwrap();
        assert!(repeated.finished && repeated.hits.is_empty());
        arena.scene.unload();
    }
}

#[test]
#[ignore = "requires original game assets via PAL3_ASSET_PATH"]
fn shipped_melee_queue_interrupts_actual_reflected_hits_without_replay_or_early_release() {
    use super::{RoleAnimationRepeatMode, RoleController};
    use crate::openpal3::{
        combat::{
            battle::{BattleState, PhysicalActor},
            commands::{AttackMarkers, BattleCommands, CommandError},
            melee_presentation::MeleePresentation,
            timeline::Opening,
        },
        states::stats::{Attributes, Resources},
    };
    let assets = Rc::new(AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    ));
    for (source, model, idle) in [(0, "101", "z04"), (4, "102", "z04"), (5, "B06", "z1")] {
        for (replay, lethal) in [(false, false), (true, false), (false, true)] {
            let target = if source < 5 { 5 } else { 0 };
            let mut actors = std::array::from_fn(|_| None);
            for slot in [source, target] {
                let mut actor = PhysicalActor::new(
                    20,
                    Attributes {
                        hp: 10000,
                        attack: 350,
                        defense: 30,
                        speed: 3,
                        ..Default::default()
                    },
                    Resources {
                        hp: if slot == source && lethal { 1 } else { 10000 },
                        qi: 0,
                        mp: 0,
                    },
                );
                actor.normal_attack = 924;
                actor.role_id = (slot >= 5).then_some(706);
                actor.weapon_subtype = if slot == 4 { 2 } else { 0 };
                actor.reflect = slot == target;
                actors[slot] = Some(actor);
            }
            let opening = if source < 5 {
                Opening::PartyReady
            } else {
                Opening::EnemiesReady
            };
            let mut commands = BattleCommands::new(BattleState::new(actors, opening, 1, 0));
            let id = commands
                .queue_attack_with_markers(source, target, AttackMarkers::NATIVE)
                .unwrap();
            commands.advance_to(0.).unwrap();
            let entity = super::create_mv3_entity(
                assets.clone(),
                model,
                idle,
                "queued-reflection".into(),
                true,
            )
            .unwrap();
            let controller = RoleController::get_role_controller(entity.clone()).unwrap();
            let role = controller.inner::<RoleController>();
            role.set_active(true);
            role.set_auto_play_idle(false);
            role.play_anim(idle, RoleAnimationRepeatMode::Loop);
            entity.load();
            let contact = Vec3::new(100., 0., 100.);
            let mut presentation = MeleePresentation::start(
                &mut commands,
                id,
                entity.clone(),
                contact,
                Vec3::new(0., 0., 0.),
                45.,
            )
            .unwrap();
            let mut hits = 0;
            let mut frozen = false;
            let mut over = false;
            let mut finished = false;
            for _ in 0..1000 {
                let step = presentation
                    .advance(&mut commands, 1. / 60., true, || false)
                    .unwrap();
                hits += step.hits.len();
                assert_eq!(
                    commands.battle().actor(target).unwrap().vitals.current.hp,
                    10000
                );
                for hit in &step.hits {
                    assert!(hit.reflected && hit.recipient == Some(source) && hit.hp_change < 0);
                }
                if lethal && !step.hits.is_empty() {
                    assert!(!step.cancelled && !step.finished && step.failure.is_none());
                    assert_eq!(step.queued_reaction, Some(source));
                    assert_eq!(
                        commands.battle().actor(source).unwrap().vitals.current.hp,
                        0
                    );
                    let released = presentation
                        .advance(&mut commands, 0., true, || false)
                        .unwrap();
                    assert!(released.finished && !released.cancelled && released.hits.is_empty());
                    assert_eq!(released.released_reaction, Some(source));
                    finished = true;
                    break;
                }
                assert!(!step.cancelled && step.failure.is_none());
                if !step.hits.is_empty() {
                    assert_eq!(step.queued_reaction, Some(source));
                }
                if let Some((slot, reaction)) = step.reaction {
                    assert_eq!(slot, source);
                    assert_eq!(
                        role.active_animation_name(),
                        if source < 5 { "z05" } else { "b" }
                    );
                    assert!(!reaction.hidden);
                    over |= reaction.over;
                    if !frozen {
                        frozen = true;
                        let position = entity.transform().borrow().position();
                        for _ in 0..50 {
                            let held = presentation
                                .advance(&mut commands, 10., true, || false)
                                .unwrap();
                            assert!(
                                held.hits.is_empty() && held.travel.is_none() && !held.finished
                            );
                            assert!(!held.reaction.unwrap().1.over);
                            assert_eq!(entity.transform().borrow().position().x, position.x);
                            assert_eq!(entity.transform().borrow().position().z, position.z);
                            assert!(commands.battle().timeline().meter(source).unwrap().held());
                        }
                        if replay {
                            role.replay_anim();
                            let playback = role.playback_id();
                            let cancelled = presentation
                                .advance(&mut commands, 0., true, || false)
                                .unwrap();
                            assert!(cancelled.cancelled && cancelled.hits.is_empty());
                            assert_eq!(role.playback_id(), playback);
                            finished = true;
                            break;
                        }
                    }
                }
                if step.finished {
                    finished = true;
                    break;
                }
                assert!(commands.battle().timeline().meter(source).unwrap().held());
                entity.update(1. / 60.);
            }
            assert!(finished);
            assert_eq!(hits, 1);
            assert!(!commands.battle().timeline().meter(source).unwrap().held());
            assert_eq!(commands.complete(id), Err(CommandError::UnknownAction));
            if !lethal && !replay {
                assert!(frozen && over);
                assert_eq!(role.active_animation_name(), idle);
                let position = entity.transform().borrow().position();
                assert_eq!((position.x, position.y, position.z), (0., 0., 0.));
                assert!(commands.battle().actor(source).unwrap().vitals.current.hp > 0);
            }
            let repeated = presentation
                .advance(&mut commands, 0., true, || false)
                .unwrap();
            assert!(repeated.finished && repeated.hits.is_empty());
            entity.unload();
        }
    }
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH and PAL3_UNOWNED_ACQUISITION_ORACLE"]
fn shipped_unowned_reaction_acquisition_waits_for_retirement_without_replay_or_idle() {
    use super::{RoleAnimationRepeatMode, RoleController};
    use crate::openpal3::{
        combat::{
            arena::{ArenaConfig, BattleArena},
            battle::{BattleState, PhysicalActor},
            commands::BattleCommands,
            movement::attack_contact_point,
            presentation_host::BattlePresentationHost,
            timeline::Opening,
        },
        states::stats::{Attributes, Resources},
    };
    use radiance::{comdef::ISceneExt, components::mesh::AnimatedMeshComponent};
    let native: serde_json::Value = serde_json::from_slice(
        &std::fs::read(std::env::var("PAL3_UNOWNED_ACQUISITION_ORACLE").unwrap()).unwrap(),
    )
    .unwrap();
    let assets = Rc::new(AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    ));
    let config = ArenaConfig::load(&assets).unwrap();
    let coordinates = |position: radiance::math::Vec3| (position.x, position.y, position.z);
    for source in [0, 4, 5] {
        for (timing, repeated, stale_kind) in [
            ("pending", false, 0),
            ("playing", false, 0),
            ("retired", false, 0),
            ("playing", true, 0),
            ("playing", false, 1),
            ("playing", false, 2),
            ("retired", false, 2),
        ] {
            let reference = native["cases"]
                .as_array()
                .unwrap()
                .iter()
                .find(|case| {
                    case["source"] == source
                        && case["timing"] == timing
                        && case["repeated"] == repeated
                })
                .unwrap();
            assert!(!reference["frames"][0]["before"]["owner"].is_null());
            assert_eq!(
                reference["frames"][0]["journal"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|event| event[0] == "contact"),
                timing == "retired"
            );
            let incoming = if source < 5 { 5 } else { 0 };
            let second = if source < 5 { 6 } else { 4 };
            let mut actors = std::array::from_fn(|_| None);
            for slot in [source, incoming, second] {
                let mut actor = PhysicalActor::new(
                    20,
                    Attributes {
                        hp: 10000,
                        attack: 350,
                        defense: 30,
                        speed: 20,
                        ..Default::default()
                    },
                    Resources {
                        hp: 10000,
                        qi: 0,
                        mp: 0,
                    },
                );
                actor.normal_attack = 924;
                actor.role_id = (slot >= 5).then_some(706);
                actors[slot] = Some(actor);
            }
            let commands = BattleCommands::new(BattleState::new(actors, Opening::Normal, 1, 200));
            let mut formation = [None; 11];
            formation[0] = Some(3);
            formation[4] = Some(4);
            formation[5] = Some(1);
            formation[6] = Some(2);
            let (mut arena, entry) = BattleArena::load_ordinary_entry(
                &assets,
                &config,
                config.select("q01", "x", 0).unwrap(),
                &formation,
                4. / 3.,
            )
            .unwrap();
            for slot in [source, incoming, second] {
                let (model, idle) = match slot {
                    0 => ("101", "z04"),
                    4 => ("102", "z04"),
                    _ => ("B06", "z1"),
                };
                arena
                    .add_actor(
                        slot,
                        super::create_mv3_entity(
                            assets.clone(),
                            model,
                            idle,
                            "unowned-acquisition".into(),
                            true,
                        )
                        .unwrap(),
                    )
                    .unwrap();
            }
            let mut host = BattlePresentationHost::new(arena, commands, entry).unwrap();
            host.arena().scene.set_active(true);
            host.arena().scene.load();
            for _ in 0..120 {
                host.advance(1. / 60.).unwrap();
                host.arena().scene.update(1. / 60.);
                if host.entry_finished() {
                    break;
                }
            }
            let entity = host.arena().actor(source).unwrap();
            let controller = RoleController::get_role_controller(entity.clone()).unwrap();
            let role = controller.inner::<RoleController>();
            let reaction_clip = if source < 5 { "z05" } else { "b" };
            let idle_clip = if source < 5 { "z04" } else { "z1" };
            for attacker in [incoming, second]
                .into_iter()
                .take(if repeated { 2 } else { 1 })
            {
                let attacker_entity = host.arena().actor(attacker).unwrap();
                let contact = attack_contact_point(
                    attacker_entity.transform().borrow().position(),
                    host.arena().rest_positions[source].unwrap(),
                    host.arena().actor_contact_radius(attacker).unwrap(),
                    host.arena().actor_contact_radius(source).unwrap(),
                    false,
                )
                .unwrap();
                attacker_entity
                    .transform()
                    .borrow_mut()
                    .set_position(&contact);
                host.queue_attack(attacker, source).unwrap();
                let mut delivered = false;
                // Tick only the attacking mesh to deliver genuine work markers,
                // keeping the recipient's reaction at the acquisition boundary.
                for _ in 0..200 {
                    let step = host.advance(0.).unwrap();
                    delivered = step.melees.iter().any(|(slot, melee)| {
                        *slot == attacker
                            && melee.hits.iter().any(|hit| hit.recipient == Some(source))
                    });
                    if delivered {
                        break;
                    }
                    attacker_entity.update(1. / 60.);
                }
                assert!(delivered, "{source}/{timing}/{repeated}/{stale_kind}");
                if timing != "pending" && attacker == incoming {
                    let step = host.advance(0.).unwrap();
                    assert!(
                        step.reactions
                            .iter()
                            .any(|(slot, step)| *slot == source && !step.over)
                    );
                    assert_eq!(role.active_animation_name(), reaction_clip);
                }
            }
            if timing == "retired" {
                entity.update(10.);
                entity.update(0.);
                let step = host.advance(0.).unwrap();
                assert!(
                    step.reactions
                        .iter()
                        .any(|(slot, step)| *slot == source && step.over)
                );
                assert_eq!(role.active_animation_name(), reaction_clip);
            }
            let before = role.playback_id();
            let position = entity.transform().borrow().position();
            let retired_contact = (timing == "retired").then(|| {
                attack_contact_point(
                    position,
                    host.arena().rest_positions[incoming].unwrap(),
                    host.arena().actor_contact_radius(source).unwrap(),
                    host.arena().actor_contact_radius(incoming).unwrap(),
                    false,
                )
                .unwrap()
            });
            host.queue_attack(source, incoming).unwrap();
            if stale_kind != 0 {
                if stale_kind == 1 {
                    role.play_anim(reaction_clip, RoleAnimationRepeatMode::Repeat(1));
                } else {
                    role.active_animation().play(true);
                }
                let newer_role = role.playback_id();
                let newer_mesh = role
                    .active_animation()
                    .inner::<AnimatedMeshComponent>()
                    .playback_id();
                assert!(host.advance(0.).is_err());
                assert!(host.blocked().is_some());
                assert_eq!(role.playback_id(), newer_role);
                assert_eq!(
                    role.active_animation()
                        .inner::<AnimatedMeshComponent>()
                        .playback_id(),
                    newer_mesh
                );
                assert_eq!(
                    coordinates(entity.transform().borrow().position()),
                    coordinates(position)
                );
                host.arena().scene.unload();
                continue;
            }
            let acquired = host.advance(0.).unwrap();
            let melee = &acquired
                .melees
                .iter()
                .find(|(slot, _)| *slot == source)
                .unwrap()
                .1;
            assert!(!melee.cancelled && !melee.finished && melee.hits.is_empty());
            assert!(
                host.commands()
                    .battle()
                    .timeline()
                    .meter(source)
                    .unwrap()
                    .held()
            );
            assert_ne!(role.active_animation_name(), idle_clip);
            assert_eq!(
                coordinates(entity.transform().borrow().position()),
                coordinates(position)
            );
            if timing == "playing" && !repeated {
                assert_eq!(role.playback_id(), before);
            }
            if timing == "pending" || repeated {
                assert_eq!(role.playback_id(), before.wrapping_add(1));
            }
            if timing != "retired" {
                assert!(melee.travel.is_none());
                assert_eq!(role.active_animation_name(), reaction_clip);
                let playback = role.playback_id();
                let mesh = role
                    .active_animation()
                    .inner::<AnimatedMeshComponent>()
                    .playback_id();
                for _ in 0..20 {
                    let frozen = host.advance(0.).unwrap();
                    let melee = &frozen
                        .melees
                        .iter()
                        .find(|(slot, _)| *slot == source)
                        .unwrap()
                        .1;
                    assert!(!melee.finished && melee.travel.is_none() && melee.hits.is_empty());
                    assert_eq!(role.playback_id(), playback);
                    assert_eq!(
                        role.active_animation()
                            .inner::<AnimatedMeshComponent>()
                            .playback_id(),
                        mesh
                    );
                    assert_eq!(
                        coordinates(entity.transform().borrow().position()),
                        coordinates(position)
                    );
                }
                entity.update(10.);
                entity.update(0.);
                let retired = host.advance(0.).unwrap();
                let melee = &retired
                    .melees
                    .iter()
                    .find(|(slot, _)| *slot == source)
                    .unwrap()
                    .1;
                assert!(
                    melee
                        .reaction
                        .as_ref()
                        .is_some_and(|(_, reaction)| reaction.over && reaction.finished)
                );
                assert!(melee.travel.is_none());
                assert_eq!(role.active_animation_name(), reaction_clip);
            }
            let contact = retired_contact.unwrap_or_else(|| {
                attack_contact_point(
                    position,
                    host.arena().rest_positions[incoming].unwrap(),
                    host.arena().actor_contact_radius(source).unwrap(),
                    host.arena().actor_contact_radius(incoming).unwrap(),
                    false,
                )
                .unwrap()
            });
            let mut arrived = false;
            let mut hits = 0;
            let mut releases = 0;
            for _ in 0..2000 {
                let step = host.advance(1. / 60.).unwrap();
                if let Some((_, melee)) = step.melees.iter().find(|(slot, _)| *slot == source) {
                    assert!(
                        !melee.cancelled,
                        "{source}/{timing}/{repeated}: {:?}",
                        melee.failure
                    );
                    if !arrived
                        && let Some(travel) = &melee.travel
                        && travel.finished
                    {
                        assert!((travel.position.x - contact.x).abs() < 0.001);
                        assert!((travel.position.z - contact.z).abs() < 0.001);
                        arrived = true;
                    }
                    hits += melee
                        .hits
                        .iter()
                        .filter(|hit| hit.recipient == Some(incoming))
                        .count();
                    releases += usize::from(melee.finished);
                }
                host.arena().scene.update(1. / 60.);
                if !host.has_pending_presentations() {
                    break;
                }
            }
            assert!(
                arrived && hits == if source == 4 { 2 } else { 1 } && releases == 1,
                "{source}/{timing}/{repeated}: {arrived}/{hits}/{releases}"
            );
            assert!(!host.has_pending_presentations());
            assert!(
                !host
                    .commands()
                    .battle()
                    .timeline()
                    .meter(source)
                    .unwrap()
                    .held()
            );
            assert_eq!(
                coordinates(entity.transform().borrow().position()),
                coordinates(host.arena().rest_positions[source].unwrap())
            );
            assert_eq!(role.active_animation_name(), idle_clip);
            assert!(host.advance(0.).unwrap().melees.is_empty());
            host.arena().scene.unload();
        }
    }
}

pub(crate) fn live_admission_host(
    assets: Rc<AssetManager>,
    source: usize,
    crossings: usize,
) -> crate::openpal3::combat::presentation_host::BattlePresentationHost {
    live_admission_host_with_hp(assets, source, crossings, 10000)
}

pub(crate) fn live_admission_host_with_hp(
    assets: Rc<AssetManager>,
    source: usize,
    crossings: usize,
    hp: i32,
) -> crate::openpal3::combat::presentation_host::BattlePresentationHost {
    use crate::openpal3::{
        combat::{
            arena::{ArenaConfig, BattleArena},
            battle::{BattleState, PhysicalActor},
            commands::BattleCommands,
            presentation_host::BattlePresentationHost,
            timeline::{Opening, READY_THRESHOLD},
        },
        states::stats::{Attributes, Resources},
    };
    use radiance::comdef::ISceneExt;
    let mut actors = std::array::from_fn(|_| None);
    for slot in [0, 4, 5, 10] {
        let mut actor = PhysicalActor::new(
            20,
            Attributes {
                hp: 10000,
                attack: 350,
                defense: 30,
                speed: 20,
                ..Default::default()
            },
            Resources {
                hp: if slot == source { hp } else { 10000 },
                qi: 0,
                mp: 0,
            },
        );
        actor.normal_attack = 924;
        actor.role_id = (slot >= 5).then_some(706);
        actors[slot] = Some(actor);
    }
    let mut battle = BattleState::new(actors, Opening::EnemiesReady, 1, 0);
    battle.timeline_mut().set_running(true);
    for crossing in 0..crossings {
        battle.timeline_mut().set_progress(source, 0, 0, false);
        battle.timeline_mut().advance_to(
            (crossing + 1) as f32 * 10.,
            std::array::from_fn(|slot| slot == source),
        );
    }
    for slot in [0, 4, 5, 10] {
        battle.timeline_mut().set_progress(
            slot,
            if slot == 10 && source != 10 {
                0
            } else {
                READY_THRESHOLD
            },
            0,
            false,
        );
    }
    let config = ArenaConfig::load(&assets).unwrap();
    let mut formation = [None; 11];
    formation[0] = Some(3);
    formation[4] = Some(4);
    formation[5] = Some(1);
    formation[10] = Some(2);
    let (mut arena, entry) = BattleArena::load_ordinary_entry(
        &assets,
        &config,
        config.select("q01", "x", 0).unwrap(),
        &formation,
        4. / 3.,
    )
    .unwrap();
    for (slot, model, idle) in [
        (0, "101", "z04"),
        (4, "102", "z04"),
        (5, "B06", "z1"),
        (10, "B06", "z1"),
    ] {
        let idle = if slot == source && slot < 5 && hp <= 0 {
            "z18"
        } else if slot == source && slot < 5 && hp < 2500 {
            "z17"
        } else {
            idle
        };
        arena
            .add_actor(
                slot,
                super::create_mv3_entity(
                    assets.clone(),
                    model,
                    idle,
                    format!("live-admission-{slot}"),
                    true,
                )
                .unwrap(),
            )
            .unwrap();
    }
    let mut host = BattlePresentationHost::new(arena, BattleCommands::new(battle), entry).unwrap();
    host.arena().scene.set_active(true);
    host.arena().scene.load();
    for _ in 0..120 {
        host.advance(1. / 60.).unwrap();
        host.arena().scene.update(1. / 60.);
        if host.entry_finished() {
            break;
        }
    }
    assert!(host.entry_finished());
    host
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH and PAL3_CAST_POSE_ORACLE"]
fn shipped_casting_tasks_match_native_initialization_interruption_and_retirement() {
    use super::RoleController;
    use crate::openpal3::combat::{
        actor_tasks::{ActorTaskCallback, ActorTaskMode, ActorTaskQueue},
        casting::CastingAnimation,
        reaction_presentation::HitReaction,
    };
    enum Task {
        Cast(CastingAnimation),
        Reaction(Option<HitReaction>),
    }
    let native: serde_json::Value = serde_json::from_slice(
        &std::fs::read(std::env::var("PAL3_CAST_POSE_ORACLE").unwrap()).unwrap(),
    )
    .unwrap();
    let assets = Rc::new(AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    ));
    for case in native["cases"].as_array().unwrap() {
        let source = case["source"].as_u64().unwrap() as usize;
        let variant = case["variant"].as_str().unwrap();
        let animation = match case["animation"].as_str().unwrap() {
            "z06" => "z06",
            "x1" => "x1",
            "x2" => "x2",
            _ => unreachable!(),
        };
        let host = live_admission_host(assets.clone(), source, 0);
        let entity = host.arena().actor(source).unwrap();
        entity
            .transform()
            .borrow_mut()
            .clear_rotation()
            .rotate_axis_angle(&Vec3::UP, 123.0f32.to_radians());
        let transform = entity.transform().borrow().clone();
        let controller = RoleController::get_role_controller(entity.clone()).unwrap();
        let mut queue = ActorTaskQueue::default();
        assert!(queue.acquire(11, true));
        queue
            .push(
                11,
                ActorTaskMode::Append,
                Task::Cast(CastingAnimation::new(controller.clone(), animation).unwrap()),
            )
            .unwrap();
        let mut cast_starts = 0;
        let mut volumes = Vec::new();
        for (frame, expected) in case["frames"].as_array().unwrap().iter().enumerate() {
            if (frame == 0 && matches!(variant, "before_init" | "finished_prefix"))
                || (frame == 2
                    && matches!(
                        variant,
                        "after_init" | "double_hit" | "double_hit_early_over"
                    ))
            {
                for _ in 0..if matches!(
                    variant,
                    "double_hit" | "double_hit_early_over" | "finished_prefix"
                ) {
                    2
                } else {
                    1
                } {
                    let id = queue
                        .inject(ActorTaskMode::Interrupt, Task::Reaction(None))
                        .unwrap();
                    if variant == "finished_prefix" {
                        queue.finish(id).unwrap();
                    }
                }
            }
            if (variant != "frozen" && frame == 8)
                || (matches!(variant, "before_init" | "after_init" | "double_hit") && frame == 4)
                || (variant == "double_hit_early_over" && frame == 3)
                || (variant == "initial_over" && frame == 0)
            {
                entity.update(10.);
                entity.update(0.);
            }
            queue
                .dispatch_event(|task, initialized| -> anyhow::Result<ActorTaskCallback> {
                    match task {
                        Task::Cast(cast) => {
                            let step = cast
                                .advance(initialized, !(variant == "disabled" && frame >= 2))
                                .map_err(|error| anyhow::anyhow!("{error:?}"))?;
                            cast_starts += usize::from(step.started);
                            if let Some(volume) = step.footstep_volume {
                                volumes.push((frame, volume));
                            }
                            if step.started {
                                assert_eq!(
                                    controller.inner::<RoleController>().active_animation_name(),
                                    animation,
                                );
                            }
                            Ok(step.callback)
                        }
                        Task::Reaction(reaction) => {
                            if !*initialized {
                                *reaction = Some(HitReaction::start(
                                    host.commands().battle(),
                                    source,
                                    entity.clone(),
                                )?);
                                *initialized = true;
                                Ok(ActorTaskCallback::default())
                            } else {
                                let step = reaction
                                    .as_mut()
                                    .unwrap()
                                    .advance(host.commands().battle(), true)?;
                                Ok(ActorTaskCallback {
                                    finished: step.over || step.finished,
                                    ..Default::default()
                                })
                            }
                        }
                    }
                })
                .unwrap();
            let tasks: Vec<_> = queue
                .tasks()
                .iter()
                .map(|task| {
                    serde_json::json!({
                        "callback": match task.payload {
                            Task::Cast(_) => 0x50ef60,
                            Task::Reaction(_) => 0x50eb00,
                        },
                        "mode": task.mode as u8,
                        "initialized": task.initialized,
                    })
                })
                .collect();
            assert_eq!(
                serde_json::json!(tasks),
                expected["actor"]["callbacks"],
                "source{source} {variant} frame{frame}"
            );
            assert_eq!(queue.owner(), Some((11, true)));
            for row in 0..4 {
                for column in 0..4 {
                    assert_eq!(
                        entity.transform().borrow().matrix()[row][column],
                        transform.matrix()[row][column]
                    );
                }
            }
        }
        assert_eq!(
            cast_starts,
            if variant == "double_hit_early_over" {
                2
            } else {
                1
            }
        );
        let expected_volumes: Vec<_> = case["events"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|event| event[1] == "cast_volume")
            .map(|event| {
                (
                    event[0].as_u64().unwrap() as usize,
                    event[2].as_f64().unwrap() as f32,
                )
            })
            .collect();
        assert_eq!(volumes, expected_volumes, "source{source} {variant}");
        host.arena().scene.unload();
    }
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH"]
fn shipped_casting_tasks_reject_replaced_role_and_mesh_playback() {
    use super::RoleController;
    use crate::openpal3::combat::{
        actor_animation::ActorAnimationError, casting::CastingAnimation,
    };
    let assets = Rc::new(AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    ));
    for (source, name) in [
        (0, "z06"),
        (4, "z06"),
        (5, "x1"),
        (5, "x2"),
        (10, "x1"),
        (10, "x2"),
    ] {
        for stale_mesh in [false, true] {
            let host = live_admission_host(assets.clone(), source, 0);
            let controller =
                RoleController::get_role_controller(host.arena().actor(source).unwrap()).unwrap();
            let role = controller.inner::<RoleController>();
            let mut cast = CastingAnimation::new(controller.clone(), name).unwrap();
            let mut initialized = false;
            assert!(cast.advance(&mut initialized, true).unwrap().started);
            if stale_mesh {
                role.active_animation().play(true);
            } else {
                role.replay_anim();
            }
            assert!(matches!(
                cast.advance(&mut initialized, true),
                Err(ActorAnimationError::Invalidated),
            ));
            host.arena().scene.unload();
        }
    }
}

fn guard_reaction_poll_bound(assets: &AssetManager, source: usize) -> usize {
    use common::store_ext::StoreExt2;

    ["z05", "z142"]
        .into_iter()
        .map(|clip| {
            fileformats::mv3::read_mv3(&mut std::io::Cursor::new(
                assets
                    .vfs()
                    .read_to_end(assets.mv3_path(if source == 0 { "101" } else { "102" }, clip))
                    .unwrap(),
            ))
            .unwrap()
            .action_desc
            .len()
        })
        .max()
        .unwrap()
        + 2
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH, PAL3_GUARD_POSE_ORACLE and PAL3_GUARD_RESIDENT_FATAL_ORACLE"]
fn shipped_guard_acquisition_preserves_reactions_and_lethal_interruptions_follow_native_callbacks()
{
    use super::RoleController;
    use crate::openpal3::combat::movement::attack_contact_point;
    let native: serde_json::Value = serde_json::from_slice(
        &std::fs::read(std::env::var("PAL3_GUARD_POSE_ORACLE").unwrap()).unwrap(),
    )
    .unwrap();
    let fatal_native: serde_json::Value = serde_json::from_slice(
        &std::fs::read(std::env::var("PAL3_GUARD_RESIDENT_FATAL_ORACLE").unwrap()).unwrap(),
    )
    .unwrap();
    let assets = Rc::new(AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    ));
    for source in [0, 4] {
        for timing in ["pending", "playing", "retired", "lethal"] {
            let lethal = timing == "lethal";
            let mut host = live_admission_host_with_hp(
                assets.clone(),
                source,
                0,
                if lethal { 10 } else { 10000 },
            );
            let entity = host.arena().actor(source).unwrap();
            let controller = RoleController::get_role_controller(entity.clone()).unwrap();
            let role = controller.inner::<RoleController>();
            assert!(host.select_source(source));
            if lethal {
                assert!(host.select_defend());
                assert!(host.advance(0.).unwrap().guards[0].1.started);
            }
            let attacker = host.arena().actor(5).unwrap();
            let attacker_controller =
                RoleController::get_role_controller(attacker.clone()).unwrap();
            let contact = attack_contact_point(
                attacker.transform().borrow().position(),
                host.arena().rest_positions[source].unwrap(),
                host.arena().actor_contact_radius(5).unwrap(),
                host.arena().actor_contact_radius(source).unwrap(),
                false,
            )
            .unwrap();
            attacker.transform().borrow_mut().set_position(&contact);
            host.queue_attack(5, source).unwrap();
            let mut hit = false;
            for _ in 0..1000 {
                let step = host.advance(0.01).unwrap();
                hit |= step
                    .melees
                    .iter()
                    .any(|(_, step)| step.hits.iter().any(|hit| hit.hp_change < 0));
                if hit {
                    break;
                }
                if attacker_controller
                    .inner::<RoleController>()
                    .active_animation_name()
                    == "g"
                {
                    attacker.update(10.);
                    attacker.update(0.);
                } else {
                    attacker.update(0.01);
                }
            }
            assert!(hit);
            if timing != "pending" {
                host.advance(0.).unwrap();
                assert_eq!(role.active_animation_name(), "z05");
            }
            if timing == "retired" {
                entity.update(10.);
                entity.update(0.);
                for _ in 0..guard_reaction_poll_bound(&assets, source) {
                    host.advance(0.).unwrap();
                    if role.active_animation_name() != "z05" {
                        break;
                    }
                }
                assert_eq!(role.active_animation_name(), "z04");
            }
            if !lethal {
                assert!(
                    host.command_ui().is_open(),
                    "a cached selection survives an unowned reaction"
                );
                assert!(host.select_defend());
                let before = role.playback_id();
                let start = host.advance(0.).unwrap();
                assert!(start.ui_command.unwrap().is_ok());
                if timing == "retired" {
                    assert!(start.guards[0].1.started);
                    assert_eq!(
                        role.playback_id(),
                        before + 1,
                        "do not insert idle before guard acquisition"
                    );
                } else {
                    assert!(!start.guards[0].1.started);
                    assert_eq!(role.active_animation_name(), "z05");
                    entity.update(10.);
                    entity.update(0.);
                    let mut started = false;
                    for _ in 0..guard_reaction_poll_bound(&assets, source) {
                        started = host.advance(0.).unwrap().guards[0].1.started;
                        if started {
                            break;
                        }
                    }
                    assert!(started);
                }
                assert_eq!(role.active_animation_name(), "z14");
                let reference = native["cases"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|case| case["source"] == source && case["variant"] == "acquired_reaction")
                    .unwrap();
                let names: Vec<_> = reference["events"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter(|event| event[1] == "play")
                    .map(|event| event[2].as_str().unwrap())
                    .collect();
                assert_eq!(names, ["z05", "z14"]);
                entity.update(10.);
                entity.update(0.);
                assert!(host.advance(0.).unwrap().guards[0].1.activated);
                assert!(host.advance(0.).unwrap().guards[0].1.finished);
                assert_eq!(role.active_animation_name(), "z141");
            } else {
                assert_eq!(
                    host.commands()
                        .battle()
                        .actor(source)
                        .unwrap()
                        .vitals
                        .current
                        .hp,
                    0
                );
                assert!(
                    !host
                        .commands()
                        .battle()
                        .actor(source)
                        .unwrap()
                        .vitals
                        .enabled
                );
                entity.update(10.);
                entity.update(0.);
                for _ in 0..guard_reaction_poll_bound(&assets, source) {
                    let step = host.advance(0.).unwrap();
                    assert!(step.guards.is_empty());
                    assert_ne!(role.active_animation_name(), "z14");
                    if role.active_animation_name() == "z18" {
                        break;
                    }
                }
                assert_eq!(role.active_animation_name(), "z18");
                assert!(
                    !host
                        .commands()
                        .battle()
                        .actor(source)
                        .unwrap()
                        .vitals
                        .defending
                );
                let reference = fatal_native["cases"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|case| {
                        case["source"] == source
                            && case["delta"] == -200
                            && case["reacting"] == false
                            && case["prefill"] == false
                            && case["paused"] == false
                    })
                    .unwrap();
                assert_eq!(reference["plays"].as_array().unwrap().len(), 2);
                assert_eq!(
                    reference["frames"].as_array().unwrap().last().unwrap()["state"]["defending"],
                    false
                );
            }
            assert!(host.blocked().is_none());
            host.arena().scene.unload();
        }
    }
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH and PAL3_GUARD_POSE_ORACLE"]
fn shipped_guard_pose_waits_for_over_and_outlives_command_expiry_without_stale_writes() {
    use super::RoleController;
    use crate::openpal3::combat::timeline::READY_THRESHOLD;
    let native: serde_json::Value = serde_json::from_slice(
        &std::fs::read(std::env::var("PAL3_GUARD_POSE_ORACLE").unwrap()).unwrap(),
    )
    .unwrap();
    let assets = Rc::new(AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    ));
    for source in [0, 4] {
        for variant in [
            "normal",
            "ready_expired",
            "mode_expired",
            "turn_backlog",
            "cancelled",
            "stale_role",
            "stale_mesh",
            "stale_idle",
        ] {
            let mut host = live_admission_host(
                assets.clone(),
                source,
                if variant == "turn_backlog" { 3 } else { 0 },
            );
            let entity = host.arena().actor(source).unwrap();
            let controller = RoleController::get_role_controller(entity.clone()).unwrap();
            let role = controller.inner::<RoleController>();
            let position = entity.transform().borrow().position();
            assert!(host.select_source(source));
            assert!(host.select_defend());
            assert!(
                !host
                    .commands()
                    .battle()
                    .actor(source)
                    .unwrap()
                    .vitals
                    .defending
            );
            let first = host.advance(0.).unwrap();
            assert!(first.ui_command.unwrap().is_ok());
            assert!(first.guards[0].1.started);
            assert!(!first.guards[0].1.activated);
            assert_eq!(first.guards[0].1.footstep_volume, Some(0.01));
            assert_eq!(role.active_animation_name(), "z14");
            assert!(
                !host
                    .commands()
                    .battle()
                    .timeline()
                    .meter(source)
                    .unwrap()
                    .held()
            );
            if variant == "stale_role" || variant == "stale_mesh" {
                if variant == "stale_role" {
                    role.replay_anim();
                } else {
                    role.active_animation().play(true);
                }
                assert!(host.advance(0.).is_err());
                assert!(
                    !host
                        .commands()
                        .battle()
                        .actor(source)
                        .unwrap()
                        .vitals
                        .defending
                );
                assert!(host.blocked().is_some());
                host.arena().scene.unload();
                continue;
            }
            let frozen = host.advance(0.5).unwrap();
            assert!(!frozen.guards[0].1.activated);
            assert_eq!(host.commands().processed_turns()[source], 0);
            if variant == "cancelled" {
                host.cancel_guard(source).unwrap();
                let cancelled = host.advance(0.).unwrap();
                assert!(cancelled.guards[0].1.cancelled && cancelled.guards[0].1.finished);
                assert!(
                    !host
                        .commands()
                        .battle()
                        .actor(source)
                        .unwrap()
                        .vitals
                        .defending
                );
                assert_eq!(role.active_animation_name(), "z04");
                assert!(!host.has_pending_presentations());
                host.arena().scene.unload();
                continue;
            }
            if variant == "ready_expired" {
                host.advance(20.).unwrap();
                host.advance(0.).unwrap();
                assert_eq!(
                    host.commands()
                        .battle()
                        .timeline()
                        .meter(source)
                        .unwrap()
                        .ready,
                    READY_THRESHOLD
                );
            } else if variant == "mode_expired" {
                host.set_turns_allowed(false);
                host.advance(0.).unwrap();
            }
            assert!(
                !host
                    .commands()
                    .battle()
                    .actor(source)
                    .unwrap()
                    .vitals
                    .defending
            );
            entity.update(10.);
            entity.update(0.);
            let over = host.advance(0.).unwrap();
            assert!(over.guards[0].1.activated);
            assert!(!over.guards[0].1.finished);
            assert_eq!(role.active_animation_name(), "z14");
            assert!(
                host.commands()
                    .battle()
                    .actor(source)
                    .unwrap()
                    .vitals
                    .defending
            );
            let released = host.advance(0.).unwrap();
            assert!(released.guards[0].1.finished);
            assert!(!host.has_pending_presentations());
            let defending = variant != "turn_backlog";
            assert_eq!(
                host.commands()
                    .battle()
                    .actor(source)
                    .unwrap()
                    .vitals
                    .defending,
                defending
            );
            assert_eq!(
                role.active_animation_name(),
                if defending { "z141" } else { "z04" }
            );
            if matches!(variant, "normal" | "ready_expired" | "mode_expired") {
                let reference = native["cases"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|case| case["source"] == source && case["variant"] == variant)
                    .unwrap();
                assert_eq!(reference["frames"][17]["actor"]["defending"], defending);
            }
            if variant == "stale_idle" {
                role.active_animation().play(true);
                assert!(host.advance(20.).is_err());
                assert_eq!(role.active_animation_name(), "z141");
            } else if variant == "normal" {
                host.advance(20.).unwrap();
                host.advance(0.).unwrap();
                assert!(
                    !host
                        .commands()
                        .battle()
                        .actor(source)
                        .unwrap()
                        .vitals
                        .defending
                );
                assert_eq!(role.active_animation_name(), "z04");
            }
            let current = entity.transform().borrow().position();
            assert_eq!(
                (current.x, current.y, current.z),
                (position.x, position.y, position.z)
            );
            host.arena().scene.unload();
        }
    }
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH and PAL3_GUARD_POSE_ORACLE"]
fn shipped_guard_interruptions_restart_the_pose_and_guard_over_precedes_later_actor_hits() {
    use super::RoleController;
    use crate::openpal3::combat::movement::attack_contact_point;
    let native: serde_json::Value = serde_json::from_slice(
        &std::fs::read(std::env::var("PAL3_GUARD_POSE_ORACLE").unwrap()).unwrap(),
    )
    .unwrap();
    let assets = Rc::new(AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    ));
    for source in [0, 4] {
        let mut damage = vec![];
        for variant in ["interrupted", "interrupted_expired", "same_scan"] {
            let mut host = live_admission_host(assets.clone(), source, 0);
            let entity = host.arena().actor(source).unwrap();
            let controller = RoleController::get_role_controller(entity.clone()).unwrap();
            let role = controller.inner::<RoleController>();
            assert!(host.select_source(source) && host.select_defend());
            assert!(host.advance(0.).unwrap().guards[0].1.started);
            let attacker = host.arena().actor(5).unwrap();
            let attacker_controller =
                RoleController::get_role_controller(attacker.clone()).unwrap();
            let contact = attack_contact_point(
                attacker.transform().borrow().position(),
                host.arena().rest_positions[source].unwrap(),
                host.arena().actor_contact_radius(5).unwrap(),
                host.arena().actor_contact_radius(source).unwrap(),
                false,
            )
            .unwrap();
            attacker.transform().borrow_mut().set_position(&contact);
            host.queue_attack(5, source).unwrap();
            let mut hit = None;
            for _ in 0..1000 {
                let step = host.advance(0.01).unwrap();
                if let Some(report) = step
                    .melees
                    .iter()
                    .flat_map(|(_, step)| &step.hits)
                    .find(|hit| hit.hp_change < 0)
                {
                    hit = Some(report.hp_change);
                    break;
                }
                if attacker_controller
                    .inner::<RoleController>()
                    .active_animation_name()
                    == "g"
                {
                    if variant == "same_scan" {
                        entity.update(10.);
                        entity.update(0.);
                    }
                    attacker.update(10.);
                    attacker.update(0.);
                } else {
                    attacker.update(0.01);
                }
            }
            damage.push(hit.expect("genuine authored enemy hit"));
            assert_eq!(
                host.commands()
                    .battle()
                    .actor(source)
                    .unwrap()
                    .vitals
                    .defending,
                variant == "same_scan"
            );
            host.advance(0.).unwrap();
            assert_eq!(
                role.active_animation_name(),
                if variant == "same_scan" {
                    "z142"
                } else {
                    "z05"
                }
            );
            if variant == "interrupted_expired" {
                host.advance(20.).unwrap();
                host.advance(0.).unwrap();
            }
            entity.update(10.);
            entity.update(0.);
            let mut next = host.advance(0.).unwrap();
            for _ in 0..guard_reaction_poll_bound(&assets, source) {
                if next.guards[0].1.started || next.guards[0].1.finished {
                    break;
                }
                next = host.advance(0.).unwrap();
            }
            if variant == "same_scan" {
                assert!(next.guards[0].1.finished);
            } else {
                assert!(next.guards[0].1.started);
                assert_eq!(role.active_animation_name(), "z14");
                assert!(
                    !host
                        .commands()
                        .battle()
                        .actor(source)
                        .unwrap()
                        .vitals
                        .defending
                );
                let reference = native["cases"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|case| case["source"] == source && case["variant"] == variant)
                    .unwrap();
                let names: Vec<_> = reference["events"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter(|event| event[1] == "play")
                    .map(|event| event[2].as_str().unwrap())
                    .collect();
                assert_eq!(names, ["z14", "z05", "z14"]);
                entity.update(10.);
                entity.update(0.);
                assert!(host.advance(0.).unwrap().guards[0].1.activated);
                assert!(
                    host.commands()
                        .battle()
                        .actor(source)
                        .unwrap()
                        .vitals
                        .defending
                );
                assert!(host.advance(0.).unwrap().guards[0].1.finished);
            }
            host.arena().scene.unload();
        }
        assert_eq!(damage[0], damage[1]);
        assert!(
            damage[2] < 0 && damage[2] > damage[0],
            "earlier guard-over must protect the same-scan hit"
        );
    }
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH and PAL3_LIVE_TURN_ORACLE"]
fn shipped_live_turn_admission_preserves_backlog_and_rendered_queue_boundaries() {
    let native: serde_json::Value = serde_json::from_slice(
        &std::fs::read(std::env::var("PAL3_LIVE_TURN_ORACLE").unwrap()).unwrap(),
    )
    .unwrap();
    let assets = Rc::new(AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    ));
    for source in [0, 5, 10] {
        let reference = native["cases"]
            .as_array()
            .unwrap()
            .iter()
            .find(|case| {
                case["slot"] == source
                    && case["protected"] == true
                    && case["busy"] == false
                    && case["ui"] == false
                    && case["mode"] == 2
            })
            .unwrap();
        let mut host = live_admission_host(assets.clone(), source, 3);
        for expected in reference["frames"].as_array().unwrap() {
            host.advance(0.).unwrap();
            assert_eq!(
                host.commands().processed_turns()[source],
                expected["processed"].as_i64().unwrap() as i32
            );
            assert_eq!(
                host.commands().rounds(),
                expected["rounds"].as_i64().unwrap() as i32
            );
        }
        let mut host = live_admission_host(assets.clone(), source, 50);
        let target = if source == 0 { 5 } else { 0 };
        host.queue_attack(source, target).unwrap();
        let mut accepted_while_owned = false;
        let mut hit = false;
        for _ in 0..1000 {
            let step = host.advance(1. / 60.).unwrap();
            accepted_while_owned |= step
                .turns
                .unwrap()
                .turns
                .iter()
                .any(|turn| turn.source == source)
                && step
                    .melees
                    .iter()
                    .any(|(slot, melee)| *slot == source && !melee.finished);
            hit |= step
                .melees
                .iter()
                .any(|(_, melee)| melee.hits.iter().any(|hit| hit.hp_change < 0));
            if hit {
                break;
            }
            host.arena().scene.update(1. / 60.);
        }
        assert!(
            accepted_while_owned,
            "protected source {source} must accept at an empty-queue gap"
        );
        assert!(hit);
        if target == 0 {
            assert!(host.commands().ready_actors().any(|slot| slot == target));
            assert!(
                !host.select_source(target),
                "an unowned reaction is not idle"
            );
        }
        host.arena().scene.unload();
    }
    let mut host = live_admission_host(assets.clone(), 0, 1000);
    host.queue_attack(5, 0).unwrap();
    let mut hit = false;
    for _ in 0..1000 {
        let before = host.commands().processed_turns()[0];
        let step = host.advance(1. / 60.).unwrap();
        if step
            .melees
            .iter()
            .any(|(_, melee)| melee.hits.iter().any(|hit| hit.hp_change < 0))
        {
            assert_eq!(host.commands().processed_turns()[0], before);
            hit = true;
            break;
        }
        host.arena().scene.update(1. / 60.);
    }
    assert!(hit);
    let before = host.commands().processed_turns()[0];
    host.advance(0.).unwrap();
    host.advance(10.).unwrap(); // No scene update: no manufactured reaction-over.
    assert_eq!(host.commands().processed_turns()[0], before);
    let actor = host.arena().actor(0).unwrap();
    actor.update(10.);
    actor.update(0.);
    host.advance(0.).unwrap();
    assert_eq!(host.commands().processed_turns()[0], before + 1);
    assert!(host.select_source(0));
    host.arena().scene.unload();
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH and PAL3_LIVE_TURN_ORACLE"]
fn shipped_live_ui_revalidates_clicks_and_physical_ai_preserves_authored_profiles() {
    use crate::openpal3::combat::timeline::READY_THRESHOLD;
    use radiance::math::Vec3;
    let native: serde_json::Value = serde_json::from_slice(
        &std::fs::read(std::env::var("PAL3_LIVE_TURN_ORACLE").unwrap()).unwrap(),
    )
    .unwrap();
    let assets = Rc::new(AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    ));
    for stale in [false, true] {
        let mut host = live_admission_host(assets.clone(), 0, 3);
        assert!(host.select_source(0));
        if !stale {
            let mut context = crate::test_imgui::context();
            context.set_ini_filename(None);
            context.io_mut().display_size = [800., 600.];
            context.fonts().build_rgba32_texture();
            host.draw_ui(
                context.frame(),
                &std::array::from_fn(|slot| format!("actor-{slot}")),
            );
            context.render();
            host.draw_ui(
                context.frame(),
                &std::array::from_fn(|slot| format!("actor-{slot}")),
            );
            assert!(context.render().total_vtx_count > 0);
        }
        let meter = *host.commands().battle().timeline().meter(10).unwrap();
        host.advance(20.).unwrap();
        assert_eq!(
            *host.commands().battle().timeline().meter(10).unwrap(),
            meter
        );
        assert_eq!(host.commands().processed_turns()[0], 0);
        host.cancel_selection();
        host.advance(0.).unwrap();
        assert_eq!(
            *host.commands().battle().timeline().meter(10).unwrap(),
            meter
        );
        assert_eq!(host.commands().processed_turns()[0], 1);
        host.advance(0.01).unwrap();
        let resumed = host.commands().battle().timeline().meter(10).unwrap().ready;
        assert!(
            resumed > 0 && resumed < READY_THRESHOLD,
            "UI time must not catch up"
        );
        assert!(host.select_source(0));
        assert!(host.select_attack_target(5));
        let hp = host.commands().battle().actor(5).unwrap().vitals.current.hp;
        if stale {
            host.queue_attack(0, 5).unwrap();
        }
        let step = host.advance(0.).unwrap();
        assert_eq!(step.ui_command.unwrap().is_ok(), !stale);
        if stale {
            assert!(!host.command_ui().is_open());
        }
        assert_eq!(step.melees.len(), 1);
        assert!(host.blocked().is_none());
        assert_eq!(
            host.commands().battle().actor(5).unwrap().vitals.current.hp,
            hp
        );
        assert_eq!(
            host.commands().battle().timeline().meter(0).unwrap().ready,
            0
        );
        host.arena().scene.unload();
    }
    let mut host = live_admission_host(assets.clone(), 10, 3);
    host.set_turns_allowed(false);
    host.advance(10.).unwrap();
    assert_eq!(host.commands().processed_turns()[10], 0);
    host.set_turns_allowed(true);
    host.set_max_rounds(1);
    host.advance(0.).unwrap();
    assert_eq!(host.commands().rounds(), 1);
    assert!(host.advance(0.).unwrap().turns.unwrap().round_limit_reached);
    host.advance(20.).unwrap();
    assert_eq!(host.commands().processed_turns()[10], 1);
    host.set_max_rounds(3);
    host.advance(0.).unwrap();
    assert_eq!(host.commands().processed_turns()[10], 2);
    let entity = host.arena().actor(0).unwrap();
    let rest = host.arena().rest_positions[0].unwrap();
    for case in native["rests"].as_array().unwrap() {
        let position = &case["position"];
        entity.transform().borrow_mut().set_position(&Vec3::add(
            &rest,
            &Vec3::new(
                position[0].as_f64().unwrap() as f32,
                position[1].as_f64().unwrap() as f32,
                position[2].as_f64().unwrap() as f32,
            ),
        ));
        assert_eq!(
            host.arena().actor_at_rest(0).unwrap(),
            case["at_rest"].as_bool().unwrap(),
            "{case}"
        );
    }
    entity
        .transform()
        .borrow_mut()
        .set_position(&Vec3::new(f32::NAN, 0., 0.));
    assert!(host.arena().actor_at_rest(0).is_err());
    entity.transform().borrow_mut().set_position(&rest);
    let data = assets.stats_data();
    assert_eq!(data.combat_role(706).unwrap().spells, [207, 215, 0, 0]);
    let rng = *host.commands().battle().rng();
    assert!(
        host.queue_enemy_physical(5, &data)
            .unwrap_err()
            .to_string()
            .contains("UnsupportedCasting")
    );
    assert_eq!(*host.commands().battle().rng(), rng);
    assert_eq!(
        host.commands().battle().timeline().meter(5).unwrap().ready,
        READY_THRESHOLD
    );
    assert!(!host.has_pending_presentations());
    assert!(host.blocked().is_none());
    host.arena().scene.unload();
    {
        use crate::openpal3::combat::{
            arena::{ArenaConfig, BattleArena},
            battle::BattleState,
            commands::BattleCommands,
            presentation_host::BattlePresentationHost,
            timeline::Opening,
        };
        let mut actors = std::array::from_fn(|_| None);
        let mut actor = host.commands().battle().actor(0).unwrap().clone();
        actor.poison.active[0] = true;
        actors[0] = Some(actor);
        let config = ArenaConfig::load(&assets).unwrap();
        let mut formation = [None; 11];
        formation[0] = Some(3);
        let (mut arena, entry) = BattleArena::load_ordinary_entry(
            &assets,
            &config,
            config.select("q01", "x", 0).unwrap(),
            &formation,
            4. / 3.,
        )
        .unwrap();
        arena
            .add_actor(
                0,
                super::create_mv3_entity(
                    assets,
                    "101",
                    "z04",
                    "unsupported-turn-effect".into(),
                    true,
                )
                .unwrap(),
            )
            .unwrap();
        let result = BattlePresentationHost::new(
            arena,
            BattleCommands::new(BattleState::new(actors, Opening::PartyReady, 1, 0)),
            entry,
        );
        assert!(
            result
                .err()
                .unwrap()
                .to_string()
                .contains("Unsupported rendered turn effects")
        );
    }
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH and PAL3_MULTIPLE_RETURN_ORACLE"]
fn shipped_multiple_victory_returns_handoff_independently_without_resetting_or_stale_release() {
    use super::{RoleAnimationRepeatMode, RoleController};
    use crate::openpal3::{
        combat::{
            arena::{ArenaConfig, BattleArena},
            battle::{BattleState, PhysicalActor},
            commands::BattleCommands,
            ending_music::EndingMusicState,
            ending_ui::EndingUiInput,
            lifecycle::{
                BattleOutcome, BattleSettings, BattleTerminal, TerminalPhase, TerminalSignals,
            },
            movement::attack_contact_point,
            presentation_host::BattlePresentationHost,
            settlement::BattleSettlement,
            timeline::Opening,
        },
        states::persistent_state::PersistentState,
        states::stats::{Attributes, Resources},
    };
    use radiance::{comdef::ISceneExt, components::mesh::AnimatedMeshComponent};
    let native: serde_json::Value = serde_json::from_slice(
        &std::fs::read(std::env::var("PAL3_MULTIPLE_RETURN_ORACLE").unwrap()).unwrap(),
    )
    .unwrap();
    let assets = Rc::new(AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    ));
    let config = ArenaConfig::load(&assets).unwrap();
    let pose = |host: &BattlePresentationHost, slot| -> [f32; 16] {
        let entity = host.arena().actor(slot).unwrap();
        let transform = entity.transform();
        let transform = transform.borrow();
        std::array::from_fn(|i| transform.matrix()[i / 4][i % 4])
    };
    for first in [0, 4] {
        let second = if first == 0 { 4 } else { 0 };
        let reference = native["cases"]
            .as_array()
            .unwrap()
            .iter()
            .find(|case| case["order"][0] == first)
            .unwrap();
        assert_eq!(reference["return_cancelled"], true);
        for slot in 0..2 {
            assert_eq!(
                reference["initial"][slot]["position"],
                reference["admission"][slot]["position"]
            );
            assert_eq!(reference["admission"][slot]["yaw"], 45.);
        }
        assert_eq!(
            reference["plans"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|group| group["kind"] == 24)
                .count(),
            2
        );
        assert!(reference["frames"].as_array().unwrap().iter().any(|frame| {
            frame["victory_active"] == false
                && frame["actors"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .all(|actor| actor["locked"] == true)
        }));
        for stale in ["none", "return-role", "return-mesh", "pose-mesh"] {
            let mut actors = std::array::from_fn(|_| None);
            for slot in [0, 4, 5, 6] {
                let mut actor = PhysicalActor::new(
                    20,
                    Attributes {
                        hp: 10000,
                        attack: 350,
                        defense: 30,
                        speed: 3,
                        ..Default::default()
                    },
                    Resources {
                        hp: if slot >= 5 { 1 } else { 10000 },
                        qi: 0,
                        mp: 0,
                    },
                );
                actor.normal_attack = 924;
                actor.role_id = (slot >= 5).then_some(706);
                actors[slot] = Some(actor);
            }
            let commands = BattleCommands::new(BattleState::new(actors, Opening::PartyReady, 1, 0));
            let mut formation = [None; 11];
            for (slot, position) in [(0, 3), (4, 4), (5, 1), (6, 2)] {
                formation[slot] = Some(position);
            }
            let (mut arena, entry) = BattleArena::load_ordinary_entry(
                &assets,
                &config,
                config.select("q01", "x", 0).unwrap(),
                &formation,
                4. / 3.,
            )
            .unwrap();
            for (slot, model, idle) in [
                (0, "101", "z04"),
                (4, "102", "z04"),
                (5, "B06", "z1"),
                (6, "B06", "z1"),
            ] {
                arena
                    .add_actor(
                        slot,
                        super::create_mv3_entity(
                            assets.clone(),
                            model,
                            idle,
                            "multiple-return".into(),
                            true,
                        )
                        .unwrap(),
                    )
                    .unwrap();
            }
            let mut host = BattlePresentationHost::new(arena, commands, entry).unwrap();
            host.arena().scene.set_active(true);
            host.arena().scene.load();
            for _ in 0..120 {
                host.advance(1. / 60.).unwrap();
                host.arena().scene.update(1. / 60.);
                if host.entry_finished() {
                    break;
                }
            }
            for slot in [0, 4] {
                let target = if slot == 0 { 5 } else { 6 };
                let entity = host.arena().actor(slot).unwrap();
                let contact = attack_contact_point(
                    entity.transform().borrow().position(),
                    host.arena().rest_positions[target].unwrap(),
                    host.arena().actor_contact_radius(slot).unwrap(),
                    host.arena().actor_contact_radius(target).unwrap(),
                    false,
                )
                .unwrap();
                entity.transform().borrow_mut().set_position(&contact);
                host.queue_attack(slot, target).unwrap();
            }
            for _ in 0..5 {
                host.advance(0.).unwrap();
            }
            let first_entity = host.arena().actor(first).unwrap();
            let second_entity = host.arena().actor(second).unwrap();
            let first_role_controller =
                RoleController::get_role_controller(first_entity.clone()).unwrap();
            let first_role = first_role_controller.inner::<RoleController>();
            first_entity.update(10.);
            first_entity.update(0.);
            let hit = host.advance(0.).unwrap();
            assert_eq!(
                hit.melees
                    .iter()
                    .flat_map(|(_, melee)| &melee.hits)
                    .filter(|hit| hit.recipient.is_some() && hit.hp_change < 0)
                    .count(),
                1
            );
            host.advance(0.).unwrap();
            assert_eq!(first_role.active_animation_name(), "z03");
            let rest = host.arena().rest_positions[first].unwrap();
            let distance = Vec3::sub(&first_entity.transform().borrow().position(), &rest).norm();
            let mut progressed = false;
            // Only the first real actor mesh ticks; the second attack waits
            // for its authored markers while the first return makes progress.
            for _ in 0..1000 {
                let step = host.advance(1. / 60.).unwrap();
                assert!(step.melees.iter().all(|(_, melee)| !melee.finished
                    && !melee.cancelled
                    && melee.hits.is_empty()));
                first_entity.update(1. / 60.);
                if Vec3::sub(&first_entity.transform().borrow().position(), &rest).norm()
                    < distance * 0.25
                {
                    progressed = true;
                    break;
                }
            }
            assert!(progressed);
            second_entity.update(10.);
            second_entity.update(0.);
            let hit = host.advance(0.).unwrap();
            assert_eq!(
                hit.melees
                    .iter()
                    .flat_map(|(_, melee)| &melee.hits)
                    .filter(|hit| hit.recipient.is_some() && hit.hp_change < 0)
                    .count(),
                1
            );
            host.advance(0.).unwrap();
            let mut terminal = BattleTerminal::new(BattleSettings::default());
            assert_eq!(
                terminal.select(
                    host.commands().battle(),
                    TerminalSignals {
                        rounds: host.commands().rounds(),
                        blocking_hit_group: false,
                        victory_group_active: true,
                        active_presentations: 2,
                    }
                ),
                Some(TerminalPhase::Victory)
            );
            let data = assets.stats_data();
            let mut state = PersistentState::new("OpenPAL3".into());
            for slot in [0, 4] {
                state.party_mut().set_in_team(slot as i32, true);
                state
                    .stats_mut()
                    .apply_battle_progress(slot, data.experience_threshold(20), 20)
                    .unwrap();
            }
            let state_before = serde_json::to_string(&state).unwrap();
            let settlement = BattleSettlement::prepare(
                host.commands().battle(),
                &state,
                &data,
                BattleOutcome::Victory,
                true,
            )
            .unwrap();
            let report_before = settlement.report().clone();
            let poses = [pose(&host, 0), pose(&host, 4)];
            host.begin_ending(
                &assets,
                &terminal,
                Some(settlement.report()),
                EndingMusicState::default(),
            )
            .unwrap();
            for (slot, expected) in [0, 4].into_iter().zip(poses) {
                let current = pose(&host, slot);
                for component in [3, 7, 11] {
                    assert_eq!(current[component], expected[component]);
                }
            }
            assert!(host.queue_attack(0, 5).is_err());
            if stale.starts_with("return-") {
                let slot = if stale == "return-role" {
                    first
                } else {
                    second
                };
                let entity = host.arena().actor(slot).unwrap();
                let controller = RoleController::get_role_controller(entity).unwrap();
                let role = controller.inner::<RoleController>();
                if stale == "return-role" {
                    role.play_anim("z05", RoleAnimationRepeatMode::Repeat(1));
                } else {
                    role.active_animation().play(true);
                }
                let role_id = role.playback_id();
                let mesh_id = role
                    .active_animation()
                    .inner::<AnimatedMeshComponent>()
                    .playback_id();
                let step = host.advance(0.).unwrap();
                assert!(step.melees.iter().any(|(_, melee)| melee.cancelled));
                assert!(step.ending.is_none() && host.blocked().is_some());
                assert!(host.ending_terminal_signals().is_none());
                assert_eq!(role.playback_id(), role_id);
                assert_eq!(
                    role.active_animation()
                        .inner::<AnimatedMeshComponent>()
                        .playback_id(),
                    mesh_id
                );
            } else {
                let mut published = false;
                for _ in 0..100 {
                    let step = host
                        .advance_with_ending_input(
                            0.,
                            EndingUiInput {
                                pressed: true,
                                ..Default::default()
                            },
                            false,
                        )
                        .unwrap();
                    assert_eq!(step.melees.len(), 2);
                    assert!(
                        step.melees
                            .iter()
                            .all(|(_, melee)| !melee.finished && melee.hits.is_empty())
                    );
                    assert!(step.ending.unwrap().survivors.is_empty());
                    for (slot, expected) in [0, 4].into_iter().zip(poses) {
                        let current = pose(&host, slot);
                        for component in [3, 7, 11] {
                            assert_eq!(current[component], expected[component]);
                        }
                    }
                    let signals = host.ending_terminal_signals().unwrap();
                    if terminal.finish(signals) == Some(BattleOutcome::Victory) {
                        assert!(signals.active_presentations >= 4);
                        published = true;
                        break;
                    }
                }
                assert!(published);
                let mut released = [0; 5];
                let mut starts = [None; 5];
                let mut first_handoff = false;
                for _ in 0..1000 {
                    let step = host.advance(1. / 60.).unwrap();
                    for (slot, melee) in &step.melees {
                        assert!(!melee.cancelled && melee.hits.is_empty());
                        released[*slot] += usize::from(melee.finished);
                    }
                    for (slot, _) in &step.ending.as_ref().unwrap().survivors {
                        assert_eq!(released[*slot], 1, "pose before release for {slot}");
                    }
                    for slot in [0, 4] {
                        let controller =
                            RoleController::get_role_controller(host.arena().actor(slot).unwrap())
                                .unwrap();
                        let role = controller.inner::<RoleController>();
                        if role.active_animation_name() == "z20" {
                            if let Some(playback) = starts[slot] {
                                assert_eq!(role.playback_id(), playback);
                            } else {
                                starts[slot] = Some(role.playback_id());
                                if slot == first {
                                    assert_eq!(released[second], 0);
                                    first_handoff = true;
                                }
                            }
                        }
                    }
                    if stale == "pose-mesh" && first_handoff {
                        first_entity.update(10.);
                        first_entity.update(0.);
                        let over = host.advance(0.).unwrap();
                        assert!(
                            over.ending
                                .unwrap()
                                .survivors
                                .iter()
                                .any(|(slot, step)| *slot == first && step.over && !step.finished)
                        );
                        first_role.active_animation().play(true);
                        let mesh_id = first_role
                            .active_animation()
                            .inner::<AnimatedMeshComponent>()
                            .playback_id();
                        assert!(host.advance(0.).is_err());
                        assert!(
                            host.blocked().is_some() && host.ending_terminal_signals().is_none()
                        );
                        assert_eq!(first_role.active_animation_name(), "z20");
                        assert_eq!(
                            first_role
                                .active_animation()
                                .inner::<AnimatedMeshComponent>()
                                .playback_id(),
                            mesh_id
                        );
                        break;
                    }
                    host.arena().scene.update(1. / 60.);
                    if host.ending_terminal_signals().unwrap().active_presentations == 0 {
                        break;
                    }
                }
                assert!(first_handoff);
                if stale == "none" {
                    assert_eq!([released[0], released[4]], [1, 1]);
                    assert!(starts[0].is_some() && starts[4].is_some());
                    assert_eq!(
                        host.ending_terminal_signals().unwrap().active_presentations,
                        0
                    );
                    for slot in [0, 4] {
                        assert!(
                            !host
                                .commands()
                                .battle()
                                .timeline()
                                .meter(slot)
                                .unwrap()
                                .held()
                        );
                        assert!(
                            Vec3::sub(
                                &host
                                    .arena()
                                    .actor(slot)
                                    .unwrap()
                                    .transform()
                                    .borrow()
                                    .position(),
                                &host.arena().rest_positions[slot].unwrap()
                            )
                            .norm()
                                < 0.01
                        );
                    }
                    assert!(host.advance(0.).unwrap().melees.is_empty());
                }
            }
            assert_eq!(settlement.report(), &report_before);
            assert_eq!(serde_json::to_string(&state).unwrap(), state_before);
            if stale == "none" {
                let duplicate = BattleSettlement::prepare(
                    host.commands().battle(),
                    &state,
                    &data,
                    BattleOutcome::Victory,
                    true,
                )
                .unwrap();
                assert_eq!(settlement.commit(&mut state).unwrap(), report_before);
                assert!(duplicate.commit(&mut state).is_err());
            }
            host.arena().scene.unload();
        }
    }
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH and PAL3_CROSS_ACTOR_ORACLE"]
fn shipped_concurrent_melee_interrupts_owned_approach_attack_and_return() {
    use super::{RoleAnimationRepeatMode, RoleController};
    use crate::openpal3::{
        combat::{
            arena::{ArenaConfig, BattleArena},
            battle::{BattleState, PhysicalActor},
            commands::BattleCommands,
            movement::attack_contact_point,
            presentation_host::BattlePresentationHost,
            timeline::Opening,
        },
        states::stats::{Attributes, Resources},
    };
    use radiance::{comdef::ISceneExt, components::mesh::AnimatedMeshComponent};
    let native: serde_json::Value = serde_json::from_slice(
        &std::fs::read(std::env::var("PAL3_CROSS_ACTOR_ORACLE").unwrap()).unwrap(),
    )
    .unwrap();
    let assets = Rc::new(AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    ));
    let config = ArenaConfig::load(&assets).unwrap();
    for recipient in [0, 5] {
        let source = if recipient == 0 { 5 } else { 0 };
        let target = if recipient == 0 { 6 } else { 4 };
        for phase in ["approach", "unhit", "hit", "return"] {
            for (lethal, stale_kind, same_scan) in [
                (false, 0, false),
                (true, 0, false),
                (false, 1, false),
                (false, 2, false),
                (true, 2, false),
                (true, 0, true),
            ] {
                let stale = stale_kind != 0;
                if (stale || same_scan) && phase != "unhit" {
                    continue;
                }
                let reference = native["cases"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|case| {
                        case["same_scan"] == same_scan
                            && case["victim"] == recipient
                            && case["phase"] == phase
                            && case["delta"] == if lethal { -200 } else { -10 }
                    })
                    .unwrap();
                let admitted = reference["frames"][3]["actors"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|actor| actor["slot"] == recipient)
                    .unwrap();
                assert_eq!(admitted["before"]["owner"].is_null(), lethal);
                if !lethal {
                    assert_eq!(
                        admitted["after"]["tasks"].as_array().unwrap().len(),
                        if phase == "hit" { 1 } else { 2 }
                    );
                }
                let mut actors = std::array::from_fn(|_| None);
                for slot in [recipient, source, target] {
                    let mut actor = PhysicalActor::new(
                        20,
                        Attributes {
                            hp: 10000,
                            attack: 350,
                            defense: 30,
                            speed: 20,
                            ..Default::default()
                        },
                        Resources {
                            hp: if lethal && slot == recipient {
                                1
                            } else {
                                10000
                            },
                            qi: 0,
                            mp: 0,
                        },
                    );
                    actor.normal_attack = 924;
                    actor.role_id = (slot >= 5).then_some(706);
                    actors[slot] = Some(actor);
                }
                let commands =
                    BattleCommands::new(BattleState::new(actors, Opening::Normal, 1, 200));
                let mut formation = [None; 11];
                formation[0] = Some(3);
                formation[4] = Some(4);
                formation[5] = Some(1);
                formation[6] = (target == 6).then_some(2);
                let (mut arena, entry) = BattleArena::load_ordinary_entry(
                    &assets,
                    &config,
                    config.select("q01", "x", 0).unwrap(),
                    &formation,
                    4. / 3.,
                )
                .unwrap();
                for slot in [recipient, source, target] {
                    let (model, idle) = match slot {
                        0 => ("101", "z04"),
                        4 => ("102", "z04"),
                        _ => ("B06", "z1"),
                    };
                    arena
                        .add_actor(
                            slot,
                            super::create_mv3_entity(
                                assets.clone(),
                                model,
                                idle,
                                "cross-actor".into(),
                                true,
                            )
                            .unwrap(),
                        )
                        .unwrap();
                }
                let mut host = BattlePresentationHost::new(arena, commands, entry).unwrap();
                host.arena().scene.set_active(true);
                host.arena().scene.load();
                for _ in 0..120 {
                    host.advance(1. / 60.).unwrap();
                    host.arena().scene.update(1. / 60.);
                    if host.entry_finished() {
                        break;
                    }
                }
                let victim = host.arena().actor(recipient).unwrap();
                let controller = RoleController::get_role_controller(victim.clone()).unwrap();
                let role = controller.inner::<RoleController>();
                let mut victim_hits = 0;
                host.queue_attack(recipient, target).unwrap();
                let mut reached = false;
                for _ in 0..1000 {
                    let step = host.advance(1. / 60.).unwrap();
                    let melee = &step
                        .melees
                        .iter()
                        .find(|(slot, _)| *slot == recipient)
                        .unwrap()
                        .1;
                    victim_hits += melee
                        .hits
                        .iter()
                        .filter(|hit| hit.recipient.is_some())
                        .count();
                    reached = match phase {
                        "approach" => melee.travel.as_ref().is_some_and(|travel| !travel.finished),
                        "unhit" => {
                            victim_hits == 0
                                && role.active_animation_name()
                                    == if recipient == 0 { "z01" } else { "g" }
                        }
                        "hit" => {
                            victim_hits == 1
                                && role.active_animation_name()
                                    == if recipient == 0 { "z01" } else { "g" }
                        }
                        "return" => {
                            victim_hits == 1
                                && melee.travel.as_ref().is_some_and(|travel| !travel.finished)
                        }
                        _ => unreachable!(),
                    };
                    if reached {
                        break;
                    }
                    host.arena().scene.update(1. / 60.);
                }
                assert!(reached, "unreached {phase}");
                let position = victim.transform().borrow().position();
                let attacker = host.arena().actor(source).unwrap();
                let contact = attack_contact_point(
                    attacker.transform().borrow().position(),
                    host.arena().rest_positions[recipient].unwrap(),
                    host.arena().actor_contact_radius(source).unwrap(),
                    host.arena().actor_contact_radius(recipient).unwrap(),
                    false,
                )
                .unwrap();
                attacker.transform().borrow_mut().set_position(&contact);
                host.queue_attack(source, recipient).unwrap();
                assert!(host.queue_attack(source, recipient).is_err());
                let mut hits = 0;
                let mut delivered = false;
                // Independently driven real meshes select an exact interruption
                // boundary without synthetic hit/over events or advancing travel.
                for _ in 0..200 {
                    let step = host.advance(0.).unwrap();
                    for (slot, melee) in step.melees {
                        assert!(!melee.cancelled);
                        if slot == source {
                            hits += melee
                                .hits
                                .iter()
                                .filter(|hit| hit.recipient == Some(recipient))
                                .count();
                        } else {
                            assert_eq!(slot, recipient);
                            if same_scan {
                                victim_hits += melee
                                    .hits
                                    .iter()
                                    .filter(|hit| hit.recipient.is_some())
                                    .count();
                            } else {
                                assert!(melee.hits.is_empty());
                            }
                            assert!(!melee.finished);
                        }
                    }
                    if hits == 1 {
                        break;
                    }
                    let attacker_controller =
                        RoleController::get_role_controller(attacker.clone()).unwrap();
                    let attacker_role = attacker_controller.inner::<RoleController>();
                    if same_scan
                        && !delivered
                        && attacker_role.active_animation_name()
                            == if source == 0 { "z01" } else { "g" }
                    {
                        delivered = true;
                        attacker.update(10.);
                        victim.update(10.);
                        attacker.update(0.);
                        victim.update(0.);
                    } else {
                        attacker.update(1. / 60.);
                    }
                }
                assert_eq!(hits, 1);
                assert!(
                    host.commands()
                        .battle()
                        .timeline()
                        .meter(recipient)
                        .unwrap()
                        .held()
                );
                assert!(host.queue_attack(recipient, target).is_err());
                if stale {
                    if stale_kind == 1 {
                        role.play_anim(
                            if recipient == 0 { "z04" } else { "z1" },
                            RoleAnimationRepeatMode::Loop,
                        );
                    } else {
                        role.active_animation().play(true);
                    }
                    let playback = role.playback_id();
                    let mesh_playback = role
                        .active_animation()
                        .inner::<AnimatedMeshComponent>()
                        .playback_id();
                    let step = host.advance(0.).unwrap();
                    assert!(
                        step.melees
                            .iter()
                            .any(|(slot, melee)| *slot == recipient && melee.cancelled)
                    );
                    assert!(host.blocked().is_some() && host.ending_terminal_signals().is_none());
                    assert_eq!(role.playback_id(), playback);
                    assert_eq!(
                        role.active_animation()
                            .inner::<AnimatedMeshComponent>()
                            .playback_id(),
                        mesh_playback
                    );
                    host.arena().scene.unload();
                    continue;
                }
                let start = host.advance(0.).unwrap();
                assert_eq!(
                    role.active_animation_name(),
                    if recipient == 0 { "z05" } else { "b" }
                );
                if lethal && recipient == 0 && ["approach", "return"].contains(&phase) {
                    let released = &start
                        .melees
                        .iter()
                        .find(|(slot, _)| *slot == recipient)
                        .unwrap()
                        .1;
                    assert_eq!(released.stop_sound, Some("we011"));
                }
                assert_eq!(
                    start
                        .melees
                        .iter()
                        .any(|(slot, melee)| *slot == recipient && melee.finished),
                    lethal
                );
                for _ in 0..20 {
                    let frozen = host.advance(0.).unwrap();
                    assert!(frozen.melees.iter().all(|(_, melee)| melee.hits.is_empty()));
                    assert!(frozen.reactions.iter().all(|(_, reaction)| !reaction.over));
                    assert_eq!(
                        Vec3::sub(&victim.transform().borrow().position(), &position).norm(),
                        0.
                    );
                    assert_eq!(
                        host.commands()
                            .battle()
                            .timeline()
                            .meter(recipient)
                            .unwrap()
                            .held(),
                        !lethal
                    );
                }
                let mut over = false;
                let mut completed = false;
                for _ in 0..1000 {
                    host.arena().scene.update(1. / 60.);
                    let step = host.advance(1. / 60.).unwrap();
                    assert!(host.blocked().is_none());
                    for (slot, melee) in step.melees {
                        let count = melee
                            .hits
                            .iter()
                            .filter(|hit| hit.recipient.is_some())
                            .count();
                        if slot == source {
                            hits += count;
                        } else {
                            victim_hits += count;
                        }
                        assert!(!melee.cancelled);
                    }
                    over |= step
                        .reactions
                        .iter()
                        .any(|(slot, reaction)| *slot == recipient && reaction.over);
                    if !host.has_pending_presentations() {
                        completed = true;
                        break;
                    }
                }
                assert!(completed && over, "unfinished {phase}/{lethal}");
                assert_eq!(hits, 1);
                assert_eq!(
                    victim_hits,
                    if lethal && !same_scan && ["approach", "unhit"].contains(&phase) {
                        0
                    } else {
                        1
                    },
                    "victim hits: {recipient}/{phase}/{lethal}/{same_scan}"
                );
                assert!(
                    !host
                        .commands()
                        .battle()
                        .timeline()
                        .meter(recipient)
                        .unwrap()
                        .held()
                );
                let expected = if lethal {
                    position
                } else {
                    host.arena().rest_positions[recipient].unwrap()
                };
                assert!(
                    Vec3::sub(&victim.transform().borrow().position(), &expected).norm() < 0.01
                );
                assert_eq!(victim.visible(), recipient < 5 || !lethal);
                if lethal {
                    assert_eq!(
                        host.commands()
                            .battle()
                            .actor(recipient)
                            .unwrap()
                            .death_credit
                            .unwrap()
                            .source,
                        source as i32
                    );
                }
                host.arena().scene.unload();
            }
        }
    }
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH, PAL3_CENTRAL_INTERRUPTION_ORACLE and PAL3_COUNTER_ORACLE"]
fn shipped_reflection_counter_host_follows_native_central_release_and_reaction_handoffs() {
    use super::{RoleAnimationRepeatMode, RoleController};
    use crate::openpal3::{
        combat::{
            arena::{ArenaConfig, BattleArena},
            battle::{BattleState, PhysicalActor},
            commands::BattleCommands,
            presentation_host::BattlePresentationHost,
            timeline::Opening,
        },
        states::stats::{Attributes, Resources},
    };
    use radiance::comdef::ISceneExt;
    let read_oracle = |name| -> serde_json::Value {
        serde_json::from_slice(&std::fs::read(std::env::var(name).unwrap()).unwrap()).unwrap()
    };
    let native = read_oracle("PAL3_CENTRAL_INTERRUPTION_ORACLE");
    let counters = read_oracle("PAL3_COUNTER_ORACLE");
    let assets = Rc::new(AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    ));
    let config = ArenaConfig::load(&assets).unwrap();
    for source in [0, 4, 5] {
        for counter in [false, true] {
            for (lethal, stale) in [(false, false), (true, false), (true, true)] {
                if counter && stale {
                    continue;
                }
                let target = if source < 5 { 5 } else { 0 };
                let reference = native["cases"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|case| {
                        case["source"] == source
                            && case["delta"] == if lethal { -200 } else { -10 }
                            && case["over_frame"] == 5
                    })
                    .unwrap();
                let admission = reference["frames"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|frame| {
                        frame["journal"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .any(|event| event[1] == 0x4fee60)
                    })
                    .unwrap();
                assert_eq!(admission["before"]["owner"].is_null(), lethal);
                let journal = admission["journal"].as_array().unwrap();
                if lethal {
                    let release = journal
                        .iter()
                        .position(|event| event[1] == 0x4fe600)
                        .unwrap();
                    let reaction = journal
                        .iter()
                        .position(|event| event[1] == 0x4fee60)
                        .unwrap();
                    assert!(release < reaction);
                }
                let over_reference = reference["frames"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|frame| frame["event"] == 0x6f766572)
                    .unwrap();
                assert_eq!(over_reference["after"]["owner"].is_null(), lethal);
                let counter_case = counters["cases"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|case| case["input"]["source"] == if source < 5 { 0 } else { 5 })
                    .unwrap();
                assert!(counter_case["result"]["reflected"].as_bool().unwrap());
                let seed = if counter {
                    counter_case["input"]["seed"].as_u64().unwrap() as u32
                } else {
                    1
                };
                let mut actors = std::array::from_fn(|_| None);
                for slot in [source, target] {
                    let mut actor = PhysicalActor::new(
                        20,
                        Attributes {
                            hp: 10000,
                            qi: 100,
                            mp: 100,
                            attack: 350,
                            defense: 30,
                            speed: 3,
                            luck: 2,
                            ..Default::default()
                        },
                        Resources {
                            hp: if slot == source && lethal { 1 } else { 10000 },
                            qi: 0,
                            mp: 100,
                        },
                    );
                    actor.normal_attack = 924;
                    actor.role_id = (slot >= 5).then_some(706);
                    actor.weapon_subtype = if slot == 4 { 2 } else { 0 };
                    actor.reflect = slot == target && !counter;
                    actor.counter = slot == target && counter;
                    actors[slot] = Some(actor);
                }
                let opening = if source < 5 {
                    Opening::PartyReady
                } else {
                    Opening::EnemiesReady
                };
                let commands = BattleCommands::new(BattleState::new(actors, opening, seed, 200));
                let mut formation = [None; 11];
                formation[source] = Some(if source == 4 {
                    4
                } else if source == 0 {
                    3
                } else {
                    1
                });
                formation[target] = Some(if target < 5 { 3 } else { 1 });
                let (mut arena, entry) = BattleArena::load_ordinary_entry(
                    &assets,
                    &config,
                    config.select("q01", "x", 0).unwrap(),
                    &formation,
                    4. / 3.,
                )
                .unwrap();
                for slot in [source, target] {
                    let (model, idle) = match slot {
                        0 => ("101", "z04"),
                        4 => ("102", "z04"),
                        _ => ("B06", "z1"),
                    };
                    arena
                        .add_actor(
                            slot,
                            super::create_mv3_entity(
                                assets.clone(),
                                model,
                                idle,
                                "central-handoff".into(),
                                true,
                            )
                            .unwrap(),
                        )
                        .unwrap();
                }
                let mut host = BattlePresentationHost::new(arena, commands, entry).unwrap();
                host.arena().scene.set_active(true);
                host.arena().scene.load();
                for _ in 0..120 {
                    host.advance(1. / 60.).unwrap();
                    host.arena().scene.update(1. / 60.);
                    if host.entry_finished() {
                        break;
                    }
                }
                assert!(host.entry_finished());
                let entity = host.arena().actor(source).unwrap();
                let controller = RoleController::get_role_controller(entity.clone()).unwrap();
                let role = controller.inner::<RoleController>();
                let mut hits = 0;
                let mut frozen = false;
                let mut over = false;
                let mut released = false;
                let mut finished = false;
                let mut contact = None;
                let mut contact_yaw = None;
                let mut coarse_attack = counter && lethal;
                host.queue_attack(source, target).unwrap();
                for _ in 0..1000 {
                    let step = host.advance(1. / 60.).unwrap();
                    assert!(host.blocked().is_none());
                    if let Some((_, melee)) = step.melees.first() {
                        assert!(!melee.cancelled && melee.failure.is_none());
                        hits += melee.hits.len();
                        for hit in &melee.hits {
                            assert!(hit.reflected && hit.recipient == Some(source));
                            contact = Some(entity.transform().borrow().position());
                            let transform = entity.transform();
                            let transform = transform.borrow();
                            contact_yaw =
                                Some(transform.matrix()[0][2].atan2(transform.matrix()[2][2]));
                            assert!(
                                host.commands()
                                    .battle()
                                    .timeline()
                                    .meter(source)
                                    .unwrap()
                                    .held()
                            );
                            assert!(!melee.finished && melee.released_reaction.is_none());
                            if counter && !lethal {
                                let native_slot = if source < 5 { 0 } else { 5 };
                                assert_eq!(
                                    host.commands()
                                        .battle()
                                        .actor(source)
                                        .unwrap()
                                        .vitals
                                        .current
                                        .hp,
                                    counter_case["result"]["actors"][native_slot]["hp"]
                                        .as_i64()
                                        .unwrap() as i32
                                );
                            }
                            if stale {
                                role.play_anim(
                                    if source < 5 { "z04" } else { "z1" },
                                    RoleAnimationRepeatMode::Loop,
                                );
                                let playback = role.playback_id();
                                let cancelled = host.advance(0.).unwrap();
                                assert!(
                                    cancelled.melees.into_iter().next().unwrap().1.cancelled
                                        && cancelled.reactions.is_empty()
                                );
                                assert!(
                                    host.blocked().is_some()
                                        && host.ending_terminal_signals().is_none()
                                );
                                assert_eq!(role.playback_id(), playback);
                                finished = true;
                                break;
                            }
                        }
                        if melee.finished {
                            released = true;
                            assert_eq!(melee.released_reaction, lethal.then_some(source));
                        }
                    }
                    if finished {
                        break;
                    }
                    assert_eq!(
                        host.commands()
                            .battle()
                            .actor(target)
                            .unwrap()
                            .vitals
                            .current
                            .hp,
                        10000
                    );
                    for (slot, reaction) in step.reactions {
                        assert_eq!(slot, source);
                        assert_eq!(
                            host.commands()
                                .battle()
                                .timeline()
                                .meter(source)
                                .unwrap()
                                .held(),
                            !lethal
                        );
                        over |= reaction.over;
                        if reaction.over {
                            assert_eq!(
                                reaction.hidden,
                                source >= 5
                                    && !over_reference["after"]["visible"].as_bool().unwrap()
                            );
                        }
                    }
                    if hits > 0
                        && role.active_animation_name() == if source < 5 { "z05" } else { "b" }
                        && !frozen
                    {
                        frozen = true;
                        assert_eq!(released, lethal);
                        for _ in 0..50 {
                            let held = host.advance(0.).unwrap();
                            assert!(
                                held.melees
                                    .first()
                                    .is_none_or(|(_, melee)| melee.hits.is_empty())
                            );
                            assert!(
                                held.reactions
                                    .iter()
                                    .all(|(_, reaction)| !reaction.over && !reaction.finished)
                            );
                            assert!(host.has_pending_presentations());
                            assert_eq!(
                                host.commands()
                                    .battle()
                                    .timeline()
                                    .meter(source)
                                    .unwrap()
                                    .held(),
                                !lethal
                            );
                        }
                    }
                    if hits > 0 && !host.has_pending_presentations() {
                        finished = true;
                        break;
                    }
                    if coarse_attack
                        && ["z01", "z02", "g"].contains(&role.active_animation_name().as_str())
                    {
                        coarse_attack = false;
                        // A real long frame may deliver both markers and over together.
                        host.arena().scene.update(2.);
                    } else {
                        host.arena().scene.update(1. / 60.);
                    }
                }
                assert!(finished && hits == 1);
                if !stale {
                    assert!(frozen && over && released);
                    assert!(
                        !host
                            .commands()
                            .battle()
                            .timeline()
                            .meter(source)
                            .unwrap()
                            .held()
                    );
                    let actor = host.commands().battle().actor(source).unwrap();
                    assert_eq!(actor.vitals.enabled, !lethal);
                    let position = entity.transform().borrow().position();
                    let expected = if lethal {
                        contact.unwrap()
                    } else {
                        host.arena().rest_positions[source].unwrap()
                    };
                    assert_eq!(
                        (position.x, position.y, position.z),
                        (expected.x, expected.y, expected.z)
                    );
                    assert_eq!(
                        role.active_animation_name(),
                        if source >= 5 {
                            "z1"
                        } else if lethal {
                            "z18"
                        } else {
                            "z04"
                        }
                    );
                    assert_eq!(entity.visible(), source < 5 || !lethal);
                    if lethal {
                        assert_eq!(actor.death_credit.unwrap().source, target as i32);
                        let transform = entity.transform();
                        let transform = transform.borrow();
                        let yaw = transform.matrix()[0][2].atan2(transform.matrix()[2][2]);
                        assert!((yaw - contact_yaw.unwrap()).abs() < 0.001);
                    }
                    for _ in 0..3 {
                        assert!(host.advance(0.).unwrap().melees.is_empty());
                    }
                }
                host.arena().scene.unload();
            }
        }
    }
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH and PAL3_SPAWN_GEOMETRY_ORACLE"]
fn shipped_arena_contact_radii_follow_active_clips_without_changing_rest_positions() {
    use crate::openpal3::{
        combat::{
            arena::{ArenaConfig, BattleArena},
            battle::{BattleState, PhysicalActor},
            commands::{AttackMarkers, BattleCommands, CommandError},
            timeline::Opening,
        },
        states::stats::{Attributes, Resources},
    };
    let assets = Rc::new(AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    ));
    let oracle: serde_json::Value = serde_json::from_slice(
        &std::fs::read(std::env::var("PAL3_SPAWN_GEOMETRY_ORACLE").unwrap()).unwrap(),
    )
    .unwrap();
    let config = ArenaConfig::load(&assets).unwrap();
    let mut formation = [None; 11];
    formation[0] = Some(3);
    formation[4] = Some(4);
    formation[5] = Some(1);
    let (mut arena, _) = BattleArena::load_ordinary_entry(
        &assets,
        &config,
        config.select("q01", "x", 0).unwrap(),
        &formation,
        4. / 3.,
    )
    .unwrap();
    for (slot, model, clip) in [(0, "101", "z04"), (4, "102", "z04"), (5, "B06", "z1")] {
        let entity = super::create_mv3_entity(
            assets.clone(),
            model,
            clip,
            format!("geometry-{slot}"),
            true,
        )
        .unwrap();
        arena.add_actor(slot, entity).unwrap();
    }
    let mut observed = 0;
    for case in oracle["radii"].as_array().unwrap() {
        let Some(model) = case["model"].as_str() else {
            continue;
        };
        let slot = match model {
            "101" => 0,
            "102" => 4,
            "B06" => 5,
            _ => panic!("Unexpected native geometry model"),
        };
        let entity = arena.actor(slot).unwrap();
        let controller = super::RoleController::get_role_controller(entity.clone()).unwrap();
        let role = controller.inner::<super::RoleController>();
        assert!(!role.auto_play_idle());
        let clip = case["clip"].as_str().unwrap();
        assert!(role.try_play_anim(clip, super::RoleAnimationRepeatMode::Loop));
        assert_eq!(
            arena.actor_contact_radius(slot).unwrap(),
            case["radius"].as_f64().unwrap() as f32
        );
        let position = entity.transform().borrow().position();
        let rest = arena.rest_positions[slot].unwrap();
        assert_eq!(
            (position.x, position.y, position.z),
            (rest.x, rest.y, rest.z)
        );
        observed += 1;
    }
    assert_eq!(observed, 12);
    assert!(arena.actor_contact_radius(1).is_err());
    assert!(arena.actor_contact_radius(11).is_err());

    let mut actors = std::array::from_fn(|_| None);
    for slot in [0, 5] {
        actors[slot] = Some(PhysicalActor::new(
            1,
            Attributes {
                hp: 100,
                ..Default::default()
            },
            Resources {
                hp: 100,
                qi: 0,
                mp: 0,
            },
        ));
    }
    let mut commands = BattleCommands::new(BattleState::new(actors, Opening::PartyReady, 1, 0));
    let id = commands
        .queue_attack_with_markers(0, 5, AttackMarkers::NATIVE)
        .unwrap();
    commands.advance_to(0.).unwrap();
    let source = arena.actor(0).unwrap();
    let before = source.transform().borrow().position();
    let target = arena.actor(5).unwrap();
    let controller = super::RoleController::get_role_controller(target).unwrap();
    controller
        .inner::<super::RoleController>()
        .active_animation()
        .inner::<AnimatedMeshComponent>()
        .set_model_bounds((Vec3::new(0., 0., 0.), Vec3::new(f32::NAN, 1., 1.)));
    assert!(arena.start_melee(&mut commands, id).is_err());
    assert!(!commands.battle().timeline().meter(0).unwrap().held());
    assert_eq!(commands.complete(id), Err(CommandError::UnknownAction));
    assert_eq!(commands.battle().actor(5).unwrap().vitals.current.hp, 100);
    let after = source.transform().borrow().position();
    assert_eq!((before.x, before.y, before.z), (after.x, after.y, after.z));
}

#[test]
#[ignore = "requires original game assets via PAL3_ASSET_PATH"]
fn shipped_melee_replayed_source_cancels_its_command_without_late_damage() {
    use super::RoleController;
    use crate::openpal3::{
        combat::{
            battle::{BattleState, PhysicalActor},
            commands::{AttackMarkers, BattleCommands},
            melee_presentation::MeleePresentation,
            timeline::Opening,
        },
        states::stats::{Attributes, Resources},
    };
    let assets = Rc::new(AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    ));
    let actor = || {
        let mut actor = PhysicalActor::new(
            20,
            Attributes {
                hp: 10000,
                attack: 350,
                speed: 3,
                ..Default::default()
            },
            Resources {
                hp: 10000,
                qi: 0,
                mp: 0,
            },
        );
        actor.normal_attack = 924;
        actor
    };
    let mut actors = std::array::from_fn(|_| None);
    actors[0] = Some(actor());
    actors[5] = Some(actor());
    let mut commands = BattleCommands::new(BattleState::new(actors, Opening::PartyReady, 1, 0));
    let entity =
        super::create_mv3_entity(assets, "101", "z04", "cancelled-melee".into(), true).unwrap();
    let controller = RoleController::get_role_controller(entity.clone()).unwrap();
    let role = controller.inner::<RoleController>();
    role.set_active(true);
    role.set_auto_play_idle(false);
    entity.load();
    let id = commands
        .queue_attack_with_markers(0, 5, AttackMarkers::NATIVE)
        .unwrap();
    commands.advance_to(0.).unwrap();
    let mut presentation = MeleePresentation::start(
        &mut commands,
        id,
        entity.clone(),
        Vec3::new(100., 0., 100.),
        Vec3::new(0., 0., 0.),
        0.,
    )
    .unwrap();
    presentation
        .advance(&mut commands, 0., true, || true)
        .unwrap();
    role.replay_anim();
    let report = presentation
        .advance(&mut commands, 1., true, || true)
        .unwrap();
    assert!(report.finished && report.cancelled);
    assert!(report.hits.is_empty());
    assert_eq!(commands.battle().actor(5).unwrap().vitals.current.hp, 10000);
    assert!(!commands.battle().timeline().meter(0).unwrap().held());
    let position = entity.transform().borrow().position();
    assert_eq!((position.x, position.y, position.z), (0., 0., 0.));

    let mut actors = std::array::from_fn(|_| None);
    actors[0] = Some(commands.battle().actor(0).unwrap().clone());
    actors[5] = Some(commands.battle().actor(5).unwrap().clone());
    let mut commands = BattleCommands::new(BattleState::new(actors, Opening::PartyReady, 1, 0));
    role.play_anim("z04", super::RoleAnimationRepeatMode::Loop);
    let id = commands
        .queue_attack_with_markers(0, 5, AttackMarkers::NATIVE)
        .unwrap();
    commands.advance_to(0.).unwrap();
    let mut presentation = MeleePresentation::start(
        &mut commands,
        id,
        entity.clone(),
        Vec3::new(100., 0., 100.),
        Vec3::new(0., 0., 0.),
        0.,
    )
    .unwrap();
    assert!(
        presentation
            .advance(&mut commands, 1., true, || true)
            .unwrap()
            .travel
            .unwrap()
            .finished
    );
    presentation
        .advance(&mut commands, 0., true, || true)
        .unwrap();
    entity.update(1.);
    entity.update(1.);
    // The clip has queued its real work event, but the owning group was
    // invalidated before dispatch. No late resource effect may escape it.
    let report = presentation
        .advance(&mut commands, 0., false, || true)
        .unwrap();
    assert!(report.cancelled && report.hits.is_empty());
    assert_eq!(commands.battle().actor(5).unwrap().vitals.current.hp, 10000);
    assert!(!commands.battle().timeline().meter(0).unwrap().held());
    entity.unload();
}

#[test]
fn melee_preflight_failure_releases_only_its_owned_started_command() {
    use super::RoleController;
    use crate::openpal3::{
        combat::{
            battle::{BattleState, PhysicalActor},
            commands::{AttackMarkers, BattleCommands},
            melee_presentation::MeleePresentation,
            timeline::Opening,
        },
        states::stats::{Attributes, Resources},
    };
    let factory: Rc<dyn ComponentFactory> = Rc::new(UnusedFactory);
    let assets = Rc::new(AssetManager::new(
        factory.clone(),
        Rc::new(mini_fs::MiniFs::new(true)),
    ));
    let entity = CoreEntity::create("missing-melee-clips".into(), true);
    let mesh = AnimatedMeshComponent::new(entity.clone(), factory.clone());
    mesh.set_morph_targets(vec![MorphTarget::new(vec![], 0., factory)], 0.);
    let controller = RoleController::new_from_idle_animation(
        entity.clone(),
        assets,
        "fake",
        "z04",
        crosscom::ComRc::<IAnimatedMeshComponent>::from_object(mesh),
    );
    controller.set_active(true);
    controller.set_auto_play_idle(false);
    entity.add_component(
        crate::openpal3::comdef::IRoleController::uuid(),
        crosscom::ComRc::from_object(controller),
    );
    let actor = || {
        let mut actor = PhysicalActor::new(
            20,
            Attributes {
                hp: 10000,
                attack: 350,
                speed: 3,
                ..Default::default()
            },
            Resources {
                hp: 10000,
                qi: 0,
                mp: 0,
            },
        );
        actor.normal_attack = 924;
        actor
    };
    let mut actors = std::array::from_fn(|_| None);
    actors[0] = Some(actor());
    actors[5] = Some(actor());
    let mut commands = BattleCommands::new(BattleState::new(actors, Opening::PartyReady, 1, 0));
    let id = commands
        .queue_attack_with_markers(0, 5, AttackMarkers::NATIVE)
        .unwrap();
    commands.advance_to(0.).unwrap();
    assert!(commands.battle().timeline().meter(0).unwrap().held());
    assert!(
        MeleePresentation::start(
            &mut commands,
            id,
            entity,
            Vec3::new(100., 0., 0.),
            Vec3::new(0., 0., 0.),
            0.,
        )
        .is_err()
    );
    assert!(!commands.battle().timeline().meter(0).unwrap().held());
    assert_eq!(commands.battle().actor(5).unwrap().vitals.current.hp, 10000);
}

#[test]
#[ignore = "requires original game assets via PAL3_ASSET_PATH"]
fn shipped_standard_travel_uses_real_looping_clips_and_invalidates_replayed_roles() {
    use super::RoleController;
    use crate::openpal3::combat::movement::ActorTravel;
    let assets = Rc::new(AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    ));
    for (slot, model, idle, enemy) in [
        (0, "101", "c01", None),
        (2, "106", "z04", None),
        (5, "B06", "z1", Some(706)),
    ] {
        let entity =
            super::create_mv3_entity(assets.clone(), model, idle, "travel-actor".into(), true)
                .unwrap();
        let controller = RoleController::get_role_controller(entity.clone()).unwrap();
        let role = controller.inner::<RoleController>();
        role.set_active(true);
        role.set_auto_play_idle(false);
        entity.load();
        let target = Vec3::new(100., 0., 100.);
        let mut travel = ActorTravel::new(entity.clone(), slot, enemy, target).unwrap();
        assert!(!travel.advance(0., true).unwrap().finished);
        assert_eq!(
            role.active_animation_name(),
            if slot < 5 { "z03" } else { "z3" }
        );
        assert_eq!(role.repeat_mode(), super::RoleAnimationRepeatMode::Loop);
        let mut finished = false;
        for _ in 0..60 {
            entity.update(1. / 60.);
            if travel.advance(1. / 60., true).unwrap().finished {
                finished = true;
                break;
            }
        }
        assert!(finished);
        let position = entity.transform().borrow().position();
        assert_eq!((position.x, position.y, position.z), (100., 0., 100.));
        let mut returning =
            ActorTravel::new(entity.clone(), slot, enemy, Vec3::new(0., 0., 0.)).unwrap();
        let rest_clip = if slot < 5 { "z04" } else { "z1" };
        assert!(returning.restore_rest_pose(0., rest_clip).is_err());
        returning.advance(0., true).unwrap();
        for _ in 0..60 {
            entity.update(1. / 60.);
            if returning.advance(1. / 60., true).unwrap().finished {
                break;
            }
        }
        let position = entity.transform().borrow().position();
        assert_eq!((position.x, position.y, position.z), (0., 0., 0.));
        let mut rest = returning.restore_rest_pose(0., rest_clip).unwrap();
        assert_eq!(
            role.active_animation_name(),
            if slot < 5 { "z04" } else { "z1" }
        );
        assert!(!rest.poll().unwrap().finished);
        let mut departing = ActorTravel::new(entity.clone(), slot, enemy, target).unwrap();
        departing.advance(0., true).unwrap();
        role.replay_anim();
        assert!(departing.advance(0.1, true).is_err());
        let displaced = Vec3::new(40., 0., -30.);
        entity.transform().borrow_mut().set_position(&displaced);
        role.play_anim(
            if slot < 5 { "z05" } else { "b" },
            super::RoleAnimationRepeatMode::Repeat(1),
        );
        departing.reinitialize().unwrap();
        let restarted = departing.advance(0., true).unwrap();
        assert!(restarted.start_animation && !restarted.finished);
        assert_eq!(
            (
                restarted.position.x,
                restarted.position.y,
                restarted.position.z
            ),
            (displaced.x, displaced.y, displaced.z),
        );
        let resumed = departing.advance(0.1, true).unwrap();
        assert!((Vec3::sub(&resumed.position, &displaced).norm() - 38.).abs() < 0.001);
        let arrived = departing.advance(1., true).unwrap();
        assert!(arrived.finished);
        assert_eq!(
            (arrived.position.x, arrived.position.y, arrived.position.z),
            (100., 0., 100.)
        );
        entity.unload();
    }
}

#[test]
#[ignore = "requires original game assets and PAL3_ARENA_ORACLE"]
fn shipped_battle_arena_loads_real_ground_and_owned_actor_formation_without_world_mutation() {
    use crate::openpal3::combat::arena::{ArenaConfig, BattleArena};
    use radiance::comdef::ISceneExt;
    let path = std::env::var("PAL3_ASSET_PATH").expect("PAL3_ASSET_PATH");
    let assets = Rc::new(AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(std::path::Path::new(&path), None)),
    ));
    let config = ArenaConfig::load(&assets).unwrap();
    let native: serde_json::Value = serde_json::from_slice(
        &std::fs::read(std::env::var("PAL3_ARENA_ORACLE").expect("PAL3_ARENA_ORACLE")).unwrap(),
    )
    .unwrap();
    let all_formation = std::array::from_fn(|slot| {
        Some(if slot < 5 {
            slot as u8 + 1
        } else {
            slot as u8 - 4
        })
    });
    let positions = config.rest_positions(&all_formation).unwrap();
    for (slot, position) in positions.into_iter().enumerate() {
        let group = if slot < 5 { "party" } else { "enemies" };
        let entry = &native[group][if slot < 5 { slot } else { slot - 5 }];
        let position = position.unwrap();
        assert_eq!(
            (position.x, position.y, position.z),
            (
                -entry[0].as_f64().unwrap() as f32,
                entry[1].as_f64().unwrap() as f32,
                -entry[2].as_f64().unwrap() as f32
            ),
        );
    }
    let selection = config.select("q01", "x", 0).unwrap();
    assert_eq!(selection.name, "z22");
    assert_eq!(selection.element, 2);
    assert_eq!(config.select("m01", "1", 2).unwrap().name, "z01");
    let mut formation = [None; 11];
    formation[0] = Some(3);
    formation[5] = Some(1);
    let world = CoreEntity::create("world-player".into(), true);
    world
        .transform()
        .borrow_mut()
        .set_position(&Vec3::new(20., 30., 40.));
    let (mut arena, mut entry) =
        BattleArena::load_ordinary_entry(&assets, &config, selection, &formation, 4. / 3.).unwrap();
    assert!(!arena.scene.is_active());
    let invalid = CoreEntity::create("invalid-rest".into(), false);
    invalid
        .transform()
        .borrow_mut()
        .set_position(&Vec3::new(12., 34., 56.));
    let mesh = crosscom::ComRc::from_object(AnimatedMeshComponent::new(
        invalid.clone(),
        Rc::new(UnusedFactory),
    ));
    let controller = crosscom::ComRc::<crate::openpal3::comdef::IRoleController>::from_object(
        super::RoleController::new_from_idle_animation(
            invalid.clone(),
            assets.clone(),
            "test",
            "z04",
            mesh,
        ),
    );
    invalid.add_component(
        crate::openpal3::comdef::IRoleController::uuid(),
        controller.query_interface::<IComponent>().unwrap(),
    );
    assert!(arena.add_actor(0, invalid.clone()).is_err());
    assert!(arena.actor(0).is_none());
    assert_eq!(arena.scene.root_entities().len(), 1);
    assert!(!controller.inner::<super::RoleController>().is_active());
    assert!(controller.inner::<super::RoleController>().auto_play_idle());
    let position = invalid.transform().borrow().position();
    assert_eq!((position.x, position.y, position.z), (12., 34., 56.));
    for (slot, model, idle) in [(0, "101", "c01"), (5, "B06", "z1")] {
        let actor = super::create_mv3_entity(
            assets.clone(),
            model,
            idle,
            format!("battle-actor-{slot}"),
            true,
        )
        .unwrap();
        super::RoleController::get_role_controller(actor.clone())
            .unwrap()
            .inner::<super::RoleController>()
            .set_active(true);
        arena.add_actor(slot, actor).unwrap();
    }
    arena.scene.load();
    assert!(
        !entry
            .update_camera(&mut arena.scene.camera_mut(), 0.)
            .unwrap()
    );
    let before = arena.scene.camera().transform().position();
    assert!(
        entry
            .update_camera(&mut arena.scene.camera_mut(), 0.8)
            .unwrap()
    );
    let after = arena.scene.camera().transform().position();
    assert!((after.z - before.z).abs() > 100.);
    assert_eq!(arena.scene.root_entities().len(), 3);
    let ground = &arena.scene.root_entities()[0];
    assert!(
        !ground
            .get_rendering_component()
            .unwrap()
            .render_objects()
            .is_empty()
    );
    for slot in [0, 5] {
        let actor = arena.actor(slot).unwrap();
        let position = actor.transform().borrow().position();
        let rest = arena.rest_positions[slot].unwrap();
        assert_eq!(
            (position.x, position.y, position.z),
            (rest.x, rest.y, rest.z)
        );
        assert!(arena.add_actor(slot, actor).is_err());
    }
    let position = world.transform().borrow().position();
    assert_eq!((position.x, position.y, position.z), (20., 30., 40.));
    arena.scene.unload();
}

#[test]
fn deferred_scene_loading_installs_triggers_only_when_their_work_completes() {
    let mut item = node(12, 11, u16::MAX);
    item.sce_proc_id = 500;
    let scene = scene(vec![item]);
    let position = Vec3::new(0., 10., 0.);
    cache_player(&scene, position);
    scene.defer_loading();
    radiance::comdef::IComponentImpl::on_loading(&scene);
    assert_eq!(scene.test_item_trigger(&position), None);
    assert_eq!(scene.advance_loading(), 0.8);
    assert_eq!(scene.test_item_trigger(&position), None);
    assert_eq!(scene.advance_loading(), 0.85);
    assert_eq!(scene.test_item_trigger(&position), Some(500));
}

#[test]
#[ignore = "requires original game assets via PAL3_ASSET_PATH"]
fn shipped_treasure_mouse_search_uses_authored_order_without_claiming_or_moving_items() {
    use radiance::comdef::ISceneExt;

    let path = std::env::var("PAL3_ASSET_PATH").expect("PAL3_ASSET_PATH");
    let assets = Rc::new(AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(std::path::Path::new(&path), None)),
    ));
    let mut inactive = node(7, 24, 0);
    inactive.active = 0;
    inactive.ladder_nav_coord1.1 = 1;
    let ordinary = node(8, 24, 0);
    let mut first = node(50, 24, 0);
    first.ladder_nav_coord1 = (6201, 1);
    first.position = Vec3::new(200., 10., 0.);
    let mut near = node(2, 24, 0);
    near.ladder_nav_coord1 = (6112, 1);
    near.position = Vec3::new(20., 10., 0.);
    let nodes = vec![inactive, ordinary, first, near];
    let core = CoreScene::create();
    for node in &nodes {
        let entity = CoreEntity::create(format!("OBJECT_{}", node.index), node.active != 0);
        entity.transform().borrow_mut().set_position(&node.position);
        core.add_entity(entity);
    }
    let scene = ScnScene::new(
        core.clone(),
        &assets,
        "m01",
        "1",
        ScnFile {
            cpk_name: "m01".into(),
            scn_name: "1".into(),
            scn_base_name: "1".into(),
            scene_type: 2,
            is_night: false,
            skybox_id: 0,
            roles: vec![],
            nodes,
        },
        NavFile {
            version: 1,
            maps: vec![NavMap {
                layer_triggers: None,
                min_coord: Vec3::new(0., 0., 0.),
                max_coord: Vec3::new(240., 0., 12.),
                width: 20,
                height: 1,
                map: vec![vec![
                    NavMapPoint {
                        height: 100.,
                        distance_to_border: 0x0200
                    };
                    20
                ]],
            }],
            unknown2: vec![],
        },
    );
    let eye = Vec3::new(400., 410., 400.);
    core.camera_mut().transform_mut().set_position(&eye);
    assert!(scene.prepare_treasure_mouse());
    assert!(scene.prepare_treasure_mouse());
    let mice: Vec<_> = core
        .entities()
        .into_iter()
        .filter(|entity| entity.name() == "TREASURE_MOUSE")
        .collect();
    assert_eq!(mice.len(), 1);
    let mouse = &mice[0];
    mouse.load();
    assert!(
        mouse
            .get_component(IAnimatedMeshComponent::uuid())
            .is_some()
    );
    assert!(mouse.get_rendering_component().is_some());
    let mut saved = PersistentState::new("test".into());
    scene.snapshot_mechanisms(&mut saved);
    let before = serde_json::to_value(&saved).unwrap();
    scene.launch_treasure_mouse(Vec3::new(0., 10., 0.));
    assert_eq!(mouse.transform().borrow().position().x, 200.);
    assert_eq!(mouse.transform().borrow().position().y, 101.);
    scene.update_treasure_mouse(1.);
    assert!((core.camera().transform().position().x - 429.2893).abs() < 0.0001);
    assert_eq!(mouse.transform().borrow().position().x, 200.);
    assert!(mouse.visible());
    scene.update_treasure_mouse(3.);
    assert!(!mouse.visible());
    assert!(!scene.treasure_mouse_active());
    assert_eq!(core.camera().transform().position().x, eye.x);
    assert!(scene.take_pickup_rewards().is_empty());
    scene.snapshot_mechanisms(&mut saved);
    assert_eq!(serde_json::to_value(&saved).unwrap(), before);
    mouse.unload();
}

#[test]
fn mouse_search_handles_empty_scenes_and_missing_target_navigation() {
    let empty = scene(vec![node(7, 24, 0)]);
    assert!(empty.prepare_treasure_mouse());
    empty.launch_treasure_mouse(Vec3::new(0., 10., 0.));
    assert!(!empty.treasure_mouse_active());
    assert_eq!(empty.take_mechanism_notices(), vec!["没有找到宝物"]);
    assert!(empty.take_pickup_rewards().is_empty());
    let mut target = node(7, 24, 0);
    target.ladder_nav_coord1.1 = 1;
    target.nav_layer = 1;
    let invalid = scene(vec![target]);
    assert!(!invalid.prepare_treasure_mouse());
    invalid.launch_treasure_mouse(Vec3::new(0., 10., 0.));
    assert!(!invalid.treasure_mouse_active());
    assert!(invalid.take_mechanism_notices().is_empty());
}

#[test]
#[ignore = "requires original game assets via PAL3_ASSET_PATH"]
fn shipped_bee_loads_its_actor_and_flies_to_centered_masked_nav_coordinates() {
    use crate::openpal3::comdef::IScnSceneComponent;
    use radiance::comdef::ISceneExt;

    let path = std::env::var("PAL3_ASSET_PATH").expect("PAL3_ASSET_PATH");
    let assets = Rc::new(AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(std::path::Path::new(&path), None)),
    ));
    let core = assets.load_scn("m01", "1");
    let component = core
        .get_component(IScnSceneComponent::uuid())
        .unwrap()
        .query_interface::<IScnSceneComponent>()
        .unwrap();
    let scene = component.inner::<ScnScene>();
    assert!(scene.prepare_bee());
    assert!(scene.prepare_bee());
    let bees: Vec<_> = core
        .entities()
        .into_iter()
        .filter(|e| e.name() == "GUIDE_BEE")
        .collect();
    assert_eq!(bees.len(), 1);
    let bee = &bees[0];
    bee.load();
    assert!(bee.get_component(IAnimatedMeshComponent::uuid()).is_some());
    assert!(bee.get_rendering_component().is_some());
    assert!(!bee.visible());
    let leader = CoreEntity::create("ROLE_0".into(), true);
    let origin = Vec3::new(500., 10., -1100.);
    leader.transform().borrow_mut().set_position(&origin);
    assert!(!scene.launch_bee(origin, 3, 3, 5));
    assert!(scene.launch_bee(origin, 2, 3, 5));
    assert_eq!(bee.transform().borrow().position().x, origin.x);
    scene.update_mechanisms(1000.);
    let position = bee.transform().borrow().position();
    let min = scene.nav_min_coord(0);
    assert_eq!(position.x, min.x + 42.);
    assert_eq!(position.z, min.z + 66.);
    assert_eq!(
        position.y,
        scene.nav().get(0, 3, 5).map_or(0., |p| p.height) + 80.
    );
    assert!(bee.visible());
    assert_eq!(
        Vec3::sub(&leader.transform().borrow().position(), &origin).norm2(),
        0.
    );
    scene.update_mechanisms(0.001);
    assert!(!bee.visible());
    bee.update(0.1);
    assert!(!bee.visible());
    assert!(scene.launch_bee(origin, 2, -1, -1));
    scene.update_mechanisms(1000.);
    let position = bee.transform().borrow().position();
    assert_eq!(position.x, min.x - 6.);
    assert_eq!(position.z, min.z - 6.);
    assert_eq!(position.y, 80.);
    let reloaded = assets.load_scn("m01", "1");
    let reloaded = reloaded.get_component(IScnSceneComponent::uuid()).unwrap();
    assert!(reloaded.inner::<ScnScene>().prepare_bee());
    bee.unload();
}

#[test]
#[ignore = "requires original game assets via PAL3_ASSET_PATH"]
fn shipped_item_previews_load_variant_textures_and_reject_missing_assets() {
    use crate::openpal3::loaders::pol::create_menu_preview;
    let path = std::env::var("PAL3_ASSET_PATH").expect("PAL3_ASSET_PATH");
    let assets = AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(std::path::Path::new(&path), None)),
    );
    let mut variants = vec![];
    for (model, image) in [("MB", "6"), ("MB", "7"), ("PE", "2"), ("WXA", "4")] {
        let folder = format!("/basedata/basedata/Item/{model}");
        let texture = format!("{folder}/{model}{image}.tga");
        let entity = create_menu_preview(
            &assets.component_factory(),
            assets.texture_source(),
            &format!("{folder}/{model}.pol"),
            Some(&texture),
        )
        .unwrap();
        let component = entity
            .get_component(IStaticMeshComponent::uuid())
            .unwrap()
            .query_interface::<IStaticMeshComponent>()
            .unwrap();
        let geometries = component.inner::<StaticMeshComponent>().get_geometries();
        assert!(!geometries.is_empty());
        for geometry in &*geometries {
            assert!(!geometry.indices.is_empty());
            assert_eq!(
                geometry.material.textures()[0].name(),
                format!("{folder}/{model}{image}.dds")
            );
        }
        variants.push(
            geometries[0].material.textures()[0]
                .with_image(|image| image.expect("shipped texture decodes").as_raw().clone()),
        );
        drop(geometries);
        entity.load();
        entity.unload();
        assert!(entity.get_component(IStaticMeshComponent::uuid()).is_none());
    }
    assert_ne!(variants[0], variants[1]);
    assert!(
        create_menu_preview(
            &assets.component_factory(),
            assets.texture_source(),
            "/missing.pol",
            Some("/missing.tga")
        )
        .is_err()
    );
    assert!(
        create_menu_preview(
            &assets.component_factory(),
            assets.texture_source(),
            "/basedata/basedata/Item/MB/MB.pol",
            Some("/missing.tga")
        )
        .is_err()
    );
    for model in ["Lineup/wl.pol", "SWORD/Data/Sword.pol"] {
        let entity = create_menu_preview(
            &assets.component_factory(),
            assets.texture_source(),
            &format!("/basedata/basedata/ui/GameMainUI/{model}"),
            None,
        )
        .unwrap();
        let component = entity.get_component(IStaticMeshComponent::uuid()).unwrap();
        let geometries = component.inner::<StaticMeshComponent>().get_geometries();
        assert!(!geometries.is_empty());
        for geometry in geometries.iter() {
            assert!(!geometry.indices.is_empty());
            assert!(
                geometry.material.textures()[0].with_image(|i| i.is_some()),
                "native UI model materials must load their own shipped textures"
            );
        }
    }
}

#[test]
#[ignore = "requires original game assets via PAL3_ASSET_PATH"]
fn shipped_cvd_loops_switches_and_bridge_deform_and_restore_both_render_passes() {
    fn bounds(entity: &crosscom::ComRc<radiance::comdef::IEntity>) -> Vec<([f32; 3], [f32; 3])> {
        let mut result = vec![];
        if let Some(component) = entity.get_rendering_component() {
            result.extend(
                component
                    .render_objects()
                    .iter()
                    .filter_map(|object| object.as_dyn().local_aabb()),
            );
        }
        for child in entity.children() {
            result.extend(bounds(&child));
        }
        result
    }

    let path = std::env::var("PAL3_ASSET_PATH").expect("PAL3_ASSET_PATH");
    let vfs = Rc::new(packfs::init_virtual_fs(std::path::Path::new(&path), None));
    let assets = AssetManager::new(Rc::new(UnusedFactory), vfs.clone());
    for model in ["wz05.cvd", "wz06.cvd", "_e.cvd"] {
        let load = || {
            if model.starts_with('_') {
                assets.load_scn_cvd("m01", "1", model, false, 1)
            } else {
                assets.load_object_item_cvd(model, 1, true)
            }
            .unwrap()
        };
        let entity = load();
        if model == "wz06.cvd" {
            super::cvd_entity::configure_scene_playback(&entity, 29, 0);
        }
        entity.load();
        let duration = super::cvd_entity::animation_duration(&entity);
        assert!(duration > 0., "{model}");
        let initial = bounds(&entity);
        assert!(!initial.is_empty());
        entity.update(duration * 0.25);
        assert_eq!(bounds(&entity), initial, "{model} stays externally owned");
        if !model.starts_with('_') {
            assert_eq!(initial.len(), 6, "three materials, each with two passes");
            for pair in initial.chunks_exact(2) {
                assert_eq!(pair[0], pair[1]);
            }
        }
        super::cvd_entity::set_animation_time(&entity, duration * 0.25);
        assert_ne!(
            bounds(&entity),
            initial,
            "{model} must deform, not just move nodes"
        );
        super::cvd_entity::set_animation_time(&entity, duration);
        let final_pose = bounds(&entity);
        entity.update(duration * 0.5);
        assert_eq!(
            bounds(&entity),
            final_pose,
            "{model} keeps its completed pose"
        );
        super::cvd_entity::set_animation_time(&entity, duration + 1.);
        assert_eq!(bounds(&entity), final_pose, "{model} must clamp at the end");
        let restored = load();
        super::cvd_entity::configure_scene_playback(&restored, 0, 0);
        super::cvd_entity::set_animation_time(&restored, duration);
        restored.load();
        restored.update(duration * 0.5);
        assert_eq!(
            bounds(&restored),
            final_pose,
            "{model} restores before loading"
        );
        entity.unload();
        restored.unload();
    }

    // Q01/b node 42 is a native type-17 ambient model with mode 0.
    for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
        let assets = Rc::new(AssetManager::new_for_game(
            Rc::new(UnusedFactory),
            vfs.clone(),
            game,
        ));
        let mut fixture = node(42, 17, u16::MAX);
        fixture.name = "_bn03a.cvd".into();
        fixture.ladder_nav_coord1.1 = 0;
        let scene = ScnScene::new(
            CoreScene::create(),
            &assets,
            "q01",
            "b",
            ScnFile {
                cpk_name: "q01".into(),
                scn_name: "b".into(),
                scn_base_name: "b".into(),
                scene_type: 0,
                is_night: false,
                skybox_id: 0,
                roles: vec![],
                nodes: vec![fixture],
            },
            NavFile {
                version: 1,
                maps: vec![],
                unknown2: vec![],
            },
        );
        scene.load_objects_for_test();
        let idle = scene.get_root_object(42).unwrap();
        idle.load();
        let initial = bounds(&idle);
        assert!(!initial.is_empty());
        let duration = super::cvd_entity::animation_duration(&idle);
        idle.update(duration * 0.25);
        let animated = bounds(&idle);
        assert_ne!(
            animated, initial,
            "both games' scene loading enables ambient mesh playback"
        );
        super::cvd_entity::set_animation_time(&idle, duration * 0.25);
        idle.update(duration * 0.5);
        assert_eq!(
            bounds(&idle),
            animated,
            "explicit ownership stops ambient playback"
        );
        idle.unload();
    }
}

#[test]
#[ignore = "requires original game assets via PAL3_ASSET_PATH"]
fn shipped_sluice_object_moves_relocate_its_footprint_but_restore_only_its_pose() {
    use crate::openpal3::comdef::IScnSceneComponent;
    let path = std::env::var("PAL3_ASSET_PATH").expect("PAL3_ASSET_PATH");
    let assets = Rc::new(AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(std::path::Path::new(&path), None)),
    ));
    let load = || {
        let root = assets.load_scn("m01", "1");
        let component = root.get_component(IScnSceneComponent::uuid()).unwrap();
        component.on_loading();
        (
            root,
            component.query_interface::<IScnSceneComponent>().unwrap(),
        )
    };
    let (_root, component) = load();
    let scene = component.inner::<ScnScene>();
    let entity = scene.get_root_object(22).unwrap();
    let scn = crate::openpal3::loaders::scn_loader::scn_load_from_file(
        assets.vfs(),
        "/scene/m01/1.scn",
        crate::GameType::PAL3,
    );
    let slot = scn.nodes.iter().position(|node| node.index == 22).unwrap();
    let footprint = |scene: &ScnScene| {
        scene
            .script_mutable_navigation()
            .unwrap()
            .object(slot)
            .unwrap()
            .footprint
            .clone()
            .unwrap()
    };
    let owned_cells = |scene: &ScnScene, bounds: [i32; 4]| {
        let nav = scene.script_mutable_navigation().unwrap();
        let grid = nav.grid(nav.object(slot).unwrap().layer).unwrap();
        let [x1, z1, x2, z2] = bounds;
        (z1..=z2)
            .flat_map(|z| (x1..=x2).map(move |x| (x, z)))
            .filter(|&cell| grid.object_at(cell) == Some(slot as u8))
            .collect::<Vec<_>>()
    };
    let assert_z = |z: f32| assert!((entity.transform().borrow().position().z - z).abs() < 0.001);
    assert!(
        scene
            .script_mutable_navigation()
            .unwrap()
            .object(slot)
            .unwrap()
            .footprint
            .is_none()
    );
    scene
        .move_script_object(22, Vec3::new(0., 0., -70.), 1.5)
        .unwrap();
    let initial = footprint(scene);
    assert!(owned_cells(scene, initial.bounds).is_empty());
    scene.update_mechanisms(0.75);
    assert_z(492.02795);
    assert!(owned_cells(scene, initial.bounds).is_empty());
    scene.update_mechanisms(0.75);
    assert_z(457.02795);
    let first = footprint(scene);
    assert_ne!(initial, first);
    assert!(!owned_cells(scene, first.bounds).is_empty());

    scene
        .move_script_object(22, Vec3::new(0., 0., 150.), 0.01)
        .unwrap();
    assert!(owned_cells(scene, first.bounds).is_empty());
    scene.update_mechanisms(0.02);
    scene.update_mechanisms(0.1);
    assert_z(607.02795);
    let settled = footprint(scene);
    let cells = owned_cells(scene, settled.bounds);
    assert!(!cells.is_empty());

    let mut saved = PersistentState::new("OpenPAL3".into());
    scene.snapshot_mechanisms(&mut saved);
    let saved = serde_json::from_slice(&serde_json::to_vec(&saved).unwrap()).unwrap();
    let (_restored_root, restored_component) = load();
    let restored = restored_component.inner::<ScnScene>();
    restored.restore_mechanisms(&saved);
    restored.update_mechanisms(0.1);
    assert!(
        (restored
            .get_root_object(22)
            .unwrap()
            .transform()
            .borrow()
            .position()
            .z
            - 607.02795)
            .abs()
            < 0.001
    );
    // Kind 31 has no initial footprint, and the final native pose restore does not rasterize it.
    assert!(owned_cells(restored, settled.bounds).is_empty());
}

#[test]
#[ignore = "requires original game assets via PAL3A_ASSET_PATH"]
fn shipped_pal3a_floor_switch_cuts_away_and_releases_control() {
    use crate::{
        GameType::PAL3A,
        openpal3::{comdef::IScnSceneComponent, scene::RoleController},
    };

    let path = std::env::var("PAL3A_ASSET_PATH").unwrap();
    let assets = Rc::new(AssetManager::new_for_game(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(std::path::Path::new(&path), None)),
        PAL3A,
    ));
    let root = assets.load_scn("m21", "1");
    let component = root.get_component(IScnSceneComponent::uuid()).unwrap();
    component.on_loading();
    let component = component.query_interface::<IScnSceneComponent>().unwrap();
    let scene = component.inner::<ScnScene>();
    let switch = scene.get_root_object(3).unwrap();
    let floor = scene.get_root_object(17).unwrap();
    let center = switch.transform().borrow().position();
    let start = floor.transform().borrow().position();
    let player = scene.get_role_entity(0).unwrap();
    let controller = RoleController::get_role_controller(player.clone()).unwrap();
    controller.inner::<RoleController>().set_active(true);
    player.load();
    let position = Vec3::new(center.x + 12., center.y, center.z);
    controller
        .inner::<RoleController>()
        .place_script_position(position);
    scene.set_mechanism_player(Some((player.clone(), 0)));
    scene.update_locked_camera(position, 1. / 60.);
    let eye = || root.camera().transform().position();
    let initial_eye = eye();
    assert!(!scene.mechanism_input_locked());
    assert_eq!(scene.interact_world(0, &position, 0), Some(None));
    assert!(scene.mechanism_input_locked());

    let mut dispatched = None;
    let mut released = None;
    let mut cutaway = false;
    for frame in 1..=600 {
        scene.update_mechanisms(1. / 60.);
        player.update(1. / 60.);
        let role_position = player.transform().borrow().position();
        scene.update_locked_camera(role_position, 1. / 60.);
        cutaway |= eye().x - initial_eye.x > 800.;
        let y = floor.transform().borrow().position().y;
        if y > start.y {
            dispatched.get_or_insert(frame);
        }
        if !scene.mechanism_input_locked() {
            released.get_or_insert(frame);
        }
    }
    assert!(cutaway);
    let delay = released.unwrap() - dispatched.unwrap();
    assert!((88..=92).contains(&delay), "release delay: {delay} frames");
    assert!((eye().x - initial_eye.x).abs() < 100.);
    assert!((floor.transform().borrow().position().y - start.y - 60.).abs() < 0.001);
    assert_ne!(scene.switch_state(3), 0);
    assert_eq!(scene.interact_world(0, &position, 0), None);
}

#[test]
#[ignore = "requires original game assets via PAL3A_ASSET_PATH"]
fn shipped_pal3a_collapse_trigger_dispatches_its_floor_chain_once() {
    use crate::{GameType::PAL3A, openpal3::comdef::IScnSceneComponent};

    let path = std::env::var("PAL3A_ASSET_PATH").unwrap();
    let assets = Rc::new(AssetManager::new_for_game(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(std::path::Path::new(&path), None)),
        PAL3A,
    ));
    let root = assets.load_scn("m06", "2");
    let component = root.get_component(IScnSceneComponent::uuid()).unwrap();
    component.on_loading();
    let component = component.query_interface::<IScnSceneComponent>().unwrap();
    let scene = component.inner::<ScnScene>();
    let contact = (150, 335);
    {
        let nav = scene.script_mutable_navigation().unwrap();
        assert_eq!(nav.grid(0).unwrap().object_at(contact), Some(10));
    }
    let mut position = scene.nav().role_grid_position(0, contact).unwrap();
    position.y += 1.;
    bind_player_for_game(scene, position, 0, false, PAL3A);
    let height = |id| {
        scene
            .get_root_object(id)
            .unwrap()
            .transform()
            .borrow()
            .position()
            .y
    };
    let first = height(1);
    let second = height(2);
    assert_eq!(scene.update_mechanisms(0.1), vec![1309]);
    assert!(height(1) < first);
    assert_eq!(height(2), second);
    assert_eq!(scene.poll_nav_trigger(0, &position), None);
    for _ in 0..14 {
        assert!(scene.update_mechanisms(0.1).is_empty());
    }
    assert!(height(2) < second);
    let mut saved = PersistentState::new("OpenPAL3A".into());
    scene.snapshot_mechanisms(&mut saved);
    assert_eq!(
        saved.mechanism_states("m06", "2").unwrap()[&11].remaining,
        0
    );
}

#[test]
#[ignore = "requires original game assets via PAL3A_ASSET_PATH"]
fn shipped_pal3a_moving_floor_updates_live_height_and_restores() {
    use crate::{GameType::PAL3A, openpal3::comdef::IScnSceneComponent};

    let path = std::env::var("PAL3A_ASSET_PATH").unwrap();
    let assets = Rc::new(AssetManager::new_for_game(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(std::path::Path::new(&path), None)),
        PAL3A,
    ));
    let load = |name, sub_name| {
        let root = assets.load_scn(name, sub_name);
        let component = root.get_component(IScnSceneComponent::uuid()).unwrap();
        component.on_loading();
        let scene = component.query_interface::<IScnSceneComponent>().unwrap();
        (root, scene)
    };
    let (_root, component) = load("m21", "1");
    let scene = component.inner::<ScnScene>();
    let model = scene.get_root_object(17).unwrap();
    let start = model.transform().borrow().position();
    let (x, z) = {
        let nav = scene.script_mutable_navigation().unwrap();
        let grid = nav.grid(0).unwrap();
        let [x0, z0, x1, z1] = nav.object(16).unwrap().footprint.as_ref().unwrap().bounds;
        (z0..=z1)
            .flat_map(|z| (x0..=x1).map(move |x| (x, z)))
            .find(|&(x, z)| {
                grid.object_at((x, z)) == Some(16)
                    && nav.cell(0, x, z).is_some_and(|cell| cell.walkable)
            })
            .expect("authored floor covers walkable terrain")
    };
    let ground = scene.nav().role_grid_position(0, (x, z)).unwrap();
    let step = |scene: &ScnScene, y| {
        scene.player_movement_target(
            0,
            Vec3::new(ground.x, y, ground.z),
            Vec3::new(1., 0., 0.),
            0.01,
            Some(100.),
            false,
            None,
        )
    };
    scene.trigger_mechanism(17);
    for _ in 0..8 {
        scene.update_mechanisms(0.125);
    }
    let mid = start.y + 20.;
    assert!((model.transform().borrow().position().y - mid).abs() < 0.001);
    assert!((scene.nav().role_ground_height(0, &ground) - mid).abs() < 0.001);
    let mut active_save = PersistentState::new("OpenPAL3A".into());
    scene.snapshot_mechanisms(&mut active_save);
    let active_save = serde_json::from_slice(&serde_json::to_vec(&active_save).unwrap()).unwrap();
    let (_active_root, active_component) = load("m21", "1");
    let restored_active = active_component.inner::<ScnScene>();
    restored_active.restore_mechanisms(&active_save);
    restored_active.update_mechanisms(4.);
    assert!((restored_active.nav().role_ground_height(0, &ground) - mid).abs() < 0.001);
    restored_active.trigger_mechanism(17);
    restored_active.update_mechanisms(4.);
    assert!((restored_active.nav().role_ground_height(0, &ground) - mid).abs() < 0.001);
    let mut resaved = PersistentState::new("OpenPAL3A".into());
    restored_active.snapshot_mechanisms(&mut resaved);
    let floor = &resaved.mechanism_states("m21", "1").unwrap()[&17];
    assert_eq!(floor.remaining, 1);
    assert_eq!(floor.moving_floor.as_ref().unwrap().phase, 1);
    for _ in 0..16 {
        scene.update_mechanisms(0.125);
    }
    let top = model.transform().borrow().position().y;
    assert!((top - (start.y + 60.)).abs() < 0.001);
    assert!((step(scene, top + 25.).unwrap().y - (top + 1.)).abs() < 0.001);
    assert!(step(scene, top + 25.125).is_none());
    scene.trigger_mechanism(17);
    scene.update_mechanisms(1.);
    assert_eq!(model.transform().borrow().position().y, top);

    let mut saved = PersistentState::new("OpenPAL3A".into());
    scene.snapshot_mechanisms(&mut saved);
    let saved = serde_json::from_slice(&serde_json::to_vec(&saved).unwrap()).unwrap();
    let (_root, component) = load("m21", "1");
    let restored = component.inner::<ScnScene>();
    restored.restore_mechanisms(&saved);
    assert!((step(restored, top).unwrap().y - (top + 1.)).abs() < 0.001);
    assert!(step(restored, top + 25.125).is_none());
    restored.set_mechanism_active(17, false);
    assert!((restored.nav().role_ground_height(0, &ground) - ground.y).abs() < 0.001);
    restored.set_mechanism_active(17, true);
    assert!((restored.nav().role_ground_height(0, &ground) - top).abs() < 0.001);

    let (_root, component) = load("m17", "4");
    let scene = component.inner::<ScnScene>();
    let height = |id| {
        scene
            .get_root_object(id)
            .unwrap()
            .transform()
            .borrow()
            .position()
            .y
    };
    let start = [height(6), height(7), height(8)];
    let passable = || {
        scene
            .script_mutable_navigation()
            .unwrap()
            .object(7)
            .unwrap()
            .predicate
            .pass_state
    };
    assert!(!passable());
    scene.trigger_mechanism(6);
    for _ in 0..4 {
        scene.update_mechanisms(0.25);
    }
    assert!(start[0] - 30. < height(6) && height(6) < start[0]);
    assert!(height(7) < start[1] && height(8) < start[2]);
    assert!(!passable());
    for _ in 0..12 {
        scene.update_mechanisms(0.25);
    }
    for (id, y) in (6..=8).zip(start) {
        assert!((height(id) - (y - 30.)).abs() < 0.001);
    }
    assert!(passable());

    let mut saved = PersistentState::new("OpenPAL3A".into());
    scene.snapshot_mechanisms(&mut saved);
    let (_root, component) = load("m17", "4");
    let restored = component.inner::<ScnScene>();
    restored.restore_mechanisms(&saved);
    let restored_floor = restored.get_root_object(8).unwrap();
    assert!((restored_floor.transform().borrow().position().y - (start[2] - 30.)).abs() < 0.001);
    assert!(
        !restored
            .script_mutable_navigation()
            .unwrap()
            .object(7)
            .unwrap()
            .predicate
            .pass_state
    );

    let (_root, component) = load("m17", "2");
    let scene = component.inner::<ScnScene>();
    let nav = scene.script_mutable_navigation().unwrap();
    let slot = 24;
    let platform = nav.object(slot).unwrap();
    let footprint = platform.footprint.as_ref().unwrap();
    let [x0, z0, x1, z1] = footprint.bounds;
    let grid = nav.grid(0).unwrap();
    assert_eq!(footprint.bounds, [122, 207, 148, 233]);
    for cell in [(x0, z0), (x1, z0), (x0, z1), (x1, z1)] {
        assert_eq!(grid.object_at(cell), Some(slot as u8), "{cell:?}");
    }
}

#[test]
#[ignore = "requires original game assets via PAL3A_ASSET_PATH"]
fn shipped_pal3a_m14_role_can_load_its_held_cutscene_action() {
    use crate::{
        GameType::PAL3A,
        openpal3::{comdef::IScnSceneComponent, scene::RoleController},
    };

    let assets = Rc::new(AssetManager::new_for_game(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3A_ASSET_PATH").unwrap(),
            None,
        )),
        PAL3A,
    ));
    let root = assets.load_scn("m14", "2");
    let component = root.get_component(IScnSceneComponent::uuid()).unwrap();
    component.on_loading();
    let scene = component.query_interface::<IScnSceneComponent>().unwrap();
    let entity = scene.inner::<ScnScene>().get_role_entity(1).unwrap();
    let controller = RoleController::get_role_controller(entity).unwrap();
    let role = controller.inner::<RoleController>();
    role.play_script_action("j26", -2);
    assert_eq!(role.active_animation_name(), "j26");
}

#[test]
#[ignore = "requires original game assets via PAL3A_ASSET_PATH"]
fn shipped_pal3a_water_platform_moves_and_toggles_its_idle_phase() {
    use crate::openpal3::comdef::IScnSceneComponent;
    use crate::openpal3::loaders::scn_loader::scn_load_from_file;
    use radiance::comdef::IEntity;
    let path = std::env::var("PAL3A_ASSET_PATH").expect("PAL3A_ASSET_PATH");
    let assets = Rc::new(AssetManager::new_for_game(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(std::path::Path::new(&path), None)),
        crate::GameType::PAL3A,
    ));
    let scn = scn_load_from_file(
        assets.vfs(),
        "/scene/scn/Scn/m07/m07_1.scn",
        crate::GameType::PAL3A,
    );
    for (plate, selector) in [(4, 3), (11, 8), (13, 12), (17, 16)] {
        let plate = scn.nodes.iter().find(|node| node.index == plate).unwrap();
        assert_eq!((plate.node_type, plate.linked_object_id), (33, selector));
    }
    let load = || {
        let root = assets.load_scn("m07", "1");
        let component = root.get_component(IScnSceneComponent::uuid()).unwrap();
        component.on_loading();
        (
            root,
            component.query_interface::<IScnSceneComponent>().unwrap(),
        )
    };
    let (_root, component) = load();
    let scene = component.inner::<ScnScene>();
    let entity = scene.get_root_object(6).unwrap();
    let initial = entity.transform().borrow().position();
    let offset = Vec3::new(625., 0., 8.3);
    let expected = Vec3::add(&initial, &offset);
    let assert_position = |entity: &crosscom::ComRc<IEntity>, expected: Vec3| {
        assert!(Vec3::sub(&entity.transform().borrow().position(), &expected).norm() < 0.001);
    };
    let passable = || {
        scene
            .script_mutable_navigation()
            .unwrap()
            .object(5)
            .unwrap()
            .predicate
            .pass_state
    };
    let footprint_cell = || {
        let nav = scene.script_mutable_navigation().unwrap();
        let [x1, z1, x2, z2] = nav.object(5).unwrap().footprint.as_ref().unwrap().bounds;
        ((x1 + x2) / 2, (z1 + z2) / 2)
    };
    let owner = |cell| {
        scene
            .script_mutable_navigation()
            .unwrap()
            .grid(0)
            .unwrap()
            .object_at(cell)
    };
    let original_cell = footprint_cell();
    assert_eq!(scene.node_wait_state(6).unwrap().state, 0);
    assert!(!passable());
    assert_eq!(owner(original_cell), Some(5));
    scene.move_script_object(6, offset, 2.).unwrap();
    assert_eq!(scene.node_wait_state(6).unwrap().state, 2);
    assert!(passable());
    assert_ne!(owner(original_cell), Some(5));
    scene.update_mechanisms(1.);
    assert_position(
        &entity,
        Vec3::add(&initial, &Vec3::scalar_mul(0.5, &offset)),
    );
    scene.update_mechanisms(1.);
    scene.update_mechanisms(0.1);
    assert_position(&entity, expected);
    assert_eq!(owner(footprint_cell()), Some(5));
    assert_ne!(owner(original_cell), Some(5));

    let mut saved = PersistentState::new("OpenPAL3A".into());
    scene.snapshot_mechanisms(&mut saved);
    let (_restored_root, restored_component) = load();
    let restored = restored_component.inner::<ScnScene>();
    restored.restore_mechanisms(&saved);
    restored.update_mechanisms(0.1);
    assert_position(&restored.get_root_object(6).unwrap(), expected);
    assert_eq!(restored.node_wait_state(6).unwrap().state, 2);

    scene
        .move_script_object(6, Vec3::scalar_mul(-1., &offset), 2.)
        .unwrap();
    assert_eq!(scene.node_wait_state(6).unwrap().state, 0);
    assert!(
        passable(),
        "both phase transitions set the native pass byte"
    );
    scene.update_mechanisms(2.);
    assert_position(&entity, initial);
}

#[test]
#[ignore = "requires original game assets via PAL3A_ASSET_PATH"]
fn shipped_pal3a_water_plate_reaches_its_bound_procedure_from_contact() {
    use crate::GameType::PAL3A;
    use crate::openpal3::comdef::IScnSceneComponent;

    let path = std::env::var("PAL3A_ASSET_PATH").expect("PAL3A_ASSET_PATH");
    let assets = Rc::new(AssetManager::new_for_game(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(std::path::Path::new(&path), None)),
        PAL3A,
    ));
    let load = || {
        let root = assets.load_scn("m07", "1");
        let component = root.get_component(IScnSceneComponent::uuid()).unwrap();
        component.on_loading();
        (
            root,
            component.query_interface::<IScnSceneComponent>().unwrap(),
        )
    };
    let (_root, component) = load();
    let scene = component.inner::<ScnScene>();
    let mut settled = vec![];
    let tick = |dt| scene.update_mechanisms(dt);
    for (plate, selector, proc_id) in [(4, 3, 1301), (11, 8, 1302), (13, 12, 1303), (17, 16, 1304)]
    {
        let plate_entity = scene.get_root_object(plate).unwrap();
        let selector_entity = scene.get_root_object(selector).unwrap();
        let plate_start = plate_entity.transform().borrow().position();
        let selector_start = selector_entity.transform().borrow().position();
        let selector_slot = match selector {
            3 => 2,
            8 => 6,
            12 => 10,
            16 => 14,
            _ => unreachable!(),
        };
        let footprint_cell = {
            let nav = scene.script_mutable_navigation().unwrap();
            let [x1, z1, x2, z2] = nav
                .object(selector_slot)
                .unwrap()
                .footprint
                .as_ref()
                .unwrap()
                .bounds;
            ((x1 + x2) / 2, (z1 + z2) / 2)
        };
        let owner = || {
            scene
                .script_mutable_navigation()
                .unwrap()
                .grid(0)
                .unwrap()
                .object_at(footprint_cell)
        };
        assert_eq!(owner(), Some(selector_slot as u8));
        if plate == 4 {
            let start = scene.nav().role_grid_position(0, (35, 146)).unwrap();
            let mut position = Vec3::new(start.x, start.y + 1., start.z);
            let nav = scene.script_mutable_navigation().unwrap();
            assert_eq!(nav.grid(0).unwrap().object_at((35, 146)), Some(2));
            assert!(
                nav.cell(0, 35, 146).unwrap().walkable,
                "the selector must not block the authored approach"
            );
            drop(nav);
            bind_player_for_game(scene, position, 0, false, PAL3A);
            let leader = scene.get_role_entity(0).unwrap();
            for _ in 0..5 {
                position = scene
                    .player_movement_target(
                        0,
                        position,
                        Vec3::new(-1., 0., 0.),
                        0.05,
                        Some(100.),
                        false,
                        None,
                    )
                    .expect("the leader can walk from the selector onto the plate");
                leader.transform().borrow_mut().set_position(&position);
            }
        } else {
            scene
                .get_role_entity(0)
                .unwrap()
                .transform()
                .borrow_mut()
                .set_position(&plate_start);
        }

        assert!(tick(0.1).is_empty());
        assert!(scene.mechanism_input_locked());
        assert!(tick(1.).is_empty());
        assert!(
            (plate_entity.transform().borrow().position().y - (plate_start.y - 2.5)).abs() < 0.001
        );
        assert!(
            tick(1.).is_empty(),
            "settling the plate starts only the selector"
        );
        assert_ne!(owner(), Some(selector_slot as u8));
        assert!(tick(0.2).is_empty());
        assert!(
            (selector_entity.transform().borrow().position().z - (selector_start.z + 3.)).abs()
                < 0.001
        );
        assert!(tick(0.3).is_empty());
        assert!(scene.mechanism_input_locked());
        assert_eq!(tick(0.1), [proc_id]);
        assert_eq!(owner(), Some(selector_slot as u8));
        assert!(!scene.mechanism_input_locked());
        let plate_end = plate_entity.transform().borrow().position();
        let selector_end = selector_entity.transform().borrow().position();
        assert!((plate_end.y - (plate_start.y - 5.)).abs() < 0.001);
        assert!((selector_end.z - (selector_start.z + 7.)).abs() < 0.001);
        let rider = scene
            .get_role_entity(0)
            .unwrap()
            .transform()
            .borrow()
            .position();
        assert!((rider.y - (plate_end.y + 24.)).abs() < 0.001);
        settled.extend([(plate, plate_end), (selector, selector_end)]);
    }

    let mut saved = PersistentState::new("OpenPAL3A".into());
    scene.snapshot_mechanisms(&mut saved);
    let saved = serde_json::from_slice(&serde_json::to_vec(&saved).unwrap()).unwrap();
    let (_root, component) = load();
    let restored = component.inner::<ScnScene>();
    restored.restore_mechanisms(&saved);
    for (id, position) in settled {
        let pose = restored
            .get_root_object(id)
            .unwrap()
            .transform()
            .borrow()
            .position();
        assert!(Vec3::sub(&pose, &position).norm() < 0.001);
    }
    let plate = restored
        .get_root_object(4)
        .unwrap()
        .transform()
        .borrow()
        .position();
    bind_player_for_game(restored, plate, 0, false, PAL3A);
    assert!(restored.update_mechanisms(1.).is_empty());
    assert!(
        !restored.mechanism_input_locked(),
        "spent plates stay spent after reload"
    );
}

#[test]
#[ignore = "requires original game assets via PAL3_ASSET_PATH"]
fn shipped_chest_world_interaction_settles_and_releases_control() {
    use crate::openpal3::comdef::IScnSceneComponent;
    let path = std::env::var("PAL3_ASSET_PATH").expect("PAL3_ASSET_PATH");
    let assets = Rc::new(AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(std::path::Path::new(&path), None)),
    ));
    let root = assets.load_scn("m01", "1");
    let component = root.get_component(IScnSceneComponent::uuid()).unwrap();
    component.on_loading();
    let component = component.query_interface::<IScnSceneComponent>().unwrap();
    let scene = component.inner::<ScnScene>();
    let player = scene.get_role_entity(0).unwrap();
    let controller = super::RoleController::get_role_controller(player.clone()).unwrap();
    controller.inner::<super::RoleController>().set_active(true);
    player.load();
    let position = Vec3::new(300., 124., 60.);
    player.transform().borrow_mut().set_position(&position);
    controller
        .inner::<super::RoleController>()
        .sync_external_position(position);
    scene.set_mechanism_player(Some((player.clone(), 0)));
    {
        let nav = scene.script_mutable_navigation().unwrap();
        let gas = nav.object(21).unwrap();
        assert_eq!(gas.predicate.kind, 42);
        assert!(
            gas.footprint.is_some(),
            "the authored gas occupies navigation cells"
        );
    }
    let step = scene
        .player_movement_target(0, position, Vec3::new(0., 0., -1.), 0.05, None, false, None)
        .unwrap();
    assert_eq!(
        step.z, 50.,
        "this map must use the native 200-unit run speed"
    );
    let chest = || {
        let mut saved = PersistentState::new("OpenPAL3".into());
        scene.snapshot_mechanisms(&mut saved);
        saved.mechanism_states("m01", "1").unwrap()[&14]
            .chest
            .clone()
            .unwrap()
    };
    assert!(matches!(chest().phase, ChestPhase::Closed));
    for attempt in 0..3 {
        let position = player.transform().borrow().position();
        assert_eq!(scene.interact_world(0, &position, 0), Some(None));
        assert!(
            matches!(
                chest().phase,
                ChestPhase::Approach(_) | ChestPhase::Action { .. }
            ),
            "interaction must choose the chest: {:?}",
            chest(),
        );
        for _ in 0..600 {
            scene.update_mechanisms(1. / 60.);
            player.update(1. / 60.);
            if !scene.mechanism_input_locked() {
                break;
            }
        }
        let state = chest();
        assert!(!scene.mechanism_input_locked(), "{state:?}");
        if matches!(state.phase, ChestPhase::Opened) {
            assert_eq!(scene.take_chest_rewards(), vec![state.reward(0)]);
            scene.update_mechanisms(1.);
            assert!(scene.take_chest_rewards().is_empty());
            return;
        }
        assert_eq!(state.attempts, attempt + 1, "{state:?}");
    }
    panic!("three accepted attempts must open or break the chest");
}

#[test]
#[ignore = "requires original game assets via PAL3_ASSET_PATH"]
fn shipped_chest_uses_real_animation_duration_and_broken_model() {
    use crate::openpal3::comdef::IScnSceneComponent;
    let path = std::env::var("PAL3_ASSET_PATH").expect("PAL3_ASSET_PATH");
    let assets = Rc::new(AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(std::path::Path::new(&path), None)),
    ));
    let root = assets.load_scn("m01", "1");
    let component = root.get_component(IScnSceneComponent::uuid()).unwrap();
    component.on_loading();
    let component = component.query_interface::<IScnSceneComponent>().unwrap();
    let scene = component.inner::<ScnScene>();
    let original = scene.get_root_object(14).unwrap();
    let duration = super::cvd_entity::animation_duration(&original);
    assert!(duration > 0.);
    for attempts in [0, 3] {
        let mut saved = PersistentState::new("OpenPAL3".into());
        scene.snapshot_mechanisms(&mut saved);
        let mut states = saved.mechanism_states("m01", "1").unwrap().clone();
        let chest = states.get_mut(&14).unwrap().chest.as_mut().unwrap();
        chest.attempts = attempts;
        chest.phase = ChestPhase::Opening {
            role: 1,
            elapsed: 0.,
        };
        saved.set_mechanism_states("m01", "1", states);
        scene.restore_mechanisms(&saved);
        let entity = scene.get_root_object(14).unwrap();
        let duration = super::cvd_entity::animation_duration(&entity);
        if attempts == 3 {
            assert!(
                !std::ptr::eq(&*entity, &*original),
                "breaking must replace the actual CVD, not recolor it"
            );
            let expected = assets.load_object_item_cvd("wz20_5.cvd", 14, true).unwrap();
            assert_eq!(duration, super::cvd_entity::animation_duration(&expected));
        }
        if duration > 0. {
            scene.update_mechanisms(duration * 0.5);
            assert!(scene.take_chest_rewards().is_empty());
            assert!(scene.take_pickup_rewards().is_empty());
        }
        scene.update_mechanisms(duration * 0.5 + 0.01);
        assert_eq!(
            scene.take_pickup_rewards(),
            if attempts == 0 {
                vec![(82111, 0), (82202, 0), (84102, 0), (83102, 0), (6201, 0)]
            } else {
                vec![]
            }
        );
        assert_eq!(
            scene.take_chest_rewards(),
            vec![ChestReward {
                role: 1,
                experience: if attempts == 0 { 55 } else { 0 },
                favor: if attempts == 3 { -2 } else { 0 },
                pal3a_exp_percent: None,
            }]
        );
    }
}

#[test]
#[ignore = "requires original game assets via PAL3_ASSET_PATH"]
fn shipped_deferred_scene_loading_matches_synchronous_entities_and_finishes_once() {
    check_deferred_scene_loading(
        crate::GameType::PAL3,
        &std::env::var("PAL3_ASSET_PATH").expect("PAL3_ASSET_PATH"),
        &[("m01", "1"), ("m24", "3")],
    );
}

#[test]
#[ignore = "requires original game assets via PAL3A_ASSET_PATH"]
fn shipped_pal3a_completion_unlock_controls_q01_object() {
    use crate::openpal3::comdef::IScnSceneComponent;

    let path = std::env::var("PAL3A_ASSET_PATH").expect("PAL3A_ASSET_PATH");
    let assets = Rc::new(AssetManager::new_for_game(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(std::path::Path::new(&path), None)),
        crate::GameType::PAL3A,
    ));
    for unlocked in [false, true] {
        let root = assets.load_adventure_scn("q01", "q01", false, unlocked);
        let component = root
            .get_component(IScnSceneComponent::uuid())
            .unwrap()
            .query_interface::<IScnSceneComponent>()
            .unwrap();
        let scene = component.inner::<ScnScene>();
        scene.load_objects_for_test();
        let entity = scene.get_root_object(0xa3).expect("Q01 completion object");
        assert_eq!(entity.visible(), unlocked);
    }
}

#[test]
#[ignore = "requires original game assets via PAL3A_ASSET_PATH"]
fn shipped_pal3a_deferred_scene_loading_matches_synchronous_entities_and_finishes_once() {
    check_deferred_scene_loading(
        crate::GameType::PAL3A,
        &std::env::var("PAL3A_ASSET_PATH").expect("PAL3A_ASSET_PATH"),
        &[("m12", "1"), ("m12", "2")],
    );
}

fn check_deferred_scene_loading(game: crate::GameType, path: &str, scenes: &[(&str, &str)]) {
    use crate::openpal3::comdef::IScnSceneComponent;
    use radiance::comdef::{IScene, ISceneExt};
    let assets = Rc::new(AssetManager::new_for_game(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(std::path::Path::new(path), None)),
        game,
    ));
    let data = assets.stats_data();
    assert_eq!(
        (data.items().count(), data.magics().count()),
        if game == crate::GameType::PAL3A {
            (501, 159)
        } else {
            (408, 187)
        },
        "Each title must select its own catalog, even when both databases are present",
    );
    let entities = |root: &crosscom::ComRc<IScene>| {
        root.root_entities()
            .iter()
            .map(|entity| {
                let p = entity.transform().borrow().position();
                (
                    entity.name(),
                    entity.visible(),
                    [p.x.to_bits(), p.y.to_bits(), p.z.to_bits()],
                )
            })
            .collect::<Vec<_>>()
    };
    for &(name, block) in scenes {
        let synchronous = assets.load_scn(name, block);
        let sync_component = synchronous
            .get_component(IScnSceneComponent::uuid())
            .unwrap();
        sync_component.on_loading();
        let deferred = assets.load_scn_deferred(name, block);
        let component = deferred.get_component(IScnSceneComponent::uuid()).unwrap();
        // Keep the roots unloaded so this asset-only test needs no GPU.
        component.on_loading();
        assert!(deferred.root_entities().is_empty());
        let component = component.query_interface::<IScnSceneComponent>().unwrap();
        let scene = component.inner::<ScnScene>();
        let mut previous = 0.;
        let mut finished = false;
        for _ in 0..1000 {
            let progress = scene.advance_loading();
            assert!(progress >= previous && progress <= 1.);
            previous = progress;
            if progress == 1. {
                finished = true;
                break;
            }
        }
        assert!(
            finished,
            "{name}/{block} must finish without waiting for UI easing"
        );
        assert_eq!(
            entities(&deferred),
            entities(&synchronous),
            "{name}/{block}"
        );
        assert_eq!(scene.advance_loading(), 1.);
        assert_eq!(
            entities(&deferred),
            entities(&synchronous),
            "completion must not reload entities"
        );
    }
}

#[test]
#[ignore = "requires original game assets via PAL3_ASSET_PATH"]
fn shipped_plate_bridge_geometry() {
    use crate::openpal3::comdef::IScnSceneComponent;
    use radiance::comdef::IScene;
    let path = std::env::var("PAL3_ASSET_PATH").expect("PAL3_ASSET_PATH");
    let assets = Rc::new(AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(std::path::Path::new(&path), None)),
    ));
    for (name, block, pairs) in [
        ("m01", "1", &[(10, 11)][..]),
        ("m10", "3", &[(3, 4), (5, 6), (7, 8), (9, 10)][..]),
    ] {
        let root: crosscom::ComRc<IScene> = assets.load_scn(name, block);
        let component = root
            .get_component(IScnSceneComponent::uuid())
            .unwrap()
            .query_interface::<IScnSceneComponent>()
            .unwrap();
        let scene = component.inner::<ScnScene>();
        component.on_loading();
        scene.set_mechanism_party_count(4);
        let player = scene.get_role_entity(0).unwrap();
        let owner = super::RoleController::get_role_controller(player.clone()).unwrap();
        owner.inner::<super::RoleController>().set_active(true);
        player.load();
        let uses_contact = scene.script_mutable_navigation().is_ok();
        for &(plate, bridge) in pairs {
            let position = scene
                .get_root_object(plate)
                .unwrap()
                .transform()
                .borrow()
                .position();
            player.transform().borrow_mut().set_position(&position);
            scene.set_mechanism_player(Some((player.clone(), 0)));
            scene.update_mechanisms(0.);
            if !uses_contact {
                assert_eq!(
                    scene.interact_mechanism(0, &position),
                    Some(None),
                    "{name}/{block} plate{plate}"
                );
            }
            for _ in 0..600 {
                scene.update_mechanisms(1. / 60.);
            }
            assert!(
                !scene.mechanism_input_locked(),
                "{name}/{block} bridge{bridge}"
            );
            let mut saved = PersistentState::new("OpenPAL3".into());
            scene.snapshot_mechanisms(&mut saved);
            let state = &saved.mechanism_states(name, block).unwrap()[&(bridge as u16)];
            assert!(state.action.as_ref().unwrap().animation_complete);
            let entity = scene.get_root_object(bridge).unwrap();
            let bounds = super::cvd_entity::model_bounds(&entity).unwrap();
            assert!(bounds.0.x.is_finite() && bounds.1.z.is_finite());
            let start = scene.scene_coord_to_nav_coord(0, &position);
            let end = scene.scene_coord_to_nav_coord(0, &entity.transform().borrow().position());
            let start = (start.0 as i32, start.1 as i32);
            let end = (end.0 as i32, end.1 as i32);
            let mut todo = std::collections::VecDeque::from([start]);
            let mut seen = std::collections::HashSet::from([start]);
            while let Some(p) = todo.pop_front() {
                if p == end {
                    break;
                }
                for (dx, dz) in [(0, 1), (0, -1), (1, 0), (-1, 0)] {
                    let q = (p.0 + dx, p.1 + dz);
                    if seen.contains(&q) {
                        continue;
                    }
                    if scene
                        .nav()
                        .get(0, q.0, q.1)
                        .is_some_and(|p| p.distance_to_border > 0)
                    {
                        seen.insert(q);
                        todo.push_back(q);
                    }
                }
            }
            assert!(
                seen.contains(&end),
                "{name}/{block} bridge{bridge} must connect to its plate's bank"
            );
        }
    }
}

#[test]
#[ignore = "requires original game assets via PAL3_ASSET_PATH"]
fn shipped_m01_plate_activates_on_contact_and_deploys_its_linked_bridge() {
    use crate::openpal3::comdef::IScnSceneComponent;

    let assets = Rc::new(AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    ));
    let root = assets.load_scn("m01", "1");
    let component = root.get_component(IScnSceneComponent::uuid()).unwrap();
    component.on_loading();
    let scene = component.inner::<ScnScene>();
    let player = scene.get_role_entity(0).unwrap();
    let owner = super::RoleController::get_role_controller(player.clone()).unwrap();
    let controller = owner.inner::<super::RoleController>();
    controller.set_active(true);
    player.load();
    let plate = scene.get_root_object(10).unwrap();
    let center = plate.transform().borrow().position();
    let center_cell = scene.scene_coord_to_nav_coord(0, &center);
    {
        let nav = scene.script_mutable_navigation().unwrap();
        let slot = nav
            .grid(0)
            .unwrap()
            .object_at((center_cell.0 as i32, center_cell.1 as i32))
            .unwrap();
        assert_eq!(nav.object(usize::from(slot)).unwrap().predicate.kind, 29);
    }
    let bridge_walkable = |scene: &ScnScene| {
        scene
            .script_live_cell(0, 183, 49)
            .unwrap()
            .unwrap()
            .walkable
    };
    assert!(
        !bridge_walkable(scene),
        "folded bridge must not span the gap"
    );
    let contact = Vec3::new(center.x, center.y + 25., center.z);
    player.transform().borrow_mut().set_position(&contact);
    controller.sync_external_position(contact);
    scene.set_mechanism_player(Some((player.clone(), 0)));
    scene.set_mechanism_party_count(2);
    scene.update_mechanisms(1. / 60.);
    assert_eq!(scene.take_mechanism_notices(), vec!["重量不够"]);
    assert!(!scene.mechanism_input_locked());
    scene.update_mechanisms(1. / 60.);
    assert!(scene.take_mechanism_notices().is_empty());

    scene.set_mechanism_party_count(3);
    assert_eq!(scene.interact_mechanism(0, &contact), None);
    scene.update_mechanisms(1. / 60.);
    assert!(scene.mechanism_input_locked());
    assert!(
        !bridge_walkable(scene),
        "plate contact must not admit the crossing yet"
    );
    for _ in 0..600 {
        scene.update_mechanisms(1. / 60.);
        player.update(1. / 60.);
    }
    assert!(!scene.mechanism_input_locked());
    assert!((plate.transform().borrow().position().y - center.y + 7.).abs() < 0.01);
    let mut saved = PersistentState::new("OpenPAL3".into());
    scene.snapshot_mechanisms(&mut saved);
    let bridge = &saved.mechanism_states("m01", "1").unwrap()[&11];
    assert!(bridge.action.as_ref().unwrap().animation_complete);
    assert!(
        bridge_walkable(scene),
        "deployed bridge must admit the crossing"
    );
    let start = scene.nav().role_grid_position(0, (187, 49)).unwrap();
    let mut position = Vec3::new(start.x, start.y + 1., start.z);
    controller.sync_external_position(position);
    let west_bank = scene.nav().role_grid_position(0, (173, 49)).unwrap();
    root.camera_mut()
        .transform_mut()
        .set_position(&Vec3::new(
            west_bank.x,
            west_bank.y + 250.,
            west_bank.z - 1.,
        ))
        .look_at(&west_bank);
    let pick = scene
        .field_pointer(controller, ([800., 600.], [400., 300.]))
        .unwrap();
    let super::scene::FieldPointerTarget::Ground(Some(goal)) = pick.target else {
        panic!("the deployed bridge's west bank should be a ground target");
    };
    let route = scene.field_mouse_route(controller, goal).unwrap();
    let end = route.first().unwrap();
    assert!(
        (end.x - west_bank.x).hypot(end.z - west_bank.z) < 1.,
        "mouse path should reach the far bank rather than stop at the bridge"
    );
    for frame in 1..=50 {
        position = scene
            .player_movement_target(
                0,
                position,
                Vec3::new(-1., 0., 0.),
                1. / 60.,
                Some(200.),
                false,
                Some(controller),
            )
            .expect("continuous walk from the east bank across the deployed bridge");
        if frame == 14 {
            assert!((position.y - 131.).abs() < 0.01);
        }
    }
    assert!((position.x - west_bank.x).abs() < 2.);
    assert!((position.y - west_bank.y - 1.).abs() < 0.01);

    let reloaded = assets.load_scn("m01", "1");
    let reloaded = reloaded.get_component(IScnSceneComponent::uuid()).unwrap();
    reloaded.on_loading();
    let reloaded = reloaded.inner::<ScnScene>();
    reloaded.restore_mechanisms(&saved);
    assert!(bridge_walkable(reloaded));
}

#[test]
#[ignore = "requires original game assets via PAL3_ASSET_PATH"]
fn shipped_m15_switches_open_their_linked_gates_and_restore_navigation() {
    use super::RoleController;
    use crate::openpal3::comdef::IScnSceneComponent;

    let assets = Rc::new(AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    ));
    let load = || {
        let root = assets.load_scn("m15", "2");
        let component = root.get_component(IScnSceneComponent::uuid()).unwrap();
        component.on_loading();
        (root, component)
    };
    let (_root, component) = load();
    let scene = component.inner::<ScnScene>();
    let player = scene.get_role_entity(0).unwrap();
    let owner = RoleController::get_role_controller(player.clone()).unwrap();
    let controller = owner.inner::<RoleController>();
    controller.set_active(true);
    player.load();
    scene.set_mechanism_player(Some((player.clone(), 0)));

    let mut gates = Vec::new();
    for (switch, gate, slot) in [(7, 6, 3), (11, 10, 7)] {
        let nav = scene.script_mutable_navigation().unwrap();
        let [x1, z1, x2, z2] = nav.object(slot).unwrap().footprint.as_ref().unwrap().bounds;
        let cell = (x1..=x2)
            .flat_map(|x| (z1..=z2).map(move |z| (x, z)))
            .find(|&(x, z)| {
                nav.grid(0).unwrap().object_at((x, z)) == Some(slot as u8)
                    && nav
                        .cell(0, x, z)
                        .is_some_and(|c| c.clearance >= 2 && !c.walkable)
                    && nav.cell(0, x, z - 1).is_some_and(|c| c.walkable)
            })
            .expect("gate footprint must block a walkable approach");
        let (origin_x, origin_z) = nav.origin(0).unwrap();
        drop(nav);
        let (x, z) = cell;
        gates.push(cell);
        let start = Vec3::new(
            origin_x + (x as f32 + 0.5) * 12.,
            scene.get_height(0, (x as f32, (z - 1) as f32)) + 1.,
            origin_z + (z as f32 - 0.5) * 12.,
        );
        let step = |scene: &ScnScene| {
            scene.player_movement_target(
                0,
                start,
                Vec3::new(0., 0., 1.),
                0.12,
                Some(100.),
                false,
                None,
            )
        };
        assert!(step(scene).is_none());
        let position = scene
            .get_root_object(switch)
            .unwrap()
            .transform()
            .borrow()
            .position();
        player.transform().borrow_mut().set_position(&position);
        controller.sync_external_position(position);
        assert_eq!(scene.interact_world(0, &position, 0), Some(None));
        assert!(scene.mechanism_input_locked());
        assert!(step(scene).is_none());
        for _ in 0..600 {
            scene.update_mechanisms(1. / 60.);
            player.update(1. / 60.);
            if scene.switch_state(gate) != 0 {
                break;
            }
        }
        assert!(!scene.mechanism_input_locked());
        assert_eq!(scene.switch_state(gate), 1);
        let end = step(scene).expect("linked gate must admit movement");
        assert!(end.z > start.z + 11.);
    }

    let mut saved = PersistentState::new("OpenPAL3".into());
    scene.snapshot_mechanisms(&mut saved);
    let saved = serde_json::from_str(&serde_json::to_string(&saved).unwrap()).unwrap();
    let (_fresh_root, fresh_component) = load();
    let fresh = fresh_component.inner::<ScnScene>();
    fresh.restore_mechanisms(&saved);
    for (x, z) in gates {
        assert!(fresh.script_live_cell(0, x, z).unwrap().unwrap().walkable);
    }
}

#[test]
fn switch_pass_state_distinguishes_manual_animation_from_linked_activation() {
    use super::mechanism::{Activation, SwitchInteraction, SwitchPhase};
    use crate::GameType::{PAL3, PAL3A};

    for (game, flag) in [(PAL3, 1), (PAL3A, 1.0_f32.to_bits() as i32)] {
        let mut switch = node(9, 23, u16::MAX);
        switch.remaining_triggers = u8::MAX;
        switch.ladder_nav_coord1 = (flag, 0);
        let mut manual = Mechanism::from_node(&switch, game).unwrap();
        manual.state.interaction = Some(SwitchInteraction {
            player: "leader".into(),
            target: Vec3::new(0., 0., 0.),
            phase: SwitchPhase::Approach,
            route: Vec::new(),
        });
        manual.begin_switch_action();
        manual.start_switch_animation();
        assert_eq!(manual.state.switched, 1);
        assert!(!manual.update(0.25, 1.));
        assert_eq!(manual.state.switch_pass_state, None);
        assert!(manual.update(0.25, 1.));
        assert_eq!(manual.state.switch_pass_state, Some(true));

        switch.ladder_nav_coord1.1 = flag;
        let mut linked = Mechanism::from_node(&switch, game).unwrap();
        assert_eq!(linked.activate(true), Activation::Started);
        assert_eq!(linked.state.switch_pass_state, Some(true));
        assert!(linked.update(0.5, 1.));
        assert_eq!(linked.activate(true), Activation::Started);
        assert_eq!(linked.state.switch_pass_state, Some(false));
    }
}

#[test]
fn pal3_switch_special_camera_eases_world_rotation_and_starts_native_quake() {
    use crate::GameType::{PAL3, PAL3A};

    for game in [PAL3, PAL3A] {
        let mut switch = node(9, 23, u16::MAX);
        switch.ladder_nav_coord1 = (0, 1);
        switch.ladder_nav_coord2 = (2, 45);
        switch.ladder_switch_layer = -20;
        switch.b49 = (-30i32).to_le_bytes().into_iter().chain([0, 0]).collect();
        switch.sce_proc_id = 500;
        let scene = scene_with_nav(
            vec![switch],
            "m17",
            NavFile {
                version: 1,
                maps: vec![],
                unknown2: vec![],
            },
            game,
        );
        let origin = Vec3::new(10., 20., 30.);
        scene.set_world_rotation(Vec3::new_zeros(), origin);
        scene.trigger_mechanism(9);
        assert_eq!(scene.update_mechanisms(0.5), vec![500]);
        assert!(Vec3::sub(&scene.world_rotation().unwrap(), &origin).norm() < 0.001);
        assert_eq!(scene.step_camera_tween(0.), game == PAL3);
        let mut saved = PersistentState::new(game.app_name().into());
        scene.snapshot_mechanisms(&mut saved);
        let state = &saved.mechanism_states("m17", "7").unwrap()[&9];
        assert_eq!(state.switch_camera.is_some(), game == PAL3);
        assert!(
            serde_json::to_value(state)
                .unwrap()
                .get("switch_camera")
                .is_none()
        );
        scene.update_mechanisms(2.5);
        let midpoint = if game == PAL3 {
            Vec3::new(27.5, 0., 0.)
        } else {
            origin
        };
        assert!((scene.world_rotation().unwrap().x - midpoint.x).abs() < 0.001);
        assert!((scene.world_rotation().unwrap().y - midpoint.y).abs() < 0.001);
        assert!((scene.world_rotation().unwrap().z - midpoint.z).abs() < 0.001);
        scene.update_mechanisms(2.5);
        let target = if game == PAL3 {
            Vec3::new(45., -20., -30.)
        } else {
            origin
        };
        assert!((scene.world_rotation().unwrap().x - target.x).abs() < 0.001);
        assert!((scene.world_rotation().unwrap().y - target.y).abs() < 0.001);
        assert!((scene.world_rotation().unwrap().z - target.z).abs() < 0.001);
        if game == PAL3 {
            assert!(scene.step_camera_tween(3.));
            assert!(!scene.step_camera_tween(0.));
        }
        scene.snapshot_mechanisms(&mut saved);
        assert!(
            saved.mechanism_states("m17", "7").unwrap()[&9]
                .switch_camera
                .is_none()
        );
    }
}

#[test]
#[ignore = "requires original game assets via PAL3_ASSET_PATH"]
fn shipped_field_poison_tiles_apply_all_three_native_damage_modes() {
    use crate::openpal3::{
        comdef::IScnSceneComponent,
        states::stats::{Attributes, Resource},
    };

    let path = std::env::var("PAL3_ASSET_PATH").expect("PAL3_ASSET_PATH");
    let assets = Rc::new(AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(std::path::Path::new(&path), None)),
    ));
    let data = assets.stats_data();
    for (map, block, x, z, tag, hp_after_first, hp_after_repeat, remedy, notice) in [
        ("m06", "3", 74.5, 139.5, 10, 37, 36, 6227, "中风毒"),
        ("m18", "1", 149.5, 286.5, 6, 15, 1, 6226, "中水毒"),
        ("m20", "1", 153.5, 211.5, 13, 69, 63, 6225, "中火毒"),
    ] {
        let root = assets.load_scn(map, block);
        let component = root
            .get_component(IScnSceneComponent::uuid())
            .unwrap()
            .query_interface::<IScnSceneComponent>()
            .unwrap();
        let scene = component.inner::<ScnScene>();
        let min = scene.nav_min_coord(0);
        let pos = Vec3::new(min.x + x * 12., 0., min.z + z * 12.);
        let terrain = scene.field_terrain_at_position(0, &pos).unwrap();
        assert_eq!(terrain, tag, "{map}/{block}");
        if map == "m06" {
            let mut edge = Vec3::new(min.x + 181.5 * 12., 0., min.z + 154. * 12. - 0.1);
            assert_eq!(scene.field_terrain_at_position(0, &edge), Some(10));
            edge.z += 0.2;
            assert_ne!(scene.field_terrain_at_position(0, &edge), Some(10));
        }
        let mut state = PersistentState::new("OpenPAL3".into());
        let maximum = state.stats().attributes(0, &data).unwrap().hp;
        state.stats_mut().add_base_attributes(
            0,
            Attributes {
                hp: 120 - maximum,
                ..Attributes::default()
            },
            &data,
        );
        state.stats_mut().set_resource(0, Resource::Hp, 75, &data);
        let mode = state.arm_field_poison(terrain, pos).unwrap();
        assert_eq!(assets.field_poison_notice(mode).as_deref(), Some(notice));
        assert!(state.arm_field_poison(terrain, pos).is_none());
        assert_eq!(
            state.tick_field_poison(pos, 0.1, &data),
            Some((hp_after_first - 75, true))
        );
        assert_eq!(
            state.tick_field_poison(pos, 4., &data),
            Some((hp_after_repeat - hp_after_first, false))
        );
        assert!(state.grant_world_item(remedy, &data));
        assert!(state.use_item(0, remedy, &data), "{map}/{block}");
        assert_eq!(state.tick_field_poison(pos, 4., &data), None);
    }
}

#[test]
#[ignore = "requires original game assets via PAL3_ASSET_PATH"]
fn shipped_hazard_geometry_hits_grounded_actor_and_rejects_distant_actor() {
    use crate::openpal3::comdef::IScnSceneComponent;
    use common::store_ext::StoreExt2;
    let path = std::env::var("PAL3_ASSET_PATH").expect("PAL3_ASSET_PATH");
    let assets = Rc::new(AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(std::path::Path::new(&path), None)),
    ));
    let model = fileformats::mv3::read_mv3(&mut std::io::Cursor::new(
        assets
            .vfs()
            .read_to_end(assets.mv3_path("101", "C01"))
            .unwrap(),
    ))
    .unwrap();
    let model = &model.models[0];
    let actor = CoreEntity::create("test-player".into(), true);
    attach_bounds(
        &actor,
        Vec3::new(-model.aabb_max[0], model.aabb_min[1], -model.aabb_max[2]),
        Vec3::new(-model.aabb_min[0], model.aabb_max[1], -model.aabb_min[2]),
    );
    for (block, ids, fraction) in [
        ("1", &[6, 7, 8, 9][..], 0.1),
        ("2", &[5, 6, 7, 8, 9][..], 0.15),
    ] {
        let root = assets.load_scn("m24", block);
        let component = root
            .get_component(IScnSceneComponent::uuid())
            .unwrap()
            .query_interface::<IScnSceneComponent>()
            .unwrap();
        let scene = component.inner::<ScnScene>();
        scene.load_objects_for_test();
        scene.set_mechanism_player(Some((actor.clone(), 0)));
        for &id in ids {
            for &other in ids {
                scene.set_mechanism_active(other, other == id);
            }
            if block == "2" {
                scene.trigger_mechanism(id);
            }
            let mut position = scene
                .get_root_object(id as i32)
                .unwrap()
                .transform()
                .borrow()
                .position();
            let coord = scene.scene_coord_to_nav_coord(0, &position);
            position.y = scene.get_height(0, coord);
            actor.transform().borrow_mut().set_position(&position);
            let mut hit = false;
            for _ in 0..400 {
                scene.update_mechanisms(1. / 60.);
                if let Some(actual) = scene.update_hazard_damage(0., &mut 2.) {
                    assert_eq!(actual, fraction);
                    hit = true;
                    break;
                }
            }
            assert!(hit, "m24/{block} hazard{id} must hit a grounded actor");
            position.x += 10000.;
            actor.transform().borrow_mut().set_position(&position);
            assert_eq!(scene.update_hazard_damage(0., &mut 2.), None);
        }
    }
}

#[test]
#[ignore = "requires original game assets via PAL3_ASSET_PATH"]
fn shipped_mover_removes_and_rebuilds_its_navigation_footprint() {
    use crate::openpal3::comdef::IScnSceneComponent;
    let path = std::env::var("PAL3_ASSET_PATH").expect("PAL3_ASSET_PATH");
    let assets = Rc::new(AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(std::path::Path::new(&path), None)),
    ));
    let root = assets.load_scn("m24", "3");
    let component = root
        .get_component(IScnSceneComponent::uuid())
        .unwrap()
        .query_interface::<IScnSceneComponent>()
        .unwrap();
    let scene = component.inner::<ScnScene>();
    scene.load_objects_for_test();
    scene.update_mechanisms(0.);
    let navigation = || {
        let (width, height) = scene.nav().get_map_size(0);
        (0..height)
            .flat_map(|z| (0..width).map(move |x| (x, z)))
            .map(|(x, z)| {
                let point = scene.nav().get(0, x as i32, z as i32).unwrap();
                (point.height.to_bits(), point.distance_to_border)
            })
            .collect::<Vec<_>>()
    };
    let before = navigation();
    scene.trigger_mechanism(17);
    let moving = navigation();
    assert_ne!(before, moving, "moving object17 must release its floor");
    scene.update_mechanisms(4.);
    scene.update_mechanisms(4.);
    let after = navigation();
    assert_ne!(after, moving, "finished linked movers must rebuild floors");
    assert_ne!(after, before, "floors must follow their translated models");
    let mut saved = PersistentState::new("OpenPAL3".into());
    scene.snapshot_mechanisms(&mut saved);
    scene.restore_mechanisms(&saved);
    assert_eq!(navigation(), after);
}

fn pol_bounds_fixture(bounds: [f32; 6]) -> Vec<u8> {
    let mut data = b"POLY".to_vec();
    for value in [100u32, 1] {
        data.extend(value.to_le_bytes());
    }
    data.extend([0; 52]);
    for value in bounds {
        data.extend(value.to_le_bytes());
    }
    for value in [17u32, 3] {
        data.extend(value.to_le_bytes());
    }
    for vertex in [
        [-0.5f32, 0., -0.5, 0., 0.],
        [0.5, 0., -0.5, 0., 0.],
        [0., 1., 0.5, 0., 0.],
    ] {
        for value in vertex {
            data.extend(value.to_le_bytes());
        }
    }
    data.extend(1u32.to_le_bytes());
    data.extend([0; 72]);
    data.extend(1u32.to_le_bytes());
    let mut texture = [0; 64];
    texture[..10].copy_from_slice(b"unused.tga");
    data.extend(texture);
    data.extend([0; 12]);
    data.extend(1u32.to_le_bytes());
    for index in [0u16, 1, 2] {
        data.extend(index.to_le_bytes());
    }
    data
}

#[test]
fn native_hazard_collision_uses_pol_header_bounds_not_rendered_vertices() {
    let mut hammer = node(2, 28, u16::MAX);
    hammer.ladder_nav_coord1.0 = 1;
    let data = pol_bounds_fixture([-1., 0., -1., 1., 100., 1.]);

    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let folder =
        std::env::temp_dir().join(format!("yaobow-pol-bounds-{}-{unique}", std::process::id()));
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("test.pol"), data).unwrap();
    let vfs = packfs::init_virtual_fs(&folder, None);
    let factory: Rc<dyn ComponentFactory> = Rc::new(UnusedFactory);
    let entity = crate::openpal3::loaders::pol::create_entity_from_pol_model(
        &factory,
        &vfs,
        "/test.pol",
        "OBJECT_2".into(),
        true,
    );
    std::fs::remove_file(folder.join("test.pol")).unwrap();
    std::fs::remove_dir(folder).unwrap();
    let model = crate::openpal3::loaders::pol::script_model_box(&entity).unwrap();
    assert_eq!([model.size.x, model.size.y, model.size.z], [2., 100., 2.]);
    assert_eq!(model.transform[1][3], 50.);
    let core = CoreScene::create();
    core.add_entity(CoreEntity::create("ROLE_0".into(), true));
    core.add_entity(entity);
    let assets = Rc::new(AssetManager::new(factory, Rc::new(vfs)));
    let scene = ScnScene::new(
        core,
        &assets,
        "m17",
        "7",
        ScnFile {
            cpk_name: "m17".into(),
            scn_name: "7".into(),
            scn_base_name: "7".into(),
            scene_type: 0,
            is_night: false,
            skybox_id: 0,
            roles: vec![],
            nodes: vec![hammer],
        },
        NavFile {
            version: 1,
            maps: vec![],
            unknown2: vec![],
        },
    );
    cache_player(&scene, Vec3::new(0., 60., 0.));
    attach_bounds(
        &scene.get_role_entity(0).unwrap(),
        Vec3::new(-0.1, -0.1, -0.1),
        Vec3::new(0.1, 0.1, 0.1),
    );
    scene.trigger_mechanism(2);
    assert_eq!(scene.update_hazard_damage(0., &mut 2.), Some(0.15));
    cache_player(&scene, Vec3::new(0., 120., 0.));
    assert_eq!(scene.update_hazard_damage(0., &mut 2.), None);
}

#[test]
fn initial_navigation_captures_loaded_pol_by_source_ordinal_in_both_loading_paths() {
    use crate::openpal3::loaders::nav_loader::{NavMap, NavMapPoint};
    use radiance::comdef::ISceneExt;
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let folder = std::env::temp_dir().join(format!(
        "yaobow-initial-nav-{}-{unique}",
        std::process::id()
    ));
    let model_folder = folder.join("scene/m17/7");
    std::fs::create_dir_all(&model_folder).unwrap();
    std::fs::write(
        model_folder.join("_first.pol"),
        pol_bounds_fixture([0., 0., 0., 60., 10., 24.]),
    )
    .unwrap();
    std::fs::write(
        model_folder.join("_second.pol"),
        pol_bounds_fixture([0., 0., 0., 12., 10., 12.]),
    )
    .unwrap();
    let check = |game, missing_name: &str, missing_type, deferred, source_layer| {
        let assets = Rc::new(AssetManager::new_for_game(
            Rc::new(UnusedFactory),
            Rc::new(packfs::init_virtual_fs(&folder, None)),
            game,
        ));
        let mut first = node(91, 11, u16::MAX);
        first.name = "_first.pol".into();
        first.ladder_nav_coord1.0 = 0;
        first.nav_layer = source_layer;
        let mut second = first.clone();
        second.name = "_second.pol".into();
        second.active = 0;
        second.position.x = 72.;
        let mut missing = node(3, missing_type, u16::MAX);
        missing.name = missing_name.into();
        missing.w24 = 255;
        missing.nav_trigger_coord_min = (9, 3);
        missing.nav_trigger_coord_max = (9, 3);
        let core = CoreScene::create();
        let scene = ScnScene::new(
            core.clone(),
            &assets,
            "m17",
            "7",
            ScnFile {
                cpk_name: "m17".into(),
                scn_name: "7".into(),
                scn_base_name: "7".into(),
                scene_type: 0,
                is_night: false,
                skybox_id: 0,
                roles: vec![],
                nodes: vec![first, missing, second],
            },
            NavFile {
                version: 1,
                unknown2: vec![],
                maps: vec![NavMap {
                    layer_triggers: None,
                    min_coord: Vec3::new(0., 0., 0.),
                    max_coord: Vec3::new(132., 0., 60.),
                    width: 10,
                    height: 4,
                    map: (0..4)
                        .map(|_| {
                            (0..10)
                                .map(|_| NavMapPoint {
                                    height: 0.,
                                    distance_to_border: 0x203,
                                })
                                .collect()
                        })
                        .collect(),
                }],
            },
        );
        assert!(scene.script_initial_navigation().is_err());
        if deferred {
            scene.defer_loading();
            assert_eq!(scene.advance_loading(), 0.8);
            assert!(scene.script_initial_navigation().is_err());
            assert_eq!(scene.advance_loading(), 0.85);
        } else {
            scene.load_objects_for_test();
        }
        if missing_type == 11 {
            assert!(
                scene
                    .script_initial_navigation()
                    .unwrap_err()
                    .to_string()
                    .contains("model kind 0 at slot 1")
            );
            assert_eq!(core.root_entities().len(), 2);
            return;
        }
        let snapshot = scene.script_initial_navigation().unwrap();
        let first = snapshot.object(0).unwrap();
        let second = snapshot.object(2).unwrap();
        assert_eq!(first.model_kind, 2);
        assert_eq!(first.model_box.as_ref().unwrap().size.x, 60.);
        assert_eq!(second.model_box.as_ref().unwrap().size.x, 12.);
        assert_eq!(snapshot.object(1).unwrap().model_kind, 0);
        assert!(snapshot.object(1).unwrap().model_box.is_none());
        assert_eq!(first.footprint.as_ref().unwrap().bounds, [0, 0, 5, 2]);
        assert_eq!(second.footprint.as_ref().unwrap().bounds, [6, 0, 7, 1]);
        assert!(!snapshot.cell(0, 4, 1).unwrap().walkable);
        assert!(snapshot.cell(0, 6, 0).unwrap().walkable);
        assert!(snapshot.cell(0, 9, 3).unwrap().walkable);
        let roots = core.root_entities();
        assert_eq!(roots.len(), 2);
        assert!(roots[0].visible());
        assert!(!roots[1].visible());
        scene.nav().set_script_group_passable(2, false);
        assert_eq!(
            scene
                .nav()
                .script_path_cell(0, 9, 3, None)
                .unwrap()
                .clearance,
            0
        );
        assert_eq!(snapshot.cell(0, 9, 3).unwrap().clearance, 3);
        roots[0]
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(999., 999., 999.));
        assert_eq!(
            snapshot
                .object(0)
                .unwrap()
                .footprint
                .as_ref()
                .unwrap()
                .bounds,
            [0, 0, 5, 2]
        );
    };
    for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
        for missing_name in ["", "missing.pol", "missing.cvd", "missing"] {
            for missing_type in [10, 11] {
                for (deferred, source_layer) in
                    [(false, 0), (true, 0), (false, 0x7f03), (true, 0x7f03)]
                {
                    check(game, missing_name, missing_type, deferred, source_layer);
                }
            }
        }
    }
    for name in ["_first.pol", "_second.pol"] {
        std::fs::remove_file(model_folder.join(name)).unwrap();
    }
    for path in [
        &model_folder,
        &folder.join("scene/m17"),
        &folder.join("scene"),
        &folder,
    ] {
        std::fs::remove_dir(path).unwrap();
    }
}

#[test]
fn initial_navigation_layer_normalization_does_not_skip_unsupported_objects() {
    use crate::openpal3::loaders::nav_loader::{NavMap, NavMapPoint};
    let mut object = node(91, 37, u16::MAX);
    object.name.clear();
    object.nav_layer = 0xff03;
    let scene = scene_with_nav(
        vec![object],
        "m17",
        NavFile {
            version: 1,
            unknown2: vec![],
            maps: vec![NavMap {
                layer_triggers: None,
                min_coord: Vec3::new(0., 0., 0.),
                max_coord: Vec3::new(12., 0., 12.),
                width: 1,
                height: 1,
                map: vec![vec![NavMapPoint {
                    height: 0.,
                    distance_to_border: 3,
                }]],
            }],
        },
        crate::GameType::PAL3,
    );
    scene.load_objects_for_test();
    assert!(
        scene
            .script_initial_navigation()
            .unwrap_err()
            .to_string()
            .contains("type37")
    );
}

#[test]
fn initial_navigation_snapshot_is_enabled_for_pal3a() {
    let scene = scene_with_nav(vec![], "m17", gate_nav(), crate::GameType::PAL3A);
    scene.load_objects_for_test();
    assert!(scene.script_initial_navigation().is_ok());
    assert!(scene.script_mutable_navigation().is_ok());
    let mut exclusions = vec![123];
    assert!(
        scene
            .restore_script_navigation_records(("m17", "8"), &[], &mut exclusions)
            .unwrap()
            .is_empty()
    );
    assert_eq!(exclusions, [123]);
    assert!(
        scene
            .restore_script_navigation_records(("M17", "7"), &[], &mut exclusions)
            .unwrap()
            .is_empty()
    );
    assert!(exclusions.is_empty());
}

#[test]
#[ignore = "requires original game assets via PAL3A_ASSET_PATH"]
fn shipped_pal3a_scene_navigation_keeps_native_platform_and_gate_footprints() {
    use crate::{
        GameType::PAL3A,
        openpal3::{comdef::IScnSceneComponent, loaders::scn_loader::scn_load_from_file},
    };

    let vfs = Rc::new(packfs::init_virtual_fs(
        std::env::var("PAL3A_ASSET_PATH").unwrap(),
        None,
    ));
    let assets = Rc::new(AssetManager::new_for_game(
        Rc::new(UnusedFactory),
        vfs.clone(),
        PAL3A,
    ));
    for (map, kind) in [("m09", 22), ("m15", 23)] {
        let scn = scn_load_from_file(&vfs, format!("/scene/scn/Scn/{map}/{map}_2.scn"), PAL3A);
        let root = assets.load_scn(map, "2");
        let component = root.get_component(IScnSceneComponent::uuid()).unwrap();
        component.on_loading();
        let scene = component.inner::<ScnScene>();
        let nav = scene.script_mutable_navigation().unwrap();
        let mut checked = 0;
        for (slot, node) in scn.nodes.iter().enumerate() {
            if node.node_type != kind {
                continue;
            }
            let Some(object) = nav.object(slot) else {
                continue;
            };
            let Some(footprint) = &object.footprint else {
                continue;
            };
            if kind == 23 {
                assert_eq!(
                    footprint.shape,
                    super::ScriptPathFootprintShape::Rectangle,
                    "{map}/2 node {}",
                    node.index
                );
            } else {
                let local = object.model_box.as_ref().unwrap();
                let pal3 = local
                    .at_pose(node, node.position, node.rotation, 0.)
                    .unwrap()
                    .footprint(
                        node,
                        object.model_kind,
                        nav.origin(object.layer).unwrap(),
                        12.,
                        (map, "2"),
                    )
                    .unwrap()
                    .unwrap();
                assert_ne!(footprint.bounds, pal3.bounds, "{map}/2 node {}", node.index);
            }
            checked += 1;
        }
        assert!(
            kind != 22 || checked > 0,
            "{map}/2 has no registered kind-{kind} objects"
        );
        drop(nav);
        if kind == 23 {
            let mut exclusions = vec![123];
            scene
                .restore_script_navigation_records(("M15", "2"), &[], &mut exclusions)
                .unwrap();
            assert!(exclusions.is_empty());
        }
    }
}

#[test]
fn live_mutable_navigation_tracks_mechanism_activity_restoration_and_destruction() {
    use crate::openpal3::loaders::nav_loader::{NavMap, NavMapPoint};
    use crate::openpal3::scene::{ScriptObjectQueue, ScriptObjectTask, ScriptSavedRecord};
    use radiance::comdef::IComponentImpl;

    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let folder =
        std::env::temp_dir().join(format!("yaobow-live-nav-{}-{unique}", std::process::id()));
    let model_folder = folder.join("scene/m17/7");
    std::fs::create_dir_all(&model_folder).unwrap();
    std::fs::write(
        model_folder.join("_wall.pol"),
        pol_bounds_fixture([0., 0., 0., 12., 12., 36.]),
    )
    .unwrap();

    for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
        let assets = Rc::new(AssetManager::new_for_game(
            Rc::new(UnusedFactory),
            Rc::new(packfs::init_virtual_fs(&folder, None)),
            game,
        ));
        let mut wall = node(91, 11, u16::MAX);
        wall.name = "_wall.pol".into();
        wall.position = Vec3::new(36., 0., 12.);
        wall.active = 1;
        wall.ladder_nav_coord1.0 = 0;

        let mut gate = node(92, 5, u16::MAX);
        gate.name = "_wall.pol".into();
        gate.position = Vec3::new(36., 0., 0.);
        gate.active = 1;
        gate.path_waypoints = vec![Vec3::new(36., 0., 0.), Vec3::new(36., 0., 48.)];

        let scene = ScnScene::new(
            CoreScene::create(),
            &assets,
            "m17",
            "7",
            ScnFile {
                cpk_name: "m17".into(),
                scn_name: "7".into(),
                scn_base_name: "7".into(),
                scene_type: 0,
                is_night: false,
                skybox_id: 0,
                roles: vec![],
                nodes: vec![gate.clone(), wall.clone()],
            },
            NavFile {
                version: 1,
                unknown2: vec![],
                maps: vec![NavMap {
                    layer_triggers: None,
                    min_coord: Vec3::new(0., 0., 0.),
                    max_coord: Vec3::new(96., 0., 96.),
                    width: 8,
                    height: 8,
                    map: (0..8)
                        .map(|z| {
                            (0..8)
                                .map(|x| NavMapPoint {
                                    height: 0.,
                                    distance_to_border: if x == 3 && z >= 4 { 0 } else { 2 },
                                })
                                .collect()
                        })
                        .collect(),
                }],
            },
        );

        // Fail closed before object loading finishes.
        assert!(scene.script_mutable_navigation().is_err());
        scene.load_objects_for_test();

        // Active wall blocks line of sight across row z=2 and forces detour.
        assert!(!scene.script_live_cell(0, 3, 2).unwrap().unwrap().walkable);
        assert!(!scene.script_live_line_visible(0, (1, 2), (6, 2)).unwrap());
        let detour = scene
            .script_live_find_path(0, (1, 2), (6, 2))
            .unwrap()
            .unwrap();
        assert!(detour.iter().any(|&(_, z)| z != 2));

        // Deactivating the mechanism unblocks live navigation while preserving historical snapshot.
        scene.set_mechanism_active(91, false);
        assert!(scene.script_live_cell(0, 3, 2).unwrap().unwrap().walkable);
        assert!(scene.script_live_line_visible(0, (1, 2), (6, 2)).unwrap());
        assert!(
            !scene
                .script_initial_navigation()
                .unwrap()
                .cell(0, 3, 2)
                .unwrap()
                .walkable
        );

        // Saved record restoration on slot 0 (type5, work_state=1, pass_state=1) bridges the chasm at (3,5).
        assert!(!scene.script_live_cell(0, 3, 5).unwrap().unwrap().walkable);
        assert!(!scene.script_live_line_visible(0, (1, 5), (6, 5)).unwrap());
        let mut saved = gate.clone();
        saved.active = 1;
        saved.w24 = 1 << 8;
        saved.position = Vec3::new(36., 0., 48.);
        let mut exclusions = Vec::new();
        let restored = scene
            .restore_script_navigation_records(
                ("m17", "7"),
                &[ScriptSavedRecord {
                    node: &saved,
                    work_state: 1,
                }],
                &mut exclusions,
            )
            .unwrap();
        assert_eq!(restored, vec![0]);
        assert!(scene.script_live_cell(0, 3, 5).unwrap().unwrap().walkable);
        assert!(scene.script_live_line_visible(0, (1, 5), (6, 5)).unwrap());

        // Native 423880 destruction on slot 0 clears queue and reverts (3,5) to raw-terrain chasm.
        let mut queue = ScriptObjectQueue::default();
        queue
            .push(ScriptObjectTask::Wait {
                duration: 1.,
                elapsed: 0.,
            })
            .unwrap();
        scene.destroy_script_object(0, Some(&mut queue)).unwrap();
        assert!(queue.is_empty());
        assert!(!scene.script_live_cell(0, 3, 5).unwrap().unwrap().walkable);
        assert!(!scene.script_live_line_visible(0, (1, 5), (6, 5)).unwrap());

        // Unloading clears live mutable navigation.
        scene.on_unloading();
        assert!(scene.script_mutable_navigation().is_err());
    }
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn scene_follow_planner_tracks_live_mutations_ground_heights_and_unload() {
    use crate::openpal3::loaders::nav_loader::{NavMap, NavMapPoint};
    use crate::openpal3::scene::{ScriptFollowPath, ScriptSavedRecord};
    use radiance::comdef::IComponentImpl;

    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let folder = std::env::temp_dir().join(format!(
        "yaobow-follow-planner-{}-{unique}",
        std::process::id()
    ));
    let model_folder = folder.join("scene/m17/7");
    std::fs::create_dir_all(&model_folder).unwrap();
    std::fs::write(
        model_folder.join("_wall.pol"),
        pol_bounds_fixture([0., 0., 0., 12., 12., 36.]),
    )
    .unwrap();

    for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
        let assets = Rc::new(AssetManager::new_for_game(
            Rc::new(UnusedFactory),
            Rc::new(packfs::init_virtual_fs(&folder, None)),
            game,
        ));
        let mut wall = node(91, 11, u16::MAX);
        wall.name = "_wall.pol".into();
        wall.position = Vec3::new(36., 0., 12.);
        wall.active = 1;
        wall.ladder_nav_coord1.0 = 0;

        let mut bridge = node(92, 5, u16::MAX);
        bridge.name = "_wall.pol".into();
        bridge.position = Vec3::new(36., 0., 0.);
        bridge.active = 1;
        bridge.path_waypoints = vec![Vec3::new(36., 0., 0.), Vec3::new(36., 0., 48.)];

        let scene = ScnScene::new(
            CoreScene::create(),
            &assets,
            "m17",
            "7",
            ScnFile {
                cpk_name: "m17".into(),
                scn_name: "7".into(),
                scn_base_name: "7".into(),
                scene_type: 0,
                is_night: false,
                skybox_id: 0,
                roles: vec![],
                nodes: vec![bridge.clone(), wall.clone()],
            },
            NavFile {
                version: 1,
                unknown2: vec![],
                maps: vec![NavMap {
                    layer_triggers: None,
                    min_coord: Vec3::new(0., 0., 0.),
                    max_coord: Vec3::new(96., 0., 96.),
                    width: 8,
                    height: 8,
                    map: (0..8)
                        .map(|z| {
                            (0..8)
                                .map(|x| NavMapPoint {
                                    height: 7.5,
                                    distance_to_border: if x == 3 && z >= 4 { 0 } else { 2 },
                                })
                                .collect()
                        })
                        .collect(),
                }],
            },
        );

        assert!(scene.script_follow_planner().is_err());
        scene.load_objects_for_test();
        let planner = scene.script_follow_planner().unwrap();

        let start = Vec3::new(18., 0., 30.);
        let target = Vec3::new(78., 0., 30.);
        assert!(!planner.visible(start, target, 0));
        match planner.rebuild(start, target, 0).unwrap() {
            ScriptFollowPath::Route(route) => {
                assert!(route.points().iter().all(|p| p.y == 7.5));
                assert!(route.points().iter().any(|p| (p.z - 30.).abs() > 1.));
            }
            other => panic!("expected detour route, got {other:?}"),
        }

        // Native near check (< 144.0).
        assert!(matches!(
            planner
                .rebuild(Vec3::new(18., 0., 30.), Vec3::new(20., 0., 30.), 0)
                .unwrap(),
            ScriptFollowPath::Near
        ));

        // Live mechanism deactivation updates the retained planner handle immediately.
        scene.set_mechanism_active(91, false);
        assert!(planner.visible(start, target, 0));
        match planner.rebuild(start, target, 0).unwrap() {
            ScriptFollowPath::Route(route) => {
                assert!(route.points().iter().all(|p| (p.z - 30.).abs() < 1e-3));
            }
            other => panic!("expected direct route after unblock, got {other:?}"),
        }

        // Live bridge restoration makes chasm row z=5 visible through the same planner handle.
        let chasm_start = Vec3::new(18., 0., 66.);
        let chasm_end = Vec3::new(78., 0., 66.);
        assert!(!planner.visible(chasm_start, chasm_end, 0));
        let mut saved = bridge.clone();
        saved.active = 1;
        saved.w24 = 1 << 8;
        saved.position = Vec3::new(36., 0., 48.);
        let mut exclusions = Vec::new();
        scene
            .restore_script_navigation_records(
                ("m17", "7"),
                &[ScriptSavedRecord {
                    node: &saved,
                    work_state: 1,
                }],
                &mut exclusions,
            )
            .unwrap();
        assert!(planner.visible(chasm_start, chasm_end, 0));

        // Scene unload causes retained planner to fail closed.
        scene.on_unloading();
        assert!(!planner.visible(start, target, 0));
        assert!(planner.rebuild(start, target, 0).is_err());
    }
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn role_controller_follow_integrates_with_scene_planner_live_mutations_and_unload() {
    use super::RoleController;
    use super::script_movement::ScriptMotionPose;
    use radiance::comdef::IComponentImpl;
    let folder =
        std::env::temp_dir().join(format!("openpal3-role-scene-follow-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&folder);
    let model_folder = folder.join("scene/m17/7");
    std::fs::create_dir_all(&model_folder).unwrap();
    std::fs::write(
        model_folder.join("_wall.pol"),
        pol_bounds_fixture([0., 0., 0., 12., 12., 36.]),
    )
    .unwrap();
    for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
        let mut wall = node(91, 11, u16::MAX);
        wall.name = "_wall.pol".into();
        wall.position = Vec3::new(36., 0., 12.);
        wall.active = 1;
        wall.ladder_nav_coord1.0 = 0;

        let assets = Rc::new(AssetManager::new_for_game(
            Rc::new(UnusedFactory),
            Rc::new(packfs::init_virtual_fs(&folder, None)),
            game,
        ));
        let scene = ScnScene::new(
            CoreScene::create(),
            &assets,
            "m17",
            "7",
            ScnFile {
                cpk_name: "m17".into(),
                scn_name: "7".into(),
                scn_base_name: "7".into(),
                scene_type: 0,
                is_night: false,
                skybox_id: 0,
                roles: vec![],
                nodes: vec![wall],
            },
            NavFile {
                version: 1,
                unknown2: vec![],
                maps: vec![NavMap {
                    layer_triggers: None,
                    min_coord: Vec3::new(0., 0., 0.),
                    max_coord: Vec3::new(96., 0., 96.),
                    width: 8,
                    height: 8,
                    map: vec![
                        vec![
                            NavMapPoint {
                                height: 7.5,
                                distance_to_border: 2,
                            };
                            8
                        ];
                        8
                    ],
                }],
            },
        );
        scene.load_objects_for_test();

        let entity = CoreEntity::create("ROLE_0".into(), true);
        let (rc, _) =
            super::role_controller::actor_animation_tests::fixture_for_game(entity.clone(), game);
        let role = rc.inner::<RoleController>();
        role.set_script_height_navigation(scene.nav_rc());
        role.set_active(true);
        let start = Vec3::new(18., 7.5, 30.);
        role.set_script_pose(ScriptMotionPose {
            physical: start,
            ground: start,
            logical: Vec3::new(start.x, start.y + 1., start.z),
            previous: start,
        });

        let target = Vec3::new(78., 7.5, 30.);
        let planner = scene.script_follow_planner().unwrap();
        role.start_script_follow(target, 0, true, [80., 800.], planner.clone())
            .unwrap();
        // Stepping the role moves it along the live detour route around the blocking wall.
        for _ in 0..8 {
            role.on_updating(0.05);
        }
        let moved = entity.transform().borrow().position();
        assert!(
            (moved.x - start.x).abs() > 0.5 || (moved.z - start.z).abs() > 0.5,
            "role should advance along live SceneScriptFollowPlanner route ({})",
            game.config_key()
        );
        assert!(
            (moved.y - 8.5).abs() < 1e-3,
            "role logical Y should stay grounded at NavMap height 7.5 + 1.0, got {} ({})",
            moved.y,
            game.config_key()
        );

        // Removing the wall live lets a forced follow refresh replan directly across z=30.
        scene.set_mechanism_active(91, false);
        role.start_script_follow(target, 0, true, [80., 800.], planner.clone())
            .unwrap();
        role.on_updating(0.05);

        // After scene unload, follow requests against the retained planner fail closed.
        scene.on_unloading();
        assert!(
            role.start_script_follow(target, 0, true, [80., 800.], planner)
                .is_err()
        );
    }
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn monster_acquisition_visibility_respects_live_mutable_navigation_walls() {
    use super::{MonsterAiConfig, MonsterAiState, RoleController};
    use crate::openpal3::loaders::scn_loader::ScnRole;
    let folder = std::env::temp_dir().join(format!("openpal3-monster-los-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&folder);
    let model_folder = folder.join("scene/m17/7");
    std::fs::create_dir_all(&model_folder).unwrap();
    std::fs::write(
        model_folder.join("_wall.pol"),
        pol_bounds_fixture([0., 0., 0., 48., 12., 12.]),
    )
    .unwrap();

    for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
        let mut wall = node(91, 11, u16::MAX);
        wall.name = "_wall.pol".into();
        wall.position = Vec3::new(12., 0., 84.);
        wall.active = 1;
        wall.ladder_nav_coord1.0 = 0;

        let monster_role = ScnRole {
            index: 1,
            b1: 2,
            name: "test".into(),
            w42: 0,
            facing: 0.,
            nav_layer: 0,
            position_x: 30.,
            position_z: 18.,
            flag_0x54: 1,
            dw58: 0,
            sce_proc_id: 0,
            dw60: 0,
            action_name: "c01".into(),
            dw74: 1001,
            dw78: 0,
            dw7c: 0,
            path_mode: 1,
            waypoint_count: 0,
            patrol_path: vec![],
            dw148: 0,
            dw14c: 0,
            move_speed: 0,
            dw154: vec![],
        };

        let assets = Rc::new(AssetManager::new_for_game(
            Rc::new(UnusedFactory),
            Rc::new(packfs::init_virtual_fs(&folder, None)),
            game,
        ));
        let scene = ScnScene::new(
            CoreScene::create(),
            &assets,
            "m17",
            "7",
            ScnFile {
                cpk_name: "m17".into(),
                scn_name: "7".into(),
                scn_base_name: "7".into(),
                scene_type: 0,
                is_night: false,
                skybox_id: 0,
                roles: vec![monster_role],
                nodes: vec![wall],
            },
            NavFile {
                version: 1,
                unknown2: vec![],
                maps: vec![NavMap {
                    layer_triggers: None,
                    min_coord: Vec3::new(0., 0., 0.),
                    max_coord: Vec3::new(96., 0., 240.),
                    width: 8,
                    height: 20,
                    map: vec![
                        vec![
                            NavMapPoint {
                                height: 0.,
                                distance_to_border: 2,
                            };
                            8
                        ];
                        20
                    ],
                }],
            },
        );
        scene.load_objects_for_test();

        let player_entity = CoreEntity::create("ROLE_0".into(), true);
        let (player_rc, _) = super::role_controller::actor_animation_tests::fixture_for_game(
            player_entity.clone(),
            game,
        );
        player_entity.add_component(
            crate::openpal3::comdef::IRoleController::uuid(),
            player_rc
                .query_interface::<radiance::comdef::IComponent>()
                .unwrap(),
        );
        player_rc.inner::<RoleController>().set_active(true);
        player_entity
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(30., 0., 162.));

        let monster_entity = CoreEntity::create("MONSTER_1".into(), true);
        let (monster_rc, _) = super::role_controller::actor_animation_tests::fixture_for_game(
            monster_entity.clone(),
            game,
        );
        monster_entity.add_component(
            crate::openpal3::comdef::IRoleController::uuid(),
            monster_rc
                .query_interface::<radiance::comdef::IComponent>()
                .unwrap(),
        );
        let monster = monster_rc.inner::<RoleController>();
        monster.set_active(true);
        monster.set_script_height_navigation(scene.nav_rc());
        monster_entity
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(30., 0., 18.))
            .look_at(&Vec3::new(30., 0., 162.));
        monster.set_monster_ai(MonsterAiConfig {
            home: [30., 18.],
            sight_radius: 300.,
            return_radius: 500.,
            walk_speed: 60.,
            chase_speed: 120.,
        });
        scene.register_source_role_for_test(0, monster_entity.clone());

        // Wall at z=84 blocks sight between monster (z=18) and player (z=162, dist=144 >= 120).
        scene.step_monsters(0.05, &player_entity, 1);
        assert_eq!(
            monster.monster_ai().unwrap().1,
            MonsterAiState::Patrol,
            "active kind=11 wall must block monster sight ({})",
            game.config_key()
        );

        // Removing the wall live still does NOT acquire while the monster faces away (-Z).
        scene.set_mechanism_active(91, false);
        monster_entity
            .transform()
            .borrow_mut()
            .look_at(&Vec3::new(30., 0., -100.));
        scene.step_monsters(0.05, &player_entity, 1);
        assert_eq!(
            monster.monster_ai().unwrap().1,
            MonsterAiState::Patrol,
            "monster facing away (-Z) must not acquire player at +Z ({})",
            game.config_key()
        );

        // Turning the monster back toward the player (+Z) unblocks sight -> Patrol -> Chase.
        monster_entity
            .transform()
            .borrow_mut()
            .look_at(&Vec3::new(30., 0., 162.));
        scene.step_monsters(0.05, &player_entity, 1);
        assert_eq!(
            monster.monster_ai().unwrap().1,
            MonsterAiState::Chase,
            "deactivating wall and facing player must unblock monster sight ({})",
            game.config_key()
        );
    }
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn restore_mechanisms_syncs_live_mutable_navigation_and_follow_planner() {
    let folder = std::env::temp_dir().join(format!(
        "openpal3_restore_mech_live_nav_{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&folder);
    let model_folder = folder.join("scene/m17/7");
    std::fs::create_dir_all(&model_folder).unwrap();
    std::fs::write(
        model_folder.join("_wall.pol"),
        pol_bounds_fixture([0., 0., 0., 48., 12., 12.]),
    )
    .unwrap();

    for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
        let mut wall = node(91, 11, u16::MAX);
        wall.name = "_wall.pol".into();
        wall.position = Vec3::new(12., 0., 84.);
        wall.active = 1;
        wall.ladder_nav_coord1.0 = 0;

        let assets = Rc::new(AssetManager::new_for_game(
            Rc::new(UnusedFactory),
            Rc::new(packfs::init_virtual_fs(&folder, None)),
            game,
        ));
        let make_scene = || {
            let s = ScnScene::new(
                CoreScene::create(),
                &assets,
                "m17",
                "7",
                ScnFile {
                    cpk_name: "m17".into(),
                    scn_name: "7".into(),
                    scn_base_name: "7".into(),
                    scene_type: 0,
                    is_night: false,
                    skybox_id: 0,
                    roles: vec![],
                    nodes: vec![wall.clone()],
                },
                NavFile {
                    version: 1,
                    unknown2: vec![],
                    maps: vec![NavMap {
                        layer_triggers: None,
                        min_coord: Vec3::new(0., 0., 0.),
                        max_coord: Vec3::new(96., 0., 240.),
                        width: 8,
                        height: 20,
                        map: vec![
                            vec![
                                NavMapPoint {
                                    height: 0.,
                                    distance_to_border: 2,
                                };
                                8
                            ];
                            20
                        ],
                    }],
                },
            );
            s.load_objects_for_test();
            s
        };

        let scene = make_scene();
        assert!(
            !scene.script_live_line_visible(0, (2, 1), (2, 13)).unwrap(),
            "active wall must block initial live LOS ({})",
            game.config_key()
        );

        scene.set_mechanism_active(91, false);
        scene.get_root_object(91).unwrap().set_visible(false);
        assert!(
            scene.script_live_line_visible(0, (2, 1), (2, 13)).unwrap(),
            "deactivating wall must unblock live LOS ({})",
            game.config_key()
        );

        let mut saved = PersistentState::new("OpenPAL3".into());
        scene.snapshot_mechanisms(&mut saved);

        // Restoring an empty state resets live mutable navigation back to initial active wall.
        let empty = PersistentState::new("OpenPAL3".into());
        scene.restore_mechanisms(&empty);
        assert!(
            !scene.script_live_line_visible(0, (2, 1), (2, 13)).unwrap(),
            "restoring empty state must reset live mutable navigation ({})",
            game.config_key()
        );

        // Restoring the saved inactive-wall state onto a freshly loaded scene unblocks live LOS.
        let reloaded = make_scene();
        assert!(
            !reloaded
                .script_live_line_visible(0, (2, 1), (2, 13))
                .unwrap()
        );
        reloaded.restore_mechanisms(&saved);
        assert!(
            reloaded
                .script_live_line_visible(0, (2, 1), (2, 13))
                .unwrap(),
            "restore_mechanisms must sync inactive wall into live mutable navigation ({})",
            game.config_key()
        );
        let planner = reloaded.script_follow_planner().unwrap();
        assert!(
            planner.visible(Vec3::new(30., 0., 18.), Vec3::new(30., 0., 162.), 0),
            "follow planner must see unblocked LOS after restore_mechanisms ({})",
            game.config_key()
        );
        let super::ScriptFollowPath::Route(route) = planner
            .rebuild(Vec3::new(30., 0., 18.), Vec3::new(30., 0., 162.), 0)
            .unwrap()
        else {
            panic!(
                "restored inactive wall must rebuild a direct follow route ({})",
                game.config_key()
            );
        };
        assert!(
            route.points().iter().all(|p| (p.x - 30.).abs() < 1e-3),
            "restored inactive wall must yield direct straight follow route without detour ({})",
            game.config_key()
        );
    }
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn world_encounter_poll_respects_live_mechanism_node_wait_state() {
    let folder = std::env::temp_dir().join(format!(
        "openpal3_encounter_node_wait_{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir_all(&folder).unwrap();

    for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
        let mut bridge = node(10, 22, u16::MAX);
        bridge.position = Vec3::new(0., 0., 0.);
        bridge.active = 1;
        bridge.dw184 = vec![0, 50f32.to_bits()];

        let monster_role = crate::openpal3::loaders::scn_loader::ScnRole {
            index: 1,
            b1: 2,
            name: "test".into(),
            w42: 0,
            facing: 0.,
            nav_layer: 0,
            position_x: 0.,
            position_z: 0.,
            flag_0x54: 1,
            dw58: 0,
            sce_proc_id: 0,
            dw60: 0,
            action_name: "c01".into(),
            dw74: 7301,
            dw78: 0,
            dw7c: 0,
            path_mode: 1,
            waypoint_count: 0,
            patrol_path: vec![],
            dw148: 0,
            dw14c: 0,
            move_speed: 0,
            dw154: vec![],
        };

        let assets = Rc::new(AssetManager::new_for_game(
            Rc::new(UnusedFactory),
            Rc::new(packfs::init_virtual_fs(&folder, None)),
            game,
        ));
        let scene = ScnScene::new(
            CoreScene::create(),
            &assets,
            "m17",
            "7",
            ScnFile {
                cpk_name: "m17".into(),
                scn_name: "7".into(),
                scn_base_name: "7".into(),
                scene_type: 0,
                is_night: false,
                skybox_id: 0,
                roles: vec![monster_role],
                nodes: vec![bridge],
            },
            NavFile {
                version: 1,
                unknown2: vec![],
                maps: vec![NavMap {
                    layer_triggers: None,
                    min_coord: Vec3::new(-120., 0., -120.),
                    max_coord: Vec3::new(120., 0., 120.),
                    width: 20,
                    height: 20,
                    map: vec![
                        vec![
                            NavMapPoint {
                                height: 0.,
                                distance_to_border: 2,
                            };
                            20
                        ];
                        20
                    ],
                }],
            },
        );
        scene.load_objects_for_test();

        let player_entity = CoreEntity::create("ROLE_0".into(), true);
        let (player_rc, _) = super::role_controller::actor_animation_tests::fixture_for_game(
            player_entity.clone(),
            game,
        );
        player_entity.add_component(
            crate::openpal3::comdef::IRoleController::uuid(),
            player_rc
                .query_interface::<radiance::comdef::IComponent>()
                .unwrap(),
        );
        player_rc
            .inner::<super::role_controller::RoleController>()
            .set_active(true);
        player_entity
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(0., 0., -15.));

        let monster_entity = CoreEntity::create("MONSTER_1".into(), true);
        let (monster_rc, _) = super::role_controller::actor_animation_tests::fixture_for_game(
            monster_entity.clone(),
            game,
        );
        monster_entity.add_component(
            crate::openpal3::comdef::IRoleController::uuid(),
            monster_rc
                .query_interface::<radiance::comdef::IComponent>()
                .unwrap(),
        );
        monster_rc
            .inner::<super::role_controller::RoleController>()
            .set_active(true);
        monster_entity
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(0., 0., 0.));
        scene.register_source_role_for_test(0, monster_entity.clone());

        assert_eq!(scene.encounter_blocking_node_count(), 0);
        assert!(
            scene.poll_world_encounter(&player_entity, 1, 0).is_some(),
            "idle mechanism must not block world encounter ({})",
            game.config_key()
        );

        // Triggering the bridge puts it in motion (node_wait_state.state == 1), blocking encounters.
        scene.trigger_mechanism(10);
        assert_eq!(scene.encounter_blocking_node_count(), 1);
        assert!(
            scene.poll_world_encounter(&player_entity, 1, 0).is_none(),
            "in-flight mechanism must block world encounter ({})",
            game.config_key()
        );

        // Completing the bridge motion clears the wait blocker and unblocks encounters.
        scene.update_mechanisms(10.);
        assert_eq!(scene.encounter_blocking_node_count(), 0);
        assert!(
            scene.poll_world_encounter(&player_entity, 1, 0).is_some(),
            "settled mechanism must unblock world encounter ({})",
            game.config_key()
        );

        // Enqueuing a scene-owned script object queue task (+368) blocks via NodeWaitState.
        scene
            .enqueue_script_object_task(
                0,
                super::script_object_queue::ScriptObjectTask::Wait {
                    duration: 1.0,
                    elapsed: 0.0,
                },
            )
            .unwrap();
        let ws = scene.node_wait_state(10).unwrap();
        assert_eq!(ws.pending, 1);
        assert!(!ws.complete());
        assert_eq!(scene.encounter_blocking_node_count(), 1);

        // EncounterWaitRegistry: node-only clear preserves script wait; explicit prune unblocks.
        let mut waits = crate::openpal3::combat::encounters::EncounterWaitRegistry::new();
        waits.add_node(10);
        waits.add_script(crate::scripting::sce::vm::ScriptInstanceId(7));
        assert!(
            scene
                .poll_world_encounter_with_blockers(&player_entity, 1, waits.blocking_counts())
                .is_none(),
            "registry node + script waits must block encounter ({})",
            game.config_key()
        );
        waits.clear_nodes();
        assert_eq!(waits.blocking_counts(), [0, 1]);
        assert!(
            scene
                .poll_world_encounter_with_blockers(&player_entity, 1, waits.blocking_counts())
                .is_none(),
            "clear_nodes (53d1d0) must preserve tracked script waits ({})",
            game.config_key()
        );
        waits.prune(|_| false, |id| scene.node_wait_state(id));
        assert_eq!(waits.blocking_counts(), [0, 0]);
        assert!(
            scene
                .poll_world_encounter_with_blockers(&player_entity, 1, waits.blocking_counts())
                .is_some(),
            "pruned registry must unblock encounter ({})",
            game.config_key()
        );
    }
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn update_mechanisms_syncs_live_mutable_navigation_when_mechanism_deactivates() {
    let folder = std::env::temp_dir().join(format!(
        "openpal3_update_mech_nav_sync_{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&folder);
    let model_folder = folder.join("scene/m09/1");
    std::fs::create_dir_all(&model_folder).unwrap();
    std::fs::write(
        model_folder.join("_barrier.pol"),
        pol_bounds_fixture([0., 0., 0., 120., 12., 12.]),
    )
    .unwrap();

    for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
        let mut pickup = node(41, 41, u16::MAX);
        pickup.name = "_barrier.pol".into();
        pickup.position = Vec3::new(0., 0., 48.);
        pickup.active = 1;
        pickup.ladder_nav_coord1.0 = 6601;
        pickup.ladder_nav_coord2.0 = 25;

        let assets = Rc::new(AssetManager::new_for_game(
            Rc::new(UnusedFactory),
            Rc::new(packfs::init_virtual_fs(&folder, None)),
            game,
        ));
        let core_scene = CoreScene::create();
        let scene = ScnScene::new(
            core_scene.clone(),
            &assets,
            "m09",
            "1",
            ScnFile {
                cpk_name: "m09".into(),
                scn_name: "1".into(),
                scn_base_name: "1".into(),
                scene_type: 0,
                is_night: false,
                skybox_id: 0,
                roles: vec![],
                nodes: vec![pickup],
            },
            NavFile {
                version: 1,
                unknown2: vec![],
                maps: vec![NavMap {
                    layer_triggers: None,
                    min_coord: Vec3::new(0., 0., 0.),
                    max_coord: Vec3::new(120., 0., 120.),
                    width: 10,
                    height: 10,
                    map: vec![
                        vec![
                            NavMapPoint {
                                height: 0.,
                                distance_to_border: 2,
                            };
                            10
                        ];
                        10
                    ],
                }],
            },
        );
        scene.load_objects_for_test();
        let planner = scene.script_follow_planner().unwrap();
        let start = Vec3::new(30., 0., 18.);
        let goal = Vec3::new(30., 0., 90.);

        let mut saved = PersistentState::new(game.app_name().into());
        scene.snapshot_mechanisms(&mut saved);
        assert_eq!(
            saved.mechanism_states("M09", "1").unwrap()[&41].pal3a_saved_object_status,
            (game == crate::GameType::PAL3A).then_some(0),
        );

        assert!(
            !scene.script_live_line_visible(0, (2, 1), (2, 7)).unwrap(),
            "active kind-41 pickup must block live visibility ({})",
            game.config_key()
        );
        assert!(
            !planner.visible(start, goal, 0),
            "follow planner must see active kind-41 pickup ({})",
            game.config_key()
        );

        // Claiming the pickup in update_mechanisms flips mechanism.active to false.
        let player = CoreEntity::create("ROLE_0".into(), true);
        player
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(0., 0., 48.));
        core_scene.add_entity(player.clone());
        scene.set_mechanism_player(Some((player, 0)));
        assert_eq!(
            scene.interact_mechanism(0, &Vec3::new(0., 0., 48.)),
            Some(None)
        );
        scene.update_mechanisms(0.);

        assert_eq!(
            saved.mechanism_states("m09", "1").unwrap()[&41].pal3a_saved_object_status,
            (game == crate::GameType::PAL3A).then_some(0),
        );
        scene.snapshot_mechanisms(&mut saved);
        let restored: PersistentState =
            serde_json::from_value(serde_json::to_value(saved).unwrap()).unwrap();
        assert_eq!(
            restored.mechanism_states("m09", "1").unwrap()[&41].pal3a_saved_object_status,
            (game == crate::GameType::PAL3A).then_some(2),
        );

        assert!(
            scene.script_live_line_visible(0, (2, 1), (2, 7)).unwrap(),
            "claimed kind-41 pickup must clear live visibility blocker ({})",
            game.config_key()
        );
        assert!(
            planner.visible(start, goal, 0),
            "follow planner must see cleared kind-41 pickup after update_mechanisms ({})",
            game.config_key()
        );
    }
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn native_hazard_pitch_changes_collision_without_rotating_its_drawn_pose() {
    let mut hazard = node(2, 28, u16::MAX);
    hazard.position = Vec3::new(100., 123., 200.);
    hazard.rotation = 35.;
    hazard.ladder_nav_coord1.0 = 0;
    hazard.dw184 = vec![(-23f32).to_bits()];
    let scene = scene(vec![hazard]);
    // Original 0x429ee0 + gbOBBox::IsColOBB: hit with pitch, miss without.
    cache_player(&scene, Vec3::new(308.2461, 202.3186, 14.4087));
    attach_bounds(
        &scene.get_role_entity(0).unwrap(),
        Vec3::new(-0.1, -0.1, -0.1),
        Vec3::new(0.1, 0.1, 0.1),
    );
    let entity = scene.get_root_object(2).unwrap();
    attach_bounds(&entity, Vec3::new(-100., -3., -4.), Vec3::new(300., 5., 6.));
    scene.update_mechanisms((17f32 / 24.).asin());
    let before = entity.transform().borrow().matrix().clone();
    assert_eq!(
        before[1][2], 0.,
        "native swinging-hazard drawing omits pitch"
    );
    assert_eq!(scene.update_hazard_damage(0., &mut 2.), Some(0.1));
    assert_eq!(entity.transform().borrow().matrix()[1][2], before[1][2]);
}

#[test]
#[ignore = "requires original game assets via PAL3_ASSET_PATH"]
fn shipped_pickup_roots_use_authored_pitch() {
    use crate::openpal3::comdef::IScnSceneComponent;
    let path = std::env::var("PAL3_ASSET_PATH").expect("PAL3_ASSET_PATH");
    let assets = Rc::new(AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(std::path::Path::new(&path), None)),
    ));
    let root = assets.load_scn("m05", "2");
    let component = root
        .get_component(IScnSceneComponent::uuid())
        .unwrap()
        .query_interface::<IScnSceneComponent>()
        .unwrap();
    let scene = component.inner::<ScnScene>();
    scene.load_objects_for_test();
    // Native matrix columns from original gbengine rotation routines.
    for (id, expected) in [
        (7, [0.038276095, 0.9986295, 0.035693035]),
        (12, [0.017899951, 0.9986295, -0.04917971]),
    ] {
        let entity = scene.get_root_object(id).unwrap();
        let transform = entity.transform();
        let transform = transform.borrow();
        for axis in 0..3 {
            assert!((transform.matrix()[axis][1] - expected[axis]).abs() < 0.00001);
        }
    }
}

#[test]
fn plate_checks_party_and_horizontal_range_then_links_once_and_restores_lowered_pose() {
    let mut plate = node(10, 29, 11);
    plate.position.y = 123.;
    plate.ladder_nav_coord1.0 = 3;
    plate.sce_proc_id = 506;
    let nodes = vec![plate, node(11, 19, u16::MAX)];
    let scene = scene(nodes.clone());
    cache_player(&scene, Vec3::new(0., 123., 0.));
    scene.set_mechanism_party_count(2);
    assert_eq!(
        scene.interact_mechanism(0, &Vec3::new(0., 123., 0.)),
        Some(None)
    );
    assert_eq!(scene.take_mechanism_notices(), vec!["重量不够"]);
    assert!(!scene.mechanism_input_locked());
    scene.set_mechanism_party_count(3);
    assert_eq!(
        scene.interact_mechanism(0, &Vec3::new(36.01, 123., 0.)),
        None
    );
    assert_eq!(
        scene.interact_mechanism(0, &Vec3::new(36., 123., 0.)),
        Some(Some(506))
    );
    assert!(scene.mechanism_input_locked());
    scene.update_mechanisms(0.); // Already standing on the plate.
    assert_eq!(scene.take_mechanism_sounds(), vec!["We026"]);
    scene.update_mechanisms(0.); // Finish the zero-length test CVD.
    assert_eq!(scene.take_mechanism_sounds(), vec!["Wg005"]);
    scene.update_mechanisms(1.25);
    assert_eq!(
        scene
            .get_root_object(10)
            .unwrap()
            .transform()
            .borrow()
            .position()
            .y,
        119.5
    );
    let mut saved = PersistentState::new("OpenPAL3".into());
    scene.snapshot_mechanisms(&mut saved);
    let mut saved: PersistentState =
        serde_json::from_str(&serde_json::to_string(&saved).unwrap()).unwrap();
    let restored = self::scene(nodes.clone());
    restored.restore_mechanisms(&saved);
    restored.update_mechanisms(1.25);
    assert_eq!(
        restored
            .get_root_object(10)
            .unwrap()
            .transform()
            .borrow()
            .position()
            .y,
        116.
    );
    // The plate releases its lock only after starting its linked CVD's lock.
    assert!(restored.mechanism_input_locked());
    assert_eq!(restored.take_mechanism_sounds(), vec!["Wg001"]);
    restored.update_mechanisms(0.);
    assert!(!restored.mechanism_input_locked());
    assert_eq!(
        restored.interact_mechanism(0, &Vec3::new(0., 123., 0.)),
        None
    );
    restored.snapshot_mechanisms(&mut saved);
    let again = self::scene(nodes);
    again.restore_mechanisms(&saved);
    again.update_mechanisms(100.);
    assert_eq!(
        again
            .get_root_object(10)
            .unwrap()
            .transform()
            .borrow()
            .position()
            .y,
        116.
    );
    assert!(!again.mechanism_input_locked());
    assert_eq!(
        saved.mechanism_states("m17", "7").unwrap()[&10].remaining,
        255
    );
}

#[test]
fn native_moving_target_uses_raw_yaw_easing_and_persists_full_position() {
    let mut mover = node(17, 34, 3);
    mover.position = Vec3::new(100., 123., 200.);
    mover.rotation = 82.;
    mover.ladder_nav_coord1.0 = 0;
    let mut gate = node(3, 22, u16::MAX);
    gate.sce_proc_id = 507;
    let nodes = vec![mover, gate];
    let scene = scene(nodes.clone());
    scene.trigger_mechanism(17);
    scene.update_mechanisms(2.);
    let halfway = scene
        .get_root_object(17)
        .unwrap()
        .transform()
        .borrow()
        .position();
    assert!((halfway.x - 156.980667).abs() < 0.0001);
    assert!((halfway.z - 218.793724).abs() < 0.0001);
    let mut saved = PersistentState::new("OpenPAL3".into());
    scene.snapshot_mechanisms(&mut saved);
    let restored = self::scene(nodes);
    restored.restore_mechanisms(&saved);
    restored.update_mechanisms(2.);
    let end = restored
        .get_root_object(17)
        .unwrap()
        .transform()
        .borrow()
        .position();
    assert_eq!(end.x, 213.961334);
    assert_eq!(end.z, 237.587448);
    assert_eq!(restored.update_mechanisms(1.), vec![507]);
    restored.trigger_mechanism(17);
    restored.update_mechanisms(4.);
    let second = restored
        .get_root_object(17)
        .unwrap()
        .transform()
        .borrow()
        .position();
    assert!((second.x - (end.x + 113.961334)).abs() < 0.0001);
}

#[test]
fn native_hazards_share_strict_cooldown_and_disabled_hammer_keeps_phase_and_height() {
    let mut hammer = node(5, 28, u16::MAX);
    hammer.position = Vec3::new(0., 10., 0.);
    hammer.ladder_nav_coord1 = (1, 145);
    let nodes = vec![hammer.clone(), ScnNode { index: 6, ..hammer }];
    let scene = scene(nodes.clone());
    cache_player(&scene, Vec3::new(0., 10., 0.));
    let actor = scene.get_role_entity(0).unwrap();
    attach_bounds(&actor, Vec3::new(-1., 0., -1.), Vec3::new(1., 1., 1.));
    for id in [5, 6] {
        attach_bounds(
            &scene.get_root_object(id).unwrap(),
            Vec3::new(-2., -200., -2.),
            Vec3::new(2., 200., 2.),
        );
    }
    let mut timer = 2.;
    assert_eq!(scene.update_hazard_damage(0., &mut timer), None);
    scene.trigger_mechanism(5);
    scene.trigger_mechanism(6);
    scene.update_mechanisms(0.5);
    timer = 1.2;
    assert_eq!(scene.update_hazard_damage(0., &mut timer), None);
    assert_eq!(scene.update_hazard_damage(0.001, &mut timer), Some(0.15));
    assert_eq!(scene.update_hazard_damage(0., &mut timer), None);
    let height = scene
        .get_root_object(5)
        .unwrap()
        .transform()
        .borrow()
        .position()
        .y;
    scene.trigger_mechanism(5);
    scene.update_mechanisms(0.5);
    assert_eq!(
        scene
            .get_root_object(5)
            .unwrap()
            .transform()
            .borrow()
            .position()
            .y,
        height
    );
    let mut saved = PersistentState::new("OpenPAL3".into());
    scene.snapshot_mechanisms(&mut saved);
    let restored = self::scene(nodes);
    restored.restore_mechanisms(&saved);
    assert_eq!(
        restored
            .get_root_object(5)
            .unwrap()
            .transform()
            .borrow()
            .position()
            .y,
        height
    );
    restored.trigger_mechanism(5);
    restored.update_mechanisms(0.5);
    let expected = 10. + (1.5f32.sin() + 1.) * 145. * 0.5;
    assert!(
        (restored
            .get_root_object(5)
            .unwrap()
            .transform()
            .borrow()
            .position()
            .y
            - expected)
            .abs()
            < 0.0001
    );
}

pub(crate) struct UnusedFactory;

struct UnusedRenderObject(std::cell::RefCell<VertexBuffer>);

impl radiance::rendering::RenderObject for UnusedRenderObject {
    fn update_vertices(&self, update: &dyn Fn(std::cell::RefMut<VertexBuffer>)) {
        update(self.0.borrow_mut());
    }

    fn local_aabb(&self) -> Option<([f32; 3], [f32; 3])> {
        self.0.borrow().aabb_min_max()
    }
}

impl ComponentFactory for UnusedFactory {
    fn create_texture(&self, _: &TextureDef) -> Box<dyn Texture> {
        unreachable!()
    }
    fn create_imgui_texture(
        &self,
        _: &[u8],
        _: u32,
        _: u32,
        _: u32,
        _: Option<imgui::TextureId>,
    ) -> (Box<dyn Texture>, imgui::TextureId) {
        unreachable!()
    }
    fn remove_imgui_texture(&self, _: Option<imgui::TextureId>) {
        unreachable!()
    }
    fn create_render_object(
        &self,
        vertices: VertexBuffer,
        _: Vec<u32>,
        _: &MaterialDef,
        _: bool,
    ) -> RenderObjectHandle {
        RenderObjectHandle::from_dyn(Rc::new(UnusedRenderObject(std::cell::RefCell::new(
            vertices,
        ))))
    }
    fn create_rendering_component(&self, objects: Vec<RenderObjectHandle>) -> RenderingComponent {
        let mut component = RenderingComponent::new();
        for object in objects {
            component.push_render_object(object);
        }
        component
    }
    fn create_video_player(&self) -> Box<VideoPlayer> {
        Box::new(VideoPlayer::new())
    }
    fn create_render_target(&self, _: u32, _: u32) -> Box<dyn RenderTarget> {
        unreachable!()
    }
}

pub(super) fn node(id: u16, kind: u16, target: u16) -> ScnNode {
    ScnNode {
        index: id,
        active: 1,
        remaining_triggers: 255,
        switch_state: 0,
        name: String::new(),
        w24: 0,
        w26: 0,
        position: Vec3::new(0., 10., 0.),
        rotation: 0.,
        nav_trigger_coord_min: (0, 0),
        nav_trigger_coord_max: (0, 0),
        node_type: kind,
        nav_layer: 0,
        ladder_nav_coord1: (40, if kind == 23 { 1 } else { 0 }),
        ladder_nav_coord2: (0, 0),
        ladder_switch_layer: 0,
        b49: vec![],
        w66: vec![],
        b6e: vec![],
        sce_proc_id: 0,
        d84: 0,
        b88: vec![],
        path_waypoints: vec![],
        linked_object_id: target,
        b14a: vec![0; 34],
        aabb_trigger_coord1: Vec3::new(0., 0., 0.),
        aabb_trigger_coord2: Vec3::new(0., 0., 0.),
        dw184: vec![],
        b: vec![],
    }
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH and PAL3A_ASSET_PATH"]
fn shipped_ladders_approach_climb_and_land() {
    use crate::GameType::{PAL3, PAL3A};
    use crate::openpal3::comdef::IScnSceneComponent;

    for (game, path, map, block, start_cell, end_cell, end_layer, clip) in [
        (
            PAL3,
            "PAL3_ASSET_PATH",
            "m02",
            "1",
            (236, 50),
            (230, 50),
            0,
            "c05",
        ),
        (
            PAL3,
            "PAL3_ASSET_PATH",
            "m02",
            "1",
            (230, 50),
            (236, 50),
            0,
            "c052",
        ),
        (
            PAL3,
            "PAL3_ASSET_PATH",
            "m08",
            "1a",
            (49, 38),
            (45, 48),
            1,
            "c05",
        ),
        (
            PAL3A,
            "PAL3A_ASSET_PATH",
            "m12",
            "1",
            (54, 202),
            (54, 191),
            1,
            "c05",
        ),
    ] {
        let assets = Rc::new(AssetManager::new_for_game(
            Rc::new(UnusedFactory),
            Rc::new(packfs::init_virtual_fs(
                std::path::Path::new(&std::env::var(path).unwrap()),
                None,
            )),
            game,
        ));
        let root = assets.load_scn(map, block);
        let component = root.get_component(IScnSceneComponent::uuid()).unwrap();
        component.on_loading();
        let component = component.query_interface::<IScnSceneComponent>().unwrap();
        let scene = component.inner::<ScnScene>();
        let player = scene.get_role_entity(0).unwrap();
        let controller = super::RoleController::get_role_controller(player.clone()).unwrap();
        let controller = controller.inner::<super::RoleController>();
        controller.set_active(true);
        player.load();
        let mut start = scene.nav().role_grid_position(0, start_cell).unwrap();
        start.y += 1.;
        player.transform().borrow_mut().set_position(&start);
        controller.sync_external_position(start);
        scene.set_mechanism_player(Some((player.clone(), 0)));
        assert_eq!(
            scene.interact_world(0, &start, 0),
            Some(None),
            "{map}/{block}"
        );
        assert!(
            scene.mechanism_input_locked(),
            "{map}/{block}: {:?}",
            scene.take_mechanism_notices()
        );
        assert_eq!(
            Vec3::sub(&player.transform().borrow().position(), &start).norm2(),
            0.
        );
        assert_eq!(scene.interact_world(0, &start, 0), Some(None));

        let dt = 1. / 60.;
        let mut saw_vertical_step = false;
        for _ in 0..1200 {
            let before = player.transform().borrow().position();
            let was_climbing = controller.active_animation_name() == clip;
            scene.update_mechanisms(dt);
            player.update(dt);
            if !scene.mechanism_input_locked() {
                break;
            }
            assert_eq!(controller.nav_layer(), 0, "{map}/{block}");
            let after = player.transform().borrow().position();
            if was_climbing && ((after.y - before.y).abs() - 40. * dt).abs() < 0.001 {
                assert_eq!((after.x, after.z), (before.x, before.z));
                assert_eq!((after.y - before.y).is_sign_positive(), clip == "c05");
                saw_vertical_step = true;
            }
        }
        assert!(
            saw_vertical_step,
            "{path} {map}/{block}: {}",
            controller.active_animation_name()
        );
        assert!(!scene.mechanism_input_locked(), "{map}/{block}");
        assert_eq!(controller.nav_layer(), end_layer, "{map}/{block}");
        let landed = player.transform().borrow().position();
        let destination = scene.nav().role_grid_position(end_layer, end_cell).unwrap();
        assert_eq!((landed.x, landed.z), (destination.x, destination.z));
        assert_eq!(
            landed.y,
            scene.nav().role_ground_height(end_layer, &landed) + 1.
        );
        assert!(
            (landed.y - start.y).abs() > 25.,
            "{map}/{block}: {start:?} -> {landed:?}"
        );
    }
}

#[test]
fn scripted_ladder_uses_the_world_interaction_and_respects_activity() {
    let mut ladder = node(3, 15, u16::MAX);
    ladder.position = Vec3::new(30., 80., 30.);
    ladder.sce_proc_id = 105;
    let scene = scene(vec![ladder]);
    let position = Vec3::new(10., 80., 10.);
    cache_player(&scene, position);
    assert_eq!(scene.interact_world(0, &position, 0), Some(Some(105)));
    assert!(!scene.mechanism_input_locked());
    assert_eq!(scene.interact_world(1, &position, 0), None);
    scene.get_root_object(3).unwrap().set_visible(false);
    assert_eq!(scene.interact_world(0, &position, 0), None);
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH"]
fn shipped_scripted_climb_releases_at_height_without_a_ladder_exit() {
    use crate::openpal3::comdef::IScnSceneComponent;
    let assets = Rc::new(AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    ));
    let root = assets.load_scn("m08", "1a");
    let component = root.get_component(IScnSceneComponent::uuid()).unwrap();
    component.on_loading();
    let component = component.query_interface::<IScnSceneComponent>().unwrap();
    let scene = component.inner::<ScnScene>();
    let player = scene.get_role_entity(0).unwrap();
    let controller = super::RoleController::get_role_controller(player.clone()).unwrap();
    let controller = controller.inner::<super::RoleController>();
    controller.set_active(true);
    player.load();
    let mut start = Vec3::new(-778.6038, 0., 53.642944);
    start.y = scene.nav().role_ground_height(0, &start) + 1.;
    player.transform().borrow_mut().set_position(&start);
    controller.sync_external_position(start);
    scene.set_mechanism_player(Some((player.clone(), 0)));
    assert_eq!(scene.interact_world(0, &start, 0), Some(Some(113)));
    assert!(!scene.begin_script_climb(player.clone(), 250, 1));
    assert!(scene.begin_script_climb(player.clone(), 6, 1));
    let anchor_z = start.z + 24.;
    assert!(!scene.script_live_cell(0, 13, 38).unwrap().unwrap().walkable);
    let at = || player.transform().borrow().position();
    scene.update_mechanisms(0.5);
    let approach_end = at();
    assert!(approach_end.z > anchor_z + 1.);
    scene.update_mechanisms(0.01);
    assert_eq!(
        (at().x, at().y, at().z),
        (approach_end.x, approach_end.y, approach_end.z)
    );

    let dt = 1. / 60.;
    let mut step_count = 0;
    for _ in 0..300 {
        let before = at();
        let was_climbing = controller.active_animation_name() == "c05";
        scene.update_mechanisms(dt);
        player.update(dt);
        let after = at();
        if was_climbing {
            assert_eq!((after.x, after.z), (before.x, before.z));
            assert!((after.y - before.y - 40. * dt).abs() < 0.001);
            step_count += 1;
        }
        if !scene.climb_in_progress() {
            break;
        }
    }
    assert!(!scene.climb_in_progress());
    assert!(step_count > 15);
    assert_eq!(controller.nav_layer(), 0);
    assert!(at().y > start.y + 10.);
    assert_eq!((at().x, at().z), (approach_end.x, approach_end.z));
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH and PAL3A_ASSET_PATH"]
fn shipped_adventure_jump_crosses_an_authored_gap_and_releases_control() {
    use crate::GameType::{PAL3, PAL3A};
    use crate::openpal3::comdef::IScnSceneComponent;

    for (game, path, map, block, source, gap, destination, clip) in [
        (
            PAL3,
            "PAL3_ASSET_PATH",
            "m01",
            "1",
            (241, 160),
            (240, 164),
            (239, 170),
            "c04",
        ),
        (
            PAL3A,
            "PAL3A_ASSET_PATH",
            "m16",
            "3",
            (12, 174),
            (13, 178),
            (13, 181),
            "c05",
        ),
    ] {
        let assets = Rc::new(AssetManager::new_for_game(
            Rc::new(UnusedFactory),
            Rc::new(packfs::init_virtual_fs(std::env::var(path).unwrap(), None)),
            game,
        ));
        let root = assets.load_scn(map, block);
        let component = root.get_component(IScnSceneComponent::uuid()).unwrap();
        component.on_loading();
        let component = component.query_interface::<IScnSceneComponent>().unwrap();
        let scene = component.inner::<ScnScene>();
        let player = scene.get_role_entity(0).unwrap();
        let controller = super::RoleController::get_role_controller(player.clone()).unwrap();
        let controller = controller.inner::<super::RoleController>();
        controller.set_active(true);
        player.load();
        {
            let nav = scene.script_mutable_navigation().unwrap();
            let slot = nav.grid(0).unwrap().object_at(source);
            assert_eq!(
                slot.and_then(|slot| nav.object(usize::from(slot)))
                    .map(|object| object.predicate.kind),
                Some(44),
                "{map}/{block} source cell {source:?}"
            );
            assert!(!nav.cell(0, gap.0, gap.1).unwrap().walkable);
        }
        let mut start = scene.nav().role_grid_position(0, source).unwrap();
        start.y += 1.;
        player.transform().borrow_mut().set_position(&start);
        controller.sync_external_position(start);
        let target = scene.nav().role_grid_position(0, destination).unwrap();
        root.camera_mut()
            .transform_mut()
            .set_position(&Vec3::new(target.x, target.y + 250., target.z - 1.))
            .look_at(&target);
        let size = [800., 600.];
        let mouse = [400., 300.];
        let pick = scene.field_pointer(controller, (size, mouse)).unwrap();
        assert!(matches!(
            pick.target,
            super::scene::FieldPointerTarget::Jump
        ));
        let goal = pick.hover_steering.expect("the click should pick ground");
        let near_landing = |point: &Vec3| (point.x - target.x).hypot(point.z - target.z) < 1.;
        assert!(near_landing(&goal));
        assert!(
            !scene
                .field_mouse_route(controller, goal)
                .is_some_and(|route| route.first().is_some_and(near_landing)),
            "{map}/{block}: left-click movement must not cross the authored gap"
        );
        assert!(
            !scene.traversal_in_progress(),
            "preview must not start a jump"
        );
        assert!(
            scene.begin_mouse_jump(player.clone(), size, mouse),
            "{map}/{block}: model={}, layer={}",
            controller.model_name(),
            controller.nav_layer(),
        );
        assert_eq!(controller.active_animation_name(), clip);
        assert!(!scene.begin_mouse_jump(player.clone(), size, mouse));
        assert!(!scene.begin_keyboard_jump(player.clone()));
        let mut peak = start.y;
        for _ in 0..180 {
            scene.update_mechanisms(1. / 60.);
            player.update(1. / 60.);
            peak = peak.max(player.transform().borrow().position().y);
            if !scene.traversal_in_progress() {
                break;
            }
        }
        assert!(!scene.mechanism_input_locked(), "{map}/{block}");
        assert!(peak > start.y.max(target.y) + 40., "{map}/{block}: {peak}");
        let end = player.transform().borrow().position();
        assert_eq!(controller.nav_layer(), 0);
        assert!(
            (end.x - target.x).hypot(end.z - target.z) < 1. && (end.y - target.y - 1.).abs() < 0.1,
            "{map}/{block}: {end:?}, wanted {target:?}"
        );
    }
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH"]
fn shipped_pal3_bishan_mouse_picks_walkable_lotus_pads() {
    use crate::openpal3::comdef::IScnSceneComponent;

    let assets = Rc::new(AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    ));
    let root = assets.load_scn("m01", "1");
    let component = root.get_component(IScnSceneComponent::uuid()).unwrap();
    component.on_loading();
    let scene = component.inner::<ScnScene>();
    let player = scene.get_role_entity(0).unwrap();
    let owner = super::RoleController::get_role_controller(player.clone()).unwrap();
    let controller = owner.inner::<super::RoleController>();
    controller.set_active(true);
    player.load();
    let start = Vec3::new(1033.2666, 121.000175, 777.8845);
    player.transform().borrow_mut().set_position(&start);
    controller.sync_external_position(start);
    scene.initialize_player_camera(start);

    for cell in [(238, 213), (238, 215), (235, 218)] {
        let pad = scene.nav().role_grid_position(0, cell).unwrap();
        root.camera_mut().transform_mut().look_at(&pad);
        let hit = scene
            .field_pointer(controller, ([800., 600.], [400., 300.]))
            .unwrap();
        let super::scene::FieldPointerTarget::Ground(Some(goal)) = hit.target else {
            panic!("the pad should be a ground target: {cell:?}");
        };
        assert!(
            (goal.x - pad.x).hypot(goal.z - pad.z) < 1. && (goal.y - pad.y).abs() < 0.1,
            "click aimed at {pad:?} picked {goal:?}"
        );
        let route = scene.field_mouse_route(controller, goal).unwrap();
        let end = route.first().unwrap();
        assert!((end.x - pad.x).hypot(end.z - pad.z) < 1.);
    }
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH"]
fn shipped_pal3_slot5_jump_zone_and_nearby_interactions() {
    use crate::openpal3::comdef::IScnSceneComponent;
    let assets = Rc::new(AssetManager::new_for_game(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
        crate::GameType::PAL3,
    ));
    let root = assets.load_scn("m01", "1");
    let component = root.get_component(IScnSceneComponent::uuid()).unwrap();
    component.on_loading();
    let scene = component.query_interface::<IScnSceneComponent>().unwrap();
    let scene = scene.inner::<ScnScene>();
    let position = Vec3::new(497.05197, 121.000046, -934.40186);
    let origin = scene.nav_origin(0).unwrap();
    let cell = (
        ((position.x - origin.x) / 12.) as i32,
        ((position.z - origin.z) / 12.) as i32,
    );
    let nav = scene.script_mutable_navigation().unwrap();
    let kind = |cell| {
        nav.grid(0)
            .and_then(|grid| grid.object_at(cell))
            .and_then(|slot| nav.object(usize::from(slot)))
            .map(|object| object.predicate.kind)
    };
    let scn = crate::openpal3::loaders::scn_loader::scn_load_from_file(
        assets.vfs(),
        "/scene/m01/1.scn",
        crate::GameType::PAL3,
    );
    let mut nearby = scn
        .nodes
        .iter()
        .filter_map(|node| {
            let distance = (node.position.x - position.x).hypot(node.position.z - position.z);
            (distance < 250.).then_some((
                distance,
                node.index,
                node.node_type,
                node.name.clone(),
                node.sce_proc_id,
            ))
        })
        .collect::<Vec<_>>();
    nearby.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut zones = Vec::new();
    for x in 0..320 {
        for z in 0..320 {
            if kind((x, z)) == Some(44) {
                if let Some(point) = scene.nav().role_grid_position(0, (x, z)) {
                    zones.push(((point.x - position.x).hypot(point.z - position.z), (x, z)));
                }
            }
        }
    }
    zones.sort_by(|a, b| a.0.total_cmp(&b.0));
    assert_eq!(cell, (194, 68));
    assert!(
        nearby
            .iter()
            .any(|(distance, index, kind, _, _)| *distance < 100. && *index == 10 && *kind == 29)
    );
    assert!(
        zones
            .first()
            .is_some_and(|(distance, _)| (550. ..560.).contains(distance))
    );
    let xa = scn.nodes.iter().find(|node| node.index == 15).unwrap();
    assert_eq!(
        (
            xa.node_type,
            xa.name.as_str(),
            xa.sce_proc_id,
            xa.active,
            xa.remaining_triggers
        ),
        (24, "XA", 0, 1, 1)
    );
    let point = scene.nav().role_grid_position(0, (213, 110)).unwrap();
    assert!((xa.position.x - point.x).hypot(xa.position.z - point.z) < 200.);
    assert!(scene.get_root_object(15).is_some());
}

#[test]
#[ignore = "requires PAL3A_ASSET_PATH"]
fn shipped_pal3a_loot_interacts_on_its_nav_layer_and_grants_catalog_items() {
    use crate::{GameType::PAL3A, openpal3::comdef::IScnSceneComponent};
    use common::store_ext::StoreExt2;

    let assets = Rc::new(AssetManager::new_for_game(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3A_ASSET_PATH").unwrap(),
            None,
        )),
        PAL3A,
    ));
    let root = assets.load_scn("m12", "1");
    let component = root.get_component(IScnSceneComponent::uuid()).unwrap();
    component.on_loading();
    let component = component.query_interface::<IScnSceneComponent>().unwrap();
    let scene = component.inner::<ScnScene>();
    let player = scene.get_role_entity(0).unwrap();
    let controller = super::RoleController::get_role_controller(player.clone()).unwrap();
    let controller = controller.inner::<super::RoleController>();
    controller.set_active(true);
    player.load();
    scene.set_mechanism_player(Some((player.clone(), 0)));

    let mut save = PersistentState::new(PAL3A.app_name().into());
    scene.snapshot_mechanisms(&mut save);
    let initial = save.mechanism_states("m12", "1").unwrap();
    for id in [16, 17] {
        assert_eq!(initial[&id].layer, Some(0), "object {id}");
    }

    let mut old_states = initial.clone();
    for id in [16, 17] {
        old_states.get_mut(&id).unwrap().layer = Some(0x100);
    }
    save.set_mechanism_states("m12", "1", old_states);

    let catalog = assets.stats_data();
    let bubble = assets
        .vfs()
        .read_to_end("/basedata/basedata/ui/combat/dialog.tga")
        .unwrap();
    let bubble = image::load_from_memory_with_format(&bubble, image::ImageFormat::Tga)
        .unwrap()
        .to_rgba8();
    assert!(bubble.width() >= 206 && bubble.height() >= 73);
    for role in ["NGH", "WH", "WPX", "XX", "LYG"] {
        for reaction in ["OPEN_TBOX", "FAIL_TBOX", "DEST_TBOX", "OPEN_OBJ"] {
            for variant in 0..3 {
                let key = format!("{role}_{reaction}{variant}");
                assert!(assets.pal3a_chest_dialogue(&key).is_some(), "{key}");
            }
        }
    }
    for (id, start, items) in [
        (16, Vec3::new(-1280.6392, 91.65468, 602.5266), &[6209][..]),
        (17, Vec3::new(1515.3608, 91.65468, 602.5266), &[6115][..]),
        (
            21,
            Vec3::new(159.36084, 91.65461, -1329.4734),
            &[84018, 6204, 6233, 6355, 6207, 6116],
        ),
    ] {
        scene.restore_mechanisms(&save);
        let target = scene.get_root_object(id).unwrap();
        let center = target.transform().borrow().position();
        player
            .transform()
            .borrow_mut()
            .set_position(&start)
            .look_at(&center);
        controller.sync_external_position(start);
        assert_eq!(
            scene.interact_world(0, &start, 0),
            Some(None),
            "object {id}"
        );
        let mut reactions = Vec::new();
        for _ in 0..600 {
            let roll = if reactions.is_empty() { 0 } else { 20 };
            scene.update_mechanisms_with_rng(1. / 60., &mut || roll);
            scene.draw_chest_reactions(|text, _| {
                if !reactions.iter().any(|seen| seen == text) {
                    reactions.push(text.to_owned());
                }
            });
            player.update(1. / 60.);
            if !scene.mechanism_input_locked() {
                break;
            }
        }
        assert!(!scene.mechanism_input_locked(), "object {id}");
        let rewards = scene.take_pickup_rewards();
        assert_eq!(
            rewards,
            items.iter().map(|&item| (item, 0)).collect::<Vec<_>>(),
            "object {id}",
        );
        for (item, _) in rewards {
            assert!(save.grant_world_item(item, &catalog), "object {id}: {item}");
        }
        if id == 21 {
            assert_eq!(
                reactions,
                ["NGH_OPEN_TBOX0", "NGH_OPEN_OBJ2"]
                    .map(|key| assets.pal3a_chest_dialogue(key).unwrap())
            );
            for _ in 0..60 {
                scene.update_mechanisms_with_rng(1. / 60., &mut || 0);
            }
            scene.draw_chest_reactions(|_, _| panic!("expired chest reaction"));
        } else {
            assert!(reactions.is_empty(), "object {id}");
        }
    }
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH"]
fn shipped_pal3_slot5_loot_settles_when_authored_target_is_off_walkable_terrain() {
    use crate::openpal3::comdef::IScnSceneComponent;
    let assets = Rc::new(AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    ));
    let root = assets.load_scn("m01", "1");
    let component = root.get_component(IScnSceneComponent::uuid()).unwrap();
    component.on_loading();
    let component = component.query_interface::<IScnSceneComponent>().unwrap();
    let scene = component.inner::<ScnScene>();
    let player = scene.get_role_entity(0).unwrap();
    let controller = super::RoleController::get_role_controller(player.clone()).unwrap();
    let controller = controller.inner::<super::RoleController>();
    controller.set_active(true);
    player.load();
    scene.set_mechanism_player(Some((player.clone(), 0)));
    let origin = scene.nav_origin(0).unwrap();
    for (id, start, item) in [
        (83, Vec3::new(586.2549, 121., -699.97205), 8101),
        (15, Vec3::new(742.2549, 121., -302.97205), 83001),
    ] {
        let target = scene
            .get_root_object(id)
            .unwrap()
            .transform()
            .borrow()
            .position();
        let cell = (
            ((target.x - origin.x) / 12.) as i32,
            ((target.z - origin.z) / 12.) as i32,
        );
        assert!(
            scene
                .nav()
                .get(0, cell.0, cell.1)
                .unwrap()
                .distance_to_border
                <= 1,
            "{id}"
        );
        player.transform().borrow_mut().set_position(&start);
        controller.sync_external_position(start);
        assert_eq!(scene.interact_world(0, &start, 0), Some(None), "{id}");
        for _ in 0..600 {
            scene.update_mechanisms(1. / 60.);
            player.update(1. / 60.);
            if !scene.mechanism_input_locked() {
                break;
            }
        }
        assert!(!scene.mechanism_input_locked(), "{id}");
        assert_eq!(scene.take_pickup_rewards(), [(item, 0)], "{id}");
        assert!(!scene.get_root_object(id).unwrap().visible(), "{id}");
        let settled = player.transform().borrow().position();
        let x = ((settled.x - origin.x) / 12.) as i32;
        let z = ((settled.z - origin.z) / 12.) as i32;
        let nav = scene.script_mutable_navigation().unwrap();
        assert!(
            nav.cell(0, x, z).is_some_and(|cell| cell.walkable),
            "{id}: pickup stranded the player at {settled:?}, NAV cell ({x}, {z}) = {:?}, object = {:?}",
            nav.cell(0, x, z),
            nav.grid(0).unwrap().object_at((x, z)),
        );
        drop(nav);
        let back = Vec3::normalized(&Vec3::new(start.x - settled.x, 0., start.z - settled.z));
        assert!(
            scene
                .player_movement_target(
                    0,
                    settled,
                    back,
                    1. / 60.,
                    Some(200.),
                    false,
                    Some(controller)
                )
                .is_some(),
            "{id}: cannot walk back from {settled:?} toward {start:?}"
        );
        scene.update_mechanisms(1.);
        assert!(scene.take_pickup_rewards().is_empty());
    }
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH"]
fn shipped_pal3_f_near_jump_zone_rejects_distant_xa_without_walking() {
    use crate::openpal3::comdef::IScnSceneComponent;
    let assets = Rc::new(AssetManager::new_for_game(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
        crate::GameType::PAL3,
    ));
    let root = assets.load_scn("m01", "1");
    let component = root.get_component(IScnSceneComponent::uuid()).unwrap();
    component.on_loading();
    let scene = component.query_interface::<IScnSceneComponent>().unwrap();
    let scene = scene.inner::<ScnScene>();
    let player = scene.get_role_entity(0).unwrap();
    let controller = super::RoleController::get_role_controller(player.clone()).unwrap();
    let controller = controller.inner::<super::RoleController>();
    controller.set_active(true);
    player.load();
    let mut start = scene.nav().role_grid_position(0, (213, 110)).unwrap();
    start.y += 1.;
    player.transform().borrow_mut().set_position(&start);
    controller.sync_external_position(start);
    scene.set_mechanism_player(Some((player.clone(), 0)));
    assert_eq!(scene.interact_world(0, &start, 0), None);
    assert!(!scene.mechanism_input_locked());
    for _ in 0..600 {
        scene.update_mechanisms(1. / 60.);
        player.update(1. / 60.);
    }
    assert!(!scene.mechanism_input_locked());
    let end = player.transform().borrow().position();
    let rewards = scene.take_pickup_rewards();
    assert!(Vec3::sub(&end, &start).norm() < 0.001);
    assert!(rewards.is_empty());
    assert_eq!(controller.state(), super::RoleState::Idle);
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH"]
fn shipped_pal3_keyboard_jump_uses_role_facing_and_releases_control() {
    use crate::openpal3::comdef::IScnSceneComponent;
    let assets = Rc::new(AssetManager::new_for_game(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
        crate::GameType::PAL3,
    ));
    let root = assets.load_scn("m01", "1");
    let component = root.get_component(IScnSceneComponent::uuid()).unwrap();
    component.on_loading();
    let scene = component.query_interface::<IScnSceneComponent>().unwrap();
    let scene = scene.inner::<ScnScene>();
    let player = scene.get_role_entity(0).unwrap();
    let controller = super::RoleController::get_role_controller(player.clone()).unwrap();
    let controller = controller.inner::<super::RoleController>();
    controller.set_active(true);
    player.load();
    let mut start = scene.nav().role_grid_position(0, (241, 160)).unwrap();
    start.y += 1.;
    let target = scene.nav().role_grid_position(0, (239, 170)).unwrap();
    player
        .transform()
        .borrow_mut()
        .set_position(&start)
        .look_at(&Vec3::new(target.x, start.y, target.z));
    controller.sync_external_position(start);
    assert!(scene.begin_keyboard_jump(player.clone()));
    for _ in 0..180 {
        scene.update_mechanisms(1. / 60.);
        player.update(1. / 60.);
        if !scene.traversal_in_progress() {
            break;
        }
    }
    assert!(!scene.mechanism_input_locked());
    let end = player.transform().borrow().position();
    assert!((end.x - start.x).hypot(end.z - start.z) > 60.);
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH"]
fn shipped_m15_carry_ride_tracks_a_changed_controlled_role() {
    use crate::openpal3::comdef::IScnSceneComponent;

    let assets = Rc::new(AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    ));
    let root = assets.load_scn("m15", "c1");
    let component = root.get_component(IScnSceneComponent::uuid()).unwrap();
    component.on_loading();
    let component = component.query_interface::<IScnSceneComponent>().unwrap();
    let scene = component.inner::<ScnScene>();
    let platform = scene.get_root_object(37).unwrap();
    let deck = || platform.transform().borrow().position();
    let initial = deck();
    let player = scene.get_role_entity(0).unwrap();
    let next = scene.get_role_entity(1).unwrap();
    for role in [&player, &next] {
        let controller = super::RoleController::get_role_controller(role.clone()).unwrap();
        let controller = controller.inner::<super::RoleController>();
        controller.set_active(true);
        controller.set_nav_layer(0);
        role.load();
    }

    player.transform().borrow_mut().set_position(&initial);
    scene.set_mechanism_player(Some((player.clone(), 0)));
    for _ in 0..60 {
        scene.update_mechanisms(1. / 60.);
        if deck().y > initial.y + 1. {
            break;
        }
    }
    let before = deck();
    assert!(before.y > initial.y + 1.);
    assert!(Vec3::sub(&player.transform().borrow().position(), &before).norm() < 0.001);
    scene.set_mechanism_player(Some((next.clone(), 0)));
    scene.update_mechanisms(1.);
    let after = deck();
    assert!(after.y > before.y + 1.);
    assert!(Vec3::sub(&next.transform().borrow().position(), &after).norm() < 0.001);
    scene.update_mechanisms(8.);
    for _ in 0..180 {
        scene.update_mechanisms(1. / 60.);
        if !scene.traversal_in_progress() {
            break;
        }
    }
    let controller = super::RoleController::get_role_controller(next.clone()).unwrap();
    assert_eq!(controller.inner::<super::RoleController>().nav_layer(), 1);
    assert!(!scene.mechanism_input_locked());
    assert!(Vec3::sub(&player.transform().borrow().position(), &before).norm() < 0.001);
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH"]
fn shipped_m15_carry_idle_role_change_retires_board_and_exit_walks() {
    use crate::openpal3::comdef::IScnSceneComponent;

    let assets = Rc::new(AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    ));
    let root = assets.load_scn("m15", "c1");
    let component = root.get_component(IScnSceneComponent::uuid()).unwrap();
    component.on_loading();
    let component = component.query_interface::<IScnSceneComponent>().unwrap();
    let scene = component.inner::<ScnScene>();
    let platform = scene.get_root_object(37).unwrap();
    let deck = || platform.transform().borrow().position();
    let start = deck();
    let player = scene.get_role_entity(0).unwrap();
    let next = scene.get_role_entity(1).unwrap();
    for role in [&player, &next] {
        let controller = super::RoleController::get_role_controller(role.clone()).unwrap();
        let controller = controller.inner::<super::RoleController>();
        controller.set_active(true);
        controller.set_nav_layer(0);
        role.load();
    }

    let origin = scene.nav_origin(0).unwrap();
    let x = ((start.x - origin.x) / 12.) as i32;
    let z = ((start.z - origin.z) / 12.) as i32;
    let contact = {
        let nav = scene.script_mutable_navigation().unwrap();
        let grid = nav.grid(0).unwrap();
        let slot = grid.object_at((x, z)).unwrap();
        (x - 4..=x + 4)
            .find(|&col| (col - x).abs() >= 2 && grid.object_at((col, z)) == Some(slot))
            .unwrap()
    };
    let source = scene.nav().role_grid_position(0, (contact, z)).unwrap();
    let source = Vec3::new(source.x, start.y, source.z);
    player.transform().borrow_mut().set_position(&source);
    scene.set_mechanism_player(Some((player.clone(), 0)));
    scene.update_mechanisms(1. / 60.);
    assert!(scene.mechanism_input_locked());
    let before_board_switch = player.transform().borrow().position();
    let before_ride = next.transform().borrow().position();

    scene.set_mechanism_player(Some((next.clone(), 0)));
    scene.update_mechanisms(1. / 60.);
    let assert_position = |actual: Vec3, expected: Vec3| {
        assert!(
            Vec3::sub(&actual, &expected).norm() < 0.001,
            "{actual:?} != {expected:?}"
        );
    };
    assert_position(player.transform().borrow().position(), before_board_switch);
    assert_position(next.transform().borrow().position(), before_ride);
    assert_position(deck(), start);
    scene.update_mechanisms(8.);
    let top = deck();
    assert!(top.y > start.y + 100.);
    assert_position(next.transform().borrow().position(), top);
    let controller = super::RoleController::get_role_controller(next.clone()).unwrap();
    assert_eq!(controller.inner::<super::RoleController>().nav_layer(), 1);
    assert!(scene.mechanism_input_locked());

    scene.set_mechanism_player(Some((player.clone(), 0)));
    scene.update_mechanisms(1. / 60.);
    assert!(!scene.mechanism_input_locked());
    assert_position(player.transform().borrow().position(), before_board_switch);
    assert_position(next.transform().borrow().position(), top);
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH"]
fn shipped_m15_carry_platform_boards_on_contact_and_returns_on_the_other_layer() {
    use crate::openpal3::comdef::IScnSceneComponent;

    let assets = Rc::new(AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    ));
    let root = assets.load_scn("m15", "c1");
    let component = root.get_component(IScnSceneComponent::uuid()).unwrap();
    component.on_loading();
    let component = component.query_interface::<IScnSceneComponent>().unwrap();
    let scene = component.inner::<ScnScene>();
    let player = scene.get_role_entity(0).unwrap();
    let controller = super::RoleController::get_role_controller(player.clone()).unwrap();
    let controller = controller.inner::<super::RoleController>();
    controller.set_active(true);
    player.load();
    let platform = scene.get_root_object(37).unwrap();
    let initial = platform.transform().borrow().position();
    let mut saved = PersistentState::new("OpenPAL3".into());
    let cell_at = |layer, pos: Vec3| {
        let origin = scene.nav_origin(layer).unwrap();
        (
            ((pos.x - origin.x) / 12.) as i32,
            ((pos.z - origin.z) / 12.) as i32,
        )
    };
    let slot = scene
        .script_mutable_navigation()
        .unwrap()
        .grid(0)
        .unwrap()
        .object_at(cell_at(0, initial))
        .unwrap();
    for (layer, landing_cell) in [(0, (75, 95)), (1, (45, 107))] {
        let start = platform.transform().borrow().position();
        let source_cell = cell_at(layer, start);
        let destination = 1 - layer;
        let landing = scene
            .nav()
            .role_grid_position(destination, landing_cell)
            .unwrap();
        let dest_cell = cell_at(destination, start);
        let contact = {
            let nav = scene.script_mutable_navigation().unwrap();
            let grid = nav.grid(layer).unwrap();
            let (x, z) = source_cell;
            assert_eq!(grid.object_at(source_cell), Some(slot));
            ((x - 4)..=(x + 4))
                .map(|x| (x, z))
                .find(|&c| (x - c.0).abs() >= 2 && grid.object_at(c) == Some(slot))
                .unwrap()
        };
        let tick = |dt| {
            scene.set_mechanism_player(Some((player.clone(), controller.nav_layer())));
            scene.update_mechanisms(dt);
            player.update(dt);
        };
        let mut source = scene.nav().role_grid_position(layer, contact).unwrap();
        source.y = start.y;
        controller.set_nav_layer(layer);
        player.transform().borrow_mut().set_position(&source);
        controller.sync_external_position(source);
        assert!(scene.test_ladder(layer, &source).is_none());
        tick(0.);
        assert!(!scene.traversal_in_progress());
        tick(1. / 60.);
        assert!(scene.mechanism_input_locked());
        for _ in 0..90 {
            tick(1. / 60.);
            let role = player.transform().borrow().position();
            if (role.x - start.x).hypot(role.z - start.z) < 0.01 {
                break;
            }
        }
        assert!((player.transform().borrow().position().x - start.x).abs() < 0.01);
        tick(4.);
        let halfway = platform.transform().borrow().position();
        assert!((halfway.y - start.y).abs() > 100.);
        assert_eq!(player.transform().borrow().position().y, halfway.y);
        assert_eq!(controller.nav_layer(), layer);
        {
            let nav = scene.script_mutable_navigation().unwrap();
            assert_eq!(nav.grid(layer).unwrap().object_at(source_cell), Some(slot));
            assert_ne!(
                nav.grid(destination).unwrap().object_at(dest_cell),
                Some(slot)
            );
        }
        tick(4.);
        let end = platform.transform().borrow().position();
        assert!((halfway.y - (start.y + end.y) * 0.5).abs() < 0.01);
        assert_eq!(controller.nav_layer(), destination);
        assert!(scene.mechanism_input_locked());
        {
            let nav = scene.script_mutable_navigation().unwrap();
            assert_ne!(nav.grid(layer).unwrap().object_at(source_cell), Some(slot));
            assert_eq!(
                nav.grid(destination).unwrap().object_at(dest_cell),
                Some(slot)
            );
        }
        for _ in 0..180 {
            tick(1. / 60.);
            if !scene.traversal_in_progress() {
                break;
            }
        }
        assert!(!scene.mechanism_input_locked());
        let role = player.transform().borrow().position();
        assert!(
            (role.x - landing.x).hypot(role.z - landing.z) < 0.01,
            "{role:?} != {landing:?}"
        );
        assert!((role.y - landing.y - 1.).abs() < 0.01);
        tick(1. / 60.);
        assert!(!scene.traversal_in_progress());
        scene.snapshot_mechanisms(&mut saved);
        let restored_state: PersistentState =
            serde_json::from_slice(&serde_json::to_vec(&saved).unwrap()).unwrap();
        let restored_root = assets.load_scn("m15", "c1");
        let restored_component = restored_root
            .get_component(IScnSceneComponent::uuid())
            .unwrap();
        restored_component.on_loading();
        let restored = restored_component.inner::<ScnScene>();
        restored.restore_mechanisms(&restored_state);
        let restored_position = restored
            .get_root_object(37)
            .unwrap()
            .transform()
            .borrow()
            .position();
        let restored_nav = restored.script_mutable_navigation().unwrap();
        assert_eq!(
            restored_nav.object(usize::from(slot)).unwrap().layer,
            destination
        );
        assert_eq!(
            restored_nav.grid(destination).unwrap().object_at(dest_cell),
            Some(slot)
        );
        assert_ne!(
            restored_nav.grid(layer).unwrap().object_at(source_cell),
            Some(slot)
        );
        let expected = if destination == 0 { initial } else { end };
        assert!((restored_position.y - expected.y).abs() < 0.01);
        assert!(!restored.traversal_in_progress());
    }
    assert!((platform.transform().borrow().position().y - initial.y).abs() < 10.);
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH"]
fn shipped_m15_carry_platforms_reach_both_landings() {
    use crate::openpal3::comdef::IScnSceneComponent;

    let assets = Rc::new(AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    ));
    for (block, id, initial_layer, landings) in [
        ("a", 4, 0, [(47, 46), (3, 15)]),
        ("c", 3, 1, [(13, 76), (28, 106)]),
        ("c1", 7, 1, [(12, 46), (29, 16)]),
    ] {
        let root = assets.load_scn("m15", block);
        let component = root.get_component(IScnSceneComponent::uuid()).unwrap();
        component.on_loading();
        let scene = component.inner::<ScnScene>();
        let player = scene.get_role_entity(0).unwrap();
        let owner = super::RoleController::get_role_controller(player.clone()).unwrap();
        let controller = owner.inner::<super::RoleController>();
        controller.set_active(true);
        player.load();
        let platform = scene.get_root_object(id).unwrap();
        for layer in [initial_layer, 1 - initial_layer] {
            let center = platform.transform().borrow().position();
            let origin = scene.nav_origin(layer).unwrap();
            let x = ((center.x - origin.x) / 12.) as i32;
            let z = ((center.z - origin.z) / 12.) as i32;
            let nav = scene.script_mutable_navigation().unwrap();
            let grid = nav.grid(layer).unwrap();
            let contact = (-8..=8)
                .flat_map(|dx| (-8..=8).map(move |dz| (dx, dz)))
                .filter(|&(dx, dz)| {
                    grid.object_at((x + dx, z + dz))
                        .and_then(|slot| nav.object(usize::from(slot)))
                        .is_some_and(|object| {
                            object.predicate.kind == 40
                                && object.position.x == center.x
                                && object.position.z == center.z
                        })
                })
                .min_by_key(|&(dx, dz)| dx * dx + dz * dz)
                .expect("platform should intersect its live NAV layer");
            drop(nav);
            let mut start = scene
                .nav()
                .role_grid_position(layer, (x + contact.0, z + contact.1))
                .unwrap();
            start.y = center.y + 1.;
            controller.set_nav_layer(layer);
            controller.sync_carried_position(start);
            player.transform().borrow_mut().set_position(&start);
            let mut crossed_outside_grid = false;
            for frame in 0..900 {
                scene.set_mechanism_player(Some((player.clone(), controller.nav_layer())));
                scene.update_mechanisms(1. / 60.);
                player.update(1. / 60.);
                if frame == 0 {
                    assert!(scene.traversal_in_progress(), "M15/{block} layer {layer}");
                } else if !scene.traversal_in_progress() {
                    break;
                }
                if block == "a" && layer == 0 && controller.nav_layer() == 1 {
                    let pos = player.transform().borrow().position();
                    if pos.x < scene.nav_origin(1).unwrap().x {
                        crossed_outside_grid = true;
                        assert_eq!(pos.y, platform.transform().borrow().position().y);
                    }
                }
            }
            if block == "a" && layer == 0 {
                assert!(crossed_outside_grid);
            }
            assert!(!scene.traversal_in_progress(), "M15/{block} layer {layer}");
            assert_eq!(controller.nav_layer(), 1 - layer, "M15/{block}");
            let landing = scene
                .nav()
                .role_grid_position(1 - layer, landings[1 - layer])
                .unwrap();
            let pos = player.transform().borrow().position();
            assert!(
                (pos.x - landing.x).hypot(pos.z - landing.z) < 0.1
                    && (pos.y - landing.y - 1.).abs() < 0.1,
                "M15/{block} layer {layer}: {pos:?} != {landing:?} + 1"
            );
        }
    }
}

fn scene(nodes: Vec<ScnNode>) -> ScnScene {
    scene_with_nav(
        nodes,
        "m17",
        NavFile {
            version: 1,
            maps: vec![],
            unknown2: vec![],
        },
        crate::GameType::PAL3,
    )
}

fn scene_with_nav(nodes: Vec<ScnNode>, cpk: &str, nav: NavFile, game: crate::GameType) -> ScnScene {
    scene_with_nav_on(CoreScene::create(), nodes, cpk, nav, game)
}

fn scene_with_nav_on(
    scene: crosscom::ComRc<radiance::comdef::IScene>,
    nodes: Vec<ScnNode>,
    cpk: &str,
    nav: NavFile,
    game: crate::GameType,
) -> ScnScene {
    scene.add_entity(CoreEntity::create("ROLE_0".into(), true));
    for node in &nodes {
        let entity = CoreEntity::create(format!("OBJECT_{}", node.index), true);
        entity.transform().borrow_mut().set_position(&node.position);
        scene.add_entity(entity);
    }
    let assets = Rc::new(AssetManager::new_for_game(
        Rc::new(UnusedFactory),
        Rc::new(mini_fs::MiniFs::new(true)),
        game,
    ));
    ScnScene::new(
        scene,
        &assets,
        cpk,
        "7",
        ScnFile {
            cpk_name: cpk.into(),
            scn_name: "7".into(),
            scn_base_name: "7".into(),
            scene_type: 0,
            is_night: false,
            skybox_id: 0,
            roles: vec![],
            nodes,
        },
        nav,
    )
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH"]
fn shipped_pal3_field_barrier_needs_the_controlled_role_and_clears_live_navigation() {
    verify_shipped_pal3_field_barrier("m01", "2", 4, 0, "We026", false);
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH"]
#[cfg(not(vita))]
fn shipped_pal3_field_barrier_poison_fog_waits_for_particles_to_drain() {
    verify_shipped_pal3_field_barrier("m16", "5", 20, 1, "We027", true);
}

fn verify_shipped_pal3_field_barrier(
    map: &str,
    block: &str,
    id: u16,
    required_role: i32,
    break_sound: &str,
    fog: bool,
) {
    use super::RoleController;
    use crate::{GameType, openpal3::comdef::IScnSceneComponent};

    let vfs = Rc::new(packfs::init_virtual_fs(
        std::env::var("PAL3_ASSET_PATH").unwrap(),
        None,
    ));
    let assets = Rc::new(AssetManager::new_for_game(
        Rc::new(UnusedFactory),
        vfs.clone(),
        GameType::PAL3,
    ));
    let authored = crate::openpal3::loaders::scn_loader::scn_load_from_file(
        &vfs,
        format!("/scene/{map}/{block}.scn"),
        GameType::PAL3,
    );
    let (slot, node) = authored
        .nodes
        .iter()
        .enumerate()
        .find(|(_, node)| node.index == id)
        .unwrap();
    assert_eq!(
        (node.node_type, node.ladder_nav_coord1.0, node.nav_layer),
        (12, required_role, 0)
    );
    assert_eq!(node.name == "+0", fog);

    let core = assets.load_scn(map, block);
    let owner = core.get_component(IScnSceneComponent::uuid()).unwrap();
    let scene = owner.inner::<ScnScene>();
    scene.set_type37_global_switch(Some(false));
    core.load();
    let barrier = scene.get_root_object(i32::from(id)).unwrap();
    assert!(barrier.visible());
    let origin = scene.nav_min_coord(0);
    let cell = |p: Vec3| {
        (
            ((p.x - origin.x) / 12.) as i32,
            ((p.z - origin.z) / 12.) as i32,
        )
    };
    let center = cell(node.position);
    let collision_cell = {
        let nav = scene.script_mutable_navigation().unwrap();
        (center.0 - 4..=center.0 + 4)
            .flat_map(|x| (center.1 - 4..=center.1 + 4).map(move |z| (x, z)))
            .find(|&(x, z)| {
                nav.cell(0, x, z)
                    .is_some_and(|p| p.clearance > 1 && !p.walkable)
                    && nav.interaction_line_visible(0, (x, z), (x, z), slot)
            })
            .expect("intact barrier should block an otherwise walkable cell")
    };
    let admitted_pose = |distances: &[f32]| {
        let nav = scene.script_mutable_navigation().unwrap();
        distances
            .iter()
            .flat_map(|&d| [(d, 0.), (-d, 0.), (0., d), (0., -d)])
            .find_map(|(x, z)| {
                let mut pos = Vec3::new(node.position.x + x, node.position.y, node.position.z + z);
                let from = cell(pos);
                if !nav.cell(0, from.0, from.1).is_some_and(|c| c.walkable)
                    || !nav.interaction_line_visible(0, from, center, slot)
                {
                    return None;
                }
                pos.y = scene.get_height(0, (from.0 as f32, from.1 as f32)) + 1.;
                Some(pos)
            })
            .expect("walkable interaction pose")
    };
    let near = admitted_pose(&[24., 30., 35.]);
    let far = admitted_pose(&[48., 55., 60.]);
    let blocked = |scene: &ScnScene| {
        !scene
            .script_mutable_navigation()
            .unwrap()
            .cell(0, collision_cell.0, collision_cell.1)
            .unwrap()
            .walkable
    };

    #[cfg(not(vita))]
    if fog {
        for _ in 0..200 {
            scene.advance_scene_emitters_for_test(0.05);
        }
    }

    if !fog {
        let mut rect = [center.0, center.1, center.0, center.1];
        let original_owner = {
            let mut nav = scene.script_mutable_navigation_mut().unwrap();
            let obstacle = (0..authored.nodes.len())
                .find(|&i| {
                    i != slot
                        && nav.object(i).is_some_and(|object| {
                            !object.predicate.pass_state && !matches!(object.predicate.kind, 5 | 22)
                        })
                })
                .expect("independent blocking object");
            let grid = nav.grid_mut(0).unwrap();
            let original_owner = grid.object_at(center).unwrap_or(u8::MAX);
            grid.write_rectangle(&mut rect, u8::try_from(obstacle).unwrap());
            assert!(!nav.interaction_line_visible(0, cell(far), center, slot));
            original_owner
        };
        let player = scene.get_role_entity(required_role).unwrap();
        player.transform().borrow_mut().set_position(&far);
        let owner = RoleController::get_role_controller(player.clone()).unwrap();
        owner.inner::<RoleController>().set_active(true);
        scene.set_mechanism_player(Some((player, 0)));
        assert_eq!(scene.interact_mechanism(0, &far), Some(None));
        assert_eq!(
            scene.take_mechanism_notices(),
            [assets.field_notice("outdist").unwrap()]
        );
        assert!(blocked(scene) && !scene.mechanism_input_locked());
        scene
            .script_mutable_navigation_mut()
            .unwrap()
            .grid_mut(0)
            .unwrap()
            .write_rectangle(&mut rect, original_owner);
    }

    for role in [1 - required_role, required_role] {
        let player = scene.get_role_entity(role).unwrap();
        let position = if role == required_role { far } else { near };
        player.transform().borrow_mut().set_position(&position);
        let role_owner = RoleController::get_role_controller(player.clone()).unwrap();
        let controller = role_owner.inner::<RoleController>();
        controller.set_active(true);
        scene.set_mechanism_player(Some((player.clone(), 0)));
        assert_eq!(scene.interact_mechanism(0, &position), Some(None));
        assert!(blocked(scene));
        if role != required_role {
            assert_eq!(
                scene.take_mechanism_notices(),
                [assets.field_notice("cantopen").unwrap()]
            );
            assert!(!scene.mechanism_input_locked());
            assert!(scene.take_mechanism_sounds().is_empty());
            continue;
        }
        assert!(scene.mechanism_input_locked());
        assert_ne!(controller.active_animation_name(), "c07");
        scene.update_mechanisms(0.05);
        let approached = player.transform().borrow().position();
        assert!(
            Vec3::sub(&approached, &node.position).norm() < Vec3::sub(&far, &node.position).norm()
        );
        for _ in 0..30 {
            if controller.active_animation_name() == "c07" {
                break;
            }
            scene.update_mechanisms(0.02);
        }
        assert_eq!(controller.active_animation_name(), "c07");
        scene.update_mechanisms(0.01);
        assert!(scene.take_mechanism_sounds().is_empty());
        player.update(10.);
        player.update(0.01);
        scene.update_mechanisms(0.01);
        assert_eq!(scene.take_mechanism_sounds(), [break_sound]);
        assert!(barrier.visible() && blocked(scene));
        assert!(!scene.mechanism_input_locked());
        barrier.update(10.);
        scene.update_mechanisms(0.01);
        #[cfg(not(vita))]
        if fog {
            assert!(barrier.visible() && blocked(scene));
            for _ in 0..200 {
                if !barrier.visible() {
                    break;
                }
                scene.advance_scene_emitters_for_test(0.05);
                scene.update_mechanisms(0.05);
            }
        }
        assert!(!barrier.visible() && !blocked(scene));
        assert!(scene.take_mechanism_sounds().is_empty());
        assert_eq!(scene.interact_mechanism(0, &near), None);
    }

    let mut state = PersistentState::new("PAL3".into());
    scene.snapshot_mechanisms(&mut state);
    let restored = assets.load_scn(map, block);
    let component = restored.get_component(IScnSceneComponent::uuid()).unwrap();
    let scene = component.inner::<ScnScene>();
    scene.set_type37_global_switch(Some(false));
    restored.load();
    assert!(blocked(scene));
    scene.restore_mechanisms(&state);
    assert!(!scene.get_root_object(i32::from(id)).unwrap().visible() && !blocked(scene));
}

#[test]
#[ignore = "requires PAL3A_ASSET_PATH"]
fn shipped_pal3a_opcode_187_rewinds_q01_door_and_keeps_it_stopped() {
    use crate::openpal3::comdef::IScnSceneComponent;

    let assets = Rc::new(AssetManager::new_for_game(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3A_ASSET_PATH").unwrap(),
            None,
        )),
        crate::GameType::PAL3A,
    ));
    let core = assets.load_scn("q01", "q01");
    core.load();
    let component = core.get_component(IScnSceneComponent::uuid()).unwrap();
    let scene = component.inner::<ScnScene>();
    let (door, animated, _) = scene.open_door(3).unwrap();
    assert!(animated);
    let position = door.transform().borrow().position();
    let duration = super::cvd_entity::animation_duration(&door);
    door.update(duration);
    assert!(ScnScene::door_animation_finished(&door));
    assert!(!scene.reset_animated_door(0xffff));
    assert!(scene.reset_animated_door(3));
    door.update(duration);
    assert!(!ScnScene::door_animation_finished(&door));
    let restored = door.transform().borrow().position();
    assert_eq!(
        [restored.x, restored.y, restored.z],
        [position.x, position.y, position.z]
    );
    assert!(door.visible());
    scene.open_door(3).unwrap();
    door.update(duration);
    assert!(ScnScene::door_animation_finished(&door));
    core.unload();
}

#[test]
#[ignore = "requires PAL3A_ASSET_PATH"]
fn shipped_pal3a_opcode_164_models_follow_lei_yuange_and_clear() {
    let assets = Rc::new(AssetManager::new_for_game(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3A_ASSET_PATH").unwrap(),
            None,
        )),
        crate::GameType::PAL3A,
    ));
    let core = CoreScene::create();
    let anchor = assets
        .load_role("105", "C01", "ROLE_4".into(), false)
        .unwrap();
    core.add_entity(anchor.clone());
    let controller = super::RoleController::get_role_controller(anchor.clone()).unwrap();
    let controller = controller.inner::<super::RoleController>();
    controller.set_active(true);
    let top = controller.collision_bounds().unwrap().1.y;
    core.load();
    let scene = ScnScene::new(
        core.clone(),
        &assets,
        "q02",
        "qn08",
        ScnFile {
            cpk_name: "q02".into(),
            scn_name: "qn08".into(),
            scn_base_name: "qn08".into(),
            scene_type: 0,
            is_night: false,
            skybox_id: 0,
            roles: vec![],
            nodes: vec![],
        },
        NavFile {
            version: 1,
            maps: vec![],
            unknown2: vec![],
        },
    );
    let visible_slots = || {
        core.entities()
            .into_iter()
            .filter(|entity| entity.name().starts_with("PAL3A_PAPER_SPIRIT_") && entity.visible())
            .collect::<Vec<_>>()
    };
    for (mode, lift) in [(0, -6.), (1, 6.)] {
        for slot in 0..3 {
            scene.set_paper_spirit(mode, slot);
            let visible = visible_slots();
            assert_eq!(visible.len(), 1);
            let spirit = &visible[0];
            assert_eq!(spirit.name(), format!("PAL3A_PAPER_SPIRIT_{slot}"));
            assert!(spirit.get_rendering_component().is_some());
            assert!((spirit.transform().borrow().position().y - (top + lift)).abs() < 0.001);
        }
    }
    anchor
        .transform()
        .borrow_mut()
        .set_position(&Vec3::new(8., 13., -5.));
    controller.set_native_yaw(73.);
    scene.update_paper_spirit();
    let spirit = visible_slots().pop().unwrap();
    let transform = spirit.transform();
    let transform = transform.borrow();
    let position = transform.position();
    assert_eq!((position.x, position.z), (8., -5.));
    assert!((position.y - (13. + top + 6.)).abs() < 0.001);
    assert!((transform.matrix()[0][2] - anchor.transform().borrow().matrix()[0][2]).abs() < 0.001);
    drop(transform);

    scene.set_paper_spirit(2, 3);
    assert_eq!(visible_slots().len(), 1);
    controller.set_active(false);
    scene.set_paper_spirit(1, 0);
    assert_eq!(visible_slots()[0].name(), spirit.name());
    scene.set_paper_spirit(0, 3);
    assert!(visible_slots().is_empty());
    core.unload();
}

#[test]
fn locked_camera_follows_a_model_less_object_when_following_is_enabled() {
    let core = CoreScene::create();
    let assets = Rc::new(AssetManager::new_for_game(
        Rc::new(UnusedFactory),
        Rc::new(mini_fs::MiniFs::new(true)),
        crate::GameType::PAL3,
    ));
    let mut focus = node(60, 0, u16::MAX);
    focus.active = 0;
    focus.position = Vec3::new(100., -20., 80.);
    let scene = ScnScene::new(
        core.clone(),
        &assets,
        "Q05",
        "Q05",
        ScnFile {
            cpk_name: "Q05".into(),
            scn_name: "Q05".into(),
            scn_base_name: "Q05".into(),
            scene_type: 0,
            is_night: false,
            skybox_id: 0,
            roles: vec![],
            nodes: vec![focus.clone()],
        },
        NavFile {
            version: 1,
            maps: vec![],
            unknown2: vec![],
        },
    );
    let eye = || core.camera().transform().position();
    let player = Vec3::new_zeros();
    scene.initialize_player_camera(player);
    let starting_eye = eye();
    scene.focus_camera_object(player, 60);
    scene.set_camera_following(player, false);
    scene.update_locked_camera(player, 1.);
    assert!(Vec3::sub(&eye(), &starting_eye).norm() < 0.001);
    scene.set_camera_following(player, true);
    scene.update_locked_camera(player, 1.);
    assert!(Vec3::sub(&eye(), &Vec3::add(&starting_eye, &focus.position)).norm() < 0.001);
}

#[test]
fn mechanism_links_wait_for_completion_and_survive_scene_restore() {
    let switch = node(9, 23, 3);
    let mut platform = node(3, 22, u16::MAX);
    platform.sce_proc_id = 507;
    let scene = scene(vec![switch.clone(), platform.clone()]);
    scene.trigger_mechanism(9);
    assert_eq!(scene.switch_state(9), 1);
    assert!(scene.update_mechanisms(1.).is_empty());
    let height = || {
        scene
            .get_root_object(3)
            .unwrap()
            .transform()
            .borrow()
            .position()
            .y
    };
    assert_eq!(height(), 10.);
    assert!(scene.update_mechanisms(0.5).is_empty());
    assert_eq!(height(), 25.);
    let mut saved = PersistentState::new("OpenPAL3".into());
    scene.snapshot_mechanisms(&mut saved);
    let restored = self::scene(vec![switch, platform]);
    restored.restore_mechanisms(&saved);
    assert_eq!(restored.switch_state(9), 1);
    assert_eq!(restored.update_mechanisms(0.5), vec![507]);
    assert_eq!(
        restored
            .get_root_object(3)
            .unwrap()
            .transform()
            .borrow()
            .position()
            .y,
        40.
    );
    assert!(restored.update_mechanisms(1.).is_empty());
}

#[test]
fn obj_not_load_skips_only_listed_scene_object_restoration_in_both_titles() {
    for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
        let nodes = vec![node(9, 23, u16::MAX), node(10, 23, u16::MAX)];
        let nav = || NavFile {
            version: 1,
            maps: vec![],
            unknown2: vec![],
        };
        let original = scene_with_nav(nodes.clone(), "m17", nav(), game);
        original.trigger_mechanism(9);
        original.trigger_mechanism(10);
        original.get_root_object(9).unwrap().set_visible(false);
        original.get_root_object(10).unwrap().set_visible(false);
        let mut saved = PersistentState::new(game.app_name().into());
        original.snapshot_mechanisms(&mut saved);

        let restored = scene_with_nav(nodes.clone(), "m17", nav(), game);
        restored.restore_mechanisms_excluding(&saved, &[9, -1, 256]);
        assert_eq!(restored.switch_state(9), 0);
        assert_eq!(restored.switch_state(10), 1);
        assert!(restored.get_root_object(9).unwrap().visible());
        assert!(!restored.get_root_object(10).unwrap().visible());

        let next = scene_with_nav(nodes, "m17", nav(), game);
        next.restore_mechanisms(&saved);
        assert_eq!(next.switch_state(9), 1);
        assert!(!next.get_root_object(9).unwrap().visible());
    }
}

#[test]
fn flower_switch_toggles_only_the_raw_state_live_and_in_saved_scene_data() {
    for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
        let scene = scene_with_nav(
            vec![node(22, 23, u16::MAX)],
            "m16",
            NavFile {
                version: 1,
                maps: vec![],
                unknown2: vec![],
            },
            game,
        );
        assert_eq!(scene.toggle_flower_switch(22), Some(1));
        assert_eq!(scene.toggle_flower_switch(22), Some(0));
        assert_eq!(scene.toggle_flower_switch(99), None);
        assert_eq!(scene.switch_state(22), 0);
        let mut state = PersistentState::new(game.app_name().into());
        scene.snapshot_mechanisms(&mut state);
        assert_eq!(
            state.mechanism_states("m16", "7").unwrap()[&22].remaining,
            255
        );
        assert_eq!(state.toggle_scene_switch("m16", "7", 22), Some(1));
        assert_eq!(state.toggle_scene_switch("m16", "7", 22), Some(0));
        assert_eq!(state.toggle_scene_switch("m16", "7", 99), None);
        assert_eq!(state.toggle_scene_switch("m16", "8", 22), None);
        assert_eq!(
            state.mechanism_states("m16", "7").unwrap()[&22].remaining,
            255
        );
    }
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH and PAL3A_ASSET_PATH"]
fn shipped_flower_switch_exists_only_in_pal3_m16_4() {
    use crate::{GameType, openpal3::comdef::IScnSceneComponent};

    for (game, variable, exists) in [
        (GameType::PAL3, "PAL3_ASSET_PATH", true),
        (GameType::PAL3A, "PAL3A_ASSET_PATH", false),
    ] {
        let assets = Rc::new(AssetManager::new_for_game(
            Rc::new(UnusedFactory),
            Rc::new(packfs::init_virtual_fs(
                std::env::var(variable).unwrap(),
                None,
            )),
            game,
        ));
        let root = assets.load_scn("m16", "4");
        let component = root.get_component(IScnSceneComponent::uuid()).unwrap();
        let scene = component.inner::<ScnScene>();
        assert_eq!(scene.toggle_flower_switch(22).is_some(), exists);
        if exists {
            assert_eq!(scene.switch_state(22), 1);
        }
    }
}

#[test]
fn mechanism_self_links_are_deferred_instead_of_recursing() {
    let scene = scene(vec![node(9, 23, 9)]);
    scene.trigger_mechanism(9);
    assert_eq!(scene.switch_state(9), 1);
    scene.update_mechanisms(1.);
    assert_eq!(scene.switch_state(9), 0);
    scene.update_mechanisms(1.);
    assert_eq!(scene.switch_state(9), 1);
}

#[test]
fn mechanism_interaction_respects_layer_distance_and_runtime_visibility() {
    let mut switch = node(9, 23, u16::MAX);
    switch.ladder_nav_coord1 = (1, 2);
    switch.sce_proc_id = 500;
    let scene = scene(vec![switch]);
    let near = Vec3::new(0., 10., 0.);
    assert_eq!(scene.interact_mechanism(1, &near), None);
    assert_eq!(scene.interact_mechanism(0, &Vec3::new(201., 10., 0.)), None);
    assert_eq!(scene.interact_mechanism(0, &near), Some(Some(500)));
    assert_eq!(scene.switch_state(9), 0);
    scene.get_root_object(9).unwrap().set_visible(false);
    assert_eq!(scene.interact_mechanism(0, &near), None);
    scene.trigger_mechanism(9);
    assert_eq!(scene.switch_state(9), 1);
}

#[test]
fn mechanism_quarter_turn_chain_waits_for_each_rotation_and_does_not_run_object_procs() {
    let mut first = node(2, 7, 3);
    first.rotation = 180.;
    first.sce_proc_id = 500;
    let scene = scene(vec![first, node(3, 7, 4), node(4, 7, u16::MAX)]);
    scene.trigger_mechanism(2);
    assert!(scene.update_mechanisms(1.).is_empty());
    let mut saved = PersistentState::new("OpenPAL3".into());
    scene.snapshot_mechanisms(&mut saved);
    let states = saved.mechanism_states("m17", "7").unwrap();
    assert_eq!(states[&2].native.as_ref().unwrap().rotation, 210.);
    assert_eq!(states[&3].native.as_ref().unwrap().rotation, 0.);
    assert_eq!(states[&3].native.as_ref().unwrap().rotation_target, None);
    assert!(scene.update_mechanisms(2.).is_empty());
    scene.snapshot_mechanisms(&mut saved);
    let states = saved.mechanism_states("m17", "7").unwrap();
    assert_eq!(states[&2].native.as_ref().unwrap().rotation, 270.);
    assert_eq!(
        states[&3].native.as_ref().unwrap().rotation_target,
        Some(90.)
    );
    assert_eq!(states[&4].native.as_ref().unwrap().rotation_target, None);
    assert!(scene.update_mechanisms(3.).is_empty());
    scene.snapshot_mechanisms(&mut saved);
    assert_eq!(
        saved.mechanism_states("m17", "7").unwrap()[&4]
            .native
            .as_ref()
            .unwrap()
            .rotation_target,
        Some(90.)
    );
}

fn gate_nav() -> NavFile {
    NavFile {
        version: 1,
        maps: vec![NavMap {
            layer_triggers: None,
            max_coord: Vec3::new(80., 0., 20.),
            min_coord: Vec3::new(0., 0., 0.),
            width: 3,
            height: 1,
            map: vec![vec![
                NavMapPoint {
                    height: 0.,
                    distance_to_border: 0x0200,
                },
                NavMapPoint {
                    height: 0.,
                    distance_to_border: 0x0301,
                },
                NavMapPoint {
                    height: 0.,
                    distance_to_border: 0x0205,
                },
            ]],
        }],
        unknown2: vec![],
    }
}

#[test]
fn nav_procedures_require_fresh_contact_with_a_trigger_node() {
    for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
        let nodes = [1, 3]
            .into_iter()
            .map(|x| {
                let mut trigger = node(x as u16, 14, u16::MAX);
                trigger.nav_trigger_coord_min = (x, 0);
                trigger.nav_trigger_coord_max = (if x == 1 { 2 } else { x }, 0);
                trigger.sce_proc_id = 100;
                trigger
            })
            .collect();
        let mut nav = gate_nav();
        nav.maps[0].width = 4;
        nav.maps[0].map[0].push(NavMapPoint {
            height: 0.,
            distance_to_border: 0x0200,
        });
        let scene = scene_with_nav(nodes, "m01", nav, game);
        scene.load_objects_for_test();
        let poll = |x| {
            let position = scene.nav_coord_to_scene_coord(0, x, 0.25);
            scene.poll_nav_trigger(0, &position)
        };
        assert_eq!(poll(1.25), Some(100));
        assert_eq!(poll(2.25), None);
        assert_eq!(poll(3.25), Some(100)); // A different node may share the procedure.
        assert_eq!(poll(3.25), None);
        assert_eq!(poll(0.25), None); // Leaving the region rearms it.
        assert_eq!(poll(3.25), Some(100));
    }
}

#[test]
fn native_path_terrain_keeps_cost_separate_from_legacy_overrides() {
    use super::ScriptPathObject;
    let mut nav = gate_nav();
    nav.maps[0].map[0][0].distance_to_border = 0xa55a0100;
    nav.maps.extend(gate_nav().maps);
    let scene = scene_with_nav(vec![], "m01", nav, crate::GameType::PAL3);
    let nav = scene.nav();
    assert_eq!(nav.get(0, 0, 0).unwrap().distance_to_border, 2);
    let cell = nav.script_path_cell(0, 0, 0, None).unwrap();
    assert!(!cell.walkable);
    assert_eq!(cell.clearance, 0);
    let cell = nav
        .script_path_cell(
            0,
            0,
            0,
            Some(ScriptPathObject {
                active: true,
                kind: 5,
                pass_state: true,
                substate: 0,
            }),
        )
        .unwrap();
    assert!(cell.walkable);
    assert_eq!(cell.clearance, 0);

    nav.set_script_group_passable(2, true);
    assert_eq!(nav.script_path_cell(0, 2, 0, None).unwrap().clearance, 5);
    nav.set_script_group_passable(2, false);
    assert!(!nav.script_path_cell(0, 2, 0, None).unwrap().walkable);
    nav.set_script_group_passable(2, true);
    assert_eq!(nav.script_path_cell(0, 2, 0, None).unwrap().clearance, 2);
    assert_eq!(nav.script_path_cell(1, 2, 0, None).unwrap().clearance, 5);
    assert_eq!(nav.get(0, 2, 0).unwrap().distance_to_border, 5);
    for group in [-1, 256] {
        nav.set_script_group_passable(group, false);
        assert_eq!(nav.script_path_cell(0, 2, 0, None).unwrap().clearance, 2);
    }
}

#[test]
#[ignore = "requires PAL3_SCRIPT_TERRAIN_ORACLE from local original NAV mutations"]
fn native_path_terrain_matches_original_group_history() {
    use super::{ScriptPathObject, scene::Nav};
    let oracle: serde_json::Value = serde_json::from_slice(
        &std::fs::read(std::env::var("PAL3_SCRIPT_TERRAIN_ORACLE").unwrap()).unwrap(),
    )
    .unwrap();
    let width = oracle["width"].as_u64().unwrap() as usize;
    let height = oracle["height"].as_u64().unwrap() as usize;
    let nav_file = || NavFile {
        version: 1,
        maps: oracle["source"]
            .as_array()
            .unwrap()
            .iter()
            .map(|words| NavMap {
                layer_triggers: None,
                max_coord: Vec3::new((width + 1) as f32 * 12., 0., (height + 1) as f32 * 12.),
                min_coord: Vec3::new(0., 0., 0.),
                width: width as u32,
                height: height as u32,
                map: words
                    .as_array()
                    .unwrap()
                    .chunks(width)
                    .map(|row| {
                        row.iter()
                            .map(|word| NavMapPoint {
                                height: 0.,
                                distance_to_border: word.as_u64().unwrap() as u32,
                            })
                            .collect()
                    })
                    .collect(),
            })
            .collect(),
        unknown2: vec![],
    };
    let check = |nav: &Nav, layers: &serde_json::Value| {
        for (layer, cells) in layers.as_array().unwrap().iter().enumerate() {
            for (index, expected) in cells.as_array().unwrap().iter().enumerate() {
                let object = (layer == 0 && index == 0).then_some(ScriptPathObject {
                    active: true,
                    kind: 5,
                    pass_state: true,
                    substate: 0,
                });
                let cell = nav
                    .script_path_cell(
                        layer,
                        (index % width) as i32,
                        (index / width) as i32,
                        object,
                    )
                    .unwrap();
                assert_eq!(
                    (cell.clearance, cell.walkable),
                    (
                        expected["clearance"].as_u64().unwrap() as u8,
                        expected["walkable"].as_bool().unwrap()
                    ),
                    "layer {layer}, cell {index}"
                );
            }
        }
    };
    for case in oracle["cases"].as_array().unwrap() {
        let nav = Nav::new(nav_file(), true);
        for state in case["states"].as_array().unwrap() {
            if let Some(enabled) = state["enabled"].as_bool() {
                nav.set_script_group_passable(case["group"].as_i64().unwrap() as i32, enabled);
            }
            check(&nav, &state["layers"]);
        }
    }
    for case in oracle["initializations"].as_array().unwrap() {
        let mut gate = node(31, 31, u16::MAX);
        gate.name = case["name"].as_str().unwrap().into();
        gate.nav_layer = case["layer"].as_u64().unwrap() as u16;
        gate.active = case["active"].as_u64().unwrap() as u8;
        let scene = scene_with_nav(
            vec![gate],
            case["scene"].as_str().unwrap(),
            nav_file(),
            crate::GameType::PAL3,
        );
        check(scene.nav(), &case["layers"]);
    }
}

#[test]
fn native_path_gate_terrain_tracks_activity_and_scene_restore() {
    let mut gate = node(31, 31, u16::MAX);
    gate.ladder_nav_coord1.0 = -2;
    let nodes = vec![gate];
    let scene = scene_with_nav(nodes.clone(), "m09", gate_nav(), crate::GameType::PAL3);
    let clearance = |scene: &ScnScene| {
        scene
            .nav()
            .script_path_cell(0, 2, 0, None)
            .unwrap()
            .clearance
    };
    assert_eq!(clearance(&scene), 0);
    scene.set_mechanism_active(31, false);
    assert_eq!(clearance(&scene), 2);
    scene.set_mechanism_active(31, true);
    assert_eq!(clearance(&scene), 0);
    scene.trigger_mechanism(31);
    scene.update_mechanisms(3.);
    assert_eq!(clearance(&scene), 2);
    scene.set_mechanism_active(31, true);
    scene.update_mechanisms(0.);
    assert_eq!(clearance(&scene), 0);
    scene.set_mechanism_active(31, false);
    let mut saved = PersistentState::new("OpenPAL3".into());
    scene.snapshot_mechanisms(&mut saved);
    let restored = scene_with_nav(nodes, "m09", gate_nav(), crate::GameType::PAL3);
    restored.restore_mechanisms(&saved);
    assert_eq!(clearance(&restored), 2);
    assert_eq!(restored.nav().get(0, 2, 0).unwrap().distance_to_border, 5);
}

#[test]
fn m09_group2_gate_syncs_live_mutable_navigation_across_active_restore_and_update() {
    let corridor_nav = || NavFile {
        version: 1,
        maps: vec![NavMap {
            layer_triggers: None,
            min_coord: Vec3::new(0., 0., 0.),
            max_coord: Vec3::new(48., 0., 12.),
            width: 4,
            height: 1,
            map: vec![vec![
                NavMapPoint {
                    height: 0.,
                    distance_to_border: 2,
                },
                NavMapPoint {
                    height: 0.,
                    distance_to_border: 0x0202,
                },
                NavMapPoint {
                    height: 0.,
                    distance_to_border: 0x0205,
                },
                NavMapPoint {
                    height: 0.,
                    distance_to_border: 2,
                },
            ]],
        }],
        unknown2: vec![],
    };
    let mut gate = node(31, 31, u16::MAX);
    gate.ladder_nav_coord1.0 = -2;
    let nodes = vec![gate];
    let scene = scene_with_nav(nodes.clone(), "m09", corridor_nav(), crate::GameType::PAL3);
    scene.load_objects_for_test();
    let planner = scene.script_follow_planner().unwrap();
    let live_clearance =
        |scene: &ScnScene| scene.script_live_cell(0, 2, 0).unwrap().unwrap().clearance;

    // Initial m09 group-2 gate closes clearance to 0 in live mutable navigation.
    assert_eq!(live_clearance(&scene), 0);
    assert!(!scene.script_live_line_visible(0, (0, 0), (3, 0)).unwrap());
    assert!(!planner.visible(Vec3::new(6., 0., 6.), Vec3::new(42., 0., 6.), 0));

    // Deactivating / reactivating mechanism syncs live clearances and planner visibility.
    scene.set_mechanism_active(31, false);
    assert_eq!(live_clearance(&scene), 2);
    assert!(scene.script_live_line_visible(0, (0, 0), (3, 0)).unwrap());
    assert!(planner.visible(Vec3::new(6., 0., 6.), Vec3::new(42., 0., 6.), 0));

    scene.set_mechanism_active(31, true);
    assert_eq!(live_clearance(&scene), 0);
    assert!(!scene.script_live_line_visible(0, (0, 0), (3, 0)).unwrap());

    // Triggering and completing the gate in update_mechanisms unblocks live mutable navigation.
    scene.trigger_mechanism(31);
    scene.update_mechanisms(3.);
    assert_eq!(live_clearance(&scene), 2);
    assert!(scene.script_live_line_visible(0, (0, 0), (3, 0)).unwrap());
    assert!(planner.visible(Vec3::new(6., 0., 6.), Vec3::new(42., 0., 6.), 0));

    // Restoring saved inactive gate state syncs live mutable navigation on a fresh scene.
    scene.set_mechanism_active(31, false);
    let mut saved = PersistentState::new("OpenPAL3".into());
    scene.snapshot_mechanisms(&mut saved);
    let restored = scene_with_nav(nodes, "m09", corridor_nav(), crate::GameType::PAL3);
    restored.load_objects_for_test();
    assert_eq!(live_clearance(&restored), 0);
    restored.restore_mechanisms(&saved);
    assert_eq!(live_clearance(&restored), 2);
    assert!(
        restored
            .script_live_line_visible(0, (0, 0), (3, 0))
            .unwrap()
    );
}

#[test]
fn kind22_platform_syncs_pass_state_to_live_mutable_navigation_across_raise_lower_and_restore() {
    let chasm_nav = || NavFile {
        version: 1,
        maps: vec![NavMap {
            layer_triggers: None,
            min_coord: Vec3::new(0., 0., 0.),
            max_coord: Vec3::new(36., 0., 12.),
            width: 3,
            height: 1,
            map: vec![vec![
                NavMapPoint {
                    height: 0.,
                    distance_to_border: 2,
                },
                NavMapPoint {
                    height: 0.,
                    distance_to_border: 0,
                },
                NavMapPoint {
                    height: 0.,
                    distance_to_border: 2,
                },
            ]],
        }],
        unknown2: vec![],
    };
    let mut platform = node(22, 22, u16::MAX);
    platform.position = Vec3::new(18., 0., 6.);
    platform.ladder_nav_coord1.0 = 30;
    let nodes = vec![platform];
    let model = super::script_path::ScriptLoadedModel {
        kind: 2,
        bounds: Some(super::script_footprint::ScriptPathBox {
            transform: radiance::math::Mat44::new_identity(),
            size: Vec3::new(12., 10., 12.),
        }),
    };

    for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
        let scene = scene_with_nav(nodes.clone(), "m01", chasm_nav(), game);
        scene.set_script_object_model_for_test(0, model.clone());
        scene.finish_script_initial_navigation_for_test();
        let planner = scene.script_follow_planner().unwrap();

        // Lowered kind-22 platform (`pass_state == false`) leaves chasm cell (1, 0) impassable.
        assert!(!scene.script_live_line_visible(0, (0, 0), (2, 0)).unwrap());
        assert!(!planner.visible(Vec3::new(6., 0., 6.), Vec3::new(30., 0., 6.), 0));

        // Raising the platform syncs `PassState(1)` and opens the chasm cell.
        scene.trigger_mechanism(22);
        scene.update_mechanisms(2.);
        assert!(scene.script_live_line_visible(0, (0, 0), (2, 0)).unwrap());
        assert!(planner.visible(Vec3::new(6., 0., 6.), Vec3::new(30., 0., 6.), 0));

        // Restoring saved raised state syncs `PassState(1)` onto a fresh scene.
        let mut saved = PersistentState::new("OpenPAL3".into());
        scene.snapshot_mechanisms(&mut saved);
        let restored = scene_with_nav(nodes.clone(), "m01", chasm_nav(), game);
        restored.set_script_object_model_for_test(0, model.clone());
        restored.finish_script_initial_navigation_for_test();
        assert!(
            !restored
                .script_live_line_visible(0, (0, 0), (2, 0))
                .unwrap()
        );
        restored.restore_mechanisms(&saved);
        assert!(
            restored
                .script_live_line_visible(0, (0, 0), (2, 0))
                .unwrap()
        );

        // Lowering the platform syncs `PassState(0)` and closes the chasm cell again.
        scene.trigger_mechanism(22);
        scene.update_mechanisms(2.);
        assert!(!scene.script_live_line_visible(0, (0, 0), (2, 0)).unwrap());
        assert!(!planner.visible(Vec3::new(6., 0., 6.), Vec3::new(30., 0., 6.), 0));
    }
}

#[test]
fn type37_global_switch_owner_binds_initial_pass_state_and_restores_from_type23() {
    let chasm_nav = || NavFile {
        version: 1,
        maps: vec![NavMap {
            layer_triggers: None,
            min_coord: Vec3::new(0., 0., 0.),
            max_coord: Vec3::new(36., 0., 12.),
            width: 3,
            height: 1,
            map: vec![vec![
                NavMapPoint {
                    height: 0.,
                    distance_to_border: 2,
                },
                NavMapPoint {
                    height: 0.,
                    distance_to_border: 0,
                },
                NavMapPoint {
                    height: 0.,
                    distance_to_border: 2,
                },
            ]],
        }],
        unknown2: vec![],
    };
    let mut bridge = node(37, 37, u16::MAX);
    bridge.position = Vec3::new(18., 0., 6.);
    let mut switch = node(23, 23, u16::MAX);
    switch.position = Vec3::new(100., 0., 100.);
    switch.ladder_nav_coord2.0 = 1;
    let nodes = vec![bridge, switch];
    let model = super::script_path::ScriptLoadedModel {
        kind: 2,
        bounds: Some(super::script_footprint::ScriptPathBox {
            transform: radiance::math::Mat44::new_identity(),
            size: Vec3::new(12., 10., 12.),
        }),
    };

    for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
        // Unbound global switch remains fail-closed.
        let unbound = scene_with_nav(nodes.clone(), "m22", chasm_nav(), game);
        unbound.set_script_object_model_for_test(0, model.clone());
        unbound.set_script_object_model_for_test(1, model.clone());
        unbound.finish_script_initial_navigation_for_test();
        assert!(
            unbound
                .script_initial_navigation()
                .unwrap_err()
                .to_string()
                .contains("type37")
        );

        // Bound global switch `Some(false)` initializes pass_state=false (chasm impassable).
        let disabled = scene_with_nav(nodes.clone(), "m22", chasm_nav(), game);
        disabled.set_type37_global_switch(Some(false));
        disabled.set_script_object_model_for_test(0, model.clone());
        disabled.set_script_object_model_for_test(1, model.clone());
        disabled.finish_script_initial_navigation_for_test();
        assert!(
            !disabled
                .script_live_line_visible(0, (0, 0), (2, 0))
                .unwrap()
        );

        // Bound global switch `Some(true)` initializes pass_state=true (chasm passable).
        let enabled = scene_with_nav(nodes.clone(), "m22", chasm_nav(), game);
        enabled.set_type37_global_switch(Some(true));
        enabled.set_script_object_model_for_test(0, model.clone());
        enabled.set_script_object_model_for_test(1, model.clone());
        enabled.finish_script_initial_navigation_for_test();
        assert!(enabled.script_live_line_visible(0, (0, 0), (2, 0)).unwrap());

        // Triggering the type23 switch (`ladder_nav_coord2.0 == 1`) fans out to live type37
        // navigation: `switched == 1` flips `type37_global_switch` to `Some(false)` and closes chasm.
        enabled.trigger_mechanism(23);
        enabled.update_mechanisms(1.);
        assert_eq!(enabled.switch_state(23), 1);
        assert_eq!(enabled.type37_global_switch(), Some(false));
        assert!(!enabled.script_live_line_visible(0, (0, 0), (2, 0)).unwrap());

        // Snapshot persists `type37_global_switch` across JSON serialization, and restoring onto a
        // fresh initially-passable scene fans out `switched == 1` to close the chasm.
        let mut saved = PersistentState::new("OpenPAL3".into());
        enabled.snapshot_mechanisms(&mut saved);
        assert_eq!(saved.type37_global_switch(), Some(false));
        let saved: PersistentState =
            serde_json::from_str(&serde_json::to_string(&saved).unwrap()).unwrap();
        assert_eq!(saved.type37_global_switch(), Some(false));

        let restored = scene_with_nav(nodes.clone(), "m22", chasm_nav(), game);
        restored.set_type37_global_switch(Some(true));
        restored.set_script_object_model_for_test(0, model.clone());
        restored.set_script_object_model_for_test(1, model.clone());
        restored.finish_script_initial_navigation_for_test();
        assert!(
            restored
                .script_live_line_visible(0, (0, 0), (2, 0))
                .unwrap()
        );
        restored.restore_mechanisms(&saved);
        assert_eq!(restored.type37_global_switch(), Some(false));
        assert!(
            !restored
                .script_live_line_visible(0, (0, 0), (2, 0))
                .unwrap()
        );

        // Toggling the type23 switch back to `switched == 0` re-enables type37 and reopens chasm.
        restored.trigger_mechanism(23);
        restored.update_mechanisms(1.);
        assert_eq!(restored.switch_state(23), 0);
        assert_eq!(restored.type37_global_switch(), Some(true));
        assert!(
            restored
                .script_live_line_visible(0, (0, 0), (2, 0))
                .unwrap()
        );
    }
}

#[test]
fn kind7_rotating_bridge_syncs_footprint_pose_to_live_mutable_navigation_across_rotate_and_restore()
{
    let chasm_nav = || NavFile {
        version: 1,
        maps: vec![NavMap {
            layer_triggers: None,
            min_coord: Vec3::new(0., 0., 0.),
            max_coord: Vec3::new(156., 0., 156.),
            width: 13,
            height: 13,
            map: vec![
                vec![
                    NavMapPoint {
                        height: 0.,
                        distance_to_border: 0,
                    };
                    13
                ];
                13
            ],
        }],
        unknown2: vec![],
    };
    let mut bridge = node(7, 7, u16::MAX);
    bridge.position = Vec3::new(78., 0., 78.);
    bridge.rotation = 0.;
    let nodes = vec![bridge];
    let model = super::script_path::ScriptLoadedModel {
        kind: 2,
        bounds: Some(super::script_footprint::ScriptPathBox {
            transform: radiance::math::Mat44::new_identity(),
            size: Vec3::new(84., 10., 48.),
        }),
    };

    for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
        let scene = scene_with_nav(nodes.clone(), "m01", chasm_nav(), game);
        scene.set_script_object_model_for_test(0, model.clone());
        scene.finish_script_initial_navigation_for_test();

        // At 0 degrees, the bridge spans X arms (1,6)/(11,6) and leaves Z arms (6,1)/(6,11) closed.
        assert!(scene.script_live_cell(0, 1, 6).unwrap().unwrap().walkable);
        assert!(scene.script_live_cell(0, 11, 6).unwrap().unwrap().walkable);
        assert!(!scene.script_live_cell(0, 6, 1).unwrap().unwrap().walkable);
        assert!(!scene.script_live_cell(0, 6, 11).unwrap().unwrap().walkable);

        // Rotating the bridge 90 degrees erases the X arms and opens the Z arms.
        scene.trigger_mechanism(7);
        for _ in 0..20 {
            scene.update_mechanisms(0.5);
        }
        assert!(!scene.script_live_cell(0, 1, 6).unwrap().unwrap().walkable);
        assert!(!scene.script_live_cell(0, 11, 6).unwrap().unwrap().walkable);
        assert!(scene.script_live_cell(0, 6, 1).unwrap().unwrap().walkable);
        assert!(scene.script_live_cell(0, 6, 11).unwrap().unwrap().walkable);

        // Saving and restoring onto a fresh scene replays the rotated footprint onto live navigation.
        let mut saved = PersistentState::new("OpenPAL3".into());
        scene.snapshot_mechanisms(&mut saved);
        let restored = scene_with_nav(nodes.clone(), "m01", chasm_nav(), game);
        restored.set_script_object_model_for_test(0, model.clone());
        restored.finish_script_initial_navigation_for_test();
        assert!(
            restored
                .script_live_cell(0, 1, 6)
                .unwrap()
                .unwrap()
                .walkable
        );
        assert!(
            !restored
                .script_live_cell(0, 6, 1)
                .unwrap()
                .unwrap()
                .walkable
        );
        restored.restore_mechanisms(&saved);
        assert!(
            !restored
                .script_live_cell(0, 1, 6)
                .unwrap()
                .unwrap()
                .walkable
        );
        assert!(
            !restored
                .script_live_cell(0, 11, 6)
                .unwrap()
                .unwrap()
                .walkable
        );
        assert!(
            restored
                .script_live_cell(0, 6, 1)
                .unwrap()
                .unwrap()
                .walkable
        );
        assert!(
            restored
                .script_live_cell(0, 6, 11)
                .unwrap()
                .unwrap()
                .walkable
        );
    }
}

#[test]
fn scene_owned_script_object_queues_step_on_update_clear_on_restore_and_cancel_on_destroy() {
    use super::ScriptObjectTask;

    let chasm_nav = || NavFile {
        version: 1,
        maps: vec![NavMap {
            layer_triggers: None,
            min_coord: Vec3::new(0., 0., 0.),
            max_coord: Vec3::new(36., 0., 12.),
            width: 3,
            height: 1,
            map: vec![vec![
                NavMapPoint {
                    height: 0.,
                    distance_to_border: 2,
                },
                NavMapPoint {
                    height: 0.,
                    distance_to_border: 0,
                },
                NavMapPoint {
                    height: 0.,
                    distance_to_border: 2,
                },
            ]],
        }],
        unknown2: vec![],
    };
    let mut platform = node(22, 22, u16::MAX);
    platform.position = Vec3::new(18., 0., 6.);
    platform.active = 1;
    let nodes = vec![platform];
    let model = super::script_path::ScriptLoadedModel {
        kind: 2,
        bounds: Some(super::script_footprint::ScriptPathBox {
            transform: radiance::math::Mat44::new_identity(),
            size: Vec3::new(12., 10., 12.),
        }),
    };

    for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
        let scene = scene_with_nav(nodes.clone(), "m22", chasm_nav(), game);
        scene.set_script_object_model_for_test(0, model.clone());
        scene.finish_script_initial_navigation_for_test();

        assert!(!scene.script_live_line_visible(0, (0, 0), (2, 0)).unwrap());
        scene
            .enqueue_script_object_task(
                0,
                ScriptObjectTask::Wait {
                    duration: 1.0,
                    elapsed: 0.0,
                },
            )
            .unwrap();
        scene
            .enqueue_script_object_task(0, ScriptObjectTask::PassState(1))
            .unwrap();
        assert_eq!(scene.script_object_queue_len(0), Some(2));

        // Advancing less than the wait duration keeps the chasm closed.
        scene.update_mechanisms(0.5);
        assert_eq!(scene.script_object_queue_len(0), Some(2));
        assert!(!scene.script_live_line_visible(0, (0, 0), (2, 0)).unwrap());

        // Completing the wait drains PassState(1) and opens the chasm.
        scene.update_mechanisms(0.5);
        assert_eq!(scene.script_object_queue_len(0), Some(0));
        assert!(scene.script_live_line_visible(0, (0, 0), (2, 0)).unwrap());

        // restore_mechanisms clears stale queued tasks so they do not fire after reload.
        scene
            .enqueue_script_object_task(
                0,
                ScriptObjectTask::Wait {
                    duration: 0.5,
                    elapsed: 0.0,
                },
            )
            .unwrap();
        scene
            .enqueue_script_object_task(0, ScriptObjectTask::PassState(1))
            .unwrap();
        let saved = PersistentState::new("OpenPAL3".into());
        scene.restore_mechanisms(&saved);
        assert_eq!(scene.script_object_queue_len(0), Some(0));
        scene.update_mechanisms(1.0);
        assert!(!scene.script_live_line_visible(0, (0, 0), (2, 0)).unwrap());

        // destroy_script_object cancels pending owned queue entries and recovers raw terrain.
        scene
            .enqueue_script_object_task(0, ScriptObjectTask::PassState(1))
            .unwrap();
        scene.update_mechanisms(0.0);
        assert!(scene.script_live_line_visible(0, (0, 0), (2, 0)).unwrap());
        scene
            .enqueue_script_object_task(
                0,
                ScriptObjectTask::Wait {
                    duration: 1.0,
                    elapsed: 0.0,
                },
            )
            .unwrap();
        scene
            .enqueue_script_object_task(0, ScriptObjectTask::PassState(1))
            .unwrap();
        assert_eq!(scene.script_object_queue_len(0), Some(2));
        scene.destroy_script_object(0, None).unwrap();
        assert_eq!(scene.script_object_queue_len(0), Some(0));
        assert!(!scene.script_live_line_visible(0, (0, 0), (2, 0)).unwrap());
    }
}

#[test]
fn step_monsters_uses_scene_follow_planner_to_chase_around_wall_and_cancel_on_pause() {
    use crate::openpal3::loaders::scn_loader::ScnRole;
    use crate::openpal3::scene::script_movement::ScriptMotionPose;
    use crate::openpal3::scene::{MonsterAiConfig, MonsterAiState, RoleController};
    use crate::openpal3::states::persistent_state::EncounterHelpers;
    use radiance::comdef::IComponent;

    let wall_nav = || {
        // 7x5 grid: wall at x=3 for z=0..=3, opening at (3, 4).
        let mut map = vec![
            vec![
                NavMapPoint {
                    height: 0.,
                    distance_to_border: 2,
                };
                7
            ];
            5
        ];
        for row in map.iter_mut().take(4) {
            row[3].distance_to_border = 0;
        }
        NavFile {
            version: 1,
            maps: vec![NavMap {
                layer_triggers: None,
                min_coord: Vec3::new(0., 0., 0.),
                max_coord: Vec3::new(84., 0., 60.),
                width: 7,
                height: 5,
                map,
            }],
            unknown2: vec![],
        }
    };

    for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
        let monster_role = ScnRole {
            index: 10,
            b1: 2,
            name: "test".into(),
            w42: 0,
            facing: 0.,
            nav_layer: 0,
            position_x: 18.,
            position_z: 18.,
            flag_0x54: 1,
            dw58: 0,
            sce_proc_id: 0,
            dw60: 0,
            action_name: "attack".into(),
            dw74: 7301,
            dw78: 0,
            dw7c: 0,
            path_mode: 1,
            waypoint_count: 0,
            patrol_path: vec![],
            dw148: 0,
            dw14c: 0,
            move_speed: 0,
            dw154: vec![],
        };

        let core_scene = CoreScene::create();
        let player = CoreEntity::create("ROLE_0".into(), true);
        player
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(66., 1., 18.));
        core_scene.add_entity(player.clone());

        let assets = Rc::new(AssetManager::new_for_game(
            Rc::new(UnusedFactory),
            Rc::new(mini_fs::MiniFs::new(true)),
            game,
        ));
        let scn = ScnScene::new(
            core_scene,
            &assets,
            "m01",
            "1",
            ScnFile {
                cpk_name: "m01".into(),
                scn_name: "1".into(),
                scn_base_name: "1".into(),
                scene_type: 0,
                is_night: false,
                skybox_id: 0,
                roles: vec![monster_role],
                nodes: vec![],
            },
            wall_nav(),
        );
        scn.finish_script_initial_navigation_for_test();

        let monster = CoreEntity::create("ROLE_10".into(), true);
        let (rc, _) =
            super::role_controller::actor_animation_tests::fixture_for_game(monster.clone(), game);
        monster.add_component(
            crate::openpal3::comdef::IRoleController::uuid(),
            rc.query_interface::<IComponent>().unwrap(),
        );
        let controller = rc.inner::<RoleController>();
        controller.set_active(true);
        controller.set_nav_layer(0);
        controller.set_script_height_navigation(scn.nav_rc());
        let start = Vec3::new(18., 0., 18.);
        controller.set_script_pose(ScriptMotionPose {
            physical: start,
            ground: start,
            logical: Vec3::new(start.x, start.y + 1., start.z),
            previous: start,
        });
        controller.set_monster_ai(MonsterAiConfig {
            home: [18., 18.],
            return_radius: 400.,
            sight_radius: 200.,
            walk_speed: 80.,
            chase_speed: 120.,
        });
        controller.set_monster_ai_state(MonsterAiState::Chase);
        scn.register_source_role_for_test(0, monster.clone());

        let helpers = EncounterHelpers::default();
        let mut saw_detour_south = false;
        let mut crossed_wall_cell = false;
        for _ in 0..40 {
            scn.step_monsters_with_helpers(0.05, &player, 1, helpers);
            rc.query_interface::<IComponent>()
                .unwrap()
                .on_updating(0.05);
            let pos = monster.transform().borrow().position();
            if pos.z > 30. {
                saw_detour_south = true;
            }
            if pos.x >= 36. && pos.x < 48. && pos.z < 48. {
                crossed_wall_cell = true;
            }
        }
        assert!(
            saw_detour_south,
            "monster should detour south toward opening (3,4) via SceneScriptFollowPlanner"
        );
        assert!(
            !crossed_wall_cell,
            "monster must not walk straight through blocked wall cells at x=3, z<4"
        );

        // Pausing input cancels follow movement and transitions to Paused.
        scn.step_monsters_with_helpers(0.05, &player, 0, helpers);
        assert_eq!(controller.monster_ai().unwrap().1, MonsterAiState::Paused);
        let paused_pos = monster.transform().borrow().position();
        rc.query_interface::<IComponent>()
            .unwrap()
            .on_updating(0.05);
        let after_pause = monster.transform().borrow().position();
        assert!(
            Vec3::sub(&after_pause, &paused_pos).norm2() < 1e-6,
            "paused monster must not keep moving after cancel_script_movement"
        );

        let wall_edge = Vec3::new(30., 1., 18.);
        controller.sync_external_position(wall_edge);
        player.transform().borrow_mut().set_position(&start);
        controller.set_monster_ai_state(MonsterAiState::Chase);
        scn.step_monsters_with_helpers(
            0.05,
            &player,
            1,
            EncounterHelpers {
                repel: true,
                ..helpers
            },
        );
        let after_repel = monster.transform().borrow().position();
        assert_eq!([after_repel.x, after_repel.z], [wall_edge.x, wall_edge.z]);
    }
}

#[test]
fn actor_owned_script_path_and_grid_movement_handles_detour_removal_same_cell_and_unload() {
    use crate::openpal3::scene::RoleController;
    use crate::openpal3::scene::script_movement::ScriptMotionPose;
    use radiance::comdef::IComponent;

    let wall_nav = || {
        // 7x5 grid: wall at x=3 for z=0..=3, opening at (3, 4).
        let mut map = vec![
            vec![
                NavMapPoint {
                    height: 0.,
                    distance_to_border: 2,
                };
                7
            ];
            5
        ];
        for row in map.iter_mut().take(4) {
            row[3].distance_to_border = 0;
        }
        NavFile {
            version: 1,
            maps: vec![NavMap {
                layer_triggers: None,
                min_coord: Vec3::new(0., 0., 0.),
                max_coord: Vec3::new(84., 0., 60.),
                width: 7,
                height: 5,
                map,
            }],
            unknown2: vec![],
        }
    };

    for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
        let core_scene = CoreScene::create();
        let assets = Rc::new(AssetManager::new_for_game(
            Rc::new(UnusedFactory),
            Rc::new(mini_fs::MiniFs::new(true)),
            game,
        ));
        let scn = ScnScene::new(
            core_scene,
            &assets,
            "m01",
            "1",
            ScnFile {
                cpk_name: "m01".into(),
                scn_name: "1".into(),
                scn_base_name: "1".into(),
                scene_type: 0,
                is_night: false,
                skybox_id: 0,
                roles: vec![],
                nodes: vec![],
            },
            wall_nav(),
        );
        scn.finish_script_initial_navigation_for_test();

        let entity = CoreEntity::create("ROLE_5".into(), true);
        let (rc, clip) =
            super::role_controller::actor_animation_tests::fixture_for_game(entity.clone(), game);
        let comp = rc.query_interface::<IComponent>().unwrap();
        let role = rc.inner::<RoleController>();
        role.set_active(true);
        role.set_nav_layer(0);
        role.set_script_height_navigation(scn.nav_rc());
        // Verify native 412710 speed/force selection across party, NPC override, and run mode.
        role.set_script_movement_source(0xff, 25);
        assert_eq!(role.script_speed_force(1), (100., 800.));
        assert_eq!(role.script_speed_force(2), (200., 1200.));
        role.set_script_movement_source(0, 25);
        assert_eq!(role.script_speed_force(1), (25., 800.));
        role.set_script_movement_source(0, 0);
        assert_eq!(role.script_speed_force(1), (80., 800.));

        let start = Vec3::new(18., 0., 18.);
        role.set_script_pose(ScriptMotionPose {
            physical: start,
            ground: start,
            logical: Vec3::new(start.x, 1., start.z),
            previous: start,
        });

        // SCE 20 (RolePathTo): routes around wall through opening (3,4) to cell (5,1).
        role.start_script_path_move(&scn, (5, 1), 1, false);
        assert!(role.script_task_active());
        let mut saw_detour_south = false;
        let mut crossed_wall = false;
        let mut previous_forward: Option<[f32; 3]> = None;
        for _ in 0..80 {
            let before = entity.transform().borrow().position();
            comp.on_updating(0.05);
            let pos = entity.transform().borrow().position();
            let forward = role.forward_vector();
            let traveled = Vec3::sub(&pos, &before);
            if let Some(previous) = previous_forward {
                let continuity = forward[0] * previous[0] + forward[2] * previous[2];
                assert!(
                    continuity > 0.0,
                    "RolePathTo facing must not flip left and right at {pos:?} after {traveled:?}: {previous:?}, {forward:?}"
                );
            }
            if role.script_task_active()
                && traveled.x * traveled.x + traveled.z * traveled.z > 0.0001
            {
                let alignment = traveled.x * forward[0] + traveled.z * forward[2];
                assert!(
                    alignment > -0.1,
                    "RolePathTo route forward must not oppose movement at {pos:?}: {traveled:?}, {forward:?}"
                );
            }
            previous_forward = Some(forward);
            if pos.z > 30. {
                saw_detour_south = true;
            }
            if pos.x >= 36. && pos.x < 48. && pos.z < 48. {
                crossed_wall = true;
            }
            if !role.script_task_active() {
                break;
            }
        }
        assert!(
            saw_detour_south,
            "RolePathTo should detour south around wall"
        );
        assert!(
            !crossed_wall,
            "RolePathTo must not cross blocked wall cells"
        );
        assert!(
            !role.script_task_active(),
            "RolePathTo should retire on arrival"
        );
        assert!(
            role.is_active(),
            "RolePathTo must leave actor active on arrival"
        );

        if game == crate::GameType::PAL3A {
            use super::{RoleAnimationRepeatMode, RoleState};

            role.play_anim_mesh("j05".into(), clip, RoleAnimationRepeatMode::Loop);
            role.idle();
            role.start_script_clip_route(&scn, (1, 1), "j05");
            assert!(role.script_task_active());
            assert_eq!(role.active_animation_name(), "j05");
            role.start_script_clip_route(&scn, (5, 1), "missing");
            role.start_script_clip_route(&scn, (0, 0), "");
            assert_eq!(role.active_animation_name(), "j05");
            let mut saw_detour = false;
            for _ in 0..80 {
                comp.on_updating(0.05);
                saw_detour |= entity.transform().borrow().position().z > 48.;
                if !role.script_task_active() {
                    break;
                }
                assert_eq!(role.active_animation_name(), "j05");
            }
            assert!(saw_detour);
            assert!(!role.script_task_active());
            assert_eq!(role.state(), RoleState::Idle);
            assert_ne!(role.active_animation_name(), "j05");

            role.start_script_clip_route(&scn, (5, 1), "j05");
            assert!(role.script_task_active());
            let blocked = Vec3::new(42., 0., 18.);
            role.set_script_pose(ScriptMotionPose {
                physical: blocked,
                ground: blocked,
                logical: blocked,
                previous: blocked,
            });
            role.start_script_clip_route(&scn, (5, 1), "j05");
            assert!(
                !role.script_task_active(),
                "rejected route must retire work without falling back to straight movement"
            );
            assert_eq!(role.state(), RoleState::Idle);
            role.set_script_pose(ScriptMotionPose {
                physical: start,
                ground: start,
                logical: start,
                previous: start,
            });
            role.start_script_path_move(&scn, (5, 1), 1, false);
            role.fast_forward_script_movement();
        }

        // SCE 214 (RoleMoveTo): same-cell preserves existing work; far cell moves directly.
        role.start_script_back_step(15.);
        assert!(role.script_task_active());
        let pos = entity.transform().borrow().position();
        let cur_cell = ((pos.x / 12.).trunc() as i32, (pos.z / 12.).trunc() as i32);
        role.start_script_grid_move(scn.nav_origin(0).unwrap(), cur_cell, 0);
        assert!(
            role.script_task_active(),
            "same-cell RoleMoveTo must preserve existing work"
        );
        role.stop_script_work();
        role.start_script_grid_move(scn.nav_origin(0).unwrap(), (5, 4), 1);
        assert!(role.script_task_active());
        for _ in 0..40 {
            comp.on_updating(0.05);
            if !role.script_task_active() {
                break;
            }
        }
        assert!(
            !role.script_task_active(),
            "RoleMoveTo should retire on arrival"
        );

        // Mode 3 is the native backward-walking mode; movement must advance
        // while the model continues to face opposite the velocity.
        role.start_script_grid_move(scn.nav_origin(0).unwrap(), (1, 1), 2);
        for _ in 0..80 {
            let before = entity.transform().borrow().position();
            comp.on_updating(0.05);
            let pos = entity.transform().borrow().position();
            let traveled = Vec3::sub(&pos, &before);
            if traveled.x * traveled.x + traveled.z * traveled.z > 0.0001 {
                let forward = role.forward_vector();
                let alignment = traveled.x * forward[0] + traveled.z * forward[2];
                assert!(
                    alignment < 0.,
                    "mode 3 must face opposite its actual movement: {traveled:?}, {forward:?}"
                );
            }
            if !role.script_task_active() {
                break;
            }
        }
        assert!(
            !role.script_task_active(),
            "backward RoleMoveTo should retire"
        );

        // SCE 201 (RolePathOut): pending removal deactivates actor automatically on arrival.
        role.start_script_path_move(&scn, (5, 1), 1, true);
        assert!(role.script_task_active());
        for _ in 0..80 {
            comp.on_updating(0.05);
            if !role.is_active() {
                break;
            }
        }
        assert!(
            !role.is_active(),
            "RolePathOut must deactivate actor when movement completes"
        );

        // Unload drops route and clears pending removal.
        role.set_active(true);
        role.start_script_path_move(&scn, (1, 1), 1, true);
        assert!(role.script_task_active());
        comp.on_unloading();
        assert!(!role.is_active());
        assert!(!role.script_task_active());
    }
}

#[test]
fn mechanism_gate_restores_easing_then_opens_only_m09_group_two_and_fires_link_once() {
    let mut gate = node(33, 31, 15);
    gate.ladder_nav_coord1.0 = -2;
    gate.sce_proc_id = 500;
    let nodes = vec![gate, node(15, 23, u16::MAX)];
    let scene = scene_with_nav(nodes.clone(), "M09", gate_nav(), crate::GameType::PAL3);
    assert_eq!(scene.nav().get(0, 0, 0).unwrap().distance_to_border, 0);
    assert_eq!(
        scene
            .nav()
            .script_path_cell(0, 0, 0, None)
            .unwrap()
            .clearance,
        0
    );
    scene.trigger_mechanism(33);
    assert_eq!(scene.update_mechanisms(0.75), vec![500]);
    assert_eq!(scene.switch_state(15), 0);
    assert_eq!(scene.nav().get(0, 0, 0).unwrap().distance_to_border, 0);
    let mut saved = PersistentState::new("OpenPAL3".into());
    scene.snapshot_mechanisms(&mut saved);
    let saved: PersistentState =
        serde_json::from_str(&serde_json::to_string(&saved).unwrap()).unwrap();
    let restored = scene_with_nav(nodes.clone(), "m09", gate_nav(), crate::GameType::PAL3);
    restored.restore_mechanisms(&saved);
    let height = restored
        .get_root_object(33)
        .unwrap()
        .transform()
        .borrow()
        .position()
        .y;
    assert!((height - (10. - 12. * (1. - std::f32::consts::FRAC_1_SQRT_2) * 0.5)).abs() < 0.0001);
    assert!(restored.update_mechanisms(2.25).is_empty());
    assert_eq!(restored.switch_state(15), 1);
    assert_eq!(restored.nav().get(0, 0, 0).unwrap().distance_to_border, 2);
    assert_eq!(
        restored
            .nav()
            .script_path_cell(0, 0, 0, None)
            .unwrap()
            .clearance,
        2
    );
    assert_eq!(
        restored.get_distance_to_border_by_scene_coord(0, &Vec3::new(1., 0., 1.)),
        2.
    );
    assert_eq!(restored.nav().get(0, 1, 0).unwrap().distance_to_border, 0);
    assert_eq!(restored.nav().get(0, 2, 0).unwrap().distance_to_border, 5);
    assert!(!restored.get_root_object(33).unwrap().visible());
    restored.update_mechanisms(0.);
    assert_eq!(restored.switch_state(15), 1);
    let mut saved = PersistentState::new("OpenPAL3".into());
    restored.snapshot_mechanisms(&mut saved);
    let reloaded = scene_with_nav(nodes.clone(), "m09", gate_nav(), crate::GameType::PAL3);
    reloaded.restore_mechanisms(&saved);
    assert_eq!(reloaded.nav().get(0, 0, 0).unwrap().distance_to_border, 2);
    assert_eq!(
        reloaded
            .nav()
            .script_path_cell(0, 0, 0, None)
            .unwrap()
            .clearance,
        2
    );
    reloaded.trigger_mechanism(33);
    assert!(reloaded.update_mechanisms(10.).is_empty());
    assert_eq!(reloaded.switch_state(15), 1);

    let other = scene_with_nav(nodes, "m01", gate_nav(), crate::GameType::PAL3);
    other.trigger_mechanism(33);
    other.update_mechanisms(3.);
    assert_eq!(other.nav().get(0, 0, 0).unwrap().distance_to_border, 0);
}

#[test]
fn mechanism_pal3a_shares_native_objects_and_navigation_without_pal3_map_overrides() {
    let scene = scene_with_nav(
        vec![node(2, 7, u16::MAX), node(33, 31, u16::MAX)],
        "m09",
        gate_nav(),
        crate::GameType::PAL3A,
    );
    assert_eq!(scene.nav().get(0, 2, 0).unwrap().distance_to_border, 5);
    scene.trigger_mechanism(2);
    scene.trigger_mechanism(33);
    assert!(scene.update_mechanisms(10.).is_empty());
    let mut saved = PersistentState::new("PAL3A".into());
    scene.snapshot_mechanisms(&mut saved);
    assert_eq!(saved.mechanism_states("m09", "7").unwrap().len(), 2);
    assert_eq!(scene.nav().get(0, 0, 0).unwrap().distance_to_border, 0);
    assert_eq!(scene.nav().get(0, 2, 0).unwrap().distance_to_border, 5);
    assert_eq!(
        scene
            .nav()
            .script_path_cell(0, 2, 0, None)
            .unwrap()
            .clearance,
        5
    );
    let restored = scene_with_nav(
        vec![node(2, 7, u16::MAX), node(33, 31, u16::MAX)],
        "m09",
        gate_nav(),
        crate::GameType::PAL3A,
    );
    restored.restore_mechanisms(&saved);
    assert_eq!(restored.nav().get(0, 2, 0).unwrap().distance_to_border, 5);
}

#[test]
fn mechanism_gate_link_invokes_target_activation_proc_in_the_completion_tick() {
    let mut first = node(1, 31, 2);
    first.ladder_nav_coord1.0 = 6;
    let mut target = node(2, 31, u16::MAX);
    target.sce_proc_id = 501;
    let scene = scene(vec![first, target]);
    scene.trigger_mechanism(1);
    assert_eq!(scene.update_mechanisms(1.), vec![501]);
    assert!(scene.update_mechanisms(0.).is_empty());
}

#[test]
fn mechanism_gate_retriggers_repeat_immediate_proc_but_not_its_movement_or_link() {
    let mut gate = node(1, 31, 2);
    gate.ladder_nav_coord1.0 = 6;
    gate.sce_proc_id = 500;
    let scene = scene(vec![gate, node(2, 23, u16::MAX)]);
    scene.trigger_mechanism(1);
    assert_eq!(scene.take_mechanism_procs(), vec![500]);
    scene.update_mechanisms(0.5);
    scene.trigger_mechanism(1);
    assert_eq!(scene.take_mechanism_procs(), vec![500]);
    scene.update_mechanisms(0.5);
    assert_eq!(scene.switch_state(2), 1);
    scene.update_mechanisms(0.);
    scene.update_mechanisms(2.);
    assert_eq!(scene.switch_state(2), 1);
}

fn bridge_scene() -> ScnScene {
    floor_scene(7)
}

#[test]
fn linked_cvd_bridge_opens_navigation_only_after_animation_and_restores_once() {
    let scene = floor_scene(19);
    scene.update_mechanisms(0.);
    assert_eq!(scene.nav().get(0, 7, 12).unwrap().distance_to_border, 0);
    scene.trigger_mechanism(2);
    assert!(scene.mechanism_input_locked());
    scene.update_mechanisms(0.);
    assert!(!scene.mechanism_input_locked());
    assert_eq!(scene.nav().get(0, 7, 12).unwrap().distance_to_border, 2);
    assert_eq!(scene.nav().get(0, 9, 7).unwrap().distance_to_border, 0);
    assert_eq!(scene.nav().get(1, 7, 12).unwrap().distance_to_border, 0);
    let mut saved = PersistentState::new("OpenPAL3".into());
    scene.snapshot_mechanisms(&mut saved);
    let restored = floor_scene(19);
    restored.restore_mechanisms(&saved);
    assert_eq!(restored.nav().get(0, 7, 12).unwrap().distance_to_border, 2);
    restored.trigger_mechanism(2);
    assert!(!restored.mechanism_input_locked());
    restored.set_mechanism_active(2, false);
    assert_eq!(restored.nav().get(0, 7, 12).unwrap().distance_to_border, 0);
}

#[test]
fn plate_floor_has_inset_native_height_and_lowers_the_grounded_player() {
    let scene = floor_scene(29);
    let player = CoreEntity::create("test-player".into(), true);
    player
        .transform()
        .borrow_mut()
        .set_position(&Vec3::new(150., 34., 150.));
    scene.set_mechanism_player(Some((player.clone(), 0)));
    scene.set_mechanism_party_count(40);
    scene.update_mechanisms(0.);
    assert_eq!(scene.nav().get(0, 7, 7).unwrap().height, 34.);
    assert_eq!(scene.nav().get(0, 5, 7).unwrap().distance_to_border, 0);
    assert_eq!(scene.nav().get(0, 7, 2).unwrap().distance_to_border, 0);
    assert_eq!(
        scene.interact_mechanism(0, &player.transform().borrow().position()),
        Some(None)
    );
    scene.update_mechanisms(0.);
    scene.update_mechanisms(0.);
    scene.update_mechanisms(1.25);
    assert_eq!(scene.nav().get(0, 7, 7).unwrap().height, 30.5);
    assert_eq!(player.transform().borrow().position().y, 30.5);
    scene.update_mechanisms(1.25);
    assert_eq!(scene.nav().get(0, 7, 7).unwrap().height, 27.);
    assert_eq!(player.transform().borrow().position().y, 27.);
    let mut saved = PersistentState::new("OpenPAL3".into());
    scene.snapshot_mechanisms(&mut saved);
    let restored = floor_scene(29);
    restored.restore_mechanisms(&saved);
    assert_eq!(restored.nav().get(0, 7, 7).unwrap().height, 27.);
}

#[test]
fn platform_and_mover_floors_use_live_clearance_to_select_authored_ground() {
    for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
        for kind in [22, 34] {
            for ground in [0., 42.] {
                let scene = floor_scene_with_height(kind, ground, game);
                scene.update_mechanisms(0.);
                assert_eq!(scene.nav().get(0, 7, 7).unwrap().height, 10.);
                scene.nav().set_script_group_passable(0, true);
                assert_eq!(scene.nav().get(0, 7, 7).unwrap().height, ground.max(10.));
                scene.nav().set_script_group_passable(0, false);
                assert_eq!(scene.nav().get(0, 7, 7).unwrap().height, 10.);
            }
        }
    }
}

#[test]
fn native_ground_queries_truncate_cells_and_return_zero_outside_navigation() {
    for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
        let scene = floor_scene_with_height(22, 42., game);
        for cell in [(-0.5, 0.), (0., 0.), (14.999, 0.), (0., -0.5)] {
            assert_eq!(scene.get_height(0, cell), 42.);
        }
        for cell in [(-1., 0.), (0., -1.), (15., 0.), (0., 15.)] {
            assert_eq!(scene.get_height(0, cell), 0.);
        }
    }
}

#[test]
fn native_role_ground_uses_fixed_cells_and_keeps_boundary_precision() {
    let nav = super::scene::Nav::new(
        NavFile {
            version: 1,
            maps: vec![NavMap {
                layer_triggers: None,
                min_coord: Vec3::new(-12., 0., -12.),
                max_coord: Vec3::new(23., 0., 11.),
                width: 2,
                height: 1,
                map: vec![
                    [10., 20.]
                        .into_iter()
                        .map(|height| NavMapPoint {
                            height,
                            distance_to_border: 2,
                        })
                        .collect(),
                ],
            }],
            unknown2: vec![],
        },
        true,
    );
    for (x, height) in [(-1e-8, 10.), (0., 20.), (1e-8, 20.)] {
        assert_eq!(nav.role_ground_height(0, &Vec3::new(x, 999., -6.)), height,);
    }
}

#[test]
fn plate_approach_cancels_when_controlled_player_is_replaced() {
    let mut plate = node(10, 29, u16::MAX);
    plate.ladder_nav_coord1.0 = 1;
    let scene = scene(vec![plate]);
    cache_player(&scene, Vec3::new(0., 10., 0.));
    assert_eq!(
        scene.interact_mechanism(0, &Vec3::new(0., 10., 0.)),
        Some(None)
    );
    assert!(scene.mechanism_input_locked());
    scene.set_mechanism_player(None);
    scene.update_mechanisms(1.);
    assert!(!scene.mechanism_input_locked());
    assert!(scene.take_mechanism_sounds().is_empty());
}

fn floor_scene(kind: u16) -> ScnScene {
    floor_scene_with_height(kind, 0., crate::GameType::PAL3)
}

fn floor_scene_with_height(kind: u16, height: f32, game: crate::GameType) -> ScnScene {
    let mut bridge = node(2, kind, u16::MAX);
    bridge.position = Vec3::new(150., 10., 150.);
    let mut nodes = vec![];
    if kind == 22 {
        bridge.ladder_nav_coord1.1 = 1;
        bridge.ladder_nav_coord2.0 = 9;
        nodes.push(node(9, 23, u16::MAX));
    }
    nodes.push(bridge);
    let nav = NavFile {
        version: 1,
        maps: (0..2)
            .map(|_| NavMap {
                layer_triggers: None,
                min_coord: Vec3::new(0., 0., 0.),
                max_coord: Vec3::new(320., 0., 320.),
                width: 15,
                height: 15,
                map: vec![
                    vec![
                        NavMapPoint {
                            height,
                            distance_to_border: 0,
                        };
                        15
                    ];
                    15
                ],
            })
            .collect(),
        unknown2: vec![],
    };
    let scene = scene_with_nav(nodes, "m19", nav, game);
    let entity = scene.get_root_object(2).unwrap();
    attach_bounds(
        &entity,
        Vec3::new(if kind == 19 { -80. } else { -40. }, 0., -100.),
        Vec3::new(if kind == 19 { 80. } else { 40. }, 1., 100.),
    );
    scene
}

fn attach_bounds(entity: &crosscom::ComRc<radiance::comdef::IEntity>, min: Vec3, max: Vec3) {
    let mut vertices = VertexBuffer::new(VertexComponents::POSITION, 2);
    vertices.set_data(0, Some(&min), None, None, None, None);
    vertices.set_data(1, Some(&max), None, None, None, None);
    let mesh = StaticMeshComponent::new(
        entity.clone(),
        vec![Geometry {
            vertices,
            indices: vec![],
            material: MaterialDef::builder(&TEXTURED_NO_LIGHT_PROGRAM).build(),
        }],
        Rc::new(UnusedFactory),
    );
    entity.add_component(
        IStaticMeshComponent::uuid(),
        crosscom::ComRc::from_object(mesh),
    );
}

#[test]
fn mechanism_bridge_floor_tracks_rotation_activity_and_save_restore_without_changing_other_layers()
{
    let scene = bridge_scene();
    scene.update_mechanisms(0.);
    assert_eq!(scene.get_height(0, (7., 12.)), 10.);
    assert_eq!(scene.nav().get(0, 7, 12).unwrap().distance_to_border, 2);
    assert_eq!(scene.nav().get(0, 12, 7).unwrap().distance_to_border, 0);
    assert_eq!(scene.nav().get(0, 8, 12).unwrap().distance_to_border, 2);
    assert_eq!(scene.nav().get(0, 9, 12).unwrap().distance_to_border, 0);
    assert_eq!(scene.nav().get(1, 7, 12).unwrap().distance_to_border, 0);
    scene.trigger_mechanism(2);
    assert_eq!(scene.nav().get(0, 7, 12).unwrap().distance_to_border, 0);
    scene.update_mechanisms(3.);
    assert_eq!(scene.nav().get(0, 7, 12).unwrap().distance_to_border, 0);
    assert_eq!(scene.nav().get(0, 12, 7).unwrap().distance_to_border, 2);
    assert_eq!(scene.nav().get(0, 12, 8).unwrap().distance_to_border, 2);
    assert_eq!(scene.nav().get(0, 12, 9).unwrap().distance_to_border, 0);
    assert_eq!(scene.get_height(0, (12., 7.)), 10.);
    assert_eq!(
        scene.get_distance_to_border_by_scene_coord(0, &Vec3::new(250., 0., 150.)),
        2.
    );
    assert!(scene.nav().check_connectivity(0, (10, 7), (13, 7)));
    assert!(!scene.nav().check_connectivity(1, (10, 7), (13, 7)));
    let mut saved = PersistentState::new("OpenPAL3".into());
    scene.snapshot_mechanisms(&mut saved);
    let restored = bridge_scene();
    restored.restore_mechanisms(&saved);
    assert_eq!(restored.nav().get(0, 12, 7).unwrap().distance_to_border, 2);
    restored.set_mechanism_active(2, false);
    assert_eq!(restored.nav().get(0, 12, 7).unwrap().distance_to_border, 0);
    restored.set_mechanism_active(2, true);
    assert_eq!(restored.nav().get(0, 12, 7).unwrap().distance_to_border, 2);
}

#[test]
#[ignore = "requires PAL3_SCRIPT_OBJECT_NAVIGATION_ORACLE from local original object navigation"]
fn object_navigation_platform_floor_matches_original_raster() {
    let native: serde_json::Value = serde_json::from_slice(
        &std::fs::read(std::env::var("PAL3_SCRIPT_OBJECT_NAVIGATION_ORACLE").unwrap()).unwrap(),
    )
    .unwrap();
    for case in native["floors"].as_array().unwrap() {
        let scene = bridge_scene();
        scene.update_mechanisms(0.);
        if case["yaw"] == 90 {
            scene.trigger_mechanism(2);
            scene.update_mechanisms(3.);
        } else {
            assert_eq!(case["yaw"], 0);
        }
        for z in 0..15 {
            for x in 0..15 {
                let expected = case["cells"][(z * 15 + x) as usize] != u8::MAX;
                let point = scene.nav().get(0, x, z).unwrap();
                assert_eq!(
                    point.distance_to_border > 1,
                    expected,
                    "cell ({x}, {z}) yaw {}",
                    case["yaw"]
                );
                assert_eq!(scene.nav().get(1, x, z).unwrap().distance_to_border, 0);
                let raw = scene.nav().script_path_cell(0, x, z, None).unwrap();
                assert_eq!((raw.clearance, raw.walkable), (0, false));
            }
        }
    }
}

fn bind_player(
    scene: &ScnScene,
    position: Vec3,
    layer: usize,
    with_action: bool,
) -> Option<crosscom::ComRc<IAnimatedMeshComponent>> {
    bind_player_for_game(scene, position, layer, with_action, crate::GameType::PAL3)
}

fn bind_player_for_game(
    scene: &ScnScene,
    position: Vec3,
    layer: usize,
    with_action: bool,
    game: crate::GameType,
) -> Option<crosscom::ComRc<IAnimatedMeshComponent>> {
    use super::{RoleAnimationRepeatMode, RoleController};
    use crate::openpal3::comdef::IRoleController;
    let player = scene.get_role_entity(0).unwrap();
    player.transform().borrow_mut().set_position(&position);
    let factory = Rc::new(UnusedFactory);
    let assets = Rc::new(AssetManager::new_for_game(
        factory.clone(),
        Rc::new(mini_fs::MiniFs::new(true)),
        game,
    ));
    let clip = || {
        let clip = AnimatedMeshComponent::new(player.clone(), factory.clone());
        clip.set_morph_targets(
            vec![
                MorphTarget::new(vec![], 0., factory.clone()),
                MorphTarget::new(vec![], 1., factory.clone()),
            ],
            0.5,
        );
        crosscom::ComRc::<IAnimatedMeshComponent>::from_object(clip)
    };
    let controller =
        RoleController::new_from_idle_animation(player.clone(), assets, "test", "c01", clip());
    controller.set_nav_layer(layer);
    controller.set_active(true);
    let action = with_action.then(|| {
        let action = clip();
        controller.play_anim_mesh(
            "c10".into(),
            action.clone(),
            RoleAnimationRepeatMode::Repeat(1),
        );
        controller.idle();
        action
    });
    player.add_component(
        IRoleController::uuid(),
        crosscom::ComRc::from_object(controller),
    );
    scene.set_mechanism_player(Some((player, layer)));
    action
}

#[test]
fn mechanism_platform_carries_rider_and_switch_across_layers_and_restores_in_flight() {
    use super::RoleController;
    for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
        let scene = floor_scene_with_height(22, 0., game);
        bind_player_for_game(&scene, Vec3::new(150., 10., 150.), 0, false, game);
        scene.trigger_mechanism(2);
        scene.update_mechanisms(0.5);
        let player = scene.get_role_entity(0).unwrap();
        assert_eq!(
            Vec3::sub(
                &player.transform().borrow().position(),
                &Vec3::new(150., 25., 150.)
            )
            .norm2(),
            0.
        );
        assert_eq!(
            scene
                .get_root_object(9)
                .unwrap()
                .transform()
                .borrow()
                .position()
                .y,
            25.
        );
        assert_eq!(scene.get_height(0, (7., 7.)), 25.);
        let mut saved = PersistentState::new(game.app_name().into());
        scene.snapshot_mechanisms(&mut saved);
        let saved: PersistentState =
            serde_json::from_str(&serde_json::to_string(&saved).unwrap()).unwrap();

        let restored = floor_scene_with_height(22, 0., game);
        bind_player_for_game(&restored, Vec3::new(150., 25., 150.), 0, false, game);
        restored.restore_mechanisms(&saved);
        restored.update_mechanisms(0.5);
        let player = restored.get_role_entity(0).unwrap();
        let controller = RoleController::get_role_controller(player.clone()).unwrap();
        assert_eq!(
            Vec3::sub(
                &player.transform().borrow().position(),
                &Vec3::new(150., 40., 150.)
            )
            .norm2(),
            0.
        );
        assert_eq!(controller.inner::<RoleController>().nav_layer(), 1);
        assert_eq!(restored.nav().get(0, 7, 7).unwrap().distance_to_border, 0);
        assert_eq!(restored.get_height(1, (7., 7.)), 40.);
        let mut upper = PersistentState::new("OpenPAL3".into());
        restored.snapshot_mechanisms(&mut upper);
        assert_eq!(
            upper.mechanism_states("m19", "7").unwrap()[&9].layer,
            Some(1)
        );
        restored.set_mechanism_player(Some((player.clone(), 1)));
        restored.trigger_mechanism(2);
        restored.update_mechanisms(1.);
        assert_eq!(
            Vec3::sub(
                &player.transform().borrow().position(),
                &Vec3::new(150., 10., 150.)
            )
            .norm2(),
            0.
        );
        assert_eq!(controller.inner::<RoleController>().nav_layer(), 0);
        let mut saved = PersistentState::new("OpenPAL3".into());
        restored.snapshot_mechanisms(&mut saved);
        let states = saved.mechanism_states("m19", "7").unwrap();
        assert_eq!(states[&9].layer, Some(0));
        assert_eq!(
            restored
                .get_root_object(9)
                .unwrap()
                .transform()
                .borrow()
                .position()
                .y,
            10.
        );
        assert_eq!(restored.get_height(0, (7., 7.)), 10.);
        assert_eq!(restored.nav().get(1, 7, 7).unwrap().distance_to_border, 0);
    }
}

#[test]
fn mechanism_platform_boarding_uses_footprint_and_layer_and_does_not_recapture_mid_motion() {
    for (position, layer) in [
        (Vec3::new(190., 10., 150.), 0),
        (Vec3::new(150., 10., 150.), 1),
    ] {
        let scene = floor_scene(22);
        bind_player(&scene, position, layer, false);
        scene.trigger_mechanism(2);
        scene.update_mechanisms(0.5);
        let player = scene.get_role_entity(0).unwrap();
        assert_eq!(
            Vec3::sub(&player.transform().borrow().position(), &position).norm2(),
            0.
        );
        player
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(150., 10., 150.));
        scene.set_mechanism_player(Some((player.clone(), 0)));
        scene.update_mechanisms(0.5);
        assert_eq!(player.transform().borrow().position().y, 10.);
    }
}

#[test]
fn mechanism_manual_switch_approaches_then_waits_for_c10_before_linking() {
    use super::{RoleController, RoleState};
    let mut switch = node(9, 23, 3);
    switch.ladder_nav_coord1 = (0, 0);
    switch.remaining_triggers = 1;
    switch.sce_proc_id = 500;
    let scene = scene(vec![switch, node(3, 22, u16::MAX)]);
    attach_bounds(
        &scene.get_root_object(9).unwrap(),
        Vec3::new(-10., 0., -10.),
        Vec3::new(10., 10., 10.),
    );
    let action = bind_player(&scene, Vec3::new(95., 10., 0.), 0, true).unwrap();
    scene.trigger_mechanism(9);
    assert_eq!(scene.switch_state(9), 0);
    assert!(!scene.mechanism_input_locked());
    assert_eq!(
        scene.interact_mechanism(0, &Vec3::new(95., 10., 0.)),
        Some(None)
    );
    assert!(scene.mechanism_input_locked());
    assert_eq!(scene.switch_state(9), 0);
    assert!(scene.update_mechanisms(0.45).is_empty());
    let player = scene.get_role_entity(0).unwrap();
    let controller = RoleController::get_role_controller(player.clone()).unwrap();
    assert_eq!(player.transform().borrow().position().x, 50.);
    assert_eq!(scene.switch_state(9), 0);
    scene.update_mechanisms(0.5);
    assert_eq!(player.transform().borrow().position().x, 10.);
    assert_eq!(scene.switch_state(9), 1);
    scene.update_mechanisms(0.);
    assert_eq!(
        controller.inner::<RoleController>().state(),
        RoleState::PlayingAnimation
    );
    assert!(scene.update_mechanisms(10.).is_empty());
    assert!(scene.mechanism_input_locked());
    assert_eq!(
        scene
            .get_root_object(3)
            .unwrap()
            .transform()
            .borrow()
            .position()
            .y,
        10.
    );
    let action = action.query_interface::<IComponent>().unwrap();
    action.on_updating(2.);
    action.on_updating(0.);
    controller
        .query_interface::<IComponent>()
        .unwrap()
        .on_updating(0.);
    assert_eq!(scene.update_mechanisms(0.), vec![500]);
    assert!(!scene.mechanism_input_locked());
    scene.update_mechanisms(0.5);
    assert_eq!(
        scene
            .get_root_object(3)
            .unwrap()
            .transform()
            .borrow()
            .position()
            .y,
        25.
    );
}

#[test]
fn mechanism_manual_switch_restores_action_without_retoggling_and_missing_clip_cannot_lock_input() {
    let mut switch = node(9, 23, u16::MAX);
    switch.ladder_nav_coord1 = (0, 0);
    switch.remaining_triggers = 1;
    switch.sce_proc_id = 500;
    let scene = scene(vec![switch.clone()]);
    bind_player(&scene, Vec3::new(10., 10., 0.), 0, true);
    scene.interact_mechanism(0, &Vec3::new(10., 10., 0.));
    scene.update_mechanisms(0.);
    let mut saved = PersistentState::new("OpenPAL3".into());
    scene.snapshot_mechanisms(&mut saved);
    let saved: PersistentState =
        serde_json::from_str(&serde_json::to_string(&saved).unwrap()).unwrap();
    let replayed = self::scene(vec![switch.clone()]);
    bind_player(&replayed, Vec3::new(10., 10., 0.), 0, true);
    replayed.restore_mechanisms(&saved);
    assert!(replayed.update_mechanisms(0.).is_empty());
    assert!(replayed.update_mechanisms(10.).is_empty());
    assert!(replayed.mechanism_input_locked());
    assert_eq!(replayed.switch_state(9), 1);
    let restored = self::scene(vec![switch]);
    bind_player(&restored, Vec3::new(10., 10., 0.), 0, false);
    restored.restore_mechanisms(&saved);
    assert!(restored.mechanism_input_locked());
    assert_eq!(restored.switch_state(9), 1);
    assert_eq!(restored.update_mechanisms(0.), vec![500]);
    assert!(!restored.mechanism_input_locked());
    assert_eq!(restored.switch_state(9), 1);
    assert!(restored.update_mechanisms(1.).is_empty());
}

fn path_node(mode: i32) -> ScnNode {
    let mut path = node(5, 5, u16::MAX);
    path.switch_state = 1;
    path.ladder_nav_coord1.0 = mode;
    path.path_waypoints = vec![
        Vec3::new(0., 10., 0.),
        Vec3::new(100., 10., 0.),
        Vec3::new(100., 10., 100.),
    ];
    path.d84 = path.path_waypoints.len() as u32;
    path
}

fn transport_scene(path: ScnNode, passable: bool) -> ScnScene {
    let point = NavMapPoint {
        height: 10.,
        distance_to_border: if passable { 2 } else { 0 },
    };
    scene_with_nav(
        vec![path],
        "m17",
        NavFile {
            version: 1,
            maps: vec![NavMap {
                layer_triggers: None,
                min_coord: Vec3::new(-200., 0., -200.),
                max_coord: Vec3::new(400., 0., 400.),
                width: 29,
                height: 29,
                map: vec![vec![point; 29]; 29],
            }],
            unknown2: vec![],
        },
        crate::GameType::PAL3,
    )
}

#[test]
fn path_transport_floor_expands_both_local_axes() {
    let scene = transport_scene(path_node(0), false);
    attach_bounds(
        &scene.get_root_object(5).unwrap(),
        Vec3::new(-40., 0., -100.),
        Vec3::new(40., 1., 100.),
    );
    scene.update_mechanisms(0.);
    assert_eq!(scene.nav().get(0, 12, 10).unwrap().distance_to_border, 2);
    assert_eq!(scene.nav().get(0, 13, 10).unwrap().distance_to_border, 0);
    scene.set_mechanism_active(5, false);
    assert_eq!(scene.nav().get(0, 12, 10).unwrap().distance_to_border, 0);
}

fn cache_player(scene: &ScnScene, position: Vec3) {
    let player = scene.get_role_entity(0).unwrap();
    player.transform().borrow_mut().set_position(&position);
    scene.set_mechanism_player(Some((player, 0)));
}

#[test]
#[ignore = "requires original game assets via PAL3_ASSET_PATH"]
fn shipped_pickup_container_animates_before_reward_and_restores_without_replaying_sound() {
    use crate::openpal3::comdef::IScnSceneComponent;
    let path = std::env::var("PAL3_ASSET_PATH").expect("PAL3_ASSET_PATH");
    let assets = Rc::new(AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(std::path::Path::new(&path), None)),
    ));
    for sound in ["wa006", "wg011"] {
        assert!(!assets.load_snd_data(sound).unwrap().is_empty());
    }
    let root = assets.load_scn("m01", "1");
    let component = root.get_component(IScnSceneComponent::uuid()).unwrap();
    component.on_loading();
    let component = component.query_interface::<IScnSceneComponent>().unwrap();
    let scene = component.inner::<ScnScene>();
    let entity = scene.get_root_object(83).unwrap();
    let duration = super::cvd_entity::animation_duration(&entity);
    assert!(duration > 0.5, "mesh frames outlast the transform tracks");
    let position = entity.transform().borrow().position();
    cache_player(scene, position);
    assert_eq!(scene.interact_mechanism(0, &position), Some(None));
    scene.update_mechanisms(0.);
    assert!(scene.mechanism_input_locked());
    assert!(entity.visible());
    assert!(scene.take_pickup_rewards().is_empty());
    assert_eq!(scene.take_mechanism_sounds(), vec!["wg011"]);
    scene.update_mechanisms(duration * 0.25);
    assert!(scene.take_pickup_rewards().is_empty());

    let mut saved = PersistentState::new("OpenPAL3".into());
    scene.snapshot_mechanisms(&mut saved);
    assert_eq!(
        saved.mechanism_states("m01", "1").unwrap()[&83].animation_time,
        Some(duration * 0.5)
    );
    let saved = serde_json::from_str(&serde_json::to_string(&saved).unwrap()).unwrap();
    scene.restore_mechanisms(&saved);
    scene.update_mechanisms(duration * 0.25);
    assert_eq!(scene.take_pickup_rewards(), vec![(8101, 0)]);
    assert!(!scene.mechanism_input_locked());
    assert!(!entity.visible());
    assert!(scene.take_mechanism_sounds().is_empty());
    let mut claimed = PersistentState::new("OpenPAL3".into());
    scene.snapshot_mechanisms(&mut claimed);
    scene.restore_mechanisms(&claimed);
    scene.update_mechanisms(1.);
    assert!(scene.take_pickup_rewards().is_empty());
    assert!(scene.take_mechanism_sounds().is_empty());
}

#[test]
fn ground_pickup_queues_reward_once_hides_and_persists_claim() {
    let mut pickup = node(41, 41, u16::MAX);
    pickup.ladder_nav_coord1.0 = 6601;
    pickup.ladder_nav_coord2.0 = 25;
    let scene = scene(vec![pickup.clone()]);
    cache_player(&scene, Vec3::new(0., 10., 0.));
    assert_eq!(
        scene.interact_mechanism(0, &Vec3::new(0., 10., 0.)),
        Some(None)
    );
    scene.update_mechanisms(0.);
    assert_eq!(scene.take_pickup_rewards(), vec![(6601, 25)]);
    assert!(scene.take_pickup_rewards().is_empty());
    assert!(!scene.get_root_object(41).unwrap().visible());

    let mut saved = PersistentState::new("OpenPAL3".into());
    scene.snapshot_mechanisms(&mut saved);
    let restored = self::scene(vec![pickup]);
    restored.restore_mechanisms(&saved);
    cache_player(&restored, Vec3::new(0., 10., 0.));
    assert!(!restored.get_root_object(41).unwrap().visible());
    assert_eq!(
        restored.interact_mechanism(0, &Vec3::new(0., 10., 0.)),
        None
    );
    restored.update_mechanisms(1.);
    assert!(restored.take_pickup_rewards().is_empty());
}

#[test]
fn ordinary_pickup_uses_native_money_fallback_and_persists_removal() {
    for (mode, money, expected) in [(0, 200, 200), (1, 200, 200), (23, 200, 23), (-25, 200, -25)] {
        let mut pickup = node(24, 24, u16::MAX);
        pickup.ladder_nav_coord1 = (6201, mode);
        pickup.ladder_nav_coord2.0 = money;
        let scene = scene(vec![pickup.clone()]);
        cache_player(&scene, Vec3::new(0., 10., 0.));
        assert_eq!(
            scene.interact_mechanism(0, &Vec3::new(0., 10., 0.)),
            Some(None)
        );
        scene.update_mechanisms(0.);
        assert_eq!(scene.take_pickup_rewards(), vec![(6201, expected)]);
        assert!(!scene.get_root_object(24).unwrap().visible());
        let mut saved = PersistentState::new("OpenPAL3".into());
        scene.snapshot_mechanisms(&mut saved);
        let restored = self::scene(vec![pickup]);
        restored.restore_mechanisms(&saved);
        cache_player(&restored, Vec3::new(0., 10., 0.));
        assert_eq!(
            restored.interact_mechanism(0, &Vec3::new(0., 10., 0.)),
            None
        );
        restored.update_mechanisms(1.);
        assert!(restored.take_pickup_rewards().is_empty());
    }
}

#[test]
fn ordinary_pickup_waits_for_its_script_before_granting() {
    let mut pickup = node(24, 24, u16::MAX);
    pickup.ladder_nav_coord1 = (6201, 0);
    pickup.sce_proc_id = 500;
    let scene = scene(vec![pickup]);
    cache_player(&scene, Vec3::new(0., 10., 0.));
    assert_eq!(
        scene.interact_mechanism(0, &Vec3::new(0., 10., 0.)),
        Some(Some(500))
    );
    scene.set_mechanism_script_running(true);
    scene.update_mechanisms(1.);
    assert!(scene.mechanism_input_locked());
    assert!(scene.take_pickup_rewards().is_empty());
    scene.set_mechanism_script_running(false);
    scene.update_mechanisms(0.);
    assert!(!scene.mechanism_input_locked());
    assert_eq!(scene.take_pickup_rewards(), vec![(6201, 0)]);
}

#[test]
fn world_mechanism_f_rejects_distant_reachable_targets_but_walks_to_nearby_targets() {
    for (distance, accepted) in [(99., true), (100., false), (150., false)] {
        let mut pickup = node(24, 24, u16::MAX);
        pickup.position = Vec3::new(distance, 10., 0.);
        pickup.ladder_nav_coord1.0 = 6201;
        let scene = scene(vec![pickup]);
        cache_player(&scene, Vec3::new(0., 10., 0.));
        assert_eq!(
            scene.interact_mechanism(0, &Vec3::new(0., 10., 0.)),
            accepted.then_some(None),
            "{distance}"
        );
        assert_eq!(scene.mechanism_input_locked(), accepted);
        scene.update_mechanisms(2.);
        assert!(!scene.mechanism_input_locked());
        assert_eq!(
            scene.take_pickup_rewards(),
            if accepted { vec![(6201, 0)] } else { vec![] }
        );
        assert_eq!(
            scene
                .get_role_entity(0)
                .unwrap()
                .transform()
                .borrow()
                .position()
                .x,
            if accepted { distance } else { 0. }
        );
    }
}

#[test]
fn world_mechanism_f_uses_native_facing_cone_only_outside_96_units() {
    for (distance, toward, accepted) in [(95., false, true), (98., true, true), (98., false, false)]
    {
        let mut pickup = node(24, 24, u16::MAX);
        pickup.position = Vec3::new(distance, 10., 0.);
        pickup.ladder_nav_coord1.0 = 6201;
        let scene = scene(vec![pickup]);
        let position = Vec3::new(0., 10., 0.);
        bind_player(&scene, position, 0, true).unwrap();
        let player = scene.get_role_entity(0).unwrap();
        player.transform().borrow_mut().look_at(&Vec3::new(
            if toward { 100. } else { -100. },
            10.,
            0.,
        ));
        assert_eq!(
            scene.interact_mechanism(0, &position),
            accepted.then_some(None),
            "{distance} {toward}"
        );
        assert_eq!(scene.mechanism_input_locked(), accepted);
    }
}

#[test]
fn world_pickup_f_stops_at_walls_without_detouring_or_cancelling_the_reward() {
    for (opening, wall) in [(true, 0), (false, 0x100)] {
        let mut pickup = node(24, 24, u16::MAX);
        pickup.position = Vec3::new(78., 10., 42.);
        pickup.ladder_nav_coord1.0 = 6201;
        let mut map = vec![
            vec![
                NavMapPoint {
                    height: 10.,
                    distance_to_border: 2
                };
                10
            ];
            10
        ];
        for (z, row) in map.iter_mut().enumerate() {
            if z < if opening { 6 } else { 10 } {
                // Group 1 can pass the legacy floor query even with zero live clearance.
                row[4].distance_to_border = wall;
            }
        }
        let scene = scene_with_nav(
            vec![pickup],
            "m17",
            NavFile {
                version: 1,
                maps: vec![NavMap {
                    layer_triggers: None,
                    min_coord: Vec3::new(0., 0., 0.),
                    max_coord: Vec3::new(120., 0., 120.),
                    width: 10,
                    height: 10,
                    map,
                }],
                unknown2: vec![],
            },
            crate::GameType::PAL3,
        );
        scene.load_objects_for_test();
        assert!(
            !scene
                .script_mutable_navigation()
                .unwrap()
                .cell(0, 4, 3)
                .unwrap()
                .walkable
        );
        let start = Vec3::new(18., 10., 42.);
        cache_player(&scene, start);
        assert_eq!(scene.interact_mechanism(0, &start), Some(None));
        assert!(scene.mechanism_input_locked());
        for _ in 0..180 {
            scene.update_mechanisms(1. / 60.);
            let position = scene
                .get_role_entity(0)
                .unwrap()
                .transform()
                .borrow()
                .position();
            assert!(position.x < 48., "crossed a wall: {position:?}");
            assert_eq!(position.z, start.z, "detoured around a wall");
            if !scene.mechanism_input_locked() {
                break;
            }
        }
        assert!(!scene.mechanism_input_locked());
        assert_eq!(scene.take_pickup_rewards(), [(6201, 0)]);
    }
}

#[test]
fn pickup_container_starts_its_script_without_waiting_for_it_to_finish() {
    let mut pickup = node(41, 41, u16::MAX);
    pickup.ladder_nav_coord1.0 = 6201;
    pickup.sce_proc_id = 500;
    let scene = scene(vec![pickup]);
    cache_player(&scene, Vec3::new(0., 10., 0.));
    assert_eq!(
        scene.interact_mechanism(0, &Vec3::new(0., 10., 0.)),
        Some(Some(500))
    );
    scene.set_mechanism_script_running(true);
    scene.update_mechanisms(0.);
    assert_eq!(scene.take_mechanism_sounds(), vec!["wg011"]);
    assert_eq!(scene.take_pickup_rewards(), vec![(6201, 0)]);
    assert!(!scene.mechanism_input_locked());
}

#[test]
fn world_interaction_chooses_nearest_eligible_mechanism() {
    let mut far = node(9, 23, u16::MAX);
    far.position.x = 80.;
    far.ladder_nav_coord1.1 = 2;
    far.sce_proc_id = 500;
    let mut near = node(26, 26, u16::MAX);
    near.position.x = 40.;
    for rejected in [None, Some("hidden"), Some("exhausted"), Some("layer")] {
        let mut near = near.clone();
        if rejected == Some("exhausted") {
            near.remaining_triggers = 0;
        } else if rejected == Some("layer") {
            near.nav_layer = 1;
        }
        let scene = scene(vec![far.clone(), near]);
        let position = Vec3::new(0., 10., 0.);
        cache_player(&scene, position);
        if rejected == Some("hidden") {
            scene.get_root_object(26).unwrap().set_visible(false);
        }
        assert_eq!(
            scene.interact_mechanism(0, &position),
            Some(if rejected.is_none() { None } else { Some(500) }),
            "{rejected:?}",
        );
        let mut saved = PersistentState::new("OpenPAL3".into());
        scene.snapshot_mechanisms(&mut saved);
        let chest = saved.mechanism_states("m17", "7").unwrap()[&26]
            .chest
            .clone()
            .unwrap();
        assert_eq!(
            matches!(chest.phase, ChestPhase::Approach(_)),
            rejected.is_none(),
        );
    }
}

#[test]
fn field_pointer_activates_the_hovered_object_not_the_nearest_to_the_player() {
    use super::{RoleController, scene::FieldPointerTarget};

    for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
        let mut far = node(9, 23, u16::MAX);
        far.position.x = 65.;
        far.ladder_nav_coord1.1 = 2;
        far.sce_proc_id = 500;
        let mut near = node(26, 26, u16::MAX);
        near.position.x = 25.;
        let root = CoreScene::create();
        let scene = scene_with_nav_on(
            root.clone(),
            vec![far, near],
            "m17",
            NavFile {
                version: 1,
                maps: vec![],
                unknown2: vec![],
            },
            game,
        );
        let player = scene.get_role_entity(0).unwrap();
        let (owner, _) =
            super::role_controller::actor_animation_tests::fixture_for_game(player.clone(), game);
        let controller = owner.inner::<RoleController>();
        controller.set_active(true);
        cache_player(&scene, Vec3::new(0., 0., 0.));
        controller.sync_external_position(Vec3::new(0., 0., 0.));
        root.camera_mut()
            .transform_mut()
            .set_position(&Vec3::new(65., 60., 100.))
            .look_at(&Vec3::new(65., 12., 0.));
        let pointer = ([800., 600.], [400., 300.]);

        let fresh = scene.field_pointer(controller, pointer).unwrap();
        assert!(matches!(fresh.target, FieldPointerTarget::Object(9)));
        assert!(fresh.hover_steering.is_none());
        let held = scene
            .field_pointer_with_steering(controller, pointer, true)
            .unwrap();
        assert!(matches!(held.target, FieldPointerTarget::Object(9)));
        let held_point = held
            .hover_steering
            .expect("object hover must not mask held steering");
        let chest_is_closed = || {
            let mut state = PersistentState::new("OpenPAL3".into());
            scene.snapshot_mechanisms(&mut state);
            let chest = state.mechanism_states("m17", "7").unwrap()[&26]
                .chest
                .as_ref()
                .unwrap();
            matches!(chest.phase, ChestPhase::Closed)
        };
        assert!(!scene.mechanism_input_locked());
        assert!(chest_is_closed());
        assert!(matches!(
            scene.interact_field_object(0, &Vec3::new_zeros(), Some(9)),
            Some(super::WorldInteraction::Procedure(500))
        ));
        assert!(chest_is_closed());

        scene.get_root_object(9).unwrap().set_visible(false);
        let clear = scene.field_pointer(controller, pointer).unwrap();
        let FieldPointerTarget::Ground(Some(ground)) = clear.target else {
            panic!("the unobstructed ray should hit ground");
        };
        assert_eq!(
            [held_point.x, held_point.y, held_point.z],
            [ground.x, ground.y, ground.z]
        );
    }
}

#[test]
fn colored_chest_uses_inclusive_native_role_color_thresholds() {
    let thresholds = [
        [50, 50, 50, 80, 30],
        [50, 50, 30, 50, 80],
        [80, 30, 50, 50, 50],
        [30, 50, 80, 50, 50],
        [50, 80, 50, 30, 50],
    ];
    for (color, thresholds) in thresholds.iter().enumerate() {
        for (role, &threshold) in thresholds.iter().enumerate() {
            let mut chest = ChestState {
                attempts: 0,
                phase: ChestPhase::Closed,
            };
            assert!(chest.try_open(color, role, threshold + 100));
            assert_eq!(chest.attempts, 0);
            assert!(!chest.try_open(color, role, threshold + 1));
            assert_eq!(chest.attempts, 1);
        }
    }
}

#[test]
#[ignore = "requires PAL3_WORLD_INTERACTION_ORACLE from local original routines"]
fn world_interaction_targets_match_original_selection_and_chest_approach() {
    let native: serde_json::Value = serde_json::from_slice(
        &std::fs::read(std::env::var("PAL3_WORLD_INTERACTION_ORACLE").unwrap()).unwrap(),
    )
    .unwrap();
    for case in native["nearest"].as_array().unwrap() {
        let rejected = case["rejected"].as_str();
        let rejected_index = case["rejected_index"].as_u64().unwrap() as usize;
        let nodes = case["distances"]
            .as_array()
            .unwrap()
            .iter()
            .enumerate()
            .map(|(index, distance)| {
                let mut chest = node(index as u16, 26, u16::MAX);
                chest.position.x = distance.as_f64().unwrap() as f32;
                if index == rejected_index {
                    if rejected == Some("exhausted") {
                        chest.remaining_triggers = 0;
                    } else if rejected == Some("layer") {
                        chest.nav_layer = 1;
                    }
                }
                chest
            })
            .collect();
        let scene = scene(nodes);
        let position = Vec3::new(0., 10., 0.);
        cache_player(&scene, position);
        if rejected == Some("hidden") {
            scene
                .get_root_object(rejected_index as i32)
                .unwrap()
                .set_visible(false);
        }
        scene.interact_mechanism(0, &position);
        let mut saved = PersistentState::new("OpenPAL3".into());
        scene.snapshot_mechanisms(&mut saved);
        let selected =
            saved
                .mechanism_states("m17", "7")
                .unwrap()
                .iter()
                .find_map(|(&id, state)| {
                    matches!(state.chest.as_ref()?.phase, ChestPhase::Approach(_)).then_some(id)
                });
        assert_eq!(selected.map(u64::from), case["selected"].as_u64(), "{case}");
    }
    for case in native["approaches"].as_array().unwrap() {
        let mut chest = node(26, 26, u16::MAX);
        chest.rotation = case["yaw"].as_f64().unwrap() as f32;
        let mechanism = Mechanism::from_node(&chest, crate::GameType::PAL3).unwrap();
        let target = mechanism.chest_approach_target(
            Vec3::new(327.25488, 123.650734, -15.972046),
            case["width"].as_f64().unwrap() as f32,
        );
        for (axis, value) in [target.x, target.y, target.z].into_iter().enumerate() {
            assert!(
                (value - case["target"][axis].as_f64().unwrap() as f32).abs() < 0.0001,
                "{case}"
            );
        }
    }
}

fn restore_chest_phase(scene: &ScnScene, node: &ScnNode, attempts: u8, phase: ChestPhase) {
    let mut mechanism = Mechanism::from_node(node, crate::GameType::PAL3).unwrap();
    mechanism.state.chest = Some(ChestState { attempts, phase });
    let mut saved = PersistentState::new("OpenPAL3".into());
    saved.set_mechanism_states(
        "m17",
        "7",
        std::collections::HashMap::from([(node.index, mechanism.saved_state())]),
    );
    scene.restore_mechanisms(&saved);
}

#[test]
fn pal3a_saved_object_status_distinguishes_chest_outcomes_and_pickup_types() {
    let game = crate::GameType::PAL3A;
    let mut chest = Mechanism::from_node(&node(1, 26, u16::MAX), game).unwrap();
    assert_eq!(chest.saved_pal3a_object_status(), Some(0));
    for (attempts, phase, expected) in [
        (
            0,
            ChestPhase::Opening {
                role: 0,
                elapsed: 0.,
            },
            4,
        ),
        (2, ChestPhase::Opened, 1),
        (3, ChestPhase::Opened, 0),
    ] {
        chest.state.chest = Some(ChestState { attempts, phase });
        assert_eq!(chest.saved_pal3a_object_status(), Some(expected));
    }

    let mut pickup = Mechanism::from_node(&node(2, 24, u16::MAX), game).unwrap();
    assert!(pickup.claim_pickup());
    assert_eq!(pickup.saved_pal3a_object_status(), None);
}

#[test]
fn colored_chest_settles_all_six_items_and_bonus_or_penalty_once() {
    for role in [0, 1] {
        for attempts in 0..=3 {
            let mut chest = node(26, 26, u16::MAX);
            chest.ladder_nav_coord1 = (82111, 82202);
            chest.ladder_nav_coord2 = (84102, 83102);
            chest.ladder_switch_layer = 6201;
            chest.b49 = 6112_i32.to_le_bytes().to_vec();
            let scene = scene(vec![chest.clone()]);
            restore_chest_phase(
                &scene,
                &chest,
                attempts,
                ChestPhase::Opening { role, elapsed: 0. },
            );
            assert!(scene.mechanism_input_locked());
            scene.update_mechanisms(0.);
            assert!(!scene.mechanism_input_locked());
            let items = scene.take_pickup_rewards();
            if attempts < 3 {
                assert_eq!(
                    items,
                    vec![
                        (82111, 0),
                        (82202, 0),
                        (84102, 0),
                        (83102, 0),
                        (6201, 0),
                        (6112, 0)
                    ]
                );
            } else {
                assert!(items.is_empty());
            }
            assert_eq!(
                scene.take_chest_rewards(),
                vec![ChestReward {
                    role,
                    experience: [55, 33, 11, 0][attempts as usize],
                    favor: if attempts == 3 && role != 0 { -2 } else { 0 },
                    pal3a_exp_percent: None,
                }]
            );
            let mut saved = PersistentState::new("OpenPAL3".into());
            scene.snapshot_mechanisms(&mut saved);
            let saved: PersistentState =
                serde_json::from_str(&serde_json::to_string(&saved).unwrap()).unwrap();
            let restored = self::scene(vec![chest]);
            restored.restore_mechanisms(&saved);
            cache_player(&restored, Vec3::new(0., 10., 0.));
            assert_eq!(
                restored.interact_mechanism(0, &Vec3::new(0., 10., 0.)),
                None
            );
            restored.update_mechanisms(1.);
            assert!(restored.take_pickup_rewards().is_empty());
            assert!(restored.take_chest_rewards().is_empty());
        }
    }
}

#[test]
fn colored_chest_packed_color_does_not_change_navigation_layer() {
    let mut chest = node(26, 26, u16::MAX);
    chest.name = "wz02_3.cvd".into();
    chest.nav_layer = 0x401;
    let mechanism = Mechanism::from_node(&chest, crate::GameType::PAL3).unwrap();
    assert_eq!(mechanism.layer, 1);
    let scene = scene(vec![chest]);
    cache_player(&scene, Vec3::new(0., 10., 0.));
    assert_eq!(scene.interact_mechanism(0, &Vec3::new(0., 10., 0.)), None);
    assert_eq!(
        scene.interact_mechanism(1, &Vec3::new(0., 10., 0.)),
        Some(None)
    );
    assert!(scene.mechanism_input_locked());
    scene.set_mechanism_player(None);
    scene.update_mechanisms(1.);
    assert!(!scene.mechanism_input_locked());
    assert!(scene.take_pickup_rewards().is_empty());
    assert!(scene.take_chest_rewards().is_empty());
}

#[test]
fn ordinary_pickup_and_chest_do_not_interact_when_hidden_or_exhausted() {
    for kind in [24, 26] {
        let mut object = node(kind, kind, u16::MAX);
        object.remaining_triggers = 0;
        let scene = scene(vec![object]);
        cache_player(&scene, Vec3::new(0., 10., 0.));
        assert_eq!(scene.interact_mechanism(0, &Vec3::new(0., 10., 0.)), None);
        let scene = self::scene(vec![node(kind, kind, u16::MAX)]);
        cache_player(&scene, Vec3::new(0., 10., 0.));
        scene
            .get_root_object(kind as i32)
            .unwrap()
            .set_visible(false);
        assert_eq!(scene.interact_mechanism(0, &Vec3::new(0., 10., 0.)), None);
        scene.update_mechanisms(1.);
        assert!(scene.take_pickup_rewards().is_empty());
    }
}

#[test]
fn pal3_family_object_selection_checks_only_the_nearest_eligible_target() {
    for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
        let mut pickup = node(15, 24, u16::MAX);
        pickup.position.x = 101.;
        pickup.sce_proc_id = 901;
        let mut container = node(83, 41, u16::MAX);
        container.position.x = 110.;
        let scene = scene_with_nav(
            vec![pickup, container],
            "m01",
            NavFile {
                version: 1,
                maps: vec![],
                unknown2: vec![],
            },
            game,
        );
        let position = Vec3::new_zeros();
        cache_player(&scene, position);
        let owner = scene.get_role_entity(0).unwrap();
        let (controller, _) = super::role_action_fixture_for_game(owner.clone(), game);
        owner.add_component(
            crate::openpal3::comdef::IRoleController::uuid(),
            controller.query_interface::<IComponent>().unwrap(),
        );
        controller
            .inner::<super::RoleController>()
            .face_interaction_point(Vec3::new(110., 0., 0.));
        let container = scene.get_root_object(83).unwrap();
        attach_bounds(&container, Vec3::new(-60., 0., 0.), Vec3::new(60., 12., 0.));
        assert_eq!(scene.interact_mechanism(0, &position), None);
        assert!(!scene.mechanism_input_locked());

        scene.get_root_object(15).unwrap().set_visible(false);
        assert_eq!(scene.interact_mechanism(0, &position), Some(None));
        assert!(scene.mechanism_input_locked());
    }
}

#[test]
fn authored_role_interaction_precedes_walk_to_switch_mechanism() {
    let mut switch = node(23, 23, u16::MAX);
    switch.ladder_nav_coord1.1 = 0;
    let core = CoreScene::create();
    let scene = scene_with_nav_on(
        core.clone(),
        vec![switch],
        "m17",
        NavFile {
            version: 1,
            maps: vec![],
            unknown2: vec![],
        },
        crate::GameType::PAL3,
    );
    let leader = scene.get_role_entity(0).unwrap();
    let role = CoreEntity::create("ROLE_6".into(), true);
    core.add_entity(role.clone());
    cache_player(&scene, Vec3::new(0., 10., 0.));
    let (controller, _) =
        super::role_action_fixture_for_game(leader.clone(), crate::GameType::PAL3);
    leader.add_component(
        crate::openpal3::comdef::IRoleController::uuid(),
        controller.query_interface::<IComponent>().unwrap(),
    );
    let (controller, _) = super::role_action_fixture_for_game(role.clone(), crate::GameType::PAL3);
    role.add_component(
        crate::openpal3::comdef::IRoleController::uuid(),
        controller.query_interface::<IComponent>().unwrap(),
    );
    controller.inner::<super::RoleController>().set_proc_id(901);

    assert!(matches!(
        scene.select_world_interaction(0, &Vec3::new(0., 10., 0.), 0),
        Some(super::WorldInteraction::Npc(_, Some(901)))
    ));
    assert!(!scene.mechanism_input_locked());
    controller
        .inner::<super::RoleController>()
        .set_native_control_mode(7);
    assert!(matches!(
        scene.select_world_interaction(0, &Vec3::new(0., 10., 0.), 0),
        Some(super::WorldInteraction::Mechanism)
    ));
}

#[test]
fn pickup_cancels_cleanly_when_player_disappears() {
    let scene = scene(vec![node(41, 41, u16::MAX)]);
    cache_player(&scene, Vec3::new(80., 10., 0.));
    assert_eq!(
        scene.interact_mechanism(0, &Vec3::new(80., 10., 0.)),
        Some(None)
    );
    scene.set_mechanism_player(None);
    scene.update_mechanisms(0.);
    assert!(scene.take_pickup_rewards().is_empty());
    assert!(!scene.mechanism_input_locked());
}

#[test]
fn pal3_family_npc_interaction_approaches_and_restores_facing_without_moving_the_npc_back() {
    use super::NpcApproach;
    use crate::GameType;
    let make_scene = |core, game, blocked: bool| {
        let open = NavMapPoint {
            height: 0.,
            distance_to_border: 3,
        };
        let mut map = vec![vec![open; 16]; 3];
        if blocked {
            for row in &mut map {
                row[2] = NavMapPoint {
                    height: 0.,
                    distance_to_border: 0,
                };
            }
        }
        scene_with_nav_on(
            core,
            vec![],
            "q05",
            NavFile {
                version: 1,
                maps: vec![NavMap {
                    layer_triggers: None,
                    min_coord: Vec3::new_zeros(),
                    max_coord: Vec3::new(192., 0., 36.),
                    width: 16,
                    height: 3,
                    map,
                }],
                unknown2: vec![],
            },
            game,
        )
    };
    let cases = [GameType::PAL3, GameType::PAL3A]
        .into_iter()
        .flat_map(|game| [(game, false), (game, true)]);
    for (game, blocked) in cases {
        let core = CoreScene::create();
        let scene = make_scene(core.clone(), game, blocked);
        scene.finish_script_initial_navigation_for_test();
        let leader = scene.get_role_entity(0).unwrap();
        let npc = CoreEntity::create("ROLE_4".into(), true);
        core.add_entity(npc.clone());
        for (actor, x) in [(&leader, 18.), (&npc, 114.)] {
            actor
                .transform()
                .borrow_mut()
                .set_position(&Vec3::new(x, 1., 18.));
            let (role, _) = super::role_action_fixture_for_game(actor.clone(), game);
            actor.add_component(
                crate::openpal3::comdef::IRoleController::uuid(),
                role.query_interface::<IComponent>().unwrap(),
            );
        }
        let owner = super::RoleController::get_role_controller(npc.clone()).unwrap();
        let role = owner.inner::<super::RoleController>();
        role.set_proc_id(6001);
        role.start_team_movement(Vec3::new(150., 1., 18.), false)
            .unwrap();
        assert!(role.script_task_active());
        role.set_native_yaw(30.);
        let original_yaw = role.native_yaw();
        let start = leader.transform().borrow().position();
        let radius = role.encounter_radius();
        let proc = Some(6001);
        let interaction = scene.begin_npc_interaction(leader.clone(), npc.clone(), proc);
        if blocked {
            assert!(interaction.is_none());
            assert!(Vec3::sub(&leader.transform().borrow().position(), &start).norm2() < 0.001);
            assert_eq!(role.native_yaw(), original_yaw);
            continue;
        }
        let mut interaction = interaction.unwrap();
        assert_eq!(interaction.procedure, Some(6001));
        assert!(role.interaction_pauses_patrol());
        assert!(!role.script_task_active());
        assert!(role.forward_vector()[0] < -0.99);
        assert!(matches!(
            scene.step_npc_approach(&mut interaction, 0.1),
            NpcApproach::Moving
        ));
        assert!(leader.transform().borrow().position().x > start.x);
        assert!(matches!(
            scene.step_npc_approach(&mut interaction, 0.4),
            NpcApproach::Ready
        ));
        let expected_x = match game {
            GameType::PAL3 => 114. - 96. * 50. / (96. - radius),
            _ => 114. - (60. - radius),
        };
        assert!((leader.transform().borrow().position().x - expected_x).abs() < 0.01);
        let leader_owner = super::RoleController::get_role_controller(leader.clone()).unwrap();
        assert!(
            leader_owner
                .inner::<super::RoleController>()
                .forward_vector()[0]
                > 0.99
        );
        let scripted_position = Vec3::new(127., 1., 18.);
        npc.transform()
            .borrow_mut()
            .set_position(&scripted_position);
        interaction.finish(true);
        assert!(!role.interaction_pauses_patrol());
        assert!(role.script_task_active());
        assert!((role.native_yaw() - original_yaw).abs() < 0.001);
        assert!(
            Vec3::sub(&npc.transform().borrow().position(), &scripted_position).norm2() < 0.001
        );
        role.stop_script_work();

        if game == GameType::PAL3 {
            let mut close = scene
                .begin_npc_interaction(leader.clone(), npc.clone(), proc)
                .unwrap();
            assert!(matches!(
                scene.step_npc_approach(&mut close, 0.),
                NpcApproach::Ready
            ));
            close.finish(true);
            assert!((role.native_yaw() - original_yaw).abs() < 0.001);
            continue;
        }

        for suppression in [-17, 0] {
            leader
                .transform()
                .borrow_mut()
                .set_position(&Vec3::new(100., 1., 18.));
            role.set_native_yaw(30.);
            role.set_interaction_facing(suppression);
            let mut interaction = scene
                .begin_npc_interaction(leader.clone(), npc.clone(), proc)
                .unwrap();
            assert_eq!(role.interaction_pauses_patrol(), suppression == 0);
            assert!(matches!(
                scene.step_npc_approach(&mut interaction, 0.),
                NpcApproach::Ready
            ));
            if suppression != 0 {
                assert_eq!(role.native_yaw(), original_yaw);
            }
            // A script can suppress restoration after setup has already turned the actor.
            role.set_interaction_facing(2);
            role.set_native_yaw(70.);
            interaction.finish(true);
            assert!(!role.interaction_pauses_patrol());
            assert!((role.native_yaw() - 70.).abs() < 0.001);
        }
    }
}

#[test]
fn scripted_item_trigger_uses_live_visible_position_proc_and_layer() {
    let mut item = node(12, 11, u16::MAX);
    item.sce_proc_id = 500;
    let item_scene = scene(vec![item]);
    item_scene.load_objects_for_test();
    cache_player(&item_scene, Vec3::new(0., 10., 0.));
    let entity = item_scene.get_root_object(12).unwrap();
    entity
        .transform()
        .borrow_mut()
        .set_position(&Vec3::new(75., 10., 0.));
    assert_eq!(
        item_scene.test_item_trigger(&Vec3::new(75., 10., 0.)),
        Some(500)
    );
    entity.set_visible(false);
    assert_eq!(item_scene.test_item_trigger(&Vec3::new(75., 10., 0.)), None);
    entity.set_visible(true);
    item_scene.set_mechanism_player(Some((item_scene.get_role_entity(0).unwrap(), 1)));
    assert_eq!(item_scene.test_item_trigger(&Vec3::new(75., 10., 0.)), None);

    let mut zero = node(13, 16, u16::MAX);
    zero.sce_proc_id = 0;
    let zero_scene = scene(vec![zero]);
    zero_scene.load_objects_for_test();
    cache_player(&zero_scene, Vec3::new(0., 10., 0.));
    assert_eq!(zero_scene.test_item_trigger(&Vec3::new(0., 10., 0.)), None);
}

#[test]
fn scripted_teapot_becomes_interactable_when_the_plot_activates_it() {
    let mut teapot = node(6, 16, u16::MAX);
    teapot.active = 0;
    teapot.sce_proc_id = 1901;
    teapot.position = Vec3::new(24.837112, 44.123825, -117.490524);
    let position = teapot.position;
    let item_scene = scene(vec![teapot]);
    item_scene.load_objects_for_test();
    cache_player(&item_scene, position);
    let entity = item_scene.get_root_object(6).unwrap();

    entity.set_visible(false);
    assert_eq!(item_scene.test_item_trigger(&position), None);
    entity.set_visible(true);
    assert_eq!(item_scene.test_item_trigger(&position), Some(1901));
    entity.set_visible(false);
    assert_eq!(item_scene.test_item_trigger(&position), None);
}

#[test]
fn scripted_teapot_visibility_survives_save_and_scene_reload() {
    let mut teapot = node(6, 16, u16::MAX);
    teapot.active = 0;
    teapot.sce_proc_id = 1901;
    let position = teapot.position;
    let item_scene = scene(vec![teapot.clone()]);
    item_scene.load_objects_for_test();
    let mut saved = PersistentState::new("OpenPAL3".into());

    for visible in [true, false] {
        item_scene.get_root_object(6).unwrap().set_visible(visible);
        item_scene.snapshot_mechanisms(&mut saved);
        let saved: PersistentState =
            serde_json::from_str(&serde_json::to_string(&saved).unwrap()).unwrap();
        let restored = scene(vec![teapot.clone()]);
        restored.load_objects_for_test();
        restored.get_root_object(6).unwrap().set_visible(!visible);
        restored.restore_mechanisms(&saved);
        cache_player(&restored, position);
        assert_eq!(restored.get_root_object(6).unwrap().visible(), visible);
        assert_eq!(
            restored.test_item_trigger(&position),
            visible.then_some(1901)
        );
    }
}

#[test]
fn ground_pickup_continues_its_action_when_navigation_approach_is_blocked() {
    let mut pickup = node(41, 41, u16::MAX);
    pickup.position = Vec3::new(99., 10., 0.);
    pickup.ladder_nav_coord1.0 = 6601;
    let blocked = NavMapPoint {
        height: 10.,
        distance_to_border: 0,
    };
    let scene = scene_with_nav(
        vec![pickup],
        "m17",
        NavFile {
            version: 1,
            maps: vec![NavMap {
                layer_triggers: None,
                min_coord: Vec3::new(-200., 0., -200.),
                max_coord: Vec3::new(400., 0., 400.),
                width: 29,
                height: 29,
                map: vec![vec![blocked; 29]; 29],
            }],
            unknown2: vec![],
        },
        crate::GameType::PAL3,
    );
    cache_player(&scene, Vec3::new(0., 10., 0.));
    assert_eq!(
        scene.interact_mechanism(0, &Vec3::new(0., 10., 0.)),
        Some(None)
    );
    scene.update_mechanisms(2.);
    assert_eq!(scene.take_pickup_rewards(), [(6601, 0)]);
    assert!(!scene.mechanism_input_locked());
    assert_eq!(
        scene
            .get_role_entity(0)
            .unwrap()
            .transform()
            .borrow()
            .position()
            .x,
        0.
    );
    assert!(!scene.get_root_object(41).unwrap().visible());
    scene.update_mechanisms(1.);
    assert!(scene.take_pickup_rewards().is_empty());
}

#[test]
fn ordinary_path_uses_native_linear_knot_tangent_carries_and_disembarks() {
    let scene = transport_scene(path_node(0), true);
    cache_player(&scene, Vec3::new(0., 10., 0.));
    assert_eq!(
        scene.interact_mechanism(0, &Vec3::new(0., 10., 0.)),
        Some(None)
    );
    scene.update_mechanisms(0.);
    scene.update_mechanisms(1.);
    let platform = scene.get_root_object(5).unwrap();
    let position = platform.transform().borrow().position();
    assert_eq!((position.x, position.z), (100., 0.));
    let player = scene.get_role_entity(0).unwrap();
    {
        let transform = player.transform();
        let transform = transform.borrow();
        let matrix = transform.matrix();
        assert!(matrix[0][2].abs() > matrix[2][2].abs());
    }
    assert!(scene.mechanism_input_locked());
    scene.update_mechanisms(1.01);
    scene.update_mechanisms(1.);
    assert!(!scene.mechanism_input_locked());
    assert_eq!(
        {
            let p = platform.transform().borrow().position();
            (p.x, p.z)
        },
        (100., 100.)
    );
}

#[test]
fn ordinary_path_blocked_at_both_ends_reverses_again_at_start() {
    let scene = transport_scene(path_node(0), false);
    cache_player(&scene, Vec3::new(0., 10., 0.));
    scene.interact_mechanism(0, &Vec3::new(0., 10., 0.));
    scene.update_mechanisms(0.);
    scene.update_mechanisms(2.01);
    assert!(scene.mechanism_input_locked());
    scene.update_mechanisms(2.01);
    assert!(scene.mechanism_input_locked());
    let position = scene
        .get_root_object(5)
        .unwrap()
        .transform()
        .borrow()
        .position();
    assert_eq!((position.x, position.z), (0., 0.));
    scene.update_mechanisms(0.5);
    let position = scene
        .get_root_object(5)
        .unwrap()
        .transform()
        .borrow()
        .position();
    assert_eq!((position.x, position.z), (50., 0.));
}

#[test]
fn path_transport_releases_input_if_controlled_player_disappears_mid_motion() {
    let scene = transport_scene(path_node(0), true);
    cache_player(&scene, Vec3::new(0., 10., 0.));
    scene.interact_mechanism(0, &Vec3::new(0., 10., 0.));
    scene.update_mechanisms(0.);
    scene.update_mechanisms(0.5);
    assert!(scene.mechanism_input_locked());
    scene.set_mechanism_player(None);
    scene.update_mechanisms(0.);
    assert!(!scene.mechanism_input_locked());
}

#[test]
fn ordinary_path_restores_inflight_without_reboarding_or_spending_again() {
    let mut path = path_node(0);
    path.remaining_triggers = 2;
    let scene = transport_scene(path.clone(), true);
    cache_player(&scene, Vec3::new(0., 10., 0.));
    scene.interact_mechanism(0, &Vec3::new(0., 10., 0.));
    scene.update_mechanisms(0.);
    scene.update_mechanisms(0.5);
    let mut saved = PersistentState::new("OpenPAL3".into());
    scene.snapshot_mechanisms(&mut saved);
    let restored = transport_scene(path, true);
    cache_player(&restored, Vec3::new(50., 10., 0.));
    restored.restore_mechanisms(&saved);
    assert!(restored.mechanism_input_locked());
    restored.update_mechanisms(1.51);
    restored.update_mechanisms(1.);
    assert!(!restored.mechanism_input_locked());
    let mut final_state = PersistentState::new("OpenPAL3".into());
    restored.snapshot_mechanisms(&mut final_state);
    assert_eq!(
        final_state.mechanism_states("m17", "7").unwrap()[&5].remaining,
        1
    );
}

#[test]
fn switch_link_moves_empty_path_transport_without_generic_trigger() {
    let mut switch = node(9, 23, 5);
    switch.ladder_nav_coord1 = (1, 1);
    let scene = transport_scene_with_nodes(vec![switch, {
        let mut path = path_node(0);
        path.switch_state = 0;
        path
    }]);
    scene.trigger_mechanism(9);
    scene.update_mechanisms(0.);
    scene.update_mechanisms(0.5);
    let position = scene
        .get_root_object(5)
        .unwrap()
        .transform()
        .borrow()
        .position();
    assert_eq!((position.x, position.z), (50., 0.));
    assert!(!scene.mechanism_input_locked());
}

fn transport_scene_with_nodes(nodes: Vec<ScnNode>) -> ScnScene {
    let point = NavMapPoint {
        height: 10.,
        distance_to_border: 2,
    };
    scene_with_nav(
        nodes,
        "m17",
        NavFile {
            version: 1,
            maps: vec![NavMap {
                layer_triggers: None,
                min_coord: Vec3::new(-200., 0., -200.),
                max_coord: Vec3::new(400., 0., 400.),
                width: 29,
                height: 29,
                map: vec![vec![point; 29]; 29],
            }],
            unknown2: vec![],
        },
        crate::GameType::PAL3,
    )
}

#[test]
fn free_path_mode_selects_segment_and_uses_ninety_units_per_second() {
    let scene = transport_scene(path_node(1), true);
    cache_player(&scene, Vec3::new(0., 10., 0.));
    scene.interact_mechanism(0, &Vec3::new(0., 10., 0.));
    scene.update_mechanisms(0.);
    scene.update_mechanisms(0.);
    scene.update_mechanisms(0.5);
    let position = scene
        .get_root_object(5)
        .unwrap()
        .transform()
        .borrow()
        .position();
    assert!((position.x - 45.).abs() < 0.001);
    assert_eq!(position.z, 0.);
    scene.update_mechanisms(1.);
    scene.update_mechanisms(1.);
    let mut saved = PersistentState::new("OpenPAL3".into());
    scene.snapshot_mechanisms(&mut saved);
    let transport = saved.mechanism_states("m17", "7").unwrap()[&5]
        .platform
        .as_ref()
        .unwrap()
        .transport
        .as_ref()
        .unwrap();
    assert!(
        !scene.mechanism_input_locked(),
        "phase={:?} rider={:?} exit={:?}",
        transport.phase,
        transport.rider,
        transport.exit
    );
}
