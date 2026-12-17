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
                    || path.ends_with("timeclose.tga")))
        {
            return None;
        }
        let (id, width, height) = if path.contains("/ROLE/") {
            (77, if path.contains("EMPTY") { 0 } else { 256 }, 512)
        } else if path.contains("/page") {
            (if path.ends_with("page0.tga") { 89 } else { 88 }, 32, 32)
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
