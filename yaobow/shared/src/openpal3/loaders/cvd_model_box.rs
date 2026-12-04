use anyhow::{Context, Result, bail, ensure};
use fileformats::pal3::cvd as raw;
use radiance::math::{Mat44, Vec3};

use crate::openpal3::scene::{ScriptMeshBounds, ScriptPathBox};

pub(super) fn cached_box(nodes: &[raw::CvdModelNode]) -> Result<ScriptPathBox> {
    let root = root_frame();
    let mut meshes = Vec::new();
    collect_meshes(nodes, root, &mut meshes)?;
    ScriptPathBox::from_mesh_bounds(root, &meshes)
}

fn root_frame() -> Mat44 {
    let radians = -90_f64 * 0.017_453_292_f32 as f64;
    let (sin, cos) = radians.sin_cos();
    let mut root = Mat44::new_identity();
    root[1][1] = cos as f32;
    root[2][2] = cos as f32;
    root[1][2] = -sin as f32;
    root[2][1] = sin as f32;
    root
}

fn collect_meshes(
    nodes: &[raw::CvdModelNode],
    root: Mat44,
    meshes: &mut Vec<ScriptMeshBounds>,
) -> Result<()> {
    for node in nodes {
        if let Some(model) = &node.model {
            let mut transform = root;
            let keys = model
                .position_keyframes
                .as_ref()
                .context("PAL3 cached CVD box requires a position track")?;
            let (frame, _) = start_pair(&keys.frames, |frame| frame.timestamp)?;
            let offset = match keys.version {
                1 => 6,
                2 => 7,
                3 => 1,
                _ => bail!("Unsupported PAL3 cached CVD position track"),
            };
            let position: [f32; 3] = std::array::from_fn(|axis| frame.unknown[offset + axis]);
            for row in 0..3 {
                transform[row][3] = ((position[2] as f64 * transform[row][2] as f64
                    + position[1] as f64 * transform[row][1] as f64)
                    + position[0] as f64 * transform[row][0] as f64
                    + transform[row][3] as f64) as f32;
            }
            scale(&mut transform, [model.scale_factor; 3]);

            let keys = model
                .rotation_keyframes
                .as_ref()
                .context("PAL3 cached CVD box requires a rotation track")?;
            let (frame, next) = start_pair(&keys.frames, |frame| frame.timestamp)?;
            let rotation = match keys.version {
                2 | 3 => sample_quaternion(
                    std::array::from_fn(|axis| frame.unknown[1 + axis]),
                    next.map(|frame| std::array::from_fn(|axis| frame.unknown[1 + axis])),
                ),
                _ => bail!("Unsupported PAL3 cached CVD axis-angle track"),
            };
            rotate(&mut transform, rotation);

            let keys = model
                .scale_keyframes
                .as_ref()
                .context("PAL3 cached CVD box requires a scale track")?;
            let (frame, next) = start_pair(&keys.frames, |frame| frame.timestamp)?;
            let (axes, orientation) = match keys.version {
                1 => (6, 9),
                2 => (7, 10),
                3 => (1, 4),
                _ => bail!("Unsupported PAL3 cached CVD scale track"),
            };
            let orientation = sample_quaternion(
                std::array::from_fn(|axis| frame.unknown[orientation + axis]),
                next.map(|frame| std::array::from_fn(|axis| frame.unknown[orientation + axis])),
            );
            let axes = std::array::from_fn(|axis| frame.unknown[axes + axis]);
            rotate(&mut transform, orientation);
            scale(&mut transform, axes);
            rotate(
                &mut transform,
                [
                    -orientation[0],
                    -orientation[1],
                    -orientation[2],
                    orientation[3],
                ],
            );

            let mut vertices = model.mesh.frames.iter().flatten();
            let first = vertices.next().ok_or_else(|| {
                anyhow::anyhow!("PAL3 cached CVD box requires source-mesh vertices")
            })?;
            let (mut min, mut max) = (first.position, first.position);
            for vertex in std::iter::once(first).chain(vertices) {
                ensure!(
                    vertex.position.iter().all(|value| value.is_finite()),
                    "Invalid PAL3 cached CVD source vertices"
                );
                for axis in 0..3 {
                    min[axis] = min[axis].min(vertex.position[axis]);
                    max[axis] = max[axis].max(vertex.position[axis]);
                }
            }
            meshes.push(ScriptMeshBounds {
                transform,
                min: Vec3::new(min[0], min[1], min[2]),
                max: Vec3::new(max[0], max[1], max[2]),
            });
        }
        // The original CVD loader attaches every decoded node directly to its root.
        collect_meshes(&node.children, root, meshes)?;
    }
    Ok(())
}

fn start_pair<T>(frames: &[T], timestamp: impl Fn(&T) -> f32) -> Result<(&T, Option<&T>)> {
    let first = timestamp(frames.first().context("Empty PAL3 cached CVD track")?);
    ensure!(
        first.is_finite()
            && frames
                .iter()
                .all(|frame| (timestamp(frame) - first).is_finite())
            && frames
                .windows(2)
                .all(|pair| timestamp(&pair[0]) <= timestamp(&pair[1])),
        "Invalid PAL3 cached CVD timestamps"
    );
    if let Some(index) = frames
        .iter()
        .position(|frame| timestamp(frame) - first > 0.)
    {
        Ok((&frames[index - 1], Some(&frames[index])))
    } else {
        Ok((frames.last().unwrap(), None))
    }
}

fn sample_quaternion(first: [f32; 4], next: Option<[f32; 4]>) -> [f32; 4] {
    let Some(next) = next else { return first };
    let dot = extended_dot(
        std::array::from_fn(|axis| first[3 - axis]),
        std::array::from_fn(|axis| next[3 - axis]),
    );
    let weight = if 1. - dot.abs() as f64 > 1e-5 {
        // Even at t=0, native Slerp mixes spilled and unspilled degree angles.
        let degrees = (dot.abs() as f64).acos() * 57.295_776_f32 as f64;
        let denominator = (degrees * 0.017_453_292_f32 as f64).sin() as f32;
        (degrees as f32 as f64 * 0.017_453_292_f32 as f64).sin() / denominator as f64
    } else {
        1.
    };
    std::array::from_fn(|axis| {
        let second = if dot < 0. { -next[axis] } else { next[axis] };
        (first[axis] as f64 * weight + second as f64 * 0.) as f32
    })
}

fn scale(transform: &mut Mat44, axes: [f32; 3]) {
    for column in 0..3 {
        for row in 0..3 {
            transform[row][column] *= axes[column];
        }
    }
}

fn rotate(transform: &mut Mat44, quaternion: [f32; 4]) {
    let [x, y, z, w] = quaternion.map(f64::from);
    let w = -w;
    let xx = (2. * x * x) as f32 as f64;
    let yy = (2. * y * y) as f32 as f64;
    let zz = (2. * z * z) as f32 as f64;
    let xy = (2. * x * y) as f32 as f64;
    let xz = (2. * x * z) as f32 as f64;
    let yz = (2. * y * z) as f32 as f64;
    let (wx, wy, wz) = (2. * x * w, 2. * y * w, 2. * z * w);
    let mut rotation = Mat44::new_identity();
    rotation[0][0] = extended_dot([1., -yy as f32, -zz as f32, 0.], [1.; 4]);
    rotation[1][1] = extended_dot([1., -xx as f32, -zz as f32, 0.], [1.; 4]);
    // The original quaternion conversion spills 1-xx before the final diagonal.
    rotation[2][2] = ((1. - xx) as f32 as f64 - yy) as f32;
    rotation[1][0] = (xy + wz) as f32;
    rotation[2][0] = (xz - wy) as f32;
    rotation[0][1] = (xy - wz) as f32;
    rotation[2][1] = (yz + wx) as f32;
    rotation[0][2] = (xz + wy) as f32;
    rotation[1][2] = (yz - wx) as f32;
    let previous = *transform;
    for row in 0..4 {
        for column in 0..4 {
            transform[row][column] =
                extended_dot(previous[row], std::array::from_fn(|k| rotation[k][column]));
        }
    }
}

// LeftRotate keeps each dot-product accumulator at x87's 64-bit precision.
fn extended_dot(a: [f32; 4], b: [f32; 4]) -> f32 {
    let (mut significand, mut exponent) = (0_i128, 0_i32);
    for (a, b) in a.into_iter().zip(b) {
        let product = a as f64 * b as f64;
        if !product.is_finite() {
            return f32::NAN;
        }
        if product == 0. {
            continue;
        }
        let bits = product.to_bits();
        let mut term = (((bits & ((1_u64 << 52) - 1)) | (1_u64 << 52)) as i128) << 11;
        if product.is_sign_negative() {
            term = -term;
        }
        let term_exponent = ((bits >> 52) & 0x7ff) as i32 - 1023 - 63;
        if significand == 0 {
            (significand, exponent) = (term, term_exponent);
            continue;
        }
        let common = exponent.max(term_exponent);
        let sum = align_extended(significand, common - exponent)
            + align_extended(term, common - term_exponent);
        if sum == 0 {
            (significand, exponent) = (0, 0);
            continue;
        }
        let shift = 128 - sum.unsigned_abs().leading_zeros() as i32 - 64;
        let magnitude = if shift > 0 {
            round_shift(sum.unsigned_abs(), shift as u32)
        } else {
            sum.unsigned_abs() << -shift
        };
        exponent = common - 3 + shift;
        let (magnitude, carry) = if magnitude >= 1_u128 << 64 {
            (magnitude >> 1, 1)
        } else {
            (magnitude, 0)
        };
        exponent += carry;
        significand = if sum < 0 {
            -(magnitude as i128)
        } else {
            magnitude as i128
        };
    }
    if significand == 0 {
        return 0.;
    }
    let target = (exponent + 40).max(-149);
    let magnitude = round_shift(significand.unsigned_abs(), (target - exponent) as u32);
    let value = magnitude as f64 * 2_f64.powi(target);
    (if significand < 0 { -value } else { value }) as f32
}

fn align_extended(value: i128, distance: i32) -> i128 {
    if distance <= 3 {
        return value << (3 - distance);
    }
    let shift = (distance - 3) as u32;
    let magnitude = value.unsigned_abs();
    let jammed = if shift >= 128 {
        u128::from(magnitude != 0)
    } else {
        (magnitude >> shift) | u128::from(magnitude & ((1_u128 << shift) - 1) != 0)
    };
    if value < 0 {
        -(jammed as i128)
    } else {
        jammed as i128
    }
}

fn round_shift(value: u128, shift: u32) -> u128 {
    if shift == 0 {
        return value;
    }
    if shift >= 128 {
        return 0;
    }
    let quotient = value >> shift;
    let remainder = value & ((1_u128 << shift) - 1);
    let half = 1_u128 << (shift - 1);
    quotient + u128::from(remainder > half || remainder == half && quotient & 1 != 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quaternion_dot_retains_native_extended_cancellation() {
        let a = [3212800892, 871377549, 3179678293, 1041305242].map(f32::from_bits);
        let b = [3179678293, 3008993704, 1065317244, 0].map(f32::from_bits);
        assert_eq!(extended_dot(a, b).to_bits(), 2815173696);
    }

    #[test]
    fn zero_time_slerp_still_applies_native_spilled_angle_weight() {
        let first = [3207922930, 856146875, 856146874, 1060439284].map(f32::from_bits);
        let next = [3207885897, 3177491436, 1030007802, 1060402251].map(f32::from_bits);
        assert_eq!(
            sample_quaternion(first, Some(next)).map(f32::to_bits),
            [3207922929, 856146874, 856146873, 1060439283]
        );
    }

    #[test]
    fn empty_model_keeps_native_root_rotation_without_axis_swapping_sizes() {
        let empty = cached_box(&[]).unwrap();
        assert_eq!([empty.size.x, empty.size.y, empty.size.z], [0.; 3]);
        assert_eq!(empty.transform[1][1].to_bits(), 0x32510b46);
        assert_eq!(empty.transform[1][2], 1.);
        assert_eq!(empty.transform[2][1], -1.);
    }

    #[test]
    #[ignore = "requires PAL3_CVD_CACHE_ORACLE from the local original CVD loader"]
    fn cached_model_boxes_match_original_loading_and_reset() {
        let path = std::env::var("PAL3_CVD_CACHE_ORACLE").unwrap();
        let oracle: serde_json::Value =
            serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        for case in oracle["cases"].as_array().unwrap() {
            for (index, control) in case["rotations"].as_array().unwrap().iter().enumerate() {
                let mut transform = Mat44::new_zero();
                for row in 0..4 {
                    for col in 0..4 {
                        transform[row][col] = f32::from_bits(
                            control["before"][col * 4 + row].as_u64().unwrap() as u32,
                        );
                    }
                }
                rotate(
                    &mut transform,
                    std::array::from_fn(|axis| {
                        f32::from_bits(control["quaternion"][axis].as_u64().unwrap() as u32)
                    }),
                );
                for row in 0..4 {
                    for col in 0..4 {
                        assert_eq!(
                            transform[row][col].to_bits(),
                            control["after"][col * 4 + row].as_u64().unwrap() as u32,
                            "{} rotation {index}[{row}][{col}]",
                            case["asset"]
                        );
                    }
                }
            }
            let source: Vec<u8> = case["source"]
                .as_array()
                .unwrap()
                .iter()
                .map(|byte| byte.as_u64().unwrap() as u8)
                .collect();
            let file = raw::read_cvd(&mut source.as_slice()).unwrap();
            let loaded =
                super::super::cvd_loader::cvd_load_from_reader(&mut source.as_slice(), false)
                    .unwrap();
            let model = loaded.script_box.unwrap();
            for row in 0..4 {
                for col in 0..4 {
                    assert_eq!(
                        model.transform[row][col].to_bits(),
                        case["matrix"][col * 4 + row].as_u64().unwrap() as u32,
                        "{} matrix[{row}][{col}]",
                        case["asset"]
                    );
                }
            }
            for (axis, value) in [model.size.x, model.size.y, model.size.z]
                .iter()
                .enumerate()
            {
                assert_eq!(
                    value.to_bits(),
                    case["size"][axis].as_u64().unwrap() as u32,
                    "{} size[{axis}]",
                    case["asset"]
                );
            }
            let mut meshes = Vec::new();
            collect_meshes(&file.models, root_frame(), &mut meshes).unwrap();
            let nodes: Vec<_> = case["nodes"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|node| node["has_model"].as_bool().unwrap())
                .collect();
            assert_eq!(meshes.len(), nodes.len());
            for (mesh, node) in meshes.iter().zip(nodes) {
                for row in 0..4 {
                    for col in 0..4 {
                        assert_eq!(
                            mesh.transform[row][col].to_bits(),
                            node["matrix"][col * 4 + row].as_u64().unwrap() as u32,
                            "{} node matrix[{row}][{col}]",
                            case["asset"]
                        );
                    }
                }
            }
        }
    }
}
