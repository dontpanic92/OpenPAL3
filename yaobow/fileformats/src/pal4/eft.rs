//! Ordered effect-definition trees from PAL4's `Effect.cpk`.

use anyhow::{Context, Result, bail, ensure};
use serde::Serialize;

use crate::utils::{Pal4Node, Pal4NodeProperty, Pal4NodePropertyValue, SizedString, to_gbk_string};

#[derive(Debug, Serialize)]
pub struct EftFile {
    pub root: Pal4Node,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct EftEffect {
    pub camera_start: f32,
    pub distance_clip: f32,
    pub objects: Vec<EftObject>,
    pub tasks: Vec<EftTask>,
    pub targets: Vec<EftTarget>,
    /// Cold preparation checks authored rows before omitting dummy tasks.
    #[serde(skip)]
    pub missing_authored_list: Option<&'static str>,
    /// Authored task rows without a parallel parameter record.
    #[serde(skip)]
    pub missing_task_parameters: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct EftTarget {
    #[serde(serialize_with = "serialize_target_key")]
    pub name: Vec<u8>,
    pub position: [f32; 3],
}

#[derive(Debug, Clone, Serialize)]
pub struct EftObject {
    pub label: String,
    pub kind: EftObjectKind,
}

#[derive(Debug, Clone, Serialize)]
pub enum EftObjectKind {
    Clump(EftClump),
    Particle(EftParticle),
    Billboard(EftBillboard),
    Cylinder(EftCylinder),
    Strip(EftStrip),
    DynamicStrip(EftDynamicStrip),
    SequenceAnim(EftSequenceAnim),
    Thunder(EftThunder),
    Camera(EftCamera),
    Sound3D(EftSound3D),
    SubEffect(EftSubEffect),
    MissingBinding,
    MissingClass,
    Other {
        class_name: String,
        position: [f32; 3],
    },
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct EftClump {
    pub dummy: bool,
    pub file_name: String,
    pub position: [f32; 3],
    pub rotate: [f32; 3],
    pub scale: [f32; 3],
    pub color_rgba: [u8; 4],
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub enum EftEmitterShape {
    #[default]
    Cuboid,
    Cylinder,
    Sphere,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct EftParticle {
    pub texture: String,
    pub pre_render_time: f32,
    pub position: [f32; 3],
    pub rotate: [f32; 3],
    pub scale: [f32; 3],
    pub emitter_shape: EftEmitterShape,
    pub emitter_size: [f32; 3],
    pub size: [f32; 2],
    pub size_gradual: bool,
    pub start_size: [f32; 2],
    pub end_size: [f32; 2],
    pub start_size_bias: [f32; 2],
    pub end_size_bias: [f32; 2],
    pub start_color: [u8; 4],
    pub end_color: [u8; 4],
    pub start_color_bias: [u8; 4],
    pub end_color_bias: [u8; 4],
    pub rot2d: f32,
    pub rot2d_gradual: bool,
    pub start_rot2d: f32,
    pub end_rot2d: f32,
    pub start_rot2d_bias: f32,
    pub end_rot2d_bias: f32,
    pub color_rgba: [u8; 4],
    pub color_gradual: bool,
    pub alpha_auto_gradual: bool,
    pub init_vel: f32,
    pub init_vel_bias: f32,
    pub init_dir: [f32; 3],
    pub init_dir_bias: [f32; 3],
    /// Authored channels; native uses only X as scalar downward-Y gravity.
    pub force: [f32; 3],
    pub gravitate: f32,
    pub gravitate_pos: [f32; 3],
    pub emit_gap: f32,
    pub emit_gap_bias: f32,
    pub prt_emit: i32,
    pub prt_emit_bias: i32,
    pub max_prt: i32,
    pub prt_life: f32,
    pub prt_life_bias: f32,
    pub inherit_frame: bool,
    pub is_billboard: bool,
    /// Selects the per-particle geometry path instead of RenderWare PTank.
    pub is_point: bool,
    pub axis_xz: bool,
    pub axis_face_point: bool,
    pub is_strip: bool,
    /// Point-strip coordinate mode; defaults to enabled in the native reader.
    pub strip_twice: bool,
    pub render_before_clump: bool,
    pub alpha_blend: bool,
    /// Native `0x644330`: a positive integer conversion of `Attr_Prt_AlphaBlend_off` selects alpha blend.
    pub additive: bool,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct EftBillboard {
    pub texture: String,
    pub position: [f32; 3],
    pub rotate: [f32; 3],
    pub width: f32,
    pub height: f32,
    pub scale_width: f32,
    pub scale_height: f32,
    pub axis_billboard: bool,
    pub bottom_anchored: bool,
    pub color_rgba: [u8; 4],
    pub alpha_blend: bool,
    pub render_last: bool,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct EftCylinder {
    pub texture: String,
    pub position: [f32; 3],
    pub rotate: [f32; 3],
    pub scale: [f32; 3],
    pub bottom_radius: f32,
    pub top_radius: f32,
    pub height: f32,
    pub sides: i32,
    pub angle: i32,
    pub centered: bool,
    pub flip_uv: bool,
    pub star: bool,
    pub shrink_size: f32,
    pub additive: bool,
    pub color_rgba: [u8; 4],
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct EftStrip {
    pub render_last: bool,
    pub texture: String,
    pub position: [f32; 3],
    pub rotate: [f32; 3],
    pub scale: [f32; 3],
    pub width: f32,
    pub height: f32,
    pub color_rgba: [u8; 4],
    pub alpha_blend: bool,
    pub flip_uv: bool,
    pub rotate_before_scale: bool,
    pub bottom_anchored: bool,
    pub cull_mode: i32,
    pub cylinder_creator: bool,
    pub cylinder_bottom_radius: f32,
    pub cylinder_top_radius: f32,
    pub cylinder_border_count: i32,
    pub cylinder_loop_count: i32,
    pub straight_creator: bool,
    pub straight_face_count: i32,
    pub straight_atlas: Option<EftStripAtlas>,
}

#[derive(Debug, Clone, Serialize)]
pub struct EftStripAtlas {
    pub cell_size: [f32; 2],
    pub fps: f32,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct EftDynamicStrip {
    pub texture: String,
    pub position: [f32; 3],
    pub rotate: [f32; 3],
    pub scale: [f32; 3],
    pub width: f32,
    pub life: f32,
    pub sample_ends_only: bool,
    pub fps: u32,
    pub color_rgba: [u8; 4],
    pub alpha_blend: bool,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct EftSequenceAnim {
    pub texture: String,
    pub position: [f32; 3],
    pub rotate: [f32; 3],
    pub sub_tex_width: f32,
    pub sub_tex_height: f32,
    pub scale_width: f32,
    pub scale_height: f32,
    pub fps: i32,
    pub axis_billboard: bool,
    pub bottom_anchored: bool,
    pub color_rgba: [u8; 4],
    pub alpha_blend: bool,
    pub render_last: bool,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct EftThunder {
    pub texture: String,
    pub position: [f32; 3],
    pub rotate: [f32; 3],
    pub scale: [f32; 3],
    pub target: [f32; 3],
    #[serde(serialize_with = "serialize_target_key")]
    pub target_name: Vec<u8>,
    pub local_model: bool,
    pub lock_target: bool,
    pub fps: f32,
    pub min_range: f32,
    pub max_range: f32,
    pub size_gradual: bool,
    pub range_gradual: bool,
    pub section_min_width: f32,
    pub section_max_width: f32,
    pub section_min_height: f32,
    pub section_max_height: f32,
    pub color_rgba: [u8; 4],
    pub alpha_blend: bool,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct EftCamera {
    pub position: [f32; 3],
    pub look_at: [f32; 3],
    pub lock_look_at: bool,
    pub pitch: f32,
    pub yaw: f32,
    pub roll: f32,
    pub inherit_current: bool,
    pub target_mode: i32,
    #[serde(serialize_with = "serialize_target_key")]
    pub target_name: Vec<u8>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct EftSound3D {
    pub sound_file: String,
    pub positional: bool,
    pub position: [f32; 3],
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct EftSubEffect {
    pub position: [f32; 3],
    pub rotate: [f32; 3],
    pub scale: [f32; 3],
    /// Nested child `Effect` tree embedded inside `EffectObject`
    /// (used by 291/499 PAL4 `.eft` scripts including `pick.eft`, `CA21..22`, `CA43..45`, `EFF*`).
    pub effect: Option<Box<EftEffect>>,
}

#[derive(Debug, Clone, Serialize)]
pub struct EftTask {
    pub object_index: usize,
    // Effective timing after native predecessor inheritance. The original
    // fields remain available in EftFile::root.
    pub wait_mode: i32,
    pub wait_time: f32,
    pub expect_time: f32,
    pub kind: EftTaskKind,
}

impl EftTask {
    pub fn is_dummy_bound(&self, objects: &[EftObject]) -> bool {
        matches!(
            objects.get(self.object_index).map(|object| &object.kind),
            Some(EftObjectKind::Clump(clump)) if clump.dummy
        )
    }
}

#[derive(Debug, Clone, Serialize)]
pub enum EftTaskKind {
    ShowObj,
    HideObj,
    Position {
        target: [f32; 3],
        end_velocity: Option<[f32; 3]>,
        #[serde(flatten)]
        modifiers: EftPositionModifiers,
        rollback: bool,
        time_bias: f32,
        interval: f32,
        interval2: f32,
        /// Native `Attr_Task_Position_Result > 0` (`pal4_dump.exe` `0x6257c7`, `0x625e71..0x625ef3`):
        /// `true` (`1`) interpolates to `target` as an absolute destination `(target - start) / expect_time`;
        /// `false` (`0`) uses `target` as the initial velocity in units/sec.
        is_absolute_target: bool,
    },
    Rotate {
        angle: [f32; 3],
        add_velocity: bool,
        /// Angular velocity at the end of a leg; target-mode Stop also writes
        /// this vector as the final rotation, even when `add_velocity` is false.
        end_velocity: [f32; 3],
        locked_look_at: bool,
        rollback: bool,
        time_bias: f32,
        interval: f32,
        interval2: f32,
        /// Native `Attr_Task_Rotate_Result > 0` (`pal4_dump.exe` `0x620751`, `0x620a96..0x620ad7`):
        /// `true` (`1`) interpolates to `angle` as an absolute destination;
        /// `false` (`0`) applies `angle` as angular velocity in degrees/sec.
        is_absolute_target: bool,
    },
    Scale {
        scale: [f32; 3],
        rollback: bool,
        time_bias: f32,
        interval: f32,
        interval2: f32,
        /// Native `Attr_Task_Scale_Result > 0` (`pal4_dump.exe` `0x6224b0`, `0x6226dc..0x622722`):
        /// `true` (`1`) interpolates to `scale` as an absolute target scale;
        /// `false` (`0`) applies `scale` as scale velocity in units/sec.
        is_absolute_target: bool,
    },
    ChangeColor {
        end_rgba: [u8; 4],
        alpha_only: bool,
        total: bool,
        rollback: bool,
        time_bias: f32,
        interval: f32,
        interval2: f32,
    },
    Revolute {
        angle: [f32; 3],
        camera_target: bool,
        origin: [f32; 3],
        center_velocity: [f32; 3],
        end_center_velocity: [f32; 3],
        animate_center: bool,
        correct_result: bool,
    },
    StartCamera,
    StopCamera,
    PlaySound3D {
        looping: bool,
    },
    PlayEffect {
        looping: bool,
    },
    StopEffect {
        smooth: bool,
    },
    PauseEffect,
    RewindEffect,
    Decress {
        decress: bool,
        incress: bool,
        time: f32,
    },
    Message {
        what: String,
    },
    Wobble {
        fps: f32,
        range: f32,
    },
    SlowMotion {
        scale_time: f32,
    },
    Track {
        points: Vec<[f32; 3]>,
        track_time: f32,
        looping: bool,
        result_relative: bool,
        track_type: i32,
        autoface: bool,
        sampled: bool,
        sampled_points: Option<Vec<[f32; 3]>>,
        min_time: f32,
    },
    RumpShadow {
        fps: f32,
        life: f32,
        max_count: usize,
        check_change: bool,
    },
    MissingClass,
    Other(String),
}

#[derive(Debug, Clone, Copy, Default, Serialize)]
pub struct EftPositionModifiers {
    pub face_target: bool,
    pub fixed_rotation: [f32; 3],
    pub position_bias: [f32; 3],
    pub rotation_bias: [f32; 3],
}

#[derive(Debug, Clone, Copy)]
pub struct ScheduledEftTask<'a> {
    pub start_time: f32,
    pub end_time: f32,
    pub task: &'a EftTask,
}

fn track_sample_count(n: usize, coefficient: i32) -> Option<usize> {
    let samples_per_point = usize::try_from(coefficient.checked_add(1)?).ok()?;
    let count = n.checked_mul(samples_per_point)?;
    (n >= 4 && (2..=65_536).contains(&count)).then_some(count)
}

fn sample_open_track(points: &[[f32; 3]], coefficient: i32) -> Option<Vec<[f32; 3]>> {
    let n = points.len();
    let count = track_sample_count(n, coefficient)?;
    let width = n.min(10);
    let recurrence = |second| {
        let mut values = [1; 10];
        values[1] = second;
        for i in 2..width {
            values[i] = 4 * values[i - 1] - values[i - 2];
        }
        values
    };
    // Leading minors of the open filter, with endpoint diagonal 2 instead of 4.
    let endpoint = recurrence(2);
    let denominator = f64::from(recurrence(4)[width - 2]);
    let mut weights = [[0.0; 10]; 10];
    for (row, entries) in weights.iter_mut().take(width).enumerate() {
        for (col, weight) in entries.iter_mut().take(width).enumerate() {
            let (r, c) = if col <= row {
                (row, col)
            } else {
                (width - 1 - row, width - 1 - col)
            };
            let column_scale = if c == 0 || c == width - 1 { 1 } else { 2 };
            let sign = if (r - c) % 2 == 0 { 1 } else { -1 };
            let numerator = sign * column_scale * endpoint[c] * endpoint[width - 1 - r];
            *weight = (f64::from(numerator) / denominator) as f32;
        }
    }
    let mut controls = Vec::with_capacity(n + 2);
    controls.push([0.0; 3]);
    for i in 0..n {
        let start = i.saturating_sub(width / 2).min(n - width);
        controls.push(std::array::from_fn(|axis| {
            points[start..start + width]
                .iter()
                .zip(&weights[i - start])
                .map(|(point, &weight)| f64::from(point[axis]) * f64::from(weight))
                .sum::<f64>() as f32
        }));
    }
    controls[0] = controls[2];
    controls.push(controls[n - 1]);
    Some(sample_track_segments(count, n - 1, |span| {
        std::array::from_fn(|i| controls[span + i])
    }))
}

fn sample_closed_track(points: &[[f32; 3]], coefficient: i32) -> Option<Vec<[f32; 3]>> {
    let n = points.len();
    let count = track_sample_count(n, coefficient)?;

    // The periodic spline uses a truncated inverse filter, at most ten input points.
    let width = n.min(10);
    let half = width / 2;
    let odd = width % 2 != 0;
    let recurrence = |second| {
        let mut values = [1; 6];
        values[1] = second;
        for i in 2..=half {
            values[i] = 4 * values[i - 1] - values[i - 2];
        }
        values
    };
    let denominator = recurrence(if odd { 3 } else { 4 })[if odd { half } else { half - 1 }];
    let weights = recurrence(if odd { 5 } else { 2 });
    let reciprocal = (1.0_f32 / denominator as f32) as f64;
    let mut controls = Vec::with_capacity(n);
    for i in 0..n {
        controls.push(std::array::from_fn(|axis| {
            let mut sum = f64::from(points[i][axis]) * f64::from(weights[half]);
            for (count, backwards) in [(half, false), (width.div_ceil(2) - 1, true)] {
                for offset in 1..=count {
                    let point = if backwards {
                        n + i - offset
                    } else {
                        i + offset
                    };
                    let weight = weights[half - offset] * if offset % 2 == 0 { 1 } else { -1 };
                    sum += f64::from(points[point % n][axis]) * f64::from(weight);
                }
                if axis == 2 {
                    sum = f64::from(sum as f32);
                }
            }
            (sum * reciprocal) as f32
        }));
    }

    Some(sample_track_segments(count, n, |span| {
        std::array::from_fn(|i| controls[(span + n + i - 1) % n])
    }))
}

fn sample_track_segments(
    count: usize,
    spans: usize,
    controls: impl Fn(usize) -> [[f32; 3]; 4],
) -> Vec<[f32; 3]> {
    let basis = |index: usize| {
        let t = index as f64 / 256.0;
        let sixth = f64::from(1.0_f32 / 6.0);
        [
            ((1.0 - t).powi(3) * sixth) as f32,
            ((4.0 + (3.0 * t - 6.0) * t * t) * sixth) as f32,
            ((1.0 + ((3.0 - 3.0 * t) * t + 3.0) * t) * sixth) as f32,
            (t.powi(3) * sixth) as f32,
        ]
    };
    (0..count)
        .map(|i| {
            let t = (i as f64 / (count - 1) as f64) as f32;
            let span = (f64::from(t) * spans as f64) as f32;
            let segment = (span as usize).min(spans - 1);
            let fraction = (f64::from(span) - segment as f64) * 256.0;
            let cell = (fraction as usize).min(255);
            let k = fraction - cell as f64;
            evaluate_track_segment(controls(segment), basis(cell), basis(cell + 1), k)
        })
        .collect()
}

fn evaluate_track_segment(
    controls: [[f32; 3]; 4],
    left: [f32; 4],
    right: [f32; 4],
    k: f64,
) -> [f32; 3] {
    std::array::from_fn(|axis| {
        let mut value = 0.0_f32;
        for (i, (&a, &b)) in left.iter().zip(&right).enumerate() {
            let weight = f64::from(a) + (f64::from(b) - f64::from(a)) * k;
            let weight = if i >= 2 {
                f64::from(weight as f32)
            } else {
                weight
            };
            let control = controls[i][axis];
            value = (f64::from(value) + weight * f64::from(control)) as f32;
        }
        value
    })
}

fn prop_i32(node: &Pal4Node, name: &str, default: i32) -> i32 {
    node.get_property_by_name(name)
        .and_then(|p| p.i32())
        .unwrap_or(default)
}

fn prop_positive_flag(node: &Pal4Node, name: &str) -> bool {
    prop_native_i32(node, name, 0) > 0
}

fn prop_native_i32(node: &Pal4Node, name: &str, default: i32) -> i32 {
    node.get_property_by_name(name)
        .and_then(|p| {
            p.i32().or_else(|| {
                p.f32().map(|value| {
                    // The original truncates to an x87 qword and returns its low 32 bits.
                    let limit = -(i64::MIN as f32);
                    if (-limit..limit).contains(&value) {
                        value as i64 as i32
                    } else {
                        0
                    }
                })
            })
        })
        .unwrap_or(default)
}

fn prop_native_f32(node: &Pal4Node, name: &str, default: f32) -> f32 {
    node.get_property_by_name(name)
        .and_then(|p| p.f32().or_else(|| p.i32().map(|value| value as f32)))
        .filter(|v| v.is_finite())
        .unwrap_or(default)
}

fn prop_native_vec3_lowercase(node: &Pal4Node, prefix: &str, default: f32) -> [f32; 3] {
    ["x", "y", "z"].map(|axis| prop_native_f32(node, &format!("{prefix}_{axis}"), default))
}

fn prop_str(node: &Pal4Node, name: &str) -> String {
    node.get_property_by_name(name)
        .and_then(|p| p.string())
        .map(|s| s.into_owned())
        .unwrap_or_default()
}

fn prop_resource_path(node: &Pal4Node, name: &str) -> String {
    let bytes = property_cstr_bytes(node, name);
    if let Ok(path) = std::str::from_utf8(bytes) {
        return path.to_owned();
    }
    // Stock resource paths can contain GBK filenames. Leave byte-keyed bindings untouched.
    encoding_rs::GBK
        .decode_without_bom_handling_and_without_replacement(bytes)
        .map(|cow| cow.into_owned())
        .unwrap_or_else(|| String::from_utf8_lossy(bytes).into_owned())
}

fn property_cstr_bytes<'a>(node: &'a Pal4Node, property: &str) -> &'a [u8] {
    let Some(Pal4NodeProperty::String(label)) = node.get_property_by_name(property) else {
        return &[];
    };
    label
        .value
        .data()
        .split(|&byte| byte == 0)
        .next()
        .unwrap_or_default()
}

fn target_key(node: &Pal4Node, name: &str) -> Vec<u8> {
    match node.get_property_by_name(name) {
        Some(Pal4NodeProperty::Int(property)) => property.value.to_string().into_bytes(),
        Some(Pal4NodeProperty::Float(property)) => {
            let value = property.value;
            let sign = if value.is_sign_negative() { "-" } else { "" };
            if !value.is_finite() {
                let text = if value.is_infinite() {
                    "1.#INF00"
                } else if value.to_bits() == 0xffc0_0000 {
                    "1.#IND00"
                } else {
                    "1.#QNAN0"
                };
                return format!("{sign}{text}").into_bytes();
            }
            let value = f64::from(value);
            if value.abs() >= 1e17 {
                // The old CRT produces at most 17 significant decimal digits.
                let whole = value.abs() as u128;
                let unit = 10_u128.pow(whole.ilog10() - 16);
                let nearest = (whole / unit + u128::from(whole % unit >= unit / 2)) * unit;
                return format!("{sign}{nearest}.000000").into_bytes();
            }
            let scaled = value * 1_000_000.0;
            // The original CRT %f rounds ties away from zero and prints -0 as 0.
            let value = if value == 0.0 {
                0.0
            } else if scaled.fract().abs() == 0.5 {
                scaled.round() / 1_000_000.0
            } else {
                value
            };
            format!("{value:.6}").into_bytes()
        }
        _ => property_cstr_bytes(node, name).to_vec(),
    }
}

fn serialize_target_key<S: serde::Serializer>(
    bytes: &[u8],
    serializer: S,
) -> Result<S::Ok, S::Error> {
    let text = to_gbk_string(bytes).map_err(serde::ser::Error::custom)?;
    serializer.serialize_str(&text)
}

fn prop_native_rgba_bytes(node: &Pal4Node, prefix: &str, default: u8) -> [u8; 4] {
    ["Red", "Green", "Blue", "Alpha"]
        .map(|channel| prop_native_i32(node, &format!("{prefix}_{channel}"), default as i32) as u8)
}

fn class_or_node_tag(node: &Pal4Node) -> String {
    let class = property_cstr_bytes(node, "Attr_Class_Name");
    if class.is_empty() {
        node.name.to_string().unwrap_or_default()
    } else {
        String::from_utf8_lossy(class).into_owned()
    }
}

fn decode_oxn_object(node: &Pal4Node) -> EftObject {
    decode_object_class(node, class_or_node_tag(node))
}

fn decode_bound_oxn_object(node: &Pal4Node) -> EftObject {
    let class = property_cstr_bytes(node, "Attr_Class_Name");
    if class.is_empty() {
        return EftObject {
            label: prop_str(node, "Attr_Label"),
            kind: EftObjectKind::MissingClass,
        };
    }
    decode_object_class(node, String::from_utf8_lossy(class).into_owned())
}

fn decode_object_class(node: &Pal4Node, class_name: String) -> EftObject {
    let label = prop_str(node, "Attr_Label");
    let kind = match class_name.as_str() {
        "ClumpObject" => EftObjectKind::Clump(EftClump {
            dummy: prop_positive_flag(node, "Attr_Dumy"),
            file_name: prop_resource_path(node, "Attr_Clump_FileName"),
            position: prop_native_vec3_lowercase(node, "Attr_Clump_Position", 0.0),
            rotate: prop_native_vec3_lowercase(node, "Attr_Clump_Rotate", 0.0),
            scale: prop_native_vec3_lowercase(node, "Attr_Clump_Scale", 1.0),
            color_rgba: prop_native_rgba_bytes(node, "Attr_Clump_Color", 255),
        }),
        "RtkPrtStdAtomicObject" => EftObjectKind::Particle(EftParticle {
            pre_render_time: prop_native_f32(node, "Attr_PreRender_Time", 0.0),
            texture: prop_resource_path(node, "Attr_Prt_Texture"),
            position: prop_native_vec3_lowercase(node, "Attr_Prt_Atomic_Position", 0.0),
            rotate: prop_native_vec3_lowercase(node, "Attr_Prt_Atomic_Rotate", 0.0),
            scale: prop_native_vec3_lowercase(node, "Attr_Prt_Atomic_Scale", 1.0),
            emitter_shape: match node
                .get_property_by_name("Attr_Prt_EmitterType")
                .and_then(|p| match p {
                    Pal4NodeProperty::String(p) => p.value.to_string().ok(),
                    _ => None,
                })
                .as_deref()
            {
                Some("圆柱体") => EftEmitterShape::Cylinder,
                Some("圆球体") => EftEmitterShape::Sphere,
                _ => EftEmitterShape::Cuboid,
            },
            emitter_size: prop_native_vec3_lowercase(node, "Attr_Prt_Size", 0.0),
            size: [
                prop_native_f32(node, "Attr_PrtSize_x", 4.0),
                prop_native_f32(node, "Attr_PrtSize_y", 4.0),
            ],
            size_gradual: prop_native_i32(node, "Attr_Prt_SizeGradual", 1) > 0,
            start_size: [
                prop_native_f32(node, "Attr_Prt_StartSize_x", 0.0),
                prop_native_f32(node, "Attr_Prt_StartSize_y", 0.0),
            ],
            end_size: [
                prop_native_f32(node, "Attr_Prt_EndSize_x", 0.0),
                prop_native_f32(node, "Attr_Prt_EndSize_y", 0.0),
            ],
            start_size_bias: [
                prop_native_f32(node, "Attr_Prt_StartSizeBias_x", 0.0),
                prop_native_f32(node, "Attr_Prt_StartSizeBias_y", 0.0),
            ],
            end_size_bias: [
                prop_native_f32(node, "Attr_Prt_EndSizeBias_x", 0.0),
                prop_native_f32(node, "Attr_Prt_EndSizeBias_y", 0.0),
            ],
            start_color: prop_native_rgba_bytes(node, "Attr_Prt_StartCol", 0),
            end_color: prop_native_rgba_bytes(node, "Attr_Prt_EndCol", 0),
            start_color_bias: prop_native_rgba_bytes(node, "Attr_Prt_StartColBias", 0),
            end_color_bias: prop_native_rgba_bytes(node, "Attr_Prt_EndColBias", 0),
            rot2d: prop_native_f32(node, "Attr_Prt_2DRotate", 0.0),
            rot2d_gradual: prop_positive_flag(node, "Attr_Prt_2DRotateGradual"),
            start_rot2d: prop_native_f32(node, "Attr_Prt_Start2DRotate", 0.0),
            end_rot2d: prop_native_f32(node, "Attr_Prt_End2DRotate", 0.0),
            start_rot2d_bias: prop_native_f32(node, "Attr_Prt_Start2DRotateBias", 0.0),
            end_rot2d_bias: prop_native_f32(node, "Attr_Prt_End2DRotateBias", 0.0),
            color_rgba: prop_native_rgba_bytes(node, "Attr_Prt_Color", 255),
            color_gradual: prop_native_i32(node, "Attr_Prt_ColorGradual", 1) > 0,
            alpha_auto_gradual: prop_native_i32(node, "Attr_Prt_Alpha_AutoGradual", 1) > 0,
            init_vel: prop_native_f32(node, "Attr_Prt_InitVel", 0.0),
            init_vel_bias: prop_native_f32(node, "Attr_Prt_initVel_Bias", 0.0),
            init_dir: prop_native_vec3_lowercase(node, "Attr_Prt_InitDir", 0.0),
            init_dir_bias: prop_native_vec3_lowercase(node, "Attr_Prt_InitDir_Bias", 0.0),
            force: prop_native_vec3_lowercase(node, "Attr_Prt_Force", 0.0),
            gravitate: prop_native_f32(node, "Attr_Prt_Gravitate", 0.0),
            gravitate_pos: prop_native_vec3_lowercase(node, "Attr_Prt_Gravitate_Pos", 0.0),
            emit_gap: prop_native_f32(node, "Attr_Prt_EmitGap", 0.0),
            emit_gap_bias: prop_native_f32(node, "Attr_Prt_EmitGap_Bias", 0.0),
            prt_emit: prop_native_i32(node, "Attr_Prt_PrtEmit", 0),
            prt_emit_bias: prop_native_i32(node, "Attr_Prt_PrtEmit_Bias", 0),
            max_prt: prop_native_i32(node, "Attr_Prt_MaxPrt", 100),
            prt_life: prop_native_f32(node, "Attr_Prt_PrtLife", 0.0),
            prt_life_bias: prop_native_f32(node, "Attr_Prt_PrtLife_Bias", 0.0),
            inherit_frame: prop_positive_flag(node, "Attr_prt_Inherit_Frame"),
            is_billboard: prop_positive_flag(node, "Attr_Prt_Is_Billboard"),
            is_point: prop_positive_flag(node, "Attr_Prt_Is_Point"),
            axis_xz: prop_positive_flag(node, "Attr_Prt_Axis_XZ"),
            axis_face_point: prop_positive_flag(node, "Attr_Prt_Axis_FacePoint"),
            is_strip: prop_positive_flag(node, "Attr_Prt_Strip"),
            strip_twice: prop_native_i32(node, "Attr_Prt_Strip_Twice", 1) > 0,
            render_before_clump: prop_positive_flag(node, "Attr_Render_BeforeClump"),
            alpha_blend: prop_i32(node, "Attr_Prt_Use_AlphaBlend", 1) != 0,
            additive: !prop_positive_flag(node, "Attr_Prt_AlphaBlend_off"),
        }),
        "BillBordObject" => EftObjectKind::Billboard(EftBillboard {
            texture: prop_resource_path(node, "Attr_BillBord_Texture"),
            position: [
                prop_native_f32(node, "Attr_BillBord_Position_x", 0.0),
                prop_native_f32(node, "Attr_BillBord_Position_y", 0.0),
                prop_native_f32(node, "Attr_BillBord_Position_z", 0.0),
            ],
            rotate: [
                prop_native_f32(node, "Attr_BillBord_Rotate_x", 0.0),
                0.0,
                0.0,
            ],
            width: prop_native_f32(node, "Attr_BillBord_Width", 16.0),
            height: prop_native_f32(node, "Attr_BillBord_Height", 16.0),
            scale_width: prop_native_f32(node, "Attr_BillBord_Scale_Width", 1.0),
            scale_height: prop_native_f32(node, "Attr_BillBord_Scale_Height", 1.0),
            axis_billboard: prop_positive_flag(node, "Attr_BillBord_AxisBillbord"),
            bottom_anchored: prop_native_i32(node, "Attr_Center", 1) <= 0,
            color_rgba: [
                prop_native_i32(node, "Attr_BillBord_Color_Red", 255) as u8,
                prop_native_i32(node, "Attr_BillBord_Color_Green", 255) as u8,
                prop_native_i32(node, "Attr_BillBord_Color_Blue", 255) as u8,
                prop_native_i32(node, "Attr_BillBord_Color_Alpha", 255) as u8,
            ],
            alpha_blend: prop_native_i32(node, "Attr_Auto_AlphaBlend", 1) > 0,
            render_last: prop_native_i32(node, "Attr_Render_Last", 1) > 0,
        }),
        "CylinderObject" => EftObjectKind::Cylinder(EftCylinder {
            texture: prop_resource_path(node, "Attr_Cylinder_Texture"),
            position: [
                prop_native_f32(node, "Attr_Cylinder_Position_x", 0.0),
                prop_native_f32(node, "Attr_Cylinder_Position_y", 0.0),
                prop_native_f32(node, "Attr_Cylinder_Position_z", 0.0),
            ],
            rotate: [
                prop_native_f32(node, "Attr_Cylinder_Rotate_x", 0.0),
                prop_native_f32(node, "Attr_Cylinder_Rotate_y", 0.0),
                prop_native_f32(node, "Attr_Cylinder_Rotate_z", 0.0),
            ],
            scale: [
                prop_native_f32(node, "Attr_Cylinder_Scale_x", 1.0),
                prop_native_f32(node, "Attr_Cylinder_Scale_y", 1.0),
                prop_native_f32(node, "Attr_Cylinder_Scale_z", 1.0),
            ],
            bottom_radius: prop_native_f32(node, "Attr_Cylinder_Bottom_Raidus", 6.0),
            top_radius: prop_native_f32(node, "Attr_Cylinder_Top_Raidus", 3.0),
            height: prop_native_f32(node, "Attr_Cylinder_Height", 5.0),
            sides: prop_native_i32(node, "Attr_Cylinder_BorderNumb", 5),
            angle: prop_native_i32(node, "Attr_Cylinder_Angel", 360),
            centered: prop_native_i32(node, "Attr_Cylinder_Center", 1) > 0,
            flip_uv: prop_positive_flag(node, "Attr_Cylinder_FlipUV"),
            star: prop_native_i32(node, "Attr_Cylinder_Asterialize", 1) > 0,
            shrink_size: prop_native_f32(node, "Attr_Cylinder_Shrink_Size", 2.0),
            additive: prop_native_i32(node, "Attr_Auto_AlphaBlend", 1) > 0,
            color_rgba: ["Red", "Green", "Blue", "Alpha"].map(|channel| {
                prop_native_i32(node, &format!("Attr_Cylinder_Vertex_Col_{channel}"), 255) as u8
            }),
        }),
        "CameraObject" => EftObjectKind::Camera(EftCamera {
            position: [
                prop_native_f32(node, "Attr_Camera_Position_X", 0.0),
                prop_native_f32(node, "Attr_Camera_Position_Y", 0.0),
                prop_native_f32(node, "Attr_Camera_Position_Z", 0.0),
            ],
            look_at: prop_native_vec3_lowercase(node, "Attr_Camera_LookAt", 0.0),
            lock_look_at: prop_positive_flag(node, "Attr_Camera_Lock_LookAt"),
            pitch: prop_native_f32(node, "Attr_Camera_Pitch", 0.0),
            yaw: prop_native_f32(node, "Attr_Camera_Yaw", 0.0),
            roll: prop_native_f32(node, "Attr_Camera_Roll", 0.0),
            inherit_current: prop_positive_flag(node, "Attr_Camera_Inherit_Current"),
            target_mode: i32::from(prop_positive_flag(node, "Attr_Camera_Target_Mode")),
            target_name: target_key(node, "Attr_Camera_Target_Name"),
        }),
        "Sound3DObject" => EftObjectKind::Sound3D(EftSound3D {
            sound_file: prop_resource_path(node, "Attr_Sound3D_SoundFile"),
            positional: prop_positive_flag(node, "Attr_Sound3D_2D"),
            position: prop_native_vec3_lowercase(node, "Attr_Sound3D_SoundPos", 0.0),
        }),
        "EffectObject" => EftObjectKind::SubEffect(EftSubEffect {
            position: prop_native_vec3_lowercase(node, "Attr_EffectObject_Position", 0.0),
            rotate: prop_native_vec3_lowercase(node, "Attr_EffectObject_Rotate", 0.0),
            scale: prop_native_vec3_lowercase(node, "Attr_EffectObject_Scale", 1.0),
            effect: node
                .children
                .first()
                .filter(|child| validate_playback_node(child).is_ok())
                .map(|child| Box::new(decode_effect_node(child))),
        }),
        "StripObject" => EftObjectKind::Strip(EftStrip {
            render_last: prop_native_i32(node, "Attr_Render_Last", 1) > 0,
            texture: prop_resource_path(node, "Attr_Strip_Texture"),
            position: [
                prop_native_f32(node, "Attr_Strip_Position_x", 0.0),
                prop_native_f32(node, "Attr_Strip_Position_y", 0.0),
                prop_native_f32(node, "Attr_Strip_Position_z", 0.0),
            ],
            rotate: [
                prop_native_f32(node, "Attr_Strip_Rotate_x", 0.0),
                prop_native_f32(node, "Attr_Strip_Rotate_y", 0.0),
                prop_native_f32(node, "Attr_Strip_Rotate_z", 0.0),
            ],
            scale: [
                prop_native_f32(node, "Attr_Strip_Scale_x", 0.0),
                prop_native_f32(node, "Attr_Strip_Scale_y", 0.0),
                prop_native_f32(node, "Attr_Strip_Scale_z", 0.0),
            ],
            width: prop_native_f32(node, "Attr_Strip_Wdith", 0.0),
            height: prop_native_f32(node, "Attr_Strip_Height", 0.0),
            color_rgba: [
                prop_native_i32(node, "Attr_Strip_Vertex_Col_Red", 0) as u8,
                prop_native_i32(node, "Attr_Strip_Vertex_Col_Green", 0) as u8,
                prop_native_i32(node, "Attr_Strip_Vertex_Col_Blue", 0) as u8,
                prop_native_i32(node, "Attr_Strip_Vertex_Col_Alpha", 0) as u8,
            ],
            alpha_blend: prop_native_i32(node, "Attr_Auto_AlphaBlend", 1) > 0,
            flip_uv: prop_positive_flag(node, "Attr_Strip_FlipUV"),
            rotate_before_scale: prop_positive_flag(node, "Attr_Strip_RS"),
            bottom_anchored: prop_native_i32(node, "Attr_Center", 1) <= 0,
            cull_mode: prop_native_i32(node, "Attr_Strip_Cullmode", 0),
            cylinder_creator: prop_native_i32(node, "Attr_Strip_Cylinder_Creator", 1) > 0,
            cylinder_bottom_radius: prop_native_f32(node, "Attr_Strip_Cylinder_BRadius", 10.0),
            cylinder_top_radius: prop_native_f32(node, "Attr_Strip_Cylinder_TRadius", 5.0),
            cylinder_border_count: prop_native_i32(node, "Attr_Strip_Cylinder_Border_Numb", 10),
            cylinder_loop_count: prop_native_i32(node, "Attr_Strip_Cylinder_Loop_Numb", 1),
            straight_creator: prop_positive_flag(node, "Attr_Strip_Straight_Creator"),
            straight_face_count: prop_native_i32(node, "Attr_Strip_Straight_Face_Numb", 1),
            straight_atlas: (prop_native_f32(node, "Attr_Strip_Straight_Sequence", 0.0) > 0.0)
                .then(|| EftStripAtlas {
                    cell_size: [
                        prop_native_f32(node, "Attr_Strip_Straight_Seq_Width", 16.0),
                        prop_native_f32(node, "Attr_Strip_Straight_Seq_Height", 16.0),
                    ],
                    fps: prop_native_f32(node, "Attr_Strip_Straight_Seq_Fps", 30.0),
                }),
        }),
        "DynamicStripObject" => EftObjectKind::DynamicStrip(EftDynamicStrip {
            texture: prop_resource_path(node, "Attr_StripSystem_Texture"),
            position: prop_native_vec3_lowercase(node, "Attr_StripSystem_Position", 0.0),
            rotate: prop_native_vec3_lowercase(node, "Attr_StripSystem_Rotate", 0.0),
            scale: prop_native_vec3_lowercase(node, "Attr_StripSystem_Scale", 1.0),
            width: prop_native_f32(node, "Attr_StripSystem_Width", 0.0),
            life: prop_native_f32(node, "Attr_StripSystem_Life", 0.0),
            sample_ends_only: prop_positive_flag(node, "Attr_StripSystem_Sample"),
            fps: prop_native_i32(node, "Attr_StripSystem_Fps", 0) as u32,
            color_rgba: [
                prop_native_i32(node, "Attr_StripSystem_Color_Red", 255) as u8,
                prop_native_i32(node, "Attr_StripSystem_Color_Green", 255) as u8,
                prop_native_i32(node, "Attr_StripSystem_Color_Blue", 255) as u8,
                prop_native_i32(node, "Attr_StripSystem_Color_Alpha", 255) as u8,
            ],
            alpha_blend: prop_positive_flag(node, "Attr_StripSystem_AlphaBlend"),
        }),
        "SequnceAnimObject" => EftObjectKind::SequenceAnim(EftSequenceAnim {
            texture: prop_resource_path(node, "Attr_SequenceAnim_Texture"),
            position: [
                prop_native_f32(node, "Attr_SequenceAnim_Position_X", 0.0),
                prop_native_f32(node, "Attr_SequenceAnim_Position_Y", 0.0),
                prop_native_f32(node, "Attr_SequenceAnim_Position_Z", 0.0),
            ],
            rotate: [
                prop_native_f32(node, "Attr_SequenceAnim_Rotate_x", 0.0),
                0.0,
                0.0,
            ],
            sub_tex_width: prop_native_f32(node, "Attr_SequenceAnim_SubTexWidth", 16.0),
            sub_tex_height: prop_native_f32(node, "Attr_SequenceAnim_SubTexHeight", 16.0),
            scale_width: prop_native_f32(node, "Attr_SequenceAnim_Scale_SubTexWidth", 1.0),
            scale_height: prop_native_f32(node, "Attr_SequenceAnim_Scale_SubTexHeight", 1.0),
            fps: prop_native_i32(node, "Attr_SequenceAnim_FPS", 60),
            axis_billboard: prop_positive_flag(node, "Attr_SequenceAnim_AxisBillbord"),
            bottom_anchored: prop_native_i32(node, "Attr_Center", 1) <= 0,
            color_rgba: [
                prop_native_i32(node, "Attr_SequenceAnim_Color_Red", 255) as u8,
                prop_native_i32(node, "Attr_SequenceAnim_Color_Green", 255) as u8,
                prop_native_i32(node, "Attr_SequenceAnim_Color_Blue", 255) as u8,
                prop_native_i32(node, "Attr_SequenceAnim_Color_Alpha", 255) as u8,
            ],
            alpha_blend: prop_native_i32(node, "Attr_Auto_AlphaBlend", 1) > 0,
            render_last: prop_native_i32(node, "Attr_Render_Last", 1) > 0,
        }),
        "ThunderObject" => EftObjectKind::Thunder(EftThunder {
            texture: prop_resource_path(node, "Attr_Thunder_Texture"),
            position: prop_native_vec3_lowercase(node, "Attr_Thunder_Position", 0.0),
            rotate: prop_native_vec3_lowercase(node, "Attr_Thunder_Rotate", 0.0),
            scale: prop_native_vec3_lowercase(node, "Attr_Thunder_Scale", 1.0),
            target: prop_native_vec3_lowercase(node, "Attr_Thunder_Target", 0.0),
            target_name: target_key(node, "Attr_Thunder_Target_Name"),
            local_model: prop_positive_flag(node, "Attr_Thunder_Local_Model"),
            lock_target: prop_positive_flag(node, "Attr_Thunder_Lock_Target"),
            fps: prop_native_f32(node, "Attr_Thunder_Fps", 0.0),
            min_range: prop_native_f32(node, "Attr_Thunder_MinRange", 0.0),
            max_range: prop_native_f32(node, "Attr_Thunder_MaxRange", 0.0),
            size_gradual: prop_positive_flag(node, "Attr_Thunder_Size_Gradual"),
            range_gradual: prop_positive_flag(node, "Attr_Thunder_Range_Gradual"),
            section_min_width: prop_native_f32(node, "Attr_Thunder_Section_Min_Width", 0.0),
            section_max_width: prop_native_f32(node, "Attr_Thunder_Section_Max_Width", 0.0),
            section_min_height: prop_native_f32(node, "Attr_Thunder_Section_Min_Height", 0.0),
            section_max_height: prop_native_f32(node, "Attr_Thunder_Section_Max_Height", 0.0),
            color_rgba: [
                prop_native_i32(node, "Attr_Thunder_Color_Red", 255) as u8,
                prop_native_i32(node, "Attr_Thunder_Color_Green", 255) as u8,
                prop_native_i32(node, "Attr_Thunder_Color_Blue", 255) as u8,
                prop_native_i32(node, "Attr_Thunder_Color_Alpha", 180) as u8,
            ],
            alpha_blend: prop_positive_flag(node, "Attr_Thunder_AlphaBlend"),
        }),
        _ => EftObjectKind::Other {
            class_name,
            position: [0.0; 3],
        },
    };
    EftObject { label, kind }
}

fn decode_task(object_index: usize, node: &Pal4Node) -> EftTask {
    let class_name = class_or_node_tag(node);
    let wait_mode = prop_native_i32(node, "Attr_Task_Wait_Mode", 0);
    let wait_time = prop_native_f32(node, "Attr_Task_Wait_Time", 0.0);
    let expect_time = prop_native_f32(node, "Attr_Task_Expect_Time", 0.0);
    let kind = match class_name.as_str() {
        "ShowobjTask" => EftTaskKind::ShowObj,
        "HideobjTask" => EftTaskKind::HideObj,
        "PositionTask" => EftTaskKind::Position {
            target: prop_native_vec3_lowercase(node, "Attr_Task_Position", 0.0),
            end_velocity: prop_positive_flag(node, "Attr_Add_Vel")
                .then(|| prop_native_vec3_lowercase(node, "Attr_Add_Vel", 0.0)),
            modifiers: EftPositionModifiers {
                face_target: prop_positive_flag(node, "Attr_Task_Position_Face_Target"),
                fixed_rotation: prop_native_vec3_lowercase(
                    node,
                    "Attr_Task_Position_Rot_Fixed",
                    0.0,
                ),
                position_bias: prop_native_vec3_lowercase(node, "Attr_Task_Position_Pos_Bias", 0.0),
                rotation_bias: prop_native_vec3_lowercase(node, "Attr_Task_Position_Rot_Bias", 0.0),
            },
            rollback: prop_positive_flag(node, "Attr_Task_Position_Rollback"),
            time_bias: prop_native_f32(node, "Attr_Task_Position_Time_Bias", 0.0),
            interval: prop_native_f32(node, "Attr_Time_Interval", 0.0),
            interval2: prop_native_f32(node, "Attr_Time_Interval2", 0.0),
            is_absolute_target: prop_positive_flag(node, "Attr_Task_Position_Result"),
        },
        "RotateTask" => EftTaskKind::Rotate {
            angle: prop_native_vec3_lowercase(node, "Attr_Task_Rotate", 0.0),
            add_velocity: prop_positive_flag(node, "Attr_Add_Vel"),
            end_velocity: prop_native_vec3_lowercase(node, "Attr_Add_Vel", 0.0),
            locked_look_at: prop_positive_flag(node, "Attr_Task_Rotate_LockedLookAt"),
            rollback: prop_positive_flag(node, "Attr_Task_Rotate_Rollback"),
            time_bias: prop_native_f32(node, "Attr_Task_Rotate_Time_Bias", 0.0),
            interval: prop_native_f32(node, "Attr_Time_Interval", 0.0),
            interval2: prop_native_f32(node, "Attr_Time_Interval2", 0.0),
            is_absolute_target: prop_positive_flag(node, "Attr_Task_Rotate_Result"),
        },
        "ScaleTask" => EftTaskKind::Scale {
            scale: prop_native_vec3_lowercase(node, "Attr_Task_Scale", 0.0),
            rollback: prop_positive_flag(node, "Attr_Task_Scale_Rollback"),
            time_bias: prop_native_f32(node, "Attr_Task_Scale_Time_Bias", 0.0),
            interval: prop_native_f32(node, "Attr_Time_Interval", 0.0),
            interval2: prop_native_f32(node, "Attr_Time_Interval2", 0.0),
            is_absolute_target: prop_positive_flag(node, "Attr_Task_Scale_Result"),
        },
        "ChangeColorTask" => EftTaskKind::ChangeColor {
            end_rgba: prop_native_rgba_bytes(node, "Attr_Task_ChangeColor_End", 0),
            alpha_only: prop_positive_flag(node, "Attr_Task_ChangeColor_Alpha"),
            total: prop_positive_flag(node, "Attr_Task_ChangeColor_Total"),
            rollback: prop_positive_flag(node, "Attr_Task_ChangeColor_Rollback"),
            time_bias: prop_native_f32(node, "Attr_Task_ChangeColor_Time_Bias", 0.0),
            interval: prop_native_f32(node, "Attr_Time_Interval", 0.0),
            interval2: prop_native_f32(node, "Attr_Time_Interval2", 0.0),
        },
        "RevoluteTask" => EftTaskKind::Revolute {
            angle: prop_native_vec3_lowercase(node, "Attr_Task_Revolute_Angle", 0.0),
            camera_target: prop_positive_flag(node, "Attr_Task_Revolute_Camera_Target"),
            origin: prop_native_vec3_lowercase(node, "Attr_Task_Revolute_OriginPos", 0.0),
            center_velocity: prop_native_vec3_lowercase(node, "Attr_Task_Revolute_Center_Vel", 0.0),
            end_center_velocity: prop_native_vec3_lowercase(node, "Attr_Add_Vel", 0.0),
            animate_center: prop_positive_flag(node, "Attr_Add_Vel"),
            correct_result: prop_positive_flag(node, "Attr_Task_Revolute_Correct_Result"),
        },
        "StartCameraTask" => EftTaskKind::StartCamera,
        "StopCameraTask" => EftTaskKind::StopCamera,
        "PlaySound3DTask" => EftTaskKind::PlaySound3D {
            looping: prop_positive_flag(node, "Attr_Task_PlaySound3D_Loop"),
        },
        "PlayEffectTask" => EftTaskKind::PlayEffect {
            looping: prop_positive_flag(node, "Attr_Task_PlayEffect_Loop"),
        },
        "StopEffectTask" => EftTaskKind::StopEffect {
            smooth: prop_positive_flag(node, "Attr_Task_StopEffect_Smooth"),
        },
        "PauseEffectTask" => EftTaskKind::PauseEffect,
        "RewindEffectTask" => EftTaskKind::RewindEffect,
        "DecressTask" => {
            let decress = prop_positive_flag(node, "Attr_Task_Decress_Decress");
            EftTaskKind::Decress {
                decress,
                incress: decress && prop_positive_flag(node, "Attr_Task_Decress_Incress"),
                time: if decress {
                    prop_native_f32(node, "Attr_Task_Decress_Time", 1.0)
                } else {
                    0.0
                },
            }
        }
        "MessageTask" => EftTaskKind::Message {
            what: prop_str(node, "Attr_Task_Message_What"),
        },
        "WobbleTask" => EftTaskKind::Wobble {
            fps: match prop_native_f32(node, "Attr_Task_Wobble_Fps", 0.0) {
                fps if fps > 0.0 => fps,
                _ => 10.0,
            },
            range: prop_native_f32(node, "Attr_Task_Wobble_Range", 0.0),
        },
        "SlowMotionTask" => EftTaskKind::SlowMotion {
            scale_time: prop_native_f32(node, "Attr_Task_SlowMotion_ScaleTime", 0.0),
        },
        "TrackTask" => {
            let points: Vec<_> = node
                .children
                .iter()
                .filter(|c| {
                    c.name
                        .to_string()
                        .map(|n| n == "Attr_Task_Track_Position")
                        .unwrap_or(false)
                })
                .map(|c| prop_native_vec3_lowercase(c, "Attr_Task_Track_Position", 0.0))
                .collect();
            let track_type = prop_native_i32(node, "Attr_Task_Track_Type", 2);
            let sampled = prop_native_i32(node, "Attr_Task_Track_Sample", 1) > 0;
            let coefficient = prop_native_i32(node, "Attr_Task_Track_Sample_Coeff", 4);
            let sampled_points = match (sampled, track_type) {
                (true, 1) => sample_open_track(&points, coefficient),
                (true, 2) => sample_closed_track(&points, coefficient),
                _ => None,
            };
            EftTaskKind::Track {
                points,
                track_time: prop_native_f32(node, "Attr_Task_Track_Time", 5.0),
                looping: prop_positive_flag(node, "Attr_Task_Track_Loop"),
                result_relative: prop_positive_flag(node, "Attr_Task_Track_Result"),
                track_type,
                autoface: prop_positive_flag(node, "Attr_Task_Track_Autoface"),
                sampled,
                sampled_points,
                min_time: prop_native_f32(node, "Attr_Task_Track_Min_Time", 0.0),
            }
        }
        "RumpShahdowTask" => {
            let fps = prop_native_f32(node, "Attr_Task_RumpShadow_Fps", 24.0);
            let life = prop_native_f32(node, "Attr_Task_RumpShadow_Life", 0.5);
            EftTaskKind::RumpShadow {
                fps: if fps <= 0.0 { 24.0 } else { fps },
                life: if life < 0.0 { 0.5 } else { life },
                max_count: prop_native_i32(node, "Attr_Task_RumpShadow_MaxCount", 5).max(0)
                    as usize,
                check_change: prop_positive_flag(node, "Attr_Task_RumpShadow_CheckChange"),
            }
        }
        _ => EftTaskKind::Other(class_name),
    };
    EftTask {
        object_index,
        wait_mode,
        wait_time,
        expect_time,
        kind,
    }
}

impl EftFile {
    pub fn read(bytes: &[u8]) -> Result<Self> {
        let mut reader = Reader { bytes, offset: 0 };
        let header = [reader.u32()?, reader.u32()?];
        ensure!(
            header == [1, 1],
            "unsupported PAL4 effect header {header:?}"
        );
        let root = reader
            .node(0)
            .with_context(|| format!("effect tree at {:#x}", reader.offset))?;
        ensure!(
            reader.offset == bytes.len(),
            "trailing PAL4 effect bytes at {:#x}",
            reader.offset
        );
        Ok(Self { root })
    }

    /// Decodes the raw `Pal4Node` effect tree into a typed `EftEffect` with
    /// resolved `ObjectList`/`OxnList` bindings and parallel `TaskList`/`TaskParamList`.
    pub fn decode(&self) -> EftEffect {
        decode_effect_node(&self.root)
    }

    /// The HEF particle factory uses the standard particle properties but
    /// samples a model vertex with a separate per-axis position bias.
    pub fn decode_model_hook_particle(&self) -> Option<(EftParticle, [f32; 3])> {
        if !self.root.name.data().is_empty() || prop_native_i32(&self.root, "Hook_Tag", 0) != 0 {
            return None;
        }
        let EftObjectKind::Particle(mut spec) =
            decode_object_class(&self.root, "RtkPrtStdAtomicObject".into()).kind
        else {
            unreachable!();
        };
        // The HEF reader takes rotation, but not the EFT position or scale.
        spec.position = [0.0; 3];
        spec.scale = [1.0; 3];
        spec.render_before_clump = false;
        spec.alpha_blend = true;
        let bias = prop_native_vec3_lowercase(&self.root, "Attr_Prt_Pos_Bias", 0.0);
        Some((spec, bias))
    }

    /// Checks the native root requirements before admitting a named effect to playback.
    pub fn validate_playback_root(&self) -> Result<()> {
        validate_playback_node(&self.root)
    }
}

fn validate_playback_node(root: &Pal4Node) -> Result<()> {
    ensure!(
        root.name
            .data()
            .split(|&byte| byte == 0)
            .next()
            .is_some_and(|tag| tag.eq_ignore_ascii_case(b"Effect")),
        "expected Effect root, got {:?}",
        root.name
    );
    let list = root
        .get_child_by_name("OxnList")
        .context("missing OxnList in PAL4 effect")?;
    let mut labels = std::collections::HashSet::with_capacity(list.children.len());
    for object in &list.children {
        let label = property_cstr_bytes(object, "Attr_Label");
        ensure!(
            labels.insert(label),
            "duplicate PAL4 effect object label {:?}",
            String::from_utf8_lossy(label)
        );
    }
    Ok(())
}

fn decode_effect_node(root: &Pal4Node) -> EftEffect {
    let camera_start = prop_native_f32(root, "CameraStart", 1.0);
    let camera_start = if camera_start < 0.0 {
        0.0
    } else {
        camera_start
    };
    let distance_clip = prop_native_i32(root, "DistanceClip", 1) as f32;

    let oxn_objects = root
        .get_child_by_name("OxnList")
        .map(|list| list.children.as_slice())
        .unwrap_or_default();

    // ObjectId binds by exact Attr_Label, not OxnList position.
    let object_list = root.get_child_by_name("ObjectList");
    let objects: Vec<EftObject> = if let Some(obj_list) = object_list {
        obj_list
            .children
            .iter()
            .filter(|entry| entry.name == "Object")
            .map(|entry| {
                let obj_id = property_cstr_bytes(entry, "ObjectId");
                oxn_objects
                    .iter()
                    .find(|o| property_cstr_bytes(o, "Attr_Label") == obj_id)
                    .map(|o| decode_bound_oxn_object(o))
                    .unwrap_or_else(|| EftObject {
                        label: String::from_utf8_lossy(obj_id).into_owned(),
                        kind: EftObjectKind::MissingBinding,
                    })
            })
            .collect()
    } else {
        oxn_objects.iter().map(|o| decode_oxn_object(o)).collect()
    };

    let task_list = root.get_child_by_name("TaskList");
    let task_count = task_list.map_or(0, |list| {
        list.children
            .iter()
            .filter(|entry| entry.name == "TASK")
            .count()
    });
    let task_params = root
        .get_child_by_name("TaskParamList")
        .map_or(&[][..], |list| list.children.as_slice());
    let missing_authored_list = if object_list.is_none() || objects.is_empty() {
        Some("ObjectList")
    } else if task_count == 0 {
        Some("TaskList")
    } else {
        None
    };
    let mut tasks = Vec::new();
    if let Some(task_list) = task_list {
        let mut previous_timing = None;
        let task_entries = task_list
            .children
            .iter()
            .filter(|entry| entry.name == "TASK");
        for (t_node, p_node) in task_entries.zip(task_params) {
            let Ok(obj_idx) = usize::try_from(prop_native_i32(t_node, "TaskId", 0)) else {
                continue;
            };
            if obj_idx >= objects.len() {
                continue;
            }
            let mut task = decode_task(obj_idx, p_node);
            if object_list.is_some() && property_cstr_bytes(p_node, "Attr_Class_Name").is_empty() {
                task.kind = EftTaskKind::MissingClass;
            }
            if !task.is_dummy_bound(&objects) {
                if let Some(timing) = previous_timing
                    && prop_positive_flag(p_node, "Attr_Inherit_Pre_Task")
                    && matches!(
                        &task.kind,
                        EftTaskKind::ChangeColor { .. }
                            | EftTaskKind::Decress { .. }
                            | EftTaskKind::PlayEffect { .. }
                            | EftTaskKind::Revolute { .. }
                            | EftTaskKind::Rotate { .. }
                            | EftTaskKind::Scale { .. }
                            | EftTaskKind::Track { .. }
                            | EftTaskKind::Position { .. }
                            | EftTaskKind::Wobble { .. }
                    )
                {
                    (task.wait_mode, task.wait_time, task.expect_time) = timing;
                }
                previous_timing = Some((task.wait_mode, task.wait_time, task.expect_time));
            }
            tasks.push(task);
        }
    }

    let targets = root
        .get_child_by_name("TargetList")
        .map(|list| {
            list.children
                .iter()
                .map(|n| EftTarget {
                    name: target_key(n, "TargetName"),
                    position: [
                        prop_native_f32(n, "TargetPosX", 0.0),
                        prop_native_f32(n, "TargetPosY", 0.0),
                        prop_native_f32(n, "TargetPosZ", 0.0),
                    ],
                })
                .collect()
        })
        .unwrap_or_default();

    EftEffect {
        camera_start,
        distance_clip,
        objects,
        tasks,
        targets,
        missing_authored_list,
        missing_task_parameters: task_count.saturating_sub(task_params.len()),
    }
}

impl EftEffect {
    /// Estimates nominal task boundaries without frame quantization or
    /// class-specific completion. Mode 1 follows the previous admitted task
    /// in list order, skipping dummy bindings; runtime playback must wait for
    /// actual completion and apply the native strict predecessor-relative boundary.
    pub fn scheduled_tasks(&self) -> Vec<ScheduledEftTask<'_>> {
        let mut previous_end = 0.0_f32;
        let mut result = Vec::with_capacity(self.tasks.len());
        for task in self
            .tasks
            .iter()
            .filter(|task| !task.is_dummy_bound(&self.objects))
        {
            let start = if task.wait_mode == 1 {
                previous_end + task.wait_time
            } else if task.wait_mode == 3 {
                0.0
            } else {
                task.wait_time
            };
            let dur = if task.expect_time > 0.0 {
                task.expect_time
            } else {
                0.0
            };
            let end = start + dur;
            previous_end = end;
            result.push(ScheduledEftTask {
                start_time: start,
                end_time: end,
                task,
            });
        }
        result
    }

    /// Finite visual duration of the effect (clamped to `[0.5, 12.0]` seconds).
    pub fn total_duration(&self) -> f32 {
        let max_t = self
            .scheduled_tasks()
            .into_iter()
            .map(|s| {
                let mut end = s.end_time.max(s.start_time + 0.35);
                if matches!(s.task.kind, EftTaskKind::PlayEffect { .. })
                    && s.task.expect_time <= 0.0
                {
                    if let Some(EftObjectKind::SubEffect(sub)) =
                        self.objects.get(s.task.object_index).map(|o| &o.kind)
                    {
                        if let Some(ref child) = sub.effect {
                            end = end.max(s.start_time + child.total_duration());
                        }
                    }
                }
                end
            })
            .fold(0.0_f32, f32::max);
        max_t.clamp(0.5, 12.0)
    }

    pub fn has_camera(&self) -> bool {
        self.objects.iter().any(|o| match &o.kind {
            EftObjectKind::Camera(_) => true,
            EftObjectKind::SubEffect(sub) => sub.effect.as_deref().is_some_and(Self::has_camera),
            _ => false,
        })
    }
}

struct Reader<'a> {
    bytes: &'a [u8],
    offset: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, length: usize) -> Result<&'a [u8]> {
        let end = self
            .offset
            .checked_add(length)
            .context("effect offset overflow")?;
        let bytes = self
            .bytes
            .get(self.offset..end)
            .with_context(|| format!("truncated PAL4 effect at {:#x}", self.offset))?;
        self.offset = end;
        Ok(bytes)
    }

    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }

    fn count(&mut self, minimum_size: usize) -> Result<u32> {
        let count = self.u32()?;
        ensure!(
            count as usize <= (self.bytes.len() - self.offset) / minimum_size,
            "impossible PAL4 effect count {count} at {:#x}",
            self.offset - 4
        );
        Ok(count)
    }

    fn string(&mut self) -> Result<SizedString> {
        let length = self.u32()? as usize;
        Ok(SizedString::from_bytes(self.take(length)?.to_vec()))
    }

    fn node(&mut self, depth: usize) -> Result<Pal4Node> {
        ensure!(
            depth < 64,
            "PAL4 effect tree too deep at {:#x}",
            self.offset
        );
        let name = self.string()?;
        let property_count = self.count(12)?;
        let mut properties = Vec::new();
        for _ in 0..property_count {
            let tag = self.u32()?;
            let name = self.string()?;
            properties.push(match tag {
                1 => Pal4NodeProperty::Int(Pal4NodePropertyValue {
                    name,
                    value: self.u32()? as i32,
                }),
                2 => Pal4NodeProperty::Float(Pal4NodePropertyValue {
                    name,
                    value: f32::from_bits(self.u32()?),
                }),
                3 => Pal4NodeProperty::String(Pal4NodePropertyValue {
                    name,
                    value: self.string()?,
                }),
                _ => bail!(
                    "unsupported PAL4 effect property tag {tag} at {:#x}",
                    self.offset
                ),
            });
        }
        let children_count = self.count(12)?;
        let mut children = Vec::new();
        for _ in 0..children_count {
            children.push(Box::new(self.node(depth + 1)?));
        }
        Ok(Pal4Node {
            name,
            property_count,
            properties,
            children_count,
            children,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Cursor, Write};

    use binrw::BinWrite;

    use super::*;

    fn node(name: &str, properties: Vec<Pal4NodeProperty>, children: Vec<Pal4Node>) -> Pal4Node {
        Pal4Node {
            name: name.into(),
            property_count: properties.len() as u32,
            properties,
            children_count: children.len() as u32,
            children: children.into_iter().map(Box::new).collect(),
        }
    }

    fn integer(name: &str, value: i32) -> Pal4NodeProperty {
        Pal4NodeProperty::Int(Pal4NodePropertyValue {
            name: name.into(),
            value,
        })
    }

    #[test]
    fn camera_probability_defaults_to_certain_and_floors_negative_values() {
        for (properties, expected) in [
            (vec![], 1.0),
            (vec![integer("CameraStart", -3)], 0.0),
            (vec![integer("CameraStart", 0)], 0.0),
            (vec![integer("CameraStart", 2)], 2.0),
            (vec![float_prop("CameraStart", 0.5)], 0.5),
        ] {
            let effect = node("Effect", properties, vec![]);
            assert_eq!(decode_effect_node(&effect).camera_start, expected);
        }
    }

    #[test]
    fn effect_target_reads_mixed_coordinates_with_exact_axis_keys() {
        let effect = node(
            "Effect",
            vec![],
            vec![node(
                "TargetList",
                vec![],
                vec![node(
                    "Target",
                    vec![
                        integer("TargetPosX", -3),
                        float_prop("TargetPosY", 0.5),
                        integer("TargetPosz", 42),
                    ],
                    vec![],
                )],
            )],
        );
        assert_eq!(
            decode_effect_node(&effect).targets[0].position,
            [-3.0, 0.5, 0.0]
        );
    }

    #[test]
    fn eft_target_inspection_decodes_gbk_without_changing_key_bytes() {
        let target = EftTarget {
            name: b"\xc4\xe3".to_vec(),
            position: [0.0; 3],
        };
        let json = serde_json::to_value(&target).unwrap();
        assert_eq!(json["name"], "\u{4f60}");
        assert_eq!(target.name, b"\xc4\xe3");
    }

    #[test]
    fn eft_target_keys_preserve_native_bytes_and_convert_numeric_properties() {
        let string_key = |name: &str, bytes: &[u8]| {
            Pal4NodeProperty::String(Pal4NodePropertyValue {
                name: name.into(),
                value: SizedString::from_bytes(bytes.to_vec()),
            })
        };
        let root = node(
            "Effect",
            vec![],
            vec![node(
                "TargetList",
                vec![],
                vec![
                    node("Target", vec![string_key("TargetName", b"\x81\0x")], vec![]),
                    node("Target", vec![string_key("TargetName", b"\x82")], vec![]),
                    node("Target", vec![integer("TargetName", -42)], vec![]),
                    node("Target", vec![float_prop("TargetName", 0.0078125)], vec![]),
                    node("Target", vec![float_prop("TargetName", -0.0)], vec![]),
                    node(
                        "Target",
                        vec![float_prop("TargetName", 1.375_463_1e17)],
                        vec![],
                    ),
                ],
            )],
        );
        let effect = decode_effect_node(&root);
        let keys: Vec<_> = effect
            .targets
            .iter()
            .map(|target| target.name.as_slice())
            .collect();
        assert_eq!(
            keys,
            [
                b"\x81".as_slice(),
                b"\x82",
                b"-42",
                b"0.007813",
                b"0.000000",
                b"137546310474530820.000000",
            ]
        );
        let camera = node(
            "CameraObject",
            vec![string_key("Attr_Camera_Target_Name", b"\x81\0y")],
            vec![],
        );
        let EftObjectKind::Camera(camera) = decode_oxn_object(&camera).kind else {
            panic!("expected CameraObject");
        };
        assert_eq!(camera.target_name, effect.targets[0].name);
        let thunder = node(
            "ThunderObject",
            vec![float_prop("Attr_Thunder_Target_Name", 0.0078125)],
            vec![],
        );
        let EftObjectKind::Thunder(thunder) = decode_oxn_object(&thunder).kind else {
            panic!("expected ThunderObject");
        };
        assert_eq!(thunder.target_name, effect.targets[3].name);
    }

    fn encode(nodes: &[Pal4Node]) -> Vec<u8> {
        fn write_node(node: &Pal4Node, writer: &mut Cursor<Vec<u8>>) {
            node.name.write(writer).unwrap();
            writer
                .write_all(&node.property_count.to_le_bytes())
                .unwrap();
            for property in &node.properties {
                let tag: u32 = match property {
                    Pal4NodeProperty::Int(_) => 1,
                    Pal4NodeProperty::Float(_) => 2,
                    Pal4NodeProperty::String(_) => 3,
                };
                writer.write_all(&tag.to_le_bytes()).unwrap();
                match property {
                    Pal4NodeProperty::Int(value) => value.write(writer).unwrap(),
                    Pal4NodeProperty::Float(value) => value.write(writer).unwrap(),
                    Pal4NodeProperty::String(value) => value.write(writer).unwrap(),
                }
            }
            writer
                .write_all(&node.children_count.to_le_bytes())
                .unwrap();
            for child in &node.children {
                write_node(child, writer);
            }
        }
        let mut writer = Cursor::new(Vec::new());
        writer.write_all(&1u32.to_le_bytes()).unwrap();
        writer.write_all(&1u32.to_le_bytes()).unwrap();
        for node in nodes {
            write_node(node, &mut writer);
        }
        writer.into_inner()
    }

    #[test]
    fn billboard_decodes_stock_gbk_and_utf8_resource_paths() {
        let expected = "HY\\smoke2 拷贝.png";
        for bytes in [
            b"HY\\smoke2 \xbf\xbd\xb1\xb4.png".as_slice(),
            expected.as_bytes(),
        ] {
            let billboard = node(
                "BillBordObject",
                vec![Pal4NodeProperty::String(Pal4NodePropertyValue {
                    name: "Attr_BillBord_Texture".into(),
                    value: SizedString::from_bytes(bytes.to_vec()),
                })],
                vec![],
            );
            let EftObjectKind::Billboard(billboard) = decode_oxn_object(&billboard).kind else {
                panic!("expected a BillBordObject");
            };
            assert_eq!(billboard.texture, expected);
        }
    }

    #[test]
    fn effect_trees_preserve_nested_effects_duplicate_records_and_encoded_strings() {
        let text = SizedString::from_bytes(vec![0xd6, 0xd0, 0xce, 0xc4]);
        let encoded = encode(&[node(
            "Effect",
            vec![
                integer("Count", -1),
                Pal4NodeProperty::Float(Pal4NodePropertyValue {
                    name: "Duration".into(),
                    value: 1.25,
                }),
                Pal4NodeProperty::String(Pal4NodePropertyValue {
                    name: "Texture".into(),
                    value: text.clone(),
                }),
                integer("Count", 7),
            ],
            vec![
                node(
                    "TaskList",
                    vec![],
                    vec![
                        node("TASK", vec![integer("TaskId", 1)], vec![]),
                        node("TASK", vec![integer("TaskId", 0)], vec![]),
                        node("TASK", vec![integer("TaskId", 1)], vec![]),
                    ],
                ),
                node("Effect", vec![], vec![]),
            ],
        )]);
        let parsed = EftFile::read(&encoded).unwrap();
        let effect = &parsed.root;
        assert_eq!(effect.children[1].name, "Effect");
        assert_eq!(effect.properties[0].i32(), Some(-1));
        assert_eq!(effect.properties[1].f32(), Some(1.25));
        assert_eq!(effect.properties[3].i32(), Some(7));
        let Pal4NodeProperty::String(property) = &effect.properties[2] else {
            panic!("expected encoded string");
        };
        assert_eq!(property.value.data(), text.data());
        let tasks = &effect.get_child_by_name("TaskList").unwrap().children;
        assert_eq!(
            tasks
                .iter()
                .map(|task| task.get_property_by_name("TaskId").unwrap().i32().unwrap())
                .collect::<Vec<_>>(),
            [1, 0, 1]
        );
        assert_eq!(encode(std::slice::from_ref(&parsed.root)), encoded);
    }

    #[test]
    fn decode_follows_embedded_effect_objects_and_nested_cameras() {
        let camera_effect = node(
            "eFfEcT",
            vec![],
            vec![node(
                "OxnList",
                vec![],
                vec![node("CameraObject", vec![], vec![])],
            )],
        );
        let inner_effect = node(
            "Effect",
            vec![],
            vec![node(
                "OxnList",
                vec![],
                vec![node("EffectObject", vec![], vec![camera_effect])],
            )],
        );
        let bytes = encode(&[node(
            "Effect",
            vec![],
            vec![node(
                "OxnList",
                vec![],
                vec![
                    node(
                        "EffectObject",
                        vec![
                            integer("Attr_EffectObject_Position_x", 3),
                            float_prop("Attr_EffectObject_Position_y", -1.25),
                            float_prop("Attr_EffectObject_Position_Z", 99.0),
                            integer("Attr_EffectObject_Scale_y", 2),
                            float_prop("Attr_EffectObject_Scale_z", 0.25),
                            integer("Attr_EffectObject_Rotate_x", -30),
                            float_prop("Attr_EffectObject_Rotate_y", 5.5),
                        ],
                        vec![inner_effect, node("Effect", vec![], vec![])],
                    ),
                    node("EffectObject", vec![], vec![]),
                    node(
                        "EffectObject",
                        vec![],
                        vec![
                            node("Unexpected", vec![], vec![]),
                            node("Effect", vec![], vec![]),
                        ],
                    ),
                    node("EffectObject", vec![], vec![node("Effect", vec![], vec![])]),
                ],
            )],
        )]);
        let decoded = EftFile::read(&bytes).unwrap().decode();
        assert!(decoded.has_camera());
        let EftObjectKind::SubEffect(outer) = &decoded.objects[0].kind else {
            panic!("expected embedded effect");
        };
        assert_eq!(outer.position, [3.0, -1.25, 0.0]);
        assert_eq!(outer.scale, [1.0, 2.0, 0.25]);
        assert_eq!(outer.rotate, [-30.0, 5.5, 0.0]);
        let child = outer.effect.as_ref().unwrap();
        let EftObjectKind::SubEffect(inner) = &child.objects[0].kind else {
            panic!("expected second-level embedded effect");
        };
        assert!(matches!(
            inner.effect.as_ref().unwrap().objects[0].kind,
            EftObjectKind::Camera(_)
        ));
        let EftObjectKind::SubEffect(empty) = &decoded.objects[1].kind else {
            panic!("expected empty effect object");
        };
        assert!(empty.effect.is_none());
        let EftObjectKind::SubEffect(wrong_first_child) = &decoded.objects[2].kind else {
            panic!("expected effect object with invalid first child");
        };
        assert!(wrong_first_child.effect.is_none());
        let EftObjectKind::SubEffect(no_object_definitions) = &decoded.objects[3].kind else {
            panic!("expected effect object without definitions");
        };
        assert!(no_object_definitions.effect.is_none());
    }

    #[test]
    fn camera_reads_native_geometry_and_target_mode() {
        for (properties, position, look_at, angles, target_mode) in [
            (vec![], [0.0; 3], [0.0; 3], [0.0; 3], 0),
            (
                vec![
                    integer("Attr_Camera_Position_X", 3),
                    float_prop("Attr_Camera_Position_Y", -1.25),
                    float_prop("Attr_Camera_Position_z", 99.0),
                    integer("Attr_Camera_LookAt_y", 2),
                    float_prop("Attr_Camera_LookAt_z", 0.25),
                    float_prop("Attr_Camera_LookAt_X", 99.0),
                    integer("Attr_Camera_Pitch", -30),
                    float_prop("Attr_Camera_Yaw", 5.5),
                    integer("Attr_Camera_Roll", 14),
                    float_prop("Attr_Camera_Target_Mode", 1.9),
                ],
                [3.0, -1.25, 0.0],
                [0.0, 2.0, 0.25],
                [-30.0, 5.5, 14.0],
                1,
            ),
            (
                vec![integer("Attr_Camera_Target_Mode", -3)],
                [0.0; 3],
                [0.0; 3],
                [0.0; 3],
                0,
            ),
        ] {
            let EftObjectKind::Camera(spec) =
                decode_oxn_object(&node("CameraObject", properties, vec![])).kind
            else {
                panic!("expected a CameraObject");
            };
            assert_eq!(spec.position, position);
            assert_eq!(spec.look_at, look_at);
            assert_eq!([spec.pitch, spec.yaw, spec.roll], angles);
            assert_eq!(spec.target_mode, target_mode);
        }
    }

    #[test]
    fn decode_effect_distance_clip_defaults_on_and_reads_integer_flags() {
        for (properties, expected) in [
            (vec![], 1.0),
            (vec![integer("DistanceClip", 0)], 0.0),
            (vec![integer("DistanceClip", 1)], 1.0),
            (vec![integer("DistanceClip", -1)], -1.0),
        ] {
            assert_eq!(
                decode_effect_node(&node("Effect", properties, vec![])).distance_clip,
                expected
            );
        }
    }

    #[test]
    fn decode_thunder_fps_defaults_to_zero_and_keeps_subunit_rates() {
        for (authored, expected) in [(None, 0.0), (Some(0.5), 0.5)] {
            let properties = authored
                .map(|value| {
                    Pal4NodeProperty::Float(Pal4NodePropertyValue {
                        name: "Attr_Thunder_Fps".into(),
                        value,
                    })
                })
                .into_iter()
                .collect();
            let EftObjectKind::Thunder(thunder) =
                decode_oxn_object(&node("ThunderObject", properties, vec![])).kind
            else {
                panic!("expected a Thunder object");
            };
            assert_eq!(thunder.fps, expected);
        }
    }

    #[test]
    fn decode_thunder_uses_native_color_bytes_and_blend_gate() {
        for (properties, rgba, additive) in [
            (vec![], [255, 255, 255, 180], false),
            (
                vec![
                    integer("Attr_Thunder_Color_Red", -1),
                    integer("Attr_Thunder_Color_Green", 257),
                    integer("Attr_Thunder_Color_Blue", 384),
                    float_prop("Attr_Thunder_Color_Alpha", 511.5),
                    integer("Attr_Thunder_AlphaBlend", -1),
                ],
                [255, 1, 128, 255],
                false,
            ),
            (
                vec![float_prop("Attr_Thunder_AlphaBlend", 0.9)],
                [255, 255, 255, 180],
                false,
            ),
            (
                vec![float_prop("Attr_Thunder_AlphaBlend", 1.9)],
                [255, 255, 255, 180],
                true,
            ),
        ] {
            let EftObjectKind::Thunder(thunder) =
                decode_oxn_object(&node("ThunderObject", properties, vec![])).kind
            else {
                panic!("expected a Thunder object");
            };
            assert_eq!(thunder.color_rgba, rgba);
            assert_eq!(thunder.alpha_blend, additive);
        }
    }

    #[test]
    fn decode_thunder_keeps_reversed_ranges_and_positive_gradual_flags() {
        let mut properties = vec![
            integer("Attr_Thunder_Lock_Target", -1),
            integer("Attr_Thunder_Local_Model", 1),
            integer("Attr_Thunder_Size_Gradual", 1),
            integer("Attr_Thunder_Range_Gradual", 2),
        ];
        properties.extend(
            [
                ("Attr_Thunder_MinRange", 0.03),
                ("Attr_Thunder_MaxRange", 0.01),
                ("Attr_Thunder_Range", 0.9),
                ("Attr_Thunder_Section_Min_Height", 0.1),
                ("Attr_Thunder_Section_Max_Height", 0.2),
            ]
            .map(|(name, value)| {
                Pal4NodeProperty::Float(Pal4NodePropertyValue {
                    name: name.into(),
                    value,
                })
            }),
        );
        let EftObjectKind::Thunder(thunder) =
            decode_oxn_object(&node("ThunderObject", properties, vec![])).kind
        else {
            panic!("expected a Thunder object");
        };
        assert_eq!([thunder.min_range, thunder.max_range], [0.03, 0.01]);
        assert_eq!(
            [thunder.section_min_height, thunder.section_max_height],
            [0.1, 0.2]
        );
        assert!(
            thunder.local_model
                && thunder.size_gradual
                && thunder.range_gradual
                && !thunder.lock_target
        );
        assert_eq!(thunder.target, [0.0; 3]);
    }

    #[test]
    fn decode_particle_density_keeps_native_defaults_and_signed_authored_counts() {
        for (properties, expected) in [
            (vec![], (100, 0, 0)),
            (
                vec![
                    integer("Attr_Prt_MaxPrt", 600),
                    integer("Attr_Prt_PrtEmit", 80),
                    integer("Attr_Prt_PrtEmit_Bias", -10),
                ],
                (600, 80, -10),
            ),
            (
                vec![
                    integer("Attr_Prt_MaxPrt", -1),
                    integer("Attr_Prt_PrtEmit", -3),
                ],
                (-1, -3, 0),
            ),
        ] {
            let EftObjectKind::Particle(p) =
                decode_oxn_object(&node("RtkPrtStdAtomicObject", properties, vec![])).kind
            else {
                panic!("expected particle");
            };
            assert_eq!((p.max_prt, p.prt_emit, p.prt_emit_bias), expected);
        }
    }

    #[test]
    fn decode_particle_color_biases_and_rotation_preserves_native_channels() {
        let properties = vec![
            float_prop("Attr_Prt_StartColBias_Red", -1.75),
            float_prop("Attr_Prt_EndColBias_Alpha", 257.5),
            integer("Attr_Prt_2DRotate", -3),
            float_prop("Attr_Prt_2DRotateGradual", 1.75),
            integer("Attr_Prt_Start2DRotate", 2),
            float_prop("Attr_Prt_Start2DRotateBias", -0.25),
            float_prop("Attr_Prt_End2DRotate", 2.75),
            integer("Attr_Prt_End2DRotateBias", -1),
        ];
        let EftObjectKind::Particle(p) =
            decode_oxn_object(&node("RtkPrtStdAtomicObject", properties, vec![])).kind
        else {
            panic!("expected particle")
        };
        assert_eq!(p.start_color_bias, [255, 0, 0, 0]);
        assert_eq!(p.end_color_bias, [0, 0, 0, 1]);
        assert!(p.rot2d_gradual);
        assert_eq!(p.rot2d, -3.0);
        assert_eq!(p.start_rot2d, 2.0);
        assert_eq!(p.start_rot2d_bias, -0.25);
        assert_eq!(p.end_rot2d, 2.75);
        assert_eq!(p.end_rot2d_bias, -1.0);
        let EftObjectKind::Particle(p) =
            decode_oxn_object(&node("RtkPrtStdAtomicObject", vec![], vec![])).kind
        else {
            panic!("expected particle")
        };
        assert!(!p.rot2d_gradual);
        assert_eq!(p.rot2d, 0.);
        assert_eq!(p.start_color_bias, [0; 4]);
    }

    #[test]
    fn decode_particle_rotation_reads_ramp_even_when_gradual_is_off() {
        let properties = vec![
            float_prop("Attr_Prt_2DRotateGradual", 0.75),
            integer("Attr_Prt_End2DRotate", -4),
        ];
        let EftObjectKind::Particle(p) =
            decode_oxn_object(&node("RtkPrtStdAtomicObject", properties, vec![])).kind
        else {
            panic!("expected particle");
        };
        assert!(!p.rot2d_gradual);
        assert_eq!(p.end_rot2d, -4.0);
    }

    #[test]
    fn decode_particle_size_biases_preserves_independent_signed_channels() {
        let properties = [
            ("Attr_Prt_StartSizeBias_x", 0.3),
            ("Attr_Prt_StartSizeBias_y", -0.7),
            ("Attr_Prt_EndSizeBias_x", 0.5),
            ("Attr_Prt_EndSizeBias_y", -0.9),
        ]
        .into_iter()
        .map(|(name, value)| {
            Pal4NodeProperty::Float(Pal4NodePropertyValue {
                name: name.into(),
                value,
            })
        })
        .collect();
        let EftObjectKind::Particle(particle) =
            decode_oxn_object(&node("RtkPrtStdAtomicObject", properties, vec![])).kind
        else {
            panic!("expected particle");
        };
        assert_eq!(particle.start_size_bias, [0.3, -0.7]);
        assert_eq!(particle.end_size_bias, [0.5, -0.9]);
        let EftObjectKind::Particle(defaults) =
            decode_oxn_object(&node("RtkPrtStdAtomicObject", vec![], vec![])).kind
        else {
            panic!("expected particle");
        };
        assert_eq!(defaults.start_size_bias, [0.; 2]);
        assert_eq!(defaults.end_size_bias, [0.; 2]);
    }

    #[test]
    fn decode_particle_spawn_shape_uses_gbk_names_and_preserves_signed_dimensions() {
        for (encoded, expected) in [
            (&b"\xb3\xa4\xb7\xbd\xcc\xe5"[..], EftEmitterShape::Cuboid),
            (&b"\xd4\xb2\xd6\xf9\xcc\xe5"[..], EftEmitterShape::Cylinder),
            (&b"\xd4\xb2\xc7\xf2\xcc\xe5"[..], EftEmitterShape::Sphere),
            (&b"unknown"[..], EftEmitterShape::Cuboid),
        ] {
            let properties = vec![
                Pal4NodeProperty::String(Pal4NodePropertyValue {
                    name: "Attr_Prt_EmitterType".into(),
                    value: SizedString::from_bytes(encoded.to_vec()),
                }),
                integer("Attr_Prt_Size_x", -20),
                integer("Attr_Prt_Size_Y", 99),
                float_prop("Attr_Prt_Size_z", 60.5),
            ];
            let EftObjectKind::Particle(particle) =
                decode_oxn_object(&node("RtkPrtStdAtomicObject", properties, vec![])).kind
            else {
                panic!("expected particle");
            };
            assert_eq!(particle.emitter_shape, expected);
            assert_eq!(particle.emitter_size, [-20.0, 0.0, 60.5]);
        }
        let EftObjectKind::Particle(defaults) =
            decode_oxn_object(&node("RtkPrtStdAtomicObject", vec![], vec![])).kind
        else {
            panic!("expected particle");
        };
        assert_eq!(defaults.emitter_shape, EftEmitterShape::Cuboid);
        assert_eq!(defaults.emitter_size, [0.; 3]);
    }

    #[test]
    fn decode_particle_frame_reads_mixed_values_with_independent_axis_defaults() {
        let properties = vec![
            integer("Attr_Prt_Atomic_Position_x", 4),
            float_prop("Attr_Prt_Atomic_Position_y", 3.5),
            integer("Attr_Prt_Atomic_Position_Z", 99),
            integer("Attr_Prt_Atomic_Rotate_x", -3),
            float_prop("Attr_Prt_Atomic_Rotate_y", 0.5),
            integer("Attr_Prt_Atomic_Scale_y", 0),
            float_prop("Attr_Prt_Atomic_Scale_z", -0.25),
        ];
        let EftObjectKind::Particle(particle) =
            decode_oxn_object(&node("RtkPrtStdAtomicObject", properties, vec![])).kind
        else {
            panic!("expected particle");
        };
        assert_eq!(particle.position, [4.0, 3.5, 0.0]);
        assert_eq!(particle.rotate, [-3.0, 0.5, 0.0]);
        assert_eq!(particle.scale, [1.0, 0.0, -0.25]);
    }

    #[test]
    fn decode_particle_velocity_preserves_bias_channels_and_zero_direction_default() {
        let EftObjectKind::Particle(defaults) =
            decode_oxn_object(&node("RtkPrtStdAtomicObject", vec![], vec![])).kind
        else {
            panic!("expected particle");
        };
        assert_eq!(defaults.init_dir, [0.0; 3]);
        assert_eq!(defaults.init_dir_bias, [0.0; 3]);
        assert_eq!(defaults.init_vel_bias, 0.0);
        let properties = vec![
            integer("Attr_Prt_InitVel", -10),
            float_prop("Attr_Prt_initVel_Bias", 1.5),
            integer("Attr_Prt_InitDir_x", 3),
            float_prop("Attr_Prt_InitDir_y", -4.25),
            integer("Attr_Prt_InitDir_Z", 50),
            float_prop("Attr_Prt_InitDir_Bias_x", 0.25),
            integer("Attr_Prt_InitDir_Bias_y", -1),
            integer("Attr_Prt_InitDir_Bias_z", 2),
        ];
        let EftObjectKind::Particle(particle) =
            decode_oxn_object(&node("RtkPrtStdAtomicObject", properties, vec![])).kind
        else {
            panic!("expected particle");
        };
        assert_eq!(particle.init_vel, -10.0);
        assert_eq!(particle.init_vel_bias, 1.5);
        assert_eq!(particle.init_dir, [3.0, -4.25, 0.0]);
        assert_eq!(particle.init_dir_bias, [0.25, -1.0, 2.0]);
    }

    #[test]
    fn decode_particle_size_channels_and_gradual_flag_follow_native_defaults() {
        let EftObjectKind::Particle(defaults) =
            decode_oxn_object(&node("RtkPrtStdAtomicObject", vec![], vec![])).kind
        else {
            panic!("expected particle");
        };
        assert_eq!(defaults.size, [4.0; 2]);
        assert!(defaults.size_gradual);
        assert_eq!(defaults.start_size, [0.0; 2]);
        assert_eq!(defaults.end_size, [0.0; 2]);
        for (flag, enabled) in [(0.75, false), (1.75, true)] {
            let properties = vec![
                integer("Attr_PrtSize_x", 2),
                float_prop("Attr_PrtSize_y", 100.5),
                float_prop("Attr_Prt_SizeGradual", flag),
                integer("Attr_Prt_StartSize_x", -2),
                integer("Attr_Prt_StartSizeBias_x", -1),
                float_prop("Attr_Prt_EndSize_x", 5.25),
                integer("Attr_Prt_EndSize_y", 200),
                float_prop("Attr_Prt_EndSizeBias_x", -0.5),
                integer("Attr_Prt_EndSizeBias_y", 2),
            ];
            let EftObjectKind::Particle(particle) =
                decode_oxn_object(&node("RtkPrtStdAtomicObject", properties, vec![])).kind
            else {
                panic!("expected particle");
            };
            assert_eq!(particle.size_gradual, enabled);
            assert_eq!(particle.size, [2.0, 100.5]);
            assert_eq!(particle.start_size, [-2.0, 0.0]);
            assert_eq!(particle.start_size_bias, [-1.0, 0.0]);
            assert_eq!(particle.end_size, [5.25, 200.0]);
            assert_eq!(particle.end_size_bias, [-0.5, 2.0]);
        }
    }

    #[test]
    fn decode_particle_emission_gap_preserves_native_zero_default_and_authored_bounds() {
        for gap in [None, Some(-1.0), Some(0.0), Some(0.0078125), Some(4.0)] {
            let properties = gap
                .map(|value| {
                    vec![Pal4NodeProperty::Float(Pal4NodePropertyValue {
                        name: "Attr_Prt_EmitGap".into(),
                        value,
                    })]
                })
                .unwrap_or_default();
            let EftObjectKind::Particle(particle) =
                decode_oxn_object(&node("RtkPrtStdAtomicObject", properties, vec![])).kind
            else {
                panic!("expected particle");
            };
            assert_eq!(particle.emit_gap, gap.unwrap_or(0.0));
        }
    }

    #[test]
    fn particle_emission_reads_mixed_count_and_interval_types() {
        let EftObjectKind::Particle(spec) = decode_oxn_object(&node(
            "RtkPrtStdAtomicObject",
            vec![
                float_prop("Attr_Prt_MaxPrt", 32.75),
                float_prop("Attr_Prt_PrtEmit", -3.75),
                float_prop("Attr_Prt_PrtEmit_Bias", 5.9),
                integer("Attr_Prt_EmitGap", -2),
                integer("Attr_Prt_EmitGap_Bias", 1),
            ],
            vec![],
        ))
        .kind
        else {
            panic!("expected particle");
        };
        assert_eq!(
            [spec.max_prt, spec.prt_emit, spec.prt_emit_bias],
            [32, -3, 5]
        );
        assert_eq!([spec.emit_gap, spec.emit_gap_bias], [-2.0, 1.0]);
    }

    #[test]
    fn decode_particle_force_and_gravitate_read_signed_mixed_numbers() {
        let EftObjectKind::Particle(particle) = decode_oxn_object(&node(
            "RtkPrtStdAtomicObject",
            vec![
                integer("Attr_Prt_Gravitate", -12),
                integer("Attr_Prt_Gravitate_Pos_x", 4),
                float_prop("Attr_Prt_Gravitate_Pos_y", 3.5),
                float_prop("Attr_Prt_Gravitate_Pos_Z", 50.0),
                integer("Attr_Prt_Force_x", -8),
                integer("Attr_Prt_Force_y", 25),
                float_prop("Attr_Prt_Force_Z", 50.0),
            ],
            vec![],
        ))
        .kind
        else {
            panic!("expected particle");
        };
        assert_eq!(particle.gravitate, -12.0);
        assert_eq!(particle.gravitate_pos, [4.0, 3.5, 0.0]);
        assert_eq!(particle.force, [-8.0, 25.0, 0.0]);
    }

    #[test]
    fn decode_particle_blend_and_inherit_frame_require_positive_converted_integers() {
        let blend = "Attr_Prt_AlphaBlend_off";
        let inherit = "Attr_prt_Inherit_Frame";
        for (properties, positive) in [
            (vec![], false),
            (vec![integer(blend, -2), integer(inherit, -2)], false),
            (
                vec![float_prop(blend, 0.75), float_prop(inherit, 0.75)],
                false,
            ),
            (
                vec![float_prop(blend, 1.75), float_prop(inherit, 1.75)],
                true,
            ),
            (vec![integer(blend, 1), integer(inherit, 1)], true),
        ] {
            let EftObjectKind::Particle(particle) =
                decode_oxn_object(&node("RtkPrtStdAtomicObject", properties, vec![])).kind
            else {
                panic!("expected particle");
            };
            assert_eq!(particle.inherit_frame, positive);
            assert_eq!(particle.additive, !positive);
        }
    }

    #[test]
    fn decode_particle_lifetime_preserves_native_zero_default_and_authored_bounds() {
        for (properties, expected) in [
            (vec![], [0.0, 0.0]),
            (
                vec![
                    integer("Attr_Prt_PrtLife", -1),
                    float_prop("Attr_Prt_PrtLife_Bias", 0.125),
                ],
                [-1.0, 0.125],
            ),
            (vec![float_prop("Attr_Prt_PrtLife", 0.0)], [0.0, 0.0]),
            (
                vec![float_prop("Attr_Prt_PrtLife", 0.03125)],
                [0.03125, 0.0],
            ),
            (
                vec![
                    integer("Attr_Prt_PrtLife", 8),
                    integer("Attr_Prt_PrtLife_Bias", -2),
                ],
                [8.0, -2.0],
            ),
        ] {
            let EftObjectKind::Particle(particle) =
                decode_oxn_object(&node("RtkPrtStdAtomicObject", properties, vec![])).kind
            else {
                panic!("expected particle");
            };
            assert_eq!([particle.prt_life, particle.prt_life_bias], expected);
        }
    }

    #[test]
    fn decode_preserves_rewind_smooth_stop_and_particle_tail_parameters() {
        let decoded = EftFile::read(&encode(&[node(
            "Effect",
            vec![],
            vec![
                node(
                    "OxnList",
                    vec![],
                    vec![node(
                        "RtkPrtStdAtomicObject",
                        vec![
                            Pal4NodeProperty::Float(Pal4NodePropertyValue {
                                name: "Attr_Prt_PrtLife".into(),
                                value: 1.25,
                            }),
                            Pal4NodeProperty::Float(Pal4NodePropertyValue {
                                name: "Attr_Prt_PrtLife_Bias".into(),
                                value: 0.5,
                            }),
                        ],
                        vec![],
                    )],
                ),
                node(
                    "TaskList",
                    vec![],
                    vec![
                        node("TASK", vec![integer("TaskId", 0)], vec![]),
                        node("TASK", vec![integer("TaskId", 0)], vec![]),
                    ],
                ),
                node(
                    "TaskParamList",
                    vec![],
                    vec![
                        node("RewindEffectTask", vec![], vec![]),
                        node(
                            "StopEffectTask",
                            vec![integer("Attr_Task_StopEffect_Smooth", 1)],
                            vec![],
                        ),
                    ],
                ),
            ],
        )]))
        .unwrap()
        .decode();
        assert!(matches!(decoded.tasks[0].kind, EftTaskKind::RewindEffect));
        assert!(matches!(
            decoded.tasks[1].kind,
            EftTaskKind::StopEffect { smooth: true }
        ));
        let EftObjectKind::Particle(particle) = &decoded.objects[0].kind else {
            panic!("expected particle");
        };
        assert_eq!(particle.prt_life + particle.prt_life_bias, 1.75);
    }

    #[test]
    fn decode_scale_reads_signed_mixed_values_and_positive_converted_flags() {
        let parameters = node(
            "ScaleTask",
            vec![
                float_prop("Attr_Task_Scale_Result", 1.75),
                integer("Attr_Task_Scale_Rollback", -1),
                integer("Attr_Task_Scale_x", -3),
                float_prop("Attr_Task_Scale_y", 0.5),
                integer("Attr_Task_Scale_Z", 99),
                integer("Attr_Task_Scale_Time_Bias", -2),
                float_prop("Attr_Time_Interval", 0.25),
                integer("Attr_Time_Interval2", 3),
            ],
            vec![],
        );
        let parsed = EftFile::read(&encode(&[parameters])).unwrap();
        let EftTaskKind::Scale {
            scale,
            rollback,
            time_bias,
            interval,
            interval2,
            is_absolute_target,
        } = decode_task(0, &parsed.root).kind
        else {
            panic!("expected scale task");
        };
        assert!(!rollback && is_absolute_target);
        assert_eq!(scale, [-3.0, 0.5, 0.0]);
        assert_eq!((time_bias, interval, interval2), (-2.0, 0.25, 3.0));
    }

    #[test]
    fn decode_rotate_reads_mixed_values_and_positive_converted_flags() {
        let parameters = node(
            "RotateTask",
            vec![
                float_prop("Attr_Add_Vel", 1.75),
                integer("Attr_Task_Rotate_Rollback", -1),
                float_prop("Attr_Task_Rotate_Result", 1.75),
                integer("Attr_Task_Rotate_y", 500),
                float_prop("Attr_Task_Rotate_Z", 99.0),
                integer("Attr_Add_Vel_x", -5),
                float_prop("Attr_Add_Vel_y", 1000.25),
                float_prop("Attr_Add_Vel_Z", 99.0),
                integer("Attr_Task_Rotate_Time_Bias", -2),
                float_prop("Attr_Time_Interval", 0.25),
                integer("Attr_Time_Interval2", 3),
            ],
            vec![],
        );
        let parsed = EftFile::read(&encode(&[parameters])).unwrap();
        let EftTaskKind::Rotate {
            angle,
            add_velocity,
            end_velocity,
            rollback,
            time_bias,
            interval,
            interval2,
            is_absolute_target,
            ..
        } = decode_task(0, &parsed.root).kind
        else {
            panic!("expected rotation task");
        };
        assert!(add_velocity && !rollback && is_absolute_target);
        assert_eq!(angle, [0.0, 500.0, 0.0]);
        assert_eq!(end_velocity, [-5.0, 1000.25, 0.0]);
        assert_eq!((time_bias, interval, interval2), (-2.0, 0.25, 3.0));
    }

    #[test]
    fn decode_revolute_reads_signed_mixed_vectors_even_when_add_velocity_is_off() {
        let parameters = node(
            "RevoluteTask",
            vec![
                integer("Attr_Task_Revolute_OriginPos_x", -3),
                float_prop("Attr_Task_Revolute_OriginPos_y", 0.5),
                integer("Attr_Task_Revolute_Angle_y", -4),
                float_prop("Attr_Task_Revolute_Angle_X", 42.0),
                integer("Attr_Task_Revolute_Center_Vel_z", 9),
                float_prop("Attr_Add_Vel", 0.75),
                integer("Attr_Add_Vel_x", 10),
                float_prop("Attr_Add_Vel_y", -11.5),
                float_prop("Attr_Task_Revolute_Camera_Target", 1.75),
            ],
            vec![],
        );
        let EftTaskKind::Revolute {
            angle,
            camera_target,
            origin,
            center_velocity,
            end_center_velocity,
            animate_center,
            correct_result,
        } = decode_task(0, &parameters).kind
        else {
            panic!("expected revolute task");
        };
        assert_eq!(origin, [-3.0, 0.5, 0.0]);
        assert_eq!(angle, [0.0, -4.0, 0.0]);
        assert_eq!(center_velocity, [0.0, 0.0, 9.0]);
        assert_eq!(end_center_velocity, [10.0, -11.5, 0.0]);
        assert!(camera_target && !animate_center && !correct_result);
    }

    #[test]
    fn decode_color_reads_mixed_modes_timing_and_wrapped_bytes() {
        let parameters = node(
            "ChangeColorTask",
            vec![
                float_prop("Attr_Task_ChangeColor_End_Red", -1.75),
                float_prop("Attr_Task_ChangeColor_End_green", 99.0),
                integer("Attr_Task_ChangeColor_End_Blue", 257),
                float_prop("Attr_Task_ChangeColor_End_Alpha", -2.75),
                float_prop("Attr_Task_ChangeColor_Alpha", 1.75),
                float_prop("Attr_Task_ChangeColor_Total", 1.75),
                float_prop("Attr_Task_ChangeColor_Rollback", 1.75),
                integer("Attr_Task_ChangeColor_Time_Bias", -2),
                float_prop("Attr_Time_Interval", 0.5),
                integer("Attr_Time_Interval2", 3),
            ],
            vec![],
        );
        let parsed = EftFile::read(&encode(&[parameters])).unwrap();
        let EftTaskKind::ChangeColor {
            end_rgba,
            alpha_only,
            total,
            rollback,
            time_bias,
            interval,
            interval2,
        } = decode_task(0, &parsed.root).kind
        else {
            panic!("expected color task");
        };
        assert_eq!(end_rgba, [255, 0, 1, 254]);
        assert!(alpha_only && total && rollback);
        assert_eq!((time_bias, interval, interval2), (-2.0, 0.5, 3.0));
        let negative_flags = node(
            "ChangeColorTask",
            vec![
                integer("Attr_Task_ChangeColor_Alpha", -1),
                float_prop("Attr_Task_ChangeColor_Total", 0.75),
                integer("Attr_Task_ChangeColor_Rollback", -1),
            ],
            vec![],
        );
        assert!(matches!(
            decode_task(0, &negative_flags).kind,
            EftTaskKind::ChangeColor {
                end_rgba: [0, 0, 0, 0],
                alpha_only: false,
                total: false,
                rollback: false,
                ..
            }
        ));
    }

    #[test]
    fn decode_decress_gates_increase_and_time_on_a_positive_decrease_flag() {
        for (decrease, increase, time, expected) in [
            (None, 1, Some(2.0), (false, false, 0.0)),
            (Some(-1), 1, Some(2.0), (false, false, 0.0)),
            (Some(0), 1, Some(2.0), (false, false, 0.0)),
            (Some(1), -1, None, (true, false, 1.0)),
            (Some(2), 1, Some(-2.0), (true, true, -2.0)),
            (Some(1), 0, Some(0.0), (true, false, 0.0)),
        ] {
            let mut properties = vec![integer("Attr_Task_Decress_Incress", increase)];
            if let Some(value) = decrease {
                properties.push(integer("Attr_Task_Decress_Decress", value));
            }
            if let Some(value) = time {
                properties.push(Pal4NodeProperty::Float(Pal4NodePropertyValue {
                    name: "Attr_Task_Decress_Time".into(),
                    value,
                }));
            }
            let parameters = node("DecressTask", properties, vec![]);
            let parsed = EftFile::read(&encode(&[parameters])).unwrap();
            let EftTaskKind::Decress {
                decress,
                incress,
                time,
            } = decode_task(0, &parsed.root).kind
            else {
                panic!("expected decrease task");
            };
            assert_eq!((decress, incress, time), expected);
        }
    }

    #[test]
    fn decode_decress_coerces_flags_and_signed_integer_duration() {
        for (decrease, increase, expected) in [
            (0.9, 1.9, (false, false, 0.0)),
            (1.9, 0.9, (true, false, -2.0)),
            (2.25, 1.9, (true, true, -2.0)),
        ] {
            let task = node(
                "DecressTask",
                vec![
                    float_prop("Attr_Task_Decress_Decress", decrease),
                    float_prop("Attr_Task_Decress_Incress", increase),
                    integer("Attr_Task_Decress_Time", -2),
                ],
                vec![],
            );
            let EftTaskKind::Decress {
                decress,
                incress,
                time,
            } = decode_task(0, &task).kind
            else {
                panic!("expected decrease task");
            };
            assert_eq!((decress, incress, time), expected);
        }
    }

    #[test]
    fn decode_particle_constant_color_and_independent_gradual_flags() {
        let object = node(
            "RtkPrtStdAtomicObject",
            vec![
                float_prop("Attr_Prt_Color_Red", -2.75),
                integer("Attr_Prt_Color_Blue", 257),
                float_prop("Attr_Prt_StartCol_Red", 258.75),
                float_prop("Attr_Prt_EndCol_Alpha", -1.75),
                float_prop("Attr_Prt_ColorGradual", 0.75),
                float_prop("Attr_Prt_Alpha_AutoGradual", 1.75),
            ],
            vec![],
        );
        let EftObjectKind::Particle(particle) = decode_oxn_object(&object).kind else {
            panic!("expected particle");
        };
        assert_eq!(particle.color_rgba, [254, 255, 1, 255]);
        assert_eq!(particle.start_color, [2, 0, 0, 0]);
        assert_eq!(particle.end_color, [0, 0, 0, 255]);
        assert!(!particle.color_gradual && particle.alpha_auto_gradual);
        let EftObjectKind::Particle(defaults) =
            decode_oxn_object(&node("RtkPrtStdAtomicObject", vec![], vec![])).kind
        else {
            panic!("expected particle");
        };
        assert_eq!(defaults.color_rgba, [255; 4]);
        assert!(defaults.color_gradual && defaults.alpha_auto_gradual);
    }

    #[test]
    fn decode_particle_pre_render_time_accepts_integer_and_float_values() {
        for (properties, expected) in [
            (vec![], 0.0),
            (vec![integer("Attr_PreRender_Time", -3)], -3.0),
            (vec![integer("Attr_PreRender_Time", 3)], 3.0),
            (vec![float_prop("Attr_PreRender_Time", 4.5)], 4.5),
        ] {
            let EftObjectKind::Particle(particle) =
                decode_oxn_object(&node("RtkPrtStdAtomicObject", properties, vec![])).kind
            else {
                panic!("expected particle");
            };
            assert_eq!(particle.pre_render_time, expected);
        }
    }

    #[test]
    fn clump_reads_mixed_transform_numbers_and_lowercase_axis_keys() {
        let EftObjectKind::Clump(spec) = decode_oxn_object(&node(
            "ClumpObject",
            vec![
                integer("Attr_Clump_Position_x", 3),
                float_prop("Attr_Clump_Position_y", -1.25),
                float_prop("Attr_Clump_Position_Z", 99.0),
                integer("Attr_Clump_Scale_y", 2),
                float_prop("Attr_Clump_Scale_z", 0.25),
                integer("Attr_Clump_Rotate_x", -30),
                float_prop("Attr_Clump_Rotate_y", 5.5),
            ],
            vec![],
        ))
        .kind
        else {
            panic!("expected a ClumpObject");
        };
        assert_eq!(spec.position, [3.0, -1.25, 0.0]);
        assert_eq!(spec.scale, [1.0, 2.0, 0.25]);
        assert_eq!(spec.rotate, [-30.0, 5.5, 0.0]);
    }

    #[test]
    fn decode_clump_color_preserves_low_bytes_before_runtime_alpha_limit() {
        let clump = node(
            "ClumpObject",
            vec![
                float_prop("Attr_Clump_Color_Red", -1.75),
                float_prop("Attr_Clump_Color_Green", 256.5),
                integer("Attr_Clump_Color_Blue", 257),
                integer("Attr_Clump_Color_Alpha", 511),
            ],
            vec![],
        );
        let EftObjectKind::Clump(clump) = decode_oxn_object(&clump).kind else {
            panic!("expected clump");
        };
        assert_eq!(clump.color_rgba, [255, 0, 1, 255]);
    }

    #[test]
    fn decode_clump_dummy_requires_a_positive_converted_integer() {
        for (properties, expected) in [
            (vec![], false),
            (vec![integer("Attr_Dumy", -1)], false),
            (vec![float_prop("Attr_Dumy", 0.75)], false),
            (vec![float_prop("Attr_Dumy", 1.75)], true),
            (vec![integer("Attr_Dumy", 2)], true),
        ] {
            let EftObjectKind::Clump(clump) =
                decode_oxn_object(&node("ClumpObject", properties, vec![])).kind
            else {
                panic!("expected clump");
            };
            assert_eq!(clump.dummy, expected);
        }
    }

    #[test]
    fn malformed_effects_reject_truncation_trailing_data_tags_counts_and_excessive_depth() {
        let valid = encode(&[node("Effect", vec![integer("Mode", 1)], vec![])]);
        EftFile::read(&valid).unwrap();
        for end in 0..valid.len() {
            assert!(EftFile::read(&valid[..end]).is_err(), "prefix {end}");
        }
        let mut invalid = valid.clone();
        invalid.push(0);
        assert!(EftFile::read(&invalid).is_err());
        assert!(
            EftFile::read(&encode(&[
                node("Effect", vec![], vec![]),
                node("Effect", vec![], vec![])
            ]))
            .is_err()
        );
        for (offset, value) in [
            (0, 2),
            (4, 2),
            (4, u32::MAX),
            (8, u32::MAX),
            (18, u32::MAX),
            (22, 4),
            (valid.len() - 4, u32::MAX),
        ] {
            let mut invalid = valid.clone();
            invalid[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
            assert!(EftFile::read(&invalid).is_err(), "offset {offset}");
        }
        let mut deep = node("", vec![], vec![]);
        for _ in 0..64 {
            deep = node("", vec![], vec![deep]);
        }
        assert!(EftFile::read(&encode(&[deep])).is_err());
    }

    #[test]
    fn particle_geometry_flags_require_positive_native_integer_values() {
        let names = [
            "Attr_Prt_Is_Billboard",
            "Attr_Prt_Is_Point",
            "Attr_Prt_Axis_XZ",
            "Attr_Prt_Axis_FacePoint",
            "Attr_Prt_Strip",
            "Attr_Prt_Strip_Twice",
        ];
        for (properties, expected) in [
            (vec![], [false, false, false, false, false, true]),
            (
                vec![
                    integer(names[0], -1),
                    float_prop(names[1], 1.75),
                    float_prop(names[2], 0.75),
                    integer(names[3], 1),
                    integer(names[4], 0),
                    float_prop(names[5], 0.75),
                ],
                [false, true, false, true, false, false],
            ),
            (
                vec![
                    integer(names[0], 1),
                    integer(names[1], 0),
                    integer(names[2], 2),
                    float_prop(names[3], -1.75),
                    integer(names[4], 1),
                    integer(names[5], -1),
                ],
                [true, false, true, false, true, false],
            ),
        ] {
            let emitter = node("RtkPrtStdAtomicObject", properties, vec![]);
            let EftObjectKind::Particle(spec) = decode_oxn_object(&emitter).kind else {
                panic!("expected a particle emitter");
            };
            assert_eq!(
                [
                    spec.is_billboard,
                    spec.is_point,
                    spec.axis_xz,
                    spec.axis_face_point,
                    spec.is_strip,
                    spec.strip_twice,
                ],
                expected
            );
        }
    }

    #[test]
    #[ignore = "requires extracted original Effect/script assets; set PAL4_ASSET_ROOT"]
    fn original_effect_corpus_and_h168_keep_complete_object_task_bindings() {
        fn bound_preroll_count(effect: &EftEffect) -> usize {
            effect
                .objects
                .iter()
                .enumerate()
                .map(|(index, object)| match &object.kind {
                    EftObjectKind::Particle(spec) => usize::from(
                        spec.pre_render_time > 0.0
                            && effect.tasks.iter().any(|task| task.object_index == index),
                    ),
                    EftObjectKind::SubEffect(sub) => sub
                        .effect
                        .as_ref()
                        .map_or(0, |effect| bound_preroll_count(effect)),
                    _ => 0,
                })
                .sum()
        }

        fn check_objects(
            node: &Pal4Node,
            point_modes: &mut std::collections::BTreeMap<(bool, bool, bool, bool), usize>,
            billboard_modes: &mut [usize; 2],
        ) -> usize {
            let mut count = 0;
            if node.name == "EffectObject" {
                let EftObjectKind::SubEffect(sub) = decode_oxn_object(node).kind else {
                    panic!("expected embedded effect");
                };
                assert!(sub.effect.is_some());
                count += 1;
            }
            if node.name == "RtkPrtStdAtomicObject"
                && let EftObjectKind::Particle(spec) = decode_oxn_object(node).kind
                && spec.is_point
            {
                *point_modes
                    .entry((
                        spec.is_billboard,
                        spec.axis_xz,
                        spec.axis_face_point,
                        spec.is_strip,
                    ))
                    .or_default() += 1;
            }
            if node.name == "BillBordObject"
                && let EftObjectKind::Billboard(spec) = decode_oxn_object(node).kind
            {
                billboard_modes[usize::from(spec.bottom_anchored)] += 1;
            }
            count
                + node
                    .children
                    .iter()
                    .map(|child| check_objects(child, point_modes, billboard_modes))
                    .sum::<usize>()
        }

        let directory = std::path::PathBuf::from(std::env::var("PAL4_ASSET_ROOT").unwrap())
            .join("gamedata")
            .join("effect")
            .join("Effect")
            .join("script");
        let mut parsed = 0;
        let mut embedded = 0;
        let mut bound_preroll = 0;
        let mut point_modes = std::collections::BTreeMap::new();
        let mut billboard_modes = [0; 2];
        let mut h168 = None;
        for entry in std::fs::read_dir(directory).unwrap() {
            let path = entry.unwrap().path();
            if !path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("eft"))
            {
                continue;
            }
            let effect = EftFile::read(&std::fs::read(&path).unwrap())
                .unwrap_or_else(|error| panic!("{}: {error:#}", path.display()));
            assert_eq!(effect.root.name, "Effect");
            effect
                .validate_playback_root()
                .unwrap_or_else(|error| panic!("{}: {error:#}", path.display()));
            let decoded = effect.decode();
            bound_preroll += bound_preroll_count(&decoded);
            assert!(decoded.total_duration().is_finite());
            if path.file_stem().unwrap().eq_ignore_ascii_case("CA3") {
                assert!(decoded.tasks.iter().any(|task| matches!(
                    task.kind,
                    EftTaskKind::Revolute {
                        angle: [0.0, 118.0, 0.0],
                        camera_target: false,
                        origin: [0.0, 62.0, 0.0],
                        center_velocity: [0.0, 130.0, 0.0],
                        end_center_velocity: [0.0, 30.0, 0.0],
                        animate_center: true,
                        correct_result: false,
                    }
                )));
            }
            embedded += check_objects(&effect.root, &mut point_modes, &mut billboard_modes);
            if path.file_stem().unwrap().eq_ignore_ascii_case("H_168") {
                h168 = Some(effect);
            }
            parsed += 1;
        }
        assert!(parsed > 0);
        assert!(embedded > 0);
        assert_eq!(bound_preroll, 548);
        assert_eq!(billboard_modes, [996, 0]);
        assert_eq!(
            point_modes,
            [
                ((false, false, true, false), 55),
                ((true, false, false, false), 4),
                ((true, false, true, false), 192),
            ]
            .into()
        );
        eprintln!(
            "Decoded {parsed} EFT files containing {embedded} embedded effect objects and {bound_preroll} task-bound positive prerolls"
        );
        let h168 = h168.unwrap();
        let effect = &h168.root;
        let ids = &effect.get_child_by_name("ObjectList").unwrap().children;
        assert_eq!(ids.len(), 2);
        for (id, label) in ids.iter().zip(["tdt", "tdt2"]) {
            assert_eq!(
                id.get_property_by_name("ObjectId")
                    .unwrap()
                    .string()
                    .unwrap(),
                label
            );
        }
        let tasks = &effect.get_child_by_name("TaskList").unwrap().children;
        assert_eq!(
            tasks
                .iter()
                .map(|task| task.get_property_by_name("TaskId").unwrap().i32().unwrap())
                .collect::<Vec<_>>(),
            [0, 0, 0, 0, 1, 1]
        );
        let parameters = &effect.get_child_by_name("TaskParamList").unwrap().children;
        assert_eq!(parameters.len(), tasks.len());
        assert_eq!(
            parameters
                .iter()
                .map(|node| node.name.to_string().unwrap())
                .collect::<Vec<_>>(),
            [
                "ShowobjTask",
                "RotateTask",
                "ChangeColorTask",
                "RumpShahdowTask",
                "ShowobjTask",
                "ChangeColorTask"
            ]
        );
        let objects = &effect.get_child_by_name("OxnList").unwrap().children;
        assert_eq!(objects.len(), 3);
        assert_eq!(objects[0].name, "ClumpObject");
        assert_eq!(objects[1].name, "StripObject");
        assert_eq!(objects[2].name, "StripObject");

        let decoded = h168.decode();
        assert_eq!(decoded.objects.len(), 2);
        assert!(decoded.objects.iter().all(|object| matches!(
            &object.kind,
            EftObjectKind::Strip(strip) if strip.rotate_before_scale
        )));
        assert_eq!(decoded.tasks.len(), 6);
        assert!(decoded.total_duration() >= 0.5);
    }

    fn float_prop(name: &str, value: f32) -> Pal4NodeProperty {
        Pal4NodeProperty::Float(Pal4NodePropertyValue {
            name: name.into(),
            value,
        })
    }

    #[test]
    fn decode_extracts_objects_and_schedules_wait_modes() {
        fn str_prop(name: &str, value: &str) -> Pal4NodeProperty {
            Pal4NodeProperty::String(Pal4NodePropertyValue {
                name: name.into(),
                value: value.into(),
            })
        }

        let raw = encode(&[node(
            "Effect",
            vec![float_prop("CameraStart", 1.0)],
            vec![
                node(
                    "ObjectList",
                    vec![],
                    vec![
                        node("object", vec![str_prop("ObjectId", "ignored")], vec![]),
                        node("Object", vec![str_prop("ObjectId", "cam")], vec![]),
                        node("Object", vec![str_prop("ObjectId", "mesh")], vec![]),
                    ],
                ),
                node(
                    "TaskList",
                    vec![],
                    vec![
                        node("Task", vec![integer("TaskId", 1)], vec![]),
                        node("TASK", vec![integer("TaskId", 0)], vec![]),
                        node("TASK", vec![integer("TaskId", 0)], vec![]),
                        node("TASK", vec![integer("TaskId", 1)], vec![]),
                    ],
                ),
                node(
                    "TaskParamList",
                    vec![],
                    vec![
                        node(
                            "PositionTask",
                            vec![
                                str_prop("Attr_Class_Name", "PositionTask"),
                                integer("Attr_Task_Wait_Mode", 2),
                                float_prop("Attr_Task_Wait_Time", 0.5),
                                float_prop("Attr_Task_Expect_Time", 2.0),
                                float_prop("Attr_Task_Position_x", 10.0),
                                float_prop("Attr_Task_Position_y", 20.0),
                                float_prop("Attr_Task_Position_z", 30.0),
                                integer("Attr_Task_Position_Rollback", 1),
                                float_prop("Attr_Task_Position_Time_Bias", 0.125),
                                float_prop("Attr_Time_Interval", 0.25),
                                float_prop("Attr_Time_Interval2", 0.5),
                            ],
                            vec![],
                        ),
                        node(
                            "StopCameraTask",
                            vec![
                                str_prop("Attr_Class_Name", "StopCameraTask"),
                                integer("Attr_Task_Wait_Mode", 1),
                                float_prop("Attr_Task_Wait_Time", 0.25),
                                float_prop("Attr_Task_Expect_Time", 0.0),
                            ],
                            vec![],
                        ),
                        node(
                            "ShowobjTask",
                            vec![
                                str_prop("Attr_Class_Name", "ShowobjTask"),
                                integer("Attr_Task_Wait_Mode", 2),
                                float_prop("Attr_Task_Wait_Time", 0.0),
                                float_prop("Attr_Task_Expect_Time", -1.0),
                            ],
                            vec![],
                        ),
                    ],
                ),
                node(
                    "OxnList",
                    vec![],
                    vec![
                        node(
                            "CameraObject",
                            vec![
                                str_prop("Attr_Label", "cam"),
                                str_prop("Attr_Class_Name", "CameraObject"),
                                float_prop("Attr_Camera_Position_X", 1.0),
                                float_prop("Attr_Camera_Position_Y", 2.0),
                                float_prop("Attr_Camera_Position_Z", 3.0),
                                float_prop("Attr_Camera_LookAt_x", 4.0),
                                float_prop("Attr_Camera_LookAt_y", 5.0),
                                float_prop("Attr_Camera_LookAt_z", 6.0),
                            ],
                            vec![],
                        ),
                        node(
                            "ClumpObject",
                            vec![
                                str_prop("Attr_Label", "mesh"),
                                str_prop("Attr_Class_Name", "ClumpObject"),
                                str_prop("Attr_Clump_FileName", "HY\\fazhen\\fazhen"),
                            ],
                            vec![],
                        ),
                    ],
                ),
            ],
        )]);

        let eft = EftFile::read(&raw).unwrap().decode();
        assert!(eft.has_camera());
        assert_eq!(eft.objects.len(), 2);
        assert!(matches!(eft.objects[0].kind, EftObjectKind::Camera(_)));
        assert!(matches!(eft.objects[1].kind, EftObjectKind::Clump(_)));
        assert_eq!(eft.tasks[0].object_index, 0);
        assert!(matches!(
            eft.tasks[0].kind,
            EftTaskKind::Position {
                rollback: true,
                time_bias: 0.125,
                interval: 0.25,
                interval2: 0.5,
                ..
            }
        ));

        let sched = eft.scheduled_tasks();
        assert_eq!(sched.len(), 3);
        assert!((sched[0].start_time - 0.5).abs() < 1e-5);
        assert!((sched[0].end_time - 2.5).abs() < 1e-5);
        // wait_mode == 1 waits 0.25s after predecessor (end=2.5) -> start=2.75
        assert!((sched[1].start_time - 2.75).abs() < 1e-5);
        assert!((sched[2].start_time - 0.0).abs() < 1e-5);

        let mut wrong_case = raw;
        let offset = wrong_case
            .windows(3)
            .position(|bytes| bytes == b"cam")
            .unwrap();
        wrong_case[offset] = b'C';
        let eft = EftFile::read(&wrong_case).unwrap().decode();
        assert!(matches!(eft.objects[0].kind, EftObjectKind::MissingBinding));
        assert!(matches!(eft.objects[1].kind, EftObjectKind::Clump(_)));
    }

    #[test]
    fn playback_object_labels_preserve_source_bytes_and_reject_duplicates() {
        let label = |name: &str, value: &[u8]| {
            Pal4NodeProperty::String(Pal4NodePropertyValue {
                name: name.into(),
                value: SizedString::from_bytes(value.to_vec()),
            })
        };
        let effect = |second_label: &[u8]| EftFile {
            root: node(
                "Effect",
                vec![],
                vec![
                    node(
                        "ObjectList",
                        vec![],
                        vec![node(
                            "Object",
                            vec![label("ObjectId", &[0xb2, 0xfd])],
                            vec![],
                        )],
                    ),
                    node(
                        "OxnList",
                        vec![],
                        vec![
                            node(
                                "ClumpObject",
                                vec![
                                    label("Attr_Label", &[0xb2, 0xfe]),
                                    label("Attr_Class_Name", b"ClumpObject"),
                                ],
                                vec![],
                            ),
                            node(
                                "CameraObject",
                                vec![
                                    label("Attr_Label", second_label),
                                    label("Attr_Class_Name", b"CameraObject"),
                                ],
                                vec![],
                            ),
                        ],
                    ),
                ],
            ),
        };
        let distinct = effect(&[0xb2, 0xfd, 0]);
        distinct.validate_playback_root().unwrap();
        assert!(matches!(
            distinct.decode().objects[0].kind,
            EftObjectKind::Camera(_)
        ));
        let duplicate = effect(&[0xb2, 0xfe, 0]);
        assert!(duplicate.validate_playback_root().is_err());
    }

    #[test]
    fn bound_objects_use_the_authored_class_property() {
        let string = |name: &str, value: &str| {
            Pal4NodeProperty::String(Pal4NodePropertyValue {
                name: name.into(),
                value: value.into(),
            })
        };
        let effect = |authored_class: Option<&str>| EftFile {
            root: node(
                "Effect",
                vec![],
                vec![
                    node(
                        "ObjectList",
                        vec![],
                        vec![node("Object", vec![string("ObjectId", "visual")], vec![])],
                    ),
                    node(
                        "OxnList",
                        vec![],
                        vec![node(
                            "ClumpObject",
                            std::iter::once(string("Attr_Label", "visual"))
                                .chain(authored_class.map(|class| string("Attr_Class_Name", class)))
                                .collect(),
                            vec![],
                        )],
                    ),
                ],
            ),
        };
        assert!(matches!(
            effect(Some("CameraObject")).decode().objects[0].kind,
            EftObjectKind::Camera(_)
        ));
        assert!(matches!(
            effect(None).decode().objects[0].kind,
            EftObjectKind::MissingClass
        ));
    }

    #[test]
    fn task_uses_authored_class_instead_of_parameter_tag() {
        let task = decode_task(
            0,
            &node(
                "HideobjTask",
                vec![Pal4NodeProperty::String(Pal4NodePropertyValue {
                    name: "Attr_Class_Name".into(),
                    value: SizedString::from_bytes(b"ShowobjTask\0".to_vec()),
                })],
                vec![],
            ),
        );
        assert!(matches!(task.kind, EftTaskKind::ShowObj));
    }

    #[test]
    fn thunder_reads_native_geometry_and_ribbon_controls() {
        let EftObjectKind::Thunder(spec) = decode_oxn_object(&node(
            "ThunderObject",
            vec![
                integer("Attr_Thunder_Target_x", 100),
                float_prop("Attr_Thunder_Target_y", 2.5),
                float_prop("Attr_Thunder_Target_Z", 99.0),
                integer("Attr_Thunder_Position_x", 3),
                integer("Attr_Thunder_Scale_y", 2),
                integer("Attr_Thunder_Rotate_x", -30),
                integer("Attr_Thunder_Fps", 30),
                integer("Attr_Thunder_MinRange", 1),
                float_prop("Attr_Thunder_MaxRange", 4.5),
                integer("Attr_Thunder_Section_Min_Width", 2),
                integer("Attr_Thunder_Section_Max_Width", 8),
                float_prop("Attr_Thunder_Section_Min_Height", 3.5),
                integer("Attr_Thunder_Section_Max_Height", 9),
                float_prop("Attr_Thunder_Local_Model", 1.9),
                float_prop("Attr_Thunder_Lock_Target", 0.9),
                float_prop("Attr_Thunder_Size_Gradual", 2.5),
                integer("Attr_Thunder_Range_Gradual", -1),
            ],
            vec![],
        ))
        .kind
        else {
            panic!("expected a ThunderObject");
        };
        assert_eq!(spec.target, [100.0, 2.5, 0.0]);
        assert_eq!(spec.position, [3.0, 0.0, 0.0]);
        assert_eq!(spec.scale, [1.0, 2.0, 1.0]);
        assert_eq!(spec.rotate, [-30.0, 0.0, 0.0]);
        assert_eq!([spec.fps, spec.min_range, spec.max_range], [30.0, 1.0, 4.5]);
        assert_eq!([spec.section_min_width, spec.section_max_width], [2.0, 8.0]);
        assert_eq!(
            [spec.section_min_height, spec.section_max_height],
            [3.5, 9.0]
        );
        assert!(spec.local_model && !spec.lock_target && spec.size_gradual && !spec.range_gradual);
    }

    #[test]
    fn dynamic_strip_matches_native_dimension_color_and_blend_defaults() {
        for (properties, dimensions, rgba, additive) in [
            (vec![], [0.0, 0.0], [255; 4], false),
            (
                vec![
                    integer("Attr_StripSystem_Width", 7),
                    integer("Attr_StripSystem_Life", 2),
                    integer("Attr_StripSystem_Color_Red", -1),
                    integer("Attr_StripSystem_Color_Green", 257),
                    integer("Attr_StripSystem_Color_Blue", 384),
                    float_prop("Attr_StripSystem_Color_Alpha", 511.5),
                    integer("Attr_StripSystem_AlphaBlend", -1),
                ],
                [7.0, 2.0],
                [255, 1, 128, 255],
                false,
            ),
            (
                vec![float_prop("Attr_StripSystem_AlphaBlend", 1.9)],
                [0.0, 0.0],
                [255; 4],
                true,
            ),
        ] {
            let EftObjectKind::DynamicStrip(spec) =
                decode_oxn_object(&node("DynamicStripObject", properties, vec![])).kind
            else {
                panic!("expected a DynamicStrip object");
            };
            assert_eq!([spec.width, spec.life], dimensions);
            assert_eq!(spec.color_rgba, rgba);
            assert_eq!(spec.alpha_blend, additive);
        }
    }

    #[test]
    fn dynamic_strip_reads_mixed_transform_numbers_and_lowercase_axis_keys() {
        let EftObjectKind::DynamicStrip(spec) = decode_oxn_object(&node(
            "DynamicStripObject",
            vec![
                integer("Attr_StripSystem_Position_x", 3),
                float_prop("Attr_StripSystem_Position_y", -1.25),
                float_prop("Attr_StripSystem_Position_Z", 99.0),
                integer("Attr_StripSystem_Scale_y", 2),
                float_prop("Attr_StripSystem_Scale_z", 0.25),
                integer("Attr_StripSystem_Rotate_x", -30),
                float_prop("Attr_StripSystem_Rotate_y", 5.5),
                float_prop("Attr_StripSystem_Rotate_Z", 14.0),
            ],
            vec![],
        ))
        .kind
        else {
            panic!("expected a DynamicStripObject");
        };
        assert_eq!(spec.position, [3.0, -1.25, 0.0]);
        assert_eq!(spec.scale, [1.0, 2.0, 0.25]);
        assert_eq!(spec.rotate, [-30.0, 5.5, 0.0]);
    }

    #[test]
    fn dynamic_strip_reads_authored_endpoint_sampling_and_timing() {
        for (value, expected, fps, expected_fps) in [
            (0, false, 8.75, 8),
            (1, true, -7.0, (-7_i32) as u32),
            (1, true, 4_294_967_808.0, 512),
            (1, true, f32::INFINITY, 0),
        ] {
            let EftObjectKind::DynamicStrip(spec) = decode_oxn_object(&node(
                "DynamicStripObject",
                vec![
                    integer("Attr_StripSystem_Sample", value),
                    float_prop("Attr_StripSystem_Fps", fps),
                    float_prop("Attr_StripSystem_Life", 0.03125),
                ],
                vec![],
            ))
            .kind
            else {
                panic!("expected a DynamicStrip object");
            };
            assert_eq!(spec.sample_ends_only, expected);
            assert_eq!(spec.fps, expected_fps);
            assert_eq!(spec.life, 0.03125);
        }
    }

    #[test]
    fn cylinder_reads_independent_radii_and_native_numeric_flags() {
        let EftObjectKind::Cylinder(default) =
            decode_oxn_object(&node("CylinderObject", vec![], vec![])).kind
        else {
            panic!("expected a Cylinder object");
        };
        assert_eq!((default.sides, default.angle), (5, 360));
        assert_eq!(
            (default.top_radius, default.bottom_radius, default.height),
            (3.0, 6.0, 5.0)
        );
        assert!(default.centered && default.star && !default.flip_uv);

        let EftObjectKind::Cylinder(spec) = decode_oxn_object(&node(
            "CylinderObject",
            vec![
                float_prop("Attr_Cylinder_BorderNumb", 4.75),
                float_prop("Attr_Cylinder_Angel", 180.75),
                integer("Attr_Cylinder_Top_Raidus", 0),
                float_prop("Attr_Cylinder_Bottom_Raidus", 0.25),
                integer("Attr_Cylinder_Height", 500),
                float_prop("Attr_Cylinder_Center", 0.75),
                float_prop("Attr_Cylinder_FlipUV", 1.75),
                integer("Attr_Cylinder_Asterialize", -1),
            ],
            vec![],
        ))
        .kind
        else {
            panic!("expected a Cylinder object");
        };
        assert_eq!((spec.sides, spec.angle), (4, 180));
        assert_eq!(
            (spec.top_radius, spec.bottom_radius, spec.height),
            (0.0, 0.25, 500.0)
        );
        assert!(!spec.centered && !spec.star && spec.flip_uv);
    }

    #[test]
    fn wobble_preserves_signed_range_and_positive_subunit_frequency() {
        for (properties, expected) in [
            (vec![], (10.0, 0.0)),
            (vec![integer("Attr_Task_Wobble_Fps", -1)], (10.0, 0.0)),
            (
                vec![
                    float_prop("Attr_Task_Wobble_Fps", 0.25),
                    integer("Attr_Task_Wobble_Range", -4),
                ],
                (0.25, -4.0),
            ),
        ] {
            let EftTaskKind::Wobble { fps, range } =
                decode_task(0, &node("WobbleTask", properties, vec![])).kind
            else {
                panic!("expected a Wobble task");
            };
            assert_eq!((fps, range), expected);
        }
    }

    #[test]
    fn slow_motion_defaults_to_zero_and_preserves_the_authored_scale() {
        for (properties, expected) in [
            (vec![], 0.0),
            (vec![integer("Attr_Task_SlowMotion_ScaleTime", 2)], 2.0),
            (vec![integer("Attr_Task_SlowMotion_ScaleTime", -2)], -2.0),
            (
                vec![float_prop("Attr_Task_SlowMotion_ScaleTime", 0.04)],
                0.04,
            ),
            (
                vec![float_prop("Attr_Task_SlowMotion_ScaleTime", -0.25)],
                -0.25,
            ),
        ] {
            let EftTaskKind::SlowMotion { scale_time } =
                decode_task(0, &node("SlowMotionTask", properties, vec![])).kind
            else {
                panic!("expected a SlowMotion task");
            };
            assert_eq!(scale_time, expected);
        }
    }

    #[test]
    fn cylinder_reads_mixed_transform_numbers_and_lowercase_axis_keys() {
        let EftObjectKind::Cylinder(spec) = decode_oxn_object(&node(
            "CylinderObject",
            vec![
                integer("Attr_Cylinder_Rotate_x", -30),
                float_prop("Attr_Cylinder_Rotate_y", 5.5),
                float_prop("Attr_Cylinder_Rotate_Z", 14.0),
                integer("Attr_Cylinder_Position_x", 3),
                float_prop("Attr_Cylinder_Position_X", 99.0),
                float_prop("Attr_Cylinder_Position_y", -1.25),
                integer("Attr_Cylinder_Scale_y", 2),
                float_prop("Attr_Cylinder_Scale_z", 0.25),
            ],
            vec![],
        ))
        .kind
        else {
            panic!("expected a CylinderObject");
        };
        assert_eq!(spec.rotate, [-30.0, 5.5, 0.0]);
        assert_eq!(spec.scale, [1.0, 2.0, 0.25]);
        assert_eq!(spec.position, [3.0, -1.25, 0.0]);
    }

    #[test]
    fn cylinder_decodes_authored_blend_and_packed_vertex_color() {
        for (properties, additive, rgba) in [
            (vec![], true, [255; 4]),
            (
                vec![
                    float_prop("Attr_Auto_AlphaBlend", 0.75),
                    integer("Attr_Cylinder_Vertex_Col_Red", 320),
                    float_prop("Attr_Cylinder_Vertex_Col_Green", 181.75),
                    integer("Attr_Cylinder_Vertex_Col_Alpha", 150),
                ],
                false,
                [64, 181, 255, 150],
            ),
        ] {
            let EftObjectKind::Cylinder(spec) =
                decode_oxn_object(&node("CylinderObject", properties, vec![])).kind
            else {
                panic!("expected a Cylinder object");
            };
            assert_eq!(spec.additive, additive);
            assert_eq!(spec.color_rgba, rgba);
        }
    }

    #[test]
    fn track_task_decodes_duration_independently_of_the_task_clock() {
        for (properties, expected) in [
            (
                vec![float_prop("Attr_Task_Expect_Time", 1.5)],
                (5.0, 2, false, false, false),
            ),
            (
                vec![
                    float_prop("Attr_Task_Track_Time", -0.125),
                    float_prop("Attr_Task_Track_Type", 1.75),
                    integer("Attr_Task_Track_Loop", -1),
                    float_prop("Attr_Task_Track_Result", 0.75),
                    float_prop("Attr_Task_Track_Autoface", 1.75),
                ],
                (-0.125, 1, false, false, true),
            ),
            (
                vec![
                    integer("Attr_Task_Track_Time", 0),
                    integer("Attr_Task_Track_Loop", 1),
                    integer("Attr_Task_Track_Result", 1),
                ],
                (0.0, 2, true, true, false),
            ),
        ] {
            let task = decode_task(0, &node("TrackTask", properties, vec![]));
            let EftTaskKind::Track {
                track_time,
                track_type,
                looping,
                result_relative,
                autoface,
                ..
            } = task.kind
            else {
                panic!("expected a TrackTask");
            };
            assert_eq!(
                (track_time, track_type, looping, result_relative, autoface),
                expected
            );
        }
    }

    #[test]
    fn track_task_reads_mixed_control_point_coordinates_in_child_order() {
        let parameters = node(
            "TrackTask",
            vec![integer("Attr_Task_Track_Type", 1)],
            vec![
                node(
                    "Attr_Task_Track_Position",
                    vec![
                        integer("Attr_Task_Track_Position_x", -3),
                        float_prop("Attr_Task_Track_Position_y", 0.5),
                        float_prop("Attr_Task_Track_Position_Z", 42.0),
                    ],
                    vec![],
                ),
                node(
                    "Attr_Task_Track_Position",
                    vec![integer("Attr_Task_Track_Position_z", 2)],
                    vec![],
                ),
            ],
        );
        let EftTaskKind::Track { points, .. } = decode_task(0, &parameters).kind else {
            panic!("expected a TrackTask");
        };
        assert_eq!(points, [[-3.0, 0.5, 0.0], [0.0, 0.0, 2.0]]);
    }

    #[test]
    fn sampled_open_tracks_match_native_windowed_splines() {
        for (n, expected) in [
            (
                4,
                [
                    [0x40062533, 0xbfdc8352, 0x40987849],
                    [0x408d11c3, 0x40741323, 0x3fe05274],
                    [0x41263dbb, 0x3f1f41f4, 0xbf43c246],
                ],
            ),
            (
                5,
                [
                    [0x4004b105, 0xbfd90e33, 0x40981c1d],
                    [0x40c00000, 0x407fffff, 0x3f800000],
                    [0x4188b23d, 0x4018ef8f, 0xc030383a],
                ],
            ),
            (
                12,
                [
                    [0x400652e5, 0xbfd15569, 0x40968134],
                    [0x42083ede, 0x3f930a0b, 0xc0ca4ba1],
                    [0x42efab6b, 0x4012074d, 0xc185a04d],
                ],
            ),
        ] {
            let authored: Vec<_> = (0..n)
                .map(|i| [i * i + 2, i * 3 % 7 - 2, 5 - i * 2])
                .collect();
            let track = node(
                "TrackTask",
                vec![
                    integer("Attr_Task_Track_Type", 1),
                    integer("Attr_Task_Track_Sample_Coeff", 2),
                    integer("Attr_Task_Track_Loop", 1),
                ],
                authored
                    .iter()
                    .map(|&[x, y, z]| {
                        node(
                            "Attr_Task_Track_Position",
                            vec![
                                integer("Attr_Task_Track_Position_x", x),
                                integer("Attr_Task_Track_Position_y", y),
                                integer("Attr_Task_Track_Position_z", z),
                            ],
                            vec![],
                        )
                    })
                    .collect(),
            );
            let EftTaskKind::Track {
                sampled_points: Some(samples),
                ..
            } = decode_task(0, &track).kind
            else {
                panic!("expected sampled open Track");
            };
            let count = n as usize * 3;
            assert_eq!(samples.len(), count);
            for (index, expected) in [1, count / 2, count - 2].into_iter().zip(expected) {
                for (actual, expected) in
                    samples[index].into_iter().zip(expected.map(f32::from_bits))
                {
                    assert!(
                        (actual - expected).abs() <= 2e-6 * expected.abs().max(1.0),
                        "points={n}, sample={index}: {actual} != {expected}"
                    );
                }
            }
            for (actual, expected) in [
                (samples[0], authored[0]),
                (samples[count - 1], authored[n as usize - 1]),
            ] {
                for (actual, expected) in actual.into_iter().zip(expected) {
                    assert!((actual - expected as f32).abs() < 2e-5);
                }
            }
        }
    }

    #[test]
    #[ignore = "requires extracted original Effect/script assets; set PAL4_ASSET_ROOT"]
    fn shipped_track_splines_match_native_periodic_samples() {
        fn first_sampled_track(effect: &EftEffect) -> Option<&[[f32; 3]]> {
            effect
                .tasks
                .iter()
                .find_map(|task| match &task.kind {
                    EftTaskKind::Track { sampled_points, .. } => sampled_points.as_deref(),
                    _ => None,
                })
                .or_else(|| {
                    effect.objects.iter().find_map(|obj| match &obj.kind {
                        EftObjectKind::SubEffect(sub) => {
                            first_sampled_track(sub.effect.as_deref()?)
                        }
                        _ => None,
                    })
                })
        }
        let directory = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap())
            .join("gamedata/effect/Effect/script");
        for (file, count, expected) in [
            (
                "H_190.eft",
                36,
                [
                    [-8.41, 111.05001, 11.090001],
                    [-6.6050878, 113.284485, 9.720836],
                    [-8.586321, 76.38265, 5.826238],
                    [-9.085093, 106.960724, 11.337191],
                ],
            ),
            (
                "H_094.eft",
                25,
                [
                    [-9.400001, 48.050003, 14.360001],
                    [-6.9977007, 45.828255, 16.610395],
                    [6.8340907, 38.70909, -24.26057],
                    [-11.08691, 49.47877, 13.187356],
                ],
            ),
            (
                "CA47.eft",
                60,
                [
                    [-247.37856, 39.22603, 141.59322],
                    [-240.72809, 40.556793, 118.54674],
                    [255.39803, 92.99761, 204.35727],
                    [-252.01338, 38.60976, 165.85098],
                ],
            ),
        ] {
            let effect = EftFile::read(&std::fs::read(directory.join(file)).unwrap())
                .unwrap()
                .decode();
            let samples = first_sampled_track(&effect).unwrap();
            assert_eq!(samples.len(), count);
            for (index, expected) in [0, 1, count / 2, count - 2, count - 1]
                .into_iter()
                .zip(expected.into_iter().chain([expected[0]]))
            {
                for (actual, expected) in samples[index].into_iter().zip(expected) {
                    assert!(
                        (actual - expected).abs() <= 0.000_05,
                        "{file}[{index}]: {actual} vs {expected}"
                    );
                }
            }
        }
    }

    #[test]
    fn nested_effect_play_and_stop_flags_require_positive_integers() {
        for (property, task_name) in [
            ("Attr_Task_PlayEffect_Loop", "PlayEffectTask"),
            ("Attr_Task_StopEffect_Smooth", "StopEffectTask"),
        ] {
            for (properties, expected) in [
                (vec![], false),
                (vec![integer(property, -1)], false),
                (vec![integer(property, 0)], false),
                (vec![integer(property, 2)], true),
                (vec![float_prop(property, 0.75)], false),
                (vec![float_prop(property, 1.75)], true),
            ] {
                let task = decode_task(0, &node(task_name, properties, vec![]));
                let enabled = match task.kind {
                    EftTaskKind::PlayEffect { looping } => looping,
                    EftTaskKind::StopEffect { smooth } => smooth,
                    _ => panic!("expected a nested effect task"),
                };
                assert_eq!(enabled, expected, "{task_name}");
            }
        }
    }

    #[test]
    fn sound_object_dispatches_to_positional_audio_only_for_positive_flag() {
        for (properties, positional) in [
            (vec![], false),
            (vec![integer("Attr_Sound3D_2D", -1)], false),
            (vec![integer("Attr_Sound3D_2D", 1)], true),
        ] {
            let EftObjectKind::Sound3D(sound) =
                decode_oxn_object(&node("Sound3DObject", properties, vec![])).kind
            else {
                panic!("expected a Sound3D object");
            };
            assert_eq!(sound.positional, positional);
        }
    }

    #[test]
    fn sound_object_reads_mixed_position_numbers_and_lowercase_axis_keys() {
        let EftObjectKind::Sound3D(sound) = decode_oxn_object(&node(
            "Sound3DObject",
            vec![
                integer("Attr_Sound3D_SoundPos_x", -12),
                float_prop("Attr_Sound3D_SoundPos_y", 3.5),
                float_prop("Attr_Sound3D_SoundPos_Z", 99.0),
            ],
            vec![],
        ))
        .kind
        else {
            panic!("expected a Sound3D object");
        };
        assert_eq!(sound.position, [-12.0, 3.5, 0.0]);
    }

    #[test]
    fn sequence_animation_reads_low_color_bytes_and_signed_draw_flags() {
        for (properties, rgba, additive, render_last) in [
            (vec![], [255; 4], true, true),
            (
                vec![
                    integer("Attr_SequenceAnim_Color_Red", -1),
                    integer("Attr_SequenceAnim_Color_Green", 257),
                    integer("Attr_SequenceAnim_Color_Blue", 384),
                    float_prop("Attr_SequenceAnim_Color_Alpha", 511.5),
                    integer("Attr_Auto_AlphaBlend", -1),
                    float_prop("Attr_Render_Last", 0.9),
                ],
                [255, 1, 128, 255],
                false,
                false,
            ),
            (
                vec![
                    float_prop("Attr_Auto_AlphaBlend", 0.9),
                    float_prop("Attr_Render_Last", 1.9),
                ],
                [255; 4],
                false,
                true,
            ),
        ] {
            let EftObjectKind::SequenceAnim(spec) =
                decode_oxn_object(&node("SequnceAnimObject", properties, vec![])).kind
            else {
                panic!("expected a SequenceAnim object");
            };
            assert_eq!(spec.color_rgba, rgba);
            assert_eq!(spec.alpha_blend, additive);
            assert_eq!(spec.render_last, render_last);
        }
    }

    #[test]
    fn sequence_animation_reads_signed_integer_fps_and_center_flag() {
        for (properties, expected, bottom_anchored) in [
            (vec![], 60, false),
            (vec![integer("Attr_SequenceAnim_FPS", 0)], 0, false),
            (vec![integer("Attr_SequenceAnim_FPS", -2)], -2, false),
            (vec![float_prop("Attr_SequenceAnim_FPS", 8.75)], 8, false),
            (
                vec![integer("Attr_SequenceAnim_FPS", 16_777_217)],
                16_777_217,
                false,
            ),
            (
                vec![
                    float_prop("Attr_SequenceAnim_FPS", 4_294_967_808.0),
                    float_prop("Attr_Center", 4_294_967_296.0),
                ],
                512,
                true,
            ),
        ] {
            let EftObjectKind::SequenceAnim(spec) =
                decode_oxn_object(&node("SequnceAnimObject", properties, vec![])).kind
            else {
                panic!("expected a SequenceAnim object");
            };
            assert_eq!(spec.fps, expected);
            assert_eq!(spec.bottom_anchored, bottom_anchored);
        }
    }

    #[test]
    fn particle_render_before_clump_defaults_off_and_requires_a_positive_integer() {
        for (value, expected) in [
            (None, false),
            (Some(-1.0), false),
            (Some(0.75), false),
            (Some(1.75), true),
        ] {
            let properties = value
                .into_iter()
                .map(|v| float_prop("Attr_Render_BeforeClump", v))
                .collect();
            let EftObjectKind::Particle(spec) =
                decode_oxn_object(&node("RtkPrtStdAtomicObject", properties, vec![])).kind
            else {
                panic!("expected a RtkPrtStdAtomicObject");
            };
            assert_eq!(spec.render_before_clump, expected);
        }
    }

    #[test]
    fn strip_billboard_and_sequence_render_last_default_on_and_require_a_positive_value() {
        for (value, expected) in [
            (None, true),
            (Some(-1), false),
            (Some(0), false),
            (Some(2), true),
        ] {
            let properties = || {
                value
                    .into_iter()
                    .map(|value| integer("Attr_Render_Last", value))
                    .collect()
            };
            let EftObjectKind::Strip(strip) =
                decode_oxn_object(&node("StripObject", properties(), vec![])).kind
            else {
                panic!("expected a StripObject");
            };
            let EftObjectKind::Billboard(billboard) =
                decode_oxn_object(&node("BillBordObject", properties(), vec![])).kind
            else {
                panic!("expected a BillBordObject");
            };
            let EftObjectKind::SequenceAnim(sequence) =
                decode_oxn_object(&node("SequnceAnimObject", properties(), vec![])).kind
            else {
                panic!("expected a SequnceAnimObject");
            };
            assert_eq!(strip.render_last, expected);
            assert_eq!(billboard.render_last, expected);
            assert_eq!(sequence.render_last, expected);
        }
    }

    #[test]
    fn billboards_and_sequence_animation_axis_flags_require_a_positive_integer() {
        for (value, expected) in [(-1.0, false), (0.75, false), (1.75, true)] {
            let EftObjectKind::Billboard(spec) = decode_oxn_object(&node(
                "BillBordObject",
                vec![float_prop("Attr_BillBord_AxisBillbord", value)],
                vec![],
            ))
            .kind
            else {
                panic!("expected a BillBord object");
            };
            assert_eq!(spec.axis_billboard, expected);
            let EftObjectKind::SequenceAnim(spec) = decode_oxn_object(&node(
                "SequnceAnimObject",
                vec![float_prop("Attr_SequenceAnim_AxisBillbord", value)],
                vec![],
            ))
            .kind
            else {
                panic!("expected a SequenceAnim object");
            };
            assert_eq!(spec.axis_billboard, expected);
        }
    }

    #[test]
    fn billboard_reads_native_geometry_and_draw_properties() {
        let EftObjectKind::Billboard(spec) = decode_oxn_object(&node(
            "BillBordObject",
            vec![
                integer("Attr_BillBord_Width", 32),
                float_prop("Attr_BillBord_Height", 15.5),
                integer("Attr_BillBord_Scale_Width", 2),
                float_prop("Attr_BillBord_Scale_Height", -0.75),
                integer("Attr_BillBord_Position_x", -12),
                float_prop("Attr_BillBord_Position_y", 3.5),
                float_prop("Attr_BillBord_Position_Z", 99.0),
                integer("Attr_BillBord_Rotate_x", -30),
                float_prop("Attr_BillBord_Rotate_y", 90.0),
                integer("Attr_BillBord_Color_Red", -1),
                integer("Attr_BillBord_Color_Green", 257),
                integer("Attr_BillBord_Color_Blue", 384),
                float_prop("Attr_BillBord_Color_Alpha", 511.5),
                integer("Attr_Auto_AlphaBlend", -1),
                float_prop("Attr_Render_Last", 0.9),
            ],
            vec![],
        ))
        .kind
        else {
            panic!("expected a BillBordObject");
        };
        assert_eq!([spec.width, spec.height], [32.0, 15.5]);
        assert_eq!([spec.scale_width, spec.scale_height], [2.0, -0.75]);
        assert_eq!(spec.position, [-12.0, 3.5, 0.0]);
        assert_eq!(spec.rotate, [-30.0, 0.0, 0.0]);
        assert_eq!(spec.color_rgba, [255, 1, 128, 255]);
        assert!(!spec.alpha_blend);
        assert!(!spec.render_last);
    }

    #[test]
    fn billboard_center_defaults_on_and_uses_the_converted_integer() {
        for (properties, bottom_anchored) in [
            (vec![], false),
            (vec![float_prop("Attr_Center", 1.75)], false),
            (vec![float_prop("Attr_Center", 0.75)], true),
            (vec![integer("Attr_Center", -1)], true),
        ] {
            let EftObjectKind::Billboard(spec) =
                decode_oxn_object(&node("BillBordObject", properties, vec![])).kind
            else {
                panic!("expected a BillBordObject");
            };
            assert_eq!(spec.bottom_anchored, bottom_anchored);
        }
    }

    #[test]
    fn rump_shadow_preserves_native_limits_and_defaults() {
        for (properties, expected) in [
            (vec![], (24.0, 0.5, 5, false)),
            (
                vec![
                    float_prop("Attr_Task_RumpShadow_Fps", 100.0),
                    float_prop("Attr_Task_RumpShadow_Life", 10.0),
                    float_prop("Attr_Task_RumpShadow_MaxCount", 40.75),
                    integer("Attr_Task_RumpShadow_CheckChange", 1),
                ],
                (100.0, 10.0, 40, true),
            ),
            (
                vec![
                    float_prop("Attr_Task_RumpShadow_Fps", 0.0),
                    float_prop("Attr_Task_RumpShadow_Life", 0.0),
                    integer("Attr_Task_RumpShadow_MaxCount", -1),
                    integer("Attr_Task_RumpShadow_CheckChange", -1),
                ],
                (24.0, 0.0, 0, false),
            ),
            (
                vec![float_prop("Attr_Task_RumpShadow_MaxCount", 0.75)],
                (24.0, 0.5, 0, false),
            ),
        ] {
            let EftTaskKind::RumpShadow {
                fps,
                life,
                max_count,
                check_change,
            } = decode_task(0, &node("RumpShahdowTask", properties, vec![])).kind
            else {
                panic!("expected a RumpShahdowTask");
            };
            assert_eq!((fps, life, max_count, check_change), expected);
        }
    }

    #[test]
    fn strip_reads_original_defaults_for_omitted_geometry_and_color() {
        let EftObjectKind::Strip(spec) =
            decode_oxn_object(&node("StripObject", vec![], vec![])).kind
        else {
            panic!("expected a StripObject");
        };
        assert_eq!(spec.scale, [0.0; 3]);
        assert_eq!(spec.color_rgba, [0; 4]);
        assert!(spec.cylinder_creator && !spec.straight_creator);
        assert_eq!(spec.cylinder_top_radius, 5.0);
    }

    #[test]
    fn strip_accepts_mixed_numbers_and_keeps_color_low_bytes() {
        let EftObjectKind::Strip(spec) = decode_oxn_object(&node(
            "StripObject",
            vec![
                integer("Attr_Strip_Wdith", 24),
                float_prop("Attr_Strip_Height", 7.5),
                integer("Attr_Strip_Position_x", -12),
                float_prop("Attr_Strip_Position_Y", 99.0),
                integer("Attr_Strip_Rotate_z", -30),
                integer("Attr_Strip_Scale_y", 2),
                integer("Attr_Strip_Vertex_Col_Red", -1),
                integer("Attr_Strip_Vertex_Col_Green", 257),
                integer("Attr_Strip_Vertex_Col_Blue", 384),
                float_prop("Attr_Strip_Vertex_Col_Alpha", 258.5),
                integer("Attr_Auto_AlphaBlend", -1),
                float_prop("Attr_Render_Last", 0.9),
                float_prop("Attr_Strip_Cylinder_Creator", 0.9),
                float_prop("Attr_Strip_Straight_Creator", 1.9),
                integer("Attr_Strip_Cylinder_BRadius", 9),
                float_prop("Attr_Strip_Cylinder_Loop_Numb", 3.9),
            ],
            vec![],
        ))
        .kind
        else {
            panic!("expected a StripObject");
        };
        assert_eq!([spec.width, spec.height], [24.0, 7.5]);
        assert_eq!(spec.position, [-12.0, 0.0, 0.0]);
        assert_eq!(spec.rotate, [0.0, 0.0, -30.0]);
        assert_eq!(spec.scale, [0.0, 2.0, 0.0]);
        assert_eq!(spec.color_rgba, [255, 1, 128, 2]);
        assert!(!spec.alpha_blend && !spec.render_last);
        assert!(!spec.cylinder_creator && spec.straight_creator);
        assert_eq!(
            (spec.cylinder_bottom_radius, spec.cylinder_loop_count),
            (9.0, 3)
        );
    }

    #[test]
    fn static_strip_reads_native_origin_cull_and_flip() {
        let EftObjectKind::Strip(spec) = decode_oxn_object(&node(
            "StripObject",
            vec![
                integer("Attr_Center", 0),
                integer("Attr_Strip_Straight_Creator", 1),
                integer("Attr_Strip_FlipUV", -1),
                integer("Attr_Strip_Cullmode", 2),
            ],
            vec![],
        ))
        .kind
        else {
            panic!("expected a StripObject");
        };
        assert!(spec.straight_creator && spec.bottom_anchored);
        assert!(!spec.flip_uv && spec.straight_atlas.is_none());
        assert_eq!(spec.cull_mode, 2);
    }

    #[test]
    fn sequence_animation_defaults_to_center_and_requires_a_positive_center_flag() {
        for (properties, bottom_anchored) in [
            (vec![], false),
            (vec![integer("Attr_Center", 1)], false),
            (vec![integer("Attr_Center", 0)], true),
            (vec![integer("Attr_Center", -1)], true),
            (vec![float_prop("Attr_Center", 0.75)], true),
        ] {
            let EftObjectKind::SequenceAnim(spec) =
                decode_oxn_object(&node("SequnceAnimObject", properties, vec![])).kind
            else {
                panic!("expected a SequenceAnim object");
            };
            assert_eq!(spec.bottom_anchored, bottom_anchored);
        }
    }

    #[test]
    fn sequence_animation_reads_mixed_geometry_types_and_exact_axis_keys() {
        let EftObjectKind::SequenceAnim(spec) = decode_oxn_object(&node(
            "SequnceAnimObject",
            vec![
                integer("Attr_SequenceAnim_SubTexWidth", 32),
                float_prop("Attr_SequenceAnim_SubTexHeight", 64.5),
                integer("Attr_SequenceAnim_Scale_SubTexWidth", 2),
                float_prop("Attr_SequenceAnim_Scale_SubTexHeight", -0.75),
                integer("Attr_SequenceAnim_Position_X", -12),
                float_prop("Attr_SequenceAnim_Position_x", 99.0),
                float_prop("Attr_SequenceAnim_Position_Y", 3.5),
                float_prop("Attr_SequenceAnim_Position_z", 99.0),
                integer("Attr_SequenceAnim_Rotate_x", -30),
                float_prop("Attr_SequenceAnim_Rotate_y", 60.0),
                float_prop("Attr_SequenceAnim_Rotate_z", 90.0),
            ],
            vec![],
        ))
        .kind
        else {
            panic!("expected a SequenceAnim object");
        };
        assert_eq!(spec.position, [-12.0, 3.5, 0.0]);
        assert_eq!(spec.rotate, [-30.0, 0.0, 0.0]);
        assert_eq!([spec.sub_tex_width, spec.sub_tex_height], [32.0, 64.5]);
        assert_eq!([spec.scale_width, spec.scale_height], [2.0, -0.75]);
    }

    #[test]
    fn sequence_animation_preserves_subpixel_and_signed_dimensions() {
        for (width, height) in [(0.5, 0.25), (-5.0, -4.0), (0.0, 0.0)] {
            let EftObjectKind::SequenceAnim(spec) = decode_oxn_object(&node(
                "SequnceAnimObject",
                vec![
                    float_prop("Attr_SequenceAnim_SubTexWidth", width),
                    float_prop("Attr_SequenceAnim_SubTexHeight", height),
                ],
                vec![],
            ))
            .kind
            else {
                panic!("expected a SequenceAnim object");
            };
            assert_eq!([spec.sub_tex_width, spec.sub_tex_height], [width, height]);
        }
    }

    #[test]
    fn decode_position_reads_mixed_values_and_positive_converted_flags() {
        for (flag, enabled) in [(1.75, true), (0.75, false), (-1.0, false)] {
            let task = decode_task(
                0,
                &node(
                    "PositionTask",
                    vec![
                        float_prop("Attr_Task_Position_Face_Target", flag),
                        float_prop("Attr_Task_Position_Rollback", flag),
                        float_prop("Attr_Task_Position_Result", flag),
                        float_prop("Attr_Add_Vel", flag),
                        integer("Attr_Task_Position_x", -5),
                        float_prop("Attr_Task_Position_Y", 99.0),
                        integer("Attr_Add_Vel_z", -8),
                        integer("Attr_Task_Position_Rot_Fixed_x", 45),
                        integer("Attr_Task_Position_Pos_Bias_y", -3),
                        float_prop("Attr_Task_Position_Rot_Bias_z", 12.0),
                        integer("Attr_Task_Position_Time_Bias", -2),
                        float_prop("Attr_Time_Interval", 0.25),
                        integer("Attr_Time_Interval2", 3),
                    ],
                    vec![],
                ),
            );
            let EftTaskKind::Position {
                target,
                end_velocity,
                modifiers,
                rollback,
                time_bias,
                interval,
                interval2,
                is_absolute_target,
            } = task.kind
            else {
                panic!("expected a Position task");
            };
            assert_eq!(modifiers.face_target, enabled);
            assert_eq!(rollback, enabled);
            assert_eq!(is_absolute_target, enabled);
            assert_eq!(target, [-5.0, 0.0, 0.0]);
            assert_eq!(end_velocity, enabled.then_some([0.0, 0.0, -8.0]));
            assert_eq!((time_bias, interval, interval2), (-2.0, 0.25, 3.0));
            assert_eq!(modifiers.fixed_rotation, [45.0, 0.0, 0.0]);
            assert_eq!(modifiers.position_bias, [0.0, -3.0, 0.0]);
            assert_eq!(modifiers.rotation_bias, [0.0, 0.0, 12.0]);
        }
    }

    #[test]
    fn task_bindings_convert_numeric_ids_without_retargeting_invalid_indices() {
        let bindings = [
            vec![],
            vec![float_prop("TaskId", 1.75)],
            vec![float_prop("TaskId", -1.75)],
            vec![integer("TaskId", 2)],
        ]
        .map(|properties| node("TASK", properties, vec![]));
        let effect = node(
            "Effect",
            vec![],
            vec![
                node(
                    "OxnList",
                    vec![],
                    vec![
                        node("CameraObject", vec![], vec![]),
                        node("BillBordObject", vec![], vec![]),
                    ],
                ),
                node("TaskList", vec![], Vec::from(bindings)),
                node(
                    "TaskParamList",
                    vec![],
                    (0..4)
                        .map(|i| {
                            node(
                                "ShowobjTask",
                                vec![integer("Attr_Task_Wait_Time", i)],
                                vec![],
                            )
                        })
                        .collect(),
                ),
            ],
        );
        let decoded = decode_effect_node(&effect);
        let bindings: Vec<_> = decoded
            .tasks
            .iter()
            .map(|task| (task.object_index, task.wait_time))
            .collect();
        assert_eq!(bindings, [(0, 0.0), (1, 1.0)]);
    }

    #[test]
    fn native_integer_fields_keep_the_low_word_of_a_truncated_float() {
        for (value, expected) in [
            (2_147_483_648.0, i32::MIN),
            (-2_147_483_904.0, 2_147_483_392),
            (4_294_967_808.0, 512),
            (f32::MAX, 0),
            (f32::INFINITY, 0),
            (f32::NAN, 0),
        ] {
            let task = decode_task(
                0,
                &node(
                    "ShowobjTask",
                    vec![float_prop("Attr_Task_Wait_Mode", value)],
                    vec![],
                ),
            );
            assert_eq!(task.wait_mode, expected, "{value}");
        }
    }

    #[test]
    fn task_clock_reads_mixed_numeric_fields_with_zero_defaults() {
        for (properties, expected) in [
            (vec![], (0, 0.0, 0.0)),
            (
                vec![
                    float_prop("Attr_Task_Wait_Mode", 2.75),
                    integer("Attr_Task_Wait_Time", -3),
                    integer("Attr_Task_Expect_Time", 4),
                ],
                (2, -3.0, 4.0),
            ),
            (
                vec![
                    integer("Attr_Task_Wait_Mode", 1),
                    float_prop("Attr_Task_Wait_Time", -1.25),
                    integer("Attr_Task_Expect_Time", -2),
                ],
                (1, -1.25, -2.0),
            ),
        ] {
            let task = decode_task(0, &node("ShowobjTask", properties, vec![]));
            assert_eq!((task.wait_mode, task.wait_time, task.expect_time), expected);
        }
    }

    #[test]
    fn timing_inheritance_converts_flags_and_follows_admitted_tasks() {
        let params = |class, flag, (mode, wait, expect)| {
            node(
                class,
                vec![
                    integer("Attr_Task_Wait_Mode", mode),
                    float_prop("Attr_Task_Wait_Time", wait),
                    float_prop("Attr_Task_Expect_Time", expect),
                    float_prop("Attr_Inherit_Pre_Task", flag),
                    float_prop("Attr_Task_Position_y", 42.0),
                ],
                vec![],
            )
        };
        let inherited = (1, 0.25, 0.75);
        let authored = (2, 3.0, 4.0);
        let mut tasks = vec![
            params("PositionTask", 1.75, inherited),
            params("PositionTask", 0.0, (3, 2.0, 2.0)),
        ];
        tasks.extend(
            [
                "PositionTask",
                "ChangeColorTask",
                "DecressTask",
                "PlayEffectTask",
                "RevoluteTask",
                "RotateTask",
                "ScaleTask",
                "TrackTask",
                "WobbleTask",
            ]
            .map(|class| params(class, 1.75, authored)),
        );
        tasks.push(params("PositionTask", 0.75, authored));
        tasks.push(params("ShowobjTask", 1.75, (3, 5.0, 6.0)));
        let bindings = (0..tasks.len())
            .map(|i| node("TASK", vec![integer("TaskId", i32::from(i == 1))], vec![]))
            .collect();
        let bytes = encode(&[node(
            "Effect",
            vec![],
            vec![
                node(
                    "OxnList",
                    vec![],
                    vec![
                        node("CameraObject", vec![], vec![]),
                        node("ClumpObject", vec![integer("Attr_Dumy", 1)], vec![]),
                    ],
                ),
                node("TaskList", vec![], bindings),
                node("TaskParamList", vec![], tasks),
            ],
        )]);
        let effect = EftFile::read(&bytes).unwrap().decode();
        let timing = |task: &EftTask| (task.wait_mode, task.wait_time, task.expect_time);
        assert_eq!(timing(&effect.tasks[0]), inherited);
        assert_eq!(timing(&effect.tasks[1]), (3, 2.0, 2.0));
        assert_eq!(effect.tasks[1].object_index, 1);
        for task in &effect.tasks[2..11] {
            assert_eq!(timing(task), inherited);
        }
        assert!(matches!(
            effect.tasks[2].kind,
            EftTaskKind::Position {
                target: [_, 42.0, _],
                ..
            }
        ));
        assert_eq!(timing(&effect.tasks[11]), authored);
        assert_eq!(timing(&effect.tasks[12]), (3, 5.0, 6.0));

        let scheduled = effect.scheduled_tasks();
        assert_eq!(scheduled.len(), 12);
        assert_eq!(scheduled[0].start_time, 0.25);
        assert_eq!(
            (scheduled[1].start_time, scheduled[1].end_time),
            (1.25, 2.0)
        );
        assert_eq!(scheduled[9].end_time, 10.0);
    }

    #[test]
    fn nominal_boundaries_follow_list_predecessor_not_object_or_longest_task() {
        let task = |object_index, wait_mode, wait_time, expect_time| EftTask {
            object_index,
            wait_mode,
            wait_time,
            expect_time,
            kind: EftTaskKind::ShowObj,
        };
        let effect = EftEffect {
            objects: vec![
                EftObject {
                    label: "first".into(),
                    kind: EftObjectKind::Camera(EftCamera::default()),
                },
                EftObject {
                    label: "second".into(),
                    kind: EftObjectKind::Camera(EftCamera::default()),
                },
            ],
            tasks: vec![
                task(0, 2, 0.0, 10.0),
                task(1, 2, 0.25, 0.5),
                task(0, 1, 0.25, 0.0),
                task(1, 3, 100.0, 0.0),
            ],
            ..Default::default()
        };
        let scheduled = effect.scheduled_tasks();
        assert_eq!(scheduled[2].start_time, 1.0);
        assert_eq!(scheduled[3].start_time, 0.0);
    }
}
