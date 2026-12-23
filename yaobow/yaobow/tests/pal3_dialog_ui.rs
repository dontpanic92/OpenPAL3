#![cfg(feature = "pal3-runtime")]

//! Native PAL3/PAL3A dialog rendering and input regressions.

use crosscom::ComRc;
use radiance_scripting::{
    comdef::services::{IAtlasPage, ISprite, ISpriteImpl, ISpriteServiceImpl},
    services::ui_host_recording::{RecordingUiHost, UiCall},
};
use shared::openpal3::{comdef::IPal3DialogRenderer, dialog::Pal3DialogRenderer};

mod comdef {
    pub use radiance_scripting::comdef::*;
}

struct TestSprite {
    id: i32,
    width: i32,
    height: i32,
}
radiance_scripting::ComObject_Sprite!(crate::TestSprite);
impl ISpriteImpl for TestSprite {
    fn com_id(&self) -> i32 {
        self.id
    }
    fn width(&self) -> i32 {
        self.width
    }
    fn height(&self) -> i32 {
        self.height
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

#[derive(Default)]
struct TestSprites {
    missing_chrome: bool,
}
radiance_scripting::ComObject_SpriteService!(crate::TestSprites);
impl ISpriteServiceImpl for TestSprites {
    fn load_sprite(&self, path: &str) -> Option<ComRc<ISprite>> {
        if path.contains("MISSING")
            || (self.missing_chrome
                && (path.contains("/dlg")
                    || path.contains("/page")
                    || path.contains("/note")
                    || path.ends_with("SelPic.tga")
                    || path.contains("/time")))
        {
            return None;
        }
        let (id, width, height) = if path.contains("/ROLE/") {
            (77, if path.contains("EMPTY") { 0 } else { 256 }, 512)
        } else if path.contains("/page") {
            (if path.ends_with("page0.tga") { 89 } else { 88 }, 32, 32)
        } else if path.contains("/flex/dlg.tga") {
            (sprite_id(path), 1024, 128)
        } else if path.contains("/flex/dlg") {
            (sprite_id(path), 32, 32)
        } else {
            (path.bytes().map(i32::from).sum(), 16, 16)
        };
        Some(ComRc::from_object(TestSprite { id, width, height }))
    }
    fn load_atlas_page(&self, _: &str) -> Option<ComRc<IAtlasPage>> {
        None
    }
}

#[test]
fn choices_use_native_art_gbk_sizing_and_fitted_coordinates_without_numbering() {
    for game in [shared::GameType::PAL3, shared::GameType::PAL3A] {
        for (width, height, scale, ox, oy) in [
            (800, 600, 1., 0., 0.),
            (1600, 600, 1., 400., 0.),
            (400, 300, 0.5, 0., 0.),
        ] {
            let renderer = Pal3DialogRenderer::create_for_game(
                ComRc::from_object(TestSprites::default()),
                game,
            );
            let (recorder, ui) = RecordingUiHost::create();
            recorder.set_display_size(width, height);
            renderer.begin_selection();
            renderer.add_selection("A");
            renderer.add_selection("中文");
            assert_eq!(renderer.render_selection(ui.clone(), true, true, true), -1);
            let y = if game == shared::GameType::PAL3A {
                280.
            } else {
                278.
            };
            let labels: Vec<_> = recorder
                .calls
                .borrow()
                .iter()
                .filter_map(|call| match call {
                    UiCall::TextAt { x, y, s, .. } => Some((*x, *y, s.clone())),
                    _ => None,
                })
                .collect();
            assert_eq!(
                labels,
                [
                    (ox + 368. * scale, oy + y * scale, "A".into()),
                    (ox + 368. * scale, oy + (y + 20.) * scale, "中文".into())
                ]
            );
            assert!(recorder.calls.borrow().iter().any(|call| matches!(call,
                UiCall::ImageRect { texture_com_id, x0, y0, .. }
                if *texture_com_id == sprite_id("/basedata/basedata/ui/flex/note0.tga")
                    && *x0 == ox + 350. * scale && *y0 == oy + 260. * scale)));
            *recorder.mouse_pos.borrow_mut() = (ox + 380. * scale, oy + (y + 21.) * scale);
            recorder.calls.borrow_mut().clear();
            assert_eq!(
                renderer.render_selection(ui.clone(), false, false, false),
                -1
            );
            assert!(recorder.calls.borrow().iter().any(|call| matches!(call,
                UiCall::TintedImageRect { texture_com_id, rect, .. }
                if *texture_com_id == sprite_id("/basedata/basedata/ui/scene/SelPic.tga")
                    && *rect == [ox + 364. * scale, oy + (y + 20.) * scale,
                        ox + 422. * scale, oy + (y + 38.) * scale])));
            assert_eq!(
                renderer.render_selection(ui.clone(), true, false, false),
                -1
            );
            assert_eq!(renderer.render_selection(ui.clone(), false, false, true), 0);
        }
    }
}

#[test]
fn choice_input_captures_opening_holds_and_distinguishes_native_arrow_defaults() {
    for game in [shared::GameType::PAL3, shared::GameType::PAL3A] {
        let renderer =
            Pal3DialogRenderer::create_for_game(ComRc::from_object(TestSprites::default()), game);
        let (recorder, ui) = RecordingUiHost::create();
        recorder.set_display_size(800, 600);
        renderer.begin_selection();
        renderer.add_selection("first");
        renderer.add_selection("second");
        *recorder.mouse_pos.borrow_mut() = (380., 305.);
        recorder.set_mouse_down(true);
        assert_eq!(
            renderer.render_selection(ui.clone(), false, false, true),
            -1
        );
        assert_eq!(
            renderer.render_selection(ui.clone(), false, false, false),
            -1
        );
        recorder.set_mouse_down(false);
        assert_eq!(
            renderer.render_selection(ui.clone(), false, false, false),
            -1
        );
        recorder.set_mouse_down(true);
        assert_eq!(
            renderer.render_selection(ui.clone(), false, false, false),
            1
        );

        renderer.begin_selection();
        renderer.add_selection("first");
        renderer.add_selection("second");
        recorder.set_mouse_down(false);
        *recorder.mouse_pos.borrow_mut() = (0., 0.);
        assert_eq!(
            renderer.render_selection(ui.clone(), false, false, false),
            -1
        );
        assert_eq!(
            renderer.render_selection(ui.clone(), true, false, false),
            -1
        );
        assert_eq!(
            renderer.render_selection(ui.clone(), false, false, true),
            if game == shared::GameType::PAL3A {
                1
            } else {
                -1
            }
        );

        renderer.begin_selection();
        renderer.add_selection("first");
        renderer.add_selection("second");
        *recorder.mouse_pos.borrow_mut() = (380., 305.);
        assert_eq!(
            renderer.render_selection(ui.clone(), false, false, false),
            -1
        );
        assert_eq!(
            renderer.render_selection(ui.clone(), false, false, false),
            -1
        );
        assert_eq!(
            renderer.render_selection(ui.clone(), true, false, false),
            -1
        );
        recorder.set_mouse_down(true);
        assert_eq!(
            renderer.render_selection(ui.clone(), false, false, false),
            1
        );
    }
}

#[test]
fn choices_reject_outside_and_second_cycle_clicks_and_tolerate_missing_art() {
    let renderer = Pal3DialogRenderer::create(ComRc::from_object(TestSprites {
        missing_chrome: true,
    }));
    let (recorder, ui) = RecordingUiHost::create();
    recorder.set_display_size(0, 600);
    renderer.begin_selection();
    renderer.add_selection("first");
    renderer.add_selection("second");
    assert_eq!(
        renderer.render_selection(ui.clone(), false, false, true),
        -1
    );
    assert!(recorder.calls.borrow().is_empty());
    recorder.set_display_size(800, 600);
    assert_eq!(
        renderer.render_selection(ui.clone(), false, false, true),
        -1
    );
    recorder.set_mouse_down(true);
    assert_eq!(
        renderer.render_selection(ui.clone(), false, false, false),
        -1
    );
    recorder.set_mouse_down(false);
    assert_eq!(
        renderer.render_selection(ui.clone(), false, false, false),
        -1
    );
    *recorder.mouse_pos.borrow_mut() = (380., 305.);
    recorder.set_mouse_down(true);
    assert_eq!(
        renderer.render_selection(ui.clone(), false, false, false),
        -1
    );
    assert!(
        recorder
            .calls
            .borrow()
            .iter()
            .any(|call| matches!(call, UiCall::FillRect { .. }))
    );
    assert!(!recorder.calls.borrow().iter().any(|call| matches!(
        call,
        UiCall::ImageRect { .. } | UiCall::TintedImageRect { .. }
    )));
    recorder.set_mouse_down(false);
    assert_eq!(
        renderer.render_selection(ui.clone(), false, false, false),
        -1
    );
    recorder.time_milliseconds.set(101);
    assert_eq!(
        renderer.render_selection(ui.clone(), false, false, false),
        -1
    );
    recorder.set_mouse_down(true);
    assert_eq!(
        renderer.render_selection(ui.clone(), false, false, false),
        1
    );
    renderer.begin_selection();
    assert_eq!(renderer.render_selection(ui.clone(), true, true, true), -1);
    assert_eq!(renderer.render_selection(ui.clone(), true, true, true), -1);
}

#[test]
fn timed_prompts_acknowledge_or_expire_strictly_after_four_seconds_with_timeout_priority() {
    for game in [shared::GameType::PAL3, shared::GameType::PAL3A] {
        let renderer =
            Pal3DialogRenderer::create_for_game(ComRc::from_object(TestSprites::default()), game);
        let (recorder, ui) = RecordingUiHost::create();
        recorder.set_display_size(800, 600);
        renderer.begin_timed_dialog();
        assert_eq!(
            renderer.render_timed_dialog(ui.clone(), "wait", 0.5, false),
            -1
        );
        assert_eq!(
            renderer.render_timed_dialog(ui.clone(), "wait", 3.5, false),
            -1
        );
        assert_eq!(
            renderer.render_timed_dialog(ui.clone(), "wait", 0.125, true),
            0
        );
        assert_eq!(
            renderer.render_timed_dialog(ui.clone(), "wait", 0., true),
            0
        );
        renderer.clear_avatar();
        renderer.begin_timed_dialog();
        assert_eq!(
            renderer.render_timed_dialog(ui.clone(), "answer", 0.5, true),
            1
        );
        renderer.clear_avatar();
        renderer.begin_timed_dialog();
        assert_eq!(
            renderer.render_timed_dialog(ui.clone(), "deadline", 0.5, false),
            -1
        );
        assert_eq!(
            renderer.render_timed_dialog(ui.clone(), "deadline", 3.5, true),
            1
        );
    }
}

#[test]
fn timed_prompt_presentation_uses_pal3_countdown_but_pal3a_sliding_background() {
    for game in [shared::GameType::PAL3, shared::GameType::PAL3A] {
        let renderer =
            Pal3DialogRenderer::create_for_game(ComRc::from_object(TestSprites::default()), game);
        let (recorder, ui) = RecordingUiHost::create();
        recorder.set_display_size(800, 600);
        renderer.begin_timed_dialog();
        assert_eq!(
            renderer.render_timed_dialog(ui.clone(), "wait", 0.25, true),
            if game == shared::GameType::PAL3A {
                -1
            } else {
                1
            }
        );
        if game == shared::GameType::PAL3A {
            assert!(
                !recorder
                    .calls
                    .borrow()
                    .iter()
                    .any(|call| matches!(call, UiCall::TextAt { .. }))
            );
            assert!(recorder.calls.borrow().iter().any(|call| matches!(call,
                UiCall::ImageRect { texture_com_id, y0, .. }
                if *texture_com_id == sprite_id("/basedata/basedata/ui/flex/dlg.tga") && *y0 > 472. && *y0 < 600.)));
            recorder.calls.borrow_mut().clear();
            assert_eq!(
                renderer.render_timed_dialog(ui.clone(), "wait", 0.5, false),
                -1
            );
            assert!(!recorder.calls.borrow().iter().any(|call| matches!(call,
                UiCall::ImageRect { texture_com_id, .. }
                if *texture_com_id == sprite_id("/basedata/basedata/ui/scene/timebk.tga")
                    || *texture_com_id == sprite_id("/basedata/basedata/ui/scene/timep.tga"))));
        } else {
            renderer.clear_avatar();
            renderer.begin_timed_dialog();
            recorder.calls.borrow_mut().clear();
            assert_eq!(
                renderer.render_timed_dialog(ui.clone(), "wait", 2., false),
                -1
            );
            assert!(recorder.calls.borrow().iter().any(|call| matches!(call,
                UiCall::ImageRect { texture_com_id, x0, y0, x1, y1, u1, .. }
                if *texture_com_id == sprite_id("/basedata/basedata/ui/scene/timep.tga")
                    && (*x0, *y0, *x1, *y1, *u1) == (337., 577., 400., 591., 0.4375))));
            assert!(!recorder.calls.borrow().iter().any(|call| matches!(call,
                UiCall::ImageRect { texture_com_id, .. }
                if *texture_com_id == sprite_id("/basedata/basedata/ui/scene/timeclose.tga"))));
        }
    }
}

fn sprite_id(path: &str) -> i32 {
    path.bytes().map(i32::from).sum()
}

#[test]
fn dialog_opening_matches_original_rectangles_and_paints_complete_pages_only_when_ready() {
    for game in [shared::GameType::PAL3, shared::GameType::PAL3A] {
        let frames = if game == shared::GameType::PAL3 {
            [
                (0., [384., 510., 416., 542.]),
                (0.0625, [327., 502., 472., 549.]),
                (0.0625, [192., 484., 608., 568.]),
                (0.125, [0., 458., 800., 594.]),
            ]
        } else {
            [
                (0., [0., 600., 800., 728.]),
                (0.125, [0., 546., 800., 674.]),
                (0.125, [0., 493., 800., 621.]),
                (0.125, [0., 472., 800., 600.]),
            ]
        };
        for (width, height, scale, ox) in [(1600, 600, 1., 400.), (400, 300, 0.5, 0.)] {
            let renderer = Pal3DialogRenderer::create_for_game(
                ComRc::from_object(TestSprites::default()),
                game,
            );
            let (recorder, ui) = RecordingUiHost::create();
            recorder.set_display_size(width, height);
            renderer.set_avatar("JT", "JT00", 0);
            renderer.begin_dialog();
            for (index, (dt, bounds)) in frames.into_iter().enumerate() {
                recorder.calls.borrow_mut().clear();
                renderer.render_dialog(ui.clone(), "AB一CD二", dt);
                let ready = index == 3;
                let text = recorded_text(&recorder);
                assert_eq!(text, if ready { "AB一CD二" } else { "" });
                let calls = recorder.calls.borrow();
                assert_eq!(
                    calls.iter().any(|call| matches!(
                        call,
                        UiCall::ImageRect {
                            texture_com_id: 77,
                            ..
                        }
                    )),
                    ready
                );
                let panel: Vec<_> = calls
                    .iter()
                    .filter_map(|call| match call {
                        UiCall::ImageRect {
                            texture_com_id,
                            x0,
                            y0,
                            x1,
                            y1,
                            ..
                        } if (0..9).any(|tile| {
                            *texture_com_id
                                == sprite_id(&format!("/basedata/basedata/ui/flex/dlg{tile}.tga"))
                        }) || *texture_com_id
                            == sprite_id("/basedata/basedata/ui/flex/dlg.tga") =>
                        {
                            Some([*x0, *y0, *x1, *y1])
                        }
                        _ => None,
                    })
                    .collect();
                assert!(!panel.is_empty());
                let actual = [
                    panel.iter().map(|r| r[0]).fold(f32::INFINITY, f32::min),
                    panel.iter().map(|r| r[1]).fold(f32::INFINITY, f32::min),
                    panel.iter().map(|r| r[2]).fold(f32::NEG_INFINITY, f32::max),
                    panel.iter().map(|r| r[3]).fold(f32::NEG_INFINITY, f32::max),
                ];
                assert_eq!(
                    actual,
                    [
                        ox + bounds[0] * scale,
                        bounds[1] * scale,
                        ox + bounds[2] * scale,
                        bounds[3] * scale
                    ]
                );
                drop(calls);
                assert!(
                    renderer.advance_page(),
                    "opening input must not skip the first page"
                );
            }
            recorder.calls.borrow_mut().clear();
            renderer.render_dialog(ui.clone(), "AB一CD二", 0.);
            assert_eq!(recorded_text(&recorder), "AB一CD二");
            assert!(!renderer.advance_page());
        }
    }
}

#[test]
fn explicit_dialog_pages_preserve_color_wrapping_and_reset_without_reopening() {
    for game in [shared::GameType::PAL3, shared::GameType::PAL3A] {
        let renderer =
            Pal3DialogRenderer::create_for_game(ComRc::from_object(TestSprites::default()), game);
        let (recorder, ui) = RecordingUiHost::create();
        recorder.set_display_size(800, 600);
        renderer.begin_dialog();
        renderer.render_dialog(ui.clone(), r"\i甲\p乙\r丙\p", 1.);
        renderer.render_dialog(ui.clone(), r"\i甲\p乙\r丙\p", 0.);
        assert!(renderer.advance_page());
        recorder.calls.borrow_mut().clear();
        renderer.render_dialog(ui.clone(), r"\i甲\p乙\r丙\p", 0.);
        assert_eq!(recorded_text(&recorder), "乙丙");
        let colors: Vec<_> = recorder
            .calls
            .borrow()
            .iter()
            .filter_map(|call| match call {
                UiCall::TextAt { b, .. } => Some(*b),
                _ => None,
            })
            .collect();
        assert_eq!(colors, [0., 1.]);
        assert!(renderer.advance_page());
        recorder.calls.borrow_mut().clear();
        renderer.render_dialog(ui.clone(), r"\i甲\p乙\r丙\p", 0.);
        assert_eq!(recorded_text(&recorder), "");
        assert!(!renderer.advance_page());

        renderer.begin_dialog();
        let capacity = if game == shared::GameType::PAL3 {
            180
        } else {
            144
        };
        let text = format!("{}\\p尾", "一".repeat(capacity + 1));
        renderer.render_dialog(ui.clone(), &text, 1.);
        recorder.calls.borrow_mut().clear();
        renderer.render_dialog(ui.clone(), &text, 0.);
        assert_eq!(recorded_text(&recorder), "一".repeat(capacity));
        assert!(renderer.advance_page());
        recorder.calls.borrow_mut().clear();
        renderer.render_dialog(ui.clone(), &text, 0.);
        assert_eq!(recorded_text(&recorder), "一");
        assert!(renderer.advance_page());
        recorder.calls.borrow_mut().clear();
        renderer.render_dialog(ui.clone(), &text, 0.);
        assert_eq!(recorded_text(&recorder), "尾");
        assert!(!renderer.advance_page());
    }
}

#[test]
fn opening_survives_missing_art_and_bad_deltas_and_keeps_each_games_timed_input_gate() {
    for game in [shared::GameType::PAL3, shared::GameType::PAL3A] {
        let renderer = Pal3DialogRenderer::create_for_game(
            ComRc::from_object(TestSprites {
                missing_chrome: true,
            }),
            game,
        );
        let (recorder, ui) = RecordingUiHost::create();
        recorder.set_display_size(800, 600);
        renderer.begin_dialog();
        for dt in [0., -1., f32::NAN, f32::INFINITY] {
            recorder.calls.borrow_mut().clear();
            renderer.render_dialog(ui.clone(), "visible fallback", dt);
            assert_eq!(recorded_text(&recorder), "");
            assert!(renderer.advance_page());
        }
        renderer.render_dialog(ui.clone(), "visible fallback", 1.);
        assert_eq!(recorded_text(&recorder), "visible fallback");
        renderer.begin_timed_dialog();
        assert_eq!(
            renderer.render_timed_dialog(ui.clone(), "timed", 0.0625, false),
            -1
        );
        assert_eq!(
            renderer.render_timed_dialog(ui.clone(), "timed", 0.0625, true),
            if game == shared::GameType::PAL3 {
                1
            } else {
                -1
            }
        );
        renderer.clear_avatar();
        recorder.calls.borrow_mut().clear();
        renderer.render_dialog(ui.clone(), "reset", 0.);
        assert_eq!(recorded_text(&recorder), "reset");
    }
}

fn recorded_text(recorder: &RecordingUiHost) -> String {
    recorder
        .calls
        .borrow()
        .iter()
        .filter_map(|call| match call {
            UiCall::TextAt { s, .. } => Some(s.as_str()),
            _ => None,
        })
        .collect()
}

#[test]
fn native_dialog_preserves_portraits_markup_wrapping_and_pagination_without_a_script_host() {
    assert_dialog_behavior(Pal3DialogRenderer::create(ComRc::from_object(
        TestSprites::default(),
    )));
}

#[test]
fn native_dialog_blinks_at_original_boundaries_and_tolerates_missing_art() {
    let (recorder, ui) = RecordingUiHost::create();
    recorder.set_display_size(800, 600);
    let renderer = Pal3DialogRenderer::create(ComRc::from_object(TestSprites::default()));
    for frame in 1..=10 {
        recorder.calls.borrow_mut().clear();
        renderer.render_dialog(ui.clone(), "", 0.1);
        let indicator = if (5..10).contains(&frame) { 89 } else { 88 };
        assert!(recorder.calls.borrow().iter().any(|call| matches!(
            call, UiCall::ImageRect { texture_com_id, .. } if *texture_com_id == indicator
        )));
    }
    let renderer = Pal3DialogRenderer::create(ComRc::from_object(TestSprites {
        missing_chrome: true,
    }));
    for face in ["MISSING", "EMPTY"] {
        recorder.calls.borrow_mut().clear();
        renderer.set_avatar("JT", face, 1);
        renderer.render_dialog(ui.clone(), "hello", 0.);
        assert!(
            !recorder
                .calls
                .borrow()
                .iter()
                .any(|call| matches!(call, UiCall::ImageRect { .. }))
        );
        assert_eq!(
            recorder
                .calls
                .borrow()
                .iter()
                .filter_map(|call| match call {
                    UiCall::TextAt { s, .. } => Some(s.as_str()),
                    _ => None,
                })
                .collect::<String>(),
            "hello"
        );
    }
}

#[test]
fn native_curtain_covers_the_viewport_and_preserves_input_on_empty_frames() {
    let renderer = Pal3DialogRenderer::create(ComRc::from_object(TestSprites::default()));
    let (recorder, ui) = RecordingUiHost::create();
    for down in [false, true] {
        recorder.set_mouse_down(down);
        for (width, height) in [(0, 600), (800, 0), (-1, 600), (1600, 600), (400, 300)] {
            recorder.set_display_size(width, height);
            let valid = width > 0 && height > 0;
            for curtain in [0_f32, 0.5, 1., -0.5, -1.] {
                recorder.calls.borrow_mut().clear();
                recorder.press_latch.set(42);
                renderer.set_curtain(curtain);
                renderer.render_curtain(ui.clone());
                if valid && curtain != 0. {
                    let shade = if curtain < 0. { 1. } else { 0. };
                    assert_eq!(
                        *recorder.calls.borrow(),
                        [UiCall::FillRect {
                            x0: 0.,
                            y0: 0.,
                            x1: width as f32,
                            y1: height as f32,
                            r: shade,
                            g: shade,
                            b: shade,
                            a: curtain.abs(),
                        }]
                    );
                } else {
                    assert!(recorder.calls.borrow().is_empty());
                }
                assert_eq!(
                    recorder.press_latch.get(),
                    if valid && curtain != 0. && !down {
                        -1
                    } else {
                        42
                    }
                );
            }
            recorder.calls.borrow_mut().clear();
            recorder.press_latch.set(42);
            renderer.clear_avatar();
            renderer.render_dialog(ui.clone(), &"a".repeat(361), 0.);
            assert_eq!(recorder.calls.borrow().is_empty(), !valid);
            assert_eq!(
                recorder.press_latch.get(),
                if valid && !down { -1 } else { 42 }
            );
            assert_eq!(renderer.advance_page(), valid);
            assert!(!renderer.advance_page());
        }
    }
}

fn assert_dialog_behavior(renderer: ComRc<IPal3DialogRenderer>) {
    let (recorder, ui) = RecordingUiHost::create();
    for (width, height, scale, ox, oy) in [
        (800, 600, 1.0, 0.0, 0.0),
        (1600, 600, 1.0, 400.0, 0.0),
        (800, 1200, 1.0, 0.0, 300.0),
        (400, 300, 0.5, 0.0, 0.0),
    ] {
        recorder.set_display_size(width, height);
        for side in [-1, 0, 1] {
            recorder.calls.borrow_mut().clear();
            if side < 0 {
                renderer.clear_avatar();
            } else {
                renderer.set_avatar("JT", "JT00", side);
            }
            renderer.render_dialog(ui.clone(), "river\\i黄\\r白\n\n末", 0.);
            let calls = recorder.calls.borrow();
            let portraits: Vec<_> = calls
                .iter()
                .filter(|c| {
                    matches!(
                        c,
                        UiCall::ImageRect {
                            texture_com_id: 77,
                            ..
                        }
                    )
                })
                .collect();
            assert_eq!(portraits.len(), usize::from(side >= 0));
            if let Some(UiCall::ImageRect {
                x0,
                y0,
                x1,
                y1,
                u0,
                u1,
                ..
            }) = portraits.first().copied()
            {
                assert_eq!(
                    (*x0, *y0, *x1, *y1),
                    (
                        ox + if side == 0 { 0.0 } else { 544.0 * scale },
                        oy + 88.0 * scale,
                        ox + if side == 0 {
                            256.0 * scale
                        } else {
                            800.0 * scale
                        },
                        oy + 600.0 * scale,
                    )
                );
                assert_eq!(
                    (*u0, *u1),
                    if side == 0 {
                        (0.75, 0.125)
                    } else {
                        (0.125, 0.75)
                    }
                );
            }
            assert!(calls.iter().any(|call| matches!(
                call,
                UiCall::ImageRect { texture_com_id: 88, x0, y0, x1, y1, .. }
                    if (*x0, *y0, *x1, *y1) == (
                        ox + if side == 1 { 18.0 } else { 760.0 } * scale,
                        oy + 552.0 * scale,
                        ox + if side == 1 { 50.0 } else { 792.0 } * scale,
                        oy + 584.0 * scale,
                    )
            )));
            let text: Vec<_> = calls
                .iter()
                .filter_map(|call| {
                    if let UiCall::TextAt {
                        x, y, size, b, s, ..
                    } = call
                    {
                        assert_eq!(*size, Some(20.0 * scale));
                        Some((*x, *y, *b, s.as_str()))
                    } else {
                        None
                    }
                })
                .collect();
            assert_eq!(text.iter().map(|t| t.3).collect::<String>(), "river黄白末");
            let left = match side {
                -1 => 36.0,
                0 => 276.0,
                _ => 54.0,
            };
            assert_eq!(
                (text[0].0, text[0].1),
                (ox + left * scale, oy + 474.0 * scale)
            );
            assert_eq!(text[5].2, 0.0);
            assert_eq!(text[6].2, 1.0);
            assert_eq!(text[1].0 - text[0].0, 10.0 * scale);
            assert_eq!(text[6].0 - text[5].0, 20.0 * scale);
            assert_eq!(text[7].1, oy + 518.0 * scale);
        }
    }
    recorder.set_display_size(800, 600);
    recorder.calls.borrow_mut().clear();
    renderer.set_avatar("JT", "JT00", 0);
    renderer.render_dialog(ui.clone(), &"一".repeat(25), 0.);
    let calls = recorder.calls.borrow();
    let positions: Vec<_> = calls
        .iter()
        .filter_map(|c| {
            if let UiCall::TextAt { x, y, .. } = c {
                Some((*x, *y))
            } else {
                None
            }
        })
        .collect();
    assert_eq!(positions[23], (736.0, 474.0));
    assert_eq!(positions[24], (276.0, 496.0));
    drop(calls);
    for (count, more) in [(120, true), (1, false)] {
        recorder.calls.borrow_mut().clear();
        renderer.set_avatar("JT", "JT00", 0);
        renderer.render_dialog(ui.clone(), &format!("\\i{}", "一".repeat(121)), 0.);
        assert_eq!(
            recorder
                .calls
                .borrow()
                .iter()
                .filter(|c| matches!(c, UiCall::TextAt { .. }))
                .count(),
            count
        );
        assert_eq!(renderer.advance_page(), more);
    }
    recorder.calls.borrow_mut().clear();
    renderer.clear_avatar();
    renderer.render_dialog(ui, "\\b大\\s小", 0.);
    let text: Vec<_> = recorder
        .calls
        .borrow()
        .iter()
        .filter_map(|call| {
            if let UiCall::TextAt { x, y, size, .. } = call {
                Some((*x, *y, *size))
            } else {
                None
            }
        })
        .collect();
    assert_eq!(text, [(36.0, 500.0, Some(24.0)), (36.0, 526.0, Some(20.0))]);
}

#[test]
fn pal3a_dialog_layout_timed_capacity_and_tab_stops() {
    let renderer = Pal3DialogRenderer::create_for_game(
        ComRc::from_object(TestSprites::default()),
        shared::GameType::PAL3A,
    );
    let (recorder, ui) = RecordingUiHost::create();
    recorder.set_display_size(800, 600);
    renderer.begin_dialog();
    renderer.render_dialog(ui.clone(), "", 1.);

    // No avatar: x = 36, y = 486, width = 720 (36 CJK chars/line).
    recorder.calls.borrow_mut().clear();
    renderer.render_dialog(ui.clone(), &"一".repeat(37), 0.);
    let positions: Vec<_> = recorder
        .calls
        .borrow()
        .iter()
        .filter_map(|c| match c {
            UiCall::TextAt { x, y, .. } => Some((*x, *y)),
            _ => None,
        })
        .collect();
    assert_eq!(positions[0], (36.0, 486.0));
    assert_eq!(positions[35], (736.0, 486.0));
    assert_eq!(positions[36], (36.0, 508.0));

    // Left avatar: x = 248, y = 486, width = 508 (25 CJK chars/line).
    recorder.calls.borrow_mut().clear();
    renderer.set_avatar("NH", "NH00", 0);
    renderer.render_dialog(ui.clone(), &"一".repeat(26), 0.);
    let positions: Vec<_> = recorder
        .calls
        .borrow()
        .iter()
        .filter_map(|c| match c {
            UiCall::TextAt { x, y, .. } => Some((*x, *y)),
            _ => None,
        })
        .collect();
    assert_eq!(positions[0], (248.0, 486.0));
    assert_eq!(positions[24], (728.0, 486.0));
    assert_eq!(positions[25], (248.0, 508.0));

    // Right avatar: x = 36, y = 486, width = 508 (25 CJK chars/line) and page indicator at x = 548.
    recorder.calls.borrow_mut().clear();
    renderer.set_avatar("NH", "NH00", 1);
    renderer.render_dialog(ui.clone(), &"一".repeat(26), 0.);
    let calls = recorder.calls.borrow();
    let positions: Vec<_> = calls
        .iter()
        .filter_map(|c| match c {
            UiCall::TextAt { x, y, .. } => Some((*x, *y)),
            _ => None,
        })
        .collect();
    assert_eq!(positions[0], (36.0, 486.0));
    assert_eq!(positions[24], (516.0, 486.0));
    assert_eq!(positions[25], (36.0, 508.0));
    assert!(
        calls.iter().any(|c| matches!(
            c,
            UiCall::ImageRect {
                x0, y0, x1, y1, u0, u1, ..
            } if (*x0, *y0, *x1, *y1) == (0.0, 472.0, 800.0, 600.0)
                && (*u0 - 0.125).abs() < 1e-5
                && (*u1 - (0.125 + 0.625 * (800.0 / 1024.0))).abs() < 1e-5
        )),
        "PAL3A 1024x128 dlg.tga background should crop u1 by 800/1024"
    );
    assert!(
        calls.iter().any(|c| matches!(
            c,
            UiCall::ImageRect { x0, y0, x1, y1, .. }
                if (*x0, *y0, *x1, *y1) == (548.0, 552.0, 580.0, 584.0)
        )),
        "PAL3A right-avatar page indicator should be at [548, 552, 580, 584]"
    );
    drop(calls);

    // Timed dialog: height = 74 fits 3 lines (y = 486, 508, 530), paginating only on the 4th line.
    renderer.clear_avatar();
    renderer.begin_timed_dialog();
    renderer.render_timed_dialog(ui.clone(), "", 1., false);
    recorder.calls.borrow_mut().clear();
    renderer.render_timed_dialog(ui.clone(), "第一行\\n第二行\\n第三行", 0., false);
    assert_eq!(recorded_text(&recorder), "第一行第二行第三行");
    assert!(!renderer.advance_page());

    // Tab escape (\t): advances to the next multiple of 8 half-width columns (4 * 20 = 80px).
    renderer.begin_dialog();
    renderer.render_dialog(ui.clone(), "", 1.);
    recorder.calls.borrow_mut().clear();
    renderer.render_dialog(ui, "A\\tB", 0.);
    let calls = recorder.calls.borrow();
    let tab_pos: Vec<_> = calls
        .iter()
        .filter_map(|c| match c {
            UiCall::TextAt { x, y, s, .. } => Some((*x, *y, s.as_str())),
            _ => None,
        })
        .collect();
    assert_eq!(tab_pos, [(36.0, 486.0, "A"), (116.0, 486.0, "B")]);
}
