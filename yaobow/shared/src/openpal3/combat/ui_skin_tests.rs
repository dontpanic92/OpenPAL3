use super::*;

#[test]
#[ignore = "requires PAL3_ASSET_PATH and PAL3_SPELL_NAME_ORACLE"]
fn shipped_spell_name_banners_match_native_shared_widgets_and_artwork() {
    use crate::openpal3::{
        combat::spell_name::{SpellName, SpellNameBanners},
        scene::mechanism_tests::UnusedFactory,
    };
    use radiance_scripting::services::texture_cache::ImguiTextureCache;

    struct Textures;
    impl TextureResolver for Textures {
        fn resolve(&mut self, id: i64) -> Option<imgui::TextureId> {
            Some(imgui::TextureId::from(id as usize))
        }
    }
    let native: serde_json::Value = serde_json::from_slice(
        &std::fs::read(std::env::var("PAL3_SPELL_NAME_ORACLE").unwrap()).unwrap(),
    )
    .unwrap();
    let assets = AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    );
    let cache = ImguiTextureCache::new(Rc::new(UnusedFactory));
    let skin = BattleUiSkin::load(
        &assets,
        &SpriteUploader::new(&cache),
        Rc::new(RefCell::new(Textures)),
    )
    .unwrap();
    let textures = skin
        .spell_names
        .each_ref()
        .map(|sprite| imgui::TextureId::from(sprite.com_id() as usize));
    for case in native["cases"].as_array().unwrap() {
        for size in [[800., 600.], [1200., 900.], [1200., 700.], [800., 900.]] {
            let mut context = crate::test_imgui::context();
            context.set_ini_filename(None);
            context.io_mut().display_size = size;
            context.fonts().build_rgba32_texture();
            let scale = (size[0] / 800.).min(size[1] / 600.);
            let origin = [(size[0] - 800. * scale) / 2., (size[1] - 600. * scale) / 2.];
            let mut banners = SpellNameBanners::default();
            let mut callbacks = Vec::new();
            for frame in case["frames"].as_array().unwrap() {
                let now = frame["now"].as_f64().unwrap() as f32;
                for start in frame["starts"].as_array().unwrap() {
                    callbacks.push((SpellName::default(), now, start));
                }
                for (callback, start, packet) in &mut callbacks {
                    let step = callback.advance(
                        now,
                        *start,
                        packet["duration"].as_f64().unwrap() as f32,
                        packet["cancelled"].as_bool().unwrap(),
                        frame["fast"].as_bool().unwrap(),
                    );
                    banners.apply(
                        packet["source"].as_u64().unwrap() as usize,
                        packet["spell"].as_u64().unwrap() as u32,
                        step,
                    );
                }
                skin.spell_names(context.frame(), banners.visible());
                let draw = context.render();
                if draw.total_vtx_count == 0 {
                    assert!(
                        frame["widgets"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .all(|widget| widget["visible"] == false)
                    );
                    continue;
                }
                let mut painted = Vec::new();
                for list in draw.draw_lists() {
                    for command in list.commands() {
                        let imgui::DrawCmd::Elements { count, cmd_params } = command else {
                            continue;
                        };
                        let Some(side) =
                            textures.iter().position(|id| *id == cmd_params.texture_id)
                        else {
                            continue;
                        };
                        assert_eq!(count, 6);
                        let indices = &list.idx_buffer()
                            [cmd_params.idx_offset..cmd_params.idx_offset + count];
                        let vertices: Vec<_> = indices
                            .iter()
                            .map(|index| list.vtx_buffer()[cmd_params.vtx_offset + *index as usize])
                            .collect();
                        let rect = &native["geometry"][side]["rect"];
                        for (vertex, corner, uv) in [
                            (vertices[0], [0, 1], [0., 1. - 56.5 / 64.]),
                            (vertices[2], [2, 3], [160.5 / 256., 1.]),
                        ] {
                            assert_eq!(
                                vertex.pos,
                                [
                                    origin[0] + rect[corner[0]].as_f64().unwrap() as f32 * scale,
                                    origin[1] + rect[corner[1]].as_f64().unwrap() as f32 * scale,
                                ]
                            );
                            assert_eq!(vertex.uv, uv);
                            assert_eq!(vertex.col, [255; 4]);
                        }
                        painted.push(side);
                    }
                }
                let expected: Vec<_> = (0..2)
                    .filter(|side| frame["widgets"][*side]["visible"] == true)
                    .collect();
                assert_eq!(painted, expected, "{case} at {now}, viewport {size:?}");
                for side in painted {
                    let spell = banners.visible()[side].unwrap();
                    assert_eq!(
                        skin.stats
                            .magic(spell)
                            .filter(|_| spell != 0)
                            .map(|definition| definition.name.as_str())
                            .unwrap_or(""),
                        frame["widgets"][side]["caption"].as_str().unwrap()
                    );
                }
            }
        }
    }
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH and PAL3_SPELL_PHYSICAL_MOUSE_ORACLE"]
fn shipped_spell_tabs_paint_the_new_selection_on_the_activation_frame() {
    use crate::openpal3::scene::mechanism_tests::UnusedFactory;
    use radiance_scripting::services::texture_cache::ImguiTextureCache;

    let native: serde_json::Value = serde_json::from_slice(
        &std::fs::read(std::env::var("PAL3_SPELL_PHYSICAL_MOUSE_ORACLE").unwrap()).unwrap(),
    )
    .unwrap();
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
    let cache = ImguiTextureCache::new(Rc::new(UnusedFactory));
    let skin = BattleUiSkin::load(
        &assets,
        &SpriteUploader::new(&cache),
        Rc::new(RefCell::new(Textures)),
    )
    .unwrap();
    let texture = |sprite: &ComRc<ISprite>| imgui::TextureId::from(sprite.com_id() as usize);
    let textures: Vec<_> = skin.spells.tabs.iter().flatten().map(texture).collect();
    for case in native["tabs"].as_array().unwrap() {
        for size in [[800., 600.], [1200., 900.], [1200., 700.], [800., 900.]] {
            let mut context = crate::test_imgui::context();
            context.set_ini_filename(None);
            context.io_mut().display_size = size;
            context.io_mut().config_input_trickle_event_queue = false;
            context.fonts().build_rgba32_texture();
            let scale = (size[0] / 800.).min(size[1] / 600.);
            let origin = [
                ((size[0] - 800. * scale) / 2. + 2. * scale).floor(),
                ((size[1] - 600. * scale) / 2. + 278. * scale).floor(),
            ];
            let mut selected = if case["selected"] == true { 3 } else { 0 };
            let mut mouse = super::super::spell_selection::SpellMouse::default();
            for _ in 0..2 {
                let ui = context.frame();
                ui.window("native spell tab frame")
                    .position(origin, imgui::Condition::Always)
                    .size([249. * scale, 206. * scale], imgui::Condition::Always)
                    .build(|| {});
                context.render();
            }
            for (frame, step) in case["steps"].as_array().unwrap().iter().enumerate() {
                context.io_mut().add_mouse_pos_event([
                    origin[0] + (136. + step["mouse"][0].as_f64().unwrap() as f32) * scale,
                    origin[1] + (27. + step["mouse"][1].as_f64().unwrap() as f32) * scale,
                ]);
                context
                    .io_mut()
                    .add_mouse_button_event(imgui::MouseButton::Left, step["down"] == true);
                let ui = context.frame();
                let logical_click = mouse
                    .update(
                        ui.is_mouse_down(imgui::MouseButton::Left),
                        step["now"].as_u64().unwrap() as u32,
                    )
                    .clicked;
                assert_eq!(logical_click, step["logical"][3] == 1);
                let _padding = ui.push_style_var(imgui::StyleVar::WindowPadding([0., 0.]));
                let _border = ui.push_style_var(imgui::StyleVar::WindowBorderSize(0.));
                let mut clicked = None;
                ui.window("native spell tab frame")
                    .title_bar(false)
                    .resizable(false)
                    .movable(false)
                    .scrollable(false)
                    .position(origin, imgui::Condition::Always)
                    .size([249. * scale, 206. * scale], imgui::Condition::Always)
                    .build(|| {
                        if case["visible"] == true {
                            clicked = skin.spell_tabs_input(
                                ui,
                                scale,
                                logical_click && step["enabled"] == true,
                                None,
                            );
                            skin.spell_panel(ui, scale, clicked.unwrap_or(selected), None);
                        }
                    });
                if let Some(tab) = clicked {
                    selected = tab;
                }
                drop(_border);
                drop(_padding);
                let draw = context.render();
                let notified = step["events"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|event| event[0] == 1001);
                assert_eq!(
                    clicked,
                    notified.then_some(3),
                    "{case}: frame {frame} {size:?}"
                );
                if case["visible"] != true {
                    continue;
                }
                let painted: Vec<_> = draw
                    .draw_lists()
                    .flat_map(|list| {
                        list.commands().filter_map(|command| match command {
                            imgui::DrawCmd::Elements { cmd_params, .. }
                                if textures.contains(&cmd_params.texture_id) =>
                            {
                                Some(cmd_params.texture_id)
                            }
                            _ => None,
                        })
                    })
                    .collect();
                let expected: Vec<_> = skin
                    .spells
                    .tabs
                    .iter()
                    .enumerate()
                    .map(|(tab, sprites)| texture(&sprites[usize::from(tab == selected)]))
                    .collect();
                assert_eq!(painted, expected, "frame {frame} at {size:?}");
            }
        }
    }
}

#[test]
fn command_button_waits_for_logical_release_without_replaying_the_hold() {
    let mut controls = CommandButtons::default();
    let mut mouse = super::super::spell_selection::SpellMouse::default();
    let mut events = Vec::new();
    for (frame, (down, state)) in [
        (false, 1),
        (true, 1),
        (true, 2),
        (false, 2),
        (false, 2),
        (false, 1),
        (false, 1),
    ]
    .into_iter()
    .enumerate()
    {
        let chosen = controls.update(
            std::array::from_fn(|i| i == 0),
            std::array::from_fn(|i| i == 0),
            mouse.update(down, 1000 + frame as u32 * 16),
            true,
        );
        assert_eq!(controls.states[0], state);
        if let Some(chosen) = chosen {
            events.push((frame, chosen));
        }
    }
    assert_eq!(events, [(5, 0)]);
    assert_eq!(
        controls
            .audio
            .into_iter()
            .map(|cue| cue.name)
            .collect::<Vec<_>>(),
        ["wa001"]
    );
}

#[test]
fn overlapping_buttons_use_reverse_priority_but_disabled_clicks_do_not_consume_input() {
    for protect in [false, true] {
        let mut controls = CommandButtons::default();
        let mut mouse = super::super::spell_selection::SpellMouse::default();
        let mut events = Vec::new();
        for (frame, down) in [false, true, false, false, false].into_iter().enumerate() {
            if let Some(chosen) = controls.update(
                std::array::from_fn(|i| i == 0 || (i == 7 && protect)),
                std::array::from_fn(|i| i == 0 || i == 7),
                mouse.update(down, 1000 + frame as u32 * 16),
                true,
            ) {
                events.push(chosen);
            }
        }
        assert_eq!(events, [if protect { 7 } else { 0 }]);
        let sounds: Vec<_> = controls.audio.into_iter().map(|cue| cue.name).collect();
        assert_eq!(
            sounds,
            if protect {
                vec!["wa001"]
            } else {
                vec!["wa004", "wa001"]
            }
        );
    }
}

#[test]
#[ignore = "requires PAL3_COMMAND_BUTTON_INPUT_ORACLE from local original executable"]
fn command_buttons_match_original_physical_and_reverse_child_dispatch() {
    let native: serde_json::Value = serde_json::from_slice(
        &std::fs::read(std::env::var("PAL3_COMMAND_BUTTON_INPUT_ORACLE").unwrap()).unwrap(),
    )
    .unwrap();
    check_original_command_buttons(&native);
    if let Ok(path) = std::env::var("PAL3_WHEEL_GLOBAL_MODAL_ORACLE") {
        let native = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        check_original_command_buttons(&native);
    }
}

fn check_original_command_buttons(native: &serde_json::Value) {
    let ids = [
        0x103, 0x104, 0x105, 0x106, 0x108, 0x10a, 0x10b, 0x10c, 0x109,
    ];
    for (case, wheel) in native["cases"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| (c, false))
        .chain(
            native["wheel_cases"]
                .as_array()
                .unwrap()
                .iter()
                .map(|c| (c, true)),
        )
    {
        let mut controls = CommandButtons::default();
        let mut mouse = super::super::spell_selection::SpellMouse::default();
        let index = case["command"].as_u64().unwrap_or(0) as usize;
        let enabled = std::array::from_fn(|i| {
            if wheel {
                case["enabled"][i].as_bool().unwrap()
            } else {
                i == index && case["enabled"].as_bool().unwrap()
            }
        });
        for frame in case["steps"].as_array().unwrap() {
            let input = mouse.update(
                frame["down"].as_bool().unwrap_or(false),
                frame["now"].as_u64().unwrap() as u32,
            );
            let point = frame["mouse"]
                .as_array()
                .map_or(if wheel { [76., 179.] } else { [20., 20.] }, |v| {
                    [v[0].as_f64().unwrap() as f32, v[1].as_f64().unwrap() as f32]
                });
            let hovered = std::array::from_fn(|i| {
                let rect = if wheel {
                    COMMANDS[i].1
                } else {
                    [0., 0., 46., 46.]
                };
                (wheel || i == index)
                    && point[0] >= rect[0]
                    && point[0] < rect[2]
                    && point[1] >= rect[1]
                    && point[1] < rect[3]
            });
            let chosen = if frame["visible"].as_bool().unwrap_or(true) {
                controls.update(
                    enabled,
                    hovered,
                    input,
                    frame["input_enabled"].as_bool().unwrap_or(true),
                )
            } else {
                None
            };
            let expected = (frame["mailbox"][3] == 1).then(|| {
                ids.iter()
                    .position(|&id| frame["mailbox"][0].as_u64().unwrap() == id)
                    .unwrap()
            });
            assert_eq!(chosen, expected, "{case}");
            if wheel {
                assert_eq!(
                    controls.states,
                    std::array::from_fn(|i| frame["states"][i].as_u64().unwrap() as usize),
                    "{frame}"
                );
            } else {
                assert_eq!(
                    controls.states[index],
                    frame["state"].as_u64().unwrap() as usize,
                    "{frame}"
                );
            }
            let sounds: Vec<_> = controls.audio.drain(..).map(|cue| cue.name).collect();
            let expected: Vec<_> = frame["events"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|e| e["kind"] == "sound")
                .map(|e| e["name"].as_str().unwrap())
                .collect();
            assert_eq!(sounds, expected, "{frame}");
        }
    }
}

fn check_original_wheel_art(skin: &BattleUiSkin, native: &serde_json::Value, size: [f32; 2]) {
    let texture = |sprite: &ComRc<ISprite>| imgui::TextureId::from(sprite.com_id() as usize);
    let artwork: Vec<_> = std::iter::once(texture(&skin.background))
        .chain(skin.buttons.iter().flatten().map(texture))
        .collect();
    for case in native["wheel_cases"].as_array().unwrap() {
        let mut controls = CommandButtons::default();
        let mut mouse = super::super::spell_selection::SpellMouse::default();
        let mut context = crate::test_imgui::context();
        context.set_ini_filename(None);
        context.io_mut().display_size = size;
        context.fonts().build_rgba32_texture();
        let scale = (size[0] / 800.).min(size[1] / 600.);
        let origin = [
            ((size[0] - 800. * scale) / 2. + COMMAND_PANEL[0] * scale).floor(),
            ((size[1] - 600. * scale) / 2. + COMMAND_PANEL[1] * scale).floor(),
        ];
        for _ in 0..2 {
            context.frame();
            context.render();
        }
        let enabled = std::array::from_fn(|i| case["enabled"][i].as_bool().unwrap());
        for frame in case["steps"].as_array().unwrap() {
            let down = frame["down"].as_bool().unwrap_or(false);
            let input = mouse.update(down, frame["now"].as_u64().unwrap() as u32);
            let point = frame["mouse"].as_array().map_or([76., 179.], |v| {
                [v[0].as_f64().unwrap() as f32, v[1].as_f64().unwrap() as f32]
            });
            context.io_mut().add_mouse_pos_event([
                (origin[0] + point[0] * scale).ceil(),
                (origin[1] + point[1] * scale).ceil(),
            ]);
            context
                .io_mut()
                .add_mouse_button_event(imgui::MouseButton::Left, down);
            let ui = context.frame();
            let _padding = ui.push_style_var(imgui::StyleVar::WindowPadding([0., 0.]));
            let _border = ui.push_style_var(imgui::StyleVar::WindowBorderSize(0.));
            let mut chosen = None;
            ui.window("native wheel replay")
                .title_bar(false)
                .movable(false)
                .resizable(false)
                .scroll_bar(false)
                .scrollable(false)
                .position(origin, imgui::Condition::Always)
                .size([256. * scale; 2], imgui::Condition::Always)
                .build(|| {
                    if frame["visible"].as_bool().unwrap_or(true) {
                        chosen = skin.command_input(
                            ui,
                            enabled,
                            scale,
                            &mut controls,
                            input,
                            frame["input_enabled"].as_bool().unwrap_or(true),
                        );
                        skin.commands(ui, enabled, scale, &controls);
                    }
                });
            drop(_border);
            drop(_padding);
            let draw = context.render();
            assert_eq!(chosen.is_some(), frame["mailbox"][3] == 1, "{frame}");
            assert_eq!(
                controls.states,
                std::array::from_fn(|i| frame["states"][i].as_u64().unwrap() as usize),
                "{frame} {size:?}"
            );
            let painted: Vec<_> = draw
                .draw_lists()
                .flat_map(|list| {
                    list.commands().filter_map(|command| match command {
                        imgui::DrawCmd::Elements { cmd_params, .. }
                            if artwork.contains(&cmd_params.texture_id) =>
                        {
                            Some(cmd_params.texture_id)
                        }
                        _ => None,
                    })
                })
                .collect();
            let expected: Vec<_> = if frame["visible"].as_bool().unwrap_or(true) {
                std::iter::once(texture(&skin.background))
                    .chain(frame["images"].as_array().unwrap().iter().map(|image| {
                        let code = image.as_u64().unwrap() as usize - 100;
                        texture(&skin.buttons[code / 10][code % 10])
                    }))
                    .collect()
            } else {
                vec![]
            };
            assert_eq!(painted, expected, "{frame} {size:?}");
            let sounds: Vec<_> = controls.audio.drain(..).map(|cue| cue.name).collect();
            let expected: Vec<_> = frame["events"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|e| e["kind"] == "sound")
                .map(|e| e["name"].as_str().unwrap())
                .collect();
            assert_eq!(sounds, expected, "{frame} {size:?}");
        }
    }
}

#[test]
#[ignore = "requires original assets via PAL3_ASSET_PATH"]
fn shipped_command_buttons_layer_disabled_art_over_idle_without_changing_clicks() {
    use crate::openpal3::scene::mechanism_tests::UnusedFactory;
    use radiance_scripting::services::texture_cache::ImguiTextureCache;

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
    let cache = ImguiTextureCache::new(Rc::new(UnusedFactory));
    let skin = BattleUiSkin::load(
        &assets,
        &SpriteUploader::new(&cache),
        Rc::new(RefCell::new(Textures)),
    )
    .unwrap();
    let texture = |sprite: &ComRc<ISprite>| imgui::TextureId::from(sprite.com_id() as usize);
    let artwork: Vec<_> = std::iter::once(texture(&skin.background))
        .chain(skin.buttons.iter().flatten().map(texture))
        .collect();
    for path in [
        std::env::var("PAL3_COMMAND_BUTTON_INPUT_ORACLE"),
        std::env::var("PAL3_WHEEL_GLOBAL_MODAL_ORACLE"),
    ]
    .into_iter()
    .filter_map(Result::ok)
    {
        let native = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        for size in [[800., 600.], [1200., 900.], [1200., 700.], [800., 900.]] {
            check_original_wheel_art(&skin, &native, size);
        }
    }
    for size in [[800., 600.], [1200., 900.], [1200., 700.], [800., 900.]] {
        let mut context = crate::test_imgui::context();
        context.set_ini_filename(None);
        context.io_mut().display_size = size;
        context.fonts().build_rgba32_texture();
        let scale = (size[0] / 800.).min(size[1] / 600.);
        let origin = [
            ((size[0] - 800. * scale) / 2. + COMMAND_PANEL[0] * scale).floor(),
            ((size[1] - 600. * scale) / 2. + COMMAND_PANEL[1] * scale).floor(),
        ];
        let outside = [1., 100.];
        let inside = [origin[0] + 76. * scale, origin[1] + 179. * scale];
        let mut controls = CommandButtons::default();
        let mut mouse = super::super::spell_selection::SpellMouse::default();
        for (frame, (point, down, enabled, state, expected_click)) in [
            (outside, false, true, 0, None),
            (outside, false, true, 0, None),
            (outside, false, true, 0, None),
            (inside, false, true, 1, None),
            (inside, true, true, 1, None),
            (inside, true, true, 2, None),
            (outside, true, true, 2, None),
            (inside, true, true, 2, None),
            (inside, false, true, 2, None),
            (inside, false, true, 2, None),
            (inside, false, true, 1, Some(0)),
            (inside, true, false, 0, None),
            (inside, false, false, 0, None),
        ]
        .into_iter()
        .enumerate()
        {
            context.io_mut().add_mouse_pos_event(point);
            context
                .io_mut()
                .add_mouse_button_event(imgui::MouseButton::Left, down);
            let ui = context.frame();
            let input = mouse.update(down, (ui.time() * 1000.) as u32);
            let _padding = ui.push_style_var(imgui::StyleVar::WindowPadding([0., 0.]));
            let _border = ui.push_style_var(imgui::StyleVar::WindowBorderSize(0.));
            let mut chosen = None;
            ui.window("native button paint")
                .title_bar(false)
                .movable(false)
                .resizable(false)
                .scroll_bar(false)
                .scrollable(false)
                .position(origin, imgui::Condition::Always)
                .size([256. * scale; 2], imgui::Condition::Always)
                .build(|| {
                    chosen = skin.command_input(
                        ui,
                        std::array::from_fn(|index| index == 0 && enabled),
                        scale,
                        &mut controls,
                        input,
                        true,
                    );
                    skin.commands(
                        ui,
                        std::array::from_fn(|index| index == 0 && enabled),
                        scale,
                        &controls,
                    );
                });
            drop(_border);
            drop(_padding);
            let draw = context.render();
            assert_eq!(chosen, expected_click, "frame {frame} at {size:?}");
            if frame < 2 {
                continue;
            }
            let mut expected = vec![texture(&skin.background)];
            for (index, buttons) in skin.buttons.iter().enumerate() {
                let enabled = index == 0 && enabled;
                expected.push(texture(&buttons[if enabled { state } else { 0 }]));
                if !enabled {
                    expected.push(texture(&buttons[3]));
                }
            }
            let painted: Vec<_> = draw
                .draw_lists()
                .flat_map(|list| {
                    list.commands().filter_map(|command| match command {
                        imgui::DrawCmd::Elements { cmd_params, .. }
                            if artwork.contains(&cmd_params.texture_id) =>
                        {
                            Some(cmd_params.texture_id)
                        }
                        _ => None,
                    })
                })
                .collect();
            assert_eq!(painted, expected, "frame {frame} at {size:?}");
        }
    }
}

#[test]
#[ignore = "requires original assets via PAL3_ASSET_PATH"]
fn shipped_enemy_statuses_use_full_viewport_pixels_packed_steps_and_no_party_pulse() {
    use crate::openpal3::{
        combat::{
            battle::{BattleState, PhysicalActor},
            commands::BattleCommands,
            timeline::Opening,
            ui::BattleUi,
        },
        scene::mechanism_tests::UnusedFactory,
        states::stats::{Attributes, Resources},
    };
    use radiance_scripting::services::texture_cache::ImguiTextureCache;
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
    let cache = ImguiTextureCache::new(Rc::new(UnusedFactory));
    let skin = BattleUiSkin::load(
        &assets,
        &SpriteUploader::new(&cache),
        Rc::new(RefCell::new(Textures)),
    )
    .unwrap();
    let skin = Rc::new(skin);
    let mut actor = PhysicalActor::new(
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
    );
    actor.poison.active = [true; 5];
    actor.counter = true;
    for size in [[800., 600.], [1200., 900.], [1200., 700.], [800., 900.]] {
        let mut context = crate::test_imgui::context();
        context.set_ini_filename(None);
        context.io_mut().display_size = size;
        context.fonts().build_rgba32_texture();
        for mask in [127, 127, 64, 10, 0] {
            actor.cannot_evade = mask & 1 != 0;
            actor.double_damage = mask & 2 != 0;
            actor.reflect = mask & 4 != 0;
            actor.physical_barrier = mask & 8 != 0;
            actor.magic_barrier = mask & 64 != 0;
            actor.vitals.invulnerable = mask & 16 != 0;
            actor.poison_immune = mask & 32 != 0;
            context.io_mut().delta_time = 10.;
            let baseline = [137, 211];
            skin.enemy_statuses(context.frame(), &actor, baseline);
            let draw = context.render();
            let rects = super::super::target_label::status_rects(&actor, baseline);
            assert_eq!(
                draw.total_vtx_count,
                rects.iter().filter(|rect| rect.is_some()).count() as i32 * 4,
            );
            if draw.total_vtx_count == 0 {
                continue;
            }
            for (index, sprite) in skin.hud.statuses.iter().enumerate() {
                let mut matches = 0;
                for list in draw.draw_lists() {
                    for command in list.commands() {
                        let imgui::DrawCmd::Elements { count, cmd_params } = command else {
                            continue;
                        };
                        if cmd_params.texture_id.id() != sprite.com_id() as usize {
                            continue;
                        }
                        matches += 1;
                        assert_eq!(count, 6);
                        let rect = rects[index].unwrap();
                        let vertices: Vec<_> = [0, 1, 2, 5]
                            .into_iter()
                            .map(|offset| {
                                list.vtx_buffer()[cmd_params.vtx_offset
                                    + list.idx_buffer()[cmd_params.idx_offset + offset] as usize]
                            })
                            .collect();
                        assert!(vertices.iter().map(|v| v.pos).eq([
                            [rect[0] as f32, rect[1] as f32],
                            [rect[2] as f32, rect[1] as f32],
                            [rect[2] as f32, rect[3] as f32],
                            [rect[0] as f32, rect[3] as f32],
                        ]));
                        let uv = bitmap_uv(
                            [sprite.width(), sprite.height()],
                            [(rect[2] - rect[0]) as f32, (rect[3] - rect[1]) as f32],
                        );
                        assert!(vertices.iter().map(|v| v.uv).eq([
                            [uv[0], uv[1]],
                            [uv[2], uv[1]],
                            [uv[2], uv[3]],
                            [uv[0], uv[3]],
                        ]));
                        assert!(vertices.iter().all(|v| v.col == [255; 4]));
                    }
                }
                assert_eq!(
                    matches,
                    usize::from(rects[index].is_some()),
                    "{size:?} mask{mask} status{index}"
                );
            }
        }
        let mut party = actor.clone();
        party.poison_immune = true;
        party.magic_barrier = true;
        let mut enemy = party.clone();
        enemy.role_id = Some(706);
        let mut actors = std::array::from_fn(|_| None);
        actors[0] = Some(party);
        actors[5] = Some(enemy);
        let commands = BattleCommands::new(BattleState::new(actors, Opening::PartyReady, 1, 0));
        let models = std::array::from_fn(|slot| if slot == 0 { "101" } else { "B06" }.to_owned());
        let mut panel = BattleUi::default();
        panel.set_skin(skin.clone(), &commands, &models).unwrap();
        assert!(panel.select_source(&commands, 0));
        let camera = radiance::scene::Camera::new();
        for stage in 0..4 {
            match stage {
                1 => assert!(panel.begin_attack(&commands)),
                2 => assert!(panel.choose_target(&commands, 5)),
                3 => panel.cancel(),
                _ => {}
            }
            panel.draw_scene_label(
                context.frame(),
                &commands,
                &camera,
                if stage == 0 { 0 } else { 5 },
                radiance::math::Vec3::new(0., 90., -400.),
            );
            let draw = context.render();
            let mut icons = 0;
            if draw.total_vtx_count != 0 {
                for list in draw.draw_lists() {
                    for command in list.commands() {
                        let imgui::DrawCmd::Elements { cmd_params, .. } = command else {
                            continue;
                        };
                        if skin
                            .hud
                            .statuses
                            .iter()
                            .any(|sprite| cmd_params.texture_id.id() == sprite.com_id() as usize)
                        {
                            icons += 1;
                        }
                    }
                }
            }
            assert_eq!(icons, usize::from(stage == 1) * 2, "{size:?} stage{stage}");
            assert!(commands.ready_actors().any(|slot| slot == 0));
            assert_eq!(commands.battle().actor(5).unwrap().vitals.current.hp, 100);
        }
    }
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH and PAL3_TIMELINE_HUD_ORACLE"]
fn shipped_timeline_draws_native_models_phases_colors_order_and_crop() {
    use crate::openpal3::{
        combat::{battle::PhysicalActor, timeline::Opening, timeline_hud::TimelineHud},
        scene::mechanism_tests::UnusedFactory,
        states::stats::{Attributes, Resources},
    };
    use radiance_scripting::services::texture_cache::ImguiTextureCache;

    struct Textures;
    impl TextureResolver for Textures {
        fn resolve(&mut self, id: i64) -> Option<imgui::TextureId> {
            Some(imgui::TextureId::from(id as usize))
        }
    }
    let native: serde_json::Value = serde_json::from_slice(
        &std::fs::read(std::env::var("PAL3_TIMELINE_HUD_ORACLE").unwrap()).unwrap(),
    )
    .unwrap();
    let models = std::array::from_fn(|slot| native["models"][slot].as_str().unwrap().to_owned());
    let assets = AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    );
    let cache = ImguiTextureCache::new(Rc::new(UnusedFactory));
    let skin = BattleUiSkin::load(
        &assets,
        &SpriteUploader::new(&cache),
        Rc::new(RefCell::new(Textures)),
    )
    .unwrap();
    let sprites: Vec<_> = (0..ACTOR_SLOTS)
        .map(|slot| {
            let path = native["identities"][slot]["image"].as_str().unwrap();
            let name = path
                .rsplit('\\')
                .next()
                .unwrap()
                .strip_suffix(".tga")
                .unwrap();
            &skin.timeline.markers[&name.to_ascii_lowercase()]
        })
        .collect();
    let actor = || {
        let mut actor = PhysicalActor::new(
            1,
            Attributes {
                hp: 100,
                ..Default::default()
            },
            Resources {
                hp: 0,
                qi: 0,
                mp: 0,
            },
        );
        actor.vitals.enabled = true;
        actor
    };
    let positions = native["positions"].as_array().unwrap();
    let pulse = native["pulses"]
        .as_array()
        .unwrap()
        .iter()
        .find(|sample| sample["time"].as_f64() == Some(4.125))
        .unwrap();
    for size in [[800., 600.], [1200., 900.], [1200., 700.], [800., 900.]] {
        let mut context = crate::test_imgui::context();
        context.set_ini_filename(None);
        context.io_mut().display_size = size;
        context.fonts().build_rgba32_texture();
        let scale = (size[0] / 800.).min(size[1] / 600.);
        let origin = [(size[0] - 800. * scale) / 2., (size[1] - 600. * scale) / 2.];
        let mut hud = TimelineHud::default();
        let mut battle = BattleState::new(
            std::array::from_fn(|_| Some(actor())),
            Opening::PartyReady,
            1,
            0,
        );
        let mut previous = Vec::new();
        for frame in 0..8 {
            let mut selected = [false; ACTOR_SLOTS];
            let order = &native["orders"][frame.min(5)];
            for slot in order["selected"].as_array().unwrap() {
                selected[slot.as_u64().unwrap() as usize] = true;
            }
            if frame < 6 {
                for slot in 0..ACTOR_SLOTS {
                    let case = &positions[(slot + frame) % positions.len()];
                    let progress = case["progress"].as_i64().unwrap() as i32;
                    battle.timeline_mut().set_progress(
                        slot,
                        progress,
                        progress,
                        case["preparing"].as_bool().unwrap(),
                    );
                }
            }
            if frame == 7 {
                battle = BattleState::new(
                    std::array::from_fn(|slot| {
                        (slot != 2).then(|| {
                            let mut actor = actor();
                            actor.vitals.enabled = slot != 0;
                            actor.vitals.removed = slot == 1;
                            actor
                        })
                    }),
                    Opening::PartyReady,
                    1,
                    0,
                );
            }
            let markers = hud.markers(&battle, selected, 4.125);
            context.io_mut().delta_time = 10.;
            skin.timeline(context.frame(), &models, &markers);
            let draw = context.render();
            let mut packets = Vec::new();
            for list in draw.draw_lists() {
                for command in list.commands() {
                    let imgui::DrawCmd::Elements { count, cmd_params } = command else {
                        continue;
                    };
                    for offset in (0..count).step_by(6) {
                        let vertices = [0, 1, 2, 5].map(|index| {
                            let vertex = list.vtx_buffer()[cmd_params.vtx_offset
                                + list.idx_buffer()[cmd_params.idx_offset + offset + index]
                                    as usize];
                            (vertex.pos, vertex.uv, vertex.col)
                        });
                        packets.push((cmd_params.texture_id.id(), vertices, cmd_params.clip_rect));
                    }
                }
            }
            let mut expected = vec![(
                &skin.timeline.background,
                timeline_hud::BACKGROUND,
                u32::MAX,
            )];
            for slot in order["order"].as_array().unwrap() {
                let slot = slot.as_u64().unwrap() as usize;
                if frame == 7 && slot < 3 {
                    continue;
                }
                let rect = if frame == 7 {
                    if slot < 5 {
                        [656, 8, 720, 72]
                    } else {
                        [460, 8, 524, 72]
                    }
                } else {
                    let rect = &positions[(slot + frame.min(5)) % positions.len()]["markers"][slot]
                        ["rect"];
                    std::array::from_fn(|i| rect[i].as_i64().unwrap() as i32)
                };
                let color = if selected[slot] {
                    pulse["colors"][slot].as_u64().unwrap() as u32
                } else {
                    u32::MAX
                };
                expected.push((sprites[slot], rect, color));
            }
            assert_eq!(packets.len(), expected.len(), "frame {frame} at {size:?}");
            for ((texture, vertices, clip), (sprite, rect, color)) in packets.iter().zip(expected) {
                assert_eq!(*texture, sprite.com_id() as usize);
                let uv = bitmap_uv(
                    [sprite.width(), sprite.height()],
                    [(rect[2] - rect[0]) as f32, (rect[3] - rect[1]) as f32],
                );
                let positions = [
                    [rect[0], rect[1]],
                    [rect[2], rect[1]],
                    [rect[2], rect[3]],
                    [rect[0], rect[3]],
                ]
                .map(|pos| {
                    [
                        origin[0] + pos[0] as f32 * scale,
                        origin[1] + pos[1] as f32 * scale,
                    ]
                });
                let uvs = [
                    [uv[0], uv[1]],
                    [uv[2], uv[1]],
                    [uv[2], uv[3]],
                    [uv[0], uv[3]],
                ];
                for (index, (pos, actual_uv, tint)) in vertices.iter().enumerate() {
                    assert_eq!(*pos, positions[index]);
                    assert_eq!(*actual_uv, uvs[index]);
                    assert_eq!(
                        *tint,
                        [(color >> 16) as u8, (color >> 8) as u8, color as u8, 255]
                    );
                }
                assert!((clip[2] - (origin[0] + 800. * scale)).abs() <= 1.);
            }
            if frame == 6 {
                assert_eq!(
                    packets, previous,
                    "ImGui wall time must not animate the timeline"
                );
            }
            previous = packets;
        }
    }
}

#[test]
#[ignore = "requires original assets via PAL3_ASSET_PATH"]
fn shipped_status_icons_draw_packed_cropped_and_paused_at_four_viewports() {
    use crate::openpal3::{
        combat::{battle::PhysicalActor, timeline::Opening},
        scene::mechanism_tests::UnusedFactory,
        states::stats::{Attributes, Resources},
    };
    use radiance_scripting::services::texture_cache::ImguiTextureCache;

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
    let cache = ImguiTextureCache::new(Rc::new(UnusedFactory));
    let skin = BattleUiSkin::load(
        &assets,
        &SpriteUploader::new(&cache),
        Rc::new(RefCell::new(Textures)),
    )
    .unwrap();
    let actor = || {
        PhysicalActor::new(
            1,
            Attributes {
                hp: 100,
                ..Default::default()
            },
            Resources {
                hp: 0,
                qi: 0,
                mp: 0,
            },
        )
    };
    let mut roles = std::array::from_fn(|_| None);
    roles[1] = Some(actor());
    let mut active = actor();
    active.stat_modifiers.active = [true; 8];
    active.cannot_evade = true;
    active.magic_sealed = true;
    active.item_sealed = true;
    active.sleep = true;
    active.chaos = true;
    active.double_damage = true;
    active.reflect = true;
    active.physical_barrier = true;
    active.magic_barrier = true;
    active.vitals.invulnerable = true;
    active.poison_immune = true;
    active.vitals.enabled = false;
    roles[4] = Some(active);
    let battle = BattleState::new(roles, Opening::PartyReady, 1, 0);
    let cleared = BattleState::new(
        std::array::from_fn(|role| {
            battle.actor(role).cloned().map(|mut actor| {
                actor.stat_modifiers.active = [false; 8];
                actor.cannot_evade = false;
                actor.magic_sealed = false;
                actor.item_sealed = false;
                actor.sleep = false;
                actor.chaos = false;
                actor.double_damage = false;
                actor.reflect = false;
                actor.physical_barrier = false;
                actor.magic_barrier = false;
                actor.vitals.invulnerable = false;
                actor.poison_immune = false;
                actor
            })
        }),
        Opening::PartyReady,
        1,
        0,
    );
    for size in [[800., 600.], [1200., 900.], [1200., 700.], [800., 900.]] {
        let mut hud = PartyHud::new(&battle).unwrap();
        let mut context = crate::test_imgui::context();
        context.set_ini_filename(None);
        context.io_mut().display_size = size;
        context.fonts().build_rgba32_texture();
        let scale = (size[0] / 800.).min(size[1] / 600.);
        let origin = [(size[0] - 800. * scale) / 2., (size[1] - 600. * scale) / 2.];
        for (now, visible) in [(4., true), (4., true), (4.125, true), (4.125, false)] {
            let battle = if visible { &battle } else { &cleared };
            hud.advance(battle, 0., now).unwrap();
            context.io_mut().delta_time = 10.;
            assert_eq!(skin.party(context.frame(), &hud, battle, [false; 5]), None);
            let draw = context.render();
            for (index, sprite) in skin.hud.statuses.iter().enumerate() {
                let rect = party_hud::status_rect(1, index);
                let positions = [
                    [rect[0], rect[1]],
                    [rect[2], rect[1]],
                    [rect[2], rect[3]],
                    [rect[0], rect[3]],
                ]
                .map(|pos| {
                    [
                        origin[0] + pos[0] as f32 * scale,
                        origin[1] + pos[1] as f32 * scale,
                    ]
                });
                let uv = bitmap_uv(
                    [sprite.width(), sprite.height()],
                    [(rect[2] - rect[0]) as f32, (rect[3] - rect[1]) as f32],
                );
                let uvs = [
                    [uv[0], uv[1]],
                    [uv[2], uv[1]],
                    [uv[2], uv[3]],
                    [uv[0], uv[3]],
                ];
                let mut matches = 0;
                for list in draw.draw_lists() {
                    for command in list.commands() {
                        let imgui::DrawCmd::Elements { count, cmd_params } = command else {
                            continue;
                        };
                        if cmd_params.texture_id.id() != sprite.com_id() as usize {
                            continue;
                        }
                        matches += 1;
                        assert_eq!(count, 6);
                        let vertices: Vec<_> = [0, 1, 2, 5]
                            .into_iter()
                            .map(|offset| {
                                list.vtx_buffer()[cmd_params.vtx_offset
                                    + list.idx_buffer()[cmd_params.idx_offset + offset] as usize]
                            })
                            .collect();
                        assert!(vertices.iter().map(|v| v.pos).eq(positions));
                        assert!(vertices.iter().map(|v| v.uv).eq(uvs));
                        assert!(
                            vertices
                                .iter()
                                .all(|v| v.col == hud.status_tint.to_le_bytes())
                        );
                    }
                }
                assert_eq!(matches, usize::from(visible), "status {index} at {size:?}");
            }
        }
    }
}

#[test]
#[ignore = "requires PAL3_BATTLE_HUD_ORACLE from local original executable"]
fn command_rectangles_and_disabled_art_match_original_widget_creation() {
    let native: serde_json::Value = serde_json::from_slice(
        &std::fs::read(std::env::var("PAL3_BATTLE_HUD_ORACLE").unwrap()).unwrap(),
    )
    .unwrap();
    let buttons = native["buttons"].as_array().unwrap();
    assert_eq!(buttons.len(), COMMANDS.len() + 1);
    for ((name, rect), original) in COMMANDS.iter().zip(&buttons[1..]) {
        let path = original["prefix"].as_str().unwrap().replace('\\', "/");
        assert_eq!(path, format!("ui/combat/control/{name}"));
        let original_rect: Vec<_> = original["rect"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_i64().unwrap() as f32)
            .collect();
        assert_eq!(rect.as_slice(), original_rect);
        assert_eq!(
            original["disabled"].as_str().unwrap().replace('\\', "/"),
            format!("{path}3.tga"),
        );
    }
}

#[test]
#[ignore = "requires PAL3A_ASSET_PATH"]
fn shipped_pal3a_combat_ui_skin_loads_and_renders_party_hud_wheel_spells_and_results() {
    use crate::openpal3::{
        combat::{
            battle::{BattleState, PhysicalActor},
            party_hud::PartyHud,
            timeline::Opening,
        },
        scene::mechanism_tests::UnusedFactory,
        states::stats::{Attributes, Resources},
    };
    use radiance_scripting::services::texture_cache::ImguiTextureCache;

    struct Textures;
    impl TextureResolver for Textures {
        fn resolve(&mut self, id: i64) -> Option<imgui::TextureId> {
            Some(imgui::TextureId::from(id as usize))
        }
    }

    let assets = AssetManager::new_for_game(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3A_ASSET_PATH").unwrap(),
            None,
        )),
        GameType::PAL3A,
    );
    let cache = ImguiTextureCache::new(Rc::new(UnusedFactory));
    let uploader = SpriteUploader::new(&cache);
    let skin = BattleUiSkin::load(&assets, &uploader, Rc::new(RefCell::new(Textures)))
        .expect("PAL3A BattleUiSkin must load shipped combat UI artwork");

    // Verify PAL3A-specific artwork invariants without borrowing PAL3 assets or fabricating SwordBar.
    assert!(skin.game == GameType::PAL3A);
    assert!(skin.hud.sword.is_none());
    assert!(skin.magic_sword.is_none());
    assert_eq!(
        (skin.dialog_bubble.width(), skin.dialog_bubble.height()),
        (256, 128)
    );
    assert_eq!(skin.hud.panels[0].com_id(), skin.hud.panels[1].com_id());
    for sprite in &skin.portraits {
        assert_eq!((sprite.width(), sprite.height()), (64, 128));
    }
    for sprite in &skin.hud.names {
        assert_eq!((sprite.width(), sprite.height()), (32, 64));
    }
    assert_eq!(
        (
            skin.timeline.background.width(),
            skin.timeline.background.height()
        ),
        (512, 32)
    );
    for pal3a_marker in ["103", "105", "601", "b13"] {
        assert!(
            skin.timeline.markers.contains_key(pal3a_marker),
            "missing PAL3A timeline marker {pal3a_marker}"
        );
    }

    // Verify ImGui rendering of PAL3A party HUD, command wheel, spell panel, and spell banners.
    let mut actors = std::array::from_fn(|_| None);
    for slot in [0usize, 1, 2, 3, 5] {
        actors[slot] = Some(PhysicalActor::new(
            20,
            Attributes {
                hp: 500,
                qi: 100,
                mp: 200,
                speed: 5,
                ..Default::default()
            },
            Resources {
                hp: 420,
                qi: 60,
                mp: 150,
            },
        ));
    }
    let battle = BattleState::new(actors, Opening::PartyReady, 1, 0);
    let mut hud = PartyHud::new(&battle).unwrap();
    hud.advance(&battle, 0.5, 0.0).unwrap();

    let gain_labels = crate::openpal3::combat::ending_gains::GainLabels::load(&assets)
        .expect("PAL3A GainLabels must load from lang.txt");
    assert_eq!(gain_labels.level_title(0, 12), "南宫煌 12 级");
    assert_eq!(gain_labels.level_title(4, 9), "雷元戈 9 级");
    assert!(
        crate::openpal3::combat::ending_rewards::RewardLabels::load(&assets).is_ok(),
        "PAL3A RewardLabels must load from lang.txt"
    );

    let mut context = crate::test_imgui::context();
    context.set_ini_filename(None);
    context.io_mut().display_size = [800.0, 600.0];
    context.fonts().build_rgba32_texture();
    let ui = context.frame();
    let _ = skin.party(ui, &hud, &battle, [true; 5]);
    let controls = CommandButtons::default();
    ui.window("PAL3A wheel check")
        .position([10.0, 225.0], imgui::Condition::Always)
        .size([256.0, 256.0], imgui::Condition::Always)
        .build(|| {
            skin.commands(ui, [true; 9], 1.0, &controls);
        });
    ui.window("PAL3A spells check")
        .position([280.0, 225.0], imgui::Condition::Always)
        .size([249.0, 206.0], imgui::Condition::Always)
        .build(|| {
            skin.spell_panel(ui, 1.0, 1, Some(0));
        });
    ui.window("PAL3A skills check")
        .position([535.0, 237.0], imgui::Condition::Always)
        .size([256.0, 256.0], imgui::Condition::Always)
        .build(|| {
            skin.skill_panel(ui, 1.0);
            skin.list_selection(
                ui,
                1.0,
                super::super::spell_selection::skill_list_for_game(skin.game),
                0,
            );
        });
    ui.window("PAL3A items check")
        .position([6.0, 278.0], imgui::Condition::Always)
        .size([249.0, 206.0], imgui::Condition::Always)
        .build(|| {
            skin.item_panel(ui, 1.0, 0);
            skin.list_selection(
                ui,
                1.0,
                super::super::spell_selection::item_list_for_game(skin.game),
                0,
            );
        });
    // Exercise PAL3A native combat modal windows, timeline, enemy status strip, and dialog bubble.
    assert_eq!(
        skin.protect_window.roles.len(),
        2,
        "PAL3A protect window must load exactly 2 heroine rows (yhwh, yhpx)"
    );
    let spell_mouse = super::super::spell_selection::SpellMouseInput::default();
    let mut ok_pressed = false;
    ui.window("PAL3A AI check")
        .position([285.0, 175.0], imgui::Condition::Always)
        .size([230.0, 250.0], imgui::Condition::Always)
        .build(|| {
            skin.ai_window(
                ui,
                0,
                [true, false, true, false, false, false],
                1.0,
                spell_mouse,
                &mut ok_pressed,
            );
        });
    let mut drag_role = None;
    let mut drag_offset = [0.0; 2];
    let mut selected_role = None;
    let formations = [
        Some((1, true)),
        Some((2, true)),
        Some((3, true)),
        Some((4, true)),
        Some((5, true)),
    ];
    ui.window("PAL3A lineup check")
        .position([240.0, 180.0], imgui::Condition::Always)
        .size([320.0, 240.0], imgui::Condition::Always)
        .build(|| {
            skin.lineup_window(
                ui,
                formations,
                1.0,
                spell_mouse,
                &mut drag_role,
                &mut drag_offset,
                &mut selected_role,
            );
        });
    let mut protect_ok = false;
    ui.window("PAL3A protect check")
        .position([285.0, 200.0], imgui::Condition::Always)
        .size([230.0, 200.0], imgui::Condition::Always)
        .build(|| {
            skin.protect_window(ui, &battle, Some(1), 1.0, spell_mouse, &mut protect_ok);
        });
    let models: [String; ACTOR_SLOTS] = std::array::from_fn(|slot| match slot {
        0 => "101".to_string(),
        1 => "102".to_string(),
        2 => "103".to_string(),
        3 => "104".to_string(),
        4 => "105".to_string(),
        _ => String::new(),
    });
    skin.timeline(ui, &models, &[]);
    skin.five_wheel(ui, [0, 1, 2, 3, 3], 1, true, false);
    skin.draw_imbibe_orbs(
        ui,
        &[
            ImbibeOrb::spawn(0, [200.0, 220.0], 0),
            ImbibeOrb::spawn(4, [200.0, 220.0], 1),
        ],
    );
    skin.five_lineup_badge(ui, 1, 1);
    skin.five_lineup_badge(ui, 3, 2);
    skin.enemy_statuses(ui, battle.actor(0).unwrap(), [400, 220]);
    skin.dialog_bubble(ui, [400.0, 200.0], 0, "测试对话", 255);
    skin.spell_names(ui, [Some(301), None]);
    let draw = context.render();
    assert!(draw.total_vtx_count > 0);

    // Verify all four PAL3A combat ending overlays load from shipped assets.
    assert!(
        crate::openpal3::combat::ending_ui::EndingOverlay::load(&assets, &uploader).is_ok(),
        "PAL3A EndingOverlay must load shipped result banners"
    );
    assert!(
        crate::openpal3::combat::ending_exp::ExpPanelOverlay::load(&assets, &uploader).is_ok(),
        "PAL3A ExpPanelOverlay must load shipped result cards"
    );
    assert!(
        crate::openpal3::combat::ending_gains::GainNoticeOverlay::load(&assets, &uploader).is_ok(),
        "PAL3A GainNoticeOverlay must load shipped gain notices"
    );
    assert!(
        crate::openpal3::combat::ending_rewards::RewardNoticeOverlay::load(&assets, &uploader)
            .is_ok(),
        "PAL3A RewardNoticeOverlay must load shipped reward notices"
    );

    // Verify PAL3A Five-Spirit Wheel, Five-Lineup badge, and ImbibeNimbus orbs render in proper
    // windows / foreground draw list with aspect-preserving 800x600 origin on widescreen viewports.
    context.io_mut().display_size = [1200.0, 600.0];
    let ui = context.frame();
    skin.five_wheel(ui, [0, 1, 2, 3, 3], 1, true, false);
    skin.five_lineup_badge(ui, 1, 1);
    skin.draw_imbibe_orbs(ui, &[ImbibeOrb::spawn(0, [200.0, 220.0], 0)]);
    let draw = context.render();
    let wheel = skin.five_wheel.as_ref().unwrap();
    let badges = skin.five_lineup_badges.as_ref().unwrap();
    let expected_textures = [
        wheel.panel.com_id() as usize,
        wheel.imbibe_orbs[0].com_id() as usize,
        badges[0][0].com_id() as usize,
    ];
    for expected in expected_textures {
        let mut found = false;
        for list in draw.draw_lists() {
            for cmd in list.commands() {
                let imgui::DrawCmd::Elements { count, cmd_params } = cmd else {
                    continue;
                };
                if cmd_params.texture_id.id() == expected && count >= 6 {
                    let v0 = list.vtx_buffer()
                        [cmd_params.vtx_offset + list.idx_buffer()[cmd_params.idx_offset] as usize];
                    // On 1200x600, scale = 1.0 and centered origin.x = 200.0, so every drawn quad
                    // must start at x >= 200.0 (never clipped into Debug##Default at [0, 0]).
                    assert!(
                        v0.pos[0] >= 200.0 && cmd_params.clip_rect[2] > v0.pos[0],
                        "expected unclipped widescreen quad for texture {expected}, got pos={:?} clip={:?}",
                        v0.pos,
                        cmd_params.clip_rect
                    );
                    found = true;
                }
            }
        }
        assert!(found, "missing draw command for PAL3A texture {expected}");
    }
}

#[test]
fn magic_sword_button_waits_for_release_and_resets_when_hidden_or_blocked() {
    let mut controls = CommandButtons::default();
    let mut mouse = super::super::spell_selection::SpellMouse::default();
    let mut triggers = Vec::new();
    for (frame, (down, state)) in [
        (false, 1),
        (true, 1),
        (true, 2),
        (false, 2),
        (false, 2),
        (false, 1),
    ]
    .into_iter()
    .enumerate()
    {
        if controls.update_magic_sword(
            true,
            true,
            mouse.update(down, 1000 + frame as u32 * 16),
            true,
        ) {
            triggers.push(frame);
        }
        assert_eq!(controls.magic_sword_state, state);
    }
    assert_eq!(triggers, [5]);
    assert_eq!(
        controls
            .audio
            .iter()
            .map(|cue| cue.name.as_str())
            .collect::<Vec<_>>(),
        ["wa001"]
    );

    // Blocked by overlapping wheel button (`permitted = false`) or hidden clears state.
    assert!(!controls.update_magic_sword(true, true, mouse.update(true, 1200), false));
    assert_eq!(controls.magic_sword_state, 0);
    assert!(!controls.update_magic_sword(false, true, mouse.update(false, 1216), true));
    assert_eq!(controls.magic_sword_state, 0);
}

#[test]
fn pal3_vs_pal3a_lineup_protect_and_magic_sword_layout_parity() {
    use crate::openpal3::{
        combat::{
            battle::{BattleState, PhysicalActor},
            commands::BattleCommands,
            sword::MagicSwordCharge,
            timeline::Opening,
            ui::BattleUi,
        },
        states::stats::{Attributes, Resources},
    };

    // Native PAL3 (`0x570250`) vs PAL3A (`0x5ec170..0x5ec1a0`) lineup slot X coordinates.
    assert_eq!(
        lineup_slot_rects(GameType::PAL3)[0],
        [104., 188., 144., 226.]
    );
    assert_eq!(
        lineup_slot_rects(GameType::PAL3A)[0],
        [101., 188., 141., 226.]
    );
    assert_eq!(
        lineup_slot_rects(GameType::PAL3A)[5],
        [100., 131., 140., 169.]
    );

    // Native PAL3 (`0x5702b0`: rows 0..3 at y=57,94,132) vs PAL3A (`0x5ec1ac`: rows 1..3 at y=94,132).
    assert_eq!(protect_row_rect_index(GameType::PAL3, 0), 0);
    assert_eq!(protect_row_rect_index(GameType::PAL3, 1), 1);
    assert_eq!(protect_row_rect_index(GameType::PAL3, 2), 2);
    assert_eq!(protect_row_rect_index(GameType::PAL3A, 0), 1);
    assert_eq!(protect_row_rect_index(GameType::PAL3A, 1), 2);
    assert_eq!(
        PROTECT_BUTTON_RECTS[protect_row_rect_index(GameType::PAL3A, 0)][1],
        94.
    );
    assert_eq!(
        PROTECT_BUTTON_RECTS[protect_row_rect_index(GameType::PAL3A, 1)][1],
        132.
    );

    // Native PAL3 (`0x4dc25f`) shows Magic Sword at charge > 199.9f; PAL3A (`0x4cfa4e`) never shows it.
    let mut actors = std::array::from_fn(|_| None);
    let mut hero = PhysicalActor::new(
        10,
        Attributes {
            hp: 500,
            ..Default::default()
        },
        Resources {
            hp: 500,
            qi: 100,
            mp: 100,
        },
    );
    hero.magic_sword = true;
    hero.magic_sword_charge = Some(MagicSwordCharge {
        spell_id: 301,
        gain_per_marker: 20,
        charge: 200.0,
    });
    actors[0] = Some(hero);
    let pal3_commands =
        BattleCommands::new(BattleState::new(actors.clone(), Opening::PartyReady, 1, 0));
    assert!(BattleUi::magic_sword_button_visible(&pal3_commands, 0));

    let mut pal3a_battle = BattleState::new(actors, Opening::PartyReady, 1, 0);
    pal3a_battle.set_game(GameType::PAL3A);
    let pal3a_commands = BattleCommands::new(pal3a_battle);
    assert!(!BattleUi::magic_sword_button_visible(&pal3a_commands, 0));
}

#[test]
fn pal3a_five_lineup_element_counter_and_disabled_spell_tab_parity() {
    use crate::openpal3::combat::{battle::BattleState, timeline::Opening};

    // Native PAL3A `0x504440`: Water->Earth, Fire->Water, Wind->Thunder, Thunder->Fire, Earth->Wind.
    assert_eq!(BattleState::five_lineup_counter_element(0), 0);
    assert_eq!(BattleState::five_lineup_counter_element(1), 5);
    assert_eq!(BattleState::five_lineup_counter_element(2), 1);
    assert_eq!(BattleState::five_lineup_counter_element(3), 4);
    assert_eq!(BattleState::five_lineup_counter_element(4), 2);
    assert_eq!(BattleState::five_lineup_counter_element(5), 3);

    let mut battle = BattleState::new(std::array::from_fn(|_| None), Opening::Normal, 1, 0);
    battle.set_five_lineup(1, 2);
    // PAL3 never disables spell tabs for Five-Spirit Field.
    assert_eq!(battle.disabled_spell_tab(), None);

    battle.set_game(GameType::PAL3A);
    // Enemy-owned Five-Spirit Field (`owner == 2`) disables matching tab (`0x5115b8`).
    for (element, expected_tab, expected_next) in [
        (1, 0, 1), // Water -> Fire
        (2, 1, 2), // Fire -> Thunder
        (3, 3, 4), // Wind -> Earth
        (4, 2, 3), // Thunder -> Wind
        (5, 4, 0), // Earth -> Water
    ] {
        battle.set_five_lineup(element, 2);
        assert_eq!(battle.disabled_spell_tab(), Some(expected_tab));
        assert_eq!(
            BattleState::next_enabled_spell_tab(expected_tab),
            expected_next
        );
        // Ally-owned Five-Spirit Field (`owner == 1`) does not disable player spell tabs.
        battle.set_five_lineup(element, 1);
        assert_eq!(battle.disabled_spell_tab(), None);
    }

    // Native PAL3A `0x5ebeb4..0x5ebec4` badge rect.
    assert_eq!(FIVE_LINEUP_BADGE_RECT, [744., 81., 789., 141.]);
}

#[test]
fn pal3a_five_wheel_charge_stage_petal_and_transform_parity() {
    use crate::openpal3::{
        combat::{
            battle::{BattleState, PhysicalActor},
            timeline::Opening,
        },
        states::stats::{Attributes, Resources},
    };

    let mut actors = std::array::from_fn(|_| None);
    let hero = PhysicalActor::new(
        10,
        Attributes {
            hp: 500,
            ..Default::default()
        },
        Resources {
            hp: 500,
            qi: 100,
            mp: 100,
        },
    );
    let mut enemy = PhysicalActor::new(
        1,
        Attributes {
            hp: 100,
            ..Default::default()
        },
        Resources {
            hp: 0,
            qi: 0,
            mp: 0,
        },
    );
    enemy.element_table = [1u32, 0, 2, 1, 3].map(|v| (v << 16) | v);
    actors[0] = Some(hero.clone());
    actors[1] = Some(hero);
    actors[5] = Some(enemy);

    let mut battle = BattleState::new(actors, Opening::PartyReady, 1, 0);
    // PAL3 cannot use Five-Spirit Wheel.
    battle.set_five_wheel_charges([9; 5]);
    assert!(!battle.can_use_five_wheel(0));
    assert!(!battle.activate_five_wheel_petal(0, 0));
    assert!(!battle.activate_five_wheel_transform(0));

    battle.set_game(GameType::PAL3A);
    assert!(battle.can_use_five_wheel(0));
    assert!(!battle.can_use_five_wheel(1));

    // Charge clamping `0..=9` (`0x513d94`) and stage thresholds `0..=2 / 3..=5 / 6..=8 / 9` (`0x513e4a`).
    battle.set_five_wheel_charges([0, 3, 6, 9, 15]);
    assert_eq!(battle.five_wheel_charges(), [0, 3, 6, 9, 9]);
    assert_eq!(
        [0, 1, 2, 3, 4].map(|slot| battle.five_wheel_stage(slot)),
        [0, 1, 2, 3, 3]
    );
    assert_eq!(battle.five_wheel_transform_level(), 0);
    assert_eq!(battle.five_wheel_transform_turns(), 0);
    assert!(!battle.activate_five_wheel_transform(0));

    // Petal activation requires `stage == 3` (`charge == 9`), sets ally arena element, clears only that slot.
    assert!(!battle.activate_five_wheel_petal(0, 2));
    assert!(battle.activate_five_wheel_petal(0, 3)); // Wind (`slot 3 -> arena element 3`)
    assert_eq!(battle.five_lineup_element(), 3);
    assert_eq!(battle.five_lineup_owner(), 1);
    assert_eq!(battle.five_wheel_charges()[3], 0);
    assert_eq!(battle.five_wheel_charges()[4], 9);

    // Transform level = min(stages) (`1->3, 2->6, 3->9` turns, `0x513ea1..0x513f09`).
    battle.set_five_wheel_charges([3, 4, 5, 6, 9]);
    assert_eq!(battle.five_wheel_transform_level(), 1);
    assert_eq!(battle.five_wheel_transform_turns(), 3);

    battle.set_five_wheel_charges([6, 7, 8, 9, 9]);
    assert_eq!(battle.five_wheel_transform_level(), 2);
    assert_eq!(battle.five_wheel_transform_turns(), 6);

    battle.add_five_wheel_charge(0, 3);
    battle.set_five_wheel_charges([9; 5]);
    assert_eq!(battle.five_wheel_transform_level(), 3);
    assert_eq!(battle.five_wheel_transform_turns(), 9);

    // Transform activates Wolf form ("107") on slot 0, records 9 turns, clears all 5 petals, and locks wheel.
    assert!(battle.activate_five_wheel_transform(0));
    assert!(battle.actor(0).unwrap().transformed);
    assert_eq!(battle.five_wheel_transform_remaining(), 9);
    assert_eq!(battle.take_pending_party_transforms(), vec![(0, "107")]);
    assert_eq!(battle.five_wheel_charges(), [0; 5]);
    assert!(!battle.can_use_five_wheel(0));

    // ImbibeNimbus (`0x4f2c88..0x4f2ce6`) maps [Water, Fire, Wind, Thunder, Earth] -> slots [0, 1, 3, 2, 4].
    battle.absorb_enemy_five_wheel_spirits([1, 2, 3, 4, 5]);
    assert_eq!(battle.five_wheel_charges(), [1, 2, 4, 3, 5]);

    // Native PAL3A `0x4f2100..0x4f2126`: ordinary enemy death does NOT trigger ImbibeNimbus;
    // only slot 0 casting skill `0x1006` (`4102`, 摄灵法阵) absorbs spirits.
    let disabled = battle.normalize_resources();
    assert!(disabled[5]);
    assert_eq!(battle.five_wheel_charges(), [1, 2, 4, 3, 5]);

    // PersistentState clamps and stores cross-battle Five-Spirit Wheel charges (`0x50e7c8`).
    let mut persistent = crate::openpal3::states::persistent_state::PersistentState::new(
        GameType::PAL3A.app_name().to_string(),
    );
    persistent.set_five_wheel_charges([-1, 2, 5, 9, 12]);
    assert_eq!(persistent.five_wheel_charges(), [0, 2, 5, 9, 9]);
}

#[test]
fn target_pointer_matrix_matches_native_bob_and_squash_stretch() {
    use crate::openpal3::combat::arena::target_pointer_matrix;
    use radiance::math::Vec3;

    let anchor = Vec3::new(12.5, 40.0, -25.0);
    for (slot, elapsed) in [(0usize, 0.0_f32), (2, 0.35), (5, 1.25), (10, 2.7)] {
        let s = (f64::from(elapsed) * 10.0 + slot as f64).sin();
        let matrix = target_pointer_matrix(anchor, slot, elapsed);
        assert!((matrix[0][0] - 1.0).abs() < 1e-6);
        assert!((matrix[1][1] - (1.0 + 0.2 * s) as f32).abs() < 1e-5);
        assert!((matrix[2][2] - 1.0).abs() < 1e-6);
        assert!((matrix[0][3] - anchor.x).abs() < 1e-5);
        assert!((matrix[1][3] - (f64::from(anchor.y) + 6.0 + 5.0 * s) as f32).abs() < 1e-5);
        assert!((matrix[2][3] - anchor.z).abs() < 1e-5);
    }
}

#[test]
#[ignore = "requires local shipped PAL3A assets via PAL3A_ASSET_PATH"]
fn shipped_pal3a_loads_native_3d_target_pointer_cvd() {
    use crate::openpal3::{
        combat::{
            arena::{ArenaConfig, BattleArena, TARGET_POINTER_MODEL_PATH},
            timeline::ACTOR_SLOTS,
        },
        scene::mechanism_tests::UnusedFactory,
    };
    use radiance::comdef::IEntityExt;
    use radiance::math::Vec3;

    let assets = AssetManager::new_for_game(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3A_ASSET_PATH").unwrap(),
            None,
        )),
        GameType::PAL3A,
    );
    let entity = crate::openpal3::scene::try_create_entity_from_cvd_model(
        assets.component_factory(),
        assets.vfs(),
        TARGET_POINTER_MODEL_PATH,
        "test-pointer".to_string(),
        true,
    )
    .expect("shipped PAL3A pointer.cvd should load");
    assert!(!entity.children().is_empty());

    let config = ArenaConfig::load(&assets).expect("PAL3A ArenaConfig");
    let formation = [
        Some(1),
        None,
        None,
        None,
        None,
        Some(1),
        None,
        None,
        None,
        None,
        None,
    ];
    let selection = config
        .select("q01", "q01", 0)
        .expect("PAL3A q01_q01 arena selection");
    let (arena, _) =
        BattleArena::load_ordinary_entry(&assets, &config, selection, &formation, 4.0 / 3.0)
            .expect("PAL3A BattleArena");

    for slot in 0..ACTOR_SLOTS {
        let pointer = arena
            .target_pointer(slot)
            .expect("each slot should have a preloaded pointer.cvd entity");
        assert!(!pointer.visible(), "pointer {slot} must start hidden");
    }

    let anchor = Vec3::new(10.0, 50.0, -20.0);
    arena.set_target_pointer(5, Some((anchor, 0.5)));
    let enemy_pointer = arena.target_pointer(5).unwrap();
    assert!(enemy_pointer.visible());
    assert!((enemy_pointer.transform().borrow().matrix()[0][3] - 10.0).abs() < 1e-5);
    arena.set_target_pointer(5, None);
    assert!(!enemy_pointer.visible());

    // Native PAL3/PAL3A Five-Element Lineup ground array (`fivelineup.tga` + `fivelineup_center.tga`).
    let [outer, center] = arena.five_lineup_quads();
    let outer = outer.expect("shipped PAL3A fivelineup.tga should load");
    let center = center.expect("shipped PAL3A fivelineup_center.tga should load");
    assert!(!outer.visible(), "five lineup outer quad must start hidden");
    assert!(
        !center.visible(),
        "five lineup center quad must start hidden"
    );
    arena.set_five_lineup_alpha(0x3c);
    assert!(outer.visible());
    assert!(center.visible());
    arena.set_five_lineup_alpha(0);
    assert!(!outer.visible());
    assert!(!center.visible());

    let enemy_outer = arena
        .enemy_five_lineup_quad()
        .expect("shipped PAL3A [EnemyFiveLineup] quad should load");
    assert!(
        !enemy_outer.visible(),
        "enemy five lineup quad must start hidden"
    );
    arena.set_enemy_five_lineup_alpha(200);
    assert!(enemy_outer.visible());
    arena.set_enemy_five_lineup_alpha(0);
    assert!(!enemy_outer.visible());
}

#[test]
fn pal3a_imbibe_orb_homes_to_wheel_petal_and_battle_queues_enemy_death_events() {
    use crate::openpal3::{
        combat::{
            battle::{BattleState, PhysicalActor},
            timeline::Opening,
        },
        states::stats::{Attributes, Resources},
    };

    for slot in 0..5 {
        let mut orb = ImbibeOrb::spawn(slot, [180.0, 220.0], 0);
        assert!((orb.accel - 3.06).abs() < 1e-6);
        let speed = (orb.vel[0] * orb.vel[0] + orb.vel[1] * orb.vel[1]).sqrt();
        assert!((speed - 1.0).abs() < 1e-5);
        assert!(orb.vel[0] > 0.0, "wheel is on the right side of the screen");

        let mut arrived = false;
        for _ in 0..180 {
            if orb.step(1.0 / 60.0) {
                arrived = true;
                break;
            }
        }
        assert!(arrived, "ImbibeOrb for petal {slot} must arrive");
    }

    let orb1 = ImbibeOrb::spawn(0, [180.0, 220.0], 1);
    assert!((orb1.accel - 3.06).abs() > 1e-3);

    // Verify BattleState queues `pending_imbibe_events` on PAL3A `ImbibeNimbus` (`0x4f2af1`) only.
    let mut actors = std::array::from_fn(|_| None);
    actors[0] = Some(PhysicalActor::new(
        10,
        Attributes {
            hp: 500,
            attack: 100,
            ..Default::default()
        },
        Resources {
            hp: 500,
            qi: 100,
            mp: 100,
        },
    ));
    let mut enemy = PhysicalActor::new(
        1,
        Attributes {
            hp: 100,
            ..Default::default()
        },
        Resources {
            hp: 20,
            qi: 0,
            mp: 0,
        },
    );
    enemy.element_table = [2u32, 1, 0, 3, 1];
    actors[5] = Some(enemy);

    let mut pal3 = BattleState::new(actors.clone(), Opening::PartyReady, 1, 0);
    pal3.resolve_pal3a_imbibe_nimbus();
    assert!(pal3.take_pending_imbibe_events().is_empty());

    let mut pal3a = BattleState::new(actors, Opening::PartyReady, 1, 0);
    pal3a.set_game(GameType::PAL3A);
    pal3a.resolve_pal3a_imbibe_nimbus();
    assert_eq!(
        pal3a.take_pending_imbibe_events(),
        vec![(5, [2, 1, 0, 3, 1])]
    );
    assert!(pal3a.take_pending_imbibe_events().is_empty());
    assert_eq!(pal3a.actor(5).unwrap().vitals.current.hp, 0);
}

#[test]
fn command_wheel_keyboard_navigation_matches_native_pal3a_tables() {
    let all = [true; 9];
    let mut controls = CommandButtons::default();

    // Up (`0x50fec0`): 0(attack) -> 2(magic) -> 8(defence) -> 3(item) -> 7(protect) -> 4(lineup) -> 5(ai) -> 1(skill) -> 6(flee) -> 2(magic)
    let expected_up = [2, 8, 3, 7, 4, 5, 1, 6, 2];
    for &exp in &expected_up {
        assert_eq!(controls.handle_key(all, CommandWheelKey::Up), None);
        assert_eq!(controls.focused, Some(exp));
    }

    // Reset (Space, `0x50f414` -> `DefaultKey` `0x50f538`) returns focus to Attack (0).
    assert_eq!(controls.handle_key(all, CommandWheelKey::Reset), None);
    assert_eq!(controls.focused, Some(0));

    // Down (`0x50fe9c`): 0 -> 4(lineup) -> 7(protect) -> 3(item) -> 8(defence) -> 2(magic) -> 6(flee) -> 1(skill) -> 5(ai) -> 4(lineup)
    let expected_down = [4, 7, 3, 8, 2, 6, 1, 5, 4];
    for &exp in &expected_down {
        assert_eq!(controls.handle_key(all, CommandWheelKey::Down), None);
        assert_eq!(controls.focused, Some(exp));
    }

    // Left (`0x50fe78`) from outer AI (5) jumps to middle Skill (1), then cycles 1 -> 3 -> 0 -> 1.
    controls.focused = Some(5);
    for exp in [1, 3, 0, 1] {
        controls.handle_key(all, CommandWheelKey::Left);
        assert_eq!(controls.focused, Some(exp));
    }

    // Right (`0x50fe54`) from Attack (0) cycles 0 -> 3 -> 1 -> 0; from Protect (7) jumps to Item (3).
    controls.focused = Some(0);
    for exp in [3, 1, 0] {
        controls.handle_key(all, CommandWheelKey::Right);
        assert_eq!(controls.focused, Some(exp));
    }
    controls.focused = Some(7);
    controls.handle_key(all, CommandWheelKey::Right);
    assert_eq!(controls.focused, Some(3));

    // Skips disabled buttons cleanly.
    let mut partial = [true; 9];
    partial[2] = false; // Magic disabled
    partial[8] = false; // Defence disabled
    controls.focused = Some(0);
    controls.handle_key(partial, CommandWheelKey::Up);
    assert_eq!(controls.focused, Some(3)); // skips 2 & 8 -> lands on Item (3)

    // Hovering highlight (`states[focused] = 1`) and mouse hover clearing keyboard focus.
    let idle = super::super::spell_selection::SpellMouseInput::default();
    controls.update(partial, [false; 9], idle, true);
    assert_eq!(controls.states[3], 1);
    let mut hovered = [false; 9];
    hovered[1] = true;
    controls.update(partial, hovered, idle, true);
    assert_eq!(controls.focused, None);
    assert_eq!(controls.states[1], 1);

    // Confirm (Enter, `0x50f48b`) triggers focused enabled button with `wa001` click cue.
    controls.focused = Some(3);
    assert_eq!(
        controls.handle_key(partial, CommandWheelKey::Confirm),
        Some(3)
    );
    assert_eq!(controls.focused, None);
    assert_eq!(controls.audio.last().unwrap().name, "wa001");
}

#[test]
fn pal3a_combat_panel_list_description_and_ai_nameplate_rects_match_native() {
    use super::super::spell_selection;
    use crate::GameType;

    // PAL3 constants remain unchanged.
    assert_eq!(
        spell_selection::panel_for_game(GameType::PAL3),
        [2., 278., 251., 484.]
    );
    assert_eq!(
        spell_selection::list_for_game(GameType::PAL3),
        [39., 78., 241., 175.]
    );
    assert_eq!(
        spell_selection::item_panel_for_game(GameType::PAL3),
        [6., 278., 255., 484.]
    );
    assert_eq!(
        spell_selection::item_list_for_game(GameType::PAL3),
        [39., 78., 241., 175.]
    );
    assert_eq!(
        spell_selection::skill_list_for_game(GameType::PAL3),
        [39., 110., 241., 226.]
    );
    assert_eq!(
        spell_selection::skill_row_text_positions_for_game(GameType::PAL3, 0),
        [[49., 114.], [199., 114.]]
    );
    assert_eq!(ai_nameplate_rect(GameType::PAL3), [57., 31., 95., 47.]);

    // PAL3A verified rects from `PAL3Aunpacked.exe` (`0x5ebea0..0x5ec340`).
    assert_eq!(
        spell_selection::panel_for_game(GameType::PAL3A),
        [2., 258., 251., 484.]
    );
    assert_eq!(
        spell_selection::list_for_game(GameType::PAL3A),
        [39., 78., 253., 197.]
    );
    assert_eq!(
        spell_selection::item_panel_for_game(GameType::PAL3A),
        [6., 258., 255., 484.]
    );
    assert_eq!(
        spell_selection::item_list_for_game(GameType::PAL3A),
        [39., 78., 241., 196.]
    );
    assert_eq!(
        spell_selection::skill_list_for_game(GameType::PAL3A),
        [39., 92., 247., 228.]
    );
    assert_eq!(
        spell_selection::skill_row_text_positions_for_game(GameType::PAL3A, 0),
        [[49., 96.], [199., 96.]]
    );
    assert_eq!(ai_nameplate_rect(GameType::PAL3A), [57., 31., 106., 47.]);

    // Description baselines shift down by +26px (`170 -> 196`) on PAL3A's taller 226px panels.
    let pal3_spell = spell_selection::description_glyphs_for_game(GameType::PAL3, "火");
    let pal3a_spell = spell_selection::description_glyphs_for_game(GameType::PAL3A, "火");
    assert_eq!(pal3_spell[0].position, [48., 194.]);
    assert_eq!(pal3a_spell[0].position, [48., 220.]);

    let pal3_item = spell_selection::item_description_glyphs_for_game(GameType::PAL3, "药");
    let pal3a_item = spell_selection::item_description_glyphs_for_game(GameType::PAL3A, "药");
    assert_eq!(pal3_item[0].position, [45., 194.]);
    assert_eq!(pal3a_item[0].position, [45., 220.]);

    let pal3_skill = spell_selection::skill_description_glyphs_for_game(GameType::PAL3, "技");
    let pal3a_skill = spell_selection::skill_description_glyphs_for_game(GameType::PAL3A, "技");
    assert_eq!(pal3_skill[0].position, [47., 243.]);
    assert_eq!(pal3a_skill[0].position, [47., 249.]);

    // PAL3A party HUD slot 0 gauges/numbers use uniform PANEL_X[0]+107 (no PAL3 +12px sword-bar shift).
    use super::super::party_hud;
    assert_eq!(
        party_hud::gauge_rect_for_game(GameType::PAL3, 0, 0),
        [119, 519, 204, 531]
    );
    assert_eq!(
        party_hud::gauge_rect_for_game(GameType::PAL3A, 0, 0),
        [107, 519, 192, 531]
    );
    assert_eq!(
        party_hud::gauge_rect_for_game(GameType::PAL3A, 0, 1),
        [116, 545, 201, 557]
    );
    assert_eq!(
        party_hud::gauge_rect_for_game(GameType::PAL3A, 0, 2),
        [109, 573, 194, 585]
    );
    assert_eq!(
        party_hud::number_position_for_game(GameType::PAL3A, 0, 0),
        [129., 524.]
    );
    assert_eq!(
        party_hud::gauge_rect_for_game(GameType::PAL3A, 1, 0),
        party_hud::gauge_rect_for_game(GameType::PAL3, 1, 0)
    );
    // PAL3A portraits (`64x93` at `+33, +12` -> y=503) and nameplates (`20x50` at `+24, +34` -> y=525).
    assert_eq!(
        party_hud::portrait_rect_for_game(GameType::PAL3A, 0),
        [33, 503, 97, 596]
    );
    assert_eq!(
        party_hud::portrait_rect_for_game(GameType::PAL3, 0),
        [43, 505, 107, 587]
    );
    assert_eq!(
        party_hud::name_rect_for_game(GameType::PAL3A, 0),
        [24, 525, 44, 575]
    );
    assert_eq!(
        party_hud::name_rect_for_game(GameType::PAL3A, 3),
        [624, 525, 644, 575]
    );
    assert_eq!(
        party_hud::name_rect_for_game(GameType::PAL3, 0),
        [38, 530, 58, 562]
    );
    // PAL3A TricknameBack banner is centered (`(800 - 161) / 2 = 319`, `0x50cc4e..0x50cc7b`).
    use super::super::spell_name;
    assert_eq!(
        spell_name::banner_rect_for_game(GameType::PAL3),
        [300, 30, 461, 87]
    );
    assert_eq!(
        spell_name::banner_rect_for_game(GameType::PAL3A),
        [319, 30, 480, 87]
    );
    let pal3_bn: Vec<_> = spell_name::glyphs_for_game(GameType::PAL3, "火").collect();
    let pal3a_bn: Vec<_> = spell_name::glyphs_for_game(GameType::PAL3A, "火").collect();
    assert_eq!(pal3a_bn[0].1[0] - pal3_bn[0].1[0], 19);
    assert_eq!(pal3a_bn[0].1[1], 48);

    // Visible row counts, selection highlights, and UIScrollBar layouts (`PAL3Aunpacked.exe` 0x449e3d..0x44a615).
    use super::super::spell_scroll::{ScrollLayout, SpellScroll};

    let pal3_magic_list = spell_selection::list_for_game(GameType::PAL3);
    let pal3a_magic_list = spell_selection::list_for_game(GameType::PAL3A);
    let pal3a_item_list = spell_selection::item_list_for_game(GameType::PAL3A);
    let pal3_skill_list = spell_selection::skill_list_for_game(GameType::PAL3);
    let pal3a_skill_list = spell_selection::skill_list_for_game(GameType::PAL3A);

    assert_eq!(spell_selection::visible_rows(pal3_magic_list), 5);
    assert_eq!(spell_selection::visible_rows(pal3a_magic_list), 6);
    assert_eq!(spell_selection::visible_rows(pal3a_item_list), 6);
    assert_eq!(spell_selection::visible_rows(pal3_skill_list), 6);
    assert_eq!(spell_selection::visible_rows(pal3a_skill_list), 7);

    // Row 5 (6th row) in PAL3A Magic and Row 6 (7th row) in PAL3A Skill are non-inverted.
    assert_eq!(
        spell_selection::selection_rect_for_list(pal3a_magic_list, 5),
        [6.5, 99., 196.5, 116.]
    );
    assert_eq!(
        spell_selection::selection_rect_for_list(pal3a_skill_list, 6),
        [6.5, 118., 190.5, 135.]
    );

    // PAL3 magic keeps exact PAL3_LIST oracle geometry (54/50, 186..202, 81..97).
    let pal3_layout = ScrollLayout::for_list(GameType::PAL3, pal3_magic_list, 30);
    assert_eq!(pal3_layout, ScrollLayout::PAL3_LIST);

    // PAL3A magic: 214x119, 6 rows, 30px slider -> scroll_left=198, down_top=103, thumb_max=75, span=61.
    let pal3a_magic_layout = ScrollLayout::for_list(GameType::PAL3A, pal3a_magic_list, 30);
    assert_eq!(pal3a_magic_layout.visible_rows, 6);
    assert_eq!(pal3a_magic_layout.scroll_left(), 198);
    assert_eq!(pal3a_magic_layout.down_top(), 103);
    assert_eq!(pal3a_magic_layout.thumb_max(), 75);
    assert_eq!(pal3a_magic_layout.position_span, 61);
    let mut magic_scroll = SpellScroll::new_with_layout(pal3a_magic_layout, 8, 0);
    let pieces = magic_scroll.pieces();
    assert_eq!(pieces[0].1, [198, 0, 214, 16]);
    assert_eq!(pieces[1].1, [198, 103, 214, 119]);
    assert_eq!(pieces[2].1, [193, 14, 219, 44]);

    // PAL3A item: 202x118, 6 rows, 28px slider -> scroll_left=186, down_top=102, thumb_max=76, span=62.
    let pal3a_item_layout = ScrollLayout::for_list(GameType::PAL3A, pal3a_item_list, 28);
    assert_eq!(pal3a_item_layout.visible_rows, 6);
    assert_eq!(pal3a_item_layout.thumb_max(), 76);
    assert_eq!(pal3a_item_layout.position_span, 62);

    // PAL3A skill: 208x136, 7 rows, 30px slider -> scroll_left=192, down_top=120, thumb_max=92, span=78.
    let pal3a_skill_layout = ScrollLayout::for_list(GameType::PAL3A, pal3a_skill_list, 30);
    assert_eq!(pal3a_skill_layout.visible_rows, 7);
    assert_eq!(pal3a_skill_layout.scroll_left(), 192);
    assert_eq!(pal3a_skill_layout.down_top(), 120);
    assert_eq!(pal3a_skill_layout.thumb_max(), 92);
    assert_eq!(pal3a_skill_layout.position_span, 78);
}
