use radiance::{
    math::{Mat44, Vec3},
    scene::Camera,
};

use super::{
    battle::PhysicalActor,
    movement::finite,
    party_hud::{STATUS_ART, status_icons},
};

pub(super) fn status_rects(
    actor: &PhysicalActor,
    baseline: [i32; 2],
) -> [Option<[i32; 4]>; STATUS_ART.len()] {
    let active = status_icons(actor);
    let [mut x, y] = baseline;
    std::array::from_fn(|index| {
        if !active[index] {
            return None;
        }
        let (_, _, _, [width, height], step) = STATUS_ART[index];
        let rect = [x, y, x + width, y + height];
        // Native 0x50b580 packs stat buffs/debuffs (6..=13) at 24px steps
        // and conditions (14..=26) at 20px steps, not icon widths.
        x += step;
        Some(rect)
    })
}

pub(super) fn anchor(min: Vec3, max: Vec3, transform: &Mat44, role: Option<u32>) -> Option<Vec3> {
    if !finite(min) || !finite(max) || min.x > max.x || min.y > max.y || min.z > max.z {
        return None;
    }
    let center = [
        (f64::from(min.x) + f64::from(max.x)) * 0.5,
        (f64::from(min.y) + f64::from(max.y)) * 0.5,
        (f64::from(min.z) + f64::from(max.z)) * 0.5,
    ];
    let yaw = f64::from(transform[0][2].atan2(transform[2][2]));
    let (sin, cos) = (yaw.sin() as f32, yaw.cos() as f32);
    let mut point = Vec3::new(
        (center[0] * f64::from(cos) + center[2] * f64::from(sin)) as f32 + transform[0][3],
        center[1] as f32 + transform[1][3],
        (-center[0] * f64::from(sin) + center[2] * f64::from(cos)) as f32 + transform[2][3],
    );
    point.y = (f64::from(max.y - min.y) * 0.5 + f64::from(point.y) + 10.) as f32;
    if role == Some(707) {
        point.y -= 80.;
    }
    finite(point).then_some(point)
}

pub(super) fn text(
    hp: i32,
    maximum: i32,
    concealed: bool,
    force_name: bool,
    name: Option<&str>,
) -> Option<String> {
    // Native PAL3 (0x509cf0..0x509d15) and PAL3A (0x4fd048..0x4fd06a):
    // slot 10 during a must-fail battle always displays the enemy name,
    // regardless of boss-prefix or the 25% HP threshold.
    if force_name || (concealed && hp > maximum / 4) {
        name.map(str::to_owned)
    } else {
        Some(format!("{hp}/{maximum}"))
    }
}

/// Original 509c21: full-viewport projection, GBK-byte width and baseline clamps.
pub(super) fn position(
    camera: &Camera,
    size: [f32; 2],
    mut anchor: Vec3,
    slot: usize,
    now: f32,
    text: &str,
) -> Option<[i32; 2]> {
    if !finite(anchor)
        || !now.is_finite()
        || size
            .into_iter()
            .any(|v| !v.is_finite() || v < 1. || v >= i32::MAX as f32)
    {
        return None;
    }
    anchor.y = ((f64::from(now) * 10. + slot as f64).sin() * 5. + f64::from(anchor.y) + 6.) as f32;
    let world = camera.transform().matrix();
    let delta = Vec3::sub(&anchor, &camera.transform().position());
    let local: [f32; 3] = std::array::from_fn(|axis| {
        (f64::from(delta.x) * f64::from(world[0][axis])
            + f64::from(delta.y) * f64::from(world[1][axis])
            + f64::from(delta.z) * f64::from(world[2][axis])) as f32
    });
    // Outside this range the original writes only X, leaving Y uninitialized.
    // Do not turn that undefined coordinate into an on-screen label.
    if local.iter().any(|v| !v.is_finite())
        || local[2] > -camera.near_clip()
        || local[2] < -camera.far_clip()
    {
        return None;
    }
    let projection = camera.projection_matrix();
    let ndc: [f32; 2] = std::array::from_fn(|axis| {
        (-f64::from(local[axis]) / f64::from(local[2]) * f64::from(projection[axis][axis])) as f32
    });
    let [width, height] = size.map(|v| v as i32);
    let scale = (size[0] / 800.).min(size[1] / 600.).max(1.);
    let x = ((f64::from(ndc[0]) + 1.) * f64::from(width) * 0.5) as i32;
    let y = ((1. - f64::from(ndc[1])) * f64::from(height) * 0.5) as i32;
    let (gbk, _, had_errors) = encoding_rs::GBK.encode(text);
    if had_errors {
        return None;
    }
    let char_half = (10. * scale).round() as i32;
    let line_height = (20. * scale).round() as i32;
    let right = width.checked_sub(i32::try_from(gbk.len()).ok()?.checked_mul(char_half)?)?;
    Some([
        if x < 0 { 0 } else { x.min(right) },
        if y < line_height {
            line_height
        } else {
            y.min(height)
        },
    ])
}

fn glyph_advance(ch: char, scale: f32) -> f32 {
    if ch.is_ascii() {
        10. * scale
    } else {
        20. * scale
    }
}

pub(super) fn bounds(text: &str, position: [i32; 2], scale: f32) -> radiance::ui::UiRect {
    let font_size = (20. * scale).max(1.);
    let width = text.chars().map(|ch| glyph_advance(ch, scale)).sum();
    radiance::ui::UiRect::new(
        position[0] as f32,
        position[1] as f32 - font_size,
        width,
        font_size,
    )
}

/// Native `TextPool::Render` (`PAL3 0x4df749..0x4df7cf`) draws type-1 combat
/// labels with `ScaleX = 40 / screen_width`, `ScaleY = 40 / screen_height` in
/// NDC (`[-1, +1]`), i.e. 20 px at 800×600 scaled with display resolution.
pub(super) fn draw(ui: &imgui::Ui, text: &str, position: [i32; 2], scale: f32) {
    let font_size = (20. * scale).max(1.);
    let _font = radiance::imgui::game_font(radiance::imgui::GameFontSize::LARGE)
        .map(|font| ui.push_font(font));
    let mut x = position[0] as f32;
    for ch in text.chars() {
        let mut buffer = [0; 4];
        let glyph = ch.encode_utf8(&mut buffer);
        unsafe {
            imgui::sys::ImDrawList_AddText_FontPtr(
                imgui::sys::igGetBackgroundDrawList_Nil(),
                imgui::sys::igGetFont(),
                font_size,
                imgui::sys::ImVec2 {
                    x,
                    y: position[1] as f32 - font_size,
                },
                u32::MAX,
                glyph.as_ptr().cast(),
                glyph.as_ptr().add(glyph.len()).cast(),
                0.,
                std::ptr::null(),
            );
        }
        x += glyph_advance(ch, scale);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn target_label_text_hides_hp_for_must_fail_slot10_and_healthy_bosses() {
        // Must-fail slot 10 always shows name, even at low HP and without boss prefix.
        assert_eq!(
            text(10, 1000, false, true, Some("重楼")).as_deref(),
            Some("重楼")
        );
        assert_eq!(
            text(250, 1000, true, true, Some("重楼")).as_deref(),
            Some("重楼")
        );
        // Normal boss (>25% HP hides HP; <=25% HP reveals HP).
        assert_eq!(
            text(251, 1000, true, false, Some("镇狱明王")).as_deref(),
            Some("镇狱明王")
        );
        assert_eq!(
            text(250, 1000, true, false, Some("镇狱明王")).as_deref(),
            Some("250/1000")
        );
        // Ordinary enemy always shows HP.
        assert_eq!(
            text(100, 100, false, false, Some("妖")).as_deref(),
            Some("100/100")
        );
    }

    #[test]
    fn enemy_status_rects_pack_stat_mods_at_24px_and_conditions_at_20px() {
        use crate::openpal3::states::stats::{Attributes, Resources};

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
        actor.stat_modifiers.active[0] = true; // attackinc (6, 22x23, step 24)
        actor.stat_modifiers.active[7] = true; // speeddec (13, 22x23, step 24)
        actor.sleep = true; // sleep (17, 16x16, step 20)
        actor.poison_immune = true; // immunity (26, 37x17, step 20)
        let packed: Vec<_> = status_rects(&actor, [100, 200])
            .into_iter()
            .zip(STATUS_ART)
            .filter_map(|(rect, (_, name, _, _, _))| rect.map(|r| (name, r)))
            .collect();
        assert_eq!(
            packed,
            vec![
                ("attackinc", [100, 200, 122, 223]),
                ("speeddec", [124, 200, 146, 223]),
                ("sleep", [148, 200, 164, 216]),
                ("immunity", [168, 200, 205, 217]),
            ]
        );
    }

    #[test]
    #[ignore = "requires PAL3_ENEMY_STATUS_ORACLE from the local original executable"]
    fn original_enemy_status_rows() {
        use crate::openpal3::states::stats::{Attributes, Resources};
        let native: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_ENEMY_STATUS_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        let mut checked = 0;
        for case in native["cases"].as_array().unwrap() {
            let conditions: Vec<_> = case["conditions"]
                .as_array()
                .unwrap()
                .iter()
                .map(|value| value.as_u64().unwrap() as u8)
                .collect();
            if conditions
                .iter()
                .any(|id| (6..14).contains(id) || (15..19).contains(id))
            {
                continue;
            }
            let mut actor = PhysicalActor::new(
                1,
                Attributes {
                    hp: 100,
                    ..Default::default()
                },
                Resources {
                    hp: case["hp"].as_i64().unwrap() as i32,
                    qi: 0,
                    mp: 0,
                },
            );
            actor.vitals.enabled = case["enabled"].as_bool().unwrap();
            actor.stat_modifiers.active =
                std::array::from_fn(|i| conditions.contains(&(i as u8 + 6)));
            actor.cannot_evade = conditions.contains(&14);
            actor.magic_sealed = conditions.contains(&15);
            actor.item_sealed = conditions.contains(&16);
            actor.sleep = conditions.contains(&17);
            actor.chaos = conditions.contains(&18);
            actor.double_damage = conditions.contains(&19);
            actor.reflect = conditions.contains(&20);
            actor.physical_barrier = conditions.contains(&21);
            actor.magic_barrier = conditions.contains(&22);
            actor.vitals.invulnerable = conditions.contains(&23);
            actor.poison_immune = conditions.contains(&26);
            actor.poison.active =
                std::array::from_fn(|index| conditions.contains(&(index as u8 + 1)));
            actor.counter = case["passive_counter"].as_bool().unwrap();
            let position =
                std::array::from_fn(|axis| case["position"][axis].as_i64().unwrap() as i32);
            let actual: Vec<_> = status_rects(&actor, position)
                .into_iter()
                .enumerate()
                .filter_map(|(index, rect)| rect.map(|rect| (index, rect)))
                .collect();
            let expected: Vec<_> = case["icons"]
                .as_array()
                .unwrap()
                .iter()
                .map(|icon| {
                    let path = icon["image"].as_str().unwrap();
                    let index = STATUS_ART
                        .iter()
                        .position(|(_, name, _, _, _)| path.ends_with(&format!("\\{name}.tga")))
                        .unwrap();
                    (
                        index,
                        std::array::from_fn(|axis| icon["rect"][axis].as_i64().unwrap() as i32),
                    )
                })
                .collect();
            assert_eq!(actual, expected, "{case}");
            checked += 1;
        }
        assert_eq!(checked, 783);
        for pulse in native["pulses"].as_array().unwrap() {
            let fields = pulse["fields"].as_array().unwrap();
            assert_eq!(fields.len(), 76);
            assert!(
                fields
                    .iter()
                    .all(|field| (field.as_u64().unwrap() - 0xb0) % 44 < 16)
            );
        }
    }

    #[test]
    fn concealed_hp_reveals_at_truncated_quarter() {
        assert_eq!(
            text(26, 100, true, false, Some("boss")).as_deref(),
            Some("boss")
        );
        assert_eq!(
            text(25, 100, true, false, Some("boss")).as_deref(),
            Some("25/100")
        );
        assert_eq!(
            text(25, 99, true, false, Some("boss")).as_deref(),
            Some("boss")
        );
        assert_eq!(
            text(24, 99, true, false, Some("boss")).as_deref(),
            Some("24/99")
        );
        assert_eq!(text(26, 100, false, false, None).as_deref(), Some("26/100"));
        assert_eq!(text(26, 100, true, false, None), None);
    }

    #[test]
    fn position_clamps_scale_with_display_resolution() {
        let mut camera = Camera::new();
        super::super::camera::configure_projection(&mut camera, 1600. / 1200.).unwrap();
        camera.transform_mut().set_position(&Vec3::new(0., 0., 10.));
        // Anchor far top-right so both top and right clamps engage.
        let pos = position(
            &camera,
            [1600., 1200.],
            Vec3::new(500., 500., 0.),
            0,
            0.,
            "100/100",
        )
        .unwrap();
        // At 2x scale (1600x1200), 7 ASCII bytes occupy 7 * 20 = 140px and line height is 40px.
        assert_eq!(pos, [1600 - 140, 40]);
    }

    #[test]
    fn full_viewport_labels_clamp_baselines_and_gbk_byte_width() {
        let camera = Camera::new();
        let point = Vec3::new(0., 0., -400.);
        assert_eq!(
            position(&camera, [16., 600.], point, 0, 0., "\u{5996}\u{602a}").unwrap()[0],
            -24
        );
        assert_eq!(
            position(&camera, [800., 600.], Vec3::new(0., 0., 0.), 0, 0., "boss"),
            None
        );
    }

    #[test]
    #[ignore = "requires PAL3_TARGET_LABEL_ORACLE from the local original executable"]
    fn original_selected_labels() {
        use super::super::{camera::configure_projection, movement::apply_heading};
        use radiance::math::Transform;
        let native: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_TARGET_LABEL_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        let vector = |value: &serde_json::Value| {
            Vec3::new(
                value[0].as_f64().unwrap() as f32,
                value[1].as_f64().unwrap() as f32,
                value[2].as_f64().unwrap() as f32,
            )
        };
        let reflect = |v: Vec3| Vec3::new(-v.x, v.y, -v.z);
        for case in native["cases"].as_array().unwrap() {
            let size = [
                case["width"].as_f64().unwrap() as f32,
                case["height"].as_f64().unwrap() as f32,
            ];
            let mut camera = Camera::new_with_params(0.5, size[0] / size[1], 50., 6000.);
            configure_projection(&mut camera, size[0] / size[1]).unwrap();
            let mut matrix = Mat44::new_identity();
            for row in 0..3 {
                for column in 0..4 {
                    matrix[row][column] = case["matrix"][column * 4 + row].as_f64().unwrap() as f32
                        * if row == 1 { 1. } else { -1. };
                }
            }
            camera.transform_mut().set_matrix(matrix);
            let mut transform = Transform::new();
            apply_heading(&mut transform, case["yaw"].as_f64().unwrap() as f32);
            transform.set_position(&reflect(vector(&case["position"])));
            let min = vector(&case["minimum"]);
            let max = vector(&case["maximum_box"]);
            let actual_anchor = anchor(
                Vec3::new(-max.x, min.y, -max.z),
                Vec3::new(-min.x, max.y, -min.z),
                transform.matrix(),
                Some(case["role"].as_u64().unwrap() as u32),
            )
            .unwrap();
            let expected_anchor = reflect(vector(&case["anchor"]));
            assert!(
                Vec3::sub(&actual_anchor, &expected_anchor).norm() < 0.0001,
                "{case}"
            );
            let slot = case["slot"].as_u64().unwrap() as usize;
            if !case["selected"].as_bool().unwrap()
                || (slot >= 5 && case["distance"].as_f64().unwrap() > 13.)
            {
                assert!(case["output"].is_null());
                continue;
            }
            let text = text(
                case["hp"].as_i64().unwrap() as i32,
                case["maximum"].as_i64().unwrap() as i32,
                slot >= 5 && case["conceal"].as_bool().unwrap(),
                slot == 10 && case["must_fail"].as_bool().unwrap_or(false),
                case["name"].as_str(),
            )
            .unwrap();
            assert_eq!(text, case["output"]["text"].as_str().unwrap(), "{case}");
            let actual = position(
                &camera,
                size,
                actual_anchor,
                slot,
                case["now"].as_f64().unwrap() as f32,
                &text,
            )
            .unwrap();
            for axis in 0..2 {
                let expected = case["output"]["pixel"][axis].as_i64().unwrap() as i32;
                assert!(
                    (actual[axis] - expected).abs() <= 1,
                    "{actual:?} vs {expected}, {case}"
                );
            }
        }
    }
}
