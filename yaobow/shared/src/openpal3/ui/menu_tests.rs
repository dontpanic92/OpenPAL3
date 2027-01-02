//! Native PAL3/PAL3A HUD and in-game menu regressions.

use super::super::save_load::AudioControls;
use super::*;

use std::{cell::RefCell, rc::Rc, sync::Arc};

use crate::openpal3::{
    comdef::{IPal3MenuState, IPal3StatusRenderer, IPal3UiAtlas, IPal3UiAtlasImpl},
    loaders::stats::StatsData,
    menu_state::Pal3MenuState,
    states::{persistent_state::PersistentState, stats::Resource},
    ui::Pal3StatusRenderer,
};
use crosscom::ComRc;
use radiance::audio::AudioMix as Pal3AudioMix;
use radiance_scripting::{
    comdef::services::{IAtlasPage, ISprite, ISpriteImpl, ISpriteService, ISpriteServiceImpl},
    services::ui_host_recording::{RecordingUiHost, UiCall},
};

struct StatusHarness {
    renderer: ComRc<IPal3StatusRenderer>,
    ui: ComRc<radiance::comdef::IUiHost>,
    recorder: Rc<RecordingUiHost>,
    game: ComRc<IPal3MenuState>,
    state: Rc<RefCell<PersistentState>>,
}

#[test]
fn inn_uses_title_layouts_and_requires_a_new_press_after_the_price_guard() {
    use crate::{
        GameType,
        openpal3::ui::inn::{InnAction, InnUiState, InnView},
    };
    use imgui::MouseButton;

    for (game, top, rest_y, price, yes_y) in [
        (
            GameType::PAL3,
            [360., 136., 428., 168.],
            205.,
            [300., 200., 608., 309.],
            290.,
        ),
        (
            GameType::PAL3A,
            [367., 147., 434., 173.],
            210.,
            [300., 200., 556., 328.],
            310.,
        ),
    ] {
        let native = StatusHarness::new(None, &[]);
        native.recorder.set_display_size(800, 600);
        let ui_mgr = crate::test_imgui::ui_manager();
        let labels = ["聊天", "住宿", "退出"].map(str::to_owned);
        let mut input = InnUiState::default();
        let mut frame = |view, x, y, down| {
            native.recorder.calls.borrow_mut().clear();
            native.recorder.mouse_pos.replace((x, y));
            native.recorder.mouse_is_down.replace(down);
            ui_mgr.with_io(|io| io.add_mouse_button_event(MouseButton::Left, down));
            ui_mgr.frame(0.016, |ui| {
                native.renderer.inner::<Pal3StatusRenderer>().render_inn(
                    &native.ui,
                    ui,
                    game,
                    view,
                    &mut input,
                    Default::default(),
                )
            })
        };
        let draws = |name: &str, rect| {
            native.recorder.calls.borrow().iter().any(|call| {
                matches!(call, UiCall::ImageRect { texture_com_id, x0, y0, x1, y1, .. }
                    if *texture_com_id == sprite_id(name) && [*x0, *y0, *x1, *y1] == rect)
            })
        };
        let (middle, bottom, rest_rect, rest_label_y, press_offset, raw) =
            if game == GameType::PAL3A {
                (
                    [358., 198., 445., 223.],
                    [367., 248., 433., 259.],
                    [357., 198., 446., 223.],
                    204.,
                    2.,
                    "ui/SubGame/HockShop/Control",
                )
            } else {
                (
                    [351., 193., 437., 215.],
                    [360., 240., 428., 251.],
                    [350., 192., 440., 216.],
                    197.,
                    3.,
                    "SubGame/HockShop/Control",
                )
            };
        let rest_label_x =
            (rest_rect[0] + rest_rect[2] - native.ui.text_width_size(16., "住宿")) * 0.5;
        let draws_rest_label = |y| {
            native.recorder.calls.borrow().iter().any(|call| matches!(
            call,
            UiCall::TextAt { x, y: row, size: Some(16.), r: 0.05, g: 0.05, b: 0.08, a: 1., s }
                if (*x - rest_label_x).abs() < 0.001 && *row == y && s == "住宿"
        ))
        };
        assert_eq!(frame(InnView::Choice(&labels), 400., rest_y, true), None);
        assert!(draws("ui/Assistant/Deal/FlagT.tga", top));
        assert!(draws("ui/Assistant/Deal/FlagM.tga", middle));
        assert!(draws("ui/Assistant/Deal/FlagB.tga", bottom));
        assert!(draws(&format!("{raw}/rawbtn2.tga"), rest_rect));
        assert!(draws_rest_label(rest_label_y + press_offset));
        assert_eq!(frame(InnView::Choice(&labels), 300., rest_y, true), None);
        assert!(draws(&format!("{raw}/rawbtn0.tga"), rest_rect));
        assert!(draws_rest_label(rest_label_y));
        assert_eq!(
            frame(InnView::Choice(&labels), 400., rest_y, false),
            Some(InnAction::Rest)
        );
        assert!(draws(&format!("{raw}/rawbtn1.tga"), rest_rect));
        assert!(draws_rest_label(rest_label_y));
        let prompt = |ready| InnView::Price {
            text: "住宿共需50文钱",
            ready,
        };
        assert_eq!(frame(prompt(false), 370., yes_y, true), None);
        assert!(draws(
            "ui/GameMainUI/MUIDialog/Normal/DlgBackground.tga",
            price
        ));
        assert_eq!(
            native
                .recorder
                .calls
                .borrow()
                .iter()
                .filter(|call| matches!(call, UiCall::ImageRect { .. }))
                .count(),
            1
        );
        let (x, y, g, b, text) = if game == GameType::PAL3A {
            (372., 256., 1., 1., "住宿共需50文钱")
        } else {
            (
                308.,
                224.,
                251. / 255.,
                31. / 255.,
                "          住宿共需50文钱",
            )
        };
        assert!(native.recorder.calls.borrow().iter().any(|call| matches!(
            call,
            UiCall::TextAt { x: col, y: row, size: Some(16.), r: 1., g: green, b: blue, a: 1., s }
                if *col == x && *row == y && *green == g && *blue == b && s == text
        )));
        let yes_rect = if game == GameType::PAL3A {
            [326., 298., 415., 323.]
        } else {
            [326., 278., 415., 303.]
        };
        // Arming while the mouse is still held cannot turn the old press into Yes.
        assert_eq!(frame(prompt(true), 370., yes_y, true), None);
        assert!(draws("ui/GameMainUI/MUIDialog/Normal/Yes1.tga", yes_rect));
        assert_eq!(frame(prompt(true), 370., yes_y, false), None);
        assert!(draws("ui/GameMainUI/MUIDialog/Normal/Yes1.tga", yes_rect));
        assert_eq!(frame(prompt(true), 370., yes_y, true), None);
        assert!(draws("ui/GameMainUI/MUIDialog/Normal/Yes2.tga", yes_rect));
        assert_eq!(frame(prompt(true), 320., yes_y, true), None);
        assert!(draws("ui/GameMainUI/MUIDialog/Normal/Yes0.tga", yes_rect));
        assert_eq!(frame(prompt(true), 370., yes_y, true), None);
        assert!(draws("ui/GameMainUI/MUIDialog/Normal/Yes2.tga", yes_rect));
        assert_eq!(
            frame(prompt(true), 370., yes_y, false),
            Some(InnAction::Answer(true))
        );
    }
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH and PAL3A_ASSET_PATH"]
fn inn_draws_shipped_bitmap_glyphs_at_native_advances() {
    use crate::{
        GameType,
        openpal3::ui::{
            SaveFont,
            field_cursor::tests::RecordingFactory,
            inn::{InnUiState, InnView},
        },
    };
    use radiance_scripting::services::{ImguiTextureCache, sprite::SpriteUploader};

    for (game, key, button_center, label_y, [price_x, price_y]) in [
        (GameType::PAL3, "PAL3_ASSET_PATH", 395., 173., [388., 224.]),
        (
            GameType::PAL3A,
            "PAL3A_ASSET_PATH",
            401.5,
            179.,
            [372., 256.],
        ),
    ] {
        let mut cache = ImguiTextureCache::new(Rc::new(RecordingFactory::default()));
        let vfs = packfs::init_virtual_fs(std::env::var_os(key).expect(key), None);
        let font = Rc::new(SaveFont::load(&vfs, SpriteUploader::new(&cache)).unwrap());
        let renderer = Pal3StatusRenderer::create_with_save_font(
            ComRc::<ISpriteService>::from_object(TestSprites),
            ComRc::<IPal3UiAtlas>::from_object(TestAtlas),
            None,
            Some(font),
        );
        let (recorder, host) = RecordingUiHost::create();
        recorder.set_display_size(800, 600);
        let ui_mgr = crate::test_imgui::ui_manager();
        let mut draw = |view| {
            recorder.calls.borrow_mut().clear();
            ui_mgr.frame(0.016, |ui| {
                renderer.inner::<Pal3StatusRenderer>().render_inn(
                    &host,
                    ui,
                    game,
                    view,
                    &mut InnUiState::default(),
                    Default::default(),
                );
            });
            let calls = recorder.calls.borrow();
            assert!(
                !calls
                    .iter()
                    .any(|call| matches!(call, UiCall::TextAt { .. }))
            );
            calls
                .iter()
                .filter_map(|call| match call {
                    UiCall::TintedImageRect {
                        texture_com_id,
                        rect,
                        ..
                    } => {
                        assert!(cache.resolve(i64::from(*texture_com_id)).is_some());
                        Some(*rect)
                    }
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let labels = ["金9".into(), String::new(), String::new()];
        let left = button_center - 12.;
        assert_eq!(
            draw(InnView::Choice(&labels)),
            [
                [left, label_y, left + 16., label_y + 16.],
                [left + 16., label_y, left + 24., label_y + 16.]
            ],
        );
        let glyphs = draw(InnView::Price {
            text: "住宿共需50文钱",
            ready: false,
        });
        let mut x = price_x;
        let expected = [16., 16., 16., 16., 8., 8., 16., 16.].map(|width| {
            let rect = [x, price_y, x + width, price_y + 16.];
            x += width;
            rect
        });
        assert_eq!(glyphs, expected);
        if game == GameType::PAL3 {
            assert_eq!(
                draw(InnView::Price {
                    text: "9\n金",
                    ready: false,
                }),
                [[388., 224., 396., 240.], [308., 240., 324., 256.]],
            );
        }
    }
}

#[test]
fn inn_choice_supports_the_same_keyboard_navigation_in_both_titles() {
    use crate::{
        GameType,
        openpal3::ui::inn::{InnAction, InnUiState, InnView},
    };
    use imgui::Key;

    for game in [GameType::PAL3, GameType::PAL3A] {
        let native = StatusHarness::new(None, &[]);
        native.recorder.set_display_size(800, 600);
        native.recorder.mouse_pos.replace((0., 0.));
        let ui_mgr = crate::test_imgui::ui_manager();
        let labels = ["Chat", "Rest", "Leave"].map(str::to_owned);
        let mut state = InnUiState::default();
        let mut edge = |key, down| {
            ui_mgr.with_io(|io| io.add_key_event(key, down));
            ui_mgr.frame(0.016, |ui| {
                native.renderer.inner::<Pal3StatusRenderer>().render_inn(
                    &native.ui,
                    ui,
                    game,
                    InnView::Choice(&labels),
                    &mut state,
                    Default::default(),
                )
            })
        };
        for (key, action) in [
            (Key::Enter, None),
            (Key::UpArrow, None),
            (Key::Enter, Some(InnAction::Chat)),
            (Key::DownArrow, None),
            (Key::Enter, Some(InnAction::Rest)),
            (Key::DownArrow, None),
            (Key::DownArrow, None),
            (Key::Enter, Some(InnAction::Leave)),
            (Key::Tab, None),
            (Key::Enter, Some(InnAction::Chat)),
        ] {
            assert_eq!(edge(key, true), action, "{game:?}: {key:?}");
            assert_eq!(edge(key, false), None);
        }
    }
}

#[test]
fn inn_pad_focus_ignores_a_parked_cursor_and_mouse_can_take_back_control() {
    use crate::{
        GameType,
        openpal3::ui::inn::{InnAction, InnUiState, InnView},
    };
    use radiance::{
        input::{Axis, AxisState, InputEngine, Key, KeyState, SyntheticInputBridge},
        ui::UiPadInput,
    };

    struct IdleInput;
    impl InputEngine for IdleInput {
        fn get_key_state(&self, _: Key) -> KeyState {
            KeyState::default()
        }

        fn get_axis_state(&self, _: Axis) -> AxisState {
            AxisState::default()
        }
    }

    let native = StatusHarness::new(None, &[]);
    native.recorder.set_display_size(800, 600);
    let ui_mgr = crate::test_imgui::ui_manager();
    let labels = ["Chat", "Rest", "Leave"].map(str::to_owned);
    let mut input = InnUiState::default();
    let bridge = SyntheticInputBridge::new(Rc::new(RefCell::new(IdleInput)));
    let mut frame = |view, pos, down, pad| {
        if let Some(key) = pad {
            bridge.tap(key);
        }
        native.recorder.mouse_pos.replace(pos);
        native.recorder.mouse_is_down.replace(down);
        ui_mgr.with_io(|io| io.add_mouse_button_event(imgui::MouseButton::Left, down));
        let result = ui_mgr.frame(0.016, |ui| {
            native.renderer.inner::<Pal3StatusRenderer>().render_inn(
                &native.ui,
                ui,
                GameType::PAL3A,
                view,
                &mut input,
                UiPadInput::read(&bridge),
            )
        });
        bridge.end_frame();
        result
    };
    let choice = || InnView::Choice(&labels);
    let chat = (400., 180.);
    assert_eq!(frame(choice(), chat, true, None), None);
    assert_eq!(
        frame(choice(), chat, true, Some(Key::GamePadDPadDown)),
        None
    );
    assert_eq!(frame(choice(), chat, false, None), None);
    assert_eq!(
        frame(choice(), chat, false, Some(Key::GamePadSouth)),
        Some(InnAction::Rest)
    );

    let price = |ready| InnView::Price { text: "50", ready };
    let yes = (370., 310.);
    // The price prompt takes ownership while a choice gesture is in progress.
    assert_eq!(frame(choice(), chat, true, None), None);
    assert_eq!(frame(price(false), yes, true, None), None);
    assert_eq!(
        frame(price(false), yes, false, Some(Key::GamePadSouth)),
        None
    );
    assert_eq!(frame(price(true), yes, false, None), None);
    assert_eq!(
        frame(price(true), yes, false, Some(Key::GamePadSouth)),
        Some(InnAction::Answer(false))
    );
    assert_eq!(
        frame(price(true), yes, false, Some(Key::GamePadDPadLeft)),
        None
    );
    assert_eq!(
        frame(price(true), yes, false, Some(Key::GamePadSouth)),
        Some(InnAction::Answer(true))
    );
    assert_eq!(
        frame(price(true), yes, false, Some(Key::GamePadEast)),
        Some(InnAction::Answer(false))
    );
    assert_eq!(frame(price(true), yes, true, None), None);
    assert_eq!(
        frame(price(true), yes, false, None),
        Some(InnAction::Answer(true))
    );
}

#[test]
fn kill_flyer_native_entry_draws_gold_fly_and_start_control() {
    let native = StatusHarness::new(None, &[]);
    native.recorder.set_display_size(800, 600);
    native.recorder.mouse_pos.replace((400., 400.));
    assert!(!native.renderer.render_kill_flyer(native.ui.clone(), false));
    let art = |name: &str| {
        native.recorder.calls.borrow().iter().any(|call| {
            matches!(call,
        UiCall::ImageRect { texture_com_id, .. } if *texture_com_id == sprite_id(name))
        })
    };
    assert!(art("/basedata/basedata/SubGame/KillFlyer/Kill.tga"));
    assert!(art("/basedata/basedata/SubGame/KillFlyer/Flyer_gold.tga"));
    native.recorder.mouse_pos.replace((20., 20.));
    native.recorder.mouse_clicked_buttons.borrow_mut()[0] = true;
    native.recorder.calls.borrow_mut().clear();
    assert!(native.renderer.render_kill_flyer(native.ui.clone(), false));
    assert!(art("/basedata/basedata/SubGame/KillFlyer/Kill_pa.tga"));
    native.recorder.calls.borrow_mut().clear();
    assert!(!native.renderer.render_kill_flyer(native.ui.clone(), true));
    assert!(!art("/basedata/basedata/SubGame/KillFlyer/Kill_pa.tga"));
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH"]
fn shipped_pal3_kill_flyer_entry_artwork_exists() {
    use mini_fs::StoreExt;
    let vfs = packfs::init_virtual_fs(std::env::var("PAL3_ASSET_PATH").unwrap(), None);
    for name in ["Kill", "Kill_pa", "Flyer_gold"] {
        let path = format!("/basedata/basedata/SubGame/KillFlyer/{name}.tga");
        assert!(vfs.open(&path).is_ok(), "{path}");
    }
}

#[test]
fn smelting_controls_use_original_rectangles_and_require_an_available_selection() {
    use super::super::smelting::{FLAG, FRAME, GRID, SELECTION, SmeltingView, WORD};
    use crate::openpal3::{
        loaders::stats::test_data_with_items,
        smelting::{Action, Phase, Recipe, Smelting},
        states::inventory::InventoryState,
    };
    use fileformats::pal3::gdb::ItemDefinition;

    let data = test_data_with_items(&[
        ItemDefinition {
            id: 7001,
            name: "Bone".into(),
            category: 12,
            smelt_input: 7002,
            smelt_output: 7003,
            ..Default::default()
        },
        ItemDefinition {
            id: 7002,
            name: "Ore".into(),
            ..Default::default()
        },
        ItemDefinition {
            id: 7003,
            name: "Product".into(),
            ..Default::default()
        },
    ]);
    let mut inventory = InventoryState::default();
    inventory.add_stack(7001, 3);
    inventory.add_stack(7002, 8);
    let mut session = Smelting::default();
    session.phase = Phase::Parent;
    session.apply(Action::OpenList, &data, &mut inventory);
    let recipe = session.rows[0];
    session.apply(Action::Select(recipe), &data, &mut inventory);
    let native = StatusHarness::new(None, &[]);
    native.recorder.set_display_size(800, 600);
    let renderer = native.renderer.inner::<Pal3StatusRenderer>();
    let paint = |session: &Smelting, preview| {
        renderer.render_smelting(
            &native.ui,
            SmeltingView {
                session,
                data: &data,
                inventory: &inventory,
                preview,
            },
        )
    };
    assert_eq!(paint(&session, 0), None);
    for (name, rect) in [
        (FLAG, [220., 6., 348., 134.]),
        (WORD, [265., 150., 281., 182.]),
        (FRAME, [342., 20., 715., 414.]),
        (GRID, [362., 331., 695., 360.]),
        (SELECTION, [363., 70., 660., 99.]),
    ] {
        assert!(
            native
                .recorder
                .calls
                .borrow()
                .iter()
                .any(|call| matches!(call,
            UiCall::ImageRect { texture_com_id, x0, y0, x1, y1, .. }
            if *texture_com_id == sprite_id(name) && [*x0, *y0, *x1, *y1] == rect)),
            "{name}"
        );
    }
    for (value, x) in [("Bone", 366.), ("3", 477.), ("Ore", 513.), ("8", 624.)] {
        assert!(
            native
                .recorder
                .calls
                .borrow()
                .iter()
                .any(|call| matches!(call,
            UiCall::TextAt { s, x: left, y, .. } if s == value && *left == x && *y == 75.))
        );
    }
    assert!(
        !native
            .recorder
            .calls
            .borrow()
            .iter()
            .any(|call| matches!(call,
        UiCall::TextAt { s, .. } if s == "Product"))
    );
    native.recorder.mouse_pos.replace((400., 75.));
    native.recorder.mouse_clicked_buttons.borrow_mut()[0] = true;
    session.selected = None;
    assert_eq!(paint(&session, 0), Some(Action::Select(recipe)));
    native.recorder.mouse_pos.replace((250., 580.));
    assert_eq!(paint(&session, 0), None);
    session.selected = Some(Recipe {
        ingredient: 999,
        ..recipe
    });
    assert_eq!(paint(&session, 0), None);
    session.selected = Some(recipe);
    assert_eq!(paint(&session, 0), Some(Action::Stage));
    session.phase = Phase::Prompt(recipe);
    assert_eq!(paint(&session, 0), None);
    native.recorder.mouse_pos.replace((547., 580.));
    assert_eq!(paint(&session, 0), Some(Action::Cancel));
    native.recorder.mouse_pos.replace((395., 428.));
    assert_eq!(paint(&session, 0), Some(Action::Acknowledge));
    session.phase = Phase::Heating {
        recipe,
        elapsed: 0.,
    };
    native.recorder.mouse_pos.replace((780., 575.));
    assert_eq!(paint(&session, 0), None);
    session.phase = Phase::Result {
        recipe,
        acknowledged: false,
    };
    assert_eq!(paint(&session, 42), Some(Action::Exit));
    assert!(
        native
            .recorder
            .calls
            .borrow()
            .iter()
            .any(|call| matches!(call,
        UiCall::ImageRect { texture_com_id: 42, x0, y0, x1, y1, .. }
        if [*x0, *y0, *x1, *y1] == [93., 159., 303., 369.]))
    );
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH"]
fn smelting_shipped_list_art_and_recipes_scroll_past_ten_rows() {
    use super::super::smelting::{FLAG, FRAME, GRID, SELECTION, SmeltingView, WORD};
    use crate::openpal3::smelting::{Action, Phase, Smelting};
    use crate::openpal3::{
        loaders::tli::TliDict,
        states::inventory::InventoryState,
        ui_atlas::{AtlasManifest, Pal3UiAtlas},
    };
    use common::store_ext::StoreExt2;
    use mini_fs::StoreExt;
    let vfs = packfs::init_virtual_fs(std::env::var("PAL3_ASSET_PATH").unwrap(), None);
    let bytes = vfs
        .read_to_end(Pal3UiAtlas::manifest_path(AtlasManifest::Tli))
        .unwrap();
    let atlas = TliDict::parse(&bytes);
    for name in [
        FLAG,
        WORD,
        FRAME,
        GRID,
        SELECTION,
        "ui/GameMainUI/MUIDialog/Normal/Yes0.tga",
        "ui/GameMainUI/MUIDialog/Normal/UnYes.tga",
        "ui/GameMainUI/MUIDialog/Normal/No0.tga",
        "ui/GameMainUI/MUIDialog/Normal/UnNo.tga",
        "ui/GameMainUI/Communal/Info.tga",
        "ui/GameMainUI/Communal/StpCtl/Exit0.tga",
        "ui/GameMainUI/Communal/Scroll/scrollbar0.tga",
        "ui/Assistant/Deal/FlagT.tga",
        "ui/Assistant/Deal/FlagM.tga",
        "ui/Assistant/Deal/FlagB.tga",
        "SubGame/HockShop/Control/rawbtn0.tga",
        "SubGame/HockShop/Control/unrawbtn.tga",
        "ui/scene/page0.tga",
    ] {
        assert!(
            atlas.get(name).is_some() || vfs.open(&format!("/basedata/basedata/{name}")).is_ok(),
            "{name}"
        );
    }
    let bytes = vfs
        .read_to_end("/basedata/basedata/cbdata/PAL3_Softstar.gdb")
        .unwrap();
    let combat = vfs
        .read_to_end_from_gbk("/basedata/basedata/datascript/combat.ini")
        .unwrap();
    let data = StatsData::load(&bytes, &combat).unwrap();
    let mut inventory = InventoryState::default();
    for item in data
        .items()
        .filter(|item| item.category == 12 && item.smelt_input != 0 && item.smelt_output != 0)
    {
        inventory.add_stack(item.id, 1);
        inventory.add_stack(item.smelt_input, 2);
    }
    let mut session = Smelting::default();
    session.open(&vfs, Some(1410));
    for id in [
        4, 51, 52, 53, 157, 158, 163, 166, 181, 267, 356, 357, 358, 359, 361, 362,
    ] {
        assert!(!session.text(id, "").is_empty(), "{id}");
    }
    session.apply(Action::OpenList, &data, &mut inventory);
    assert!(session.rows.len() > 10);
    session.apply(Action::Acknowledge, &data, &mut inventory);
    let recipe = session.rows[0];
    let before = inventory.clone();
    session.apply(Action::Select(recipe), &data, &mut inventory);
    session.apply(Action::Stage, &data, &mut inventory);
    assert_eq!(
        inventory.quantity(recipe.ingredient),
        before.quantity(recipe.ingredient) - 1
    );
    assert_eq!(
        inventory.quantity(recipe.input),
        before.quantity(recipe.input) - 1
    );
    session.advance(60., &mut inventory);
    assert_eq!(session.phase, Phase::Prompt(recipe));
    session.apply(Action::Cancel, &data, &mut inventory);
    assert_eq!(session.phase, Phase::Cancelled);
    assert_eq!(
        inventory.quantity(recipe.ingredient),
        before.quantity(recipe.ingredient)
    );
    assert_eq!(
        inventory.quantity(recipe.input),
        before.quantity(recipe.input)
    );
    session.apply(Action::Acknowledge, &data, &mut inventory);
    session.apply(Action::Stage, &data, &mut inventory);
    session.apply(Action::Acknowledge, &data, &mut inventory);
    assert_eq!(session.apply(Action::Exit, &data, &mut inventory), None);
    assert_eq!(session.apply(Action::Cancel, &data, &mut inventory), None);
    assert_eq!(session.apply(Action::Chat, &data, &mut inventory), None);
    session.advance(f32::INFINITY, &mut inventory);
    session.advance(5., &mut inventory);
    assert_eq!(
        session.phase,
        Phase::Heating {
            recipe,
            elapsed: 5.
        }
    );
    assert_eq!(
        inventory.quantity(recipe.output),
        before.quantity(recipe.output)
    );
    session.advance(0.01, &mut inventory);
    session.advance(5., &mut inventory);
    assert_eq!(
        session.phase,
        Phase::Result {
            recipe,
            acknowledged: false
        }
    );
    assert_eq!(
        inventory.quantity(recipe.output),
        before.quantity(recipe.output) + 1
    );
    session.apply(Action::Acknowledge, &data, &mut inventory);
    assert_eq!(
        session.phase,
        Phase::Result {
            recipe,
            acknowledged: true
        }
    );
    assert_eq!(session.apply(Action::Chat, &data, &mut inventory), None);
    assert_eq!(session.apply(Action::Exit, &data, &mut inventory), None);
    assert_eq!(session.phase, Phase::Leaving);
    assert_eq!(
        session.apply(Action::Acknowledge, &data, &mut inventory),
        None
    );
    assert_eq!(session.phase, Phase::Parent);
    assert_eq!(
        session.apply(Action::Chat, &data, &mut inventory),
        Some(1410)
    );
    assert_eq!(session.apply(Action::Chat, &data, &mut inventory), None);
    session.open(&vfs, Some(1410));
    assert_eq!(session.apply(Action::Exit, &data, &mut inventory), None);
    session.open(&vfs, None);
    assert!(!session.can_chat());
    session.apply(Action::OpenList, &data, &mut inventory);
    let native = StatusHarness::new(None, &[]);
    let renderer = native.renderer.inner::<Pal3StatusRenderer>();
    let paint = || {
        renderer.render_smelting(
            &native.ui,
            SmeltingView {
                session: &session,
                data: &data,
                inventory: &inventory,
                preview: 0,
            },
        )
    };
    native.recorder.set_display_size(800, 600);
    native.recorder.mouse_pos.replace((400., 338.));
    native.recorder.mouse_clicked_buttons.borrow_mut()[0] = true;
    assert_eq!(paint(), Some(Action::Select(session.rows[9])));
    native.recorder.set_mouse_wheel(-1.);
    assert_eq!(paint(), Some(Action::Select(session.rows[10])));
    native.recorder.set_mouse_wheel(0.);
    native.recorder.mouse_pos.replace((675., 340.));
    native.recorder.set_mouse_down(true);
    assert_eq!(paint(), None);
    native.recorder.set_mouse_down(false);
    native.recorder.mouse_pos.replace((400., 338.));
    assert_eq!(paint(), Some(Action::Select(*session.rows.last().unwrap())));
    renderer.reset_smelting();
    assert_eq!(paint(), Some(Action::Select(session.rows[9])));
}

#[test]
fn deal_lists_use_native_rows_and_reach_the_last_buy_and_sell_items() {
    use super::super::deal::{DealAction, DealRow, DealView, DealWindow, FOOTER_ART};
    use fileformats::pal3::gdb::ItemDefinition;

    let items = (0..35)
        .map(|i| ItemDefinition {
            id: 7000 + i,
            name: format!("Item {i}"),
            ..Default::default()
        })
        .collect::<Vec<_>>();
    let rows = items
        .iter()
        .map(|item| DealRow {
            item,
            price: 10,
            owned: if item.id == 7033 { 97 } else { 2 },
            limit: 2,
            equipment_stock: false,
        })
        .collect::<Vec<_>>();
    for (game, x, y, buy_rows, sale_rows) in [
        (crate::GameType::PAL3, 476., 81., 13, 12),
        (crate::GameType::PAL3A, 466., 63., 14, 14),
    ] {
        let native = StatusHarness::new(Some(Rc::new(menu_data().with_game_for_test(game))), &[]);
        let sprites = ComRc::<ISpriteService>::from_object(TestSprites);
        let atlas = ComRc::<IPal3UiAtlas>::from_object(TestAtlas);
        native.recorder.set_display_size(800, 600);
        for selling in [false, true] {
            let mut window = DealWindow::default();
            window.prepare(&atlas, &sprites, game == crate::GameType::PAL3A);
            let count = if selling { sale_rows } else { buy_rows };
            let mut paint = |keys, selected, quantity, px, py, press, down, wheel| {
                native.recorder.mouse_pos.replace((px, py));
                native.recorder.mouse_clicked_buttons.borrow_mut()[0] = press;
                native.recorder.set_mouse_down(down);
                native.recorder.set_mouse_wheel(wheel);
                native.recorder.calls.borrow_mut().clear();
                window.paint(
                    &native.ui,
                    &native.game,
                    DealView {
                        cart: None,
                        rows: &rows,
                        party: &[],
                        selected,
                        quantity,
                        selling,
                        category: Default::default(),
                        can_bargain: !selling,
                        offer_floor: None,
                        offer_dialogue: None,
                        merchant: "Merchant",
                        money: 100,
                    },
                    keys,
                )
            };
            assert_eq!(
                paint(
                    BrowserKeys::default(),
                    Some(7000),
                    1,
                    0.,
                    0.,
                    false,
                    false,
                    0.
                ),
                None
            );
            assert!(native.recorder.calls.borrow().iter().any(|call| matches!(call,
                UiCall::ImageRect { texture_com_id, x0, y0, x1, y1, .. }
                if *texture_com_id == sprite_id("ui/assistant/communal/ListBoxSelPic.tga")
                && [*x0, *y0, *x1, *y1] == [x, y, if game == crate::GameType::PAL3A { 759. } else { 732. }, y + 23.])));
            let pal3a = game == crate::GameType::PAL3A;
            let has_art = |name, rect| {
                native.recorder.calls.borrow().iter().any(|call| {
                    matches!(call,
                    UiCall::ImageRect { texture_com_id, x0, y0, x1, y1, .. }
                    if *texture_com_id == sprite_id(name) && [*x0, *y0, *x1, *y1] == rect)
                })
            };
            assert_eq!(
                has_art(
                    "ui/GameMainUI/Communal/TopFrame.tga",
                    [460., 418., 793., 540.]
                ),
                pal3a
            );
            let (word, rect) = if pal3a {
                ("ui/GameMainUI/Communal/wz_wp.tga", [430., 150., 448., 189.])
            } else {
                (
                    "ui/GameMainUI/Communal/Prop_word.tga",
                    [404., 158., 420., 190.],
                )
            };
            if !selling {
                assert!(has_art(word, rect), "{word}: {rect:?}");
            }
            if pal3a {
                for (name, rect) in [
                    (
                        "ui/GameMainUI/Communal/scrollhb.tga",
                        [762., 23., 792., 64.],
                    ),
                    (
                        "ui/GameMainUI/Communal/Scroll/scrollbar4.tga",
                        [768., 80., 790., 106.],
                    ),
                    (
                        "ui/GameMainUI/Communal/Scroll/scrollbar7.tga",
                        [768., 346., 790., 372.],
                    ),
                    (
                        "ui/GameMainUI/Communal/Scroll/scrollbar0.tga",
                        [768., 137., 800., 169.],
                    ),
                ] {
                    assert!(has_art(name, rect), "{name}: {rect:?}");
                }
            }
            let sub_x = match (pal3a, selling) {
                (false, false) => 676.,
                (false, true) => 638.,
                (true, false) => 628.,
                (true, true) => 626.,
            };
            let button_y = y - if pal3a { 5. } else { 4. };
            let sub = if selling { "Sub0" } else { "UnSub" };
            for (sprite, button_x) in [(sub, sub_x), ("Add0", sub_x + 44.)] {
                let button = sprite_id(&format!("ui/assistant/communal/{sprite}.tga"));
                assert!(native.recorder.calls.borrow().iter().any(|call| matches!(call,
                    UiCall::ImageRect { texture_com_id, x0, y0, x1, y1, .. }
                    if *texture_com_id == button
                    && [*x0, *y0, *x1, *y1] == [button_x, button_y, button_x + 24., button_y + 40.])));
            }
            let (top, bottom) = if pal3a { (547., 600.) } else { (564., 599.) };
            let footer = sprite_id(FOOTER_ART[usize::from(pal3a)]);
            let tiles: Vec<_> = native
                .recorder
                .calls
                .borrow()
                .iter()
                .filter_map(|call| match call {
                    UiCall::ImageRect {
                        texture_com_id,
                        x0,
                        y0,
                        x1,
                        y1,
                        u0,
                        u1,
                        ..
                    } if *texture_com_id == footer => {
                        assert_eq!((*y0, *y1), (top, bottom));
                        Some((*x0, *x1, *u0, *u1))
                    }
                    _ => None,
                })
                .collect();
            assert_eq!(tiles.len(), 27);
            let uv = |pixels: f32| 0.125 + (0.75 - 0.125) * pixels / 256.;
            assert_eq!(tiles[0], (0., 30., uv(0.), uv(30.)));
            for (i, &(x0, x1, u0, u1)) in tiles[1..26].iter().enumerate() {
                assert_eq!(
                    (x0, x1, u0, u1),
                    ((i + 1) as f32 * 30., (i + 2) as f32 * 30., uv(30.), uv(60.))
                );
            }
            assert_eq!(tiles[26], (770., 800., uv(60.), uv(90.)));
            let last_y = y + (count - 1) as f32 * 23. + 10.;
            // A scroll between pressing and releasing cannot select the replacement item.
            assert_eq!(
                paint(
                    BrowserKeys::default(),
                    None,
                    1,
                    x + 24.,
                    last_y,
                    true,
                    true,
                    0.
                ),
                None
            );
            assert_eq!(
                paint(
                    BrowserKeys::default(),
                    None,
                    1,
                    x + 24.,
                    last_y,
                    false,
                    false,
                    -100.
                ),
                None
            );
            assert_eq!(
                paint(
                    BrowserKeys::default(),
                    None,
                    1,
                    x + 24.,
                    last_y,
                    true,
                    true,
                    0.
                ),
                None
            );
            assert_eq!(
                paint(
                    BrowserKeys::default(),
                    None,
                    1,
                    x + 24.,
                    last_y,
                    false,
                    false,
                    0.
                ),
                Some(DealAction::Select(7034))
            );
            if pal3a {
                assert!(has_art(
                    "ui/GameMainUI/Communal/Scroll/scrollbar0.tga",
                    [768., 283., 800., 315.]
                ));
                paint(BrowserKeys::default(), None, 1, 788., 290., true, true, 0.);
                assert!(has_art(
                    "ui/GameMainUI/Communal/Scroll/scrollbar2.tga",
                    [768., 283., 800., 315.]
                ));
                paint(BrowserKeys::default(), None, 1, 788., 144., false, true, 0.);
                assert!(has_art(
                    "ui/GameMainUI/Communal/Scroll/scrollbar2.tga",
                    [768., 137., 800., 169.]
                ));
                paint(BrowserKeys::default(), None, 1, 788., 290., false, true, 0.);
                paint(BrowserKeys::default(), None, 1, 788., 120., true, true, 0.);
                assert!(
                    native
                        .recorder
                        .calls
                        .borrow()
                        .iter()
                        .any(|call| matches!(call,
                    UiCall::TextAt { s, .. } if s == "Item 20"))
                );
                paint(BrowserKeys::default(), None, 1, 788., 330., true, true, 0.);
            }
            let mut click = |quantity, x, y| {
                assert_eq!(
                    paint(
                        BrowserKeys::default(),
                        Some(7034),
                        quantity,
                        x,
                        y,
                        true,
                        true,
                        0.
                    ),
                    None
                );
                paint(
                    BrowserKeys::default(),
                    Some(7034),
                    quantity,
                    x,
                    y,
                    false,
                    false,
                    0.,
                )
            };
            let (add_x, add_y) = (sub_x + 50., last_y - 10.);
            let quantity_action = |quantity| {
                Some(if selling {
                    DealAction::SellQuantity {
                        id: 7034,
                        quantity,
                        at_boundary: quantity != 1,
                    }
                } else {
                    DealAction::BuyQuantity {
                        id: 7034,
                        quantity,
                        at_capacity: false,
                    }
                })
            };
            assert_eq!(click(1, add_x, add_y), quantity_action(2));
            assert_eq!(click(2, add_x, add_y), None);
            assert_eq!(click(2, sub_x + 6., add_y), quantity_action(1));
            if selling {
                assert_eq!(click(1, sub_x + 6., add_y), quantity_action(0));
                assert_eq!(click(0, sub_x + 6., add_y), None);
                assert_eq!(click(0, 380., 580.), None);
                assert_eq!(click(0, add_x, add_y), quantity_action(1));
            }
            assert_eq!(click(1, x + 85., 448.), None);
            assert_eq!(click(2, 380., 580.), Some(DealAction::Trade(7034, 2)));
            assert_eq!(click(2, 560., 580.), Some(DealAction::CancelSelection));
            assert_eq!(
                click(2, 786., 575.),
                Some(if selling {
                    DealAction::ExitSale
                } else {
                    DealAction::Leave
                })
            );
            if selling {
                let mut press = |keys, selection, quantity| {
                    paint(keys, selection, quantity, 0., 0., false, false, 0.)
                };
                let add = BrowserKeys {
                    page_up: !pal3a,
                    right: pal3a,
                    ..Default::default()
                };
                let sub = BrowserKeys {
                    page_down: !pal3a,
                    left: pal3a,
                    ..Default::default()
                };
                assert_eq!(press(add, None, 1), None);
                assert_eq!(press(add, Some(7034), 1), quantity_action(2));
                assert_eq!(press(add, Some(7034), 2), quantity_action(2));
                assert_eq!(press(sub, Some(7034), 2), quantity_action(1));
                assert_eq!(press(sub, Some(7034), 0), quantity_action(0));
                let checkout_and_add = BrowserKeys {
                    confirm: !pal3a,
                    space: pal3a,
                    ..add
                };
                assert_eq!(
                    press(checkout_and_add, Some(7034), 1),
                    Some(DealAction::Trade(7034, 1))
                );
                if pal3a {
                    assert_eq!(press(checkout_and_add, Some(7034), 0), None);
                    assert_eq!(
                        press(BrowserKeys { tab: true, ..add }, Some(7034), 1),
                        quantity_action(2)
                    );
                }
            } else {
                let mut press =
                    |keys, id, quantity| paint(keys, Some(id), quantity, 0., 0., false, false, 0.);
                let add = BrowserKeys {
                    page_up: !pal3a,
                    right: pal3a,
                    ..Default::default()
                };
                let sub = BrowserKeys {
                    page_down: !pal3a,
                    left: pal3a,
                    ..Default::default()
                };
                assert_eq!(press(add, 7034, 1), quantity_action(2));
                assert_eq!(press(add, 7034, 2), None);
                assert_eq!(press(sub, 7034, 2), quantity_action(1));
                assert_eq!(press(sub, 7034, 1), None);
                assert_eq!(
                    press(add, 7033, 1),
                    Some(DealAction::BuyQuantity {
                        id: 7033,
                        quantity: 2,
                        at_capacity: true,
                    })
                );
                assert_eq!(
                    press(
                        BrowserKeys {
                            confirm: !pal3a,
                            space: pal3a,
                            ..add
                        },
                        7034,
                        1
                    ),
                    Some(DealAction::Trade(7034, 1))
                );
            }
            assert_eq!(
                paint(
                    BrowserKeys {
                        confirm: true,
                        ..Default::default()
                    },
                    Some(7034),
                    2,
                    0.,
                    0.,
                    false,
                    false,
                    0.
                ),
                Some(DealAction::Trade(7034, 2)),
            );
            assert_eq!(
                paint(
                    BrowserKeys {
                        up: true,
                        ..Default::default()
                    },
                    Some(7034),
                    1,
                    0.,
                    0.,
                    false,
                    false,
                    0.
                ),
                Some(DealAction::Select(7033)),
            );
        }
    }
}

#[test]
fn deal_sale_tabs_use_title_specific_art_and_do_not_appear_while_buying() {
    use super::super::deal::{DealAction, DealView, DealWindow, SaleCategory};

    for (game, second, second_art, pos, last_pos, last_rect, caption, caption_rect) in [
        (
            crate::GameType::PAL3,
            SaleCategory::Treasure,
            "Treasure",
            (540., 55.),
            (750., 55.),
            [737., 30., 779., 80.],
            "Treasure_word",
            [403., 159., 419., 191.],
        ),
        (
            crate::GameType::PAL3A,
            SaleCategory::Attack,
            "Attack",
            (550., 24.),
            (750., 24.),
            [735., -2., 777., 48.],
            "wz_gj",
            [430., 150., 448., 189.],
        ),
    ] {
        let native = StatusHarness::new(Some(Rc::new(menu_data().with_game_for_test(game))), &[]);
        let sprites = ComRc::<ISpriteService>::from_object(TestSprites);
        let atlas = ComRc::<IPal3UiAtlas>::from_object(TestAtlas);
        native.recorder.set_display_size(800, 600);
        let mut window = DealWindow::default();
        window.prepare(&atlas, &sprites, game == crate::GameType::PAL3A);
        let mut paint = |selling, category, keys, (x, y), down| {
            native.recorder.mouse_pos.replace((x, y));
            native.recorder.mouse_clicked_buttons.borrow_mut()[0] = down;
            native.recorder.set_mouse_down(down);
            native.recorder.calls.borrow_mut().clear();
            window.paint(
                &native.ui,
                &native.game,
                DealView {
                    cart: None,
                    rows: &[],
                    party: &[],
                    selected: None,
                    quantity: 1,
                    selling,
                    category,
                    can_bargain: false,
                    offer_floor: None,
                    offer_dialogue: None,
                    merchant: "Merchant",
                    money: 0,
                },
                keys,
            )
        };
        let art = |name| {
            native.recorder.calls.borrow().iter().any(|call| {
                matches!(call,
            UiCall::ImageRect { texture_com_id, .. } if *texture_com_id == sprite_id(name))
            })
        };
        let keys = BrowserKeys::default();
        paint(false, SaleCategory::Recovery, keys, pos, false);
        assert!(!art("ui/GameMainUI/Prop/Resume2.tga"));
        assert!(art("ui/GameMainUI/Communal/Info.tga"));
        assert!(!art("ui/Assistant/Deal/FlagT.tga"));
        paint(true, SaleCategory::Recovery, keys, pos, false);
        assert!(art("ui/GameMainUI/Prop/Resume2.tga"));
        assert!(art("ui/GameMainUI/Communal/Info.tga"));
        assert!(!art("ui/Assistant/Deal/FlagT.tga"));
        assert_eq!(
            art("ui/GameMainUI/Prop/Ancient0.tga"),
            game == crate::GameType::PAL3
        );
        assert!(
            native
                .recorder
                .calls
                .borrow()
                .iter()
                .any(|call| matches!(call,
            UiCall::ImageRect { texture_com_id, x0, y0, x1, y1, .. }
            if *texture_com_id == sprite_id("ui/GameMainUI/Equip/Cloth0.tga")
            && [*x0, *y0, *x1, *y1] == last_rect))
        );
        assert_eq!(paint(true, SaleCategory::Recovery, keys, pos, true), None);
        assert_eq!(
            paint(true, SaleCategory::Recovery, keys, pos, false),
            Some(DealAction::SaleTab(second))
        );
        paint(true, second, keys, (0., 0.), false);
        assert!(art(&format!("ui/GameMainUI/Prop/{second_art}2.tga")));
        assert!(
            native
                .recorder
                .calls
                .borrow()
                .iter()
                .any(|call| matches!(call,
            UiCall::ImageRect { texture_com_id, x0, y0, x1, y1, .. }
            if *texture_com_id == sprite_id(&format!("ui/GameMainUI/Communal/{caption}.tga"))
            && [*x0, *y0, *x1, *y1] == caption_rect))
        );
        assert_eq!(paint(true, second, keys, last_pos, true), None);
        assert_eq!(
            paint(true, second, keys, last_pos, false),
            Some(DealAction::SaleTab(SaleCategory::Equipment))
        );
        assert_eq!(
            paint(
                true,
                SaleCategory::Equipment,
                BrowserKeys {
                    right: game == crate::GameType::PAL3,
                    tab: game == crate::GameType::PAL3A,
                    ..keys
                },
                (0., 0.),
                false
            ),
            (game == crate::GameType::PAL3A).then_some(DealAction::SaleTab(SaleCategory::Recovery)),
        );
    }
}

#[test]
fn deal_sale_categories_offer_equipment_but_exclude_native_protected_items() {
    use super::super::deal::SaleCategory;
    use fileformats::pal3::gdb::ItemDefinition;
    let item = |id, category| ItemDefinition {
        id,
        category,
        ..Default::default()
    };
    for pal3a in [false, true] {
        assert!(SaleCategory::Equipment.contains(&item(80001, 11), pal3a));
        assert!(!SaleCategory::Recovery.contains(&item(80001, 11), pal3a));
        assert!(!SaleCategory::Equipment.contains(&item(8149, 7), pal3a));
        assert!(!SaleCategory::Attack.contains(&item(6119, 2), pal3a));
        assert!(SaleCategory::Material.contains(&item(6510, 12), pal3a));
        assert_eq!(
            SaleCategory::Antique.contains(&item(6600, 4), pal3a),
            !pal3a
        );
    }
}

#[test]
fn deal_equipment_preview_compares_worn_gear_for_eligible_party_members() {
    use super::super::deal::{DealEquipmentRole, DealRow, DealView, DealWindow};
    use fileformats::pal3::gdb::ItemDefinition;

    let weapon = |id, attack, defense| {
        let mut item = ItemDefinition {
            id,
            category: 11,
            usable_by: [true, false, false, true, false],
            ..Default::default()
        };
        item.amounts[3] = attack;
        item.amounts[4] = defense;
        item
    };
    let worn = weapon(80001, 7, 9);
    let stock = weapon(80002, 10, 5);
    let accessory = |id, attack, defense| ItemDefinition {
        category: 10,
        ..weapon(id, attack, defense)
    };
    let first_accessory = accessory(80003, 1, -2);
    let second_accessory = accessory(80004, 18, 5);
    let stock_accessory = accessory(80005, 12, -2);
    let medicine = ItemDefinition {
        id: 1,
        category: 1,
        ..Default::default()
    };
    let penalties = [7, 8, 9, 11].map(|category| ItemDefinition {
        category,
        ..weapon(80010 + u32::from(category), -2, 0)
    });
    let rows: Vec<_> = [&stock, &medicine, &stock_accessory]
        .into_iter()
        .chain(penalties.iter())
        .map(|item| DealRow {
            item,
            owned: 0,
            price: 10,
            limit: 1,
            equipment_stock: false,
        })
        .collect();
    let party = [
        DealEquipmentRole {
            role: 0,
            worn: [
                None,
                None,
                None,
                Some(&first_accessory),
                Some(&second_accessory),
                Some(&worn),
            ],
        },
        DealEquipmentRole {
            role: 1,
            worn: [None; 6],
        },
        DealEquipmentRole {
            role: 3,
            worn: [None; 6],
        },
    ];
    for (game, head, first, third) in [
        (
            crate::GameType::PAL3,
            "ui/GameMainUI/Communal/AttFrameHead",
            [68., 32., 133., 118.],
            [68., 332., 133., 418.],
        ),
        (
            crate::GameType::PAL3A,
            "ui/Assistant/Communal/RoleHead",
            [57., 9., 145., 137.],
            [57., 301., 145., 429.],
        ),
    ] {
        let native = StatusHarness::new(Some(Rc::new(menu_data().with_game_for_test(game))), &[]);
        let sprites = ComRc::<ISpriteService>::from_object(TestSprites);
        let atlas = ComRc::<IPal3UiAtlas>::from_object(TestAtlas);
        native.recorder.set_display_size(800, 600);
        let mut window = DealWindow::default();
        window.prepare(&atlas, &sprites, game == crate::GameType::PAL3A);
        let mut paint = |selected, selling, keys, party: &[DealEquipmentRole<'_>]| {
            native.recorder.calls.borrow_mut().clear();
            window.paint(
                &native.ui,
                &native.game,
                DealView {
                    cart: None,
                    rows: &rows,
                    party,
                    selected,
                    quantity: 1,
                    selling,
                    category: Default::default(),
                    can_bargain: false,
                    offer_floor: None,
                    offer_dialogue: None,
                    merchant: "Merchant",
                    money: 100,
                },
                keys,
            )
        };
        let art = |name: &str| {
            native
                .recorder
                .calls
                .borrow()
                .iter()
                .filter(|call| {
                    matches!(call,
            UiCall::ImageRect { texture_com_id, .. } if *texture_com_id == sprite_id(name))
                })
                .count()
        };
        let keys = BrowserKeys::default();
        paint(Some(stock.id), false, keys, &party);
        assert_eq!(art("ui/Assistant/Equip/W_up.tga"), 2);
        assert_eq!(art("ui/Assistant/Equip/F_down.tga"), 1);
        assert_eq!(art("ui/Assistant/Equip/F_up.tga"), 1);
        for (role, rect) in [(0, first), (3, third)] {
            assert!(
                native
                    .recorder
                    .calls
                    .borrow()
                    .iter()
                    .any(|call| matches!(call,
                UiCall::ImageRect { texture_com_id, x0, y0, x1, y1, .. }
                if *texture_com_id == sprite_id(&format!("{head}{role}.tga"))
                && [*x0, *y0, *x1, *y1] == rect))
            );
        }
        for value in ["+3", "-4", "+10", "+5"] {
            assert!(
                native
                    .recorder
                    .calls
                    .borrow()
                    .iter()
                    .any(|call| matches!(call,
                UiCall::TextAt { s, .. } if s == value))
            );
        }
        assert_eq!(
            paint(
                Some(stock.id),
                false,
                BrowserKeys { down: true, ..keys },
                &party
            ),
            Some(super::super::deal::DealAction::Select(medicine.id)),
        );
        assert_eq!(art(&format!("{head}0.tga")), 0);
        paint(Some(stock.id), true, keys, &party);
        assert_eq!(art(&format!("{head}0.tga")), 0);
        paint(Some(stock_accessory.id), false, keys, &party);
        for (value, left, top) in [
            ("+11", true, first[1] + 16.),
            ("-6", false, first[1] + 16.),
            ("-7", false, first[1] + 46.),
            ("-2", true, third[1] + 46.),
            ("-2", false, third[1] + 46.),
        ] {
            assert!(
                native
                    .recorder
                    .calls
                    .borrow()
                    .iter()
                    .any(|call| matches!(call,
                UiCall::TextAt { x, y, s, .. }
                if s == value && *y == top && (*x < first[0]) == left)),
                "{head}: {value}"
            );
        }
        assert_eq!(art("ui/Assistant/Equip/F_down.tga"), 3);
        assert_eq!(art("ui/Assistant/Equip/W_up.tga"), 3);
        assert_eq!(art("ui/Assistant/Equip/W_down.tga"), 1);
        for item in &penalties {
            paint(Some(item.id), false, keys, &party);
            let show_empty_penalty = item.category != 11 || game == crate::GameType::PAL3A;
            assert_eq!(
                art("ui/Assistant/Equip/W_down.tga"),
                1 + usize::from(show_empty_penalty)
            );
            assert_eq!(
                native
                    .recorder
                    .calls
                    .borrow()
                    .iter()
                    .filter(|call| matches!(call,
                    UiCall::TextAt { s, .. } if s == "-2"))
                    .count(),
                usize::from(show_empty_penalty) + usize::from(item.category != 11),
                "{head}, category {}",
                item.category,
            );
        }
        {
            let full_party = std::array::from_fn::<_, 5, _>(|role| DealEquipmentRole {
                role,
                worn: [None; 6],
            });
            paint(Some(stock.id), false, keys, &full_party);
            let calls = native.recorder.calls.borrow();
            let tops: &[f32] = if game == crate::GameType::PAL3 {
                &[32., 182., 332., 482.]
            } else {
                &[9., 155., 301., 447., 593.]
            };
            for (role, &top) in tops.iter().enumerate() {
                let id = sprite_id(&format!("{head}{role}.tga"));
                let height = first[3] - first[1];
                assert!(calls.iter().any(|call| matches!(call,
                    UiCall::ImageRect { texture_com_id, x0, y0, x1, y1, .. }
                    if *texture_com_id == id && [*x0, *y0, *x1, *y1] == [first[0], top, first[2], top + height]
                )));
            }
            drop(calls);
            assert_eq!(art(&format!("{head}4.tga")), tops.len() - 4);
        }
    }
}

#[test]
fn deal_pal3_equipment_offer_panel_keeps_unaffordable_tiers_selectable() {
    use super::super::deal::{DealAction, DealCartView, DealRow, DealView, DealWindow};
    use fileformats::pal3::gdb::ItemDefinition;

    let item = ItemDefinition {
        id: 80001,
        name: "Equipment".into(),
        category: 11,
        ..Default::default()
    };
    let rows = [DealRow {
        item: &item,
        owned: 0,
        price: 51,
        limit: 3,
        equipment_stock: true,
    }];
    for (game, pal3a) in [
        (crate::GameType::PAL3, false),
        (crate::GameType::PAL3A, true),
    ] {
        let native = StatusHarness::new(Some(Rc::new(menu_data().with_game_for_test(game))), &[]);
        let sprites = ComRc::<ISpriteService>::from_object(TestSprites);
        let atlas = ComRc::<IPal3UiAtlas>::from_object(TestAtlas);
        native.recorder.set_display_size(800, 600);
        let mut window = DealWindow::default();
        window.prepare(&atlas, &sprites, pal3a);
        let mut paint = |offer_floor, (x, y), down| {
            native.recorder.mouse_pos.replace((x, y));
            native.recorder.mouse_clicked_buttons.borrow_mut()[0] = down;
            native.recorder.set_mouse_down(down);
            native.recorder.calls.borrow_mut().clear();
            window.paint(
                &native.ui,
                &native.game,
                DealView {
                    cart: (!pal3a).then_some(DealCartView {
                        lines: &[(item.id, 3)],
                        total: Some(153),
                        mode: Default::default(),
                        equip_available: false,
                    }),
                    rows: &rows,
                    party: &[],
                    selected: Some(item.id),
                    quantity: if pal3a { 1 } else { 3 },
                    selling: false,
                    category: Default::default(),
                    can_bargain: true,
                    offer_floor,
                    offer_dialogue: None,
                    merchant: "Merchant",
                    money: 100,
                },
                BrowserKeys::default(),
            )
        };
        let art = |name: &str, rect| {
            native.recorder.calls.borrow().iter().any(|call| {
                matches!(call,
            UiCall::ImageRect { texture_com_id, x0, y0, x1, y1, .. }
                if *texture_com_id == sprite_id(name) && [*x0, *y0, *x1, *y1] == rect)
            })
        };
        let pos = (495., 580.);
        assert_eq!(paint(None, pos, true), None);
        assert_eq!(
            paint(None, pos, false),
            (!pal3a).then_some(DealAction::CartOffer)
        );
        assert!(!art(
            "ui/Assistant/Equip/bDK50.tga",
            [492., 439., 576., 489.]
        ));
        if pal3a {
            assert_eq!(paint(None, (480., 513.), true), None);
            assert_eq!(
                paint(None, (480., 513.), false),
                Some(DealAction::Bargain(item.id, 0))
            );
            continue;
        }
        paint(Some(1), (0., 0.), false);
        assert!(art(
            "ui/Assistant/Equip/UnDK5.tga",
            [492., 439., 576., 489.]
        ));
        assert!(art(
            "ui/Assistant/Equip/bDK60.tga",
            [576., 439., 660., 489.]
        ));
        assert!(art(
            "ui/Assistant/Equip/bDK70.tga",
            [660., 439., 744., 489.]
        ));
        assert!(art(
            "ui/Assistant/Equip/bDK80.tga",
            [492., 491., 576., 541.]
        ));
        assert!(art(
            "ui/Assistant/Equip/bDK90.tga",
            [576., 491., 660., 541.]
        ));
        for (x, expected) in [
            (520., None),
            (600., Some(DealAction::CartBargain(1))),
            (690., Some(DealAction::CartBargain(2))),
        ] {
            assert_eq!(paint(Some(1), (x, 455.), true), None);
            assert_eq!(paint(Some(1), (x, 455.), false), expected);
        }
        assert_eq!(paint(Some(1), (550., 580.), true), None);
        assert_eq!(
            paint(Some(1), (550., 580.), false),
            Some(DealAction::CloseOffer)
        );
    }
}

#[test]
fn deal_offer_dialogue_uses_pal3_message_bounds_and_blocks_other_actions() {
    use super::super::deal::{DealAction, DealView, DealWindow};

    for (game, pal3a) in [
        (crate::GameType::PAL3, false),
        (crate::GameType::PAL3A, true),
    ] {
        let native = StatusHarness::new(Some(Rc::new(menu_data().with_game_for_test(game))), &[]);
        let sprites = ComRc::<ISpriteService>::from_object(TestSprites);
        let atlas = ComRc::<IPal3UiAtlas>::from_object(TestAtlas);
        native.recorder.set_display_size(800, 600);
        let mut window = DealWindow::default();
        window.prepare(&atlas, &sprites, pal3a);
        let mut paint = |x, y, down, keys| {
            native.recorder.mouse_pos.replace((x, y));
            native.recorder.mouse_clicked_buttons.borrow_mut()[0] = down;
            native.recorder.set_mouse_down(down);
            native.recorder.calls.borrow_mut().clear();
            window.paint(
                &native.ui,
                &native.game,
                DealView {
                    rows: &[],
                    party: &[],
                    selected: None,
                    quantity: 1,
                    selling: false,
                    category: Default::default(),
                    can_bargain: true,
                    offer_floor: Some(0),
                    offer_dialogue: Some("Shopkeeper reply"),
                    merchant: "Merchant",
                    money: 100,
                    cart: None,
                },
                keys,
            )
        };
        let keys = BrowserKeys::default();
        assert_eq!(paint(480., 485., true, keys), None);
        assert_eq!(paint(500., 485., false, keys), None);
        assert_eq!(paint(520., 485., true, keys), None);
        assert_eq!(
            paint(520., 485., false, keys),
            (!pal3a).then_some(DealAction::AdvanceOfferDialogue)
        );
        assert_eq!(
            paint(
                0.,
                0.,
                false,
                BrowserKeys {
                    space: true,
                    ..keys
                }
            ),
            (!pal3a).then_some(DealAction::AdvanceOfferDialogue)
        );
        let art = native.recorder.calls.borrow();
        assert_eq!(art.iter().any(|call| matches!(call, UiCall::ImageRect { texture_com_id, x0, y0, x1, y1, .. }
            if *texture_com_id == sprite_id("ui/scene/page0.tga") && [*x0, *y0, *x1, *y1] == [709., 511., 733., 543.])), !pal3a);
    }
}

#[test]
fn deal_buy_controls_stage_and_settle_equipment_inline() {
    use super::super::deal::{
        DealAction, DealCartMode, DealCartView, DealEquipmentRole, DealRow, DealView, DealWindow,
    };
    use fileformats::pal3::gdb::ItemDefinition;

    for (game, confirm_y, category, first_compatible, another_compatible_role) in [
        (crate::GameType::PAL3, 580., 10, true, false),
        (crate::GameType::PAL3, 580., 11, true, false),
        (crate::GameType::PAL3, 580., 11, true, true),
        (crate::GameType::PAL3, 580., 11, false, false),
        (crate::GameType::PAL3A, 574., 10, true, false),
        (crate::GameType::PAL3A, 574., 11, true, false),
        (crate::GameType::PAL3A, 574., 11, true, true),
        (crate::GameType::PAL3A, 574., 11, false, false),
    ] {
        let item = ItemDefinition {
            id: 7000,
            category,
            name: "Equipment".into(),
            usable_by: [
                first_compatible,
                another_compatible_role,
                false,
                false,
                false,
            ],
            ..Default::default()
        };
        let property = ItemDefinition {
            id: 7001,
            category: 1,
            name: "Property".into(),
            ..Default::default()
        };
        let party = [0, 1].map(|role| DealEquipmentRole {
            role,
            worn: [None; 6],
        });
        let native = StatusHarness::new(Some(Rc::new(menu_data().with_game_for_test(game))), &[]);
        let sprites = ComRc::<ISpriteService>::from_object(TestSprites);
        let atlas = ComRc::<IPal3UiAtlas>::from_object(TestAtlas);
        native.recorder.set_display_size(800, 600);
        let mut window = DealWindow::default();
        window.prepare(&atlas, &sprites, game == crate::GameType::PAL3A);
        let selected = std::cell::Cell::new(Some(item.id));
        let selling = std::cell::Cell::new(false);
        let keys = std::cell::Cell::new(BrowserKeys::default());
        let single_update = std::cell::Cell::new(false);
        let mut click = |mode, count, x, y| {
            let mut paint = |down| {
                let draft = [(item.id, count)];
                let rows = [
                    DealRow {
                        item: &item,
                        price: 21,
                        owned: 0,
                        limit: 2 - count,
                        equipment_stock: true,
                    },
                    DealRow {
                        item: &property,
                        price: 9,
                        owned: 2,
                        limit: 2,
                        equipment_stock: false,
                    },
                ];
                native.recorder.mouse_pos.replace((x, y));
                native.recorder.mouse_clicked_buttons.borrow_mut()[0] = down;
                native.recorder.set_mouse_down(down);
                window.paint(
                    &native.ui,
                    &native.game,
                    DealView {
                        rows: &rows,
                        party: &party,
                        selected: selected.get(),
                        quantity: 2,
                        selling: selling.get(),
                        category: Default::default(),
                        can_bargain: true,
                        offer_floor: None,
                        offer_dialogue: None,
                        merchant: "Merchant",
                        money: 41,
                        cart: Some(DealCartView {
                            lines: if count > 0 { &draft } else { &[] },
                            total: Some(count * 21),
                            mode,
                            equip_available: true,
                        }),
                    },
                    if down {
                        BrowserKeys::default()
                    } else {
                        keys.take()
                    },
                )
            };
            if let Some(action) = paint(true) {
                assert!(matches!(
                    mode,
                    DealCartMode::EquipUnavailable(_) | DealCartMode::Targets(_)
                ));
                return Some(action);
            }
            if single_update.get() {
                None
            } else {
                paint(false)
            }
        };
        let (sub_x, row_y) = if game == crate::GameType::PAL3A {
            (629., 60.)
        } else {
            (677., 79.)
        };
        assert_eq!(click(DealCartMode::Shop, 0, sub_x, row_y), None);
        assert!(
            native
                .recorder
                .calls
                .borrow()
                .iter()
                .any(|call| matches!(call,
                    UiCall::TextAt { s, y, .. } if s == "0" && (*y - row_y).abs() < 10.
                ))
        );
        assert_eq!(
            click(DealCartMode::Shop, 0, sub_x + 44., row_y),
            Some(DealAction::Trade(item.id, 1))
        );
        assert_eq!(click(DealCartMode::Shop, 2, sub_x + 44., row_y), None);
        if game == crate::GameType::PAL3 {
            for (page_up, count, expected) in [
                (true, 2, DealAction::Trade(item.id, 1)),
                (false, 0, DealAction::CartReduce(item.id)),
            ] {
                keys.set(BrowserKeys {
                    page_up,
                    page_down: !page_up,
                    ..Default::default()
                });
                assert_eq!(click(DealCartMode::Shop, count, 0., 0.), Some(expected));
            }
            keys.set(BrowserKeys {
                page_up: true,
                page_down: true,
                ..Default::default()
            });
            assert_eq!(
                click(DealCartMode::Shop, 1, 0., 0.),
                Some(DealAction::Trade(item.id, 1))
            );
            keys.set(BrowserKeys {
                page_down: true,
                ..Default::default()
            });
            assert_eq!(
                click(DealCartMode::Shop, 1, 0., 0.),
                Some(DealAction::CartReduce(item.id))
            );
            for add in [true, false] {
                keys.set(BrowserKeys {
                    confirm: true,
                    page_up: add,
                    page_down: !add,
                    ..Default::default()
                });
                assert_eq!(
                    click(DealCartMode::Shop, 1, 0., 0.),
                    Some(DealAction::CartCheckoutThenAdjust { id: item.id, add })
                );
            }
        } else {
            for (input, count, expected) in [
                (
                    BrowserKeys {
                        right: true,
                        ..Default::default()
                    },
                    0,
                    Some(DealAction::Trade(item.id, 1)),
                ),
                (
                    BrowserKeys {
                        left: true,
                        ..Default::default()
                    },
                    1,
                    Some(DealAction::CartReduce(item.id)),
                ),
                (
                    BrowserKeys {
                        right: true,
                        left: true,
                        ..Default::default()
                    },
                    1,
                    Some(DealAction::Trade(item.id, 1)),
                ),
                (
                    BrowserKeys {
                        space: true,
                        right: true,
                        ..Default::default()
                    },
                    1,
                    Some(DealAction::CartCheckout),
                ),
                (
                    BrowserKeys {
                        space: true,
                        right: true,
                        ..Default::default()
                    },
                    0,
                    None,
                ),
                (
                    BrowserKeys {
                        page_up: true,
                        ..Default::default()
                    },
                    1,
                    None,
                ),
            ] {
                keys.set(input);
                assert_eq!(click(DealCartMode::Shop, count, 0., 0.), expected);
            }
        }
        assert_eq!(click(DealCartMode::Shop, 2, 440., 545.), None);
        let (yes, no) = if game == crate::GameType::PAL3A {
            ([498., 473., 582., 523.], [668., 473., 752., 523.])
        } else {
            ([511., 492., 595., 542.], [635., 492., 719., 542.])
        };
        native.recorder.calls.borrow_mut().clear();
        assert_eq!(
            click(DealCartMode::Prompt(item.id), 30, 375., confirm_y),
            None
        );
        assert_eq!(click(DealCartMode::Prompt(item.id), 30, 440., 545.), None);
        for path in [
            "ui/assistant/communal/BuyFlag.tga",
            "ui/GameMainUI/Communal/Info.tga",
        ] {
            assert!(native.recorder.calls.borrow().iter().any(|call| matches!(call,
                UiCall::ImageRect { texture_com_id, .. } if *texture_com_id == sprite_id(path)
            )));
        }
        assert_eq!(
            click(DealCartMode::Prompt(item.id), 30, yes[0] + 1., yes[1] + 1.),
            match (first_compatible, category, another_compatible_role) {
                (false, _, _) => {
                    Some(DealAction::CartMode(DealCartMode::EquipUnavailable(
                        item.id,
                    )))
                }
                (true, 11, false) => {
                    Some(DealAction::CartEquip(0, 5, item.id))
                }
                _ => Some(DealAction::CartMode(DealCartMode::Targets(item.id))),
            }
        );
        if !first_compatible {
            let notice = DealCartMode::EquipUnavailable(item.id);
            let pal3a = game == crate::GameType::PAL3A;
            if pal3a {
                native.recorder.calls.borrow_mut().clear();
                assert_eq!(click(notice, 30, 375., confirm_y), None);
                assert!(native.recorder.calls.borrow().iter().any(|call| matches!(call,
                    UiCall::ImageRect { texture_com_id, x0, y0, .. }
                    if *texture_com_id == sprite_id("ui/flex/Note0.tga") && (*x0, *y0) == (384., 234.)
                )));
                assert!(!native.recorder.calls.borrow().iter().any(|call| matches!(call,
                    UiCall::TextAt { s, .. } if s == super::super::deal::EQUIP_UNAVAILABLE_TEXT
                )));
            }
            for time in [0, 600, 601] {
                native.recorder.time_milliseconds.set(time);
                assert_eq!(click(notice, 30, 375., confirm_y), None);
            }
            assert!(native.recorder.calls.borrow().iter().any(|call| matches!(call,
                UiCall::ImageRect { texture_com_id, x0, y0, .. }
                if *texture_com_id == sprite_id("ui/flex/Note0.tga") && (*x0, *y0) == (300., 200.)
            )));
            native.recorder.time_milliseconds.set(602);
            if pal3a {
                assert!(native.recorder.calls.borrow().iter().any(|call| matches!(call,
                    UiCall::TextAt { r, g, b, a, s, .. }
                    if [*r, *g, *b, *a] == [1.; 4] && s == super::super::deal::EQUIP_UNAVAILABLE_TEXT
                )));
            }
            assert_eq!(
                click(notice, 30, 375., confirm_y),
                Some(DealAction::CartMode(DealCartMode::Shop))
            );
        }
        assert_eq!(
            click(DealCartMode::Prompt(item.id), 30, no[0] + 1., no[1] + 1.),
            Some(DealAction::CartMode(DealCartMode::Shop))
        );
        assert_eq!(click(DealCartMode::Prompt(item.id), 30, 390., 450.), None);
        for (rect, path) in [
            (yes, "ui/Assistant/Equip/bEquipYes0.tga"),
            (no, "ui/Assistant/Equip/bEquipNo0.tga"),
        ] {
            assert!(
                native
                    .recorder
                    .calls
                    .borrow()
                    .iter()
                    .any(|call| matches!(call,
                        UiCall::ImageRect { texture_com_id, x0, y0, x1, y1, .. }
                        if *texture_com_id == sprite_id(path) && [*x0, *y0, *x1, *y1] == rect
                    ))
            );
        }
        native.recorder.calls.borrow_mut().clear();
        let (left, right, y, pitch) = if game == crate::GameType::PAL3A {
            (33., 153., 45., 146.)
        } else {
            (44., 151., 68., 150.)
        };
        let mode = DealCartMode::Targets(item.id);
        assert_eq!(click(mode, 30, 270., 188.), None);
        let path = if category == 10 { "Adorn" } else { "Weapon" };
        let slots = if category == 10 {
            &[(3, left, 24.), (4, right, 22.)][..]
        } else {
            &[(5, left, 24.)][..]
        };
        for &(slot, x, width) in slots {
            assert_eq!(
                click(mode, 30, x + 1., y + 1.),
                first_compatible.then_some(DealAction::CartEquip(0, slot, item.id))
            );
            assert_eq!(
                click(mode, 30, x + 1., y + pitch + 1.),
                another_compatible_role.then_some(DealAction::CartEquip(1, slot, item.id))
            );
            assert_eq!(
                native
                    .recorder
                    .calls
                    .borrow()
                    .iter()
                    .any(|call| matches!(call,
                        UiCall::ImageRect { texture_com_id, x0, y0, x1, y1, .. }
                        if *texture_com_id == sprite_id(&format!("ui/Assistant/Equip/{path}.tga"))
                            && [*x0, *y0, *x1, *y1] == [x, y, x + width, y + 30.]
                    )),
                first_compatible
            );
        }
        if first_compatible {
            let (slot, x, width) = slots[0];
            assert_eq!(click(DealCartMode::Shop, 30, 0., 0.), None);
            single_update.set(true);
            let pal3a = game == crate::GameType::PAL3A;
            if pal3a {
                for _ in 0..44 {
                    assert_eq!(click(DealCartMode::Shop, 30, 0., 0.), None);
                }
            }
            let (minimum, end) = if pal3a { (21, 45) } else { (32, 65) };
            for frame in 0..=end {
                native.recorder.calls.borrow_mut().clear();
                let click_at_minimum = frame == minimum;
                let (px, py) = if click_at_minimum {
                    (x + 1., y + 1.)
                } else {
                    (0., 0.)
                };
                assert_eq!(
                    click(mode, 30, px, py),
                    click_at_minimum.then_some(DealAction::CartEquip(0, slot, item.id))
                );
                let expected: u8 = match (pal3a, frame) {
                    (_, 0) | (false, 64) | (true, 44) => 255,
                    (false, 31) => 7,
                    (_, _) if frame == minimum => 6,
                    (false, 33) => 14,
                    (false, 63) => 254,
                    (false, 65) => 247,
                    (true, 20) => 15,
                    (true, 22) => 17,
                    (true, 43) => 248,
                    (true, 45) => 243,
                    _ => continue,
                };
                let bounds = [x, y, x + width, y + 30.];
                assert!(
                    native
                        .recorder
                        .calls
                        .borrow()
                        .iter()
                        .any(|call| match call {
                            UiCall::ImageRect {
                                texture_com_id,
                                x0,
                                y0,
                                x1,
                                y1,
                                ..
                            } => {
                                expected == 255
                                    && *texture_com_id
                                        == sprite_id(&format!("ui/Assistant/Equip/{path}.tga"))
                                    && [*x0, *y0, *x1, *y1] == bounds
                            }
                            UiCall::TintedImageRect { rect, color, .. } => {
                                expected != 255
                                    && *rect == bounds
                                    && color[3] == f32::from(expected) / 255.
                            }
                            _ => false,
                        }),
                    "unexpected pulse at frame {frame}"
                );
            }
            if pal3a {
                let bounds = [x, y, x + width, y + 30.];
                for frame in 0..=43 {
                    native.recorder.calls.borrow_mut().clear();
                    assert_eq!(click(DealCartMode::Shop, 30, x + 1., y + 1.), None);
                    let expected: u8 = match frame {
                        0 => 231,
                        19 => 6,
                        20 => 17,
                        42 | 43 => 255,
                        _ => continue,
                    };
                    assert!(
                        native
                            .recorder
                            .calls
                            .borrow()
                            .iter()
                            .any(|call| match call {
                                UiCall::TintedImageRect { rect, color, .. } =>
                                    expected != 255
                                        && *rect == bounds
                                        && color[3] == f32::from(expected) / 255.,
                                UiCall::ImageRect {
                                    texture_com_id,
                                    x0,
                                    y0,
                                    x1,
                                    y1,
                                    ..
                                } =>
                                    expected == 255
                                        && [*x0, *y0, *x1, *y1] == bounds
                                        && *texture_com_id
                                            == sprite_id(&format!("ui/Assistant/Equip/{path}.tga")),
                                _ => false,
                            }),
                        "PAL3A stopped slot, frame {frame}, expected alpha {expected}"
                    );
                }
            }
            single_update.set(false);
        }
        assert_eq!(
            click(DealCartMode::Shop, 2, sub_x, row_y),
            Some(DealAction::CartReduce(item.id))
        );
        native.recorder.calls.borrow_mut().clear();
        assert_eq!(click(DealCartMode::Shop, 0, 375., confirm_y), None);
        assert_eq!(
            click(DealCartMode::Shop, 2, 375., confirm_y),
            Some(DealAction::CartCheckout)
        );
        let (wallet_x, total_y) = if game == crate::GameType::PAL3A {
            (481., 387.)
        } else {
            (478., 392.)
        };
        for (label, x) in [("持有 41", wallet_x), ("累计 42", 638.)] {
            assert!(native.recorder.calls.borrow().iter().any(|call| matches!(call,
                UiCall::TextAt { s, x: left, y, .. } if s == label && *left == x && *y == total_y
            )));
        }
        assert_eq!(
            click(DealCartMode::Shop, 2, 500., 580.),
            (game == crate::GameType::PAL3).then_some(DealAction::CartOffer)
        );
        assert_eq!(
            click(DealCartMode::Shop, 2, 555., confirm_y),
            Some(DealAction::CartCancel)
        );
        selected.set(None);
        assert_eq!(
            click(DealCartMode::Shop, 2, 375., confirm_y),
            Some(DealAction::CartCheckout)
        );
        selected.set(Some(property.id));
        assert_eq!(
            click(DealCartMode::Shop, 2, 70., 537.),
            Some(DealAction::Trade(property.id, 2))
        );
        assert_eq!(
            click(DealCartMode::Shop, 2, 375., confirm_y),
            Some(DealAction::CartCheckout)
        );
        assert_eq!(
            click(DealCartMode::Shop, 0, 375., confirm_y),
            Some(DealAction::Trade(property.id, 2))
        );
        selling.set(true);
        assert_eq!(
            click(DealCartMode::Shop, 2, 375., confirm_y),
            Some(DealAction::Trade(property.id, 2))
        );
        let (yes_x, no_x, y) = if game == crate::GameType::PAL3A {
            (341., 538., 561.)
        } else {
            (300., 522., 569.)
        };
        for (x, art) in [(yes_x, "UnYes"), (yes_x, "Yes0"), (no_x, "No0")] {
            assert!(native.recorder.calls.borrow().iter().any(|call| matches!(call,
                UiCall::ImageRect { texture_com_id, x0, y0, .. }
                if *texture_com_id == sprite_id(&format!("ui/GameMainUI/MUIDialog/Normal/{art}.tga"))
                    && (*x0, *y0) == (x, y)
            )));
        }
    }
}

#[test]
fn field_magic_poison_menu_recommends_matching_counter_and_cancels_without_casting() {
    use crate::openpal3::loaders::stats::test_data_with_magic;
    use fileformats::pal3::gdb::MagicDefinition;

    for title in [crate::GameType::PAL3, crate::GameType::PAL3A] {
        let mut conditions = [0; 25];
        conditions[0] = 2;
        let data = Rc::new(
            test_data_with_magic(&[MagicDefinition {
                id: 4101,
                name: "Field cure".into(),
                target_mode: 1,
                qi_cost: 1,
                prerequisite: -1,
                conditions,
                usable_by: [true; 5],
                ..Default::default()
            }])
            .with_game_for_test(title),
        );
        let native = StatusHarness::new(Some(data.clone()), &[]);
        native.recorder.set_display_size(800, 600);
        {
            let mut state = native.state.borrow_mut();
            state.stats_mut().fill_all_resources(&data);
            state.stats_mut().set_resource(1, Resource::Hp, 1, &data);
            state.stats_mut().set_poison(1, 0, 1);
            state.stats_mut().set_poison(2, 0, 3);
            state.stats_mut().set_poison(2, 1, 1);
            assert!(state.magic_mut().learn(0, 4101, &data));
        }
        let before = serde_json::to_value(&*native.state.borrow()).unwrap();
        let qi = native.game.role_value(0, 4);
        let atlas = ComRc::<IPal3UiAtlas>::from_object(TestAtlas);
        let c = Canvas::fitted(&native.ui, Some(&atlas)).unwrap();
        let mut menu = Menu {
            tab: 3,
            ..Default::default()
        };
        menu.on_open(&native.game);
        let idle = Pointer {
            x: 0.,
            y: 0.,
            press: false,
            release: false,
            down: false,
        };

        menu.keys.down = true;
        menu.keys.confirm = true;
        menu.keys.space = true;
        assert!(menu.paint(&c, &native.game, idle));
        assert_eq!(
            menu.magic_target.as_ref().map(|target| target.role),
            Some(2)
        );
        menu.keys.cancel = true;
        menu.keys.space = true;
        assert!(menu.paint(&c, &native.game, idle));
        assert!(menu.magic_target.is_none());
        assert_eq!(
            serde_json::to_value(&*native.state.borrow()).unwrap(),
            before
        );

        menu.keys.confirm = true;
        menu.paint(&c, &native.game, idle);
        menu.keys.space = true;
        menu.paint(&c, &native.game, idle);
        let state = native.state.borrow();
        assert_eq!(
            state.stats().character(1).unwrap().poisons(),
            &[1, 0, 0, 0, 0]
        );
        assert_eq!(
            state.stats().character(2).unwrap().poisons(),
            &[0, 1, 0, 0, 0]
        );
        assert_eq!(native.game.role_value(0, 4), qi - 1);
    }
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH and PAL3A_ASSET_PATH"]
fn deal_shipped_art_is_available_in_both_titles() {
    use super::super::deal::FOOTER_ART;
    use crate::openpal3::{
        loaders::{pos, tli::TliDict},
        ui_atlas::{AtlasManifest, Pal3UiAtlas},
    };
    use common::store_ext::StoreExt2;
    for (variable, kind, frame, grid) in [
        ("PAL3_ASSET_PATH", AtlasManifest::Tli, "Equip", "Buy_Grid"),
        (
            "PAL3A_ASSET_PATH",
            AtlasManifest::Plug,
            "Communal",
            "Sale_Grid",
        ),
    ] {
        let vfs = packfs::init_virtual_fs(std::env::var(variable).unwrap(), None);
        let language = vfs
            .read_to_end_from_gbk("/basedata/basedata/AssisLang.lang")
            .unwrap();
        for caption in ["Lang044 $持有&", "Lang123 $累计&"] {
            assert!(
                language.lines().any(|line| line.trim() == caption),
                "{variable}: {caption}"
            );
        }
        if kind == AtlasManifest::Tli {
            for i in 0..9 {
                let path = format!("/basedata/basedata/ui/flex/Note{i}.tga");
                assert!(vfs.read_to_end(&path).is_ok(), "{variable}: {path}");
            }
        }
        let bytes = vfs.read_to_end(Pal3UiAtlas::manifest_path(kind)).unwrap();
        let manifest = match kind {
            AtlasManifest::Tli => TliDict::parse(&bytes),
            AtlasManifest::Plug => pos::parse(&bytes),
        };
        for path in [
            "ui/assistant/deal/FlagT.tga".to_owned(),
            "ui/assistant/communal/BuyFlag.tga".to_owned(),
            "ui/assistant/communal/SaleFlag.tga".to_owned(),
            "ui/assistant/communal/Add0.tga".to_owned(),
            "ui/GameMainUI/Prop/Resume2.tga".to_owned(),
            "ui/GameMainUI/Prop/Attack0.tga".to_owned(),
            "ui/GameMainUI/Prop/Treasure0.tga".to_owned(),
            "ui/GameMainUI/Prop/Smelt0.tga".to_owned(),
            "ui/GameMainUI/Equip/Cloth0.tga".to_owned(),
            "ui/GameMainUI/Equip/List_Grid.tga".to_owned(),
            "ui/GameMainUI/Prop/List_Grid.tga".to_owned(),
            format!("ui/assistant/communal/{grid}.tga"),
            format!("ui/GameMainUI/{frame}/ListFrame.tga"),
        ] {
            assert!(manifest.get(&path).is_some(), "{variable}: {path}");
        }
        let head = if kind == AtlasManifest::Tli {
            "ui/GameMainUI/Communal/AttFrameHead0.tga"
        } else {
            "ui/Assistant/Communal/RoleHead0.tga"
        };
        let (weapon, accessory) = if kind == AtlasManifest::Tli {
            (
                "ui/GameMainUI/Communal/wq_word.tga",
                "ui/GameMainUI/Communal/Adorn_word.tga",
            )
        } else {
            (
                "ui/GameMainUI/Communal/wz_wq.tga",
                "ui/GameMainUI/Communal/wz_pd.tga",
            )
        };
        for path in [
            head,
            "ui/Assistant/Equip/Cloth.tga",
            "ui/Assistant/Equip/Hat.tga",
            "ui/Assistant/Equip/Shoes.tga",
            "ui/Assistant/Equip/Adorn.tga",
            "ui/Assistant/Equip/Weapon.tga",
            "ui/Assistant/Equip/W_up.tga",
            "ui/Assistant/Equip/F_down.tga",
            weapon,
            accessory,
        ] {
            assert!(
                manifest.get(path).is_some()
                    || vfs
                        .read_to_end(format!("/basedata/basedata/{path}"))
                        .is_ok(),
                "{variable}: {path}"
            );
        }
        for name in ["bEquipYes", "bEquipNo"] {
            for frame in 0..3 {
                let path = format!("ui/Assistant/Equip/{name}{frame}.tga");
                assert!(
                    manifest.get(&path).is_some()
                        || vfs
                            .read_to_end(format!("/basedata/basedata/{path}"))
                            .is_ok(),
                    "{variable}: {path}"
                );
            }
        }
        let footer = FOOTER_ART[usize::from(kind == AtlasManifest::Plug)];
        let (width, height) = if let Some(entry) = manifest.get(footer) {
            (entry.w, entry.h)
        } else {
            let bytes = vfs
                .read_to_end(format!("/basedata/basedata/{footer}"))
                .unwrap();
            image::load_from_memory_with_format(&bytes, image::ImageFormat::Tga)
                .unwrap()
                .to_rgba8()
                .dimensions()
        };
        assert!(
            width >= 90 && height >= if kind == AtlasManifest::Plug { 53 } else { 35 },
            "{variable}: {footer} is {width}x{height}"
        );
        let bytes = vfs
            .read_to_end("/basedata/basedata/ui/assistant/communal/ListBoxSelPic.tga")
            .unwrap();
        image::load_from_memory_with_format(&bytes, image::ImageFormat::Tga).unwrap();
        for tier in 5..=9 {
            for name in [
                format!("bDK{tier}0"),
                format!("bDK{tier}1"),
                format!("bDK{tier}2"),
                format!("UnDK{tier}"),
            ] {
                let path = format!("ui/Assistant/Equip/{name}.tga");
                let exists = manifest.get(&path).is_some()
                    || vfs
                        .read_to_end(format!("/basedata/basedata/{path}"))
                        .is_ok();
                assert_eq!(exists, kind == AtlasManifest::Tli, "{variable}: {path}");
            }
        }
        if kind == AtlasManifest::Tli {
            for path in [
                "ui/Assistant/Communal/bDicker0.tga",
                "ui/Assistant/Communal/bDicker1.tga",
                "ui/Assistant/Communal/bDicker2.tga",
                "ui/Assistant/Communal/UnDicker.tga",
                "ui/scene/page0.tga",
                "ui/scene/page1.tga",
            ] {
                assert!(
                    manifest.get(path).is_some()
                        || vfs
                            .read_to_end(format!("/basedata/basedata/{path}"))
                            .is_ok(),
                    "{path}"
                );
            }
        }
    }
}

#[test]
fn hockshop_dividend_draws_the_atlas_dialog_and_captures_the_yes_button() {
    use super::super::hockshop_notice::HockShopNotice;

    let native = StatusHarness::new(None, &[]);
    let renderer = native.renderer.inner::<Pal3StatusRenderer>();
    native.recorder.set_display_size(800, 600);
    let mut notice = HockShopNotice::dividend("Dividend: 10".into());
    let mut frame = |press, down, enter| {
        native.recorder.mouse_pos.replace((400., 280.));
        native.recorder.mouse_clicked_buttons.borrow_mut()[0] = press;
        native.recorder.set_mouse_down(down);
        let confirmed = renderer.render_hockshop_notice(&native.ui, &mut notice, enter);
        notice.tick(0.601);
        confirmed
    };
    assert!(!frame(true, true, true));
    for (name, rect) in [
        ("DlgBackground.tga", [250., 200., 558., 309.]),
        ("Yes1.tga", [359., 277., 449., 303.]),
    ] {
        assert!(
            native
                .recorder
                .calls
                .borrow()
                .iter()
                .any(|call| matches!(call,
            UiCall::ImageRect { texture_com_id, x0, y0, x1, y1, .. }
                if *texture_com_id == sprite_id(&format!("ui/GameMainUI/MUIDialog/Normal/{name}"))
                    && [*x0, *y0, *x1, *y1] == rect))
        );
    }
    assert!(!frame(false, true, true));
    assert!(!frame(false, false, false));
    assert!(!frame(true, true, false));
    assert!(frame(false, false, false));
}

#[test]
fn hockshop_settings_notice_draws_over_an_inactive_shop_and_captures_its_own_yes() {
    use super::super::hockshop_notice::HockShopNotice;

    let native = StatusHarness::new(None, &[]);
    let renderer = native.renderer.inner::<Pal3StatusRenderer>();
    native.recorder.set_display_size(800, 600);
    let mut notice = HockShopNotice::settings(3, 0).unwrap();
    let mut frame = |x, y, press, down, enter, dt| {
        native.recorder.mouse_pos.replace((x, y));
        native.recorder.mouse_clicked_buttons.borrow_mut()[0] = press;
        native.recorder.set_mouse_down(down);
        assert_eq!(
            renderer.paint_hockshop(&native.ui, 0x6f, false, 0, "", 0, 0, 0, None, false),
            -1
        );
        let confirmed = renderer.render_hockshop_notice(&native.ui, &mut notice, enter);
        notice.tick(dt);
        confirmed
    };
    assert!(!frame(356., 280., true, true, true, 0.));
    let calls = native.recorder.calls.borrow();
    for (name, rect) in [
        ("DlgBackground.tga", [246., 200., 554., 309.]),
        ("Yes1.tga", [355., 277., 445., 303.]),
    ] {
        assert!(calls.iter().any(|call| matches!(call,
            UiCall::ImageRect { texture_com_id, x0, y0, x1, y1, .. }
                if *texture_com_id == sprite_id(&format!("ui/GameMainUI/MUIDialog/Normal/{name}"))
                    && [*x0, *y0, *x1, *y1] == rect)));
    }
    assert!(calls.iter().any(|call| matches!(call,
        UiCall::TextAt { s, x, y, .. } if s == "\n        经营重点: 灵丹妙药" && *x == 252. && *y == 206.)));
    drop(calls);
    assert!(!frame(200., 250., true, true, true, 0.6));
    assert!(!frame(200., 250., false, false, true, 0.001));
    assert!(!frame(356., 280., false, false, false, 0.));
    assert!(!frame(356., 280., true, true, false, 0.));
    assert!(frame(356., 280., false, false, false, 0.));
}

#[test]
fn hockshop_parent_uses_native_dialog_rectangle_not_appraisal() {
    let native = StatusHarness::new(None, &[]);
    native.recorder.set_display_size(800, 600);
    native
        .renderer
        .render_hockshop(native.ui.clone(), 0x11, 0, 0, "", 0, 0, 0);
    assert!(native.recorder.calls.borrow().iter().any(|call| matches!(call,
        UiCall::ImageRect { texture_com_id, x0, y0, x1, y1, .. }
        if *texture_com_id == sprite_id("/basedata/basedata/UI/GameMainUI/MUIDialog/Normal/DlgBackground.tga")
        && [*x0, *y0, *x1, *y1] == [250., 200., 550., 300.])));
    assert!(
        native
            .recorder
            .calls
            .borrow()
            .iter()
            .any(|call| matches!(call, UiCall::TextAt { s, .. } if s == "典 当"))
    );
    assert!(
        native
            .recorder
            .calls
            .borrow()
            .iter()
            .any(|call| matches!(call, UiCall::TextAt { s, .. } if s == "增 资"))
    );
    assert!(
        !native
            .recorder
            .calls
            .borrow()
            .iter()
            .any(|call| matches!(call, UiCall::TextAt { s, .. } if s == "收 购"))
    );
    for (name, rect) in [
        (
            "/basedata/basedata/SubGame/HockShop/Control/rawbtn0.tga",
            [172., 110., 262., 136.],
        ),
        (
            "/basedata/basedata/SubGame/HockShop/Control/unrawbtn.tga",
            [172., 136., 262., 162.],
        ),
    ] {
        assert!(
            native.recorder.calls.borrow().iter().any(
                |call| matches!(call, UiCall::ImageRect { texture_com_id, x0, y0, x1, y1, .. }
            if *texture_com_id == sprite_id(name) && [*x0, *y0, *x1, *y1] == rect)
            ),
            "{name}"
        );
    }
    native.recorder.mouse_pos.replace((180., 120.));
    native
        .renderer
        .render_hockshop(native.ui.clone(), 0x11, 0, 0, "", 0, 0, 0);
    assert!(native.recorder.calls.borrow().iter().any(
        |call| matches!(call, UiCall::ImageRect { texture_com_id, .. }
        if *texture_com_id == sprite_id("/basedata/basedata/SubGame/HockShop/Control/rawbtn1.tga"))
    ));
    native.recorder.mouse_clicked_buttons.borrow_mut()[0] = true;
    native.recorder.set_mouse_down(true);
    native
        .renderer
        .render_hockshop(native.ui.clone(), 0x11, 0, 0, "", 0, 0, 0);
    assert!(native.recorder.calls.borrow().iter().any(
        |call| matches!(call, UiCall::ImageRect { texture_com_id, .. }
        if *texture_com_id == sprite_id("/basedata/basedata/SubGame/HockShop/Control/rawbtn2.tga"))
    ));
    native.recorder.set_mouse_down(false);
    native.recorder.mouse_pos.replace((400., 215.));
    native.recorder.mouse_clicked_buttons.borrow_mut()[0] = true;
    native.recorder.set_mouse_down(true);
    assert_eq!(
        native
            .renderer
            .render_hockshop(native.ui.clone(), 0x11, 0, 0, "", 0, 0, 0),
        -1
    );
    native.recorder.mouse_clicked_buttons.borrow_mut()[0] = false;
    native.recorder.set_mouse_down(false);
    assert_eq!(
        native
            .renderer
            .render_hockshop(native.ui.clone(), 0x11, 0, 0, "", 0, 0, 0),
        -1
    );
    native.recorder.mouse_pos.replace((172., 188.));
    native.recorder.mouse_clicked_buttons.borrow_mut()[0] = true;
    native.recorder.set_mouse_down(true);
    assert_eq!(
        native
            .renderer
            .render_hockshop(native.ui.clone(), 0x11, 0, 0, "", 0, 0, 0),
        -1
    );
    native.recorder.mouse_clicked_buttons.borrow_mut()[0] = false;
    native.recorder.set_mouse_down(false);
    assert_eq!(
        native
            .renderer
            .render_hockshop(native.ui.clone(), 0x11, 0, 0, "", 0, 0, 0),
        4
    );
    native
        .renderer
        .render_hockshop(native.ui.clone(), 0x5f, 0, 4, "Dividend: 20", 0, 0, 0);
    assert!(
        native
            .recorder
            .calls
            .borrow()
            .iter()
            .any(|call| matches!(call, UiCall::TextAt { s, .. } if s == "Dividend: 20"))
    );
    native.recorder.mouse_pos.replace((400., 235.));
    native.recorder.mouse_clicked_buttons.borrow_mut()[0] = true;
    assert_eq!(
        native
            .renderer
            .render_hockshop(native.ui.clone(), 0x6f, 0, 0, "", 0, 0, 0),
        5
    );
}

#[test]
fn hockshop_operating_exit_requires_capture_and_works_with_settings_open() {
    use crate::openpal3::ui::HOCKSHOP_EXIT;

    let native = StatusHarness::new(None, &[]);
    let renderer = native.renderer.inner::<Pal3StatusRenderer>();
    native.recorder.set_display_size(800, 600);
    let frame = |flags, panel, x, press, down| {
        native.recorder.calls.borrow_mut().clear();
        native.recorder.mouse_pos.replace((x, 250.));
        native.recorder.mouse_clicked_buttons.borrow_mut()[0] = press;
        native.recorder.set_mouse_down(down);
        native
            .renderer
            .render_hockshop(native.ui.clone(), flags, 0, panel, "", 0, 0, 0)
    };
    let shows_art = |name| {
        native.recorder.calls.borrow().iter().any(|call| matches!(call,
        UiCall::ImageRect { texture_com_id, x0, y0, x1, y1, .. }
            if *texture_com_id == sprite_id(&format!("/basedata/basedata/SubGame/HockShop/Control/{name}.tga"))
                && [*x0, *y0, *x1, *y1] == [172., 240., 262., 266.]))
    };

    assert_eq!(frame(0x6f, 0, 150., true, true), -1);
    assert!(shows_art("rawbtn0"));
    assert_eq!(frame(0x6f, 0, 180., false, false), -1);
    assert!(shows_art("rawbtn1"));
    assert_eq!(frame(0x6f, 0, 180., true, true), -1);
    assert!(shows_art("rawbtn2"));
    assert_eq!(frame(0x6f, 0, 150., false, false), -1);
    assert_eq!(frame(0x6f, 0, 180., false, false), -1);
    assert_eq!(frame(0, 0, 180., true, true), -1);
    assert!(shows_art("unrawbtn"));
    assert_eq!(frame(0, 0, 180., false, false), -1);
    assert_eq!(frame(0x6f, 0, 180., true, true), -1);
    renderer.reset_hockshop_operating_input();
    assert_eq!(frame(0x6f, 0, 180., false, false), -1);
    for panel in [0, 3] {
        assert_eq!(frame(0x6f, panel, 180., true, true), -1);
        assert_eq!(frame(0x6f, panel, 180., false, false), HOCKSHOP_EXIT);
        assert_eq!(frame(0x6f, panel, 180., false, false), -1);
    }
}

#[test]
fn hockshop_operating_buttons_capture_release_with_or_without_settings_open() {
    use crate::openpal3::ui::HOCKSHOP_SETTINGS_BLOCKED;

    let native = StatusHarness::new(None, &[]);
    native.recorder.set_display_size(800, 600);
    let frame = |flags, panel, x, y, press, down| {
        native.recorder.calls.borrow_mut().clear();
        native.recorder.mouse_pos.replace((x, y));
        native.recorder.mouse_clicked_buttons.borrow_mut()[0] = press;
        native.recorder.set_mouse_down(down);
        native
            .renderer
            .render_hockshop(native.ui.clone(), flags, 0, panel, "", 0, 0, 0)
    };
    for (id, y) in [(0, 110.), (1, 136.), (4, 188.), (7, 214.)] {
        assert_eq!(frame(0x5f, 3, 180., y + 5., true, true), -1);
        assert!(native.recorder.calls.borrow().iter().any(|call| matches!(call,
            UiCall::ImageRect { texture_com_id, x0, y0, x1, y1, .. }
                if *texture_com_id == sprite_id("/basedata/basedata/SubGame/HockShop/Control/rawbtn2.tga")
                    && [*x0, *y0, *x1, *y1] == [172., y, 262., y + 26.])));
        assert_eq!(frame(0x5f, 3, 160., y + 5., false, false), -1);
        for (panel, action) in [(0, id), (3, HOCKSHOP_SETTINGS_BLOCKED)] {
            assert_eq!(frame(0x5f, panel, 160., y + 5., true, true), -1);
            assert_eq!(frame(0x5f, panel, 180., y + 5., false, false), -1);
            assert_eq!(frame(0x5f, panel, 180., y + 5., true, true), -1);
            assert_eq!(frame(0x5f, panel, 160., y + 5., false, false), -1);
            assert_eq!(frame(0x5f, panel, 180., y + 5., true, true), -1);
            assert_eq!(frame(0x5f, panel, 180., y + 5., false, true), -1);
            assert_eq!(frame(0x5f, panel, 180., y + 5., false, false), action);
            assert_eq!(frame(0x5f, panel, 180., y + 5., false, false), -1);
        }
    }
    for panel in [0, 3] {
        for (flags, y) in [(0x11, 145.), (0x6f, 193.)] {
            assert_eq!(frame(flags, panel, 180., y, true, true), -1);
            assert_eq!(frame(flags, panel, 180., y, false, false), -1);
        }
    }
}

#[test]
fn hockshop_modifiers_show_only_the_open_group_and_choose_on_press() {
    let native = StatusHarness::new(None, &[]);
    let renderer = native.renderer.inner::<Pal3StatusRenderer>();
    native.recorder.set_display_size(800, 600);
    let frame = |panel, open, x, y, press| {
        native.recorder.calls.borrow_mut().clear();
        native.recorder.mouse_pos.replace((x, y));
        native.recorder.mouse_clicked_buttons.borrow_mut()[0] = press;
        native.recorder.set_mouse_down(true);
        renderer.paint_hockshop(&native.ui, 0x6f, false, panel, "", 0, 0, 0, open, true)
    };
    for group in 0..3 {
        let y = 162. + 28. * group as f32;
        assert_eq!(frame(3, None, 270., y + 5., true), 504 + group as i32);
        assert_eq!(frame(3, None, 400., y + 5., true), -1);
        assert!(
            frame(0, None, 270., y + 5., true) < 504,
            "closed settings cannot return a modifier action"
        );
        assert_eq!(frame(3, Some((group, 1)), 350., y + 5., false), -1);
        let calls = native.recorder.calls.borrow();
        let choice_art = calls
            .iter()
            .filter_map(|call| match call {
                UiCall::ImageRect {
                    texture_com_id,
                    x0,
                    y0,
                    x1,
                    y1,
                    ..
                } if [*x0, *x1] == [356., 446.] => Some((*texture_com_id, *y0, *y1)),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(
            choice_art,
            ["rawbtn0", "rawbtn2", "rawbtn0"]
                .into_iter()
                .enumerate()
                .map(|(choice, art)| {
                    let top = y + 28. * choice as f32;
                    (
                        sprite_id(&format!(
                            "/basedata/basedata/SubGame/HockShop/Control/{art}.tga"
                        )),
                        top,
                        top + 26.,
                    )
                })
                .collect::<Vec<_>>()
        );
        drop(calls);
        for choice in 0..3 {
            let pointer_y = y + 28. * choice as f32 + 5.;
            assert_eq!(frame(3, Some((group, 1)), 400., pointer_y, false), -1);
            assert_eq!(
                frame(3, Some((group, 1)), 400., pointer_y, true),
                508 + choice as i32
            );
        }
    }
}

#[test]
fn hockshop_strategy_choices_use_retail_order_bounds_and_open_group() {
    let native = StatusHarness::new(None, &[]);
    let renderer = native.renderer.inner::<Pal3StatusRenderer>();
    native.recorder.set_display_size(800, 600);
    let frame = |open, x, y, press| {
        native.recorder.calls.borrow_mut().clear();
        native.recorder.mouse_pos.replace((x, y));
        native.recorder.mouse_clicked_buttons.borrow_mut()[0] = press;
        renderer.paint_hockshop(&native.ui, 0x6f, false, 3, "", 0, 0, 0, open, true)
    };
    assert_eq!(frame(None, 270., 251., true), 507);
    assert_eq!(frame(Some((3, 0)), 270., 251., true), 507);
    assert_eq!(frame(Some((3, 0)), 270., 195., true), 505);
    assert_eq!(frame(None, 400., 251., true), -1);
    assert_eq!(frame(Some((0, 1)), 400., 251., true), -1);
    assert_eq!(
        frame(Some((3, 0)), 300., 335., true),
        -1,
        "old fallback list is gone"
    );

    for (row, label) in ["灵丹妙药", "南北杂货", "奇珍异宝", "来者不拒"]
        .into_iter()
        .enumerate()
    {
        let y = 246. + 28. * row as f32;
        assert_eq!(frame(Some((3, 0)), 400., y + 5., false), -1);
        let art = if row == 3 { "rawbtn2" } else { "rawbtn0" };
        let calls = native.recorder.calls.borrow();
        assert!(calls.iter().any(|call| matches!(call,
            UiCall::TextAt { s, x, y: top, .. } if s == label && *x == 361. && *top == y + 3.)));
        assert!(calls.iter().any(|call| matches!(call,
            UiCall::ImageRect { texture_com_id, x0, y0, x1, y1, .. }
                if *texture_com_id == sprite_id(&format!("/basedata/basedata/SubGame/HockShop/Control/{art}.tga"))
                    && [*x0, *y0, *x1, *y1] == [356., y, 446., y + 26.])));
        drop(calls);
        assert_eq!(frame(Some((3, 0)), 400., y + 5., true), 508 + row as i32);
    }
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH"]
fn shipped_pal3_hockshop_operating_buttons_use_native_bounds_labels_and_gates() {
    use crate::{openpal3::ui::HOCKSHOP_CHAT, scripting::sce::commands::HockShopLevels};
    use common::store_ext::StoreExt2;

    let vfs = packfs::init_virtual_fs(std::env::var("PAL3_ASSET_PATH").unwrap(), None);
    let levels = HockShopLevels::load(&vfs).unwrap();
    let lang = vfs
        .read_to_end_from_gbk("/basedata/basedata/AssisLang.lang")
        .unwrap();
    for (index, label) in [
        (159, "典 当"),
        (160, "收 购"),
        (161, "经 营"),
        (162, "增 资"),
        (163, "聊 天"),
        (166, "退 出"),
        (167, "当 期"),
        (168, "利 率"),
        (169, "拆当率"),
        (170, "经营重点"),
        (171, " 长 "),
        (172, " 中 "),
        (173, " 短 "),
        (174, " 高 "),
        (175, " 中 "),
        (176, " 低 "),
        (177, "灵丹妙药"),
        (178, "南北杂货"),
        (179, "奇珍异宝"),
        (180, "来者不拒"),
    ] {
        assert_eq!(
            lang.lines()
                .find(|line| line.trim_start().starts_with(&format!("Lang{index}")))
                .map(str::trim),
            Some(format!("Lang{index} ${label}&").as_str()),
        );
    }
    for name in ["rawbtn0", "rawbtn1", "rawbtn2", "unrawbtn"] {
        let art = vfs
            .read_to_end(format!(
                "/basedata/basedata/SubGame/HockShop/Control/{name}.tga"
            ))
            .unwrap();
        image::load_from_memory_with_format(&art, image::ImageFormat::Tga).unwrap();
    }
    for cue in ["wa001", "wa004"] {
        let wav = vfs.read_to_end(format!("/snd/{cue}.wav")).unwrap();
        assert_eq!(wav.get(..4), Some(b"RIFF".as_slice()), "{cue}");
        assert_eq!(wav.get(8..12), Some(b"WAVE".as_slice()), "{cue}");
    }

    let native = StatusHarness::new(None, &[]);
    native.recorder.set_display_size(800, 600);
    let frame = |grade: usize, panel, x, y, press| {
        native.recorder.mouse_pos.replace((x, y));
        native.recorder.mouse_clicked_buttons.borrow_mut()[0] = press;
        native.recorder.set_mouse_down(press);
        native.renderer.render_hockshop(
            native.ui.clone(),
            i32::from(levels.0[grade].flags),
            0,
            panel,
            "",
            0,
            0,
            0,
        )
    };
    assert_eq!(frame(2, 0, 0., 0., false), -1);
    let calls = native.recorder.calls.borrow();
    for (row, label) in ["典 当", "收 购", "经 营", "增 资", "聊 天", "退 出"]
        .into_iter()
        .enumerate()
    {
        let y = 110. + 26. * row as f32;
        assert!(
            calls.iter().any(
                |call| matches!(call, UiCall::ImageRect { x0, y0, x1, y1, .. }
            if [*x0, *y0, *x1, *y1] == [172., y, 262., y + 26.])
            ),
            "{label}"
        );
        assert!(
            calls
                .iter()
                .any(|call| matches!(call, UiCall::TextAt { s, x, y: top, .. }
            if s == label && [*x, *top] == [177., y + 3.])),
            "{label}"
        );
    }
    drop(calls);
    for grade in 0..5 {
        for (y, action) in [
            (220., HOCKSHOP_CHAT),
            (120., 0),
            (145., if grade == 0 { -1 } else { 1 }),
        ] {
            assert_eq!(frame(grade, 0, 180., y, true), -1);
            assert_eq!(frame(grade, 0, 180., y, false), action);
        }
        assert_eq!(
            frame(grade, 0, 180., 175., true),
            if grade >= 2 { 3 } else { -1 }
        );
    }
    assert_eq!(
        frame(2, 3, 180., 175., true),
        3,
        "the inline settings toggle can close itself"
    );
    assert_eq!(
        frame(2, 3, 270., 250., true),
        507,
        "settings admit the strategy group"
    );
    for (x, y) in [(180., 220.), (180., 120.), (180., 145.), (180., 195.)] {
        assert_eq!(
            frame(2, 3, x, y, true),
            -1,
            "blocked action must wait for release"
        );
    }
}

#[test]
fn hockshop_buy_uses_captured_controls_without_passing_input_to_the_parent() {
    use crate::openpal3::{
        hockshop_buy::{Action, BuyDraft, Offer},
        loaders::stats::test_data_with_items,
        states::persistent_state::PersistentState,
    };
    use fileformats::pal3::gdb::ItemDefinition;
    let native = StatusHarness::new(None, &[]);
    native.recorder.set_display_size(800, 600);
    let data = test_data_with_items(&[ItemDefinition {
        id: 1,
        ..Default::default()
    }]);
    let mut draft = BuyDraft::new(vec![Offer { id: 1, price: 12 }]);
    let mut state = PersistentState::new("pal3".to_owned());
    let mut stock = [Some(1)];
    let frame = |draft: &BuyDraft, x, y, press, down| {
        native.recorder.mouse_pos.replace((x, y));
        native.recorder.mouse_clicked_buttons.borrow_mut()[0] = press;
        native.recorder.set_mouse_down(down);
        native
            .renderer
            .inner::<Pal3StatusRenderer>()
            .render_hockshop_buy(&native.ui, draft, &data, 0, 0.)
    };
    assert_eq!(
        frame(&draft, 182., 146., true, true),
        None,
        "parent Buy is not active"
    );
    assert_eq!(frame(&draft, 688., 90., true, true), None);
    assert_eq!(
        frame(&draft, 688., 90., false, false),
        None,
        "a zero row cannot decrement"
    );
    assert_eq!(frame(&draft, 688., 150., true, true), None);
    let add = frame(&draft, 688., 150., false, false);
    assert_eq!(add, Some(Action::Add));
    assert_eq!(
        add.and_then(|action| draft.button_sound(action)),
        Some("wa004")
    );
    draft.apply(add.unwrap(), &mut state, &mut stock).unwrap();
    assert_eq!(frame(&draft, 688., 150., true, true), None);
    assert_eq!(
        frame(&draft, 688., 150., false, false),
        None,
        "one unit is the cap"
    );
    assert_eq!(frame(&draft, 345., 580., true, true), None);
    assert_eq!(
        frame(&draft, 560., 580., false, false),
        None,
        "release cannot trigger No"
    );
    for (x, y, action) in [
        (345., 580., Action::Checkout),
        (560., 580., Action::Clear),
        (781., 575., Action::Exit),
    ] {
        assert_eq!(frame(&draft, x, y, true, true), None);
        assert_eq!(frame(&draft, x, y, false, false), Some(action));
        assert_eq!(frame(&draft, x, y, false, false), None);
    }
    assert_eq!(frame(&draft, 688., 90., true, true), None);
    let subtract = frame(&draft, 688., 90., false, false);
    assert_eq!(subtract, Some(Action::Subtract));
    assert_eq!(
        subtract.and_then(|action| draft.button_sound(action)),
        Some("wa004")
    );
    draft
        .apply(subtract.unwrap(), &mut state, &mut stock)
        .unwrap();
    assert!(!draft.staged(1));
    assert_eq!(frame(&draft, 688., 90., false, false), None);
}

#[test]
fn hockshop_buy_repeats_captured_quantity_controls_at_both_limits() {
    use crate::openpal3::{
        hockshop_buy::{Action, BuyDraft, Offer},
        loaders::stats::test_data_with_items,
        states::persistent_state::PersistentState,
    };
    use fileformats::pal3::gdb::ItemDefinition;

    let native = StatusHarness::new(None, &[]);
    native.recorder.set_display_size(800, 600);
    let data = test_data_with_items(&[ItemDefinition {
        id: 1,
        ..Default::default()
    }]);
    let mut draft = BuyDraft::new(vec![Offer { id: 1, price: 12 }]);
    let mut state = PersistentState::new("pal3".to_owned());
    let money = state.money();
    let mut stock = [Some(1)];
    let frame = |draft: &BuyDraft, x, y, press, down, dt| {
        native.recorder.mouse_pos.replace((x, y));
        native.recorder.mouse_clicked_buttons.borrow_mut()[0] = press;
        native.recorder.set_mouse_down(down);
        native
            .renderer
            .inner::<Pal3StatusRenderer>()
            .render_hockshop_buy(&native.ui, draft, &data, money, dt)
    };
    for (y, other, action, staged) in [
        (150., 90., Action::Add, true),
        (90., 150., Action::Subtract, false),
    ] {
        assert_eq!(frame(&draft, 688., y, true, true, 0.), None);
        assert_eq!(frame(&draft, 688., y, false, true, 0.5), None);
        for dt in [0.03125, 0.] {
            draft.insufficient_funds = true;
            assert_eq!(frame(&draft, 688., y, false, true, dt), Some(action));
            assert_eq!(draft.button_sound(action), Some("wa004"));
            draft.apply(action, &mut state, &mut stock).unwrap();
            assert_eq!(draft.staged(1), staged);
            assert_eq!(draft.total(), Some(if staged { 12 } else { 0 }));
            assert!(!draft.insufficient_funds);
        }
        assert_eq!(frame(&draft, 688., other, false, true, 1.), None);
        assert_eq!(frame(&draft, 688., y, false, true, 0.), Some(action));
        assert_eq!(frame(&draft, 430., y, false, true, 1.), None);
        assert_eq!(frame(&draft, 688., y, false, true, 0.5), None);
        assert_eq!(frame(&draft, 688., y, false, true, 0.03125), Some(action));
        assert_eq!(frame(&draft, 688., y, false, false, 0.), None);
        for x in [688., 430.] {
            assert_eq!(frame(&draft, x, y, true, true, 0.), None);
            assert_eq!(frame(&draft, 688., y, false, true, 1.), None);
            assert_eq!(frame(&draft, 688., y, false, false, 0.), None);
        }
    }
    // Losing the selected row cancels the hold even if that row comes back.
    assert_eq!(frame(&draft, 688., 150., true, true, 0.), None);
    draft.selected = None;
    assert_eq!(frame(&draft, 688., 150., false, true, 1.), None);
    draft.selected = Some(1);
    assert_eq!(frame(&draft, 688., 150., false, true, 1.), None);
    assert_eq!(frame(&draft, 688., 150., false, false, 0.), None);
    assert_eq!(state.money(), money);
    assert_eq!(stock, [Some(1)]);
}

#[test]
fn hockshop_buy_warning_stays_inline_and_animates_only_while_visible() {
    use super::super::hockshop_buy::NO_CASH_LABEL;
    use crate::openpal3::hockshop_buy::{Action, BuyDraft, Offer};
    use crate::openpal3::loaders::stats::test_data_with_items;

    let native = StatusHarness::new(None, &[]);
    native.recorder.set_display_size(800, 600);
    let data = test_data_with_items(&[]);
    let mut draft = BuyDraft::new(vec![Offer { id: 1, price: 12 }]);
    let mut state = native.state.borrow_mut();
    let mut stock = [Some(1)];
    let frame = |draft: &BuyDraft, dt, x, y, down, page: Option<usize>| {
        native.recorder.calls.borrow_mut().clear();
        native.recorder.mouse_pos.replace((x, y));
        native.recorder.mouse_clicked_buttons.borrow_mut()[0] = down;
        native.recorder.set_mouse_down(down);
        let action = native
            .renderer
            .inner::<Pal3StatusRenderer>()
            .render_hockshop_buy(&native.ui, draft, &data, 0, dt);
        let calls = native.recorder.calls.borrow();
        assert_eq!(
            calls.iter().any(|call| matches!(call,
            UiCall::TextAt { s, x, y, .. } if Some(s.as_str()) == NO_CASH_LABEL.lines().next()
                && [*x, *y] == [489., 446.])),
            page.is_some()
        );
        for i in 0..2 {
            assert_eq!(
                calls.iter().any(|call| matches!(call,
                UiCall::ImageRect { texture_com_id, x0, y0, x1, y1, .. }
                if *texture_com_id == sprite_id(&format!("ui/scene/page{i}.tga"))
                    && [*x0, *y0, *x1, *y1] == [709., 510., 733., 542.])),
                page == Some(i)
            );
        }
        action
    };

    draft.apply(Action::Add, &mut state, &mut stock).unwrap();
    draft
        .apply(Action::Checkout, &mut state, &mut stock)
        .unwrap();
    assert_eq!(frame(&draft, 0.5, 720., 523., true, Some(0)), None);
    assert_eq!(frame(&draft, 0.001, 720., 523., false, Some(1)), None);
    assert_eq!(frame(&draft, 0., 688., 90., true, Some(1)), None);
    let edit = frame(&draft, 0., 688., 90., false, Some(1));
    assert_eq!(edit, Some(Action::Subtract));
    draft.apply(edit.unwrap(), &mut state, &mut stock).unwrap();
    assert_eq!(frame(&draft, 2., 0., 0., false, None), None);
    draft.apply(Action::Add, &mut state, &mut stock).unwrap();
    draft
        .apply(Action::Checkout, &mut state, &mut stock)
        .unwrap();
    let select = frame(&draft, 0., 500., 83., true, Some(1));
    assert_eq!(select, Some(Action::Select(1)));
    draft
        .apply(select.unwrap(), &mut state, &mut stock)
        .unwrap();
    assert_eq!(frame(&draft, 0., 0., 0., false, None), None);
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH"]
fn shipped_pal3_hockshop_buy_uses_retail_child_art_and_sounds() {
    use crate::openpal3::{
        loaders::tli::TliDict,
        ui_atlas::{AtlasManifest, Pal3UiAtlas},
    };
    use common::store_ext::StoreExt2;
    let vfs = packfs::init_virtual_fs(std::env::var("PAL3_ASSET_PATH").unwrap(), None);
    let lang = vfs
        .read_to_end_from_gbk("/basedata/basedata/AssisLang.lang")
        .unwrap();
    assert_eq!(
        lang.lines()
            .find(|line| line.trim_start().starts_with("Lang007"))
            .map(str::trim),
        Some(
            format!(
                "Lang007 ${}&",
                super::super::hockshop_buy::NO_CASH_LABEL.replace('\n', "\\n")
            )
            .as_str()
        ),
    );
    for cue in [crate::openpal3::hockshop_buy::TRANSITION_SOUND, "wa004"] {
        let wav = vfs.read_to_end(format!("/snd/{cue}.wav")).unwrap();
        assert_eq!(wav.get(..4), Some(b"RIFF".as_slice()), "{cue}");
        assert_eq!(wav.get(8..12), Some(b"WAVE".as_slice()), "{cue}");
    }
    let bytes = vfs
        .read_to_end(Pal3UiAtlas::manifest_path(AtlasManifest::Tli))
        .unwrap();
    let atlas = TliDict::parse(&bytes);
    for name in [
        "ui/Assistant/Communal/BuyFlag.tga",
        "ui/Assistant/Communal/Buy_Grid.tga",
        "ui/GameMainUI/Equip/ListFrame.tga",
        "ui/GameMainUI/Communal/Info.tga",
        "ui/Assistant/Communal/Add0.tga",
        "ui/Assistant/Communal/Add1.tga",
        "ui/Assistant/Communal/Add2.tga",
        "ui/Assistant/Communal/Sub0.tga",
        "ui/Assistant/Communal/Sub1.tga",
        "ui/Assistant/Communal/Sub2.tga",
        "ui/Assistant/Communal/UnAdd.tga",
        "ui/Assistant/Communal/UnSub.tga",
        "ui/scene/page0.tga",
        "ui/scene/page1.tga",
    ] {
        assert!(
            atlas.get(name).is_some()
                || vfs
                    .read_to_end(&format!("/basedata/basedata/{name}"))
                    .is_ok(),
            "{name}"
        );
    }
}

#[test]
fn hockshop_sale_buttons_are_exclusive_and_require_a_captured_release() {
    use crate::openpal3::{
        hockshop_sale::{Action, SaleDraft},
        loaders::stats::test_data_with_items,
        states::inventory::InventoryState,
    };
    let native = StatusHarness::new(None, &[]);
    native.recorder.set_display_size(800, 600);
    let data = test_data_with_items(&[]);
    let inventory = InventoryState::default();
    let draft = SaleDraft::new(&inventory, &data);
    let frame = |x, y, press, down| {
        native.recorder.calls.borrow_mut().clear();
        native.recorder.mouse_pos.replace((x, y));
        native.recorder.mouse_clicked_buttons.borrow_mut()[0] = press;
        native.recorder.set_mouse_down(down);
        native
            .renderer
            .inner::<Pal3StatusRenderer>()
            .render_hockshop_sale(&native.ui, &draft, &data, &inventory, 1_000)
    };
    let shows_exit = |name| {
        native.recorder.calls.borrow().iter().any(|call| {
            matches!(call,
        UiCall::ImageRect { texture_com_id, x0, y0, x1, y1, .. }
        if *texture_com_id == sprite_id(name) && [*x0, *y0, *x1, *y1] == [762., 550., 800., 598.])
        })
    };

    assert_eq!(
        frame(180., 120., true, true),
        None,
        "parent Sale button cannot re-enter the child"
    );
    assert!(shows_exit("ui/GameMainUI/Communal/StpCtl/Exit0.tga"));
    assert_eq!(
        frame(780., 575., false, false),
        None,
        "release without an Exit press"
    );
    assert!(shows_exit("ui/GameMainUI/Communal/StpCtl/Exit1.tga"));
    assert_eq!(frame(780., 575., true, true), None);
    assert!(shows_exit("ui/GameMainUI/Communal/StpCtl/Exit2.tga"));
    assert_eq!(frame(761., 575., false, false), None);
    for (x, y, action) in [
        (780., 575., Action::Exit),
        (345., 580., Action::Checkout),
        (560., 580., Action::Clear),
    ] {
        assert_eq!(frame(x, y, true, true), None);
        let release = frame(x, y, false, false);
        assert_eq!(release, Some(action));
        assert_eq!(frame(x, y, false, false), None, "the release fires once");
    }
    assert_eq!(frame(345., 580., true, true), None);
    assert_eq!(
        frame(560., 580., false, false),
        None,
        "cannot release over a different control"
    );
}

#[test]
fn hockshop_sale_quantity_art_tracks_the_selected_visible_row_and_captures_it() {
    use crate::openpal3::{
        hockshop_sale::{Action, SaleDraft},
        loaders::stats::test_data_with_items,
    };
    use fileformats::pal3::gdb::ItemDefinition;

    let native = StatusHarness::new(None, &[]);
    native.recorder.set_display_size(800, 600);
    let data = test_data_with_items(
        &(1..=14)
            .map(|id| ItemDefinition {
                id,
                category: 1,
                ..Default::default()
            })
            .collect::<Vec<_>>(),
    );
    let mut state = PersistentState::new("pal3".to_owned());
    for id in 1..=14 {
        state.inventory_mut().add_stack(id, 1);
    }
    let mut draft = SaleDraft::new(state.inventory(), &data);
    let frame = |draft: &SaleDraft, state: &PersistentState, x, y, press, down, wheel| {
        native.recorder.calls.borrow_mut().clear();
        native.recorder.mouse_pos.replace((x, y));
        native.recorder.mouse_clicked_buttons.borrow_mut()[0] = press;
        native.recorder.set_mouse_down(down);
        native.recorder.set_mouse_wheel(wheel);
        native
            .renderer
            .inner::<Pal3StatusRenderer>()
            .render_hockshop_sale(&native.ui, draft, &data, state.inventory(), 0)
    };
    let shows = |name, rect| {
        native.recorder.calls.borrow().iter().any(|call| {
            matches!(call,
        UiCall::ImageRect { texture_com_id, x0, y0, x1, y1, .. }
        if *texture_com_id == sprite_id(name) && [*x0, *y0, *x1, *y1] == rect)
        })
    };

    assert_eq!(frame(&draft, &state, 645., 134., true, true, 0.), None);
    assert!(shows(
        "ui/Assistant/Communal/UnAdd.tga",
        [634., 102., 658., 142.]
    ));
    assert_eq!(frame(&draft, &state, 690., 134., true, true, 0.), None);
    assert!(shows(
        "ui/Assistant/Communal/Sub2.tga",
        [678., 102., 702., 142.]
    ));
    let add = frame(&draft, &state, 690., 134., false, false, 0.);
    assert_eq!(add, Some(Action::Add));
    draft.apply(add.unwrap(), &mut state, &data).unwrap();
    assert_eq!(draft.quantity(1), 1);
    assert_eq!(state.inventory().quantity(1), 1);
    assert_eq!(frame(&draft, &state, 690., 134., false, false, 0.), None);
    assert!(shows(
        "ui/Assistant/Communal/UnSub.tga",
        [678., 102., 702., 142.]
    ));
    assert_eq!(frame(&draft, &state, 645., 134., true, true, 0.), None);
    assert!(shows(
        "ui/Assistant/Communal/Add2.tga",
        [634., 102., 658., 142.]
    ));
    let subtract = frame(&draft, &state, 645., 134., false, false, 0.);
    assert_eq!(subtract, Some(Action::Subtract));
    draft.apply(subtract.unwrap(), &mut state, &data).unwrap();
    assert_eq!(draft.quantity(1), 0);

    let select = frame(&draft, &state, 490., 134., true, true, 0.);
    assert_eq!(select, Some(Action::Select(Some(2))));
    draft.apply(select.unwrap(), &mut state, &data).unwrap();
    assert_eq!(frame(&draft, &state, 690., 134., true, true, 0.), None);
    assert!(shows(
        "ui/Assistant/Communal/Sub2.tga",
        [678., 125., 702., 165.]
    ));
    native.recorder.time_milliseconds.set(600);
    assert_eq!(
        frame(&draft, &state, 690., 134., false, true, -1.),
        None,
        "a scroll cancels capture before the held button can repeat"
    );
    assert_eq!(
        frame(&draft, &state, 690., 134., false, false, 0.),
        None,
        "a scroll cannot release a captured quantity button on the shifted row"
    );
    assert!(shows(
        "ui/Assistant/Communal/Sub1.tga",
        [678., 102., 702., 142.]
    ));
    assert_eq!(draft.quantity(2), 0);
    assert_eq!(frame(&draft, &state, 690., 134., false, false, -1.), None);
    assert!(!shows(
        "ui/Assistant/Communal/Sub1.tga",
        [678., 102., 702., 142.]
    ));
}

#[test]
fn hockshop_sale_repeats_once_per_held_update_after_half_a_second() {
    use crate::openpal3::{
        hockshop_sale::{Action, SaleDraft},
        loaders::stats::test_data_with_items,
    };
    use fileformats::pal3::gdb::ItemDefinition;

    let native = StatusHarness::new(None, &[]);
    native.recorder.set_display_size(800, 600);
    let data = test_data_with_items(&[ItemDefinition {
        id: 1,
        category: 1,
        ..Default::default()
    }]);
    let mut state = PersistentState::new("pal3".to_owned());
    state.inventory_mut().add_stack(1, 4);
    let mut draft = SaleDraft::new(state.inventory(), &data);

    use Action::{Add, Subtract};
    for (time, x, press, down, expected, staged) in [
        (0, 690., true, true, None, 0),
        (500, 690., false, true, None, 0),
        (501, 690., false, true, Some(Add), 1),
        (501, 690., false, true, Some(Add), 2),
        (520, 690., false, false, Some(Add), 3),
        (600, 690., true, true, None, 3),
        (1_101, 690., false, true, Some(Add), 4),
        (1_101, 690., false, true, Some(Add), 4),
        (1_102, 690., false, false, None, 4),
        (1_110, 690., true, true, None, 4),
        (1_620, 690., false, true, None, 4),
        (1_621, 690., false, false, None, 4),
        (1_700, 645., true, true, None, 4),
        (2_201, 645., false, true, Some(Subtract), 3),
        (2_300, 690., false, true, None, 3),
        (2_400, 645., false, true, Some(Subtract), 2),
        (2_500, 610., false, true, None, 2),
        (3_000, 645., false, true, None, 2),
        (3_001, 645., false, true, Some(Subtract), 1),
        (3_100, 610., false, false, None, 1),
        (3_110, 645., false, false, None, 1),
        (3_200, 645., true, true, None, 1),
        (3_901, 645., false, true, Some(Subtract), 0),
        (3_901, 645., false, true, Some(Subtract), 0),
        (3_902, 645., false, false, None, 0),
        (4_000, 430., true, true, None, 0),
        (4_600, 645., false, true, None, 0),
        (4_601, 645., false, false, None, 0),
    ] {
        native.recorder.time_milliseconds.set(time);
        native.recorder.mouse_pos.replace((x, 120.));
        native.recorder.mouse_clicked_buttons.borrow_mut()[0] = press;
        native.recorder.set_mouse_down(down);
        let action = native
            .renderer
            .inner::<Pal3StatusRenderer>()
            .render_hockshop_sale(&native.ui, &draft, &data, state.inventory(), 0);
        assert_eq!(action, expected, "input sample at {time} ms");
        let sound = action.and_then(|action| draft.apply(action, &mut state, &data).unwrap().1);
        let expected_sound = match expected {
            Some(Add) if staged == 4 => Some("wa004"),
            Some(Subtract) if staged == 0 => Some("wa004"),
            Some(_) => Some("wa005"),
            None => None,
        };
        assert_eq!(sound, expected_sound, "quantity cue at {time} ms");
        assert_eq!(draft.quantity(1), staged, "staged count at {time} ms");
        assert_eq!(state.inventory().quantity(1), 4);
    }
}

#[test]
fn hockshop_sale_can_select_past_the_first_page_and_across_tabs() {
    use crate::openpal3::{
        hockshop_sale::{Action, SaleDraft},
        loaders::stats::test_data_with_items,
        states::persistent_state::PersistentState,
    };
    use fileformats::pal3::gdb::ItemDefinition;

    let native = StatusHarness::new(None, &[]);
    native.recorder.set_display_size(800, 600);
    let items = (1..=14)
        .map(|id| ItemDefinition {
            id,
            category: if id == 14 { 7 } else { 1 },
            ..Default::default()
        })
        .collect::<Vec<_>>();
    let data = test_data_with_items(&items);
    let mut state = PersistentState::new("pal3".to_owned());
    for item in &items {
        state.inventory_mut().add_stack(item.id, 1);
    }
    let mut draft = SaleDraft::new(state.inventory(), &data);
    draft.apply(Action::Add, &mut state, &data).unwrap();
    let frame = |draft: &SaleDraft, state: &PersistentState, x, y, press, down, wheel| {
        native.recorder.mouse_pos.replace((x, y));
        native.recorder.mouse_clicked_buttons.borrow_mut()[0] = press;
        native.recorder.set_mouse_down(down);
        native.recorder.set_mouse_wheel(wheel);
        native
            .renderer
            .inner::<Pal3StatusRenderer>()
            .render_hockshop_sale(&native.ui, draft, &data, state.inventory(), 0)
    };
    assert_eq!(
        frame(&draft, &state, 490., 370., true, true, 0.),
        Some(Action::Select(Some(12)))
    );
    assert_eq!(frame(&draft, &state, 490., 370., false, false, -1.), None);
    assert_eq!(
        frame(&draft, &state, 490., 370., true, true, 0.),
        Some(Action::Select(Some(13)))
    );

    assert_eq!(frame(&draft, &state, 750., 47., false, false, 0.), None);
    assert_eq!(frame(&draft, &state, 750., 47., true, true, 0.), None);
    assert_eq!(frame(&draft, &state, 690., 47., false, false, 0.), None);
    assert_eq!(frame(&draft, &state, 750., 47., false, false, 0.), None);
    assert_eq!(frame(&draft, &state, 750., 47., true, true, 0.), None);
    let action = frame(&draft, &state, 750., 47., false, false, 0.).unwrap();
    assert_eq!(action, Action::SelectCategory(5));
    assert_eq!(
        draft.apply(action, &mut state, &data).unwrap().1,
        Some("wa001")
    );
    assert_eq!(draft.selected(), Some(14));
    let rejection = frame(&draft, &state, 750., 47., true, true, 0.).unwrap();
    assert_eq!(rejection, Action::RejectCategory);
    assert_eq!(
        draft.apply(rejection, &mut state, &data).unwrap().1,
        Some("wa004")
    );
    assert_eq!(frame(&draft, &state, 750., 47., false, false, 0.), None);
    assert_eq!(draft.selected(), Some(14));
    assert_eq!(draft.quantity(1), 1);
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH"]
fn shipped_pal3_hockshop_sale_uses_retail_child_art_and_transition_sound() {
    use crate::openpal3::{
        loaders::tli::TliDict,
        ui_atlas::{AtlasManifest, Pal3UiAtlas},
    };
    use common::store_ext::StoreExt2;
    let vfs = packfs::init_virtual_fs(std::env::var("PAL3_ASSET_PATH").unwrap(), None);
    let cue = crate::openpal3::hockshop_sale::TRANSITION_SOUND;
    let wav = vfs.read_to_end(format!("/snd/{cue}.wav")).unwrap();
    assert_eq!(wav.get(..4), Some(b"RIFF".as_slice()));
    assert_eq!(wav.get(8..12), Some(b"WAVE".as_slice()));
    let bytes = vfs
        .read_to_end(Pal3UiAtlas::manifest_path(AtlasManifest::Tli))
        .unwrap();
    let atlas = TliDict::parse(&bytes);
    for prefix in [
        "ui/GameMainUI/Communal/StpCtl/Exit",
        "ui/GameMainUI/MUIDialog/Normal/Yes",
        "ui/GameMainUI/MUIDialog/Normal/No",
    ] {
        for state in 0..=2 {
            let name = format!("{prefix}{state}.tga");
            assert!(atlas.get(&name).is_some(), "{name}");
        }
    }
    for name in [
        "ui/Flex/framebar.tga",
        "ui/Assistant/Communal/SaleFlag.tga",
        "ui/Assistant/Communal/Frame.tga",
        "ui/Assistant/Communal/Sale_Grid.tga",
        "ui/Assistant/Communal/ListBoxSelPic.tga",
        "ui/Assistant/Communal/Add0.tga",
        "ui/Assistant/Communal/Add1.tga",
        "ui/Assistant/Communal/Add2.tga",
        "ui/Assistant/Communal/Sub0.tga",
        "ui/Assistant/Communal/Sub1.tga",
        "ui/Assistant/Communal/Sub2.tga",
        "ui/Assistant/Communal/UnAdd.tga",
        "ui/Assistant/Communal/UnSub.tga",
        "ui/GameMainUI/Communal/Scroll/scrollbar0.tga",
        "ui/GameMainUI/Prop/Resume2.tga",
        "ui/GameMainUI/Prop/Treasure2.tga",
        "ui/GameMainUI/Prop/Attack2.tga",
        "ui/GameMainUI/Prop/Smelt2.tga",
        "ui/GameMainUI/Prop/Ancient2.tga",
        "ui/GameMainUI/Equip/Cloth2.tga",
    ] {
        assert!(
            atlas.get(name).is_some()
                || vfs
                    .read_to_end(&format!("/basedata/basedata/{name}"))
                    .is_ok(),
            "{name}"
        );
    }
}

#[test]
fn hockshop_investment_captures_thumb_and_waits_for_an_inside_button_release() {
    use super::super::hockshop_invest::{AMOUNT_BASE, CANCEL, CONFIRM};
    let native = StatusHarness::new(None, &[]);
    native.recorder.set_display_size(800, 600);
    let frame = |x, y, press, down, selected| {
        native.recorder.calls.borrow_mut().clear();
        native.recorder.mouse_pos.replace((x, y));
        native.recorder.mouse_clicked_buttons.borrow_mut()[0] = press;
        native.recorder.set_mouse_down(down);
        native.renderer.render_hockshop(
            native.ui.clone(),
            0x7f,
            1,
            1,
            "not a funding control",
            499_000,
            selected,
            10_000,
        )
    };
    assert_eq!(
        frame(400., 215., true, true, 0),
        -1,
        "modal child does not pass input to parent"
    );
    for (name, rect) in [
        (
            "/basedata/basedata/SubGame/HockShop/Invest/Invest_Frame.tga",
            [112., 84., 655., 318.],
        ),
        (
            "/basedata/basedata/SubGame/HockShop/Invest/DragBar_bk.tga",
            [186., 216., 589., 254.],
        ),
        (
            "ui/GameMainUI/Communal/scroll/scrollbar0.tga",
            [175., 220., 201., 248.],
        ),
        (
            "ui/GameMainUI/MUIDialog/Normal/UnYes.tga",
            [238., 287., 328., 313.],
        ),
        (
            "ui/GameMainUI/MUIDialog/Normal/No0.tga",
            [428., 287., 518., 313.],
        ),
    ] {
        assert!(
            native.recorder.calls.borrow().iter().any(
                |call| matches!(call, UiCall::ImageRect { texture_com_id, x0, y0, x1, y1, .. }
            if *texture_com_id == sprite_id(name) && [*x0, *y0, *x1, *y1] == rect)
            ),
            "{name}"
        );
    }

    assert_eq!(frame(278., 300., true, true, 0), -1);
    assert_eq!(
        frame(278., 300., false, false, 0),
        -1,
        "zero funding cannot be confirmed"
    );
    assert_eq!(
        frame(400., 232., true, true, 0),
        -1,
        "track alone does not capture"
    );
    assert_eq!(frame(500., 232., false, true, 0), -1);
    assert_eq!(frame(500., 232., false, false, 0), -1);
    assert_eq!(frame(187., 232., true, true, 0), -1);
    assert_eq!(frame(287., 232., false, true, 0), AMOUNT_BASE + 250);
    assert_eq!(
        frame(287., 232., false, true, 250),
        -1,
        "an unchanged draft emits no event"
    );
    assert_eq!(frame(100., 232., false, true, 250), AMOUNT_BASE);
    assert_eq!(frame(587., 232., false, true, 0), AMOUNT_BASE + 1_000);
    for value in ["500000", "9000", "1000"] {
        assert!(
            native
                .recorder
                .calls
                .borrow()
                .iter()
                .any(|call| matches!(call, UiCall::TextAt { s, .. } if s == value))
        );
    }
    assert_eq!(
        frame(278., 300., false, false, 1_000),
        -1,
        "releasing the thumb cannot confirm"
    );
    assert_eq!(frame(278., 300., true, true, 1_000), -1);
    assert_eq!(frame(330., 300., false, false, 1_000), -1);
    assert_eq!(frame(278., 300., true, true, 1_000), -1);
    assert_eq!(frame(278., 300., false, false, 1_000), CONFIRM);
    assert_eq!(frame(278., 300., false, false, 1_000), -1);
    assert_eq!(frame(480., 300., true, true, 1_000), -1);
    assert_eq!(frame(480., 300., false, false, 1_000), CANCEL);
}

#[test]
fn hockshop_investment_reentry_resets_the_thumb_and_caps_draft_at_cash_on_hand() {
    use super::super::hockshop_invest::{AMOUNT_BASE, CANCEL};
    let native = StatusHarness::new(None, &[]);
    let renderer = native.renderer.inner::<Pal3StatusRenderer>();
    native.recorder.set_display_size(800, 600);
    let frame = |x, y, press, down, selected, money| {
        native.recorder.mouse_pos.replace((x, y));
        native.recorder.mouse_clicked_buttons.borrow_mut()[0] = press;
        native.recorder.set_mouse_down(down);
        native
            .renderer
            .render_hockshop(native.ui.clone(), 0, 1, 0, "", 0, selected, money)
    };
    assert_eq!(frame(188., 232., true, true, 0, 0), -1);
    assert_eq!(frame(587., 232., false, true, 0, 0), -1);
    assert_eq!(frame(480., 300., true, true, 0, 0), -1);
    assert_eq!(frame(480., 300., false, false, 0, 0), CANCEL);
    renderer.reset_hockshop_investment_input();
    assert_eq!(frame(188., 232., true, true, 0, 50), -1);
    assert_eq!(frame(587., 232., false, true, 0, 50), AMOUNT_BASE + 50);
    renderer.reset_hockshop_investment_input();
    assert_eq!(
        frame(587., 232., false, true, 0, 50),
        -1,
        "held drag cannot leak to the next visit"
    );
    assert_eq!(frame(188., 232., true, true, 0, 50), -1);
    assert_eq!(frame(387., 232., false, true, 0, 50), AMOUNT_BASE + 24);
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH"]
fn shipped_pal3_hockshop_investment_artwork_and_sounds_exist() {
    use crate::openpal3::{
        loaders::tli::TliDict,
        ui_atlas::{AtlasManifest, Pal3UiAtlas},
    };
    use common::store_ext::StoreExt2;
    use mini_fs::StoreExt;
    let vfs = packfs::init_virtual_fs(std::env::var("PAL3_ASSET_PATH").unwrap(), None);
    for cue in ["wa001", "wa005"] {
        let wav = vfs.read_to_end(format!("/snd/{cue}.wav")).unwrap();
        assert_eq!(&wav[..4], b"RIFF", "{cue}");
        assert_eq!(&wav[8..12], b"WAVE", "{cue}");
    }
    for path in [
        "Invest/Invest_Frame.tga",
        "Invest/DragBar_bk.tga",
        "Control/rawbtn0.tga",
        "Control/rawbtn1.tga",
        "Control/rawbtn2.tga",
        "Control/unrawbtn.tga",
    ] {
        let path = format!("/basedata/basedata/SubGame/HockShop/{path}");
        assert!(vfs.open(&path).is_ok(), "{path}");
    }
    let manifest = vfs
        .read_to_end(Pal3UiAtlas::manifest_path(AtlasManifest::Tli))
        .unwrap();
    let atlas = TliDict::parse(&manifest);
    for name in [
        "ui/GameMainUI/Communal/scroll/scrollbar0.tga",
        "ui/GameMainUI/Communal/scroll/scrollbar1.tga",
        "ui/GameMainUI/Communal/scroll/scrollbar2.tga",
        "ui/GameMainUI/MUIDialog/Normal/Yes0.tga",
        "ui/GameMainUI/MUIDialog/Normal/Yes1.tga",
        "ui/GameMainUI/MUIDialog/Normal/Yes2.tga",
        "ui/GameMainUI/MUIDialog/Normal/No0.tga",
        "ui/GameMainUI/MUIDialog/Normal/No1.tga",
        "ui/GameMainUI/MUIDialog/Normal/No2.tga",
        "ui/GameMainUI/MUIDialog/Normal/UnYes.tga",
    ] {
        assert!(atlas.get(name).is_some(), "{name}");
    }
}

#[test]
fn row_hud_shows_native_hp_format_and_retry() {
    let native = StatusHarness::new(None, &[]);
    native.recorder.set_display_size(800, 600);
    let renderer = native.renderer.inner::<Pal3StatusRenderer>();

    assert!(!renderer.render_row_hud(&native.ui, 917, None, false, false));
    assert!(
        native
            .recorder
            .calls
            .borrow()
            .iter()
            .any(|call| matches!(call, UiCall::TextAt { s, .. } if s == "917/1000"))
    );
    assert!(native.recorder.calls.borrow().iter().any(|call| matches!(
        call,
        UiCall::ImageRect { texture_com_id, .. }
            if *texture_com_id == sprite_id("ui/GameMainUI/Communal/Bar_2.tga")
    )));
    assert!(native.recorder.calls.borrow().iter().any(|call| matches!(
        call,
        UiCall::ImageRect { texture_com_id, .. }
            if *texture_com_id == sprite_id("SubGame/Row/ship_hp.tga")
    )));

    native.recorder.calls.borrow_mut().clear();
    assert!(renderer.render_row_hud(&native.ui, 0, Some("船身受损严重\n请重新开始"), false, true));
    assert!(
        !native
            .recorder
            .calls
            .borrow()
            .iter()
            .any(|call| matches!(call, UiCall::TextAt { s, .. } if s.ends_with("/1000")))
    );
    assert!(native.recorder.calls.borrow().iter().any(|call| matches!(
        call,
        UiCall::ImageRect { texture_com_id, .. }
            if *texture_com_id == sprite_id("ui/GameMainUI/MUIDialog/Normal/DlgBackground.tga")
    )));
    assert!(
        native
            .recorder
            .calls
            .borrow()
            .iter()
            .any(|call| matches!(call, UiCall::TextAt { s, .. } if s.contains("船身受损严重")))
    );
}

#[test]
fn hide_and_seek_hud_draws_at_scaled_top_right() {
    let native = StatusHarness::new(None, &[]);
    native.recorder.set_display_size(1600, 1200);
    crate::openpal3::ui::draw_hide_and_seek_hud(&native.ui, 45, 15.0);
    assert!(native.recorder.calls.borrow().iter().any(|call| matches!(
        call,
        UiCall::TextAt { x, y, s, .. }
            if s == "045" && (*x - 1380.0).abs() < 1.0 && (*y - 64.0).abs() < 1.0
    )));
}

#[test]
fn composition_picker_filters_roles_and_honors_mouse_cancel() {
    let native = StatusHarness::new(None, &[]);
    let renderer = native.renderer.inner::<Pal3StatusRenderer>();
    renderer.prepare_raw_buttons();
    native.recorder.set_display_size(800, 600);
    native.recorder.calls.borrow_mut().clear();
    let roles = (1 << 0) | (1 << 4);
    assert_eq!(
        native
            .renderer
            .render_composition(native.ui.clone(), "test", roles, 4),
        -1
    );
    assert!(native.recorder.calls.borrow().iter().any(|call| matches!(
        call,
        UiCall::ImageRect {
            x0: 310.,
            y0: 338.,
            x1: 342.,
            y1: 370.,
            ..
        }
    )));
    assert!(native.recorder.calls.borrow().iter().any(|call| matches!(call,
        UiCall::ImageRect { texture_com_id, x0: 346., y0: 294., x1: 436., y1: 320., .. }
            if *texture_com_id == sprite_id("/basedata/basedata/SubGame/HockShop/Control/rawbtn1.tga"))));
    assert!(
        native
            .recorder
            .calls
            .borrow()
            .iter()
            .any(|call| matches!(call,
        UiCall::TextAt { s, .. } if s == "长卿"))
    );
    assert!(
        !native
            .recorder
            .calls
            .borrow()
            .iter()
            .any(|call| matches!(call,
        UiCall::TextAt { s, .. } if s == "雪见"))
    );
    native.recorder.mouse_clicked_buttons.borrow_mut()[1] = true;
    assert_eq!(
        native
            .renderer
            .render_composition(native.ui.clone(), "test", roles, 4),
        -2
    );
    native.recorder.mouse_clicked_buttons.borrow_mut()[1] = false;
    native.recorder.mouse_clicked_buttons.borrow_mut()[0] = true;
    native.recorder.mouse_pos.replace((345., 294.));
    assert_eq!(
        native
            .renderer
            .render_composition(native.ui.clone(), "test", roles, 4),
        -1
    );
    native.recorder.mouse_pos.replace((346., 293.));
    assert_eq!(
        native
            .renderer
            .render_composition(native.ui.clone(), "test", roles, 4),
        0
    );
    native.recorder.mouse_pos.replace((346., 294.));
    assert_eq!(
        native
            .renderer
            .render_composition(native.ui.clone(), "test", roles, 4),
        4
    );

    native.recorder.calls.borrow_mut().clear();
    assert!(renderer.render_composition_cap_notice(&native.ui, "test", roles));
    assert!(
        native
            .recorder
            .calls
            .borrow()
            .iter()
            .any(|call| matches!(call,
        UiCall::TextAt { s, .. } if s == "技能已满，无法增加"))
    );
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH and PAL3A_ASSET_PATH"]
fn shipped_caption_sprites_load_for_both_titles() {
    use mini_fs::StoreExt;
    use std::io::Read;

    for (variable, name, width) in [
        ("PAL3_ASSET_PATH", "13E", 1024),
        ("PAL3A_ASSET_PATH", "s1", 256),
    ] {
        let vfs = Rc::new(packfs::init_virtual_fs(
            std::env::var(variable).unwrap(),
            None,
        ));
        let mut bytes = Vec::new();
        vfs.open(format!("/basedata/basedata/caption/{name}.tga"))
            .unwrap()
            .read_to_end(&mut bytes)
            .unwrap();
        assert_eq!(u16::from_le_bytes(bytes[12..14].try_into().unwrap()), width);
        assert_eq!(u16::from_le_bytes(bytes[14..16].try_into().unwrap()), 256);
    }
    let renderer = StatusHarness::new(None, &[]).renderer;
    assert!(renderer.caption_sprite("13E").is_some());
    assert!(renderer.caption_sprite("../invalid").is_none());
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH and PAL3A_ASSET_PATH"]
fn shipped_xj_picture_texture_is_present_only_in_pal3() {
    use mini_fs::StoreExt;

    for (variable, exists) in [("PAL3_ASSET_PATH", true), ("PAL3A_ASSET_PATH", false)] {
        let vfs = packfs::init_virtual_fs(std::env::var(variable).unwrap(), None);
        assert_eq!(
            vfs.open("/basedata/basedata/EffectScn/104s.dds").is_ok(),
            exists
        );
    }
}

#[test]
fn ghost_hunt_shop_renders_retail_panel_and_handles_quantity_and_buy() {
    use crate::openpal3::{loaders::stats::test_data_with_items, ui::ghost_hunt_hud};
    use fileformats::pal3::gdb::ItemDefinition;

    let native = StatusHarness::new(None, &[]);
    native.recorder.set_display_size(800, 600);
    let renderer = native.renderer.inner::<Pal3StatusRenderer>();
    let data = test_data_with_items(&[ItemDefinition {
        id: 6701,
        name: "定神符".into(),
        price: 50,
        ..Default::default()
    }]);
    let held = [(6701, 2), (6702, 0), (6703, 0), (6704, 0), (6705, 0)];

    // Click '+' at (549, 149) to increment quantity from 1 -> 2.
    native.recorder.mouse_pos.replace((549., 149.));
    native.recorder.mouse_clicked_buttons.borrow_mut()[0] = true;
    let out = ghost_hunt_hud::draw_shop(
        &native.ui,
        renderer.atlas(),
        None,
        &data,
        held,
        200,
        1,
        false,
    );
    assert_eq!(out.quantity, 2);
    assert_eq!(out.buy, None);
    assert!(!out.close);
    assert!(native.recorder.calls.borrow().iter().any(|call| matches!(
        call,
        UiCall::ImageRect { texture_com_id, .. }
            if *texture_com_id == sprite_id("ui/GameMainUI/MUIDialog/Normal/DlgBackground.tga")
    )));
    assert!(native.recorder.calls.borrow().iter().any(|call| matches!(
        call,
        UiCall::ImageRect { texture_com_id, .. }
            if *texture_com_id == sprite_id("ui/subgame/zg/zgdj10.tga")
    )));

    // Click '购买' for first row at (550, 200) -> buys item 6701 when affordable.
    native.recorder.mouse_pos.replace((550., 200.));
    let out = ghost_hunt_hud::draw_shop(
        &native.ui,
        renderer.atlas(),
        None,
        &data,
        held,
        200,
        2,
        false,
    );
    assert_eq!(out.buy, Some(6701));

    // Insufficient funds disables buying the same item.
    let out = ghost_hunt_hud::draw_shop(
        &native.ui,
        renderer.atlas(),
        None,
        &data,
        held,
        40,
        2,
        false,
    );
    assert_eq!(out.buy, None);

    // Click '返回捉鬼' at (400, 472) -> closes shop.
    native.recorder.mouse_pos.replace((400., 472.));
    let out = ghost_hunt_hud::draw_shop(
        &native.ui,
        renderer.atlas(),
        None,
        &data,
        held,
        200,
        1,
        false,
    );
    assert!(out.close);
}

impl StatusHarness {
    fn new(data: Option<Rc<StatsData>>, items: &[i32]) -> Self {
        let sprites = ComRc::<ISpriteService>::from_object(TestSprites);
        let atlas = ComRc::<IPal3UiAtlas>::from_object(TestAtlas);
        let renderer = Pal3StatusRenderer::create(sprites, atlas);
        let app = if data
            .as_ref()
            .is_some_and(|data| data.game() == crate::GameType::PAL3A)
        {
            "OpenPAL3A"
        } else {
            "native-status-test"
        };
        let state = Rc::new(RefCell::new(PersistentState::new(app.into())));
        if let Some(data) = &data {
            let mut s = state.borrow_mut();
            for role in 1..5 {
                s.party_mut().set_in_team(role, true);
            }
            s.stats_mut().set_resource(0, Resource::Hp, 12, data);
            s.stats_mut().set_resource(1, Resource::Hp, 0, data);
            for id in items {
                s.add_item(*id, 3, data);
            }
        }
        let game = Pal3MenuState::create_with_audio(
            state.clone(),
            data,
            Arc::new(Pal3AudioMix::new(0.25, 0.75)),
        );
        let (recorder, ui) = RecordingUiHost::create();
        Self {
            renderer,
            ui,
            recorder,
            game,
            state,
        }
    }

    fn frame(&self, x: f64, y: f64, down: bool, now: i32) {
        let (w, h) = *self.recorder.display_size.borrow();
        let s = (f64::from(w) / 800.).min(f64::from(h) / 600.);
        *self.recorder.mouse_pos.borrow_mut() = (
            ((f64::from(w) - 800. * s) * 0.5 + x * s) as f32,
            ((f64::from(h) - 600. * s) * 0.5 + y * s) as f32,
        );
        self.recorder.set_mouse_down(down);
        self.recorder.time_milliseconds.set(now);
        self.recorder.calls.borrow_mut().clear();
        self.renderer
            .render_status(self.ui.clone(), 0.016, self.game.clone(), 0xffffff);
    }
}

fn status_title_fixture(extra: &[(u32, &str, u8)]) -> Rc<StatsData> {
    let items: Vec<_> = crate::openpal3::completion::StatusTitleThresholds::reward_items()
        .map(|id| (id, "Title", if id == 8159 { 10 } else { 6 }))
        .chain(extra.iter().copied())
        .collect();
    let mut data = menu_data_with_items(&items).with_game_for_test(crate::GameType::PAL3A);
    data.load_status_title_thresholds(
        "SLKT_LV $99&\nDFW_MONEY $9999999&\nJHSR_TIME $100&\n\
         FLJK_FAVOR $90&\nZYFY_FAVOR $60&\nWQJK_FAVOR $20&\n\
         ZBZJ_LV $99&\nZBZJ_JQS $999&\nJCWG_PER $90&\nJCWG_ALL $500&\nBBXR $50&\nHFHY $100&\n\
         SCGM $150&\nMXGZ $100&\nJXXK $5000&\nQLDS $1&\nSMC $100&\nHHSZ $100&\nWYST $100&\nMSKK $200&\nFMNBS $300&\n\
         WLZS $1000&\nDFBB $200&\nXHJS $300&\nSHYW $200&\nXBSB $300&\nWMNZ $300&\n\
         PMSL_NGH $3000&\nPMSL_WH $3000&\nPMSL_WPX $3000&\nPMSL_XX $3000&\nPMSL_LYG $3000&\n\
         YMWD_NGH $300&\nYMWD_WH $300&\nYMWD_WPX $300&\nYMWD_XX $300&\nYMWD_LYG $300&",
    )
    .unwrap();
    Rc::new(data)
}

#[test]
fn pal3a_status_open_awards_verified_titles_once() {
    let data = status_title_fixture(&[]);
    let native = StatusHarness::new(Some(data.clone()), &[]);
    native.recorder.set_display_size(800, 600);
    {
        let mut state = native.state.borrow_mut();
        for role in 0..4 {
            state
                .stats_mut()
                .apply_battle_progress(role, 0, 99)
                .unwrap();
        }
        state.stats_mut().apply_battle_progress(4, 0, 98).unwrap();
        state.add_money(9_999_998);
        state.advance_play_time(359_999.5);
    }

    native.renderer.set_menu_open(true);
    native.frame(0., 0., false, 16);
    for item in crate::openpal3::completion::StatusTitleThresholds::reward_items() {
        assert!(!native.state.borrow().inventory().contains(item));
    }
    {
        let mut state = native.state.borrow_mut();
        state.stats_mut().apply_battle_progress(4, 0, 99).unwrap();
        state.add_money(1);
        state.advance_play_time(0.5);
        state.add_favor(1, 71);
        state.add_favor(2, 70);
        state.add_favor(3, 60);
        state.add_favor(4, 59);
    }
    native.frame(0., 0., false, 32);
    assert!(!native.state.borrow().inventory().contains(6613));
    native.renderer.set_menu_open(false);
    native.frame(0., 0., false, 48);
    native.renderer.set_menu_open(true);
    native.frame(0., 0., false, 64);
    {
        let mut state = native.state.borrow_mut();
        for item in [6602, 6613, 6628] {
            assert_eq!(state.inventory().quantity(item), 1);
        }
        for item in [6614, 6615, 6616] {
            assert!(!state.inventory().contains(item));
        }
        state.add_favor(2, 1);
        state.add_favor(4, 1);
        state.remove_item(6613, &data);
        let saved = serde_json::to_string(&*state).unwrap();
        *state = serde_json::from_str(&saved).unwrap();
    }
    native.renderer.set_menu_open(false);
    native.frame(0., 0., false, 80);
    native.renderer.set_menu_open(true);
    native.frame(0., 0., false, 96);
    assert_eq!(native.state.borrow().inventory().quantity(6602), 1);
    assert_eq!(native.state.borrow().inventory().quantity(6613), 0);
    assert_eq!(native.state.borrow().inventory().quantity(6614), 1);
    assert_eq!(native.state.borrow().inventory().quantity(6615), 1);
    assert_eq!(native.state.borrow().inventory().quantity(6628), 1);
    {
        let mut state = native.state.borrow_mut();
        state.add_favor(1, -72);
        state.add_favor(2, -72);
    }
    native.renderer.set_menu_open(false);
    native.frame(0., 0., false, 112);
    native.renderer.set_menu_open(true);
    native.frame(0., 0., false, 128);
    assert_eq!(native.state.borrow().inventory().quantity(6616), 1);
}

#[test]
fn pal3a_status_open_counts_base_resources_and_distinct_equipped_collectibles() {
    use crate::openpal3::states::stats::Attributes;

    let items: Vec<_> = (1000..1450)
        .map(|id| (id, "Collectible", if id < 1448 { 1 } else { 11 }))
        .chain([(1500, "Excluded", 5)])
        .collect();
    let data = status_title_fixture(&items);
    let native = StatusHarness::new(
        Some(data.clone()),
        &(1000..1448).chain([1500]).collect::<Vec<_>>(),
    );
    native.recorder.set_display_size(800, 600);
    {
        let mut state = native.state.borrow_mut();
        state.party_mut().set_in_team(4, false);
        state.stats_mut().set_equipment(4, 4, Some(1000), &data);
        state.stats_mut().set_equipment(4, 5, Some(1448), &data);
        for role in 0..5 {
            let stats = state.stats_mut();
            stats.apply_battle_progress(role, 0, 99).unwrap();
            let base = stats.character(role as i32).unwrap().base();
            stats.add_base_attributes(
                role as i32,
                Attributes {
                    hp: 999 - base.hp,
                    qi: 999 - base.qi,
                    mp: if role == 4 { 998 } else { 999 } - base.mp,
                    ..Attributes::default()
                },
                &data,
            );
            stats.write_script_resource(role as i32, Resource::Mp, 999);
        }
    }

    native.renderer.set_menu_open(true);
    native.frame(0., 0., false, 16);
    for item in [6603, 6621, 8159] {
        assert_eq!(native.state.borrow().inventory().quantity(item), 0);
    }
    {
        let mut state = native.state.borrow_mut();
        let stats = state.stats_mut();
        stats.add_base_attributes(
            4,
            Attributes {
                mp: 1,
                ..Attributes::default()
            },
            &data,
        );
        stats.write_script_resource(4, Resource::Mp, 0);
        stats.set_equipment(4, 4, Some(1449), &data);
    }

    native.renderer.set_menu_open(false);
    native.frame(0., 0., false, 32);
    native.renderer.set_menu_open(true);
    native.frame(0., 0., false, 48);
    let state = native.state.borrow();
    for item in [6603, 6621, 8159] {
        assert_eq!(state.inventory().quantity(item), 1);
    }
    assert_eq!(state.inventory().quantity(1000), 3);
    assert_eq!(state.inventory().quantity(1448), 0);
    assert_eq!(state.inventory().quantity(1449), 0);
    assert_eq!(
        state.stats().character(4).unwrap().equipment()[4],
        Some(1449)
    );
}

#[test]
fn inventory_and_equipment_draw_grid_and_retained_selection_separately() {
    let data = menu_data_with_items(&[
        (42, "Medicine", 1),
        (43, "Second", 1),
        (82201, "Weapon", 11),
        (82202, "Second weapon", 11),
    ]);
    let native = StatusHarness::new(Some(Rc::new(data)), &[42, 43, 82201, 82202]);
    native.recorder.set_display_size(800, 600);
    let atlas = ComRc::<IPal3UiAtlas>::from_object(TestAtlas);
    let c = Canvas::fitted(&native.ui, Some(&atlas)).unwrap();
    let first = Pointer {
        x: 290.,
        y: 210.,
        down: false,
        press: false,
        release: false,
    };
    let second = Pointer { y: 233., ..first };
    let outside = Pointer { x: 0., ..first };
    for (tab, panel) in [(1, "Prop"), (2, "Equip")] {
        let mut menu = Menu {
            tab,
            equipment_slot: 5,
            ..Menu::default()
        };
        let grid = sprite_id(&format!("ui/GameMainUI/{panel}/List_Grid.tga"));
        let selection = sprite_id(LIST_SELECTION_SPRITE);
        let mut paint =
            |pointer| {
                native.recorder.calls.borrow_mut().clear();
                if tab == 1 {
                    menu.paint_inventory(&c, &native.game, pointer, &mut None);
                } else {
                    menu.paint_equipment(&c, &native.game, pointer);
                }
                let calls = native.recorder.calls.borrow();
                assert_eq!(
                calls.iter().filter(|call| matches!(
                    call, UiCall::ImageRect { texture_com_id, .. } if *texture_com_id == grid
                )).count(),
                12
            );
                assert!(!calls.iter().any(|call| matches!(
                    call, UiCall::ImageRect { texture_com_id, .. } if *texture_com_id == selection
                )));
                calls
                    .iter()
                    .filter_map(|call| match call {
                        UiCall::AdditiveImage {
                            texture_com_id,
                            rect: [_, y0, _, y1],
                            ..
                        } if *texture_com_id == selection => Some((*y0, *y1)),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
            };
        assert!(paint(second).is_empty());
        paint(Pointer {
            press: true,
            down: true,
            ..first
        });
        assert_eq!(
            paint(Pointer {
                release: true,
                ..first
            }),
            [(201., 222.)]
        );
        assert_eq!(paint(second), [(201., 222.)]);
        assert_eq!(paint(outside), [(201., 222.)]);
        paint(Pointer {
            press: true,
            down: true,
            ..second
        });
        assert_eq!(
            paint(Pointer {
                release: true,
                ..second
            }),
            [(224., 245.)]
        );
    }
}

#[test]
fn empty_item_categories_draw_the_grid_without_labels_or_a_selection() {
    for title in [crate::GameType::PAL3, crate::GameType::PAL3A] {
        let native = StatusHarness::new(
            Some(Rc::new(menu_data().with_game_for_test(title))),
            &[42, 82201],
        );
        native.recorder.set_display_size(800, 600);
        let atlas = ComRc::<IPal3UiAtlas>::from_object(TestAtlas);
        let c = Canvas::fitted(&native.ui, Some(&atlas)).unwrap();
        let idle = Pointer {
            x: 0.,
            y: 0.,
            down: false,
            press: false,
            release: false,
        };
        for (tab, panel, item, name) in [(1, "Prop", 42, "Medicine"), (2, "Equip", 82201, "Weapon")]
        {
            let mut menu = Menu {
                tab,
                item,
                list_cursor: 0,
                from_bag: tab == 2,
                ..Menu::default()
            };
            native.recorder.calls.borrow_mut().clear();
            let selected_y = menu.paint_list(&c, &native.game, idle, &mut None);
            menu.paint_list_selection(&c, selected_y);
            assert!(
                native
                    .recorder
                    .calls
                    .borrow()
                    .iter()
                    .any(|call| { matches!(call, UiCall::TextAt { s, .. } if s == name) })
            );
            native.recorder.calls.borrow_mut().clear();
            menu.category = 1;
            menu.equipment_category = 1;
            let selected_y = menu.paint_list(&c, &native.game, idle, &mut None);
            menu.paint_list_selection(&c, selected_y);
            let grid = sprite_id(&format!("ui/GameMainUI/{panel}/List_Grid.tga"));
            let calls = native.recorder.calls.borrow();
            assert!(calls.iter().any(|call| matches!(
                call, UiCall::ImageRect { texture_com_id, .. } if *texture_com_id == grid
            )));
            assert!(
                !calls
                    .iter()
                    .any(|call| matches!(call, UiCall::TextAt { .. }))
            );
            assert!(!calls.iter().any(|call| matches!(
                call, UiCall::AdditiveImage { texture_com_id, .. }
                    if *texture_com_id == sprite_id(LIST_SELECTION_SPRITE)
            )));
            assert_eq!((menu.item, menu.list_cursor), (0, -1));
        }
    }
}

#[test]
fn panel_keyboard_lists_targeting_and_reentry_preserve_action_boundaries() {
    let rows: Vec<_> = (0..15).map(|i| (1000 + i, "Medicine", 1)).collect();
    let native = StatusHarness::new(
        Some(Rc::new(menu_data_with_items(&rows))),
        &(1000..1015).collect::<Vec<_>>(),
    );
    native.recorder.set_display_size(800, 600);
    let atlas = ComRc::<IPal3UiAtlas>::from_object(TestAtlas);
    let c = Canvas::fitted(&native.ui, Some(&atlas)).unwrap();
    let mut menu = Menu {
        tab: 1,
        ..Menu::default()
    };
    let idle = Pointer {
        x: 0.,
        y: 0.,
        down: false,
        press: false,
        release: false,
    };
    menu.on_open(&native.game);
    menu.paint(&c, &native.game, idle);
    menu.keys.confirm = true;
    menu.paint(&c, &native.game, idle);
    assert!(
        !menu.native_targeting,
        "the preview is not a keyboard selection"
    );
    for selected in 0..15 {
        menu.keys.down = true;
        menu.paint(&c, &native.game, idle);
        assert_eq!(menu.list_cursor, selected);
        assert_eq!(menu.item, 1000 + selected);
    }
    assert_eq!(menu.page, 3, "the keyboard scrolls the twelve-row viewport");
    menu.keys.down = true;
    menu.keys.confirm = true;
    menu.paint(&c, &native.game, idle);
    assert_eq!(menu.item, 1014);
    assert!(menu.native_targeting);
    assert_eq!(native.state.borrow().inventory().quantity(1014), 3);
    menu.keys.page_up = true;
    menu.paint(&c, &native.game, idle);
    assert_eq!(
        menu.role, 4,
        "role cycling wraps across all five party members"
    );
    assert_eq!(menu.party_page, 4);
    menu.keys.page_down = true;
    menu.paint(&c, &native.game, idle);
    assert_eq!(menu.role, 0);
    menu.keys.confirm = true;
    menu.paint(&c, &native.game, idle);
    assert_eq!(
        native.state.borrow().inventory().quantity(1014),
        3,
        "Enter is not target confirmation"
    );
    menu.keys.space = true;
    menu.paint(&c, &native.game, idle);
    assert_eq!(
        native
            .state
            .borrow()
            .stats()
            .character(0)
            .unwrap()
            .current()
            .hp,
        32
    );
    assert_eq!(native.state.borrow().inventory().quantity(1014), 2);
    menu.keys.cancel = true;
    menu.keys.space = true;
    menu.keys.confirm = true;
    menu.paint(&c, &native.game, idle);
    assert!(!menu.native_targeting);
    assert_eq!(native.state.borrow().inventory().quantity(1014), 2);

    menu.category = 4;
    menu.role = 4;
    menu.description_first = 5;
    menu.on_close(&native.game);
    menu.on_open(&native.game);
    assert_eq!((menu.category, menu.role, menu.party_page), (0, 0, 0));
    assert_eq!(
        (menu.page, menu.list_cursor, menu.description_first),
        (0, -1, 0)
    );
    menu.keys.up = true;
    menu.keys.confirm = true;
    menu.paint(&c, &native.game, idle);
    assert_eq!(
        menu.item, 1000,
        "Up from an unselected list chooses its first item"
    );
    assert!(
        menu.native_targeting,
        "same-frame selection precedes Enter activation"
    );
    menu.cancel_item();
    menu.keys.right = true;
    menu.paint(&c, &native.game, idle);
    assert_eq!(menu.category, 1);
    assert_eq!(menu.list_cursor, -1);
    menu.keys.down = true;
    menu.keys.confirm = true;
    menu.paint(&c, &native.game, idle);
    assert!(
        !menu.native_targeting,
        "an empty category cannot activate a stale selection"
    );
}

#[test]
fn panel_keyboard_equipment_magic_and_disabled_data_keep_native_policies() {
    let native = StatusHarness::new(Some(Rc::new(menu_data())), &[9001]);
    native.recorder.set_display_size(800, 600);
    let atlas = ComRc::<IPal3UiAtlas>::from_object(TestAtlas);
    let c = Canvas::fitted(&native.ui, Some(&atlas)).unwrap();
    let mut menu = Menu {
        tab: 2,
        ..Menu::default()
    };
    let idle = Pointer {
        x: 0.,
        y: 0.,
        down: false,
        press: false,
        release: false,
    };
    for expected in [0, 1, 2, 3, 4, 4] {
        menu.keys.right = true;
        menu.paint(&c, &native.game, idle);
        assert_eq!(menu.equipment_slot, expected);
    }
    for expected in [3, 2, 1, 0, 5, 5] {
        menu.keys.left = true;
        menu.paint(&c, &native.game, idle);
        assert_eq!(menu.equipment_slot, expected);
    }
    native.state.borrow_mut().party_mut().set_in_team(1, false);
    native.state.borrow_mut().party_mut().set_in_team(3, false);
    menu.keys.page_down = true;
    menu.paint(&c, &native.game, idle);
    assert_eq!(menu.role, 2, "role shortcuts skip absent members");

    let data = Rc::new(menu_data_with_items(&[(9001, "New weapon", 11)]));
    let native = StatusHarness::new(Some(data), &[9001]);
    menu.role = 0;
    menu.keys.down = true;
    menu.keys.confirm = true;
    menu.paint(&c, &native.game, idle);
    assert_eq!(
        native
            .state
            .borrow()
            .stats()
            .character(0)
            .unwrap()
            .equipment()[5],
        None,
        "keyboard activation preserves per-role equipment restrictions"
    );
    menu.role = 1;
    menu.keys.confirm = true;
    menu.paint(&c, &native.game, idle);
    assert_eq!(
        native
            .state
            .borrow()
            .stats()
            .character(1)
            .unwrap()
            .equipment()[5],
        Some(9001)
    );
    assert!(!menu.from_bag);
    assert_eq!(menu.list_cursor, -1);

    let native = StatusHarness::new(Some(menu_data_with_magic()), &[]);
    menu.tab = 3;
    menu.enter_panel(&native.game);
    let before = serde_json::to_string(&*native.state.borrow()).unwrap();
    for category in [4, 3, 1, 2, 5, 6, 7, 7] {
        menu.keys.right = true;
        menu.paint(&c, &native.game, idle);
        assert_eq!(menu.magic_category, category);
        assert_eq!(menu.list_cursor, -1);
    }
    menu.keys.confirm = true;
    menu.keys.space = true;
    menu.paint(&c, &native.game, idle);
    assert_eq!(
        serde_json::to_string(&*native.state.borrow()).unwrap(),
        before
    );

    menu.on_close(&native.game);
    menu.on_open(&native.game);
    assert_eq!(
        (menu.magic_category, menu.role, menu.magic_first),
        (0, 0, 0)
    );
    menu.keys.right = true;
    menu.paint(&c, &native.game, idle);
    for selected in [0, 0] {
        menu.keys.down = true;
        menu.paint(&c, &native.game, idle);
        assert_eq!((menu.magic_index, menu.magic_first), (selected, 0));
    }
    assert_eq!(
        serde_json::to_string(&*native.state.borrow()).unwrap(),
        before
    );

    let native = StatusHarness::new(None, &[]);
    let unchanged = menu.magic_category;
    menu.keys.left = true;
    menu.keys.page_up = true;
    menu.keys.confirm = true;
    menu.paint(&c, &native.game, idle);
    assert_eq!(
        menu.magic_category, unchanged,
        "the unavailable PAL3A service does not acquire PAL3 actions"
    );
}

#[test]
fn field_magic_menu_requires_selection_and_confirmation_and_can_cancel() {
    use crate::openpal3::loaders::stats::test_data_with_magic;
    use fileformats::pal3::gdb::MagicDefinition;

    for title in [crate::GameType::PAL3, crate::GameType::PAL3A] {
        let mut amounts = [0; 12];
        amounts[0] = 100;
        let data = Rc::new(
            test_data_with_magic(&[MagicDefinition {
                id: 4101,
                name: "Field heal".into(),
                target_mode: 1,
                mp_cost: 1,
                prerequisite: -1,
                resource_amounts: amounts,
                usable_by: [true; 5],
                ..Default::default()
            }])
            .with_game_for_test(title),
        );
        let native = StatusHarness::new(Some(data.clone()), &[]);
        native.recorder.set_display_size(800, 600);
        {
            let mut state = native.state.borrow_mut();
            state.stats_mut().fill_all_resources(&data);
            state.stats_mut().set_resource(1, Resource::Hp, 1, &data);
            let max_hp = state.stats().attributes(2, &data).unwrap().hp;
            state
                .stats_mut()
                .set_resource(2, Resource::Hp, max_hp - 1, &data);
            assert!(state.magic_mut().learn(0, 4101, &data));
        }
        let mp = native.game.role_value(0, 5);
        let atlas = ComRc::<IPal3UiAtlas>::from_object(TestAtlas);
        let c = Canvas::fitted(&native.ui, Some(&atlas)).unwrap();
        let mut menu = Menu {
            tab: 3,
            ..Default::default()
        };
        menu.on_open(&native.game);
        let idle = Pointer {
            x: 0.,
            y: 0.,
            press: false,
            release: false,
            down: false,
        };
        menu.keys.confirm = true;
        assert!(menu.paint(&c, &native.game, idle));
        assert!(
            menu.magic_target.is_none(),
            "preview does not grant action focus"
        );

        menu.keys.down = true;
        menu.keys.confirm = true;
        assert!(menu.paint(&c, &native.game, idle));
        assert_eq!(
            menu.magic_target.as_ref().map(|target| target.role),
            Some(1)
        );
        menu.keys.cancel = true;
        menu.keys.space = true;
        assert!(menu.paint(&c, &native.game, idle));
        assert!(menu.magic_target.is_none());
        assert_eq!(native.game.role_value(1, 3), 1);
        assert_eq!(native.game.role_value(0, 5), mp);
        menu.keys.confirm = true;
        menu.paint(&c, &native.game, idle);
        menu.keys.page_down = true;
        menu.paint(&c, &native.game, idle);
        assert_eq!(
            menu.magic_target.as_ref().map(|target| target.role),
            Some(2)
        );
        menu.keys.space = true;
        menu.paint(&c, &native.game, idle);
        assert_eq!(native.game.role_value(1, 3), 1);
        assert_eq!(native.game.role_value(2, 3), native.game.role_value(2, 6));
        assert_eq!(menu.role, 0);
        assert_eq!(native.game.role_value(0, 5), mp - 1);
        assert_eq!(
            native
                .state
                .borrow()
                .magic()
                .progress(0, 4101)
                .unwrap()
                .uses,
            1
        );
    }
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH and PAL3A_ASSET_PATH"]
fn field_magic_shipped_heals_and_cures_charge_once_and_obey_target_rules() {
    use common::store_ext::StoreExt2;
    for (title, var, database, money_heal, heal_qi, cure_id, cure_qi) in [
        (
            crate::GameType::PAL3,
            "PAL3_ASSET_PATH",
            "PAL3_Softstar.gdb",
            4102,
            4,
            4203,
            15,
        ),
        (
            crate::GameType::PAL3A,
            "PAL3A_ASSET_PATH",
            "PAL3A_Softstar.gdb",
            4106,
            15,
            4105,
            12,
        ),
    ] {
        let vfs = packfs::init_virtual_fs(std::env::var(var).unwrap(), None);
        let bytes = vfs
            .read_to_end(format!("/basedata/basedata/cbdata/{database}"))
            .unwrap();
        let combat = vfs
            .read_to_end_from_gbk("/basedata/basedata/datascript/combat.ini")
            .unwrap();
        let data = Rc::new(StatsData::load_for_game(&bytes, &combat, title).unwrap());
        let status_cleanse = if title == crate::GameType::PAL3 {
            4105
        } else {
            4202
        };
        for id in [307, 317, 327, status_cleanse] {
            assert_eq!(
                PersistentState::field_magic_scope(data.magic(id).unwrap()),
                0
            );
        }
        for spell in data.magics().filter(|spell| {
            spell.kind <= 3
                && matches!(spell.target_mode, 1 | 2)
                && spell.usable_by.iter().any(|&usable| usable)
                && PersistentState::field_magic_scope(spell) == 0
        }) {
            assert!(
                spell.resource_amounts.iter().all(|&amount| amount <= 0)
                    && spell.conditions[..5]
                        .iter()
                        .all(|&condition| condition == 0),
                "unhandled player spell {} could pass original field eligibility",
                spell.id
            );
        }
        if title == crate::GameType::PAL3 {
            for id in [2207, 2218, 2221] {
                let action = data.magic(id).unwrap();
                assert_eq!(action.kind, 4);
                assert_eq!(PersistentState::field_magic_scope(action), 0);
            }
        }
        assert_retail_party_heal_retargeting(data.clone());
        assert_retail_field_money_heal(data.clone(), money_heal, heal_qi);
        assert_retail_field_revives(data.clone());
        let mut state = PersistentState::new(title.app_name().into());
        let spell = data.magic(324).unwrap();
        let caster = spell.usable_by.iter().position(|&usable| usable).unwrap() as i32;
        for role in 0..5 {
            state.party_mut().set_in_team(role, true);
        }
        for _ in 0..10 {
            assert!(state.advance_level(caster, &data));
        }
        state.stats_mut().fill_all_resources(&data);
        let max_hp = state.stats().attributes(1, &data).unwrap().hp;
        state
            .stats_mut()
            .set_resource(1, Resource::Hp, max_hp - 1, &data);
        state.stats_mut().set_resource(2, Resource::Hp, 1, &data);
        let mp = state.stats().character(caster).unwrap().current().mp;
        assert_eq!(
            PersistentState::field_magic_scope(data.magic(302).unwrap()),
            1
        );
        let before = serde_json::to_value(&state).unwrap();
        assert!(!state.cast_field_magic(caster, -1, spell, &data, || panic!(
            "unlearned spell drew RNG"
        )));
        assert_eq!(serde_json::to_value(&state).unwrap(), before);
        assert!(state.magic_mut().learn(caster, 324, &data));
        assert_eq!(state.field_magic_targets(caster, spell, &data), 0b110);
        state.party_mut().set_in_team(caster, false);
        assert_eq!(state.field_magic_targets(caster, spell, &data), 0);
        state.party_mut().set_in_team(caster, true);
        assert!(!state.cast_field_magic(caster, 1, spell, &data, || panic!(
            "invalid group target drew RNG"
        )));
        let level = state.stats().character(caster).unwrap().level();
        let base = (f64::from(level) * f64::from(0.05_f32) * 100. * 1.5) as i32;
        let mut draws = [1, 511, 2, 512].into_iter();
        assert!(state.cast_field_magic(caster, -1, spell, &data, || draws.next().unwrap()));
        assert_eq!(draws.next(), None);
        assert_eq!(state.stats().character(1).unwrap().current().hp, max_hp);
        assert_eq!(
            state.stats().character(2).unwrap().current().hp,
            1 + base + 2
        );
        assert_eq!(
            state.stats().character(caster).unwrap().current().mp,
            mp - spell.mp_cost
        );
        assert_eq!(state.magic().progress(caster, 324).unwrap().uses, 1);
        state
            .stats_mut()
            .set_resource(caster, Resource::Mp, 0, &data);
        assert!(!state.cast_field_magic(caster, -1, spell, &data, || panic!(
            "unaffordable spell drew RNG"
        )));

        let cure = data.magic(cure_id).unwrap();
        let caster = cure.usable_by.iter().position(|&usable| usable).unwrap() as i32;
        assert_eq!(PersistentState::field_magic_scope(cure), 1);
        assert_eq!(
            PersistentState::field_magic_scope(data.magic(901).unwrap()),
            0
        );
        assert_eq!(cure.qi_cost, cure_qi);
        assert_eq!(cure.mp_cost, 0);
        assert!(state.magic_mut().learn(caster, cure_id, &data));
        state.stats_mut().fill_all_resources(&data);
        state.stats_mut().set_resource(3, Resource::Hp, 1, &data);
        let no_draw = || panic!("a pure poison cure drew RNG");
        for index in 0..5 {
            state.stats_mut().set_poison(2, index, 3);
            assert_eq!(state.field_magic_targets(caster, cure, &data), 1 << 2);
            state.stats_mut().set_poison(2, index, 0);
        }
        assert_eq!(state.field_magic_targets(caster, cure, &data), 0);

        state
            .arm_field_poison(10, radiance::math::Vec3::new(0., 0., 0.))
            .unwrap();
        let qi = state.stats().character(caster).unwrap().current().qi;
        let before = serde_json::to_value(&state).unwrap();
        assert!(!state.cast_field_magic(caster, 3, cure, &data, no_draw));
        assert!(!state.cast_field_magic(caster, -1, cure, &data, no_draw));
        assert_eq!(serde_json::to_value(&state).unwrap(), before);
        for index in 0..5 {
            state.stats_mut().set_poison(2, index, 1);
        }
        assert_eq!(state.field_magic_targets(caster, cure, &data), 0b101);
        assert_eq!(state.field_magic_target(caster, cure, &data), Some(2));
        assert!(state.cast_field_magic(caster, 2, cure, &data, no_draw));
        assert_eq!(state.stats().character(2).unwrap().poisons(), &[0; 5]);
        assert!(state.has_field_poison());
        assert_eq!(
            state.stats().character(caster).unwrap().current().qi,
            qi - cure_qi
        );
        assert_eq!(state.magic().progress(caster, cure_id).unwrap().uses, 1);
        state
            .stats_mut()
            .set_resource(caster, Resource::Qi, cure_qi - 1, &data);
        assert!(!state.cast_field_magic(caster, 0, cure, &data, no_draw));
        assert!(state.has_field_poison());
        state
            .stats_mut()
            .set_resource(caster, Resource::Qi, cure_qi, &data);
        assert!(state.cast_field_magic(caster, 0, cure, &data, no_draw));
        assert!(!state.has_field_poison());
        assert_eq!(state.field_magic_targets(caster, cure, &data), 0);
    }
}

fn assert_retail_party_heal_retargeting(data: Rc<StatsData>) {
    let spell = data.magic(324).unwrap();
    let caster = spell.usable_by.iter().position(|&usable| usable).unwrap() as i32;
    let target = 2;
    let native = StatusHarness::new(Some(data.clone()), &[]);
    native.recorder.set_display_size(800, 600);
    let atlas = ComRc::<IPal3UiAtlas>::from_object(TestAtlas);
    let canvas = Canvas::fitted(&native.ui, Some(&atlas)).unwrap();
    let idle = Pointer {
        x: 0.,
        y: 0.,
        press: false,
        release: false,
        down: false,
    };
    let mut menu = Menu {
        tab: 3,
        role: caster,
        ..Default::default()
    };
    let reset = |hp, casts, uses| {
        let mut state = native.state.borrow_mut();
        *state = PersistentState::new(data.game().app_name().into());
        for role in 0..5 {
            state.party_mut().set_in_team(role, true);
        }
        for _ in 0..10 {
            assert!(state.advance_level(caster, &data));
        }
        state.stats_mut().fill_all_resources(&data);
        state
            .stats_mut()
            .set_resource(target, Resource::Hp, hp, &data);
        state
            .stats_mut()
            .set_resource(caster, Resource::Mp, casts * spell.mp_cost, &data);
        assert_eq!(
            state.stats().character(caster).unwrap().current().mp,
            casts * spell.mp_cost
        );
        assert!(state.magic_mut().learn(caster, spell.id, &data));
        for _ in 0..uses {
            state
                .magic_mut()
                .record_spell_use(caster as usize, spell.id);
        }
    };
    let confirm = |menu: &mut Menu| {
        menu.keys.space = true;
        assert!(menu.paint(&canvas, &native.game, idle));
    };
    let progress = || {
        native
            .state
            .borrow()
            .magic()
            .progress(caster, spell.id)
            .unwrap()
            .clone()
    };

    reset(1, 3, 0);
    menu.arm_magic(&native.game, spell.id as i32);
    assert!(
        menu.magic_target.is_some(),
        "could not arm {}",
        data.game().app_name()
    );
    confirm(&mut menu);
    assert_eq!(
        menu.magic_target.as_ref().map(|target| target.role),
        Some(-1),
        "{}: HP {}/{}, MP {}, progress {:?}",
        data.game().app_name(),
        native.game.role_value(target, 3),
        native.game.role_value(target, 6),
        native.game.role_value(caster, 5),
        progress()
    );
    assert_eq!(native.game.role_value(caster, 5), spell.mp_cost * 2);
    assert_eq!(progress().uses, 1);
    confirm(&mut menu);
    assert_eq!(native.game.role_value(caster, 5), spell.mp_cost);
    assert_eq!(progress().uses, 2);

    reset(1, 3, 0);
    menu.arm_magic(&native.game, spell.id as i32);
    confirm(&mut menu);
    assert!(menu.magic_target.is_some());
    let before_cancel = serde_json::to_value(&*native.state.borrow()).unwrap();
    menu.keys.cancel = true;
    confirm(&mut menu);
    assert!(menu.magic_target.is_none());
    assert_eq!(
        serde_json::to_value(&*native.state.borrow()).unwrap(),
        before_cancel
    );

    for (hp, casts, uses) in [
        (1, 1, 0),
        (native.game.role_value(target, 6) - 1, 2, 0),
        (1, 2, spell.proficiency_uses[0].checked_sub(1).unwrap()),
    ] {
        reset(hp, casts, uses);
        menu.arm_magic(&native.game, spell.id as i32);
        assert!(menu.magic_target.is_some());
        confirm(&mut menu);
        assert!(menu.magic_target.is_none());
        assert_eq!(progress().uses, uses + 1);
        if uses != 0 {
            assert_eq!(progress().level, 1);
            assert_ne!(native.game.field_magic_targets(caster, spell.id as i32), 0);
        }
    }
}

fn assert_retail_field_revives(data: Rc<StatsData>) {
    let pal3a = data.game() == crate::GameType::PAL3A;
    let cases = if pal3a {
        [
            (318, 1, 0, 24, 164),
            (328, 1, 0, 40, 558),
            (4503, 4, 30, 0, 179),
        ]
    } else {
        assert_eq!(
            PersistentState::field_magic_scope(data.magic(2221).unwrap()),
            0
        );
        [
            (318, 1, 0, 36, 157),
            (328, 1, 0, 40, 532),
            (4202, 1, 12, 0, 82),
        ]
    };
    for (id, caster, qi_cost, mp_cost, amount) in cases {
        let spell = data.magic(id).unwrap();
        assert_eq!(PersistentState::field_magic_scope(spell), 1);
        assert_eq!((spell.qi_cost, spell.mp_cost), (qi_cost, mp_cost));
        let native = StatusHarness::new(Some(data.clone()), &[]);
        let target = if id == 4503 { caster } else { 3 };
        let (qi, mp, target_max) = {
            let mut state = native.state.borrow_mut();
            for role in [caster, target] {
                while state.stats().character(role).unwrap().level() < 20 {
                    assert!(state.advance_level(role, &data));
                }
            }
            assert!(state.magic_mut().learn(caster, id, &data));
            state.stats_mut().fill_all_resources(&data);
            assert_eq!(state.field_magic_targets(caster, spell, &data), 0);
            state.stats_mut().set_resource(2, Resource::Hp, 1, &data);
            state
                .stats_mut()
                .set_resource(target, Resource::Hp, 0, &data);
            state.stats_mut().set_poison(target, 0, 3);
            if id == 4503 {
                state
                    .stats_mut()
                    .set_resource(target, Resource::Mp, 0, &data);
            }
            assert_eq!(
                state.field_magic_targets(caster, spell, &data),
                (1 << 2) | (1 << target)
            );
            let current = state.stats().character(caster).unwrap().current();
            let max = state.stats().attributes(target, &data).unwrap();
            (current.qi, current.mp, max)
        };
        if id == 318 {
            native.recorder.set_display_size(800, 600);
            let atlas = ComRc::<IPal3UiAtlas>::from_object(TestAtlas);
            let c = Canvas::fitted(&native.ui, Some(&atlas)).unwrap();
            let mut menu = Menu {
                tab: 3,
                ..Default::default()
            };
            menu.on_open(&native.game);
            menu.role = caster;
            menu.magic_category = 1;
            let row = (0..native.game.magic_count(caster, 1))
                .find(|&index| native.game.magic_item(caster, 1, index) == id as i32)
                .unwrap();
            let idle = Pointer {
                x: 0.,
                y: 0.,
                press: false,
                release: false,
                down: false,
            };
            for _ in 0..=row {
                menu.keys.down = true;
                menu.paint(&c, &native.game, idle);
            }
            let before = serde_json::to_value(&*native.state.borrow()).unwrap();
            menu.keys.confirm = true;
            assert!(menu.paint(&c, &native.game, idle));
            let recommended = if pal3a { target } else { 2 };
            assert_eq!(
                menu.magic_target.as_ref().map(|target| target.role),
                Some(recommended)
            );
            menu.keys.cancel = true;
            menu.keys.space = true;
            assert!(menu.paint(&c, &native.game, idle));
            assert!(menu.magic_target.is_none());
            assert_eq!(
                serde_json::to_value(&*native.state.borrow()).unwrap(),
                before
            );
        }

        let mut state = native.state.borrow_mut();
        let no_draw = || panic!("invalid revive drew RNG");
        assert!(!state.cast_field_magic(caster, -1, spell, &data, no_draw));
        if mp_cost > 0 {
            state
                .stats_mut()
                .set_resource(caster, Resource::Mp, mp_cost - 1, &data);
            assert!(!state.cast_field_magic(caster, target, spell, &data, no_draw));
            state
                .stats_mut()
                .set_resource(caster, Resource::Mp, mp, &data);
        }
        let raw_draws: &[u16] = if id == 4503 {
            &[7, 512, 2, 511]
        } else {
            &[7, 512]
        };
        let mut draws = raw_draws.iter().copied();
        assert!(state.cast_field_magic(caster, target, spell, &data, || draws.next().unwrap()));
        assert_eq!(draws.next(), None);
        assert_eq!(
            state.stats().character(target).unwrap().current().hp,
            amount.min(target_max.hp)
        );
        assert_eq!(state.stats().character(target).unwrap().poisons()[0], 3);
        let current = state.stats().character(caster).unwrap().current();
        assert_eq!(current.qi, qi - qi_cost);
        assert_eq!(
            current.mp,
            if id == 4503 {
                170.min(target_max.mp)
            } else {
                mp - mp_cost
            }
        );
        assert_eq!(state.magic().progress(caster, id).unwrap().uses, 1);
        if id == 4503 {
            let max_hp = state.stats().attributes(2, &data).unwrap().hp;
            state
                .stats_mut()
                .set_resource(2, Resource::Hp, max_hp, &data);
            state.stats_mut().set_resource(2, Resource::Mp, 0, &data);
            state
                .stats_mut()
                .set_resource(caster, Resource::Qi, qi, &data);
            assert_ne!(
                state.field_magic_targets(caster, spell, &data) & (1 << 2),
                0
            );
        }
    }
}

fn assert_retail_field_money_heal(data: Rc<StatsData>, id: u32, qi_cost: i32) {
    let spell = data.magic(id).unwrap();
    assert_eq!(
        (
            spell.prerequisite,
            spell.prerequisite_mode,
            spell.prerequisite_value
        ),
        (10, 0, 80)
    );
    assert_eq!((spell.qi_cost, spell.mp_cost), (qi_cost, 0));
    assert_eq!(PersistentState::field_magic_scope(spell), 2);
    let mut unsupported = spell.clone();
    unsupported.prerequisite_mode = 1;
    assert_eq!(PersistentState::field_magic_scope(&unsupported), 0);

    let native = StatusHarness::new(Some(data.clone()), &[]);
    let (qi, mp, hp1, hp2) = {
        let mut state = native.state.borrow_mut();
        for _ in 0..20 {
            assert!(state.advance_level(0, &data));
            assert!(state.advance_level(2, &data));
        }
        assert_eq!(state.stats().character(0).unwrap().level(), 21);
        assert!(state.magic_mut().learn(0, id, &data));
        state.party_mut().set_in_team(3, false);
        state.stats_mut().fill_all_resources(&data);
        let hp1 = state.stats().character(1).unwrap().current().hp;
        let hp2 = state.stats().character(2).unwrap().current().hp;
        state
            .stats_mut()
            .set_resource(1, Resource::Hp, hp1 - 7, &data);
        state.stats_mut().set_resource(3, Resource::Hp, 1, &data);
        state.add_money(7);
        let current = state.stats().character(0).unwrap().current();
        (current.qi, current.mp, hp1, hp2)
    };
    let no_draw = || panic!("money-backed field heal drew RNG");
    {
        let mut state = native.state.borrow_mut();
        assert_eq!(state.field_magic_targets(0, spell, &data), 1 << 1);
        let before = serde_json::to_value(&*state).unwrap();
        assert!(!state.cast_field_magic(0, -1, spell, &data, no_draw));
        assert_eq!(serde_json::to_value(&*state).unwrap(), before);
        state.add_money(73);
    }

    native.recorder.set_display_size(800, 600);
    let atlas = ComRc::<IPal3UiAtlas>::from_object(TestAtlas);
    let c = Canvas::fitted(&native.ui, Some(&atlas)).unwrap();
    let mut menu = Menu {
        tab: 3,
        ..Default::default()
    };
    menu.on_open(&native.game);
    let row = (0..native.game.magic_count(0, 0))
        .find(|&index| native.game.magic_item(0, 0, index) == id as i32)
        .unwrap();
    let idle = Pointer {
        x: 0.,
        y: 0.,
        press: false,
        release: false,
        down: false,
    };
    for _ in 0..=row {
        menu.keys.down = true;
        menu.paint(&c, &native.game, idle);
    }
    let before = serde_json::to_value(&*native.state.borrow()).unwrap();
    menu.keys.confirm = true;
    menu.paint(&c, &native.game, idle);
    assert_eq!(
        menu.magic_target.as_ref().map(|target| target.role),
        Some(-1)
    );
    menu.keys.cancel = true;
    menu.keys.space = true;
    assert!(menu.paint(&c, &native.game, idle));
    assert!(menu.magic_target.is_none());
    assert_eq!(
        serde_json::to_value(&*native.state.borrow()).unwrap(),
        before
    );

    let mut state = native.state.borrow_mut();
    assert!(state.cast_field_magic(0, -1, spell, &data, no_draw));
    assert_eq!(state.money(), 73);
    assert_eq!(
        state.stats().character(0).unwrap().current().qi,
        qi - qi_cost
    );
    assert_eq!(state.stats().character(1).unwrap().current().hp, hp1);
    assert_eq!(state.field_magic_targets(0, spell, &data), 0);

    // At level 21 the special field formula caps each target at 82 HP.
    assert!(hp2 > 82);
    state.stats_mut().set_resource(0, Resource::Qi, qi, &data);
    state
        .stats_mut()
        .set_resource(1, Resource::Hp, hp1 - 7, &data);
    state.stats_mut().set_resource(2, Resource::Hp, 0, &data);
    state.add_money(15);
    assert_eq!(state.field_magic_targets(0, spell, &data), 0);
    let before = serde_json::to_value(&*state).unwrap();
    assert!(!state.cast_field_magic(0, -1, spell, &data, no_draw));
    assert_eq!(serde_json::to_value(&*state).unwrap(), before);
    state.add_money(1);
    assert_eq!(state.field_magic_targets(0, spell, &data), 0b110);
    assert!(!state.cast_field_magic(0, 1, spell, &data, no_draw));
    assert!(state.cast_field_magic(0, -1, spell, &data, no_draw));
    assert_eq!(state.money(), 0);
    assert_eq!(
        state.stats().character(0).unwrap().current().qi,
        qi - qi_cost
    );
    assert_eq!(state.stats().character(0).unwrap().current().mp, mp);
    assert_eq!(state.stats().character(1).unwrap().current().hp, hp1);
    assert_eq!(state.stats().character(2).unwrap().current().hp, 82);
    assert_eq!(state.stats().character(3).unwrap().current().hp, 1);
    assert_eq!(state.magic().progress(0, id).unwrap().uses, 2);
}

#[test]
fn system_keyboard_modals_consume_escape_and_block_simultaneous_toolbar_and_audio_input() {
    let native = StatusHarness::new(Some(menu_data_with_magic()), &[]);
    native.recorder.set_display_size(800, 600);
    let c = Canvas::fitted(&native.ui, None).unwrap();
    let mut menu = Menu {
        tab: 7,
        ..Menu::default()
    };
    menu.on_open(&native.game);
    let pointer = |x, y, down, press, release| Pointer {
        x,
        y,
        down,
        press,
        release,
    };
    menu.keys.confirm = true;
    assert!(menu.paint(&c, &native.game, pointer(93., 570., true, true, false)));
    assert_eq!(
        menu.tab, 7,
        "opening a notice must not also select a toolbar tab"
    );
    assert!(menu.browser.is_modal(), "the initial slot is empty");
    for (down, press, release) in [(true, true, false), (false, false, true)] {
        menu.keys.cancel = true;
        assert!(menu.paint(&c, &native.game, pointer(709., 61., down, press, release)));
    }
    assert!(menu.browser.is_modal());
    assert_eq!(
        native.game.music_volume(),
        0.25,
        "notice captures audio input"
    );
    menu.keys.confirm = true;
    assert!(menu.paint(&c, &native.game, pointer(0., 0., false, false, false)));
    assert!(!menu.browser.is_modal());
    menu.browser.saving = true;
    menu.keys.confirm = true;
    assert!(menu.paint(&c, &native.game, pointer(0., 0., false, false, false)));
    assert!(menu.browser.is_modal());
    menu.keys.cancel = true;
    assert!(menu.paint(&c, &native.game, pointer(0., 0., false, false, false)));
    assert!(
        !menu.browser.is_modal(),
        "the first Escape cancels confirmation only"
    );
    menu.keys.cancel = true;
    assert!(!menu.paint(&c, &native.game, pointer(0., 0., false, false, false)));
}

#[test]
fn menu_escape_cancels_item_target_before_closing_and_does_not_click_through() {
    let data = Rc::new(menu_data_with_scopes(&[(42, "Medicine", 1)], &[]));
    let native = StatusHarness::new(Some(data), &[42]);
    native.recorder.set_display_size(800, 600);
    let atlas = ComRc::<IPal3UiAtlas>::from_object(TestAtlas);
    let c = Canvas::fitted(&native.ui, Some(&atlas)).unwrap();
    let mut menu = Menu {
        tab: 1,
        using_item: 42,
        native_targeting: true,
        second_click: true,
        ..Menu::default()
    };
    let before = serde_json::to_value(&*native.state.borrow()).unwrap();
    menu.keys.cancel = true;
    assert!(menu.paint(
        &c,
        &native.game,
        Pointer {
            x: 93.,
            y: 570.,
            press: true,
            release: true,
            down: false
        }
    ));
    assert_eq!((menu.using_item, menu.tab), (0, 1));
    assert!(!menu.second_click);
    assert_eq!(
        serde_json::to_value(&*native.state.borrow()).unwrap(),
        before
    );
    assert!(
        !native.recorder.calls.borrow().is_empty(),
        "cancellation must still paint the menu"
    );
    menu.keys.cancel = true;
    assert!(!menu.paint(
        &c,
        &native.game,
        Pointer {
            x: 0.,
            y: 0.,
            press: false,
            release: false,
            down: false
        }
    ));
}

#[test]
fn pal3a_unavailable_gameplay_keeps_native_menu_read_only() {
    let native = StatusHarness::new(None, &[]);
    native.recorder.set_display_size(800, 600);
    native.renderer.set_menu_open(true);
    native.frame(0., 0., false, 0);
    let before = serde_json::to_value(&*native.state.borrow()).unwrap();
    for tab in 0..8 {
        let x = 93. + f64::from(tab) * 88.;
        native.frame(x, 570., true, 200);
        native.frame(x, 570., false, 220);
        native.frame(300., 200., true, 400);
        native.frame(300., 200., false, 420);
        assert_eq!(
            serde_json::to_value(&*native.state.borrow()).unwrap(),
            before
        );
    }
    assert!(!native.game.available());
    assert!(native.renderer.is_menu_open());
}

#[test]
fn scripted_switch_to_menu_opens_and_keeps_the_native_menu_open_in_both_titles() {
    use crate::scripting::sce::commands::SceCommandSwitch2Menu;

    for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
        let data = Rc::new(menu_data().with_game_for_test(game));
        let native = StatusHarness::new(Some(data), &[]);
        native.recorder.set_display_size(800, 600);
        assert!(!native.renderer.is_menu_open());
        SceCommandSwitch2Menu::open(&native.renderer);
        assert!(native.renderer.is_menu_open());
        native.frame(0., 0., false, 0);
        SceCommandSwitch2Menu::open(&native.renderer);
        native.frame(0., 0., false, 16);
        assert!(native.renderer.is_menu_open());
        native.renderer.set_menu_open(false);
        assert!(!native.renderer.is_menu_open());
        SceCommandSwitch2Menu::open(&native.renderer);
        assert!(native.renderer.is_menu_open());
    }
}

#[test]
fn switch_rs_opens_the_title_menu_and_returns_to_adventure() {
    use crate::scripting::sce::commands::SceCommandSwitchRs;
    for (game, mode) in [(crate::GameType::PAL3, 4), (crate::GameType::PAL3A, 3)] {
        let data = Rc::new(menu_data().with_game_for_test(game));
        let native = StatusHarness::new(Some(data), &[]);
        assert!(!native.renderer.is_menu_open());
        assert!(SceCommandSwitchRs::apply(&native.renderer, game, mode));
        assert!(native.renderer.is_menu_open());
        assert!(!SceCommandSwitchRs::apply(&native.renderer, game, 13));
        assert!(native.renderer.is_menu_open());
        assert!(SceCommandSwitchRs::apply(&native.renderer, game, 0));
        assert!(!native.renderer.is_menu_open());
    }
}

#[test]
fn switch_rs_pal3_sword_selects_the_enabled_page_and_status_returns_to_status() {
    use crate::scripting::sce::commands::SceCommandSwitchRs;
    let data = Rc::new(menu_data());
    let native = StatusHarness::new(Some(data), &[]);
    native.recorder.set_display_size(800, 600);
    native.state.borrow_mut().set_menu_features(
        crate::openpal3::states::persistent_state::MenuFeatures {
            sword: true,
            handbook: false,
        },
    );
    assert!(SceCommandSwitchRs::apply(
        &native.renderer,
        crate::GameType::PAL3,
        5
    ));
    native.frame(0., 0., false, 0);
    native.frame(0., 0., false, 16);
    assert!(
        native
            .recorder
            .calls
            .borrow()
            .iter()
            .any(|call| matches!(call,
        UiCall::ImageRect { texture_com_id, .. }
            if *texture_com_id == sprite_id("ui/GameMainUI/Sword/SwordFrame.tga")))
    );
    assert!(SceCommandSwitchRs::apply(
        &native.renderer,
        crate::GameType::PAL3,
        4
    ));
    native.frame(0., 0., false, 32);
    assert!(
        native
            .recorder
            .calls
            .borrow()
            .iter()
            .any(|call| matches!(call,
        UiCall::ImageRect { texture_com_id, .. }
            if *texture_com_id == sprite_id("ui/GameMainUI/State/Frame.tga")))
    );
    native.state.borrow_mut().set_menu_features(
        crate::openpal3::states::persistent_state::MenuFeatures {
            sword: false,
            handbook: false,
        },
    );
    assert!(SceCommandSwitchRs::apply(
        &native.renderer,
        crate::GameType::PAL3,
        5
    ));
    native.frame(0., 0., false, 48);
    assert!(
        native
            .recorder
            .calls
            .borrow()
            .iter()
            .any(|call| matches!(call,
        UiCall::ImageRect { texture_com_id, .. }
            if *texture_com_id == sprite_id("ui/GameMainUI/State/Frame.tga")))
    );
}

#[test]
fn switch_rs_pal3_game_over_fades_and_returns_to_title_after_native_delay() {
    use crate::scripting::sce::commands::SceCommandSwitchRs;
    let native = StatusHarness::new(Some(Rc::new(menu_data())), &[]);
    native.recorder.set_display_size(800, 600);
    assert!(SceCommandSwitchRs::apply(
        &native.renderer,
        crate::GameType::PAL3,
        15
    ));
    assert!(native.renderer.is_game_over());
    native.recorder.mouse_clicked_buttons.borrow_mut()[0] = true;
    native
        .renderer
        .render_status(native.ui.clone(), 4.0, native.game.clone(), 0xffffff);
    assert!(native.renderer.is_game_over());
    assert!(!native.renderer.is_menu_open());
    assert!(
        native
            .recorder
            .calls
            .borrow()
            .iter()
            .any(|call| matches!(call,
        UiCall::FillRect { r, g, b, a, .. }
            if [*r, *g, *b, *a] == [1., 1., 1., 0.8]))
    );
    native.recorder.calls.borrow_mut().clear();
    native
        .renderer
        .render_status(native.ui.clone(), 0.5, native.game.clone(), 0xffffff);
    assert!(native.renderer.is_game_over());
    assert!(native.recorder.calls.borrow().iter().any(|call| matches!(
        call,
        UiCall::FillRect { r, g, b, a, .. }
            if [*r, *g, *b, *a] == [243. / 255., 245. / 255., 253. / 255., 229. / 255.]
    )));
    native.recorder.mouse_clicked_buttons.borrow_mut()[0] = false;
    native
        .renderer
        .render_status(native.ui.clone(), 0., native.game.clone(), 0xffffff);
    assert!(native.renderer.is_game_over());
    native.recorder.mouse_clicked_buttons.borrow_mut()[1] = true;
    native
        .renderer
        .render_status(native.ui.clone(), 0., native.game.clone(), 0xffffff);
    assert!(!native.renderer.is_game_over());
    assert!(!native.renderer.is_menu_open());
    assert!(
        native
            .game
            .inner::<Pal3MenuState>()
            .take_requested_return_to_menu()
    );
}

#[test]
fn switch_rs_pal3a_game_over_centers_native_height() {
    use crate::scripting::sce::commands::SceCommandSwitchRs;
    let data = Rc::new(menu_data().with_game_for_test(crate::GameType::PAL3A));
    let native = StatusHarness::new(Some(data), &[]);
    native.recorder.set_display_size(800, 800);
    assert!(SceCommandSwitchRs::apply(
        &native.renderer,
        crate::GameType::PAL3A,
        15
    ));
    native
        .renderer
        .render_status(native.ui.clone(), 1., native.game.clone(), 0xffffff);
    assert!(
        native
            .recorder
            .calls
            .borrow()
            .iter()
            .any(|call| matches!(call,
        UiCall::TintedImageRect { texture_com_id, rect, color, .. }
            if *texture_com_id == sprite_id("/basedata/basedata/ui/GameOver/di.tga")
                && *rect == [272., 100., 528., 700.]
                && *color == [243. / 255., 245. / 255., 253. / 255., 0.2]))
    );
    native.recorder.mouse_clicked_buttons.borrow_mut()[0] = true;
    native
        .renderer
        .render_status(native.ui.clone(), 3.5, native.game.clone(), 0xffffff);
    assert!(native.renderer.is_game_over());
    native
        .renderer
        .render_status(native.ui.clone(), 0., native.game.clone(), 0xffffff);
    assert!(!native.renderer.is_game_over());
    assert!(!native.renderer.is_menu_open());
    assert!(
        native
            .game
            .inner::<Pal3MenuState>()
            .take_requested_return_to_menu()
    );
}

#[test]
fn switch_rs_pal3a_standalone_handbook_uses_native_art_without_toolbar_tab() {
    use crate::scripting::sce::commands::SceCommandSwitchRs;
    let data = Rc::new(menu_data().with_game_for_test(crate::GameType::PAL3A));
    let native = StatusHarness::new(Some(data), &[]);
    native.recorder.set_display_size(800, 600);
    assert!(!native.game.menu_page_available(6));
    assert!(SceCommandSwitchRs::apply(
        &native.renderer,
        crate::GameType::PAL3A,
        17
    ));
    native.frame(0., 0., false, 0);
    native.frame(0., 0., false, 16);
    assert!(
        native
            .recorder
            .calls
            .borrow()
            .iter()
            .any(|call| matches!(call,
        UiCall::ImageRect { texture_com_id, .. }
            if *texture_com_id == sprite_id("UI/Menu/background.tga")))
    );
    assert!(
        !native
            .recorder
            .calls
            .borrow()
            .iter()
            .any(|call| matches!(call,
        UiCall::ImageRect { texture_com_id, .. }
            if *texture_com_id == sprite_id("UI/SubGame/JusticeBook/Gods1.tga")))
    );
    assert!(
        native
            .recorder
            .calls
            .borrow()
            .iter()
            .any(|call| matches!(call,
        UiCall::ImageRect { texture_com_id, .. }
            if *texture_com_id == sprite_id("UI/Menu/Sub_Exit0.tga")))
    );
    assert!(
        !native
            .recorder
            .calls
            .borrow()
            .iter()
            .any(|call| matches!(call,
        UiCall::ImageRect { texture_com_id, .. }
            if *texture_com_id == sprite_id(&format!("{TOOLBAR}StpBarL.tga"))))
    );
    assert!(!native.game.menu_page_available(6));

    // The old status toolbar cannot switch the standalone book to Inventory.
    native.frame(185., 570., true, 32);
    native.frame(185., 570., false, 48);
    let host = native.game.inner::<Pal3MenuState>();
    assert!(host.take_menu_sounds().is_empty());
    native.frame(576., 298., true, 49);
    native.frame(576., 298., false, 50);
    assert_eq!(host.take_menu_sounds(), ["wa016"]);
    assert!(
        native
            .recorder
            .calls
            .borrow()
            .iter()
            .any(|call| matches!(call,
        UiCall::ImageRect { texture_com_id, .. }
            if *texture_com_id == sprite_id("UI/SubGame/JusticeBook/Gods1.tga")))
    );

    native.frame(735., 542., true, 64);
    native.frame(753., 542., false, 80);
    assert!(
        native.renderer.is_menu_open(),
        "release without capture must not close"
    );
    native.frame(753., 542., true, 96);
    native.frame(753., 542., false, 112);
    assert!(
        !native.renderer.is_menu_open(),
        "book exit returns to adventure"
    );
    native.frame(0., 0., false, 128);
    native.renderer.set_menu_open(true);
    native.frame(0., 0., false, 144);
    native.frame(0., 0., false, 160);
    assert!(
        native
            .recorder
            .calls
            .borrow()
            .iter()
            .any(|call| matches!(call,
        UiCall::ImageRect { texture_com_id, .. }
            if *texture_com_id == sprite_id(&format!("{TOOLBAR}StpBarL.tga"))))
    );
}

#[test]
fn pal3a_switch_rs_handbook_reentry_starts_at_the_first_category() {
    use crate::scripting::sce::commands::SceCommandSwitchRs;
    let data = Rc::new(menu_data().with_game_for_test(crate::GameType::PAL3A));
    let native = StatusHarness::new(Some(data), &[]);
    native.recorder.set_display_size(800, 600);
    assert!(SceCommandSwitchRs::apply(
        &native.renderer,
        crate::GameType::PAL3A,
        17
    ));
    native.frame(0., 0., false, 0);
    native.frame(715., 145., true, 16);
    native.frame(715., 145., false, 32);
    native.frame(0., 0., false, 48);
    assert!(
        native
            .recorder
            .calls
            .borrow()
            .iter()
            .any(|call| matches!(call,
        UiCall::ImageRect { texture_com_id, .. }
            if *texture_com_id == sprite_id("UI/SubGame/JusticeBook/Immortal1.tga")))
    );
    assert!(SceCommandSwitchRs::apply(
        &native.renderer,
        crate::GameType::PAL3A,
        17
    ));
    native.frame(0., 0., false, 56);
    assert!(
        native
            .recorder
            .calls
            .borrow()
            .iter()
            .any(|call| matches!(call,
        UiCall::ImageRect { texture_com_id, .. }
            if *texture_com_id == sprite_id("UI/SubGame/JusticeBook/Immortal1.tga")))
    );
    assert!(SceCommandSwitchRs::apply(
        &native.renderer,
        crate::GameType::PAL3A,
        0
    ));
    assert!(SceCommandSwitchRs::apply(
        &native.renderer,
        crate::GameType::PAL3A,
        17
    ));
    native.frame(0., 0., false, 64);
    native.frame(0., 0., false, 80);
    assert!(
        !native
            .recorder
            .calls
            .borrow()
            .iter()
            .any(|call| matches!(call,
        UiCall::ImageRect { texture_com_id, .. }
            if *texture_com_id == sprite_id("UI/SubGame/JusticeBook/Gods1.tga")))
    );
    native.frame(576., 298., true, 96);
    native.frame(576., 298., false, 112);
    assert!(
        native
            .recorder
            .calls
            .borrow()
            .iter()
            .any(|call| matches!(call,
        UiCall::ImageRect { texture_com_id, .. }
            if *texture_com_id == sprite_id("UI/SubGame/JusticeBook/Gods1.tga")))
    );
}

#[test]
fn pal3a_handbook_renders_unlocked_gdb_record() {
    use crate::scripting::sce::commands::SceCommandSwitchRs;
    use fileformats::pal3::gdb::{MagicDefinition, RoleDefinition};
    let data = Rc::new(
        crate::openpal3::loaders::stats::test_data_with_combat_for_game(
            crate::GameType::PAL3A,
            &[RoleDefinition {
                id: 701,
                kind: 4,
                name: "God".into(),
                description: "record".into(),
                attributes: [42, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
                spells: [100, 0, 0, 0],
                ..Default::default()
            }],
            &[MagicDefinition {
                id: 100,
                name: "Spell".into(),
                ..Default::default()
            }],
            &[],
        ),
    );
    let native = StatusHarness::new(Some(data), &[]);
    native.recorder.set_display_size(800, 600);
    native.state.borrow_mut().unlock_handbook(701);
    assert!(SceCommandSwitchRs::apply(
        &native.renderer,
        crate::GameType::PAL3A,
        17
    ));
    native.frame(0., 0., false, 0);
    native.frame(0., 0., false, 16);
    assert!(
        !native
            .recorder
            .calls
            .borrow()
            .iter()
            .any(|call| matches!(call,
        UiCall::TextAt { s, .. } if s == "God"))
    );
    native.frame(576., 298., true, 32);
    native.frame(576., 298., false, 48);
    assert!(
        native
            .recorder
            .calls
            .borrow()
            .iter()
            .any(|call| matches!(call, UiCall::TextAt { s, .. } if s == "God"))
    );
    assert!(
        native
            .recorder
            .calls
            .borrow()
            .iter()
            .any(|call| matches!(call, UiCall::TextAt { s, .. } if s == "record"))
    );
    assert!(
        native
            .recorder
            .calls
            .borrow()
            .iter()
            .any(|call| matches!(call, UiCall::TextAt { s, .. } if s == "精 42"))
    );
    assert!(
        native
            .recorder
            .calls
            .borrow()
            .iter()
            .any(|call| matches!(call, UiCall::TextAt { s, .. } if s == "Spell"))
    );

    let host = native.game.inner::<Pal3MenuState>();
    assert_eq!(host.take_menu_sounds(), ["wa016"]);
    native.frame(695., 380., true, 64);
    native.frame(695., 380., false, 80);
    assert_eq!(host.take_menu_sounds(), ["wa016"]);
    native.frame(0., 0., false, 96);
    assert!(
        native
            .recorder
            .calls
            .borrow()
            .iter()
            .any(|call| matches!(call,
        UiCall::ImageRect { texture_com_id, .. }
            if *texture_com_id == sprite_id("UI/SubGame/JusticeBook/Immortal1.tga")))
    );
    native.frame(75., 380., true, 112);
    native.frame(75., 380., false, 128);
    assert_eq!(host.take_menu_sounds(), ["wa016"]);
    native.frame(0., 0., false, 144);
    assert!(
        native
            .recorder
            .calls
            .borrow()
            .iter()
            .any(|call| matches!(call,
        UiCall::TextAt { s, .. } if s == "God"))
    );
}

#[test]
fn pal3_handbook_renders_unlocked_gdb_record() {
    use fileformats::pal3::gdb::RoleDefinition;
    let data = Rc::new(
        crate::openpal3::loaders::stats::test_data_with_combat_for_game(
            crate::GameType::PAL3,
            &[RoleDefinition {
                id: 701,
                kind: 1,
                name: "Human".into(),
                description: "record".into(),
                ..Default::default()
            }],
            &[],
            &[],
        ),
    );
    let native = StatusHarness::new(Some(data), &[]);
    native.recorder.set_display_size(800, 600);
    native.state.borrow_mut().unlock_handbook(701);
    let atlas = ComRc::<IPal3UiAtlas>::from_object(TestAtlas);
    let c = Canvas::fitted(&native.ui, Some(&atlas)).unwrap();
    let mut menu = Menu {
        tab: 6,
        book_category: 4,
        ..Menu::default()
    };
    menu.paint(
        &c,
        &native.game,
        Pointer {
            x: 0.,
            y: 0.,
            press: false,
            release: false,
            down: false,
        },
    );
    assert!(
        native
            .recorder
            .calls
            .borrow()
            .iter()
            .any(|call| matches!(call, UiCall::TextAt { s, .. } if s == "Human"))
    );
}

#[test]
fn pal3_sword_skill_click_requests_world_map_only_when_allowed() {
    let native = StatusHarness::new(Some(Rc::new(menu_data())), &[]);
    native.recorder.set_display_size(800, 600);
    native.state.borrow_mut().set_menu_features(
        crate::openpal3::states::persistent_state::MenuFeatures {
            sword: true,
            handbook: false,
        },
    );
    let atlas = ComRc::<IPal3UiAtlas>::from_object(TestAtlas);
    let c = Canvas::fitted(&native.ui, Some(&atlas)).unwrap();
    let mut menu = Menu {
        tab: 5,
        ..Menu::default()
    };
    let host = native.game.inner::<Pal3MenuState>();
    let click = |menu: &mut Menu| {
        native.recorder.calls.borrow_mut().clear();
        for (press, release, down) in [(true, false, true), (false, true, false)] {
            menu.paint(
                &c,
                &native.game,
                Pointer {
                    x: 560.,
                    y: 75.,
                    press,
                    release,
                    down,
                },
            );
        }
    };
    let art = |name: &str| {
        native.recorder.calls.borrow().iter().any(|call| {
            matches!(call,
        UiCall::ImageRect { texture_com_id, .. } if *texture_com_id == sprite_id(name))
        })
    };
    click(&mut menu);
    assert!(!host.take_sword_flight_request());
    assert!(host.take_menu_sounds().is_empty());
    native.state.borrow_mut().set_sword_skill(true);
    native
        .state
        .borrow_mut()
        .set_scene_name("Q14".into(), "".into());
    click(&mut menu);
    assert!(art("ui/GameMainUI/Sword/SwordFrame.tga"));
    assert!(
        native
            .recorder
            .calls
            .borrow()
            .iter()
            .any(|call| matches!(call,
        UiCall::TextAt { s, .. } if s == "不可使用"))
    );
    assert!(!host.take_sword_flight_request());
    assert_eq!(host.take_menu_sounds(), ["wa002"]);
    host.set_earth_pearl_context(2, "Q14", false);
    click(&mut menu);
    assert!(!host.take_sword_flight_request());
    assert!(
        native
            .recorder
            .calls
            .borrow()
            .iter()
            .any(|call| matches!(call,
        UiCall::TextAt { s, .. } if s == "迷宫中不可使用"))
    );
    assert_eq!(host.take_menu_sounds(), ["wa002"]);
    native
        .state
        .borrow_mut()
        .set_scene_name("M22".into(), "".into());
    host.set_earth_pearl_context(1, "M22", false);
    click(&mut menu);
    assert!(host.take_sword_flight_request());
    assert!(!host.take_sword_flight_request());
    assert_eq!(host.take_menu_sounds(), ["wa001"]);
    assert!(art("ui/GameMainUI/Sword/SwordFrame.tga"));
    menu.paint(
        &c,
        &native.game,
        Pointer {
            x: 560.,
            y: 75.,
            press: false,
            release: false,
            down: false,
        },
    );
    assert!(!host.take_sword_flight_request());
    assert!(host.take_menu_sounds().is_empty());
}

#[test]
fn pal3a_sword_skill_never_requests_world_map() {
    let data = Rc::new(menu_data().with_game_for_test(crate::GameType::PAL3A));
    let native = StatusHarness::new(Some(data), &[]);
    native.state.borrow_mut().set_sword_skill(true);
    assert!(!native.game.sword_skill_click());
    let host = native.game.inner::<Pal3MenuState>();
    assert!(!host.take_sword_flight_request());
    assert!(host.take_menu_sounds().is_empty());
}

#[test]
fn pal3_sword_native_flags_and_positive_lunar_mode() {
    let native = StatusHarness::new(Some(Rc::new(menu_data())), &[]);
    native.recorder.set_display_size(800, 600);
    let atlas = ComRc::<IPal3UiAtlas>::from_object(TestAtlas);
    let c = Canvas::fitted(&native.ui, Some(&atlas)).unwrap();
    let mut menu = Menu {
        tab: 5,
        ..Menu::default()
    };
    let art = |name: &str, rect: [f32; 4]| {
        native.recorder.calls.borrow().iter().any(|call| {
            matches!(call,
        UiCall::ImageRect { texture_com_id, x0, y0, x1, y1, .. }
        if *texture_com_id == sprite_id(name) && [*x0, *y0, *x1, *y1] == rect)
        })
    };
    let frame = |menu: &mut Menu, press, release, down| {
        menu.paint(
            &c,
            &native.game,
            Pointer {
                x: 350.,
                y: 480.,
                press,
                release,
                down,
            },
        )
    };
    assert_eq!(menu.sword_element, 3);
    assert!(menu.sword_positive);
    frame(&mut menu, false, false, false);
    assert!(art(
        "ui/GameMainUI/Sword/EquipFlag.tga",
        [162., 76., 282., 107.]
    ));
    assert!(art(
        "ui/GameMainUI/Sword/PurgeFlag.tga",
        [502., 76., 622., 107.]
    ));
    assert!(art(
        "ui/GameMainUI/Sword/Lunar1.tga",
        [291., 466., 491., 526.]
    ));
    frame(&mut menu, true, false, true);
    frame(&mut menu, false, true, false);
    assert!(!menu.sword_positive);
    native.recorder.calls.borrow_mut().clear();
    frame(&mut menu, false, false, false);
    assert!(art(
        "ui/GameMainUI/Sword/Positive1.tga",
        [291., 466., 491., 526.]
    ));
    native.state.borrow_mut().record_sword_cultivation(0, true);
    native.recorder.calls.borrow_mut().clear();
    frame(&mut menu, false, false, false);
    assert!(!native.recorder.calls.borrow().iter().any(|call| matches!(call,
        UiCall::ImageRect { texture_com_id, .. } if *texture_com_id == sprite_id("ui/GameMainUI/Sword/WuLingBtn/shui_Positive0.tga"))));
    native.state.borrow_mut().confirm_sword_cultivation(0);
    native.recorder.calls.borrow_mut().clear();
    frame(&mut menu, false, false, false);
    assert!(native.recorder.calls.borrow().iter().any(|call| matches!(call,
        UiCall::ImageRect { texture_com_id, .. } if *texture_com_id == sprite_id("ui/GameMainUI/Sword/WuLingBtn/shui_perfect.tga"))));
}

#[test]
fn pal3_sword_purification_native_side_gate_and_item_outcome() {
    let data = Rc::new(menu_data_with_items(&[
        (6408, "Longjingshi", 1),
        (6603, "Zhenyaojian", 11),
    ]));
    let native = StatusHarness::new(Some(data.clone()), &[6408]);
    native.recorder.set_display_size(800, 600);
    let atlas = ComRc::<IPal3UiAtlas>::from_object(TestAtlas);
    let c = Canvas::fitted(&native.ui, Some(&atlas)).unwrap();
    let mut menu = Menu {
        tab: 5,
        ..Menu::default()
    };
    assert!(!native.game.sword_purify_start(0, true));
    native
        .state
        .borrow_mut()
        .stats_mut()
        .set_jingtian_weapon(6603, &data);
    assert!(native.game.sword_purify_start(0, true));
    assert!(!native.game.sword_purify_start(0, true));
    assert_eq!(native.game.sword_purify_result(0, true, -1), -1);
    assert_eq!(native.game.sword_purify_result(1, true, 0), -1);
    assert_eq!(native.state.borrow().inventory().quantity(6408), 3);
    assert_eq!(native.game.sword_purify_result(0, true, 0), 0);
    assert_eq!(native.state.borrow().inventory().quantity(6408), 2);
    assert!(native.game.sword_cultivation(0, 1));
    assert!(!native.game.sword_purify_start(0, true));
    assert!(native.game.sword_purify_start(0, false));
    assert_eq!(native.game.sword_purify_result(0, false, 1), 1);
    assert_eq!(native.state.borrow().inventory().quantity(6408), 2);
    assert!(!native.game.sword_cultivation(0, 2));
    assert!(native.game.sword_purify_active());
    native.game.sword_purify_cancel();
    assert!(native.game.sword_purify_start(0, false));
    native.game.sword_purify_cancel();
    assert!(!native.game.sword_purify_active());

    for (press, release, down) in [(true, false, true), (false, true, false)] {
        menu.paint(
            &c,
            &native.game,
            Pointer {
                x: 710.,
                y: 160.,
                press,
                release,
                down,
            },
        );
    }
    assert!(!native.game.sword_purify_active());
    for (press, release, down) in [(true, false, true), (false, true, false)] {
        menu.paint(
            &c,
            &native.game,
            Pointer {
                x: 750.,
                y: 240.,
                press,
                release,
                down,
            },
        );
    }
    assert!(menu.sword_purifying);
    assert_eq!(menu.sword_element, 1);
    assert!(native.game.sword_purify_active());
    native.recorder.calls.borrow_mut().clear();
    menu.paint(
        &c,
        &native.game,
        Pointer {
            x: 0.,
            y: 0.,
            press: false,
            release: false,
            down: false,
        },
    );
    assert!(!native.recorder.calls.borrow().iter().any(|call| matches!(call,
        UiCall::ImageRect { texture_com_id, .. } if *texture_com_id == sprite_id("ui/GameMainUI/Sword/PurgeFlag.tga"))));
    assert_eq!(native.game.sword_purify_result(1, true, 0), 0);
    menu.paint(
        &c,
        &native.game,
        Pointer {
            x: 0.,
            y: 0.,
            press: false,
            release: false,
            down: false,
        },
    );
    assert!(!menu.sword_purifying);
}

#[test]
fn pal3_sword_stock_native_categories_cost_cap_and_cancel_restoration() {
    use fileformats::pal3::gdb::ItemDefinition;
    let data = Rc::new(crate::openpal3::loaders::stats::test_data_with_items(&[
        ItemDefinition {
            id: 6408,
            category: 1,
            ..Default::default()
        },
        ItemDefinition {
            id: 7000,
            name: "Stock".into(),
            category: 7,
            sword_cost: 100,
            ..Default::default()
        },
        ItemDefinition {
            id: 7001,
            name: "Cost".into(),
            category: 7,
            sword_cost: 1,
            ..Default::default()
        },
        ItemDefinition {
            id: 7002,
            name: "No cost".into(),
            category: 7,
            ..Default::default()
        },
    ]));
    let native = StatusHarness::new(Some(data.clone()), &[6408, 7000, 7001, 7002]);
    native
        .state
        .borrow_mut()
        .stats_mut()
        .set_jingtian_weapon(6603, &data);
    assert!(native.game.sword_purify_start(0, true));
    assert_eq!(native.game.sword_stock_count(0), 3);
    assert_eq!(native.game.sword_stock_item(0, 0), 7000);
    assert!(!native.game.sword_stock_add(7002));
    assert!(native.game.sword_stock_add(7000));
    assert!(native.game.sword_stock_add(7000));
    assert!(native.game.sword_stock_add(7000));
    assert_eq!(native.game.sword_stock_total(), 300);
    assert!(!native.game.sword_stock_add(7001));
    assert!(native.game.sword_stock_remove(7000));
    assert_eq!(native.game.sword_stock_total(), 200);
    assert_eq!(native.state.borrow().inventory().quantity(7000), 1);
    assert!(native.game.sword_purify_confirm());
    assert_eq!(native.state.borrow().sword_cultivation_count(), 1);
    native.game.sword_purify_cancel();
    assert_eq!(native.state.borrow().inventory().quantity(7000), 3);
    assert_eq!(native.game.sword_stock_total(), 0);
}

#[test]
fn pal3_sword_stock_confirmation_produces_native_outcome() {
    use fileformats::pal3::gdb::ItemDefinition;
    let data = Rc::new(crate::openpal3::loaders::stats::test_data_with_items(&[
        ItemDefinition {
            id: 6408,
            category: 1,
            ..Default::default()
        },
        ItemDefinition {
            id: 7000,
            name: "Stock".into(),
            category: 7,
            sword_cost: 100,
            ..Default::default()
        },
    ]));
    let native = StatusHarness::new(Some(data.clone()), &[6408, 7000]);
    native
        .state
        .borrow_mut()
        .stats_mut()
        .set_jingtian_weapon(6603, &data);
    native.recorder.set_display_size(800, 600);
    let atlas = ComRc::<IPal3UiAtlas>::from_object(TestAtlas);
    let c = Canvas::fitted(&native.ui, Some(&atlas)).unwrap();
    let mut menu = Menu {
        tab: 5,
        sword_element: 0,
        ..Menu::default()
    };
    let click = |menu: &mut Menu, x, y| {
        for (press, release, down) in [(true, false, true), (false, true, false)] {
            menu.paint(
                &c,
                &native.game,
                Pointer {
                    x,
                    y,
                    press,
                    release,
                    down,
                },
            );
        }
    };
    assert!(native.game.sword_purify_start(0, true));
    menu.sword_purifying = true;
    assert!(native.game.sword_stock_add(7000));
    click(&mut menu, 230., 510.);
    assert!(menu.sword_confirmation);
    let host = native.game.inner::<Pal3MenuState>();
    assert_eq!(host.take_menu_sounds(), ["wa003"]);
    native.recorder.calls.borrow_mut().clear();
    menu.paint(
        &c,
        &native.game,
        Pointer {
            x: 0.,
            y: 0.,
            press: false,
            release: false,
            down: false,
        },
    );
    assert!(
        native
            .recorder
            .calls
            .borrow()
            .iter()
            .any(|call| matches!(call,
        UiCall::TextAt { s, .. }
            if s == "      属性   水\n同步率 10\n      攻     60\n      武器技 残影剑"))
    );
    assert!(host.take_menu_sounds().is_empty());
    click(&mut menu, 450., 285.);
    assert!(!menu.sword_confirmation);
    assert!(native.game.sword_purify_active());
    assert_eq!(native.state.borrow().inventory().quantity(6408), 3);
    click(&mut menu, 230., 510.);
    click(&mut menu, 280., 285.);
    assert!(!native.game.sword_purify_active());
    assert!(native.game.sword_cultivation(0, 1));
    assert_eq!(native.state.borrow().inventory().quantity(6408), 2);
    assert_eq!(native.state.borrow().inventory().quantity(7000), 2);
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH and PAL3A_ASSET_PATH"]
fn shipped_pal3_family_game_over_artwork_exists() {
    use mini_fs::StoreExt;
    for var in ["PAL3_ASSET_PATH", "PAL3A_ASSET_PATH"] {
        let vfs = packfs::init_virtual_fs(std::env::var(var).unwrap(), None);
        assert!(
            vfs.open("/basedata/basedata/ui/GameOver/di.tga").is_ok(),
            "{var}"
        );
    }
}

#[test]
fn status_sidebar_is_passive_and_only_shows_the_first_four_present_roles() {
    for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
        let native = StatusHarness::new(Some(Rc::new(menu_data().with_game_for_test(game))), &[]);
        native.recorder.set_display_size(800, 600);
        let atlas = ComRc::<IPal3UiAtlas>::from_object(TestAtlas);
        let c = Canvas::fitted(&native.ui, Some(&atlas)).unwrap();
        let mut menu = Menu::default();
        menu.on_open(&native.game);
        let host = native.game.inner::<Pal3MenuState>();
        let role = menu.role;
        let portraits = |role: i32| {
            let id = sprite_id(&format!("ui/GameMainUI/State/Portrait{role}.tga"));
            native
                .recorder
                .calls
                .borrow()
                .iter()
                .find_map(|call| match call {
                    UiCall::ImageRect {
                        texture_com_id, x0, ..
                    } if *texture_com_id == id => Some(*x0),
                    _ => None,
                })
        };
        for member in 0..5 {
            native
                .state
                .borrow_mut()
                .party_mut()
                .set_in_team(member, true);
        }
        host.take_menu_sounds();
        for (x, y) in [(730., 200.), (650., 530.)] {
            for (down, press, release) in [(true, true, false), (false, false, true)] {
                native.recorder.calls.borrow_mut().clear();
                menu.paint(
                    &c,
                    &native.game,
                    Pointer {
                        x,
                        y,
                        down,
                        press,
                        release,
                    },
                );
                assert!(portraits(3).is_some());
                assert!(portraits(4).is_none());
            }
        }
        assert_eq!((menu.role, menu.party_page), (role, 0));
        assert!(host.take_menu_sounds().is_empty());

        native.state.borrow_mut().party_mut().set_in_team(1, false);
        native.recorder.calls.borrow_mut().clear();
        menu.paint(
            &c,
            &native.game,
            Pointer {
                x: 0.,
                y: 0.,
                down: false,
                press: false,
                release: false,
            },
        );
        assert!(portraits(1).is_none());
        assert!(portraits(4).is_some_and(|x| (444. ..592.).contains(&x)));
    }
}

#[test]
#[ignore = "requires PAL3A_ASSET_PATH"]
fn shipped_pal3a_q02_opens_the_standalone_handbook_with_native_artwork() {
    use crate::openpal3::loaders::sce_loader::sce_load_from_file;
    use common::store_ext::StoreExt2;
    let vfs = packfs::init_virtual_fs(std::env::var("PAL3A_ASSET_PATH").unwrap(), None);
    let sce = sce_load_from_file(&vfs, "/scene/sce/Sce/q02.sce");
    let interaction = &sce.procs[&4064].inst;
    // The negative response jumps over SwitchRS; both paths reenable role input.
    assert_eq!(
        &interaction[91..],
        &[
            12, 0, 0, 0, 115, 0, 0, 0, 102, 0, 0, 0, 17, 0, 0, 0, 3, 0, 0, 0, 115, 0, 0, 0, 27, 0,
            0, 0, 1, 0, 0, 0,
        ]
    );

    let bytes = vfs
        .read_to_end(crate::openpal3::ui_atlas::Pal3UiAtlas::manifest_path(
            crate::openpal3::ui_atlas::AtlasManifest::Plug,
        ))
        .unwrap();
    let manifest = crate::openpal3::loaders::pos::parse(&bytes);
    for path in [
        "UI/Menu/background.tga",
        "UI/SubGame/JusticeBook/Gods0.tga",
        "UI/SubGame/JusticeBook/UnUp.tga",
        "UI/SubGame/JusticeBook/UnDw.tga",
    ] {
        assert!(manifest.get(path).is_some(), "{path}");
    }
    let positions = vfs.read_to_end("/basedata/basedata/ui/UIPos.pos").unwrap();
    let plug = String::from_utf8_lossy(&bytes);
    for state in 0..=2 {
        let path = format!("UI/Menu/Sub_Exit{state}.tga");
        let sprite = manifest.get(&path).unwrap();
        assert_eq!((sprite.w, sprite.h), (56, 62));
        let native_path = path.replace('/', "\\");
        let hash: u32 = plug
            .lines()
            .skip_while(|line| !line.trim().eq_ignore_ascii_case(&native_path))
            .nth(1)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let mut record = hash.to_le_bytes().to_vec();
        record.extend_from_slice(&745i32.to_le_bytes());
        record.extend_from_slice(&539i32.to_le_bytes());
        assert!(positions[4..].chunks_exact(12).any(|entry| entry == record));
    }
}

#[test]
#[ignore = "requires PAL3A_ASSET_PATH"]
fn shipped_pal3a_outside_menu_ui_sprites_and_positions() {
    use common::store_ext::StoreExt2;

    let vfs = packfs::init_virtual_fs(std::env::var("PAL3A_ASSET_PATH").unwrap(), None);
    let bytes = vfs
        .read_to_end(crate::openpal3::ui_atlas::Pal3UiAtlas::manifest_path(
            crate::openpal3::ui_atlas::AtlasManifest::Plug,
        ))
        .unwrap();
    let manifest = crate::openpal3::loaders::pos::parse(&bytes);
    let positions = vfs.read_to_end("/basedata/basedata/ui/UIPos.pos").unwrap();
    let plug = String::from_utf8_lossy(&bytes);

    let pos_for = |path: &str| -> Option<(i32, i32)> {
        let native_path = path.replace('/', "\\");
        let hash: u32 = plug
            .lines()
            .skip_while(|line| !line.trim().eq_ignore_ascii_case(&native_path))
            .nth(1)?
            .trim()
            .parse()
            .ok()?;
        positions[4..].chunks_exact(12).find_map(|entry| {
            let h = u32::from_le_bytes(entry[0..4].try_into().unwrap());
            (h == hash).then(|| {
                (
                    i32::from_le_bytes(entry[4..8].try_into().unwrap()),
                    i32::from_le_bytes(entry[8..12].try_into().unwrap()),
                )
            })
        })
    };

    for (path, expected_size, expected_pos) in [
        ("UI/Menu/JDHY/wz_jdhy.tga", (188, 47), Some((522, 7))),
        ("UI/Menu/QCYM/wz_qcym.tga", (188, 47), Some((522, 7))),
        ("UI/Menu/QCYM/dt.tga", (104, 77), None),
        ("UI/Menu/QCYM/smk.tga", (457, 59), None),
        ("UI/Menu/QCYM/A0.tga", (104, 77), None),
        ("UI/Menu/QCYM/E5.tga", (104, 78), None),
        ("UI/GameMainUI/System/1zc.tga", (64, 64), Some((35, 75))),
        ("UI/GameMainUI/System/1dk.tga", (64, 64), Some((35, 75))),
        ("UI/GameMainUI/System/5zc.tga", (64, 64), Some((35, 75))),
        ("UI/GameMainUI/System/5dk.tga", (64, 64), Some((35, 75))),
        ("UI/GameMainUI/System/jt.tga", (47, 64), None),
        ("UI/GameMainUI/System/jtdk.tga", (47, 64), None),
    ] {
        let sprite = manifest
            .get(path)
            .unwrap_or_else(|| panic!("missing {path}"));
        assert_eq!((sprite.w, sprite.h), expected_size, "{path}");
        assert_eq!(pos_for(path), expected_pos, "{path}");
    }
    for row in ['A', 'B', 'C', 'D', 'E'] {
        for col in 0..6 {
            let path = format!("UI/Menu/QCYM/{row}{col}.tga");
            assert!(manifest.get(&path).is_some(), "missing {path}");
        }
    }
    let positions_map = crate::openpal3::loaders::pos::parse_positions(&bytes, &positions);
    assert_eq!(
        positions_map.get("ui/menu/jdhy/wz_jdhy.tga"),
        Some(&(522, 7))
    );
    assert_eq!(
        positions_map.get("ui/menu/qcym/wz_qcym.tga"),
        Some(&(522, 7))
    );
    assert_eq!(
        positions_map.get("ui/gamemainui/communal/timemoney.tga"),
        Some(&(597, 0))
    );
    assert_eq!(
        positions_map.get("ui/menu/sub_exit0.tga"),
        Some(&(745, 539))
    );
    let loading3 = vfs
        .read_to_end("/basedata/basedata/ui/Loading/loading_3.tga")
        .unwrap();
    let img = image::load_from_memory_with_format(&loading3, image::ImageFormat::Tga).unwrap();
    assert_eq!(image::GenericImageView::dimensions(&img), (128, 128));
    let snapshot = crate::openpal3::movie_gallery::Pal3MovieGallery::snapshot_for_game(
        crate::GameType::PAL3A,
        &vfs,
    );
    assert_eq!(snapshot.title(0), "片头动画");
    assert_eq!(snapshot.title(29), "制作群");
}

#[test]
fn pal3a_native_tabs_exclude_pal3_sword_and_handbook() {
    let data = Rc::new(
        menu_data_with_items(&[(7000, "PAL3A cloth", 7)])
            .with_game_for_test(crate::GameType::PAL3A),
    );
    let native = StatusHarness::new(Some(data), &[7000]);
    assert!(native.game.available());
    assert!(native.game.is_pal3a());
    assert!(native.game.menu_page_available(0));
    assert!(native.game.menu_page_available(1));
    assert!(native.game.menu_page_available(2));
    for page in 3..=5 {
        assert!(native.game.menu_page_available(page));
    }
    assert!(!native.game.menu_page_available(6));
    assert!(native.game.menu_page_available(7));
    native.recorder.set_display_size(800, 600);
    native.renderer.set_menu_open(true);
    native.frame(0., 0., false, 0);
    for tab in 1..=2 {
        let x = 93. + f64::from(tab) * 88.;
        native.frame(x, 570., true, 200);
        native.frame(x, 570., false, 220);
    }
    assert!(native.game.inventory_count() > 0);
    assert_eq!(native.game.item_name(7000), "PAL3A cloth");
}

#[test]
fn menu_features_gate_only_pal3_sword_and_handbook() {
    use crate::openpal3::states::persistent_state::MenuFeatures;
    for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
        let data = Rc::new(menu_data().with_game_for_test(game));
        let native = StatusHarness::new(Some(data), &[]);
        let is_pal3 = game == crate::GameType::PAL3;
        assert_eq!(native.game.menu_page_available(5), !is_pal3);
        assert!(!native.game.menu_page_available(6));
        native.state.borrow_mut().set_menu_features(MenuFeatures {
            sword: true,
            handbook: false,
        });
        assert!(native.game.menu_page_available(5));
        assert!(!native.game.menu_page_available(6));
        native.state.borrow_mut().set_menu_features(MenuFeatures {
            sword: false,
            handbook: true,
        });
        assert_eq!(native.game.menu_page_available(5), !is_pal3);
        assert_eq!(native.game.menu_page_available(6), is_pal3);
        assert!(native.game.menu_page_available(7));
        assert!(!native.game.sword_skill_enabled());
        native.state.borrow_mut().set_sword_skill(true);
        assert_eq!(native.game.sword_skill_enabled(), is_pal3);
    }
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH"]
fn shipped_pal3_disabled_sword_and_handbook_art_is_in_the_native_atlas() {
    use common::store_ext::StoreExt2;
    let vfs = packfs::init_virtual_fs(std::env::var("PAL3_ASSET_PATH").unwrap(), None);
    let bytes = vfs
        .read_to_end(crate::openpal3::ui_atlas::Pal3UiAtlas::manifest_path(
            crate::openpal3::ui_atlas::AtlasManifest::Tli,
        ))
        .unwrap();
    let manifest = crate::openpal3::loaders::tli::TliDict::parse(&bytes);
    for name in ["NoSword", "NoJusticeBook"] {
        assert!(
            manifest
                .get(&format!("ui/GameMainUI/Communal/StpCtl/{name}.tga"))
                .is_some(),
            "{name}"
        );
    }
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH"]
fn shipped_pal3_sword_skill_button_art_is_in_the_native_atlas() {
    use common::store_ext::StoreExt2;
    let vfs = packfs::init_virtual_fs(std::env::var("PAL3_ASSET_PATH").unwrap(), None);
    let bytes = vfs
        .read_to_end(crate::openpal3::ui_atlas::Pal3UiAtlas::manifest_path(
            crate::openpal3::ui_atlas::AtlasManifest::Tli,
        ))
        .unwrap();
    let manifest = crate::openpal3::loaders::tli::TliDict::parse(&bytes);
    let names: Vec<_> = manifest
        .iter()
        .filter(|(_, entry)| entry.name.to_ascii_lowercase().contains("yjfx"))
        .map(|(_, entry)| entry.name.clone())
        .collect();
    assert!(
        names
            .iter()
            .any(|name| name.to_ascii_lowercase().ends_with("yjfx0.tga")),
        "{names:?}"
    );
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH"]
fn shipped_pal3_sword_flags_and_mode_art_is_in_the_native_atlas() {
    use common::store_ext::StoreExt2;
    let vfs = packfs::init_virtual_fs(std::env::var("PAL3_ASSET_PATH").unwrap(), None);
    let bytes = vfs
        .read_to_end(crate::openpal3::ui_atlas::Pal3UiAtlas::manifest_path(
            crate::openpal3::ui_atlas::AtlasManifest::Tli,
        ))
        .unwrap();
    let manifest = crate::openpal3::loaders::tli::TliDict::parse(&bytes);
    for name in [
        "EquipFlag.tga",
        "PurgeFlag.tga",
        "Positive0.tga",
        "Lunar0.tga",
        "WuLingBtn/shui_perfect.tga",
    ] {
        let path = format!("ui/GameMainUI/Sword/{name}");
        assert!(manifest.get(&path).is_some(), "{path}");
    }
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH"]
fn shipped_pal3_sword_particles_render_in_native_region() {
    use radiance_scripting::services::{sprite::SpriteUploader, texture_cache::ImguiTextureCache};
    let data = Rc::new(menu_data_with_items(&[
        (6408, "Longjingshi", 1),
        (6603, "Zhenyaojian", 11),
    ]));
    let native = StatusHarness::new(Some(data.clone()), &[6408]);
    native
        .state
        .borrow_mut()
        .stats_mut()
        .set_jingtian_weapon(6603, &data);
    assert!(native.game.sword_purify_start(0, true));
    let assets = crate::openpal3::asset_manager::AssetManager::new_for_game(
        crate::openpal3::scene::alpha_test_factory(),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
        crate::GameType::PAL3,
    );
    let cache = ImguiTextureCache::new(crate::openpal3::scene::alpha_test_factory());
    native
        .game
        .inner::<Pal3MenuState>()
        .install_sword_visuals(&assets, SpriteUploader::new(&cache));
    native.recorder.set_display_size(800, 600);
    let atlas = ComRc::<IPal3UiAtlas>::from_object(TestAtlas);
    let c = Canvas::fitted(&native.ui, Some(&atlas)).unwrap();
    let mut menu = Menu {
        tab: 5,
        sword_element: 0,
        sword_purifying: true,
        ..Menu::default()
    };
    menu.paint(
        &c,
        &native.game,
        Pointer {
            x: 0.,
            y: 0.,
            press: false,
            release: false,
            down: false,
        },
    );
    assert!(
        native
            .recorder
            .calls
            .borrow()
            .iter()
            .any(|call| matches!(call,
        UiCall::TintedImageRect { rect, color, .. } if rect[0] >= 370. && rect[0] < 410.
            && rect[1] == 62. && rect[2] - rect[0] == 32. && color[0] >= 224. / 255.))
    );
}

#[test]
fn formation_mouse_and_keyboard_actions_work_in_both_titles() {
    for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
        let data = Rc::new(menu_data().with_game_for_test(game));
        let native = StatusHarness::new(Some(data), &[]);
        native.recorder.set_display_size(800, 600);
        let atlas = ComRc::<IPal3UiAtlas>::from_object(TestAtlas);
        let c = Canvas::fitted(&native.ui, Some(&atlas)).unwrap();
        let mut menu = Menu {
            tab: 4,
            notes: std::array::from_fn(|i| {
                TestSprites.load_sprite(&format!("/basedata/basedata/ui/flex/Note{i}.tga"))
            }),
            ..Menu::default()
        };
        let idle = Pointer {
            x: 0.,
            y: 0.,
            down: false,
            press: false,
            release: false,
        };
        let click = |menu: &mut Menu, x, y| {
            menu.paint(
                &c,
                &native.game,
                Pointer {
                    x,
                    y,
                    down: true,
                    press: true,
                    release: false,
                },
            );
            menu.paint(
                &c,
                &native.game,
                Pointer {
                    x,
                    y,
                    down: false,
                    press: false,
                    release: true,
                },
            );
            menu.paint(&c, &native.game, idle);
        };
        menu.on_open(&native.game);
        menu.paint(&c, &native.game, idle);
        assert_eq!(native.game.controlled_role(), 0);
        assert_eq!(native.game.formation_slot(0), 3);
        let (attack_x, attack_y) = if game == crate::GameType::PAL3A {
            (642., 86.)
        } else {
            (638., 84.)
        };
        let host = native.game.inner::<Pal3MenuState>();
        assert!(
            native
                .recorder
                .calls
                .borrow()
                .iter()
                .any(|call| matches!(call,
                    UiCall::ImageRect { texture_com_id, x0, y0, .. }
                    if *texture_com_id == sprite_id("ui/GameMainUI/Lineup/Lineup00.tga")
                        && (*x0, *y0) == (attack_x as f32, attack_y as f32)
                ))
        );
        click(&mut menu, attack_x + 10., attack_y + 5.);
        assert_eq!(host.take_menu_sounds(), ["wa004"]);
        click(&mut menu, attack_x + 84., attack_y + 53. + 124.);
        assert_eq!(host.take_menu_sounds(), ["wa001"]);
        assert!(host.lineup_strategy(1).unwrap().enabled);
        assert!(!host.lineup_strategy(0).unwrap().enabled);
        assert!(
            native
                .recorder
                .calls
                .borrow()
                .iter()
                .any(|call| matches!(call,
                    UiCall::ImageRect { texture_com_id, x0, y0, .. }
                    if *texture_com_id == sprite_id("ui/GameMainUI/Lineup/Lineup01.tga")
                        && (*x0, *y0) == (attack_x as f32, attack_y as f32 + 124.)
                ))
        );
        assert_eq!(native.game.formation_slot(0), 3);
        let (portrait_x, portrait_y) = if game == crate::GameType::PAL3A {
            (267., 275.)
        } else {
            (146., 35.)
        };
        click(&mut menu, portrait_x, portrait_y);
        assert_eq!(menu.role, 1);
        host.take_menu_sounds();
        click(&mut menu, 170., 505.);
        assert_eq!(native.game.controlled_role(), 0);
        assert!(matches!(
            menu.lineup_notice,
            Some(super::LineupNotice::Open { armed: false, .. })
        ));
        assert_eq!(host.take_menu_sounds(), ["wa003"]);
        host.set_earth_pearl_context(2, "M01", false);
        for time in [600, 601] {
            menu.tick(time, false);
            menu.keys.cancel = true;
            assert!(menu.paint(&c, &native.game, idle));
            assert!(matches!(
                menu.lineup_notice,
                Some(super::LineupNotice::Open { .. })
            ));
        }
        let calls = native.recorder.calls.borrow();
        assert!(calls.iter().any(|call| matches!(call,
            UiCall::ImageRect { texture_com_id, x0, y0, x1, y1, .. }
                if *texture_com_id == sprite_id("/basedata/basedata/ui/flex/Note0.tga")
                    && [*x0, *y0, *x1, *y1] == [300., 200., 332., 232.]
        )));
        assert!(calls.iter().any(|call| matches!(call,
            UiCall::TextAt { s, .. } if s == super::LINEUP_LEADER_NOTICE
        )));
        drop(calls);
        menu.keys.confirm = true;
        assert!(menu.paint(&c, &native.game, idle));
        assert!(matches!(
            menu.lineup_notice,
            Some(super::LineupNotice::Closing { .. })
        ));
        assert_eq!(native.game.controlled_role(), 0);
        click(&mut menu, 170., 505.);
        assert_eq!(native.game.controlled_role(), 0);
        assert!(host.take_menu_sounds().is_empty());
        menu.tick(1101, false);
        menu.paint(&c, &native.game, idle);
        click(&mut menu, 170., 505.);
        assert_eq!(native.game.controlled_role(), 1);
        assert_eq!(native.state.borrow().role_controlled(), 1);
        assert!(menu.feedback.is_empty());
        assert_eq!(host.take_menu_sounds(), ["wa001"]);
        menu.keys.right = true;
        menu.paint(&c, &native.game, idle);
        assert_eq!(native.game.formation_slot(1), 2);
        menu.keys.left = true;
        menu.paint(&c, &native.game, idle);
        assert_eq!(native.game.formation_slot(1), 1);
        menu.keys.down = true;
        menu.paint(&c, &native.game, idle);
        assert_eq!(menu.role, 2);
        host.set_earth_pearl_context(1, "Q01", false);
        menu.keys.confirm = true;
        menu.paint(&c, &native.game, idle);
        assert_eq!(native.game.controlled_role(), 1);
        assert!(menu.lineup_notice.is_some());
        assert_eq!(host.take_menu_sounds(), ["wa003"]);
        host.set_earth_pearl_context(2, "M01", false);
        menu.tick(1702, false);
        menu.paint(&c, &native.game, idle);
        menu.keys.confirm = true;
        menu.paint(&c, &native.game, idle);
        menu.tick(2202, false);
        menu.paint(&c, &native.game, idle);
        menu.keys.confirm = true;
        menu.paint(&c, &native.game, idle);
        assert_eq!(native.game.controlled_role(), 2);
        assert_eq!(host.take_menu_sounds(), ["wa001"]);
    }
}

#[test]
fn lineup_models_swap_or_move_only_after_a_second_pick() {
    use crate::openpal3::menu_preview::LineupHit::{EmptySlot, Role};

    for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
        let data = Rc::new(menu_data().with_game_for_test(game));
        let native = StatusHarness::new(Some(data), &[]);
        let host = native.game.inner::<Pal3MenuState>();
        let mut menu = Menu {
            tab: 4,
            ..Menu::default()
        };
        menu.on_open(&native.game);
        menu.click_lineup_model(&native.game, Role(0));
        assert_eq!(native.game.formation_slot(0), 3);
        assert!(host.take_menu_sounds().is_empty());

        menu.click_lineup_model(&native.game, Role(0));
        menu.click_lineup_model(&native.game, Role(1));
        assert_eq!(native.game.formation_slot(1), 1);
        menu.click_lineup_model(&native.game, Role(0));
        assert_eq!(native.game.formation_slot(0), 1);
        assert_eq!(native.game.formation_slot(1), 3);
        assert_eq!(host.take_menu_sounds(), ["wa028"]);

        menu.click_lineup_model(&native.game, Role(0));
        menu.enter_panel(&native.game);
        menu.click_lineup_model(&native.game, EmptySlot(6));
        assert_eq!(native.game.formation_slot(0), 1);
        menu.click_lineup_model(&native.game, Role(0));
        if game == crate::GameType::PAL3A {
            assert_eq!(native.game.formation_slot(0), 6);
            assert_eq!(host.take_menu_sounds(), ["wa028"]);
            menu.click_lineup_model(&native.game, EmptySlot(1));
            menu.click_lineup_model(&native.game, EmptySlot(5));
            assert_eq!(menu.lineup_selection, None);
        } else {
            assert_eq!(native.game.formation_slot(0), 1);
            assert!(host.take_menu_sounds().is_empty());
            menu.click_lineup_model(&native.game, EmptySlot(6));
            assert_eq!(native.game.formation_slot(0), 6);
            assert_eq!(host.take_menu_sounds(), ["wa028"]);
        }

        assert_eq!(native.game.formation_slot(1), 3);
        assert_eq!(native.game.controlled_role(), 0);
    }
}

#[test]
fn lineup_marker_scan_uses_scene_order_and_pal3a_continues_after_a_move() {
    use crate::openpal3::menu_preview::LineupHit::{EmptySlot, Role};

    for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
        let native = StatusHarness::new(Some(Rc::new(menu_data().with_game_for_test(game))), &[]);
        for role in 2..5 {
            native
                .state
                .borrow_mut()
                .party_mut()
                .set_in_team(role, false);
        }
        let host = native.game.inner::<Pal3MenuState>();
        let mut menu = Menu::default();
        let overlap = LineupPick::Markers([false, false, true, true, false, false]);

        assert!(native.game.set_formation_slot(0, 2));
        menu.click_lineup_pick(&native.game, overlap);
        assert_eq!(menu.lineup_selection, None);
        assert_eq!(native.game.formation_slot(0), 2);

        menu.lineup_selection = Some(Role(0));
        menu.click_lineup_pick(
            &native.game,
            LineupPick::Markers([true, false, false, false, false, false]),
        );
        assert_eq!(menu.lineup_selection, Some(Role(0)));
        menu.click_lineup_pick(&native.game, overlap);
        assert_eq!(native.game.formation_slot(0), 4);
        assert_eq!(host.take_menu_sounds(), ["wa028"]);

        assert!(native.game.set_formation_slot(0, 3));
        menu.lineup_selection = Some(Role(0));
        menu.click_lineup_pick(&native.game, overlap);
        assert_eq!(native.game.formation_slot(0), 4);
        assert_eq!(host.take_menu_sounds(), ["wa028"]);
        assert_eq!(
            menu.lineup_selection,
            (game == crate::GameType::PAL3A).then_some(EmptySlot(3)),
        );
    }
}

#[test]
fn pal3a_lineup_favor_panel_requires_center_and_compacts_absent_rows() {
    for title in [crate::GameType::PAL3, crate::GameType::PAL3A] {
        let native = StatusHarness::new(Some(Rc::new(menu_data().with_game_for_test(title))), &[]);
        native.recorder.set_display_size(800, 600);
        let atlas = ComRc::<IPal3UiAtlas>::from_object(TestAtlas);
        let c = Canvas::fitted(&native.ui, Some(&atlas)).unwrap();
        let host = native.game.inner::<Pal3MenuState>();
        let mut menu = Menu {
            tab: 4,
            ..Menu::default()
        };
        let paint = |menu: &mut Menu, x, y, press| {
            native.recorder.calls.borrow_mut().clear();
            menu.paint_formation(
                &c,
                &native.game,
                Pointer {
                    x,
                    y,
                    press,
                    release: false,
                    down: press,
                },
                true,
            );
        };
        let drawn = |name: &str, rect: [f32; 4]| {
            let id = sprite_id(&format!("{ROOT}Lineup/{name}.tga"));
            native.recorder.calls.borrow().iter().any(|call| {
                matches!(call,
                    UiCall::ImageRect { texture_com_id, x0, y0, x1, y1, .. }
                        if *texture_com_id == id && [*x0, *y0, *x1, *y1] == rect
                )
            })
        };
        let panel = [392., 0., 640., 103.];
        paint(&mut menu, 0., 0., false);
        assert!(!drawn("yhdt", panel));
        assert!(native.game.set_formation_slot(0, 6));
        native.state.borrow_mut().add_favor(2, 50);
        paint(&mut menu, 0., 0., false);
        assert_eq!(drawn("yhdt", panel), title == crate::GameType::PAL3A);
        if title == crate::GameType::PAL3 {
            continue;
        }
        assert!(drawn("yhwh3", [467., 20., 499., 52.]));
        assert!(drawn("yhpx3", [467., 58., 499., 90.]));
        menu.tick(500, false);
        paint(&mut menu, 480., 30., true);
        assert!(drawn("yhwh1", [467., 20., 499., 52.]));
        assert!(drawn("Progress", [504., 78., 558., 89.]));
        assert_eq!(host.lineup_favor_choice(), Some(1));
        paint(&mut menu, 480., 70., true);
        assert_eq!(host.lineup_favor_choice(), Some(2));
        paint(&mut menu, 480., 70., true);
        assert_eq!(host.lineup_favor_choice(), None);
        assert_eq!(host.take_menu_sounds(), ["wa001"; 3]);

        native.state.borrow_mut().party_mut().set_in_team(1, false);
        paint(&mut menu, 480., 30., true);
        assert!(drawn("yhpx1", [467., 20., 499., 52.]));
        assert_eq!(host.lineup_favor_choice(), Some(2));
        assert!(native.game.set_formation_slot(0, 3));
        paint(&mut menu, 0., 0., false);
        assert!(!drawn("yhdt", panel));
        assert!(native.game.set_formation_slot(0, 6));
        paint(&mut menu, 0., 0., false);
        assert!(drawn("yhpx1", [467., 20., 499., 52.]));
    }
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH and PAL3A_ASSET_PATH"]
fn shipped_lineup_favor_panel_art_and_anchor() {
    use crate::openpal3::{
        loaders::pos,
        ui_atlas::{AtlasManifest, Pal3UiAtlas},
    };
    use common::store_ext::StoreExt2;

    let vfs = packfs::init_virtual_fs(std::env::var("PAL3A_ASSET_PATH").unwrap(), None);
    let plug = vfs
        .read_to_end(Pal3UiAtlas::manifest_path(AtlasManifest::Plug))
        .unwrap();
    let positions = vfs
        .read_to_end(Pal3UiAtlas::positions_path(AtlasManifest::Plug).unwrap())
        .unwrap();
    let atlas = pos::parse(&plug);
    let key = "ui/gamemainui/lineup/yhdt.tga";
    assert_eq!(
        pos::parse_positions(&plug, &positions).get(key),
        Some(&(392, 0))
    );
    for (asset, size) in [
        ("yhdt", (248, 103)),
        ("Progress", (126, 6)),
        ("Ball", (9, 9)),
        ("yhwh1", (32, 32)),
        ("yhwh2", (32, 32)),
        ("yhwh3", (32, 32)),
        ("yhpx1", (32, 32)),
        ("yhpx2", (32, 32)),
        ("yhpx3", (32, 32)),
    ] {
        let name = format!("{ROOT}Lineup/{asset}.tga");
        let entry = atlas.get(&name).unwrap_or_else(|| panic!("Missing {name}"));
        assert_eq!((entry.w, entry.h), size);
    }
    let vfs = packfs::init_virtual_fs(std::env::var("PAL3_ASSET_PATH").unwrap(), None);
    let tli = vfs
        .read_to_end(Pal3UiAtlas::manifest_path(AtlasManifest::Tli))
        .unwrap();
    assert!(
        crate::openpal3::loaders::tli::TliDict::parse(&tli)
            .get(key)
            .is_none()
    );
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH and PAL3A_ASSET_PATH"]
fn shipped_lineup_strategy_buttons_and_planks_resolve() {
    use crate::openpal3::ui_atlas::{AtlasManifest, Pal3UiAtlas};
    use common::store_ext::StoreExt2;
    use mini_fs::StoreExt;

    for (variable, kind) in [
        ("PAL3_ASSET_PATH", AtlasManifest::Tli),
        ("PAL3A_ASSET_PATH", AtlasManifest::Plug),
    ] {
        let vfs = packfs::init_virtual_fs(std::env::var(variable).unwrap(), None);
        let bytes = vfs.read_to_end(Pal3UiAtlas::manifest_path(kind)).unwrap();
        let manifest = match kind {
            AtlasManifest::Tli => crate::openpal3::loaders::tli::TliDict::parse(&bytes),
            AtlasManifest::Plug => crate::openpal3::loaders::pos::parse(&bytes),
        };
        let art =
            ["PlankUP.tga".into(), "PlankDW.tga".into()]
                .into_iter()
                .chain((0..6).flat_map(|button| {
                    (0..2).map(move |state| format!("Lineup{button}{state}.tga"))
                }));
        for name in art {
            let path = format!("ui/GameMainUI/Lineup/{name}");
            assert!(
                manifest.get(&path).is_some()
                    || vfs.open(&format!("/basedata/basedata/{path}")).is_ok(),
                "{variable}: {path}",
            );
        }
    }
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH and PAL3A_ASSET_PATH"]
fn shipped_lineup_and_shop_notice_assets() {
    use common::store_ext::StoreExt2;
    for variable in ["PAL3_ASSET_PATH", "PAL3A_ASSET_PATH"] {
        let vfs = packfs::init_virtual_fs(std::env::var(variable).unwrap(), None);
        for i in 0..9 {
            let path = format!("/basedata/basedata/ui/flex/Note{i}.tga");
            assert!(vfs.read_to_end(&path).is_ok(), "{variable}: {path}");
        }
        let lang = vfs
            .read_to_end_from_gbk("/basedata/basedata/AssisLang.lang")
            .unwrap();
        for (id, text) in [
            (351, super::LINEUP_LEADER_NOTICE),
            (279, super::super::deal::EQUIP_UNAVAILABLE_TEXT),
        ] {
            let caption = format!("Lang{id} ${text}&");
            assert!(
                lang.lines().any(|line| line.trim() == caption),
                "{variable}: Lang{id}"
            );
        }
    }
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH and PAL3A_ASSET_PATH"]
fn shipped_shop_panel_and_scrollbar_art() {
    use crate::openpal3::{
        loaders::{pos, tli::TliDict},
        ui_atlas::{AtlasManifest, Pal3UiAtlas},
    };
    use common::store_ext::StoreExt2;

    for (variable, manifest, names) in [
        ("PAL3_ASSET_PATH", AtlasManifest::Tli, &["Prop_word"][..]),
        (
            "PAL3A_ASSET_PATH",
            AtlasManifest::Plug,
            &[
                "TopFrame",
                "wz_wp",
                "scrollhb",
                "Scroll/scrollbar0",
                "Scroll/scrollbar1",
                "Scroll/scrollbar2",
            ][..],
        ),
    ] {
        let vfs = packfs::init_virtual_fs(std::env::var(variable).unwrap(), None);
        let bytes = vfs
            .read_to_end(Pal3UiAtlas::manifest_path(manifest))
            .unwrap();
        let atlas = match manifest {
            AtlasManifest::Tli => TliDict::parse(&bytes),
            AtlasManifest::Plug => pos::parse(&bytes),
        };
        for name in names {
            let key = format!("{COMMON}{name}.tga");
            assert!(
                atlas.get(&key).is_some()
                    || vfs
                        .read_to_end(&format!("/basedata/basedata/{key}"))
                        .is_ok(),
                "{variable}: {key}"
            );
        }
    }
}

#[test]
fn lineup_camera_drag_applies_only_held_vertical_motion_over_the_stage() {
    let mut camera = super::LineupCameraInput::default();
    camera.sample(100., false);
    camera.sample(200., false);
    assert_eq!(camera.pitch, -38.);
    camera.sample(209., true);
    assert_eq!(camera.pitch, -29.);
    camera.sample(250., false);
    assert_eq!(camera.pitch, -29.);
    camera.sample(251., true);
    assert_eq!(camera.pitch, -28.);
    camera.sample(400., true);
    assert_eq!(camera.pitch, -15.);
    camera.sample(200., true);
    assert_eq!(camera.pitch, -86.);
    camera.sample(-f32::MAX, false);
    camera.sample(220., true);
    assert_eq!(camera.pitch, -86.);
    camera.sample(221., true);
    assert_eq!(camera.pitch, -85.);
}

#[test]
fn status_text_follows_each_titles_portrait_and_sidebar_layout() {
    for (title, level_origin, element_origins) in [
        (
            crate::GameType::PAL3,
            [114., 11.],
            [
                [71., 343.],
                [121., 378.],
                [44., 428.],
                [103., 428.],
                [25., 378.],
            ],
        ),
        (
            crate::GameType::PAL3A,
            [122., 38.],
            [
                [73., 373.],
                [118., 404.],
                [44., 460.],
                [101., 460.],
                [27., 404.],
            ],
        ),
    ] {
        let native = StatusHarness::new(Some(Rc::new(menu_data().with_game_for_test(title))), &[]);
        native.recorder.set_display_size(800, 600);
        let atlas = ComRc::<IPal3UiAtlas>::from_object(TestAtlas);
        let c = Canvas::fitted(&native.ui, Some(&atlas)).unwrap();
        let assert_text = |text: &str, [x0, y0]: [f32; 2]| {
            assert!(
                native.recorder.calls.borrow().iter().any(|call| matches!(
                    call,
                    UiCall::TextAt { x, y, s, size: Some(16.), .. }
                        if s == text && *x == x0 && *y == y0
                )),
                "{title:?}: missing {text} at ({x0}, {y0})"
            );
        };
        let assert_column = |text: &str, [left, top]: [f32; 2]| {
            assert_text(text, [left + 148., top]);
        };
        for (level, glyphs) in [(10, "一十级"), (24, "二十四级"), (100, "九十九级")] {
            native.recorder.calls.borrow_mut().clear();
            assert!(
                native
                    .state
                    .borrow_mut()
                    .stats_mut()
                    .apply_battle_progress(1, 321, level)
                    .is_some()
            );
            super::paint_character(&c, &native.game, 1, 1);
            for (row, ch) in glyphs.chars().enumerate() {
                assert_column(
                    &ch.to_string(),
                    [level_origin[0], level_origin[1] + 16. * row as f32],
                );
            }
            for (i, xy) in element_origins.into_iter().enumerate() {
                assert_column(&native.game.role_value(1, 13 + i as i32).to_string(), xy);
            }
            let remaining = match level {
                10 => "679",
                24 => "2079",
                _ => "？？？？",
            };
            if title == crate::GameType::PAL3A {
                assert_column("经验值", [15., 482.]);
                assert_column("321", [111., 482.]);
                assert_column("下一级", [15., 506.]);
                let x = match level {
                    10 => 111.,
                    24 => 103.,
                    _ => 79.,
                };
                assert_column(remaining, [x, 506.]);
            } else {
                assert_column("经验值", [18., 452.]);
                assert_column("321", [34., 468.]);
                assert_column("升级所需经验值", [18., 510.]);
                assert_column(remaining, [34., 526.]);
            }
            assert_eq!(native.game.role_value(1, 0), level);
        }
        super::paint_resources(&c, &native.game, 1, 62., false, true);
        let x = if title == crate::GameType::PAL3A {
            622.
        } else {
            624.
        };
        for (i, y) in [70., 98., 126.].into_iter().enumerate() {
            let current = native.game.role_value(1, 3 + i as i32);
            let max = native.game.role_value(1, 6 + i as i32);
            assert_text(&format!("{current}/{max}"), [x, y]);
        }
    }
}

#[test]
fn status_portrait_layers_do_not_change_on_hover() {
    for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
        let native = StatusHarness::new(Some(Rc::new(menu_data().with_game_for_test(game))), &[]);
        for role in 2..5 {
            native
                .state
                .borrow_mut()
                .party_mut()
                .set_in_team(role, false);
        }
        native.recorder.set_display_size(800, 600);
        let atlas = ComRc::<IPal3UiAtlas>::from_object(TestAtlas);
        let c = Canvas::fitted(&native.ui, Some(&atlas)).unwrap();
        let mut menu = Menu::default();
        menu.on_open(&native.game);
        let pal3a = game == crate::GameType::PAL3A;
        for x in [590., 220.] {
            native.recorder.calls.borrow_mut().clear();
            menu.paint(
                &c,
                &native.game,
                Pointer {
                    x,
                    y: 200.,
                    down: false,
                    press: false,
                    release: false,
                },
            );
            let rects = |name: &str| {
                let id = sprite_id(&format!("ui/GameMainUI/{name}.tga"));
                native
                    .recorder
                    .calls
                    .borrow()
                    .iter()
                    .filter_map(|call| match call {
                        UiCall::ImageRect {
                            texture_com_id,
                            x0,
                            y0,
                            x1,
                            y1,
                            ..
                        } if *texture_com_id == id => Some([*x0, *y0, *x1, *y1]),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
            };
            assert!(rects("Communal/Info").is_empty());
            if pal3a {
                assert_eq!(rects("State/Portrait1"), [[157., 0., 285., 329.]]);
                assert_eq!(
                    rects("State/Shade"),
                    [[0., 0., 149., 533.], [148., 0., 297., 533.]]
                );
                assert_eq!(
                    rects("State/NoBodyFrame"),
                    [[296., 0., 445., 42.], [444., 0., 593., 42.]]
                );
                assert_eq!(rects("State/bian"), [[553., 0., 617., 16.]]);
                assert_eq!(
                    rects("Communal/HeadBk"),
                    [[684., 62., 798., 159.], [684., 179., 798., 276.]]
                );
                assert!(rects("Communal/RoleHead01").is_empty());
                assert_eq!(rects("Communal/RoleHead00"), [[714., 65., 774., 153.]]);
                assert_eq!(rects("Communal/RoleHead10"), [[714., 182., 774., 270.]]);
                assert_eq!(rects("Communal/wz_wh"), [[778., 204., 795., 252.]]);
                assert!(rects("Communal/xj_name").is_empty());
                assert!(rects("Communal/Bar").contains(&[612., 200., 698., 212.]));
            } else {
                assert_eq!(rects("State/Portrait1"), [[158., 30., 286., 318.]]);
                assert!(rects("Communal/RoleHead01").is_empty());
                assert_eq!(rects("Communal/RoleHead00"), [[711., 72., 776., 158.]]);
                assert_eq!(
                    rects("State/Shade"),
                    [[0., 0., 148., 530.], [148., 0., 296., 530.]]
                );
                assert_eq!(
                    rects("State/NoBodyFrame"),
                    [[296., 0., 443., 176.], [444., 0., 591., 176.]]
                );
                assert!(rects("State/bian").is_empty());
            }
        }
    }
}

#[test]
#[ignore = "requires PAL3A_ASSET_PATH"]
fn shipped_pal3a_status_sidebar_uses_retail_atlas_keys() {
    use crate::openpal3::{
        loaders::pos,
        ui_atlas::{AtlasManifest, Pal3UiAtlas},
    };
    use common::store_ext::StoreExt2;

    let vfs = packfs::init_virtual_fs(std::env::var("PAL3A_ASSET_PATH").unwrap(), None);
    let bytes = vfs
        .read_to_end(Pal3UiAtlas::manifest_path(AtlasManifest::Plug))
        .unwrap();
    let atlas = pos::parse(&bytes);
    for (role, name) in ["wz_ngh", "wz_wh", "wz_px", "wz_xx", "wz_lyg"]
        .into_iter()
        .enumerate()
    {
        assert!(
            atlas.get(&format!("{COMMON}{name}.tga")).is_some(),
            "{name}"
        );
        assert!(
            atlas.get(&format!("{COMMON}RoleHead{role}0.tga")).is_some(),
            "role {role}"
        );
    }
}

#[test]
fn native_status_hud_uses_each_titles_viewport_anchor_for_drawing_and_clicks() {
    for (game, panel, face) in [
        (
            crate::GameType::PAL3,
            [729., 5., 800., 95.],
            [744., 9., 808., 73.],
        ),
        (
            crate::GameType::PAL3A,
            [726., 0., 800., 117.],
            [744., 8., 808., 72.],
        ),
    ] {
        let native = StatusHarness::new(Some(Rc::new(menu_data().with_game_for_test(game))), &[]);
        for (width, height, scale) in [(800, 600, 1.), (1600, 900, 1.5)] {
            native.recorder.set_display_size(width, height);
            native.frame(0., 200., false, 0);
            let width = width as f32;
            let to_screen = |[x0, y0, x1, y1]: [f32; 4]| {
                [
                    width + (x0 - 800.) * scale,
                    y0 * scale,
                    width + (x1 - 800.) * scale,
                    y1 * scale,
                ]
            };
            for (sprite, expected) in [("bk.tga", panel), ("face0/face00.tga", face)] {
                let id = sprite_id(&format!("/basedata/basedata/ui/scene/face/{sprite}"));
                assert!(
                    native.recorder.calls.borrow().iter().any(|call| matches!(
                        call,
                        UiCall::ImageRect { texture_com_id, x0, y0, x1, y1, .. }
                            if *texture_com_id == id && [*x0, *y0, *x1, *y1] == to_screen(expected)
                    )),
                    "{game:?}: {sprite}"
                );
            }
            let [left, top, _, _] = to_screen(face);
            let owns = |x, y| {
                native
                    .renderer
                    .inner::<Pal3StatusRenderer>()
                    .hud_owns_left_pointer(
                        game == crate::GameType::PAL3A,
                        [width, height as f32],
                        [x, y],
                        true,
                    )
            };
            assert!(owns(left + 1., top + 1.));
            assert!(!owns(left - 1., top + 1.));
            assert!(!owns(left + 1., top - 1.));
            assert!(!owns(width + 1., top + 1.));
        }
    }
}

#[test]
fn native_status_hud_opening_and_populated_magic_across_clock_wrap() {
    let data = menu_data_with_magic();
    for (w, h) in [(800, 600), (1600, 600), (333, 777)] {
        let native = StatusHarness::new(Some(data.clone()), &[]);
        native.recorder.set_display_size(w, h);
        native.state.borrow_mut().grant_world_item(6409, &data);
        assert!(native.state.borrow_mut().average_level(0, 3, &data));

        let before = serde_json::to_value(&*native.state.borrow()).unwrap();
        let scale = (f64::from(w) / 800.).min(f64::from(h) / 600.);
        let hx = (f64::from(w) - 20. - (f64::from(w) - 800. * scale) * 0.5) / scale;
        let hy = (30. - (f64::from(h) - 600. * scale) * 0.5) / scale;
        let mut now = 2_147_483_000i64;
        let mut frame = |x, y, down| {
            now = (now + 37) % 2_147_483_648;
            native.frame(x, y, down, now as i32);
        };
        assert!(
            native
                .renderer
                .inner::<Pal3StatusRenderer>()
                .hud_owns_left_pointer(false, [w as f32, h as f32], [w as f32 - 20., 30.], true),
            "a fresh portrait press belongs to the HUD before it renders"
        );
        frame(hx, hy, true);
        frame(20., 500., true);
        assert!(
            native
                .renderer
                .inner::<Pal3StatusRenderer>()
                .hud_owns_left_pointer(false, [800., 600.], [20., 500.], false),
            "a portrait-origin press still belongs to the HUD after dragging off"
        );
        frame(0., 600., false);
        assert!(
            !native
                .renderer
                .inner::<Pal3StatusRenderer>()
                .hud_owns_left_pointer(false, [800., 600.], [20., 500.], false)
        );
        assert!(
            !native.renderer.is_menu_open(),
            "drag-off cancels HUD activation"
        );
        frame(0., 600., true);
        frame(hx, hy, false);
        assert!(
            !native.renderer.is_menu_open(),
            "HUD requires a press inside"
        );
        frame(hx, hy, true);
        frame(hx, hy, false);
        assert!(native.renderer.is_menu_open());
        frame(0., 0., false);
        frame(0., 0., false);
        for (x, y) in [(350., 570.), (420., 147.), (300., 250.)] {
            frame(x, y, true);
            frame(x, y, false);
        }
        native.recorder.set_mouse_wheel(-1.);

        frame(100., 450., false);
        native.recorder.set_mouse_wheel(0.);

        for (x, y) in [(640., 220.), (280., 147.), (545., 147.)] {
            frame(x, y, true);
            frame(x, y, false);
        }
        assert_eq!(
            serde_json::to_value(&*native.state.borrow()).unwrap(),
            before,
            "browsing magic must neither cast nor consume books"
        );
    }
}

#[test]
fn native_status_defers_menu_chrome_and_uses_items_and_equipment_without_a_vm() {
    let data = Rc::new(menu_data_with_items(&[
        (42, "Medicine", 1),
        (9001, "New weapon", 11),
        (82201, "Old weapon", 11),
    ]));
    let native = StatusHarness::new(Some(data), &[42, 9001]);
    native.recorder.set_display_size(800, 600);
    native.renderer.set_menu_open(true);
    native.frame(0., 0., false, 0);
    assert!(
        !native
            .recorder
            .calls
            .borrow()
            .iter()
            .any(|call| matches!(call,UiCall::ImageRect {texture_com_id,..}
        if *texture_com_id == sprite_id("ui/GameMainUI/Communal/StpCtl/StpBarL.tga")))
    );
    native.frame(0., 0., false, 200);
    assert!(
        native
            .recorder
            .calls
            .borrow()
            .iter()
            .any(|call| matches!(call,UiCall::ImageRect {texture_com_id,..}
        if *texture_com_id == sprite_id("ui/GameMainUI/Communal/StpCtl/StpBarL.tga")))
    );
    let mut now = 400;
    let mut click = |x, y| {
        native.frame(0., 0., false, now);
        native.frame(x, y, true, now + 1);
        native.frame(x, y, false, now + 20);
        now += 200;
    };
    click(180., 570.);
    click(300., 205.);
    click(300., 505.);
    assert_eq!(native.state.borrow().inventory().quantity(42), 3);
    click(740., 100.);
    assert_eq!(
        native
            .state
            .borrow()
            .stats()
            .character(0)
            .unwrap()
            .current()
            .hp,
        32
    );
    assert_eq!(native.state.borrow().inventory().quantity(42), 2);
    click(740., 210.);
    click(268., 570.);
    click(740., 210.);
    click(300., 205.);
    click(300., 505.);
    assert_eq!(
        native
            .state
            .borrow()
            .stats()
            .character(1)
            .unwrap()
            .equipment()[5],
        Some(9001)
    );
    assert_eq!(native.state.borrow().inventory().quantity(9001), 2);
    click(300., 505.);
    assert_eq!(
        native
            .state
            .borrow()
            .stats()
            .character(1)
            .unwrap()
            .equipment()[5],
        Some(9001)
    );
    assert_eq!(native.state.borrow().inventory().quantity(9001), 2);
}

#[test]
fn field_poison_tints_each_hud_portrait_at_the_native_quarter_hp_boundary() {
    use crate::openpal3::states::stats::Attributes;
    use radiance::math::Vec3;

    for (game, dim_colors) in [
        (crate::GameType::PAL3, [0x142415, 0x0e1e22, 0x371709]),
        (crate::GameType::PAL3A, [0x316d40, 0x225c67, 0x85461d]),
    ] {
        let data = Rc::new(menu_data().with_game_for_test(game));
        let native = StatusHarness::new((game == crate::GameType::PAL3).then(|| data.clone()), &[]);
        native.recorder.set_display_size(800, 600);
        {
            let mut state = native.state.borrow_mut();
            state.party_mut().set_in_team(1, true);
            state.set_role_controlled(1);
            let hp = state.stats().attributes(1, &data).unwrap().hp;
            state.stats_mut().add_base_attributes(
                1,
                Attributes {
                    hp: 100 - hp,
                    ..Default::default()
                },
                &data,
            );
        }
        for ((tag, full_color), low_color) in [(10, 0x52b66b), (6, 0x399aad), (13, 0xde7531)]
            .into_iter()
            .zip(dim_colors)
        {
            native
                .state
                .borrow_mut()
                .arm_field_poison(tag, Vec3::new(0., 0., 0.));
            for (hp, rgb, x, down, variant) in [
                (25, full_color, 0., false, 0),
                (24, low_color, 760., false, 1),
                (24, low_color, 760., true, 2),
            ] {
                let portrait_rgb = {
                    let mut state = native.state.borrow_mut();
                    state.stats_mut().set_resource(1, Resource::Hp, hp, &data);
                    state.adventure_portrait_rgb(&data)
                };
                *native.recorder.mouse_pos.borrow_mut() = (x, 40.);
                native.recorder.set_mouse_down(down);
                native.recorder.calls.borrow_mut().clear();
                native.renderer.render_status(
                    native.ui.clone(),
                    0.,
                    native.game.clone(),
                    portrait_rgb,
                );
                let texture = sprite_id(&format!(
                    "/basedata/basedata/ui/scene/face/face1/face1{variant}.tga"
                ));
                let [r, g, b] = [16, 8, 0].map(|shift| ((rgb >> shift) & 255) as f32 / 255.);
                assert!(
                    native.recorder.calls.borrow().iter().any(|call| matches!(
                        call,
                        UiCall::TintedImageRect { texture_com_id, color, .. }
                            if *texture_com_id == texture && *color == [r, g, b, 1.]
                    )),
                    "{}, tag {tag}, HP {hp}, variant {variant}",
                    game.app_name()
                );
            }
        }
    }
}

#[test]
fn newly_opened_menu_leaves_one_clean_hud_frame_for_thumbnail_capture() {
    let (recorder, ui) = RecordingUiHost::create();
    recorder.set_display_size(800, 600);
    let renderer = Pal3StatusRenderer::create(
        ComRc::from_object(TestSprites),
        ComRc::from_object(TestAtlas),
    );

    let game = Pal3MenuState::create(
        Rc::new(RefCell::new(PersistentState::new("capture-test".into()))),
        Some(Rc::new(menu_data())),
    );
    let frame = || {
        recorder.calls.borrow_mut().clear();
        renderer.render_status(ui.clone(), 0., game.clone(), 0xffffff);
        recorder.calls.borrow().iter().any(|call| {
            matches!(call,
            UiCall::ImageRect {texture_com_id,..}
            if *texture_com_id == sprite_id("ui/GameMainUI/Communal/StpCtl/StpBarL.tga"))
        })
    };
    for _ in 0..2 {
        renderer.set_menu_open(true);
        assert!(
            !frame(),
            "the first open frame must remain free of menu chrome"
        );
        assert!(
            frame(),
            "the menu appears after pre-update can capture the HUD"
        );
        renderer.set_menu_open(false);
        assert!(!frame());
    }
}

#[test]
fn native_loading_screen_crops_progress_animates_and_resets_on_letterboxed_canvas() {
    let (recorder, ui) = RecordingUiHost::create();
    let renderer = Pal3StatusRenderer::create(
        ComRc::from_object(TestSprites),
        ComRc::from_object(TestAtlas),
    );

    let frame = |progress, dt| {
        recorder.calls.borrow_mut().clear();
        renderer.render_loading(ui.clone(), progress, dt)
    };
    for (width, height, ox, oy, scale) in [
        (800, 600, 0., 0., 1.),
        (1600, 600, 400., 0., 1.),
        (400, 300, 0., 0., 0.5),
        (800, 1200, 0., 300., 1.),
    ] {
        recorder.set_display_size(width, height);
        frame(0., 0.);
        assert!(recorder.calls.borrow().iter().any(|call| matches!(call,
            UiCall::FillRect {x0,y0,x1,y1,r,g,b,a}
            if (*x0,*y0,*x1,*y1,*r,*g,*b,*a)==(0.,0.,width as f32,height as f32,0.,0.,0.,1.))));
        let mut alternate_seen = false;
        for _ in 0..8 {
            assert!(!frame(1., 0.1));
            alternate_seen |= recorder.calls.borrow().iter().any(|call| {
                matches!(call,
                UiCall::ImageRect {texture_com_id,..}
                if *texture_com_id==sprite_id("/basedata/basedata/ui/Loading/loading_5.tga"))
            });
        }
        assert!(
            alternate_seen,
            "the native fairy must alternate between both sprites"
        );
        assert!(!frame(1., 4.25 / 216.));
        for (name, rect) in [
            (
                "/basedata/basedata/ui/Loading/loading_1.tga",
                [206., 520., 570., 548.],
            ),
            (
                "/basedata/basedata/ui/Loading/loading_2.tga",
                [212., 531., 389., 540.],
            ),
            (
                "/basedata/basedata/ui/Loading/loading_3.tga",
                [345., 483., 433., 547.],
            ),
        ] {
            assert!(recorder.calls.borrow().iter().any(|call| matches!(call,
                UiCall::ImageRect {texture_com_id,x0,y0,x1,y1,..}
                if *texture_com_id==sprite_id(name)
                && (*x0,*y0,*x1,*y1)==(ox+rect[0]*scale,oy+rect[1]*scale,ox+rect[2]*scale,oy+rect[3]*scale))),"{name}: {:?}",recorder.calls.borrow());
        }
        assert!(
            recorder.calls.borrow().iter().any(|call| matches!(call,
            UiCall::ImageRect {texture_com_id,u0,u1,..}
            if *texture_com_id==sprite_id("/basedata/basedata/ui/Loading/loading_2.tga")
            && (*u0,*u1)==(0.125,0.125+0.625*177./512.))),
            "crop the fill UV rather than squeezing the whole texture"
        );
        for _ in 0..9 {
            frame(1., 0.1);
        }
        assert!(frame(1., 0.));
        frame(0., 0.);
        assert!(!recorder.calls.borrow().iter().any(|call| matches!(call,
            UiCall::ImageRect {texture_com_id,..} if *texture_com_id==sprite_id("/basedata/basedata/ui/Loading/loading_2.tga"))));
        assert_eq!(
            frame(1., 60.),
            true,
            "elapsed loading work must catch up without an artificial time cap"
        );
        frame(0., 0.);
        assert!(frame(0.8, 2.));
        for _ in 0..3 {
            frame(0.8, 0.1);
            assert!(
                recorder.calls.borrow().iter().any(|call| matches!(call,
                UiCall::ImageRect {texture_com_id,x1,..}
                if *texture_com_id==sprite_id("/basedata/basedata/ui/Loading/loading_2.tga")
                && *x1==ox+(212.+280.)*scale)),
                "progress must stop at completed work, not keep filling with time"
            );
        }
        assert!(!frame(0.85, 0.));
        assert!(frame(0.85, 0.1));
        assert!(!frame(1., 0.));
    }
}

#[test]
fn switch_rs_loading_keeps_zero_progress_while_animating_native_fairy() {
    let (recorder, ui) = RecordingUiHost::create();
    let renderer = Pal3StatusRenderer::create(
        ComRc::from_object(TestSprites),
        ComRc::from_object(TestAtlas),
    );
    recorder.set_display_size(800, 600);
    renderer.render_loading(ui.clone(), 0., 0.);
    let mut alternate = false;
    for _ in 0..8 {
        recorder.calls.borrow_mut().clear();
        assert!(renderer.render_loading(ui.clone(), -1., 0.1));
        assert!(!recorder.calls.borrow().iter().any(|call| matches!(call,
            UiCall::ImageRect { texture_com_id, .. }
            if *texture_com_id == sprite_id("/basedata/basedata/ui/Loading/loading_2.tga"))));
        alternate |= recorder.calls.borrow().iter().any(|call| {
            matches!(call,
            UiCall::ImageRect { texture_com_id, .. }
            if *texture_com_id == sprite_id("/basedata/basedata/ui/Loading/loading_5.tga"))
        });
    }
    assert!(alternate);
}

#[test]
fn native_pickup_notice_centers_stacked_text_and_fades_without_a_panel() {
    let (recorder, ui) = RecordingUiHost::create();
    recorder.set_display_size(800, 600);
    let renderer = Pal3StatusRenderer::create(
        ComRc::from_object(TestSprites),
        ComRc::from_object(TestAtlas),
    );
    for (elapsed, row, expected_alpha) in [(0., 0, 1.), (1.5, 1, 1.), (2.75, 2, 0.5), (4., 3, 0.)] {
        recorder.calls.borrow_mut().clear();
        renderer.render_reward_notice(ui.clone(), "得到25文钱", elapsed, row);
        let calls = recorder.calls.borrow();
        assert!(
            !calls
                .iter()
                .any(|call| matches!(call, UiCall::ImageRect { .. }))
        );
        assert!(calls.iter().any(|call| matches!(call,
            UiCall::TextAt { x, y, size: Some(size), r, g, b, a, s }
            if (*x, *y, *size) == (350., 40. + row as f32 * 24., 20.)
                && (*r, *g, *b) == (1., 1., 1.)
                && (*a - expected_alpha).abs() < 0.0001 && s == "得到25文钱")));
    }
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH and PAL3A_ASSET_PATH"]
fn field_minimap_hides_in_shipped_indoors_without_resetting_its_shutter() {
    use crate::openpal3::{
        asset_manager::AssetManager,
        comdef::IScnSceneComponent,
        scene::{ScnScene, mechanism_tests::UnusedFactory},
        ui::minimap::{MapView, MinimapStyle},
    };
    use radiance::math::Vec3;

    for (game, key, style, outdoor, indoor) in [
        (
            crate::GameType::PAL3,
            "PAL3_ASSET_PATH",
            MinimapStyle::Pal3,
            ("q01", "x"),
            ("q01", "xn01a"),
        ),
        (
            crate::GameType::PAL3A,
            "PAL3A_ASSET_PATH",
            MinimapStyle::Pal3a,
            ("m12", "1"),
            ("q01", "n01"),
        ),
    ] {
        let assets = Rc::new(AssetManager::new_for_game(
            Rc::new(UnusedFactory),
            Rc::new(packfs::init_virtual_fs(
                std::env::var_os(key).unwrap(),
                None,
            )),
            game,
        ));
        let native = StatusHarness::new(None, &[]);
        native.recorder.set_display_size(800, 600);
        native.recorder.mouse_pos.replace((30., 560.));
        let status = native.renderer.inner::<Pal3StatusRenderer>();
        status.prepare_minimap(style);
        for ((map, block), indoor, click) in [
            (outdoor, false, false),
            (indoor, true, true),
            (outdoor, false, false),
        ] {
            let root = assets.load_scn(map, block);
            let component = root.get_component(IScnSceneComponent::uuid()).unwrap();
            let scene = component.inner::<ScnScene>();
            assert_eq!(scene.scene_type() == 1, indoor);
            assert!(!scene.minimap_layers().is_empty());
            native.recorder.calls.borrow_mut().clear();
            native.recorder.mouse_clicked_buttons.borrow_mut()[0] = click;
            let view = MapView {
                center: Vec3::new(0., 0., 0.),
                facing: [0., 1.],
                target: None,
                reveal_all: true,
            };
            assert_eq!(
                status.render_minimap(&native.ui, scene, None, view, style, false, 2.),
                click && !indoor
            );
            let calls = native.recorder.calls.borrow();
            if indoor {
                assert!(calls.is_empty());
            } else {
                assert!(calls.iter().any(|call| matches!(call,
                    UiCall::RotatedImage { texture_com_id, .. }
                    if *texture_com_id == sprite_id("/basedata/basedata/ui/scene/role.tga"))));
            }
        }
    }
}

#[test]
fn pal3a_chest_reaction_draws_the_tinted_bubble_above_its_anchor() {
    let (recorder, ui) = RecordingUiHost::create();
    recorder.set_display_size(800, 600);
    let renderer = Pal3StatusRenderer::create(
        ComRc::from_object(TestSprites),
        ComRc::from_object(TestAtlas),
    );
    renderer.render_chest_reaction(ui, "Chest reaction", 400., 300., 0.5);
    let calls = recorder.calls.borrow();
    assert!(calls.iter().any(|call| matches!(call,
        UiCall::TintedImageRect { texture_com_id, rect, uv, color }
        if *texture_com_id == sprite_id("/basedata/basedata/ui/combat/dialog.tga")
            && *rect == [327., 159., 533., 232.] && *color == [50. / 255., 1., 1., 0.5]
            && *uv == [0., 1. - 72.5 / 128., 205.5 / 256., 1.]
    )));
    assert!(calls.iter().any(|call| matches!(call,
        UiCall::TextAt { x, y, size: Some(size), a, s, .. }
        if (*x, *y, *size, *a) == (332., 191., 16., 0.5) && s == "Chest reaction"
    )));
}

#[test]
fn system_save_plays_the_native_cue_once_after_confirmation_even_on_failure() {
    for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
        let native = StatusHarness::new(Some(Rc::new(menu_data().with_game_for_test(game))), &[]);
        native.recorder.set_display_size(800, 600);
        let c = Canvas::screen(&native.ui, None);
        let mut menu = Menu {
            tab: 7,
            ..Menu::default()
        };
        let pal3a = game == crate::GameType::PAL3A;
        menu.browser
            .begin_adventure(native.game.save_slots(), pal3a, true);
        let host = native.game.inner::<Pal3MenuState>();
        let mut click = |x, y| {
            for press in [true, false] {
                menu.paint(
                    &c,
                    &native.game,
                    Pointer {
                        x,
                        y,
                        press,
                        release: !press,
                        down: press,
                    },
                );
            }
        };
        click(100., 50.);
        let (x, y) = if pal3a { (280., 515.) } else { (100., 50.) };
        click(x, y);
        assert!(host.take_menu_sounds().contains(&"wa003"));
        click(480., 290.);
        assert!(!host.take_menu_sounds().contains(&"wa029"));
        if !pal3a {
            click(100., 50.);
        }
        click(x, y);
        assert!(host.take_menu_sounds().contains(&"wa003"));
        click(320., 290.);
        assert_eq!(host.take_menu_sounds(), ["wa029"]);
        click(320., 290.);
        assert!(!host.take_menu_sounds().contains(&"wa029"));
        assert_eq!(menu.browser.feedback, "保存失败");
    }
}

#[test]
fn top_right_time_money_and_frame_parity_across_pal3_and_pal3a_tabs() {
    let atlas: ComRc<IPal3UiAtlas> = ComRc::from_object(TestAtlas);
    let pointer = Pointer {
        x: 0.,
        y: 0.,
        press: false,
        release: false,
        down: false,
    };

    // PAL3: TimeMoney is always at (596, 0, 203, 64) on tabs 0..=2 and on System (tab 7).
    let pal3 = StatusHarness::new(Some(Rc::new(menu_data())), &[0]);
    pal3.recorder.set_display_size(800, 600);
    let c3 = Canvas::screen(&pal3.ui, Some(&atlas));
    for tab in [0, 1, 2, 7] {
        let mut menu = Menu {
            tab,
            ..Menu::default()
        };
        if tab == 7 {
            menu.browser
                .begin_adventure(pal3.game.save_slots(), false, true);
        }
        pal3.recorder.calls.borrow_mut().clear();
        menu.paint(&c3, &pal3.game, pointer);
        let calls = pal3.recorder.calls.borrow();
        assert!(
            calls.iter().any(|call| matches!(call,
                UiCall::ImageRect { texture_com_id, x0, y0, x1, y1, .. }
                if *texture_com_id == sprite_id("ui/GameMainUI/Communal/TimeMoney.tga")
                    && [*x0, *y0, *x1, *y1] == [596., 0., 799., 64.]
            )),
            "PAL3 tab {tab} must place TimeMoney.tga at [596, 0, 799, 64]"
        );
        assert!(
            calls.iter().any(|call| matches!(call,
                UiCall::ImageRect { texture_com_id, x0, y0, x1, y1, .. }
                if *texture_com_id == sprite_id("ui/GameMainUI/Communal/Frame_Line.tga")
                    && [*x0, *y0, *x1, *y1] == [784., 44., 801., 570.]
            )),
            "PAL3 tab {tab} must draw Frame_Line.tga"
        );
    }

    // PAL3A: Communal/Frame.tga is drawn BEFORE TimeMoney.tga (203x41), including on Magic tab,
    // and State/bian.tga + Communal/TopFrame.tga + TopFrameXS.tga are used without PAL3 Frame_Line.
    let pal3a_data = Rc::new(menu_data().with_game_for_test(crate::GameType::PAL3A));
    let pal3a = StatusHarness::new(Some(pal3a_data), &[0]);
    pal3a.recorder.set_display_size(800, 600);
    let c3a = Canvas::screen(&pal3a.ui, Some(&atlas));
    for tab in [0, 1, 2, 3] {
        let mut menu = Menu {
            tab,
            ..Menu::default()
        };
        pal3a.recorder.calls.borrow_mut().clear();
        menu.paint(&c3a, &pal3a.game, pointer);
        let calls = pal3a.recorder.calls.borrow();
        let frame_idx = calls.iter().position(|call| {
            matches!(call,
                UiCall::ImageRect { texture_com_id, x0, y0, x1, y1, .. }
                if *texture_com_id == sprite_id("ui/GameMainUI/Communal/Frame.tga")
                    && [*x0, *y0, *x1, *y1] == [597., 0., 800., 549.]
            )
        });
        let tm_idx = calls.iter().position(|call| {
            matches!(call,
                UiCall::ImageRect { texture_com_id, x0, y0, x1, y1, .. }
                if *texture_com_id == sprite_id("ui/GameMainUI/Communal/TimeMoney.tga")
                    && [*x0, *y0, *x1, *y1] == [597., 0., 800., 41.]
            )
        });
        assert!(
            matches!((frame_idx, tm_idx), (Some(f), Some(t)) if f < t),
            "PAL3A tab {tab} must draw Communal/Frame.tga before 203x41 TimeMoney.tga"
        );
        assert!(
            !calls.iter().any(|call| matches!(call,
                UiCall::ImageRect { texture_com_id, .. }
                if *texture_com_id == sprite_id("ui/GameMainUI/Communal/Frame_Line.tga")
            )),
            "PAL3A tab {tab} must not draw PAL3 Frame_Line.tga"
        );
        if tab == 0 {
            assert!(calls.iter().any(|call| matches!(call,
                UiCall::ImageRect { texture_com_id, .. }
                if *texture_com_id == sprite_id("ui/GameMainUI/State/bian.tga")
            )));
        }
    }
}

#[test]
fn main_menu_parity_sort_equip_delta_magic_grids_lineup_and_rwts() {
    let atlas: ComRc<IPal3UiAtlas> = ComRc::from_object(TestAtlas);
    let pointer = Pointer {
        x: 0.,
        y: 0.,
        press: false,
        release: false,
        down: false,
    };

    let data = Rc::new(menu_data_with_items(&[
        (9002, "PlainSword", 11),
        (9001, "StrongSword", 11),
    ]));
    let native = StatusHarness::new(Some(data), &[0]);
    native.recorder.set_display_size(800, 600);
    {
        let mut state = native.state.borrow_mut();
        state.inventory_mut().add_stack(9002, 1);
        state.inventory_mut().add_stack(9001, 1);
    }
    let c = Canvas::screen(&native.ui, Some(&atlas));

    // Equip tab: sort buttons + stat-diff preview (+9 attack for 9001 on role 1)
    let mut menu = Menu {
        tab: 2,
        role: 1,
        item: 9001,
        from_bag: true,
        item_sort: 2,
        ..Menu::default()
    };
    let sorted = menu.inventory_indices(&native.game);
    assert_eq!(native.game.inventory_item(sorted[0]), 9001);
    menu.paint(&c, &native.game, pointer);
    let calls = native.recorder.calls.borrow();
    assert!(calls.iter().any(|call| matches!(call,
        UiCall::ImageRect { texture_com_id, .. }
        if *texture_com_id == sprite_id("ui/GameMainUI/Communal/SortFunc2.tga")
    )));
    assert!(calls.iter().any(|call| matches!(call,
        UiCall::TextAt { s, r, g, .. } if s == "+9" && *g > *r
    )));
    drop(calls);

    // Magic tab: Magic_Grid for element category and Com_Grid for combo category + scrollbar
    for (category, expected_grid) in [
        (0, "ui/GameMainUI/Magic/Skill_Grid.tga"),
        (4, "ui/GameMainUI/Magic/Magic_Grid.tga"),
        (7, "ui/GameMainUI/Magic/Com_Grid.tga"),
    ] {
        let mut magic_menu = Menu {
            tab: 3,
            magic_category: category,
            ..Menu::default()
        };
        native.recorder.calls.borrow_mut().clear();
        magic_menu.paint(&c, &native.game, pointer);
        let calls = native.recorder.calls.borrow();
        assert!(calls.iter().any(|call| matches!(call,
            UiCall::ImageRect { texture_com_id, .. } if *texture_com_id == sprite_id(expected_grid)
        )));
        assert!(calls.iter().any(|call| matches!(call,
            UiCall::ImageRect { texture_com_id, .. }
            if *texture_com_id == sprite_id("ui/GameMainUI/Communal/Scroll/scrollbar0.tga")
        )));
    }

    // Formation tab: leader badge, planks, and interactive Lineup0..5 buttons
    let mut lineup_menu = Menu {
        tab: 4,
        ..Menu::default()
    };
    native.recorder.calls.borrow_mut().clear();
    lineup_menu.paint(&c, &native.game, pointer);
    let calls = native.recorder.calls.borrow();
    for art in [
        "ui/GameMainUI/Lineup/jingtian_lead.tga",
        "ui/GameMainUI/Lineup/Lineup00.tga",
    ] {
        assert!(
            calls.iter().any(|call| matches!(call,
                UiCall::ImageRect { texture_com_id, .. } if *texture_com_id == sprite_id(art)
            )),
            "Formation tab missing {art}"
        );
    }
    drop(calls);

    // PAL3A RWTS tab: rwmc.tga drawn at (539, 109, 128, 32) and xsk.tga hidden when no task selected
    let pal3a_data = Rc::new(menu_data().with_game_for_test(crate::GameType::PAL3A));
    let pal3a = StatusHarness::new(Some(pal3a_data), &[0]);
    pal3a.recorder.set_display_size(800, 600);
    let c3a = Canvas::screen(&pal3a.ui, Some(&atlas));
    let mut rwts_menu = Menu {
        tab: 5,
        ..Menu::default()
    };
    rwts_menu.paint(&c3a, &pal3a.game, pointer);
    let calls = pal3a.recorder.calls.borrow();
    assert!(calls.iter().any(|call| matches!(call,
        UiCall::ImageRect { texture_com_id, x0, y0, x1, y1, .. }
        if *texture_com_id == sprite_id("ui/GameMainUI/RWTS/rwmc.tga")
            && [*x0, *y0, *x1, *y1] == [539., 109., 667., 141.]
    )));
    assert!(!calls.iter().any(|call| matches!(call,
        UiCall::ImageRect { texture_com_id, .. }
        if *texture_com_id == sprite_id("ui/GameMainUI/RWTS/xsk.tga")
    )));
}

#[test]
fn party_notice_backdrop_draws_one_tinted_note_panel() {
    let (recorder, ui) = RecordingUiHost::create();
    recorder.set_display_size(800, 600);
    let renderer = Pal3StatusRenderer::create(
        ComRc::from_object(TestSprites),
        ComRc::from_object(TestAtlas),
    );
    for bounds in [[298., 5., 502., 78.], [308., 5., 492., 54.]] {
        renderer
            .inner::<Pal3StatusRenderer>()
            .render_party_notice_backdrop(&ui, bounds, 127);
        let calls = recorder.calls.take();
        assert_eq!(calls.len(), 9);
        for (index, call) in calls.iter().enumerate() {
            let UiCall::TintedImageRect {
                texture_com_id,
                rect,
                color,
                ..
            } = call
            else {
                panic!("unexpected backdrop draw: {call:?}");
            };
            assert_eq!(
                *texture_com_id,
                sprite_id(&format!("/basedata/basedata/ui/flex/Note{index}.tga"))
            );
            assert_eq!(*color, [1., 1., 1., 127. / 255.]);
            let [left, top, right, bottom] = bounds.map(|v| v as f32);
            assert!(left <= rect[0] && rect[0] <= rect[2] && rect[2] <= right);
            assert!(top <= rect[1] && rect[1] <= rect[3] && rect[3] <= bottom);
        }
    }
}

#[test]
fn native_mechanism_notice_uses_shipped_note_nine_slice() {
    let (recorder, ui) = RecordingUiHost::create();
    recorder.set_display_size(800, 600);
    let renderer = Pal3StatusRenderer::create(
        ComRc::from_object(TestSprites),
        ComRc::from_object(TestAtlas),
    );
    renderer.render_notice(ui.clone(), "重量不够");
    let calls = recorder.calls.borrow();
    assert_eq!(
        calls
            .iter()
            .filter(|call| matches!(call, UiCall::ImageRect { .. }))
            .count(),
        9
    );
    assert!(calls.iter().any(|call| matches!(call,
        UiCall::ImageRect { x0, y0, x1, y1, .. }
            if (*x0, *y0, *x1, *y1) == (263.0, 10.0, 295.0, 42.0))));
    assert!(calls.iter().any(|call| matches!(call,
        UiCall::TextAt { x, y, size: Some(size), r, g, b, a, s }
            if (*x, *y, *size) == (360.0, 38.5, 20.0)
            && (*r, *g, *b, *a) == (250.0 / 255.0, 1.0, 1.0, 1.0)
            && s == "重量不够")));
    drop(calls);
    recorder.calls.borrow_mut().clear();
    renderer.render_notice(
        ui.clone(),
        "得到布袍\n得到铁剑\n得到护腕\n得到草鞋\n得到止血草\n得到蜂王蜜\n经验增加55",
    );
    let calls = recorder.calls.borrow();
    let bottom = calls
        .iter()
        .filter_map(|call| match call {
            UiCall::ImageRect { y1, .. } => Some(*y1),
            _ => None,
        })
        .fold(0., f32::max);
    assert!(bottom > 87., "multi-item rewards must grow the note panel");
    let text = calls
        .iter()
        .filter_map(|call| match call {
            UiCall::TextAt {
                y,
                size: Some(size),
                ..
            } => Some((*y, *size)),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        text.len(),
        7,
        "every granted item and EXP notice must be drawn"
    );
    assert!(text.iter().all(|(y, size)| *y >= 10. && y + size <= bottom));
}

#[test]
fn system_audio_uses_native_geometry_and_captured_independent_sliders() {
    let (recorder, ui) = RecordingUiHost::create();
    let service = Pal3MenuState::create_with_audio(
        Rc::new(RefCell::new(PersistentState::new("audio-ui-test".into()))),
        Some(Rc::new(menu_data())),
        Arc::new(Pal3AudioMix::new(0.25, 0.75)),
    );
    assert!(!service.save_audio_settings());
    let atlas = ComRc::<IPal3UiAtlas>::from_object(TestAtlas);

    let audio = RefCell::new(AudioControls::default());
    let frame = |x: f64, y: f64, press: bool, release: bool, down: bool, modal: bool| {
        recorder.calls.borrow_mut().clear();
        let c = Canvas::fitted(&ui, Some(&atlas)).unwrap();
        audio.borrow_mut().paint(
            &c,
            &service,
            Pointer {
                x: (x - c.x) / c.scale,
                y: (y - c.y) / c.scale,
                press,
                release,
                down,
            },
            modal,
            &mut None,
        );
    };
    for (width, height, ox, scale) in [
        (800, 600, 0.0, 1.0),
        (1600, 600, 400.0, 1.0),
        (1600, 1200, 0.0, 2.0),
    ] {
        recorder.set_display_size(width, height);
        frame(0.0, 0.0, false, false, false, false);
        for (name, x, y, w, h) in [
            (
                "ui/GameMainUI/System/MusicBar.tga",
                698.0,
                56.0,
                18.0,
                308.0,
            ),
            (
                "ui/GameMainUI/System/MusicEffect.tga",
                744.0,
                136.0,
                18.0,
                308.0,
            ),
            (
                "ui/GameMainUI/System/MusicText.tga",
                684.0,
                368.0,
                55.0,
                23.0,
            ),
            (
                "ui/GameMainUI/System/MusicEffectText.tga",
                726.0,
                105.0,
                55.0,
                23.0,
            ),
            (
                "ui/GameMainUI/Communal/Scroll/scrollbar0.tga",
                695.0,
                129.25,
                26.0,
                30.0,
            ),
            (
                "ui/GameMainUI/Communal/Scroll/scrollbar0.tga",
                740.0,
                204.25,
                26.0,
                30.0,
            ),
        ] {
            assert!(
                recorder.calls.borrow().iter().any(|call| matches!(call,
                UiCall::ImageRect { texture_com_id, x0, y0, x1, y1, .. }
                    if *texture_com_id == sprite_id(name)
                    && (*x0, *y0, *x1, *y1) == ((ox + x * scale) as f32, (y * scale) as f32,
                        (ox + (x + w) * scale) as f32, ((y + h) * scale) as f32))),
                "{name}"
            );
        }
    }
    recorder.set_display_size(1600, 600);
    frame(1108.0, 134.25, true, false, true, false);
    assert_eq!(
        service.music_volume(),
        0.25,
        "grabbing the thumb must not jump"
    );
    frame(1108.0, 134.25, false, true, false, false);
    assert_eq!(
        service.music_volume(),
        0.25,
        "stationary clicks must not change the gain"
    );
    frame(1108.0, 134.25, true, false, true, false);
    frame(1108.0, 270.75, false, false, true, false);
    assert_eq!(service.music_volume(), 0.75);
    assert_eq!(
        service.sound_volume(),
        0.75,
        "music must not change effects"
    );
    frame(-100.0, 1000.0, false, false, true, false);
    assert_eq!(
        service.music_volume(),
        1.0,
        "capture continues outside the viewport"
    );
    frame(-100.0, 1000.0, false, true, false, false);
    assert!(
        recorder.calls.borrow().iter().any(|call| matches!(call,
        UiCall::TextAt { s, .. } if s == "音量设置保存失败")),
        "{:?}",
        recorder.calls.borrow()
    );

    frame(1150.0, 209.25, true, false, true, false);
    assert_eq!(service.sound_volume(), 0.75);
    frame(1150.0, 1000.0, false, false, true, false);
    assert_eq!(
        service.sound_volume(),
        0.0,
        "effects increase upward, unlike music"
    );
    frame(1150.0, 1000.0, false, true, false, false);
    assert_eq!(service.music_volume(), 1.0);
    frame(1150.0, 151.0, true, false, true, true);
    assert_eq!(
        service.sound_volume(),
        0.0,
        "confirmation dialogs disable sliders"
    );
    frame(400.0, 10.0, true, false, true, false);
    frame(1150.0, 151.0, false, false, true, false);
    assert_eq!(
        service.sound_volume(),
        0.0,
        "a drag cannot begin outside the control"
    );
}

#[test]
fn system_audio_persists_on_release_not_during_drag() {
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/test-data")
        .join(format!("pal3-audio-ui-{}.toml", std::process::id()));
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    assert!(!path.exists());
    let service = Pal3MenuState::create_with_audio_config_path(
        Rc::new(RefCell::new(PersistentState::new("audio-ui-test".into()))),
        Some(Rc::new(menu_data())),
        Arc::new(Pal3AudioMix::new(0.25, 0.75)),
        path.clone(),
    );
    let (recorder, ui) = RecordingUiHost::create();
    recorder.set_display_size(800, 600);
    let atlas = ComRc::<IPal3UiAtlas>::from_object(TestAtlas);

    let mut audio = AudioControls::default();
    let c = Canvas::fitted(&ui, Some(&atlas)).unwrap();
    audio.paint(
        &c,
        &service,
        Pointer {
            x: 708.,
            y: 200.,
            press: true,
            release: false,
            down: true,
        },
        false,
        &mut None,
    );
    assert_ne!(service.music_volume(), 0.25);
    assert_eq!(service.sound_volume(), 0.75);
    assert!(!path.exists(), "drag frames must not write configuration");

    audio.paint(
        &c,
        &service,
        Pointer {
            x: 708.,
            y: 200.,
            press: false,
            release: true,
            down: false,
        },
        false,
        &mut None,
    );
    assert!(path.exists(), "releasing the slider persists the live mix");
    std::fs::remove_file(path).unwrap();
}

#[test]
fn system_menu_keeps_slider_capture_and_requires_confirmation_to_return_to_menu() {
    let (recorder, ui) = RecordingUiHost::create();
    recorder.set_display_size(1600, 600);
    let service = Pal3MenuState::create_with_audio(
        Rc::new(RefCell::new(PersistentState::new(
            "system-menu-test".into(),
        ))),
        Some(Rc::new(menu_data())),
        Arc::new(Pal3AudioMix::new(0.25, 0.75)),
    );
    let atlas = ComRc::<IPal3UiAtlas>::from_object(TestAtlas);
    let menu = RefCell::new(Menu::default());
    let frame = |x: f64, y: f64, press: bool, release: bool, down: bool| {
        recorder.calls.borrow_mut().clear();
        let c = Canvas::fitted(&ui, Some(&atlas)).unwrap();
        menu.borrow_mut().paint(
            &c,
            &service,
            Pointer {
                x: (x - c.x) / c.scale,
                y: (y - c.y) / c.scale,
                press,
                release,
                down,
            },
        )
    };
    let click = |x, y| {
        frame(x, y, true, false, true);
        frame(x, y, false, true, false);
    };
    let requested_exit = || {
        service
            .inner::<Pal3MenuState>()
            .take_requested_return_to_menu()
    };
    click(1100.0, 570.0);
    frame(1108.0, 134.25, true, false, true);
    frame(1108.0, 270.75, false, false, true);
    assert_eq!(
        service.music_volume(),
        0.75,
        "the full menu must retain capture between frames"
    );
    frame(-100.0, 1000.0, false, true, false);
    assert_eq!(service.music_volume(), 1.0);
    frame(1150.0, 209.25, true, false, true);
    frame(1150.0, 345.75, false, false, true);
    assert_eq!(service.sound_volume(), 0.25);
    frame(1150.0, 345.75, false, true, false);
    assert_eq!(service.music_volume(), 1.0);
    frame(0.0, 0.0, false, false, false);
    assert!(recorder.calls.borrow().iter().any(|call| matches!(call,
        UiCall::ImageRect { texture_com_id, x0, y0, x1, y1, .. }
            if *texture_com_id == sprite_id("ui/GameMainUI/System/ExitGame0.tga")
            && (*x0, *y0, *x1, *y1) == (1096.0, 456.0, 1169.0, 531.0))));
    click(1130.0, 490.0);
    assert!(
        !requested_exit(),
        "the exit button must only open a confirmation"
    );
    assert!(recorder.calls.borrow().iter().any(|call| matches!(call,
        UiCall::TextAt { s, .. } if s.contains("未保存的进度将丢失"))));
    for (name, expected) in [
        ("DlgBackground.tga", (650.0, 200.0, 958.0, 309.0)),
        ("Yes0.tga", (676.0, 277.0, 766.0, 303.0)),
        ("No0.tga", (842.0, 277.0, 932.0, 303.0)),
    ] {
        assert!(
            recorder.calls.borrow().iter().any(|call| matches!(call,
            UiCall::ImageRect { texture_com_id, x0, y0, x1, y1, .. }
                if *texture_com_id == sprite_id(&format!("ui/GameMainUI/MUIDialog/Normal/{name}"))
                && (*x0, *y0, *x1, *y1) == expected)),
            "{name}"
        );
    }
    assert!(
        !recorder.calls.borrow().iter().any(|call| matches!(call,
        UiCall::TextAt { s, .. } if s == "确定" || s == "取消")),
        "the original button sprites already contain their labels"
    );
    frame(721.0, 290.0, false, false, false);
    assert!(recorder.calls.borrow().iter().any(|call| matches!(call,
        UiCall::ImageRect { texture_com_id, .. }
            if *texture_com_id == sprite_id("ui/GameMainUI/MUIDialog/Normal/Yes1.tga"))));
    assert!(
        !recorder.calls.borrow().iter().any(|call| matches!(call,
        UiCall::ImageRect { texture_com_id, y0, .. }
            if *texture_com_id == sprite_id("ui/GameMainUI/System/Note1.tga")
                || (*texture_com_id == sprite_id("ui/GameMainUI/System/Note2.tga")
                    && *y0 != 40.))),
        "a modal must not hover or press the save row underneath"
    );
    recorder.set_mouse_wheel(-1.0);
    frame(721.0, 290.0, false, false, false);
    recorder.set_mouse_wheel(0.0);
    assert!(
        recorder.calls.borrow().iter().any(|call| matches!(call,
        UiCall::TextAt { s, .. } if s == "1 - 5 / 36")),
        "scrolling over the confirmation must not page the underlying browser"
    );
    frame(580.0, 570.0, true, false, true);
    assert!(
        !recorder.calls.borrow().iter().any(|call| matches!(call,
        UiCall::ImageRect { texture_com_id, .. }
            if *texture_com_id == sprite_id("ui/GameMainUI/Communal/StpCtl/Prop1.tga")
                || *texture_com_id == sprite_id("ui/GameMainUI/Communal/StpCtl/Prop2.tga"))),
        "the confirmation blocks toolbar hover and press feedback"
    );
    frame(580.0, 570.0, false, true, false);
    click(1150.0, 151.0);
    assert_eq!(
        service.sound_volume(),
        0.25,
        "the confirmation blocks audio input"
    );
    frame(721.0, 290.0, true, false, true);
    assert!(recorder.calls.borrow().iter().any(|call| matches!(call,
        UiCall::ImageRect { texture_com_id, .. }
            if *texture_com_id == sprite_id("ui/GameMainUI/MUIDialog/Normal/Yes2.tga"))));
    frame(800.0, 400.0, false, true, false);
    assert!(!requested_exit(), "dragging away cancels the confirm click");
    click(887.0, 290.0);
    assert!(!requested_exit(), "cancel must keep the adventure running");
    click(1130.0, 490.0);
    frame(721.0, 290.0, true, false, true);
    assert!(!requested_exit(), "press alone must not return to the menu");
    assert!(frame(721.0, 290.0, false, true, false));
    assert!(
        requested_exit(),
        "confirmed exit queues a host-side menu transition"
    );
    assert!(!requested_exit(), "the transition is drained once");
}

#[test]
fn retained_ui_acceptance_pal3_system_inspects_the_outgoing_confirmation_above_controls() {
    use radiance::ui::{UiInspectionSpace, UiRect, UiScreenId};

    let (recorder, ui) = RecordingUiHost::create();
    recorder.set_display_size(1600, 600);
    let service = Pal3MenuState::create_with_audio(
        Rc::new(RefCell::new(PersistentState::new(
            "system-inspection".into(),
        ))),
        Some(Rc::new(menu_data())),
        Arc::new(Pal3AudioMix::new(0.25, 0.75)),
    );
    let atlas = ComRc::<IPal3UiAtlas>::from_object(TestAtlas);
    let c = Canvas::fitted(&ui, Some(&atlas)).unwrap();
    let mut menu = Menu::default();
    menu.tab = 7;
    menu.browser
        .begin_adventure(service.save_slots(), false, true);
    let pointer = |x, y, edge| Pointer {
        x,
        y,
        press: edge == 1,
        release: edge == -1,
        down: edge == 1,
    };
    let mut frame = |p, inspected: bool, keys| {
        recorder.calls.borrow_mut().clear();
        menu.keys = keys;
        let mut inspection = inspected.then(|| {
            UiInspectionCollector::new(UiScreenId(2), 1, UiRect::new(0., 0., 1600., 600.), [1.; 2])
        });
        assert!(menu.paint_frame(&c, &service, p, &mut inspection));
        (
            std::mem::take(&mut *recorder.calls.borrow_mut()),
            inspection.map(UiInspectionCollector::finish),
        )
    };
    let idle = pointer(-1., -1., 0);
    let no_keys = BrowserKeys::default();
    let (plain, _) = frame(idle, false, no_keys);
    let (inspected, snapshot) = frame(idle, true, no_keys);
    assert_eq!(plain, inspected);
    let snapshot = snapshot.unwrap();
    let pick = |snapshot: &radiance::ui::UiInspectionFrame, x, y| {
        snapshot
            .pick([x, y], UiInspectionSpace::Screen)
            .map(|target| target.layer)
    };
    assert_eq!(pick(&snapshot, 1108., 135.), Some(UiLayerId(7)));
    assert_eq!(pick(&snapshot, 1130., 490.), Some(UiLayerId(6)));
    assert_eq!(pick(&snapshot, 1030., 20.), Some(UiLayerId(9)));
    assert_eq!(pick(&snapshot, 560., 570.), Some(UiLayerId(14)));

    let (_, snapshot) = frame(
        idle,
        true,
        BrowserKeys {
            confirm: true,
            ..no_keys
        },
    );
    let snapshot = snapshot.unwrap();
    assert_eq!(pick(&snapshot, 1108., 135.), None);
    assert_eq!(pick(&snapshot, 1130., 490.), None);
    assert_eq!(pick(&snapshot, 1030., 20.), None);
    assert_eq!(pick(&snapshot, 560., 570.), None);
    assert_eq!(pick(&snapshot, 721., 290.), Some(UiLayerId(5)));
    frame(
        idle,
        true,
        BrowserKeys {
            cancel: true,
            ..no_keys
        },
    );

    frame(pointer(730., 490., 1), true, no_keys);
    let (_, snapshot) = frame(pointer(730., 490., -1), true, no_keys);
    let snapshot = snapshot.unwrap();
    assert_eq!(pick(&snapshot, 1130., 490.), None);
    assert_eq!(pick(&snapshot, 721., 290.), Some(UiLayerId(8)));
    assert!(
        !service
            .inner::<Pal3MenuState>()
            .take_requested_return_to_menu()
    );

    frame(pointer(321., 290., 1), true, no_keys);
    let (_, snapshot) = frame(pointer(321., 290., -1), true, no_keys);
    assert_eq!(pick(&snapshot.unwrap(), 721., 290.), Some(UiLayerId(8)));
    assert!(
        service
            .inner::<Pal3MenuState>()
            .take_requested_return_to_menu()
    );
    let (_, snapshot) = frame(idle, true, no_keys);
    assert_eq!(pick(&snapshot.unwrap(), 1108., 135.), Some(UiLayerId(7)));
    assert!(
        !service
            .inner::<Pal3MenuState>()
            .take_requested_return_to_menu()
    );
}

#[test]
fn retained_ui_acceptance_pal3_menu_toolbar_presents_before_navigation_or_keyboard_close() {
    let harness = StatusHarness::new(Some(Rc::new(menu_data())), &[]);
    harness.recorder.set_display_size(800, 600);
    let atlas = ComRc::<IPal3UiAtlas>::from_object(TestAtlas);
    let c = Canvas::fitted(&harness.ui, Some(&atlas)).unwrap();
    let mut menu = Menu {
        tab: 1,
        ..Menu::default()
    };
    let press = Pointer {
        x: 700.,
        y: 570.,
        press: true,
        down: true,
        release: false,
    };
    let release = Pointer {
        press: false,
        down: false,
        release: true,
        ..press
    };
    let has_art = |name: &str| {
        harness.recorder.calls.borrow().iter().any(|call| {
            matches!(call, UiCall::ImageRect { texture_com_id, .. }
            if *texture_com_id == sprite_id(&format!("{TOOLBAR}{name}.tga")))
        })
    };
    assert!(menu.paint(&c, &harness.game, press));
    assert_eq!(menu.tab, 1);
    harness.recorder.calls.borrow_mut().clear();
    assert!(menu.paint(&c, &harness.game, release));
    assert_eq!(menu.tab, 7);
    assert!(has_art("UnProp"));
    assert!(!has_art("UnSystem"));

    harness.recorder.calls.borrow_mut().clear();
    menu.keys.cancel = true;
    assert!(!menu.paint(&c, &harness.game, release));
    assert_eq!(menu.tab, 7);
    assert!(has_art("UnSystem"));
}

struct TestSprite(i32);
radiance_scripting::ComObject_Sprite!(crate::openpal3::ui::menu::tests::TestSprite);
impl ISpriteImpl for TestSprite {
    fn com_id(&self) -> i32 {
        self.0
    }
    fn width(&self) -> i32 {
        let base = "/basedata/basedata/ui/Loading/loading_";
        if [1, 2]
            .iter()
            .any(|i| self.0 == sprite_id(&format!("{base}{i}.tga")))
        {
            512
        } else if [3, 5]
            .iter()
            .any(|i| self.0 == sprite_id(&format!("{base}{i}.tga")))
        {
            128
        } else {
            256
        }
    }
    fn height(&self) -> i32 {
        let base = "/basedata/basedata/ui/Loading/loading_";
        if self.0 == sprite_id("/basedata/basedata/ui/combat/dialog.tga") {
            128
        } else if self.0 == sprite_id(&format!("{base}2.tga")) {
            8
        } else if [3, 5]
            .iter()
            .any(|i| self.0 == sprite_id(&format!("{base}{i}.tga")))
        {
            64
        } else {
            32
        }
    }
    fn u0(&self) -> f32 {
        0.125
    }
    fn v0(&self) -> f32 {
        0.25
    }
    fn u1(&self) -> f32 {
        0.75
    }
    fn v1(&self) -> f32 {
        0.875
    }
}

struct TestSprites;
radiance_scripting::ComObject_SpriteService!(crate::openpal3::ui::menu::tests::TestSprites);
impl ISpriteServiceImpl for TestSprites {
    fn load_sprite(&self, path: &str) -> Option<ComRc<ISprite>> {
        Some(ComRc::from_object(TestSprite(sprite_id(path))))
    }

    fn load_atlas_page(&self, _: &str) -> Option<ComRc<IAtlasPage>> {
        None
    }
}

fn sprite_id(name: &str) -> i32 {
    (name.bytes().fold(17u32, |hash, byte| {
        hash.wrapping_mul(31).wrapping_add(byte as u32)
    }) & 0x7fffffff) as i32
}

struct TestAtlas;
ComObject_Pal3UiAtlas!(crate::openpal3::ui::menu::tests::TestAtlas);

struct MovieGalleryUnlocks;
struct MinigameGalleryUnlocks;
ComObject_Pal3MovieGallery!(crate::openpal3::ui::menu::tests::MovieGalleryUnlocks);
ComObject_Pal3MinigameGallery!(crate::openpal3::ui::menu::tests::MinigameGalleryUnlocks);

impl crate::openpal3::comdef::IPal3MovieGalleryImpl for MovieGalleryUnlocks {
    fn unlocked(&self, index: i32) -> bool {
        matches!(index, 0 | 2 | 16)
    }

    fn title(&self, _: i32) -> &str {
        "Movie title"
    }
}

impl crate::openpal3::comdef::IPal3MinigameGalleryImpl for MinigameGalleryUnlocks {
    fn unlocked(&self, index: i32) -> bool {
        matches!(index, 0 | 2)
    }

    fn description(&self, index: i32) -> &str {
        if index == 0 {
            "First minigame\nDescription"
        } else {
            "Other minigame"
        }
    }
}

#[test]
fn galleries_navigate_sparse_tiles_without_activating_locked_or_uncaptured_tiles() {
    use super::super::gallery::{Gallery, GalleryAction, Snapshot};
    use radiance::ui::{UiInputFrame, UiPadInput, UiPointer, UiRect};
    use radiance_scripting::services::ui_host_recording::{RecordingUiHost, UiCall};

    let (recorder, ui) = RecordingUiHost::create();
    let viewport = UiRect::new(0., 0., 800., 600.);
    let atlas = ComRc::<IPal3UiAtlas>::from_object(TestAtlas);
    for (snapshot, locked, unlocked) in [
        (
            Snapshot::Movies(ComRc::from_object(MovieGalleryUnlocks)),
            [150., 80.],
            [240., 80.],
        ),
        (
            Snapshot::Minigames(ComRc::from_object(MinigameGalleryUnlocks)),
            [300., 200.],
            [560., 200.],
        ),
    ] {
        let minigames = matches!(snapshot, Snapshot::Minigames(_));
        let mut gallery = Gallery::default();
        gallery.begin(snapshot);
        let mut paint = |pointer, pad| {
            let action = gallery.paint(
                &ui,
                &atlas,
                viewport,
                1.,
                UiInputFrame {
                    pointer,
                    pad,
                    ..Default::default()
                },
                false,
            );
            (action, gallery.selected)
        };
        let idle = UiPadInput::default();
        let mouse = |pos, down, clicked| UiPointer::new(pos, down, clicked);
        let parked = mouse(unlocked, false, false);
        assert!(matches!(
            paint(mouse(locked, true, true), idle).0,
            GalleryAction::None
        ));
        assert!(matches!(paint(parked, idle).0, GalleryAction::None));
        assert!(matches!(
            paint(
                parked,
                UiPadInput {
                    confirm: true,
                    ..idle
                }
            ),
            (GalleryAction::Play, 2)
        ));
        recorder.calls.borrow_mut().clear();
        assert!(matches!(
            paint(
                parked,
                UiPadInput {
                    direction: [-1, 0],
                    ..idle
                }
            )
            .0,
            GalleryAction::None
        ));
        if minigames {
            let calls = recorder.calls.borrow();
            assert!(calls.iter().any(
                |call| matches!(call, UiCall::ImageRect { texture_com_id, .. }
                if *texture_com_id == sprite_id("ui/menu/bbty/sdcty.tga"))
            ));
            assert!(!calls.iter().any(
                |call| matches!(call, UiCall::ImageRect { texture_com_id, .. }
                if *texture_com_id == sprite_id("ui/menu/bbty/hx.tga"))
            ));
            let lines = calls
                .iter()
                .filter_map(|call| match call {
                    UiCall::TextAt { x, y, s, .. } => Some((*x, *y, s.as_str())),
                    _ => None,
                })
                .collect::<Vec<_>>();
            assert_eq!(
                lines,
                [(192., 66., "First minigame"), (192., 84., "Description")]
            );
            assert!(calls.iter().any(|call| matches!(
                call,
                UiCall::ClipRect {
                    x0: 192.,
                    y0: 66.,
                    x1: 620.,
                    y1: 148.
                }
            )));
            assert_eq!(
                calls
                    .iter()
                    .filter(|call| matches!(call, UiCall::FillRect { r: 1., g: 0.86, .. }))
                    .count(),
                4
            );
        }
        assert!(matches!(
            paint(
                parked,
                UiPadInput {
                    confirm: true,
                    ..idle
                }
            ),
            (GalleryAction::Play, 0)
        ));
        assert!(matches!(
            paint(parked, UiPadInput { back: true, ..idle }).0,
            GalleryAction::Return { clicked: false }
        ));
    }
}

impl IPal3UiAtlasImpl for TestAtlas {
    fn has_sprite(&self, _: &str) -> bool {
        true
    }
    fn sprite(&self, name: &str) -> Option<ComRc<ISprite>> {
        Some(ComRc::from_object(TestSprite(sprite_id(name))))
    }
    fn has_position(&self, _: &str) -> bool {
        false
    }
    fn pos_x(&self, _: &str) -> i32 {
        0
    }
    fn pos_y(&self, _: &str) -> i32 {
        0
    }
    fn native_width(&self) -> i32 {
        800
    }
    fn native_height(&self) -> i32 {
        600
    }
}

fn menu_data() -> StatsData {
    menu_data_with_items(&[
        (42, "Medicine", 1),
        (43, "Second", 1),
        (82201, "Weapon", 11),
    ])
}

fn menu_data_with_items(items: &[(u32, &str, u8)]) -> StatsData {
    menu_data_with_scopes(items, &[])
}

fn menu_data_with_scopes(items: &[(u32, &str, u8)], party_items: &[u32]) -> StatsData {
    let mut database = vec![0u8; 0xa0 + items.len() * 800];
    let magic = b"__PAL(Softstar_Ltd: Cool_J)_GameDataBase_OutFile__";
    database[..magic.len()].copy_from_slice(magic);
    database[0x90..0x94].copy_from_slice(&0xa0u32.to_le_bytes());
    database[0x94..0x98].copy_from_slice(&(items.len() as u32).to_le_bytes());
    for (index, (id, name, category)) in items.iter().enumerate() {
        let record = &mut database[0xa0 + index * 800..0xa0 + (index + 1) * 800];
        record[..4].copy_from_slice(&id.to_le_bytes());
        record[4..4 + name.len()].copy_from_slice(name.as_bytes());
        record[0x60..0x6c].copy_from_slice(b"$Description");
        record[0x260..0x264].copy_from_slice(&17i32.to_le_bytes());
        record[0x264] = *category;
        if *category == 1 {
            record[0x275] = if party_items.contains(id) { 2 } else { 1 };
            record[0x276] = 3;
            record[0x284..0x286].copy_from_slice(&20i16.to_le_bytes());
        }
        record[0x267] = 1;
        if *id == 9001 {
            record[0x28a..0x28c].copy_from_slice(&9i16.to_le_bytes());
        }
    }
    let combat = format!(
        "[Level]\n{}",
        (1..=99)
            .map(|level| format!("{level}={}\n", (level - 1) * 100))
            .collect::<String>()
    );
    StatsData::load(&database, &combat).unwrap()
}

#[test]
fn explicit_menu_actions_target_items_and_transfer_equipment_only_on_release() {
    let (recorder, ui) = RecordingUiHost::create();
    recorder.set_display_size(800, 600);
    let data = Rc::new(menu_data_with_items(&[
        (42, "Medicine", 1),
        (43, "Other", 1),
        (82201, "Old weapon", 11),
        (9001, "New weapon", 11),
    ]));
    let state = Rc::new(RefCell::new(PersistentState::new("test".into())));
    {
        let mut state = state.borrow_mut();
        state.party_mut().set_in_team(1, true);
        state.stats_mut().set_resource(0, Resource::Hp, 12, &data);
        state.add_item(42, 2, &data);
        state.add_item(43, 1, &data);
        state.add_item(9001, 1, &data);
    }
    let service = Pal3MenuState::create(state.clone(), Some(data.clone()));
    let atlas = ComRc::<IPal3UiAtlas>::from_object(TestAtlas);
    let menu = RefCell::new(Menu::default());
    let frame = |x: f64, y: f64, press: bool, release: bool, down: bool| {
        recorder.calls.borrow_mut().clear();
        let c = Canvas::fitted(&ui, Some(&atlas)).unwrap();
        menu.borrow_mut().paint(
            &c,
            &service,
            Pointer {
                x: (x - c.x) / c.scale,
                y: (y - c.y) / c.scale,
                press,
                release,
                down,
            },
        )
    };
    let click = |x, y| {
        frame(x, y, true, false, true);
        frame(x, y, false, true, false);
    };
    click(180.0, 570.0);
    frame(0.0, 0.0, false, false, false);
    click(300.0, 205.0);
    assert_eq!(
        state.borrow().stats().character(0).unwrap().current().hp,
        12
    );
    frame(300.0, 505.0, true, false, true);
    assert_eq!(state.borrow().inventory().quantity(42), 2);
    frame(300.0, 505.0, false, true, false);
    assert_eq!(
        state.borrow().inventory().quantity(42),
        2,
        "arming requires an explicit target"
    );
    click(740.0, 210.0);
    assert_eq!(
        state.borrow().inventory().quantity(42),
        2,
        "full target must not consume"
    );
    click(740.0, 100.0);
    assert_eq!(
        state.borrow().stats().character(0).unwrap().current().hp,
        32
    );
    assert_eq!(state.borrow().inventory().quantity(42), 1);
    click(740.0, 100.0);
    assert_eq!(
        state.borrow().inventory().quantity(42),
        1,
        "one action cannot repeat"
    );

    // A different item becoming selected between press/release cancels the action.
    frame(300.0, 505.0, true, false, true);
    state.borrow_mut().remove_item(42, &data);
    frame(300.0, 505.0, false, true, false);
    click(740.0, 100.0);
    assert_eq!(state.borrow().inventory().quantity(43), 1);
    assert_eq!(
        state.borrow().stats().character(0).unwrap().current().hp,
        32
    );

    click(740.0, 210.0);
    click(268.0, 570.0);
    frame(0.0, 0.0, false, false, false);
    click(740.0, 210.0);
    click(300.0, 205.0);
    assert_eq!(
        state.borrow().stats().character(1).unwrap().equipment()[5],
        Some(82201)
    );
    frame(300.0, 505.0, true, false, true);
    assert_eq!(state.borrow().inventory().quantity(9001), 1);
    frame(300.0, 505.0, false, true, false);
    assert_eq!(
        state.borrow().stats().character(1).unwrap().equipment()[5],
        Some(9001)
    );
    assert_eq!(
        state.borrow().stats().attributes(1, &data).unwrap().attack,
        37
    );
    assert!(!state.borrow().inventory().contains(9001));
    assert_eq!(state.borrow().inventory().quantity(82201), 1);
    click(300.0, 505.0);
    assert_eq!(
        state.borrow().stats().character(1).unwrap().equipment()[5],
        Some(9001)
    );
    assert!(!state.borrow().inventory().contains(9001));
    assert_eq!(state.borrow().inventory().quantity(82201), 1);
}

#[test]
fn inventory_and_equipment_buttons_play_select_only_on_completed_click() {
    for title in [crate::GameType::PAL3, crate::GameType::PAL3A] {
        let native = StatusHarness::new(Some(Rc::new(menu_data().with_game_for_test(title))), &[]);
        native.recorder.set_display_size(800, 600);
        let atlas = ComRc::<IPal3UiAtlas>::from_object(TestAtlas);
        let c = Canvas::fitted(&native.ui, Some(&atlas)).unwrap();
        let host = native.game.inner::<Pal3MenuState>();
        for (tab, x, y) in [
            (1, 330., 150.),
            (1, 390., 530.),
            (2, 340., 150.),
            (2, 390., 530.),
            (2, 470., 36.),
        ] {
            let mut menu = Menu {
                tab,
                ..Menu::default()
            };
            let mut draw = |x, y, down, press, release| {
                let p = Pointer {
                    x,
                    y,
                    down,
                    press,
                    release,
                };
                menu.paint(&c, &native.game, p);
                host.take_menu_sounds()
            };
            assert!(draw(x, y, false, false, false).is_empty());
            assert!(draw(x, y, true, true, false).is_empty());
            assert!(draw(x, y, true, false, false).is_empty());
            assert!(draw(0., 0., false, false, true).is_empty());
            assert!(draw(x, y, true, true, false).is_empty());
            assert_eq!(
                draw(x, y, false, false, true),
                ["wa001"],
                "{title:?} tab {tab} at ({x}, {y})"
            );
            assert!(draw(x, y, false, false, false).is_empty());
        }
        let mut menu = Menu {
            tab: 1,
            native_targeting: true,
            ..Menu::default()
        };
        menu.paint_list(
            &c,
            &native.game,
            Pointer {
                x: 390.,
                y: 530.,
                down: true,
                press: true,
                release: false,
            },
            &mut None,
        );
        assert!(host.take_menu_sounds().is_empty());
        menu.paint_list(
            &c,
            &native.game,
            Pointer {
                x: 390.,
                y: 530.,
                down: false,
                press: false,
                release: true,
            },
            &mut None,
        );
        assert_eq!(host.take_menu_sounds(), ["wa004"]);
        assert_eq!(menu.item_sort, 0);
    }
}

#[test]
fn ineligible_equipment_second_press_plays_the_title_specific_cue() {
    for (title, cue) in [
        (crate::GameType::PAL3, "wa004"),
        (crate::GameType::PAL3A, "wa003"),
    ] {
        let native = StatusHarness::new(
            Some(Rc::new(menu_data().with_game_for_test(title))),
            &[82201],
        );
        native.recorder.set_display_size(800, 600);
        let atlas = ComRc::<IPal3UiAtlas>::from_object(TestAtlas);
        let c = Canvas::fitted(&native.ui, Some(&atlas)).unwrap();
        let host = native.game.inner::<Pal3MenuState>();
        let mut menu = Menu {
            tab: 2,
            role: 2,
            ..Menu::default()
        };
        assert!(!native.game.can_equip_item(2, 5, 82201));
        let mut draw = |now, down, press, release| {
            menu.tick(now, down);
            menu.paint_equipment(
                &c,
                &native.game,
                Pointer {
                    x: 300.,
                    y: 208.,
                    down,
                    press,
                    release,
                },
            );
            host.take_menu_sounds()
        };
        let worn = native.game.equipment_item(2, 5);
        assert!(draw(1000, true, true, false).is_empty());
        assert!(draw(1010, false, false, true).is_empty());
        assert_eq!(draw(1020, true, true, false), [cue]);
        assert!(draw(1030, true, false, false).is_empty());
        assert!(draw(1040, false, false, true).is_empty());
        assert_eq!(native.game.equipment_item(2, 5), worn);
        assert_eq!(native.state.borrow().inventory().quantity(82201), 3);
    }
}

#[test]
fn equipment_list_second_press_swaps_the_selected_slot_in_both_titles() {
    for title in [crate::GameType::PAL3, crate::GameType::PAL3A] {
        for (slot, kind, slot_x, slot_y) in [
            (5, 11, 380., 40.),
            (0, 7, 470., 36.),
            (1, 8, 470., 16.),
            (2, 9, 470., 56.),
            (3, 10, 470., 76.),
            (4, 10, 470., 96.),
        ] {
            let data = Rc::new(
                menu_data_with_items(&[
                    (9000, "Previous", kind),
                    (9001, "Candidate", kind),
                    (9002, "Other", kind),
                ])
                .with_game_for_test(title),
            );
            let native = StatusHarness::new(Some(data.clone()), &[]);
            native.recorder.set_display_size(800, 600);
            {
                let mut state = native.state.borrow_mut();
                state.stats_mut().set_equipment(1, slot, Some(9000), &data);
                state.inventory_mut().add_stack(9001, 1);
                state.inventory_mut().add_stack(9002, 1);
            }
            let atlas = ComRc::<IPal3UiAtlas>::from_object(TestAtlas);
            let c = Canvas::fitted(&native.ui, Some(&atlas)).unwrap();
            let mut menu = Menu {
                tab: 2,
                role: 1,
                ..Menu::default()
            };
            let mut frame = |now, x, y, down, press, release| {
                menu.tick(now, down);
                menu.paint_equipment(
                    &c,
                    &native.game,
                    Pointer {
                        x,
                        y,
                        down,
                        press,
                        release,
                    },
                );
            };
            let equipped = || native.game.equipment_item(1, slot as i32);
            let host = native.game.inner::<Pal3MenuState>();
            frame(1000, slot_x, slot_y, true, true, false);
            frame(1010, slot_x, slot_y, false, false, true);
            assert_eq!(host.take_menu_sounds(), ["wa001"]);
            frame(1120, 300., 208., false, false, false);
            frame(1130, 300., 208., true, true, false);
            frame(1140, 300., 208., false, false, true);
            assert_eq!(equipped(), 9000, "{title:?} slot {slot}: first click");
            assert!(host.take_menu_sounds().is_empty());
            frame(1150, 300., 208., true, true, false);
            assert_eq!(equipped(), 9001, "{title:?} slot {slot}: second press");
            assert_eq!(host.take_menu_sounds(), ["wa002"]);
            frame(1160, 300., 208., true, false, false);
            frame(1170, 300., 208., false, false, true);
            assert_eq!(equipped(), 9001, "{title:?} slot {slot}: hold/release");
            assert!(host.take_menu_sounds().is_empty());
            let state = native.state.borrow();
            assert_eq!(state.inventory().quantity(9000), 1);
            assert_eq!(state.inventory().quantity(9001), 0);
            assert_eq!(state.inventory().quantity(9002), 1);
        }
    }
}

#[test]
fn right_clicking_worn_equipment_returns_only_that_item_to_the_bag() {
    for title in [crate::GameType::PAL3, crate::GameType::PAL3A] {
        for (slot, kind, x, y) in [
            (5, 11, 380., 40.),
            (0, 7, 470., 36.),
            (1, 8, 470., 16.),
            (2, 9, 470., 56.),
            (3, 10, 470., 76.),
            (4, 10, 470., 96.),
        ] {
            let data = Rc::new(
                menu_data_with_items(&[(9000, "Worn", kind), (9001, "Bag item", kind)])
                    .with_game_for_test(title),
            );
            let native = StatusHarness::new(Some(data.clone()), &[]);
            native.recorder.set_display_size(800, 600);
            {
                let mut state = native.state.borrow_mut();
                state.stats_mut().set_equipment(1, slot, Some(9000), &data);
                state.inventory_mut().add_stack(9001, 1);
            }
            let atlas = ComRc::<IPal3UiAtlas>::from_object(TestAtlas);
            let c = Canvas::fitted(&native.ui, Some(&atlas)).unwrap();
            let mut menu = Menu {
                tab: 2,
                role: 1,
                from_bag: true,
                item: 9001,
                list_cursor: 0,
                ..Menu::default()
            };
            let mut frame = |x, y, right_press, press, release| {
                native.recorder.mouse_clicked_buttons.borrow_mut()[1] = right_press;
                assert!(menu.paint(
                    &c,
                    &native.game,
                    Pointer {
                        x,
                        y,
                        down: press,
                        press,
                        release,
                    },
                ));
            };
            let worn = || native.game.equipment_item(1, slot as i32);
            let host = native.game.inner::<Pal3MenuState>();
            frame(300., 208., true, false, false);
            assert_eq!(worn(), 9000, "{title:?} slot {slot}: bag click");
            assert!(host.take_menu_sounds().is_empty());
            frame(x, y, false, true, false);
            frame(x, y, false, false, true);
            assert_eq!(worn(), 9000, "{title:?} slot {slot}: left-click previews");
            assert_eq!(host.take_menu_sounds(), ["wa001"]);
            frame(300., 504., false, true, false);
            frame(300., 504., false, false, true);
            assert_eq!(worn(), 9000, "{title:?} slot {slot}: no left-click removal");
            assert!(host.take_menu_sounds().is_empty());
            frame(x, y, true, false, false);
            assert_eq!(worn(), 0, "{title:?} slot {slot}: worn slot click");
            assert_eq!(host.take_menu_sounds(), ["wa002"]);
            frame(x, y, false, false, false);
            assert!(host.take_menu_sounds().is_empty());
            frame(x, y, true, false, false);
            assert!(host.take_menu_sounds().is_empty());
            assert!(menu.feedback.is_empty());
            let state = native.state.borrow();
            assert_eq!(state.inventory().quantity(9000), 1);
            assert_eq!(state.inventory().quantity(9001), 1);
        }
    }
}

#[test]
fn native_inventory_click_clock_matches_polled_release_boundaries() {
    for (idle, expected) in [(99, true), (100, true), (101, false)] {
        for hold in [10, 1000] {
            let menu = RefCell::new(Menu::default());
            let tick = |now, down| {
                menu.borrow_mut().tick(now, down);
                menu.borrow().second_click
            };
            assert!(!tick(1000, false));
            assert!(!tick(1010, true));
            tick(1010 + hold, false);
            tick(1010 + hold + idle, false);
            assert_eq!(tick(1011 + hold + idle, true), expected);
            assert_eq!(
                tick(1020 + hold + idle, true),
                false,
                "holding never repeats a click"
            );
        }
    }
    let menu = RefCell::new(Menu::default());
    let tick = |now, down| {
        menu.borrow_mut().tick(now, down);
        menu.borrow().second_click
    };
    tick(2147483600, false);
    tick(2147483610, true);
    tick(2147483620, false);
    assert_eq!(
        tick(20, true),
        true,
        "the clock wraps without losing the click cycle"
    );
    tick(30, false);
    assert_eq!(
        tick(500, true),
        true,
        "a third click remains second-state; expiry is polled only while released"
    );
}

#[test]
fn retained_ui_acceptance_pal3_inventory_replay_and_row_rebinding() {
    use radiance::ui::{UiInspectionSpace, UiRect};

    let (recorder, ui) = RecordingUiHost::create();
    recorder.set_display_size(1600, 600);
    let data = Rc::new(menu_data_with_scopes(
        &[(42, "Medicine", 1), (43, "Other", 1)],
        &[],
    ));
    let state = Rc::new(RefCell::new(PersistentState::new("inventory-rows".into())));
    state.borrow_mut().add_item(42, 3, &data);
    state.borrow_mut().add_item(43, 2, &data);
    let game = Pal3MenuState::create(state, Some(data));
    let atlas = ComRc::<IPal3UiAtlas>::from_object(TestAtlas);
    let c = Canvas::fitted(&ui, Some(&atlas)).unwrap();
    let mut menu = Menu {
        tab: 1,
        ..Menu::default()
    };
    let indices = menu.inventory_indices(&game);
    assert_eq!(indices.len(), 2);
    let press = Pointer {
        x: 300.,
        y: 208.,
        press: true,
        release: false,
        down: true,
    };
    let release = Pointer {
        press: false,
        release: true,
        down: false,
        ..press
    };
    let (rows, action) = menu.prepare_inventory_rows(&c, &game, press, &indices);
    assert!(action.is_none());
    let mut capture = Some(UiInspectionCollector::new(
        UiScreenId(3),
        1,
        UiRect::new(0., 0., 1600., 600.),
        [1.; 2],
    ));
    rows.present(&c, &mut None, (1, "Inventory items", false));
    let plain = std::mem::take(&mut *recorder.calls.borrow_mut());
    rows.present(&c, &mut capture, (1, "Inventory items", false));
    assert_eq!(plain, std::mem::take(&mut *recorder.calls.borrow_mut()));
    let snapshot = capture.unwrap().finish();
    assert_eq!(
        snapshot
            .pick([700., 208.], UiInspectionSpace::Screen)
            .unwrap()
            .binding,
        Some(game.inventory_item(indices[0]) as u64)
    );
    assert!(
        snapshot
            .pick([700., 256.], UiInspectionSpace::Screen)
            .is_none()
    );
    drop(rows);

    let rebound = [indices[1], indices[0]];
    assert!(
        menu.prepare_inventory_rows(&c, &game, release, &rebound)
            .1
            .is_none()
    );
    assert!(
        menu.prepare_inventory_rows(&c, &game, press, &rebound)
            .1
            .is_none()
    );
    assert!(matches!(
        menu.prepare_inventory_rows(&c, &game, release, &rebound).1,
        Some(InventoryRowAction::Select { index: 0, item }) if item == game.inventory_item(rebound[0])
    ));
}

#[test]
fn retained_ui_acceptance_pal3_inventory_scroll_capture_and_sort_settlement() {
    use radiance::ui::{UiInspectionSpace, UiRect};

    let (recorder, ui) = RecordingUiHost::create();
    recorder.set_display_size(1600, 600);
    let items: Vec<_> = (40..55).map(|item| (item, "Medicine", 1)).collect();
    let data = Rc::new(menu_data_with_scopes(&items, &[]));
    let state = Rc::new(RefCell::new(PersistentState::new(
        "inventory-controls".into(),
    )));
    for item in 40..55 {
        assert!(state.borrow_mut().add_item(item, 1, &data));
    }
    let game = Pal3MenuState::create(state, Some(data));
    let atlas = ComRc::<IPal3UiAtlas>::from_object(TestAtlas);
    let c = Canvas::fitted(&ui, Some(&atlas)).unwrap();
    let mut menu = Menu {
        tab: 1,
        ..Menu::default()
    };
    let frame = |menu: &mut Menu, x, y, edge, inspect: bool| {
        let p = Pointer {
            x,
            y,
            press: edge == 1,
            release: edge == -1,
            down: edge > 0,
        };
        let mut capture = inspect.then(|| {
            UiInspectionCollector::new(UiScreenId(3), 1, UiRect::new(0., 0., 1600., 600.), [1.; 2])
        });
        menu.paint_inventory(&c, &game, p, &mut capture);
        (
            menu.page,
            menu.item_sort,
            capture.map(UiInspectionCollector::finish),
        )
    };
    assert_eq!(menu.inventory_indices(&game).len(), 15);
    let (_, _, snapshot) = frame(&mut menu, 0., 0., 0, true);
    let snapshot = snapshot.unwrap();
    assert_eq!(
        snapshot
            .layers
            .iter()
            .map(|layer| layer.name.as_str())
            .collect::<Vec<_>>(),
        [
            "Inventory chrome",
            "Inventory categories",
            "Inventory scrolling",
            "Inventory grid",
            "Inventory items",
            "Inventory sorting",
            "Inventory details",
            "Inventory action"
        ],
    );
    for (point, layer) in [
        ([475., 50.], 9),
        ([460., 190.], 10),
        ([720., 133.], 2),
        ([945., 400.], 3),
        ([790., 530.], 4),
    ] {
        assert_eq!(
            snapshot
                .pick(point, UiInspectionSpace::Screen)
                .unwrap()
                .layer,
            UiLayerId(layer)
        );
    }

    assert_eq!(frame(&mut menu, 545., 460., 1, false).0, 0);
    assert_eq!(frame(&mut menu, 545., 460., -1, false).0, 1);
    assert_eq!(frame(&mut menu, 545., 250., 1, false).0, 0);
    assert_eq!(frame(&mut menu, 650., 510., 2, false).0, 3);
    assert_eq!(frame(&mut menu, 650., 200., -1, false).0, 3);
    assert_eq!(frame(&mut menu, 390., 530., 1, false).1, 0);
    let (page, sort, snapshot) = frame(&mut menu, 390., 530., -1, true);
    let snapshot = snapshot.unwrap();
    let sort_nodes = &snapshot
        .layers
        .iter()
        .find(|layer| layer.name == "Inventory sorting")
        .unwrap()
        .trees[0]
        .nodes;
    assert_eq!((page, sort), (0, 1));
    assert!(sort_nodes[0].selected);
    assert!(!sort_nodes[1].selected);
    let (_, _, snapshot) = frame(&mut menu, 0., 0., 0, true);
    assert!(
        snapshot
            .unwrap()
            .layers
            .iter()
            .find(|layer| layer.name == "Inventory sorting")
            .unwrap()
            .trees[0]
            .nodes[1]
            .selected
    );

    recorder.set_mouse_wheel(-3.);
    assert_eq!(frame(&mut menu, 300., 250., 0, false).0, 1);
    recorder.set_mouse_wheel(0.);
    frame(&mut menu, 330., 140., 1, false);
    assert_eq!(menu.category, 0);
    let (page, _, snapshot) = frame(&mut menu, 330., 140., -1, true);
    assert_eq!((page, menu.category), (0, 1));
    assert_eq!(
        snapshot
            .unwrap()
            .pick([700., 208.], UiInspectionSpace::Screen)
            .map(|target| target.layer),
        Some(UiLayerId(13)),
    );
}

#[test]
fn retained_ui_acceptance_pal3_inventory_rejects_rebound_action_and_party_releases() {
    use radiance::ui::{UiInspectionSpace, UiRect};

    let (recorder, ui) = RecordingUiHost::create();
    recorder.set_display_size(1600, 600);
    let data = Rc::new(menu_data_with_scopes(
        &[(42, "Medicine", 1), (43, "Other", 1)],
        &[],
    ));
    let state = Rc::new(RefCell::new(PersistentState::new(
        "inventory-targeting".into(),
    )));
    {
        let mut state = state.borrow_mut();
        state.party_mut().set_in_team(1, true);
        state.stats_mut().set_resource(0, Resource::Hp, 12, &data);
        assert!(state.add_item(42, 1, &data));
        assert!(state.add_item(43, 1, &data));
    }
    let game = Pal3MenuState::create(state.clone(), Some(data));
    let atlas = ComRc::<IPal3UiAtlas>::from_object(TestAtlas);
    let c = Canvas::fitted(&ui, Some(&atlas)).unwrap();
    let mut menu = Menu {
        tab: 1,
        item: 42,
        role: 0,
        ..Default::default()
    };
    let pointer = |x, y, down| Pointer {
        x,
        y,
        press: down,
        release: !down,
        down,
    };
    let mut capture = Some(UiInspectionCollector::new(
        UiScreenId(3),
        1,
        UiRect::new(0., 0., 1600., 600.),
        [1.; 2],
    ));

    assert!(has_item_target(&game, 42) && has_item_target(&game, 43));
    menu.paint_action(&c, &game, pointer(300., 500., true), &mut capture);
    menu.select_item(43);
    menu.paint_action(&c, &game, pointer(300., 500., false), &mut None);
    assert_eq!(menu.using_item, 0);
    menu.paint_action(&c, &game, pointer(300., 500., true), &mut None);
    menu.paint_action(&c, &game, pointer(300., 500., false), &mut None);
    assert_eq!(menu.using_item, 43);
    menu.paint_action(&c, &game, pointer(300., 500., true), &mut None);
    menu.paint_action(&c, &game, pointer(300., 500., false), &mut None);
    assert_eq!(menu.using_item, 0);

    assert_eq!(game.member_role(0), 0);
    menu.paint_inventory_party(&c, &game, pointer(640., 75., true), 2, &mut capture);
    state.borrow_mut().party_mut().set_in_team(0, false);
    assert_eq!(game.member_role(0), 1);
    menu.paint_inventory_party(&c, &game, pointer(640., 75., false), 1, &mut None);
    assert_eq!(menu.role, 0, "release must not select the replacement role");
    menu.paint_inventory_party(&c, &game, pointer(640., 75., true), 1, &mut None);
    menu.paint_inventory_party(&c, &game, pointer(640., 75., false), 1, &mut None);
    assert_eq!(menu.role, 1);

    let snapshot = capture.unwrap().finish();
    let pick = |point| snapshot.pick(point, UiInspectionSpace::Screen).unwrap();
    assert_eq!(pick([700., 500.]).layer, UiLayerId(6));
    assert_eq!(pick([1040., 75.]).layer, UiLayerId(5));
    assert_eq!(pick([1040., 75.]).binding, Some(0));
}

#[test]
fn native_inventory_second_click_targets_reuses_and_cancels_without_consuming_invalid_actions() {
    let (recorder, ui) = RecordingUiHost::create();
    recorder.set_display_size(1600, 900);
    let data = Rc::new(menu_data_with_scopes(
        &[
            (42, "Medicine", 1),
            (43, "Other", 1),
            (44, "Party medicine", 1),
        ],
        &[44],
    ));
    let state = Rc::new(RefCell::new(PersistentState::new("test".into())));
    {
        let mut state = state.borrow_mut();
        state.party_mut().set_in_team(1, true);
        state.stats_mut().set_resource(0, Resource::Hp, 12, &data);
        state.add_item(42, 5, &data);
        state.add_item(43, 2, &data);
    }
    let service = Pal3MenuState::create(state.clone(), Some(data.clone()));
    let atlas = ComRc::<IPal3UiAtlas>::from_object(TestAtlas);
    let menu = RefCell::new(Menu::default());
    let frame = |x: f64, y: f64, press: bool, release: bool, down: bool| {
        recorder.calls.borrow_mut().clear();
        let c = Canvas::fitted(&ui, Some(&atlas)).unwrap();
        menu.borrow_mut().paint(
            &c,
            &service,
            Pointer {
                x: (200. + x * 1.5 - c.x) / c.scale,
                y: (y * 1.5 - c.y) / c.scale,
                press,
                release,
                down,
            },
        )
    };
    let click = |x, y| {
        frame(x, y, true, false, true);
        frame(x, y, false, true, false);
    };
    let second_click = |x, y| {
        {
            let mut m = menu.borrow_mut();
            m.tick(1000, true);
            m.tick(1010, false);
            m.tick(1020, true);
        }

        frame(x, y, true, false, true);
        frame(x, y, false, true, false);
    };
    let armed = || {
        recorder.calls.borrow().iter().any(|call| {
            matches!(
                call, UiCall::TextAt { s, .. } if s == "双击队员使用（右键取消）"
            )
        })
    };
    let hp = || state.borrow().stats().character(0).unwrap().current().hp;
    click(180., 570.);
    click(300., 208.);
    assert!(!armed(), "a single click selects without arming");
    second_click(300., 208.);
    assert!(armed());
    assert_eq!(
        service.inner::<Pal3MenuState>().take_menu_sounds(),
        ["wa001", "wa002"]
    );
    assert!(
        recorder.calls.borrow().iter().any(|call| matches!(
            call, UiCall::ImageRect { texture_com_id, x0, y0, x1, y1, .. }
            if *texture_com_id == sprite_id("ui/GameMainUI/Communal/NeedArrow.tga")
                && (*x0, *y0, *x1, *y1) == (1274., 244.5, 1311.5, 285.)
        )),
        "the native arrow uses the letterboxed portrait geometry"
    );
    for (time, y) in [
        (1036, 6),
        (1037, 4),
        (2000, 4),
        (2037, 2),
        (2038, 2),
        (2075, 0),
        (2076, 0),
        (2113, 2),
    ] {
        menu.borrow_mut().tick(time, false);
        frame(0., 0., false, false, false);
        assert!(
            recorder.calls.borrow().iter().any(|call| matches!(
                call, UiCall::ImageRect { texture_com_id, y0, .. }
                if *texture_com_id == sprite_id("ui/GameMainUI/Communal/NeedArrow.tga")
                    && *y0 == (157. + y as f32) * 1.5
            )),
            "the arrow takes one two-pixel step only after >36ms, without catch-up"
        );
    }
    assert_eq!(state.borrow().inventory().quantity(42), 5);
    click(300., 234.);
    click(740., 100.);
    assert_eq!(hp(), 12, "single target clicks do not apply native actions");
    second_click(740., 210.);
    assert_eq!(
        service.inner::<Pal3MenuState>().take_menu_sounds(),
        ["wa004"]
    );
    assert!(!recorder.calls.borrow().iter().any(|call| matches!(
        call, UiCall::AdditiveImage { texture_com_id, .. }
            if *texture_com_id == sprite_id("ui/GameMainUI/Par_Effect/spark.tga")
    )));
    assert_eq!(
        state.borrow().inventory().quantity(42),
        5,
        "a full target does not consume"
    );
    assert!(armed(), "another injured member remains eligible");
    second_click(740., 100.);
    assert!(
        service
            .inner::<Pal3MenuState>()
            .take_menu_sounds()
            .is_empty(),
        "normal successful use adds no invented sound"
    );
    assert_eq!(
        recorder
            .calls
            .borrow()
            .iter()
            .filter(|call| matches!(call,
                UiCall::AdditiveImage { texture_com_id, rect, uv, color }
                if *texture_com_id == sprite_id("ui/GameMainUI/Par_Effect/spark.tga")
                    && (rect[2] - rect[0], rect[3] - rect[1]) == (48., 48.)
                    && *uv == [0.125,0.25,0.75,0.875]
                    && color[0] >= 168. / 255. && color[1] >= 168. / 255. && color[2] < 38. / 255.
            ))
            .count(),
        24,
        "twelve rising/falling pairs use the shipped spark and HP tint"
    );
    assert_eq!(hp(), 32);
    assert_eq!(
        state.borrow().inventory().quantity(42),
        4,
        "locked lists retain the original item"
    );
    assert_eq!(state.borrow().inventory().quantity(43), 2);
    second_click(740., 100.);
    assert_eq!(hp(), 52);
    assert_eq!(state.borrow().inventory().quantity(42), 3);
    assert!(armed(), "native targeting persists across successful uses");
    recorder.mouse_clicked_buttons.borrow_mut()[1] = true;
    frame(300., 208., false, false, false);
    recorder.mouse_clicked_buttons.borrow_mut()[1] = false;
    assert!(
        service
            .inner::<Pal3MenuState>()
            .take_menu_sounds()
            .is_empty(),
        "right-click cancellation is silent"
    );
    assert!(!armed());
    second_click(740., 100.);
    assert_eq!(hp(), 52, "right-click cancellation prevents subsequent use");
    second_click(300., 208.);
    assert!(armed());
    for _ in 0..3 {
        state.borrow_mut().remove_item(42, &data);
    }
    second_click(740., 100.);
    assert_eq!(
        hp(),
        52,
        "inventory changes invalidate the pinned target item"
    );
    assert_eq!(state.borrow().inventory().quantity(43), 2);
    assert!(!armed());
    state
        .borrow_mut()
        .stats_mut()
        .set_resource(0, Resource::Hp, 9999, &data);
    second_click(300., 208.);
    assert!(!armed(), "no eligible member means no targeting mode");
    let maximum = hp();
    state
        .borrow_mut()
        .stats_mut()
        .set_resource(0, Resource::Hp, maximum - 1, &data);
    second_click(300., 208.);
    second_click(740., 100.);
    assert_eq!(hp(), maximum);
    assert_eq!(state.borrow().inventory().quantity(43), 1);
    assert!(
        !armed(),
        "targeting ends when nobody benefits, even with stock left"
    );
    state
        .borrow_mut()
        .stats_mut()
        .set_resource(0, Resource::Hp, 12, &data);
    second_click(300., 208.);
    second_click(740., 100.);
    assert_eq!(hp(), 32);
    assert_eq!(state.borrow().inventory().quantity(43), 0);
    assert!(!armed(), "exhausting stock ends targeting");
    {
        let mut state = state.borrow_mut();
        state.add_item(44, 2, &data);
        state.stats_mut().set_resource(1, Resource::Hp, 1, &data);
    }
    second_click(300., 208.);
    second_click(740., 210.);
    assert_eq!(hp(), 52, "party items affect every eligible member");
    assert_eq!(
        state.borrow().stats().character(1).unwrap().current().hp,
        21
    );
    assert_eq!(
        state.borrow().inventory().quantity(44),
        1,
        "one party application consumes one copy"
    );
    let arrows = || {
        recorder
            .calls
            .borrow()
            .iter()
            .filter_map(|call| match call {
                UiCall::ImageRect {
                    texture_com_id, y0, ..
                } if *texture_com_id == sprite_id("ui/GameMainUI/Communal/NeedArrow.tga") => {
                    Some(*y0)
                }
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(arrows().len(), 2);
    state
        .borrow_mut()
        .stats_mut()
        .set_resource(1, Resource::Hp, 9999, &data);
    click(740., 210.);
    assert_eq!(
        arrows().len(),
        1,
        "portrait selection shows only applicable party targets"
    );
    assert!(
        arrows()[0] < 250.,
        "only the injured first member has an arrow"
    );
    assert_eq!(state.borrow().inventory().quantity(44), 1);
    recorder.mouse_clicked_buttons.borrow_mut()[1] = true;
    frame(0., 0., false, false, false);
    recorder.mouse_clicked_buttons.borrow_mut()[1] = false;
    second_click(300., 208.);
    assert_eq!(
        arrows().len(),
        2,
        "re-arming follows native party recommendation, not per-role eligibility"
    );
    recorder.mouse_clicked_buttons.borrow_mut()[1] = true;
    frame(0., 0., false, false, false);
    recorder.mouse_clicked_buttons.borrow_mut()[1] = false;
    {
        let mut state = state.borrow_mut();
        state.party_mut().set_in_team(0, false);
        state.party_mut().set_in_team(1, false);
        state.party_mut().set_in_team(4, true);
        state.stats_mut().set_resource(4, Resource::Hp, 1, &data);
    }
    second_click(300., 208.);
    assert_eq!(
        arrows().len(),
        1,
        "role-four recommendation survives absent lower role IDs"
    );
}

#[test]
fn menu_renders_live_party_and_release_latched_inventory_equipment_navigation() {
    let (recorder, ui) = RecordingUiHost::create();
    recorder.set_display_size(1600, 600);
    let data = Rc::new(menu_data());
    let state = Rc::new(RefCell::new(PersistentState::new("test".into())));
    {
        let mut state = state.borrow_mut();
        state.party_mut().set_in_team(1, true);
        state.stats_mut().set_resource(0, Resource::Hp, 12, &data);
        state.add_money(321);
        state.add_item(42, -2, &data);
        state.add_item(43, 0, &data);
        state.set_menu_features(crate::openpal3::states::persistent_state::MenuFeatures {
            sword: true,
            handbook: true,
        });
        state.set_sword_skill(true);
    }
    let service = Pal3MenuState::create(state.clone(), Some(data.clone()));
    let atlas = ComRc::<IPal3UiAtlas>::from_object(TestAtlas);
    let menu = RefCell::new(Menu::default());
    let frame = |x: f64, y: f64, press: bool, release: bool, down: bool| {
        recorder.calls.borrow_mut().clear();
        let c = Canvas::fitted(&ui, Some(&atlas)).unwrap();
        menu.borrow_mut().paint(
            &c,
            &service,
            Pointer {
                x: (x - c.x) / c.scale,
                y: (y - c.y) / c.scale,
                press,
                release,
                down,
            },
        )
    };
    let has_text = |text: &str| {
        recorder
            .calls
            .borrow()
            .iter()
            .any(|call| matches!(call, UiCall::TextAt { s, .. } if s == text))
    };
    let assert_header = |role: i32| {
        let portrait = sprite_id(&format!("ui/GameMainUI/Communal/AttFrameHead{role}.tga"));
        let calls = recorder.calls.borrow();
        assert!(calls.iter().any(|call| matches!(call,
            UiCall::ImageRect { texture_com_id, x0, y0, x1, y1, .. }
                if *texture_com_id == portrait
                && (*x0, *y0, *x1, *y1) == (456., 16., 520., 101.))));
        for other in 0..5 {
            if other != role {
                let other = sprite_id(&format!("ui/GameMainUI/Communal/AttFrameHead{other}.tga"));
                assert!(!calls.iter().any(|call| matches!(call,
                    UiCall::ImageRect { texture_com_id, .. } if *texture_com_id == other)));
            }
        }
    };

    assert!(frame(0.0, 0.0, false, false, false));
    assert!(has_text("12/88"));
    assert!(has_text("321"));
    assert!(has_text("升级所需经验值"));
    assert!(has_text("100"));
    assert!(!has_text("206/206"), "inactive Longkui must not appear");
    frame(580.0, 570.0, true, false, true);
    assert!(!has_text("Medicine"), "press alone must not navigate");
    frame(800.0, 400.0, false, true, false);
    assert!(!has_text("Medicine"), "dragging off cancels the click");
    frame(580.0, 570.0, true, false, true);
    frame(580.0, 570.0, false, true, false);
    frame(0.0, 0.0, false, false, false);
    assert!(has_text("Medicine"));
    assert_header(0);
    assert!(has_text("Description"));
    assert!(has_text("价格 17"));
    assert!(has_text("-2"));
    assert!(has_text("Second"));
    state.borrow_mut().remove_item(42, &data);
    frame(0.0, 0.0, false, false, false);
    assert!(
        !has_text("Medicine"),
        "removed selection must not retain stale metadata"
    );
    frame(668.0, 570.0, true, false, true);
    frame(668.0, 570.0, false, true, false);
    frame(1150.0, 210.0, true, false, true);
    frame(1150.0, 210.0, false, true, false);
    frame(0.0, 0.0, false, false, false);
    assert!(
        has_text("Weapon"),
        "equipment selection must read Xuejian's real weapon"
    );
    assert_header(1);
    assert!(recorder.calls.borrow().iter().any(|call| matches!(call,
        UiCall::ImageRect { texture_com_id, .. }
            if *texture_com_id == sprite_id("ui/GameMainUI/Communal/RoleHead11.tga"))));
    assert_eq!(
        state.borrow().stats().character(0).unwrap().current().hp,
        12
    );
    for role in 2..5 {
        state.borrow_mut().party_mut().set_in_team(role, true);
    }
    frame(493.0, 570.0, true, false, true);
    frame(493.0, 570.0, false, true, false);
    frame(0.0, 0.0, false, false, false);
    assert!(!has_text("217/217"));
    frame(1050.0, 530.0, true, false, true);
    frame(1050.0, 530.0, false, true, false);
    frame(0.0, 0.0, false, false, false);
    assert!(!has_text("217/217"), "Status must not page the roster");
    frame(668.0, 570.0, true, false, true);
    frame(668.0, 570.0, false, true, false);
    frame(1050.0, 530.0, true, false, true);
    frame(1050.0, 530.0, false, true, false);
    frame(0.0, 0.0, false, false, false);
    assert!(
        has_text("217/217"),
        "a fifth party member must remain accessible in Equipment"
    );
    frame(1100.0, 570.0, true, false, true);
    frame(1100.0, 570.0, false, true, false);
    frame(0.0, 0.0, false, false, false);
    assert!(
        has_text("1 - 5 / 36"),
        "System must expose the shared save browser"
    );
    assert!(
        !has_text("217/217"),
        "System must not draw the party resource panel"
    );
    assert!(recorder.calls.borrow().iter().any(|call| matches!(call,
        UiCall::ImageRect { texture_com_id, .. }
            if *texture_com_id == sprite_id("ui/GameMainUI/System/MusicBar.tga"))));
    let unchanged = serde_json::to_value(&*state.borrow()).unwrap();
    for (tab, art, x, y, selected_art) in [
        (3, "Magic/ListFrame.tga", 692., 144., "Magic/Feng2.tga"),
        (4, "Lineup/RoleFrame.tga", 546., 40., "Lineup/Head11.tga"),
        (
            5,
            "Sword/SwordFrame.tga",
            1110.,
            390.,
            "Sword/Sword_Feng.tga",
        ),
        (
            6,
            "JusticeBook/UnUp.tga",
            1142.,
            348.,
            "JusticeBook/Magic1.tga",
        ),
    ] {
        let toolbar_x = 493. + tab as f64 * 88.;
        frame(toolbar_x, 570., true, false, true);
        frame(toolbar_x, 570., false, true, false);
        frame(0., 0., false, false, false);
        if tab == 3 {
            assert_header(0);
        }
        if tab == 5 {
            assert!(recorder.calls.borrow().iter().any(|call| matches!(call,
                UiCall::ImageRect { texture_com_id, .. }
                    if *texture_com_id == sprite_id("ui/GameMainUI/Sword/yjfx0.tga"))));
        }
        assert!(
            recorder.calls.borrow().iter().any(|call| matches!(call,
            UiCall::ImageRect { texture_com_id, .. }
            if *texture_com_id == sprite_id(&format!("ui/GameMainUI/{art}")))),
            "{art}"
        );
        frame(x, y, true, false, true);
        frame(x, y, false, true, false);
        frame(0., 0., false, false, false);
        assert!(
            recorder.calls.borrow().iter().any(|call| matches!(call,
            UiCall::ImageRect { texture_com_id, .. }
            if *texture_com_id == sprite_id(&format!("ui/GameMainUI/{selected_art}")))),
            "{selected_art}"
        );
        frame(800., 300., true, false, true);
        frame(800., 300., false, true, false);
        assert_eq!(
            serde_json::to_value(&*state.borrow()).unwrap(),
            unchanged,
            "visual navigation and unsupported gameplay controls must not alter saves"
        );
    }
    frame(1180.0, 570.0, true, false, true);
    assert!(!frame(1180.0, 570.0, false, true, false));
}

#[test]
fn native_item_panels_filter_scroll_and_select_without_changing_gameplay() {
    let names: Vec<_> = (0..14).map(|i| format!("Row{i:02}")).collect();
    let mut items: Vec<_> = names
        .iter()
        .enumerate()
        .map(|(i, name)| (1000 + i as u32, name.as_str(), 1))
        .collect();
    items.extend([
        (42, "Ore", 5),
        (43, "MonsterPart", 12),
        (44, "Unknown", 0),
        (82201, "Weapon", 11),
        (222, "Cloth", 7),
        (111, "Hat", 8),
    ]);
    let data = Rc::new(menu_data_with_items(&items));
    let state = Rc::new(RefCell::new(PersistentState::new("test".into())));
    for &(id, _, _) in &items {
        state
            .borrow_mut()
            .add_item(id as i32, if id == 1000 { -2 } else { 1 }, &data);
    }
    let before = serde_json::to_string(&*state.borrow()).unwrap();
    let service = Pal3MenuState::create(state.clone(), Some(data.clone()));
    let (recorder, ui) = RecordingUiHost::create();
    let atlas = ComRc::<IPal3UiAtlas>::from_object(TestAtlas);
    for (width, height, scale, ox, oy) in [
        (800, 600, 1.0, 0.0, 0.0),
        (1600, 600, 1.0, 400.0, 0.0),
        (400, 300, 0.5, 0.0, 0.0),
        (800, 1200, 1.0, 0.0, 300.0),
    ] {
        recorder.set_display_size(width, height);
        let menu = RefCell::new(Menu::default());
        let frame = |nx: f64, ny: f64, press: bool, release: bool, down: bool| {
            recorder.calls.borrow_mut().clear();
            let c = Canvas::fitted(&ui, Some(&atlas)).unwrap();
            menu.borrow_mut().paint(
                &c,
                &service,
                Pointer {
                    x: (ox + nx * scale - c.x) / c.scale,
                    y: (oy + ny * scale - c.y) / c.scale,
                    press,
                    release,
                    down,
                },
            );
        };
        let click = |nx, ny| {
            frame(nx, ny, true, false, true);
            frame(nx, ny, false, true, false);
            frame(0.0, 0.0, false, false, false);
        };
        let has_row = |name: &str| {
            recorder.calls.borrow().iter().any(|call|
                matches!(call, UiCall::TextAt { x, s, .. } if *x == (ox + 269.0 * scale) as f32 && s == name))
        };
        let info_is = |name: &str| {
            recorder.calls.borrow().iter().any(|call|
                matches!(call, UiCall::TextAt { x, y, s, .. }
                    if *x == (ox + 22.0 * scale) as f32 && *y == (oy + 142.0 * scale) as f32 && s == name))
        };
        click(180.0, 570.0);
        assert!(has_row("Row00") && has_row("Row11") && !has_row("Row12"));
        assert!(info_is("Row00"));
        for (row, name) in names.iter().take(12).enumerate() {
            assert!(recorder.calls.borrow().iter().any(|call| matches!(call,
                UiCall::TextAt { x, y, size: Some(size), s, .. }
                    if s == name && *x == (ox + 269.0 * scale) as f32
                    && *y == (oy + (203.0 + row as f64 * 23.0) * scale) as f32
                    && *size == (16.0 * scale) as f32)));
        }
        for (name, x, y, w, h) in [
            ("ui/GameMainUI/Communal/Info.tga", 10.0, 125.0, 232.0, 414.0),
            (
                "ui/GameMainUI/Equip/ListFrame.tga",
                251.0,
                125.0,
                336.0,
                393.0,
            ),
            ("ui/GameMainUI/Prop/Resume2.tga", 266.0, 123.0, 42.0, 50.0),
            (
                "ui/GameMainUI/Communal/EquipTopFrame/TopFrameL.tga",
                12.0,
                0.0,
                29.0,
                119.0,
            ),
            (
                "ui/GameMainUI/Communal/AttFrameHead0.tga",
                56.0,
                16.0,
                64.0,
                85.0,
            ),
        ] {
            assert!(recorder.calls.borrow().iter().any(|call| matches!(call,
                    UiCall::ImageRect { texture_com_id, x0, y0, x1, y1, .. }
                        if *texture_com_id == sprite_id(name)
                        && (*x0, *y0, *x1, *y1) == ((ox + x * scale) as f32, (oy + y * scale) as f32,
                            (ox + (x + w) * scale) as f32, (oy + (y + h) * scale) as f32))), "{name}");
        }
        frame(300.0, 250.0, true, false, true);
        frame(0.0, 0.0, false, true, false);
        assert!(info_is("Row00"), "dragging off must cancel selection");
        click(300.0, 250.0);
        assert!(info_is("Row02"));
        click(548.0, 460.0);
        assert!(!has_row("Row00") && has_row("Row12"));
        assert!(
            info_is("Row02"),
            "scrolling preserves the selected item's details"
        );
        frame(548.0, 440.0, true, false, true);
        frame(548.0, 440.0, false, true, false);
        assert!(has_row("Row13") && !has_row("Row01"));
        click(437.0, 147.0);
        assert!(has_row("Ore") && has_row("MonsterPart") && !has_row("Unknown"));
        click(390.0, 147.0);
        assert!(
            !info_is("Ore") && !has_row("MonsterPart"),
            "empty filters must clear stale details"
        );
        click(268.0, 570.0);
        assert!(has_row("Weapon") && !has_row("Cloth"));
        click(353.0, 147.0);
        assert!(has_row("Cloth") && !has_row("Weapon"));
        click(419.0, 147.0);
        assert!(has_row("Hat") && !has_row("Cloth"));
        click(300.0, 207.0);
        assert!(
            info_is("Hat"),
            "bag equipment can be inspected without equipping"
        );
    }
    assert_eq!(serde_json::to_string(&*state.borrow()).unwrap(), before);
}

fn menu_data_with_magic() -> Rc<StatsData> {
    let mut database = vec![0u8; 0xa0 + 4 * 760 + 800];
    let header = b"__PAL(Softstar_Ltd: Cool_J)_GameDataBase_OutFile__";
    database[..header.len()].copy_from_slice(header);
    database[0x88..0x8c].copy_from_slice(&0xa0u32.to_le_bytes());
    database[0x8c..0x90].copy_from_slice(&4u32.to_le_bytes());
    database[0x90..0x94].copy_from_slice(&(0xa0u32 + 4 * 760).to_le_bytes());
    database[0x94..0x98].copy_from_slice(&1u32.to_le_bytes());
    for (i, (id, name, kind, element, roles, description)) in [
        (
            301u32,
            "Wind",
            2,
            Some(2),
            [1, 0, 1, 1, 1],
            "$Wind description",
        ),
        (
            302,
            "Heal",
            3,
            Some(2),
            [1; 5],
            "$Healing detail\nsecond\nthird\nfourth\nfifth\nsixth\nlast",
        ),
        (
            316,
            "Water",
            2,
            Some(0),
            [1, 1, 1, 1, 0],
            "$Water description",
        ),
        (
            4102,
            "Level skill",
            0,
            None,
            [1, 0, 0, 0, 0],
            "$Skill description",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let record = &mut database[0xa0 + i * 760..0xa0 + (i + 1) * 760];
        record[..4].copy_from_slice(&id.to_le_bytes());
        record[4] = kind;
        if let Some(element) = element {
            record[8 + element * 4..12 + element * 4].copy_from_slice(&1u32.to_le_bytes());
        }
        record[0x1c..0x1c + name.len()].copy_from_slice(name.as_bytes());
        record[0x3c..0x3c + description.len()].copy_from_slice(description.as_bytes());
        record[0x23c..0x241].copy_from_slice(&roles);
    }
    let book = &mut database[0xa0 + 4 * 760..];
    book[..4].copy_from_slice(&6409u32.to_le_bytes());
    book[4..8].copy_from_slice(b"Book");
    book[0x264] = 3;
    book[0x274..0x277].copy_from_slice(&[7, 1, 2]);
    let combat = format!(
        "[Level]\n{}",
        (1..=99)
            .map(|level| format!("{level}={}\n", (level - 1) * 100))
            .collect::<String>()
    );
    Rc::new(StatsData::load(&database, &combat).unwrap())
}

#[test]
fn magic_catalog_shows_saved_automatic_learning_without_casting_or_consuming_books() {
    let data = menu_data_with_magic();
    let state = Rc::new(RefCell::new(PersistentState::new("test".into())));
    state.borrow_mut().party_mut().set_in_team(1, true);
    state.borrow_mut().grant_world_item(6409, &data);
    assert!(state.borrow_mut().average_level(0, 3, &data));
    assert_eq!(state.borrow().stats().character(0).unwrap().level(), 4);
    assert!(state.borrow().magic().progress(0, 4102).is_some());
    let before = serde_json::to_string(&*state.borrow()).unwrap();
    *state.borrow_mut() = serde_json::from_str(&before).unwrap();
    let service = Pal3MenuState::create(state.clone(), Some(data));
    let (recorder, ui) = RecordingUiHost::create();
    let atlas = ComRc::<IPal3UiAtlas>::from_object(TestAtlas);
    for (width, height, scale, ox) in [(800, 600, 1.0, 0.0), (1600, 600, 1.0, 400.0)] {
        recorder.set_display_size(width, height);
        let menu = RefCell::new(Menu::default());
        let frame = |nx: f64, ny: f64, press: bool, release: bool, down: bool| {
            recorder.calls.borrow_mut().clear();
            let c = Canvas::fitted(&ui, Some(&atlas)).unwrap();
            menu.borrow_mut().paint(
                &c,
                &service,
                Pointer {
                    x: (ox + nx * scale - c.x) / c.scale,
                    y: (ny * scale - c.y) / c.scale,
                    press,
                    release,
                    down,
                },
            );
        };
        let click = |x, y| {
            frame(x, y, true, false, true);
            frame(x, y, false, true, false);
            frame(0.0, 0.0, false, false, false);
        };
        let has = |text: &str| {
            recorder
                .calls
                .borrow()
                .iter()
                .any(|call| matches!(call, UiCall::TextAt { s, .. } if s == text))
        };
        click(350.0, 570.0);
        assert!(has("Level skill") && has("已习得") && has("Skill description"));
        click(280.0, 147.0);
        assert!(has("Wind") && !has("Heal") && has("等级1") && !has("未习得"));
        assert!(has("Wind description"));
        frame(300.0, 250.0, true, false, true);
        frame(0.0, 0.0, false, true, false);
        assert!(
            has("Wind description"),
            "dragging off must cancel selection"
        );
        click(640.0, 220.0);
        assert!(!has("Heal") && !has("Wind"));
        click(385.0, 147.0);
        assert!(!has("Water"));
        click(545.0, 147.0);
        assert!(has("尚未习得合成术"));
    }
    assert!(!service.can_use_item(0, 6409));
    assert!(!service.use_item(0, 6409));
    assert_eq!(state.borrow().inventory().quantity(6409), 1);
    assert_eq!(serde_json::to_string(&*state.borrow()).unwrap(), before);
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH and PAL3A_ASSET_PATH"]
fn shipped_magic_composition_catalog_is_role_specific_and_read_only() {
    use common::store_ext::StoreExt2;
    for (title, var, database) in [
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
        let vfs = packfs::init_virtual_fs(std::env::var(var).unwrap(), None);
        let bytes = vfs
            .read_to_end(format!("/basedata/basedata/cbdata/{database}"))
            .unwrap();
        let combat = vfs
            .read_to_end_from_gbk("/basedata/basedata/datascript/combat.ini")
            .unwrap();
        let data = Rc::new(StatsData::load_for_game(&bytes, &combat, title).unwrap());
        let native = StatusHarness::new(Some(data), &[0x183e]);
        native.recorder.set_display_size(800, 600);
        let atlas = ComRc::<IPal3UiAtlas>::from_object(TestAtlas);
        let c = Canvas::fitted(&native.ui, Some(&atlas)).unwrap();
        let idle = Pointer {
            x: 0.,
            y: 0.,
            press: false,
            release: false,
            down: false,
        };
        let mut menu = Menu {
            tab: 3,
            magic_category: 6,
            ..Default::default()
        };
        assert_eq!(native.game.magic_count(0, 7), 0);
        {
            let mut state = native.state.borrow_mut();
            assert!(state.set_composition_skill(0, 7));
            assert!(state.set_composition_skill(0, 3));
            assert!(state.set_composition_skill(1, 5));
        }
        menu.keys.right = true;
        menu.paint(&c, &native.game, idle);
        if title == crate::GameType::PAL3A {
            assert_eq!(menu.magic_category, 6);
            assert_eq!(native.game.magic_count(0, 7), 0);
            continue;
        }
        assert_eq!(menu.magic_category, 7);
        assert_eq!(native.game.magic_count(0, 7), 2);
        assert_eq!(native.game.magic_item(0, 7, 0), 0x183e);
        assert_eq!(native.game.magic_item(0, 7, 1), 0x1840);
        assert_eq!(native.game.magic_count(1, 7), 1);
        assert_eq!(native.game.magic_item(1, 7, 0), 0x1856);
        assert_eq!(native.game.magic_count(2, 7), 0);
        let before = serde_json::to_value(&*native.state.borrow()).unwrap();
        menu.keys.down = true;
        menu.paint(&c, &native.game, idle);
        native.recorder.calls.borrow_mut().clear();
        menu.keys.down = true;
        menu.keys.confirm = true;
        menu.keys.space = true;
        menu.paint(&c, &native.game, idle);
        assert_eq!(menu.magic_index, 1);
        assert!(menu.magic_target.is_none());
        let has = |text: &str| {
            native
                .recorder
                .calls
                .borrow()
                .iter()
                .any(|call| matches!(call, UiCall::TextAt { s, .. } if s == text))
        };
        assert!(has(&native.game.item_name(0x1840)));
        assert!(has(&format!("{} ×3", native.game.item_name(0x183e))));
        assert!(has("5%"));
        assert!(!has("施放") && !has("确认施放"));
        assert_eq!(
            serde_json::to_value(&*native.state.borrow()).unwrap(),
            before
        );
    }
}

#[test]
fn pal3_synthesis_blocked_attempt_shows_a_silent_notice_without_settling() {
    use crate::openpal3::loaders::stats::test_data;

    let native = StatusHarness::new(Some(Rc::new(test_data())), &[]);
    let host = native.game.inner::<Pal3MenuState>();
    native.recorder.set_display_size(800, 600);
    let atlas = ComRc::<IPal3UiAtlas>::from_object(TestAtlas);
    let c = Canvas::fitted(&native.ui, Some(&atlas)).unwrap();
    let idle = Pointer {
        x: 0.,
        y: 0.,
        press: false,
        release: false,
        down: false,
    };
    let mut menu = Menu {
        tab: 3,
        magic_category: 7,
        list_cursor: 0,
        ..Default::default()
    };
    let mut state = native.state.borrow_mut();
    state.set_composition_skill(0, 0);
    state.inventory_mut().add_stack(0x1839, 1);
    state.inventory_mut().add_stack(0x183a, 99);
    drop(state);

    for (time, notice) in [
        (100, "\n\n\n        合成元素不够"),
        (800, "\n\n\n         道具栏巳满"),
    ] {
        let before = serde_json::to_value(&*native.state.borrow()).unwrap();
        menu.tick(time, false);
        menu.keys.confirm = true;
        assert!(menu.paint(&c, &native.game, idle));
        assert!(
            native
                .recorder
                .calls
                .borrow()
                .iter()
                .any(|call| matches!(call, UiCall::TextAt { s, .. } if s == notice))
        );
        for dt in [600, 601] {
            menu.tick(time + dt, false);
            menu.keys.cancel = true;
            assert!(menu.paint(&c, &native.game, idle));
            assert!(menu.composition_dialog.is_some());
        }
        menu.tick(time + 602, false);
        menu.keys.tab = true;
        assert!(menu.paint(&c, &native.game, idle));
        assert!(menu.composition_dialog.is_none());
        assert_eq!(
            serde_json::to_value(&*native.state.borrow()).unwrap(),
            before
        );
        assert!(host.take_menu_sounds().is_empty());
        if time == 100 {
            native
                .state
                .borrow_mut()
                .inventory_mut()
                .add_stack(0x1839, 1);
        }
    }
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH"]
fn shipped_pal3_synthesis_confirms_once_and_persists_success_and_failure_rates() {
    use crate::openpal3::{
        composition::Blocked, loaders::tli::TliDict, menu_effects::SPARK_TEXTURE,
    };
    use common::store_ext::StoreExt2;

    let vfs = packfs::init_virtual_fs(std::env::var("PAL3_ASSET_PATH").unwrap(), None);
    let lang = vfs
        .read_to_end_from_gbk("/basedata/basedata/AssisLang.lang")
        .unwrap();
    for reason in [Blocked::Ingredients, Blocked::Full] {
        assert!(
            lang.lines()
                .any(|line| line.ends_with(&format!("${}&", reason.message()))),
            "shipped synthesis notice differs from {:?}",
            reason.message()
        );
    }
    let spark = vfs
        .read_to_end(&format!("/basedata/basedata/{SPARK_TEXTURE}"))
        .unwrap();
    assert_eq!(&spark[12..17], &[32, 0, 32, 0, 24]);
    let tli = vfs
        .read_to_end("/basedata/basedata/ui/UILib/UI_opt.tli")
        .unwrap();
    let tli = TliDict::parse(&tli);
    let entry = tli.get(SPARK_TEXTURE).unwrap();
    assert_eq!((entry.w, entry.h), (32, 32));
    let cue = vfs.read_to_end("/snd/wa025.wav").unwrap();
    assert_eq!(&cue[8..12], b"WAVE");
    let bytes = vfs
        .read_to_end("/basedata/basedata/cbdata/PAL3_Softstar.gdb")
        .unwrap();
    let combat = vfs
        .read_to_end_from_gbk("/basedata/basedata/datascript/combat.ini")
        .unwrap();
    let data = Rc::new(StatsData::load_for_game(&bytes, &combat, crate::GameType::PAL3).unwrap());
    let native = StatusHarness::new(Some(data), &[0x1839, 0x183e]);
    let host = native.game.inner::<Pal3MenuState>();
    native.recorder.set_display_size(800, 600);
    let atlas = ComRc::<IPal3UiAtlas>::from_object(TestAtlas);
    let c = Canvas::fitted(&native.ui, Some(&atlas)).unwrap();
    let idle = Pointer {
        x: 0.,
        y: 0.,
        press: false,
        release: false,
        down: false,
    };
    let mut menu = Menu {
        tab: 3,
        magic_category: 7,
        list_cursor: 0,
        ..Default::default()
    };
    assert_eq!(host.compose(0, 0x183a), Err(Blocked::Unavailable));
    native.state.borrow_mut().set_composition_skill(0, 0);
    native.state.borrow_mut().set_composition_skill(0, 7);
    native.state.borrow_mut().set_composition_skill(1, 0);
    let before = serde_json::to_value(&*native.state.borrow()).unwrap();
    let has_notice = |text: &str| {
        native
            .recorder
            .calls
            .borrow()
            .iter()
            .any(|call| matches!(call, UiCall::TextAt { s, .. } if s == text))
    };
    let take_sparks = || {
        native
            .recorder
            .calls
            .borrow_mut()
            .drain(..)
            .filter_map(|call| match call {
                UiCall::AdditiveImage {
                    texture_com_id,
                    rect,
                    uv,
                    color,
                } if texture_com_id == sprite_id(SPARK_TEXTURE) => {
                    assert_eq!((rect[2] - rect[0], rect[3] - rect[1]), (32., 32.));
                    assert_eq!(uv, [0.125, 0.25, 0.75, 0.875]);
                    Some((rect, color))
                }
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let success = format!(
        "\n    合成成功！\n    得到{} [数量1]\n    失去{} [数量2]\n",
        native.game.item_name(0x183a),
        native.game.item_name(0x1839),
    );

    menu.keys.confirm = true;
    menu.paint(&c, &native.game, idle);
    menu.keys.cancel = true;
    assert!(menu.paint(&c, &native.game, idle));
    assert!(menu.composition_dialog.is_none());
    assert_eq!(
        serde_json::to_value(&*native.state.borrow()).unwrap(),
        before
    );
    assert!(take_sparks().is_empty());

    menu.keys.confirm = true;
    menu.paint(&c, &native.game, idle);
    menu.tick(100, false);
    menu.paint(
        &c,
        &native.game,
        Pointer {
            x: 290.,
            y: 288.,
            press: true,
            down: true,
            ..idle
        },
    );
    menu.paint(
        &c,
        &native.game,
        Pointer {
            x: 290.,
            y: 288.,
            release: true,
            ..idle
        },
    );
    let first = take_sparks();
    assert_eq!(first.len(), 98);
    assert!(
        first
            .iter()
            .all(|(rect, _)| *rect == [118., 268., 150., 300.])
    );
    menu.paint(&c, &native.game, idle);
    let second = take_sparks();
    assert_eq!(second.len(), 98);
    assert!(
        second
            .iter()
            .zip(first)
            .all(|((rect, color), (_, previous))| rect[0] == 124.
                && rect[1] < 268.
                && color[3] < previous[3])
    );
    assert_eq!(native.state.borrow().inventory().quantity(0x1839), 1);
    assert_eq!(native.state.borrow().inventory().quantity(0x183a), 1);
    assert_eq!(native.game.composition_percent(0, 0x183a), 61);
    assert_eq!(native.game.composition_percent(1, 0x183a), 80);

    menu.tick(5100, false);
    menu.keys.confirm = true;
    menu.paint(&c, &native.game, idle);
    assert!(menu.composition_dialog.is_some());
    assert!(!has_notice(&success));
    assert_eq!(host.take_menu_sounds(), ["wa002", "wa002", "wa025"]);
    assert_eq!(take_sparks().len(), 98);
    menu.tick(5101, false);
    menu.paint(&c, &native.game, idle);
    assert!(has_notice(&success));
    assert_eq!(host.take_menu_sounds(), ["wa006"]);
    assert!(take_sparks().is_empty());
    menu.tick(5701, false);
    menu.keys.cancel = true;
    assert!(menu.paint(&c, &native.game, idle));
    assert!(menu.composition_dialog.is_some());
    menu.tick(5702, false);
    menu.keys.confirm = true;
    menu.paint(&c, &native.game, idle);
    assert!(menu.composition_dialog.is_some());
    menu.tick(5703, false);
    menu.keys.confirm = true;
    menu.paint(&c, &native.game, idle);
    assert!(menu.composition_dialog.is_none());
    assert!(host.take_menu_sounds().is_empty());
    assert_eq!(host.compose(0, 0x183a), Err(Blocked::Ingredients));

    // The second admitted roll is 529; three identical inputs are lost even on failure.
    menu.confirm_composition(&native.game, 0x1840);
    menu.keys.confirm = true;
    menu.paint(&c, &native.game, idle);
    assert_eq!(take_sparks().len(), 98);
    menu.tick(10704, false);
    menu.paint(&c, &native.game, idle);
    assert!(has_notice(&format!(
        "\n    合成失败！\n    失去{} [数量3]\n",
        native.game.item_name(0x183e)
    )));
    assert_eq!(host.take_menu_sounds(), ["wa002", "wa025", "wa007"]);
    assert_eq!(native.state.borrow().inventory().quantity(0x183e), 0);
    assert_eq!(native.state.borrow().inventory().quantity(0x1840), 0);
    let saved = serde_json::to_value(&*native.state.borrow()).unwrap();
    let restored: PersistentState = serde_json::from_value(saved.clone()).unwrap();
    assert_eq!(restored.composition_rates[7][0], 0.05f32 + 0.01);
    assert_eq!(restored.composition_rates[7][1], 0.05);
    let mut legacy = saved;
    legacy.as_object_mut().unwrap().remove("composition_rates");
    let restored: PersistentState = serde_json::from_value(legacy).unwrap();
    assert_eq!(restored.composition_rates[0][0], 0.6);

    {
        let mut state = native.state.borrow_mut();
        state.composition_rates[0][0] = 0.995;
        state.inventory_mut().add_stack(0x1839, 1);
    }
    assert!(host.compose(0, 0x183a).unwrap().success);
    let state = native.state.borrow();
    assert_eq!(state.composition_rates[0][0], 1.);
    assert_eq!(state.composition_rates[0][1], 0.8);
    assert_eq!(state.inventory().quantity(0x183a), 2);
}

#[test]
fn pal3a_journal_row_audio_distinguishes_activation_from_selected_press() {
    let native = journal_audio_harness(crate::GameType::PAL3A, 2);
    let atlas = ComRc::<IPal3UiAtlas>::from_object(TestAtlas);
    let c = Canvas::fitted(&native.ui, Some(&atlas)).unwrap();
    let host = native.game.inner::<Pal3MenuState>();
    let mut menu = Menu::default();
    menu.select_page(&native.game, 5);
    let row = |y| Pointer {
        x: 470.,
        y,
        press: false,
        release: false,
        down: false,
    };
    let first = row(140.);
    let second = row(175.);
    let press = |p: Pointer| Pointer {
        press: true,
        down: true,
        ..p
    };
    let release = |p: Pointer| Pointer { release: true, ..p };

    menu.paint(&c, &native.game, second);
    assert!(host.take_menu_sounds().is_empty());
    menu.description_first = 2;
    menu.paint(&c, &native.game, press(first));
    assert_eq!(host.take_menu_sounds(), ["wa002"]);
    menu.paint(&c, &native.game, release(first));
    assert_eq!(menu.description_first, 2);
    assert!(host.take_menu_sounds().is_empty());

    menu.paint(&c, &native.game, press(second));
    assert_eq!(menu.list_cursor, 0);
    assert!(host.take_menu_sounds().is_empty());
    menu.paint(&c, &native.game, release(row(300.)));
    assert_eq!(menu.list_cursor, 0);
    assert!(host.take_menu_sounds().is_empty());
    menu.paint(&c, &native.game, press(second));
    menu.paint(&c, &native.game, release(second));
    assert_eq!(menu.list_cursor, 1);
    assert_eq!(menu.description_first, 0);
    assert_eq!(host.take_menu_sounds(), ["wa002"]);
}

#[test]
fn pal3a_journal_scroll_audio_follows_notifications_and_keyboard_viewport_changes() {
    let native = journal_audio_harness(crate::GameType::PAL3A, 12);
    let atlas = ComRc::<IPal3UiAtlas>::from_object(TestAtlas);
    let c = Canvas::fitted(&native.ui, Some(&atlas)).unwrap();
    let host = native.game.inner::<Pal3MenuState>();
    let mut menu = Menu::default();
    menu.select_page(&native.game, 5);
    let pointer = |x, y| Pointer {
        x,
        y,
        press: false,
        release: false,
        down: false,
    };
    let list = pointer(470., 140.);
    let description = pointer(155., 335.);
    for (wheel, p, page, cue) in [
        (1., list, 0, Some("wa004")),
        (-1., list, 1, Some("wa016")),
        (0., list, 1, None),
        (-1., description, 1, None),
        (-1., list, 2, Some("wa016")),
        (-1., list, 3, Some("wa016")),
        (-1., list, 3, Some("wa004")),
    ] {
        native.recorder.set_mouse_wheel(wheel);
        menu.paint(&c, &native.game, p);
        assert_eq!(menu.page, page);
        assert!(host.take_menu_sounds().into_iter().eq(cue));
    }
    assert_eq!(menu.description_first, 1);
    native.recorder.set_mouse_wheel(0.);

    let up = pointer(755., 150.);
    menu.paint(
        &c,
        &native.game,
        Pointer {
            press: true,
            down: true,
            ..up
        },
    );
    assert!(host.take_menu_sounds().is_empty());
    menu.paint(
        &c,
        &native.game,
        Pointer {
            release: true,
            ..up
        },
    );
    assert_eq!(menu.page, 2);
    assert_eq!(host.take_menu_sounds(), ["wa016"]);

    menu.select_page(&native.game, 5);
    let idle = pointer(0., 0.);
    for index in 1..=12 {
        menu.keys.down = true;
        menu.paint(&c, &native.game, idle);
        let cue = (9..=11).contains(&index).then_some("wa016");
        assert!(host.take_menu_sounds().into_iter().eq(cue));
    }
    assert_eq!((menu.list_cursor, menu.page), (11, 3));
    menu.list_cursor = -1;
    menu.keys.down = true;
    menu.paint(&c, &native.game, idle);
    assert!(host.take_menu_sounds().is_empty());

    let short = journal_audio_harness(crate::GameType::PAL3A, 9);
    let c = Canvas::fitted(&short.ui, Some(&atlas)).unwrap();
    menu.select_page(&short.game, 5);
    short.recorder.set_mouse_wheel(-1.);
    menu.keys.down = true;
    menu.paint(&c, &short.game, list);
    assert_eq!((menu.list_cursor, menu.page), (1, 0));
    assert!(
        short
            .game
            .inner::<Pal3MenuState>()
            .take_menu_sounds()
            .is_empty()
    );
}

#[test]
fn journal_keyboard_back_uses_the_shared_exit_cue_only_in_pal3a_rwts() {
    for (game, expected) in [
        (crate::GameType::PAL3, None),
        (crate::GameType::PAL3A, Some("wa001")),
    ] {
        let native = journal_audio_harness(game, 0);
        {
            let mut state = native.state.borrow_mut();
            let mut features = state.menu_features();
            features.sword = true;
            state.set_menu_features(features);
        }
        let atlas = ComRc::<IPal3UiAtlas>::from_object(TestAtlas);
        let c = Canvas::fitted(&native.ui, Some(&atlas)).unwrap();
        let host = native.game.inner::<Pal3MenuState>();
        let idle = Pointer {
            x: 0.,
            y: 0.,
            press: false,
            release: false,
            down: false,
        };
        let mut menu = Menu::default();
        menu.select_page(&native.game, 5);
        assert_eq!(menu.tab, 5);
        if game == crate::GameType::PAL3 {
            menu.keys.quit_shortcut = true;
            assert!(menu.paint(&c, &native.game, idle));
            assert!(host.take_menu_sounds().is_empty());
        }
        menu.keys.cancel = true;
        assert!(!menu.paint(&c, &native.game, idle));
        assert!(host.take_menu_sounds().into_iter().eq(expected));

        let exit = Pointer {
            x: 780.,
            y: 560.,
            ..idle
        };
        assert!(menu.paint(
            &c,
            &native.game,
            Pointer {
                press: true,
                down: true,
                ..exit
            }
        ));
        assert!(!menu.paint(
            &c,
            &native.game,
            Pointer {
                release: true,
                ..exit
            }
        ));
        assert_eq!(host.take_menu_sounds(), ["wa001"]);
    }
}

#[test]
fn journal_quit_shortcut_requires_a_fresh_unblocked_pal3a_press() {
    use radiance::input::{Axis, AxisState, InputEngine, Key, KeyState, SyntheticInputBridge};
    use radiance_scripting::services::InputService;

    struct IdleInput;
    impl InputEngine for IdleInput {
        fn get_key_state(&self, _: Key) -> KeyState {
            KeyState::default()
        }

        fn get_axis_state(&self, _: Axis) -> AxisState {
            AxisState::default()
        }
    }

    let native = journal_audio_harness(crate::GameType::PAL3A, 0);
    let atlas = ComRc::<IPal3UiAtlas>::from_object(TestAtlas);
    let c = Canvas::fitted(&native.ui, Some(&atlas)).unwrap();
    let host = native.game.inner::<Pal3MenuState>();
    let bridge = Rc::new(RefCell::new(SyntheticInputBridge::new(Rc::new(
        RefCell::new(IdleInput),
    ))));
    let input = InputService::create(bridge.clone());
    let mut menu = Menu::default();
    let frame = |menu: &mut Menu, now| {
        menu.keys = BrowserKeys::read(&input);
        menu.tick(now, false);
        let stay = menu.paint(
            &c,
            &native.game,
            Pointer {
                x: 0.,
                y: 0.,
                press: false,
                release: false,
                down: false,
            },
        );
        bridge.borrow().end_frame();
        stay
    };
    bridge.borrow().tap(Key::Q);
    assert!(frame(&mut menu, 0));
    assert!(host.take_menu_sounds().is_empty());

    menu.select_page(&native.game, 5);
    assert_eq!(menu.list_cursor, -1);
    bridge.borrow().tap(Key::Q);
    bridge.borrow().tap(Key::Escape);
    assert!(!frame(&mut menu, 1));
    assert_eq!(host.take_menu_sounds(), ["wa001"]);

    bridge.borrow().press_down(Key::Q);
    assert!(frame(&mut menu, 100));
    assert_eq!(host.take_menu_sounds(), ["wa003"]);
    bridge.borrow().press_down(Key::Q);
    assert!(frame(&mut menu, 701));
    assert!(host.take_menu_sounds().is_empty());
    bridge.borrow().tap(Key::Escape);
    assert!(frame(&mut menu, 702));
    assert_eq!(host.take_menu_sounds(), ["wa001"]);
    assert!(!host.take_requested_return_to_menu());
    bridge.borrow().press_down(Key::Q);
    assert!(frame(&mut menu, 703));
    assert!(host.take_menu_sounds().is_empty());
    bridge.borrow().release(Key::Q);
    assert!(frame(&mut menu, 704));
    bridge.borrow().press_down(Key::Q);
    assert!(frame(&mut menu, 705));
    assert_eq!(host.take_menu_sounds(), ["wa003"]);
}

#[test]
fn journal_quit_modal_accepts_one_result_after_the_arming_frame() {
    let native = journal_audio_harness(crate::GameType::PAL3A, 12);
    let atlas = ComRc::<IPal3UiAtlas>::from_object(TestAtlas);
    let c = Canvas::fitted(&native.ui, Some(&atlas)).unwrap();
    let host = native.game.inner::<Pal3MenuState>();
    let idle = Pointer {
        x: 0.,
        y: 0.,
        press: false,
        release: false,
        down: false,
    };
    let press = |p: Pointer| Pointer {
        press: true,
        down: true,
        ..p
    };
    let release = |p: Pointer| Pointer { release: true, ..p };
    let frame = |menu: &mut Menu, now, keys, p: Pointer| {
        menu.keys = keys;
        menu.tick(now, p.down);
        assert!(menu.paint(&c, &native.game, p));
    };

    for (confirm, space, cancel, button_x, returns_to_title) in [
        (true, false, true, None, true),
        (false, true, false, None, true),
        (false, false, true, None, false),
        (false, false, false, Some(300.), true),
        (false, false, false, Some(470.), false),
    ] {
        let mut menu = Menu::default();
        menu.select_page(&native.game, 5);
        assert_eq!(menu.list_cursor, 0);
        let button = Pointer {
            x: button_x.unwrap_or(300.),
            y: 290.,
            ..idle
        };
        let quit = BrowserKeys {
            quit_shortcut: true,
            ..BrowserKeys::default()
        };
        frame(&mut menu, 100, quit, idle);
        assert_eq!(host.take_menu_sounds(), ["wa003"]);
        let early_keys = BrowserKeys {
            confirm: true,
            cancel: true,
            down: true,
            ..quit
        };
        frame(&mut menu, 699, early_keys, press(button));
        frame(&mut menu, 700, early_keys, release(button));
        frame(&mut menu, 701, early_keys, idle);
        assert_eq!(menu.list_cursor, 0);
        assert!(host.take_menu_sounds().is_empty());
        assert!(!host.take_requested_return_to_menu());

        let keys = BrowserKeys {
            confirm,
            space,
            cancel,
            ..quit
        };
        if button_x.is_some() {
            frame(&mut menu, 702, keys, press(button));
            assert!(host.take_menu_sounds().is_empty());
            frame(&mut menu, 703, keys, release(button));
        } else {
            frame(&mut menu, 703, keys, idle);
        }
        assert_eq!(host.take_menu_sounds(), ["wa001"]);
        assert_eq!(host.take_requested_return_to_menu(), returns_to_title);
        frame(&mut menu, 704, BrowserKeys::default(), idle);
        assert!(host.take_menu_sounds().is_empty());
        assert!(!host.take_requested_return_to_menu());
    }
}

fn journal_audio_harness(game: crate::GameType, count: u32) -> StatusHarness {
    let mut data = menu_data().with_game_for_test(game);
    if count > 0 {
        let mut tasks = String::from("BEGIN, task\n");
        for id in 1..=count {
            use std::fmt::Write;
            writeln!(tasks, "#\ntname ${id}&\ntype ${id}&\ntitle $Task {id}&").unwrap();
            writeln!(tasks, "info ${}&", "A long line of task text.\n".repeat(12)).unwrap();
        }
        tasks.push_str("END");
        data.load_tasks(&tasks).unwrap();
    }
    let data = Rc::new(data);
    let native = StatusHarness::new(Some(data.clone()), &[]);
    native.recorder.set_display_size(800, 600);
    for id in 1..=count {
        native
            .state
            .borrow_mut()
            .task_journal_mut()
            .append(data.task(id).unwrap());
    }
    native
}

#[test]
#[ignore = "requires PAL3A_ASSET_PATH"]
fn shipped_pal3a_journal_scrolls_nine_revealed_tasks_without_mutating_save() {
    use common::store_ext::StoreExt2;
    let vfs = packfs::init_virtual_fs(std::env::var("PAL3A_ASSET_PATH").unwrap(), None);
    let bytes = vfs
        .read_to_end("/basedata/basedata/cbdata/PAL3A_Softstar.gdb")
        .unwrap();
    let combat = vfs
        .read_to_end_from_gbk("/basedata/basedata/datascript/combat.ini")
        .unwrap();
    let mut data = StatsData::load_for_game(&bytes, &combat, crate::GameType::PAL3A).unwrap();
    data.load_tasks(
        &vfs.read_to_end_from_gbk("/basedata/basedata/datascript/task.txt")
            .unwrap(),
    )
    .unwrap();
    let data = Rc::new(data);
    let native = StatusHarness::new(Some(data.clone()), &[]);
    let atlas = ComRc::<IPal3UiAtlas>::from_object(TestAtlas);
    native.recorder.set_display_size(800, 600);
    let c = Canvas::fitted(&native.ui, Some(&atlas)).unwrap();
    let idle = Pointer {
        x: 0.,
        y: 0.,
        press: false,
        release: false,
        down: false,
    };
    let has = |text: &str| {
        native
            .recorder
            .calls
            .borrow()
            .iter()
            .any(|call| matches!(call, UiCall::TextAt { s, .. } if s == text))
    };
    let mut menu = Menu::default();
    menu.select_page(&native.game, 5);
    menu.paint(&c, &native.game, idle);
    assert!(has("暂无任务"));
    assert!(!has(&data.task(179).unwrap().title));
    {
        let mut state = native.state.borrow_mut();
        let journal = state.task_journal_mut();
        let mut seen = std::collections::BTreeSet::new();
        for task in (1..=210).filter_map(|id| data.task(id)) {
            if task.group != 0 && seen.insert(task.group) && seen.len() <= 10 {
                journal.append(task);
            }
        }
        journal.append(data.task(179).unwrap());
        journal.finish(data.task(3).unwrap());
    }
    let before = serde_json::to_value(&*native.state.borrow()).unwrap();
    menu.select_page(&native.game, 5);
    native.recorder.calls.borrow_mut().clear();
    menu.paint(&c, &native.game, idle);
    assert_eq!(native.game.journal_count(), 11);
    assert!(has(&data.task(179).unwrap().title));
    assert!(!has(&data.task(1).unwrap().title));
    for _ in 0..10 {
        menu.keys.down = true;
        menu.paint(&c, &native.game, idle);
    }
    assert_eq!((menu.list_cursor, menu.page), (10, 2));
    native.recorder.calls.borrow_mut().clear();
    menu.paint(&c, &native.game, idle);
    assert!(has(&data.task(1).unwrap().title));
    assert!(has("支线任务 · 已完成"));
    assert!(!has(&data.task(179).unwrap().title));
    let row = Pointer {
        x: 470.,
        y: 140.,
        ..idle
    };
    native.recorder.set_mouse_wheel(1.);
    menu.paint(&c, &native.game, row);
    native.recorder.set_mouse_wheel(0.);
    assert_eq!(menu.page, 1);
    menu.paint(
        &c,
        &native.game,
        Pointer {
            press: true,
            down: true,
            ..row
        },
    );
    menu.paint(
        &c,
        &native.game,
        Pointer {
            release: true,
            ..row
        },
    );
    assert_eq!(menu.list_cursor, 1);
    assert_eq!(
        serde_json::to_value(&*native.state.borrow()).unwrap(),
        before
    );
}

#[test]
fn item_descriptions_wrap_for_the_narrow_native_panel_without_splitting_unicode() {
    for (text, expected) in [
        ("".to_string(), vec![]),
        (
            "first\n\nlast".to_string(),
            vec!["first".to_string(), "".to_string(), "last".to_string()],
        ),
        (
            format!("{}abc", "水".repeat(13)),
            vec!["水".repeat(13), "abc".to_string()],
        ),
        (
            format!("{}水", "a".repeat(25)),
            vec!["a".repeat(25), "水".to_string()],
        ),
    ] {
        assert_eq!(description_lines(&text), expected);
    }
}

#[test]
fn menu_resource_fraction_handles_empty_injured_and_overfull_pools() {
    for (current, maximum, expected) in [
        (0, 0, 0.0),
        (12, -1, 0.0),
        (-1, 88, 0.0),
        (22, 88, 0.25),
        (100, 88, 1.0),
    ] {
        assert_eq!(resource_fraction(current, maximum), expected);
    }
}

#[test]
fn toolbar_slides_in_on_open_and_pal3a_time_money_fits_41px_banner() {
    let idle = Pointer {
        x: 0.,
        y: 0.,
        press: false,
        release: false,
        down: false,
    };
    let pal3_data = Rc::new(menu_data());
    let pal3 = StatusHarness::new(Some(pal3_data), &[]);
    pal3.recorder.set_display_size(800, 600);
    let atlas = ComRc::<IPal3UiAtlas>::from_object(TestAtlas);
    let c = Canvas::fitted(&pal3.ui, Some(&atlas)).unwrap();
    let mut menu = Menu::default();
    assert_eq!(menu.toolbar_slide_y(), 0.);
    menu.on_open(&pal3.game);
    menu.tick(1000, false);
    assert_eq!(menu.toolbar_slide_y(), 57.);
    pal3.recorder.calls.borrow_mut().clear();
    menu.paint(&c, &pal3.game, idle);
    let stp_y = |recorder: &RecordingUiHost| {
        recorder.calls.borrow().iter().find_map(|call| match call {
            UiCall::ImageRect {
                texture_com_id, y0, ..
            } if *texture_com_id == sprite_id(&format!("{TOOLBAR}StpBarL.tga")) => Some(*y0),
            _ => None,
        })
    };
    assert_eq!(stp_y(&pal3.recorder), Some(600.));

    menu.tick(1090, false);
    pal3.recorder.calls.borrow_mut().clear();
    menu.paint(&c, &pal3.game, idle);
    let mid = stp_y(&pal3.recorder).unwrap();
    assert!(
        mid > 543. && mid < 600.,
        "expected eased mid-slide Y in (543, 600), got {mid}"
    );

    menu.tick(1180, false);
    pal3.recorder.calls.borrow_mut().clear();
    menu.paint(&c, &pal3.game, idle);
    assert_eq!(stp_y(&pal3.recorder), Some(543.));

    // PAL3 TimeMoney text stays 18px at y = 0 / 24 inside 64px banner.
    pal3.state.borrow_mut().add_money(1234);
    pal3.recorder.calls.borrow_mut().clear();
    menu.paint(&c, &pal3.game, idle);
    assert!(pal3.recorder.calls.borrow().iter().any(|call| matches!(
        call,
        UiCall::TextAt { x, y, size: Some(18.), s, .. } if *x == 618. && *y == 0. && s == "1234"
    )));

    // PAL3A TimeMoney (203x41) uses 16px text at y = 3 / 21 so both lines fit cleanly.
    let pal3a_data = Rc::new(menu_data().with_game_for_test(crate::GameType::PAL3A));
    let pal3a = StatusHarness::new(Some(pal3a_data), &[]);
    pal3a.state.borrow_mut().add_money(5678);
    pal3a.recorder.set_display_size(800, 600);
    let c3a = Canvas::fitted(&pal3a.ui, Some(&atlas)).unwrap();
    let mut menu3a = Menu::default();
    pal3a.recorder.calls.borrow_mut().clear();
    menu3a.paint(&c3a, &pal3a.game, idle);
    assert!(pal3a.recorder.calls.borrow().iter().any(|call| matches!(
        call,
        UiCall::TextAt { x, y, size: Some(16.), s, .. } if *x == 620. && *y == 3. && s == "5678"
    )));
    assert!(pal3a.recorder.calls.borrow().iter().any(|call| matches!(
        call,
        UiCall::TextAt { x, y, size: Some(16.), s, .. } if *x == 670. && *y == 21. && s == "00:00:00"
    )));
}
