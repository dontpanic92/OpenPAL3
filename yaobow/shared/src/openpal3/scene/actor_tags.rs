use anyhow::{Result, ensure};
use fileformats::mv3::{MV3_TICKS_PER_SECOND, Mv3UnknownDataInFile};
use radiance::math::{Mat44, Quaternion};

struct Key {
    tick: u32,
    position: [f32; 3],
    rotation: [f32; 4],
}

pub(super) struct ActorTags(Vec<(String, Vec<Key>)>);

impl ActorTags {
    pub fn decode(tags: &[Mv3UnknownDataInFile]) -> Result<Self> {
        let mut tracks = Vec::with_capacity(tags.len());
        for tag in tags {
            let end = tag
                .unknown0
                .iter()
                .position(|&byte| byte == 0)
                .unwrap_or(tag.unknown0.len());
            let name = std::str::from_utf8(&tag.unknown0[..end])?;
            ensure!(!name.is_empty(), "Empty MV3 tag name");
            let keys: Vec<_> = tag
                .unknown2
                .iter()
                .map(|key| Key {
                    // This word is an integer timestamp, not a floating-point value.
                    tick: key[0].to_bits(),
                    position: key[1..4].try_into().unwrap(),
                    rotation: key[4..8].try_into().unwrap(),
                })
                .collect();
            ensure!(
                keys.len() >= 2
                    && keys[0].tick == 0
                    && keys.windows(2).all(|pair| pair[0].tick < pair[1].tick)
                    && keys.iter().all(|key| {
                        key.position
                            .iter()
                            .chain(&key.rotation)
                            .all(|n| n.is_finite())
                    }),
                "Unsupported MV3 tag keys: {name}"
            );
            tracks.push((name.to_owned(), keys));
        }
        Ok(Self(tracks))
    }

    pub fn sample(&self, name: &str, seconds: f32) -> Option<Mat44> {
        if !seconds.is_finite() || seconds < 0. {
            return None;
        }
        self.sample_tick(
            name,
            (f64::from(seconds) * f64::from(MV3_TICKS_PER_SECOND)).round() as u32,
        )
    }

    fn sample_tick(&self, name: &str, tick: u32) -> Option<Mat44> {
        let keys = &self.0.iter().find(|(tag, _)| tag == name)?.1;
        // Native 0x1000ada0 wraps by the final tag key even for a one-shot body.
        let tick = tick % keys.last()?.tick;
        let next = keys.partition_point(|key| key.tick <= tick);
        let (from, to) = (&keys[next - 1], &keys[next]);
        let fraction = (f64::from(tick - from.tick) / f64::from(to.tick - from.tick)) as f32;
        let mut rotation = interpolate(from.rotation, to.rotation, fraction);
        rotation.w = -rotation.w;
        let mut matrix = super::msh_actor::rotation_matrix(rotation);
        for row in 0..3 {
            // MV3 body vertices reflect X/Z; POL weapon vertices do not.
            // Left-multiply the native tag matrix, rather than conjugating it.
            let sign = if row == 1 { 1. } else { -1. };
            for col in 0..3 {
                matrix[row][col] *= sign;
            }
            matrix[row][3] = sign
                * (f64::from(from.position[row]) * (1. - f64::from(fraction))
                    + f64::from(to.position[row]) * f64::from(fraction)) as f32;
        }
        Some(matrix)
    }
}

fn interpolate(from: [f32; 4], to: [f32; 4], fraction: f32) -> Quaternion {
    let from = from.map(f64::from);
    let mut to = to.map(f64::from);
    let mut dot = (0..4).rev().map(|i| from[i] * to[i]).sum::<f64>() as f32;
    if dot < 0. {
        dot = -dot;
        for value in &mut to {
            *value = -*value;
        }
    }
    let fraction = f64::from(fraction);
    // The native helper preserves quaternion lengths and uses degree-based trig.
    let (a, b) = if 1. - f64::from(dot) > 1e-5 {
        let degrees = (f64::from(dot).acos() * f64::from(57.295776_f32)) as f32;
        let radians = f64::from(degrees) * f64::from(0.017453292_f32);
        let denominator = f64::from(radians.sin() as f32);
        (
            ((1. - fraction) * radians).sin() / denominator,
            (fraction * radians).sin() / denominator,
        )
    } else {
        (1. - fraction, fraction)
    };
    let [x, y, z, w] = std::array::from_fn(|i| (from[i] * a + to[i] * b) as f32);
    Quaternion::new(x, y, z, w)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(keys: &[(u32, [f32; 3], [f32; 4])]) -> Mv3UnknownDataInFile {
        Mv3UnknownDataInFile {
            unknown0: b"tag_weapon1\0".to_vec(),
            unknown1: 1_f32.to_bits(),
            unknown2_count: keys.len() as u32,
            unknown2: keys
                .iter()
                .map(|&(tick, position, rotation)| {
                    let mut row = [99.; 17];
                    row[0] = f32::from_bits(tick);
                    row[1..4].copy_from_slice(&position);
                    row[4..8].copy_from_slice(&rotation);
                    row
                })
                .collect(),
        }
    }

    #[test]
    fn attachment_tags_wrap_at_their_own_final_key_and_convert_pol_coordinates() {
        let mut raw = track(&[
            (0, [1., 2., 3.], [0., 0., 0., 1.]),
            (100, [3., 4., 5.], [0., 0., 0., 1.]),
            (200, [9., 8., 7.], [0., 0., 0., 1.]),
        ]);
        raw.unknown2[0][8] = f32::NAN;
        let tags = ActorTags::decode(&[raw]).unwrap();
        let start = tags.sample_tick("tag_weapon1", 0).unwrap();
        assert_eq!([start[0][3], start[1][3], start[2][3]], [-1., 2., -3.]);
        assert_eq!([start[0][0], start[1][1], start[2][2]], [-1., 1., -1.]);
        let middle = tags.sample_tick("tag_weapon1", 50).unwrap();
        assert_eq!([middle[0][3], middle[1][3], middle[2][3]], [-2., 3., -4.]);
        for tick in [200, 400] {
            assert_eq!(
                tags.sample_tick("tag_weapon1", tick).unwrap().floats(),
                start.floats()
            );
        }
        assert!(tags.sample_tick("TAG_WEAPON1", 0).is_none());
        for time in [-1., f32::NAN, f32::INFINITY] {
            assert!(tags.sample("tag_weapon1", time).is_none());
        }
    }

    #[test]
    fn invalid_attachment_tracks_are_rejected_without_division_or_index_panics() {
        let q = [0., 0., 0., 1.];
        for ticks in [vec![], vec![0], vec![1, 100], vec![0, 0], vec![0, 100, 50]] {
            let keys: Vec<_> = ticks.iter().map(|&tick| (tick, [0.; 3], q)).collect();
            assert!(ActorTags::decode(&[track(&keys)]).is_err());
        }
        let mut raw = track(&[(0, [0.; 3], q), (100, [0.; 3], q)]);
        raw.unknown2[1][4] = f32::NAN;
        assert!(ActorTags::decode(&[raw]).is_err());
    }

    fn assert_native(matrix: Mat44, case: &serde_json::Value) {
        for row in 0..4 {
            let sign = if matches!(row, 0 | 2) { -1. } else { 1. };
            for col in 0..4 {
                let expected = case["matrix"][col * 4 + row].as_f64().unwrap() as f32 * sign;
                assert!(
                    (matrix[row][col] - expected).abs() < 0.00005,
                    "[{row}][{col}]: {} != {expected}; {case}",
                    matrix[row][col],
                );
            }
        }
    }

    #[test]
    #[ignore = "requires original assets and PAL3_MV3_CLOCK_ORACLE from local gbengine.dll"]
    fn shipped_attachment_seconds_match_original_actor_clock() {
        use crate::openpal3::asset_manager::AssetManager;
        use common::store_ext::StoreExt2;
        use std::{collections::HashMap, io::Cursor, rc::Rc};
        let assets = AssetManager::new(
            Rc::new(super::super::mechanism_tests::UnusedFactory),
            Rc::new(packfs::init_virtual_fs(
                std::env::var("PAL3_ASSET_PATH").unwrap(),
                None,
            )),
        );
        let oracle: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_MV3_CLOCK_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        let mut cache = HashMap::new();
        for case in oracle["samples"].as_array().unwrap() {
            let role = case["role"].as_str().unwrap();
            let action = case["action"].as_str().unwrap();
            let tags = cache.entry((role, action)).or_insert_with(|| {
                let file = fileformats::mv3::read_mv3(&mut Cursor::new(
                    assets
                        .vfs()
                        .read_to_end(assets.mv3_path(role, action))
                        .unwrap(),
                ))
                .unwrap();
                ActorTags::decode(&file.unknown_data).unwrap()
            });
            let matrix = tags
                .sample(
                    case["tag"].as_str().unwrap(),
                    case["seconds"].as_f64().unwrap() as f32,
                )
                .unwrap();
            assert_native(matrix, case);
        }
    }

    #[test]
    #[ignore = "requires original assets and PAL3_MV3_TAG_ORACLE from local gbengine.dll"]
    fn shipped_attachment_tags_match_original_sampler_and_quaternion_edge_cases() {
        use std::{collections::HashMap, io::Cursor, rc::Rc};

        use crate::openpal3::asset_manager::AssetManager;
        use common::store_ext::StoreExt2;

        let assets = AssetManager::new(
            Rc::new(super::super::mechanism_tests::UnusedFactory),
            Rc::new(packfs::init_virtual_fs(
                std::env::var("PAL3_ASSET_PATH").unwrap(),
                None,
            )),
        );
        let oracle: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_MV3_TAG_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        let mut cache = HashMap::new();
        for case in oracle["cases"].as_array().unwrap() {
            let role = case["role"].as_str().unwrap();
            let action = case["action"].as_str().unwrap();
            let tags = cache.entry((role, action)).or_insert_with(|| {
                let file = fileformats::mv3::read_mv3(&mut Cursor::new(
                    assets
                        .vfs()
                        .read_to_end(assets.mv3_path(role, action))
                        .unwrap(),
                ))
                .unwrap();
                ActorTags::decode(&file.unknown_data).unwrap()
            });
            let matrix = tags
                .sample_tick(
                    case["tag"].as_str().unwrap(),
                    case["time"].as_u64().unwrap() as u32,
                )
                .unwrap();
            assert_native(matrix, case);
        }
        for case in oracle["synthetic"].as_array().unwrap() {
            let keys: Vec<_> = case["frames"]
                .as_array()
                .unwrap()
                .iter()
                .map(|frame| {
                    (
                        frame["tick"].as_u64().unwrap() as u32,
                        serde_json::from_value(frame["position"].clone()).unwrap(),
                        serde_json::from_value(frame["rotation"].clone()).unwrap(),
                    )
                })
                .collect();
            let tags = ActorTags::decode(&[track(&keys)]).unwrap();
            assert_native(
                tags.sample_tick("tag_weapon1", case["time"].as_u64().unwrap() as u32)
                    .unwrap(),
                case,
            );
        }
    }
}
