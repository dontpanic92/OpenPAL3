//! H2 smoke test (per generated/plan.md): end-to-end SAM + crosscom +
//! p7 plumbing through an `IUiHost` host service.
//!
//! Each test loads a tiny p7 module that declares a script struct with
//! a `render(ui: &IUiHost, dt: float)` style entry point. The
//! Rust test wires a `RecordingUiHost` ComObject, hands the script a
//! `&IUiHost` foreign value, and verifies that:
//!
//! 1. The script's calls to `ui.text(...)`, `ui.button(...)`, etc.
//!    cross the host boundary and arrive in `RecordingUiHost` in the
//!    declared order.
//! 2. Closure bodies passed to pairing widgets (`ui.window_centered(
//!    ..., () => { ... })`) are SAM-coerced (§L2) into anonymous
//!    `struct[IAction]` impls and the host invokes them via
//!    `IAction.invoke()` — *between* the recorded `BodyEnter` /
//!    `BodyExit` markers.
//! 3. Captures of script-side `let` bindings are read correctly
//!    inside the closure body (proves the §L2 `self.field` rewrite
//!    + foreign-box passing).
//! 4. `button` returns `bool` (encoded as `int 0/1` across the C ABI)
//!    so scripts can branch on click.

use p7::interpreter::context::Data;
use radiance_scripting::ScriptHost;
use radiance_scripting::services::ui_host_recording::{RecordingUiHost, UiCall};

const NO_CAPTURE_SOURCE: &str = r#"
import radiance;

pub fn entry(ui: &radiance.IUiHost) -> int {
    ui.window_centered("hello", 100.0, 50.0, () => {
        ui.text("inside");
    });
    ui.text("after");
    0
}
"#;

#[test]
fn tinted_sprite_preserves_color_geometry_and_uv_across_script_bridge() {
    let host = ScriptHost::new();
    host.load_source(
        r#"
        import radiance;
        pub fn entry(ui: &radiance.IUiHost) {
            ui.image_rect_tinted(-17, 18.0, 342.0, 170.0, 527.0,
                0.125, 0.25, 0.75, 0.875, 0.5, 0.75, 1.0, 0.25);
        }
    "#,
    )
    .unwrap();
    let (recorder, ui) = RecordingUiHost::create();
    let id = host.intern(ui);
    host.call_void(
        "entry",
        vec![host.foreign_box("radiance.comdef.IUiHost", id).unwrap()],
    )
    .unwrap();
    assert_eq!(
        *recorder.calls.borrow(),
        vec![UiCall::TintedImageRect {
            texture_com_id: -17,
            rect: [18., 342., 170., 527.],
            uv: [0.125, 0.25, 0.75, 0.875],
            color: [0.5, 0.75, 1., 0.25],
        }]
    );
}

#[test]
fn rotated_sprite_preserves_pivot_angle_and_atlas_uv_across_script_bridge() {
    let host = ScriptHost::new();
    host.load_source(
        r#"
        import radiance;
        pub fn entry(ui: &radiance.IUiHost) {
            ui.image_rotated(-17, 170.0, 83.0, 502.0, 519.0,
                342.0, 591.0, -0.5, 0.125, 0.25, 0.75, 0.875);
        }
    "#,
    )
    .unwrap();
    let (recorder, ui) = RecordingUiHost::create();
    let id = host.intern(ui);
    host.call_void(
        "entry",
        vec![host.foreign_box("radiance.comdef.IUiHost", id).unwrap()],
    )
    .unwrap();
    assert_eq!(
        *recorder.calls.borrow(),
        vec![UiCall::RotatedImage {
            texture_com_id: -17,
            rect: [170., 83., 502., 519.],
            pivot: [342., 591.],
            radians: -0.5,
            uv: [0.125, 0.25, 0.75, 0.875],
        }]
    );
}

#[test]
fn image_batch_marshals_primitive_arrays_in_one_host_call() {
    let host = ScriptHost::new();
    host.load_source(
        r#"
        import radiance;
        pub fn entry(ui: &radiance.IUiHost) {
            let kinds: array<int> = [0, 1];
            let textures: array<int> = [11, 12];
            let commands: array<float> = [
                1.0,2.0,3.0,4.0, 0.0,0.0,1.0,1.0, 0.0,0.0,0.0,0.75,
                5.0,6.0,7.0,8.0, 0.1,0.2,0.9,0.8, 6.5,7.5,-0.5,1.0,
            ];
            ui.image_batch(box(kinds), box(textures), box(commands));
        }
    "#,
    )
    .unwrap();
    let (recorder, ui) = RecordingUiHost::create();
    ui.image_batch(&[0], &[], &[]);
    assert_eq!(recorder.image_batch_calls.get(), 0);
    let id = host.intern(ui);
    host.call_void(
        "entry",
        vec![host.foreign_box("radiance.comdef.IUiHost", id).unwrap()],
    )
    .unwrap();
    assert_eq!(recorder.image_batch_calls.get(), 1);
    assert_eq!(
        *recorder.calls.borrow(),
        vec![
            UiCall::ImageRect {
                texture_com_id: 11,
                x0: 1.0,
                y0: 2.0,
                x1: 3.0,
                y1: 4.0,
                u0: 0.0,
                v0: 0.0,
                u1: 1.0,
                v1: 1.0,
            },
            UiCall::RotatedImage {
                texture_com_id: 12,
                rect: [5.0, 6.0, 7.0, 8.0],
                pivot: [6.5, 7.5],
                radians: -0.5,
                uv: [0.1, 0.2, 0.9, 0.8],
            },
        ]
    );
}

#[test]
fn image_batch_hides_packed_payload_behind_drawing_methods() {
    let host = ScriptHost::new();
    host.add_binding("radiance_scripting.ui", include_str!("../scripts/ui.p7"));
    host.load_source(
        r#"
        import radiance;
        import radiance_scripting.ui as gui;
        pub fn entry(ui: &radiance.IUiHost) {
            let batch = gui.make_image_batch();
            batch.image_rect(21, 1.0, 2.0, 3.0, 4.0,
                0.0, 0.0, 1.0, 1.0);
            batch.image_rotated(22, 5.0, 6.0, 7.0, 8.0,
                6.5, 7.5, -0.5, 0.1, 0.2, 0.9, 0.8);
            batch.flush(ui);
        }
    "#,
    )
    .unwrap();
    let (recorder, ui) = RecordingUiHost::create();
    let id = host.intern(ui);
    host.call_void(
        "entry",
        vec![host.foreign_box("radiance.comdef.IUiHost", id).unwrap()],
    )
    .unwrap();
    assert_eq!(recorder.image_batch_calls.get(), 1);
    assert_eq!(recorder.calls.borrow().len(), 2);
}

#[test]
fn fullscreen_explicit_scope_does_not_reenter_script_callback() {
    let host = ScriptHost::new();
    host.load_source(
        r#"
        import radiance;
        pub fn entry(ui: &radiance.IUiHost) {
            ui.begin_window_fullscreen("test", 128);
            ui.end_window_fullscreen();
        }
    "#,
    )
    .unwrap();
    let (recorder, ui) = RecordingUiHost::create();
    let id = host.intern(ui);
    host.call_void(
        "entry",
        vec![host.foreign_box("radiance.comdef.IUiHost", id).unwrap()],
    )
    .unwrap();
    assert_eq!(
        *recorder.calls.borrow(),
        vec![
            UiCall::WindowFullscreenBegin {
                title: "test".into(),
                flags: 128,
            },
            UiCall::WindowFullscreenEnd,
        ]
    );
}

const WITH_CAPTURE_SOURCE: &str = r#"
import radiance;

pub fn entry(ui: &radiance.IUiHost) -> int {
    let title: string = "妖弓编辑器";
    ui.window_centered(title, 200.0, 100.0, () => {
        ui.text(title);
        ui.dummy(0.0, 24.0);
    });
    0
}
"#;

const BUTTON_RETURN_SOURCE: &str = r#"
import radiance;

pub fn entry(ui: &radiance.IUiHost) -> bool {
    let pressed: bool = ui.button("go", 80.0, 24.0);
    pressed
}
"#;

const COLORED_TREE_SOURCE: &str = r#"
import radiance;

pub fn entry(ui: &radiance.IUiHost) -> bool {
    let clicked = ui.tree_leaf_colored("changed.pol", true, 0.35, 0.85, 0.45, 1.0);
    if ui.tree_node_open_colored("changed", 1.0, 0.62, 0.20, 1.0) {
        ui.tree_pop();
    }
    clicked
}
"#;

const ENABLED_AND_CLOSABLE_SOURCE: &str = r#"
import radiance;

pub fn entry(ui: &radiance.IUiHost) -> int {
    ui.menu_item_enabled("disabled menu", false, false);
    ui.button_enabled("disabled button", 90.0, 24.0, false);
    let closed = ui.window_centered_closable("Closable", 320.0, 200.0, () => {
        ui.text("inside closable");
    });
    if closed {
        return 1;
    }
    return 0;
}
"#;

#[test]
fn script_calls_ui_host_methods_and_invokes_closure_body() {
    let host = ScriptHost::new();
    host.load_source(NO_CAPTURE_SOURCE).expect("compile");

    let (recorder, ui_com) = RecordingUiHost::create();
    let com_id = host.intern(ui_com);
    let ui_box = host
        .foreign_box("radiance.comdef.IUiHost", com_id)
        .expect("ui foreign box");

    host.call_returning_data("entry", vec![ui_box])
        .expect("entry runs");

    let calls = recorder.calls.borrow().clone();
    assert_eq!(
        calls,
        vec![
            UiCall::WindowCentered {
                title: "hello".to_string(),
                w: 100.0,
                h: 50.0,
            },
            UiCall::BodyEnter("window_centered"),
            UiCall::Text("inside".to_string()),
            UiCall::BodyExit("window_centered"),
            UiCall::Text("after".to_string()),
        ]
    );
}

#[test]
fn sam_closure_captures_outer_let_bindings() {
    let host = ScriptHost::new();
    host.load_source(WITH_CAPTURE_SOURCE).expect("compile");

    let (recorder, ui_com) = RecordingUiHost::create();
    let com_id = host.intern(ui_com);
    let ui_box = host
        .foreign_box("radiance.comdef.IUiHost", com_id)
        .expect("ui foreign box");

    host.call_returning_data("entry", vec![ui_box])
        .expect("entry runs");

    let calls = recorder.calls.borrow().clone();
    assert_eq!(
        calls,
        vec![
            UiCall::WindowCentered {
                title: "妖弓编辑器".to_string(),
                w: 200.0,
                h: 100.0,
            },
            UiCall::BodyEnter("window_centered"),
            UiCall::Text("妖弓编辑器".to_string()),
            UiCall::Dummy { w: 0.0, h: 24.0 },
            UiCall::BodyExit("window_centered"),
        ]
    );
}

#[test]
fn button_return_value_propagates_to_script() {
    let host = ScriptHost::new();
    host.load_source(BUTTON_RETURN_SOURCE).expect("compile");

    let (recorder, ui_com) = RecordingUiHost::create();
    recorder
        .button_results
        .borrow_mut()
        .insert("go".to_string(), true);
    let com_id = host.intern(ui_com);
    let ui_box = host
        .foreign_box("radiance.comdef.IUiHost", com_id)
        .expect("ui foreign box");

    let result = host
        .call_returning_data("entry", vec![ui_box])
        .expect("entry runs");
    // Booleans cross the C ABI as int 0/1.
    assert_eq!(format!("{:?}", result), "Int(1)");

    assert_eq!(
        recorder.calls.borrow().clone(),
        vec![UiCall::Button {
            label: "go".to_string(),
            w: 80.0,
            h: 24.0,
        }]
    );
}

#[test]
fn unclicked_button_returns_zero() {
    let host = ScriptHost::new();
    host.load_source(BUTTON_RETURN_SOURCE).expect("compile");

    let (_recorder, ui_com) = RecordingUiHost::create();
    let com_id = host.intern(ui_com);
    let ui_box = host
        .foreign_box("radiance.comdef.IUiHost", com_id)
        .expect("ui foreign box");

    let result = host
        .call_returning_data("entry", vec![ui_box])
        .expect("entry runs");
    assert_eq!(format!("{:?}", result), "Int(0)");
}

#[test]
fn colored_tree_widgets_preserve_selection_and_color_arguments() {
    let host = ScriptHost::new();
    host.load_source(COLORED_TREE_SOURCE).expect("compile");

    let (recorder, ui_com) = RecordingUiHost::create();
    recorder
        .tree_leaf_results
        .borrow_mut()
        .insert("changed.pol".to_string(), true);
    recorder
        .tree_node_open_results
        .borrow_mut()
        .insert("changed".to_string(), true);
    let com_id = host.intern(ui_com);
    let ui_box = host
        .foreign_box("radiance.comdef.IUiHost", com_id)
        .expect("ui foreign box");

    let result = host
        .call_returning_data("entry", vec![ui_box])
        .expect("entry runs");
    assert_eq!(format!("{:?}", result), "Int(1)");
    assert_eq!(
        recorder.calls.borrow().clone(),
        vec![
            UiCall::TreeLeafColored {
                label: "changed.pol".to_string(),
                selected: true,
                color: [0.35, 0.85, 0.45, 1.0],
            },
            UiCall::TreeNodeOpenColored {
                label: "changed".to_string(),
                color: [1.0, 0.62, 0.20, 1.0],
            },
            UiCall::TreePop,
        ]
    );
}

#[test]
fn enabled_widgets_and_closable_window_propagate_state() {
    let host = ScriptHost::new();
    host.load_source(ENABLED_AND_CLOSABLE_SOURCE)
        .expect("compile");

    let (recorder, ui_com) = RecordingUiHost::create();
    recorder
        .menu_item_results
        .borrow_mut()
        .insert("disabled menu".to_string(), true);
    recorder
        .button_results
        .borrow_mut()
        .insert("disabled button".to_string(), true);
    recorder
        .window_close_results
        .borrow_mut()
        .insert("Closable".to_string(), true);
    let com_id = host.intern(ui_com);
    let ui_box = host
        .foreign_box("radiance.comdef.IUiHost", com_id)
        .expect("ui foreign box");

    let result = host
        .call_returning_data("entry", vec![ui_box])
        .expect("entry runs");
    assert_eq!(format!("{:?}", result), "Int(1)");
    assert_eq!(
        recorder.calls.borrow().clone(),
        vec![
            UiCall::MenuItemEnabled {
                label: "disabled menu".to_string(),
                selected: false,
                enabled: false,
            },
            UiCall::ButtonEnabled {
                label: "disabled button".to_string(),
                w: 90.0,
                h: 24.0,
                enabled: false,
            },
            UiCall::WindowCenteredClosable {
                title: "Closable".to_string(),
                w: 320.0,
                h: 200.0,
            },
            UiCall::BodyEnter("window_centered_closable"),
            UiCall::Text("inside closable".to_string()),
            UiCall::BodyExit("window_centered_closable"),
        ]
    );
}

/// Annotating a `bool`-returning IDL method's result as `int` must fail to
/// compile now that the bridge surface is first-class bool. Guards against
/// regressing to the old `IUiHost::button -> int` shape.
#[test]
fn bool_return_does_not_coerce_to_int() {
    let host = ScriptHost::new();
    let src = r#"
import radiance;

pub fn entry(ui: &radiance.IUiHost) -> int {
    let pressed: int = ui.button("nope", 80.0, 24.0);
    pressed
}
"#;
    let err = host
        .load_source(src)
        .expect_err("expected a type-check failure");
    let msg = format!("{:?}", err);
    assert!(
        msg.contains("bool") && msg.contains("int"),
        "expected bool/int mismatch, got: {msg}",
    );
}

#[test]
fn native_text_wraps_measured_glyphs_and_preserves_explicit_line_breaks() {
    let host = ScriptHost::new();
    host.load_source(
        r#"
        import radiance;
        pub fn draw(ui: &radiance.IUiHost) {
            ui.text_at_native(1, 10.0, 20.0, 13.0, 26.0, 10.0,
                0.0, 0.0, 0.0, 1.0, "AB中文\nC");
        }
        pub fn width(ui: &radiance.IUiHost) -> float {
            ui.text_width_native(1, 13.0, "AB中文\nC")
        }
        pub fn line_height(ui: &radiance.IUiHost) -> float {
            ui.text_line_height_native(1,13.0)
        }
    "#,
    )
    .unwrap();
    let (recorder, ui) = RecordingUiHost::create();
    let id = host.intern(ui);
    let ui = host.foreign_box("radiance.comdef.IUiHost", id).unwrap();
    host.call_void("draw", vec![ui.clone()]).unwrap();
    let height = host
        .call_returning_data("line_height", vec![ui.clone()])
        .unwrap();
    assert!(matches!(height, p7::interpreter::context::Data::Float(value) if value == 13.));
    let width = host.call_returning_data("width", vec![ui]).unwrap();
    assert!(matches!(width, p7::interpreter::context::Data::Float(value) if value == 39.));
    let lines: Vec<_> = recorder
        .calls
        .borrow()
        .iter()
        .filter_map(|call| match call {
            UiCall::TextAt { y, s, .. } => Some((*y, s.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(
        lines,
        vec![(20., "AB中".into()), (43., "文".into()), (66., "C".into())]
    );
    assert!(recorder.calls.borrow().iter().any(|call| {
        matches!(call, UiCall::NativeTextStyle { font_idx: 1, line_space, .. } if *line_space == 10.)
    }));
}

#[test]
fn native_sc_post_wrap_uses_reserved_widths_and_does_not_cross_hard_breaks() {
    let (recorder, ui) = RecordingUiHost::create();
    for scale in [1., 1.5, 2.] {
        for (text, width, expected) in [
            (
                "AB\"\"\u{754c}",
                32.5,
                vec![
                    (0., 0, "A"),
                    (13., 0, "B"),
                    (26., 0, "\""),
                    (0., 1, "\""),
                    (9.75, 1, "\u{754c}"),
                ],
            ),
            (
                "AB\"\"\u{754c}",
                32.49,
                vec![(0., 0, "A"), (13., 0, "B"), (0., 1, "\"\"\u{754c}")],
            ),
            (
                "AB\"\"\n\"\u{754c}",
                32.5,
                vec![(0., 0, "AB\"\""), (0., 1, "\"\u{754c}")],
            ),
        ] {
            recorder.calls.borrow_mut().clear();
            ui.text_at_native_sc(
                1,
                10. * scale,
                20. * scale,
                13. * scale,
                width * scale,
                10. * scale,
                0.,
                0.,
                0.,
                1.,
                text,
            );
            let calls = recorder.calls.borrow();
            let runs: Vec<_> = calls
                .iter()
                .filter_map(|call| match call {
                    UiCall::TextAt { x, y, s, .. } => Some((*x, *y, s.as_str())),
                    _ => None,
                })
                .collect();
            assert_eq!(
                runs,
                expected
                    .into_iter()
                    .map(|(x, line, text)| (
                        (10. + x) * scale,
                        (20. + line as f32 * 23.) * scale,
                        text,
                    ))
                    .collect::<Vec<_>>(),
                "{text:?}, width {width}, scale {scale}"
            );
        }
    }
    recorder.calls.borrow_mut().clear();
    ui.text_at_native(
        1,
        10.,
        20.,
        13.,
        32.5,
        10.,
        0.,
        0.,
        0.,
        1.,
        "AB\"\"\u{754c}",
    );
    let lines: Vec<_> = recorder
        .calls
        .borrow()
        .iter()
        .filter_map(|call| match call {
            UiCall::TextAt { s, .. } => Some(s.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(lines, ["AB\"\"", "\u{754c}"]);
}

#[test]
fn native_sc_wrapping_repairs_only_authored_punctuation_at_soft_boundaries() {
    let host = ScriptHost::new();
    host.load_source(
        r#"
        import radiance;
        pub fn draw(ui: &radiance.IUiHost, which: int, scale: float) {
            let texts: array<string> = ["甲乙丙丁，戊","甲乙丙（丁戊","甲乙丙，，，丁",
                "甲乙ABCD，丁","甲乙（\n，丙","甲乙丙丁","（甲，乙","甲，乙","甲乙丙丁,戊"];
            let widths: array<float> = [52.0,52.0,52.0,39.0,52.0,52.0,13.0,0.0,52.0];
            ui.text_at_native_sc(1,10.0*scale,20.0*scale,13.0*scale,widths[which]*scale,
                10.0*scale,0.0,0.0,0.0,1.0,texts[which]);
        }
        pub fn plain(ui: &radiance.IUiHost) {
            ui.text_at_native(1,10.0,20.0,13.0,52.0,10.0,0.0,0.0,0.0,1.0,"甲乙丙丁，戊");
        }
        "#,
    )
    .unwrap();
    let (recorder, ui) = RecordingUiHost::create();
    let id = host.intern(ui);
    let ui = host.foreign_box("radiance.comdef.IUiHost", id).unwrap();
    let expected: &[&[&str]] = &[
        &["甲乙丙", "丁，戊"],
        &["甲乙丙", "（丁戊"],
        &["甲乙", "丙，，，", "丁"],
        &["甲乙AB", "CD，丁"],
        &["甲乙（", "，丙"],
        &["甲乙丙丁"],
        &["（", "甲", "，", "乙"],
        &["甲，乙"],
        &["甲乙丙丁", ",戊"],
    ];
    for scale in [1., 1.5, 2.] {
        for (case, expected) in expected.iter().enumerate() {
            recorder.calls.borrow_mut().clear();
            host.call_void(
                "draw",
                vec![ui.clone(), Data::Int(case as i64), Data::Float(scale)],
            )
            .unwrap();
            let calls = recorder.calls.borrow();
            let mut lines: Vec<(f32, f32, String)> = Vec::new();
            for call in calls.iter() {
                if let UiCall::TextAt { x, y, s, .. } = call {
                    match lines.last_mut() {
                        Some((_, top, text)) if *top == *y => text.push_str(s),
                        _ => lines.push((*x, *y, s.clone())),
                    }
                }
            }
            assert_eq!(
                lines,
                expected
                    .iter()
                    .enumerate()
                    .map(|(line, text)| (
                        (10. * scale) as f32,
                        ((20. + 23. * line as f64) * scale) as f32,
                        text.to_string()
                    ))
                    .collect::<Vec<_>>(),
                "case {case}, scale {scale}"
            );
        }
    }
    recorder.calls.borrow_mut().clear();
    host.call_void("plain", vec![ui]).unwrap();
    let lines: Vec<_> = recorder
        .calls
        .borrow()
        .iter()
        .filter_map(|call| match call {
            UiCall::TextAt { s, .. } => Some(s.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(lines, ["甲乙丙丁", "，戊"]);
}

#[test]
fn background_canvas_clipping_does_not_activate_the_implicit_debug_window() {
    use radiance_scripting::services::ui_host::{ImguiFrameState, ImguiUiHost, with_imgui_frame};

    struct NoTextures;
    impl radiance_scripting::TextureResolver for NoTextures {
        fn resolve(&mut self, _: i64) -> Option<imgui::TextureId> {
            None
        }
    }

    let host = ScriptHost::new();
    host.load_source(
        r#"
        import radiance;
        pub fn frame(ui: &radiance.IUiHost) {
            ui.clip_rect(10.0, 20.0, 110.0, 120.0, () => {
                ui.clip_rect(20.0, 30.0, 100.0, 110.0, () => {
                    ui.fill_rect(0.0, 0.0, 200.0, 200.0, 1.0, 1.0, 1.0, 1.0);
                    ui.text_at_size(30.0, 40.0, 20.0, 1.0, 1.0, 1.0, 1.0, "dialog");
                    ui.text_at_native(-1, 30.0, 70.0, 13.0, 50.0, 10.0, 0.0, 0.0, 0.0, 1.0, "menu text");
                    ui.text_width_native(-1, 13.0, "menu text");
                });
            });
            ui.style_alpha(0.25, () => {
                ui.image_rect(2, 300.0, 0.0, 310.0, 10.0, 0.0, 0.0, 1.0, 1.0);
                ui.image_rect_tinted(4, 340.0, 0.0, 350.0, 10.0, 0.125, 0.25, 0.75, 0.875,
                    147.0/255.0, 185.0/255.0, 222.0/255.0, 0.5);
                ui.image_batch(box([0, 1]), box([5, 6]), box([
                    360.0,0.0,370.0,10.0, 0.0,0.0,1.0,1.0, 365.0,5.0,0.0,0.5,
                    380.0,0.0,390.0,10.0, 0.0,0.0,1.0,1.0, 385.0,5.0,0.0,0.5,
                ]));
            });
            ui.image_rect(3, 320.0, 0.0, 330.0, 10.0, 0.0, 0.0, 1.0, 1.0);
        }

        "#,
    )
    .unwrap();
    let bridge = ImguiUiHost::create();
    assert_eq!(bridge.text_line_height_native(-1, 13.), 0.);
    let id = host.intern(bridge.clone());
    let ui_box = host.foreign_box("radiance.comdef.IUiHost", id).unwrap();
    let mut context = imgui::Context::create();
    context.set_ini_filename(None);
    context.io_mut().display_size = [800.0, 600.0];
    context.io_mut().delta_time = 1.0 / 60.0;
    context.fonts().add_font(&[imgui::FontSource::TtfData {
        data: include_bytes!("../../radiance-assets/src/embed/fonts/SourceHanSerif-Regular.ttf"),
        size_pixels: 13.,
        config: None,
    }]);
    context.fonts().build_rgba32_texture();
    context.fonts().tex_id = imgui::TextureId::new(1);
    let fonts = context.fonts().fonts().to_vec();
    let mut textures = NoTextures;

    for scale in [1., 1.5, 2.] {
        for dpi in [1., 2.] {
            let mut reference = Vec::new();
            for formatted in [false, true] {
                let ui = context.frame();
                let mut frame = ImguiFrameState::new(ui, &mut textures, &fonts, dpi);
                with_imgui_frame(&mut frame, || {
                    let a = bridge.text_width_native(-1, 13. * scale, "A");
                    let quote = bridge.text_width_native(-1, 13. * scale, "\"");
                    let wide = bridge.text_width_native(-1, 13. * scale, "W");
                    assert!(wide > quote && wide <= 2. * a + quote);
                    let reserved = 2. * a + 2. * quote;
                    if formatted {
                        bridge.text_at_native_sc(
                            -1,
                            40.,
                            150.,
                            13. * scale,
                            reserved + quote,
                            10. * scale,
                            0.,
                            0.,
                            0.,
                            1.,
                            "AA\"\"W",
                        );
                    } else {
                        for (x, line, text) in [
                            (0., 0., "A"),
                            (a + quote, 0., "A"),
                            (reserved, 0., "\""),
                            (0., 1., "\""),
                            (quote * 1.5, 1., "W"),
                        ] {
                            bridge.text_at_native(
                                -1,
                                40. + x,
                                150. + line * 23. * scale,
                                13. * scale,
                                0.,
                                0.,
                                0.,
                                0.,
                                0.,
                                1.,
                                text,
                            );
                        }
                    }
                });
                let data = context.render();
                let mut vertices = Vec::new();
                for list in data.draw_lists() {
                    for vertex in list.vtx_buffer() {
                        vertices.push((vertex.pos, vertex.uv, vertex.col));
                    }
                }
                assert!(!vertices.is_empty());
                if formatted {
                    assert_eq!(vertices, reference, "SC runs at scale {scale}, DPI {dpi}");
                } else {
                    reference = vertices;
                }
            }
        }
    }

    for in_window in [false, true] {
        for dpi in [1.0, 2.0] {
            let ui = context.frame();
            let mut frame = ImguiFrameState::new(ui, &mut textures, &fonts, dpi);
            let mut draw = || {
                with_imgui_frame(&mut frame, || {
                    assert_eq!(bridge.text_line_height_native(-1, 13.), 13.);
                    assert_eq!(bridge.text_line_height_native(-1, 26.), 26.);
                    assert_eq!(
                        bridge.pixel_aligned_native(28.5),
                        if dpi == 1. { 29. } else { 28.5 }
                    );
                    assert_eq!(
                        bridge.pixel_aligned_native(12.25),
                        if dpi == 1. { 12. } else { 12.5 }
                    );
                    assert_eq!(
                        bridge.pixel_aligned_native(-0.75),
                        if dpi == 1. { 0. } else { -0.5 }
                    );
                    for invalid in [0., -1., f32::NAN, f32::INFINITY] {
                        assert_eq!(bridge.text_line_height_native(-1, invalid), 0.);
                    }
                    host.call_void("frame", vec![ui_box.clone()]).unwrap();
                });
            };
            if in_window {
                ui.window("Explicit")
                    .position([0.0, 0.0], imgui::Condition::Always)
                    .size([400.0, 300.0], imgui::Condition::Always)
                    .build(draw);
            } else {
                draw();
            }
            let data = context.render();
            assert!(data.total_vtx_count > 0);
            for (x, alpha) in [(300.0, 64), (320.0, 255), (360.0, 32), (380.0, 32)] {
                assert!(
                    data.draw_lists().any(|list| {
                        list.vtx_buffer().iter().any(|vertex| {
                            vertex.pos == [x * dpi, 0.0] && vertex.col == [255, 255, 255, alpha]
                        })
                    }),
                    "sprite opacity must follow the style scope and restore afterward"
                );
            }
            assert!(data.draw_lists().any(|list| {
                list.vtx_buffer().iter().any(|vertex| {
                    vertex.pos == [340. * dpi, 0.]
                        && vertex.col == [147, 185, 222, 32]
                        && vertex.uv == [0.125, 0.25]
                })
            }));
            assert!(data.draw_lists().any(|list| {
                list.commands().any(|command| {
                    matches!(command, imgui::DrawCmd::Elements { cmd_params, .. }
                        if cmd_params.clip_rect == [20.0 * dpi, 30.0 * dpi, 100.0 * dpi, 110.0 * dpi])
                })
            }));
            assert_eq!(
                context.io().metrics_render_windows,
                i32::from(in_window),
                "background-only drawing must not expose ImGui's Debug window"
            );
        }
    }
}

#[test]
fn native_sc_rich_text_parses_cross_color_runs_breaks_and_forbidden_punctuation() {
    let (recorder, ui) = RecordingUiHost::create();
    // 1. Mid-line <colour>, </colour>, <dc0>, <br/>, <font>, and literal unknown <tag>.
    ui.text_at_native_sc(
        1,
        10.0,
        20.0,
        13.0,
        200.0,
        10.0,
        0.0,
        0.0,
        0.0,
        1.0,
        "甲<colour red=255 green=0 blue=0>乙丙</colour><dc0>丁</dc0><br/><font name=systemBold>戊<x></font>",
    );
    let runs: Vec<_> = recorder
        .calls
        .borrow()
        .iter()
        .filter_map(|call| match call {
            UiCall::TextAt {
                x,
                y,
                r,
                g,
                b,
                a,
                s,
                ..
            } => Some((*x, *y, [*r, *g, *b, *a], s.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(
        runs,
        vec![
            (10.0, 20.0, [0.0, 0.0, 0.0, 1.0], "甲".to_string()),
            (23.0, 20.0, [1.0, 0.0, 0.0, 1.0], "乙丙".to_string()),
            (49.0, 20.0, [0.0, 0.0, 0.0, 1.0], "丁".to_string()),
            (10.0, 43.0, [0.0, 0.0, 0.0, 1.0], "戊<x>".to_string()),
        ]
    );

    // 2. Cross-color LEADING_FORBIDDEN punctuation repair preserves each char's color.
    recorder.calls.borrow_mut().clear();
    ui.text_at_native_sc(
        1,
        10.0,
        20.0,
        13.0,
        52.0,
        10.0,
        0.0,
        0.0,
        0.0,
        1.0,
        "甲乙丙<colour red=0 green=0 blue=255>丁</colour>，戊",
    );
    let wrapped: Vec<_> = recorder
        .calls
        .borrow()
        .iter()
        .filter_map(|call| match call {
            UiCall::TextAt { y, r, g, b, s, .. } => Some((*y, [*r, *g, *b], s.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(
        wrapped,
        vec![
            (20.0, [0.0, 0.0, 0.0], "甲".to_string()),
            (20.0, [0.0, 0.0, 0.0], "乙".to_string()),
            (20.0, [0.0, 0.0, 0.0], "丙".to_string()),
            (43.0, [0.0, 0.0, 1.0], "丁".to_string()),
            (43.0, [0.0, 0.0, 0.0], "，戊".to_string()),
        ]
    );
}
