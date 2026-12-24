use anyhow::{Result, ensure};
use radiance::math::{Mat44, Vec3};

use super::ScriptPathOccupancy;
use crate::openpal3::loaders::scn_loader::ScnNode;

#[derive(Clone, Debug)]
pub struct ScriptPathBox {
    pub transform: Mat44,
    pub size: Vec3,
}

#[derive(Clone, Debug)]
pub struct ScriptMeshBounds {
    pub transform: Mat44,
    pub min: Vec3,
    pub max: Vec3,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScriptPathFootprint {
    pub bounds: [i32; 4],
    pub shape: ScriptPathFootprintShape,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScriptPathFootprintShape {
    Rectangle,
    Polygon([(i32, i32); 4]),
    Circle { center: (i32, i32), radius: i32 },
}

pub(super) fn pal3a_moving_floor_uses_full_size((map, block): (&str, &str)) -> bool {
    (map.eq_ignore_ascii_case("m05") && block == "3")
        || (map.eq_ignore_ascii_case("m17") && block == "2")
}

impl ScriptPathBox {
    pub(super) fn for_scene_effect(node: &ScnNode, game: crate::GameType) -> Option<Self> {
        use crate::GameType::{PAL3, PAL3A};
        let mut transform = Mat44::new_identity();
        // PAL3A takes the effect class from SCN +0x19c and swaps the class 1/2 box sizes.
        // Box getters: PAL3 4bd9c0/4bf6c0/4b81a0; PAL3A 4adbb9/4a9e93/4af4da.
        let size = match (game, node.name.as_str(), node.b.get(..4)) {
            (PAL3, "+0", _) | (PAL3A, _, Some([0, 0, 0, 0])) => {
                transform[1][3] = 40.;
                Vec3::new(60., 48., 48.)
            }
            (PAL3, "+1", _) | (PAL3A, _, Some([2, 0, 0, 0])) => Vec3::new(40., 60., 40.),
            (PAL3, "+2", _) | (PAL3A, _, Some([1, 0, 0, 0])) => Vec3::new(48., 60., 48.),
            _ => return None,
        };
        Some(Self { transform, size })
    }

    /// Mesh frames must already include their concatenated model-node transforms.
    pub fn from_mesh_bounds(root: Mat44, meshes: &[ScriptMeshBounds]) -> Result<Self> {
        for mesh in meshes {
            ensure!(
                mesh.transform
                    .floats()
                    .iter()
                    .flatten()
                    .all(|v| v.is_finite())
                    && [
                        mesh.min.x, mesh.min.y, mesh.min.z, mesh.max.x, mesh.max.y, mesh.max.z
                    ]
                    .iter()
                    .all(|v| v.is_finite()),
                "Invalid PAL3 source-mesh bounds"
            );
        }
        let model = match meshes {
            [] => Self {
                transform: root,
                size: Vec3::new(0., 0., 0.),
            },
            [mesh] => {
                let center = Vec3::scalar_mul(0.5, &Vec3::add(&mesh.min, &mesh.max));
                let mut transform = mesh.transform;
                for row in 0..3 {
                    // GetTotalOBBox uses LeftTranslate, not the vertex-transform dot order.
                    transform[row][3] = ((center.z as f64 * transform[row][2] as f64
                        + center.y as f64 * transform[row][1] as f64)
                        + center.x as f64 * transform[row][0] as f64
                        + transform[row][3] as f64) as f32;
                }
                Self {
                    transform,
                    size: Vec3::sub(&mesh.max, &mesh.min),
                }
            }
            _ => {
                let mut min = [f32::MAX; 3];
                let mut max = [f32::MIN; 3];
                for mesh in meshes {
                    for x in [mesh.max.x, mesh.min.x] {
                        for y in [mesh.max.y, mesh.min.y] {
                            for z in [mesh.max.z, mesh.min.z] {
                                let point = transform_point(&mesh.transform, [x, y, z]);
                                for axis in 0..3 {
                                    min[axis] = min[axis].min(point[axis]);
                                    max[axis] = max[axis].max(point[axis]);
                                }
                            }
                        }
                    }
                }
                let mut transform = Mat44::new_identity();
                for axis in 0..3 {
                    transform[axis][3] = ((min[axis] as f64 + max[axis] as f64) * 0.5) as f32;
                }
                Self {
                    transform,
                    size: Vec3::new(max[0] - min[0], max[1] - min[1], max[2] - min[2]),
                }
            }
        };
        model.ensure_finite()?;
        Ok(model)
    }

    /// Model boxes come from the cached POL/CVD box or the model-owned virtual getter.
    pub fn local_for_node(node: &ScnNode, model_box: Option<&Self>) -> Result<Option<Self>> {
        if !matches!(node.node_type as u8, 20 | 27) {
            return Ok(model_box.cloned());
        }
        let min = node.aabb_trigger_coord1;
        let max = node.aabb_trigger_coord2;
        let mut transform = Mat44::new_identity();
        transform[0][3] = ((min.x as f64 + max.x as f64) * 0.5) as f32;
        transform[1][3] = ((min.y + max.y) as f64 * 0.5) as f32;
        transform[2][3] = ((min.z + max.z) as f64 * 0.5) as f32;
        let model = Self {
            transform,
            size: Vec3::new(
                (max.x as f64 - min.x as f64) as f32,
                (max.y as f64 - min.y as f64) as f32,
                (max.z as f64 - min.z as f64) as f32,
            ),
        };
        model.ensure_finite()?;
        Ok(Some(model))
    }

    pub fn at_pose(&self, node: &ScnNode, position: Vec3, yaw: f32, roll: f32) -> Result<Self> {
        self.ensure_finite()?;
        ensure!(
            [position.x, position.y, position.z, yaw, node.pitch()]
                .iter()
                .all(|v| v.is_finite()),
            "Invalid PAL3 object-box pose"
        );
        let mut model = self.clone();
        if node.node_type as u8 == 28 && node.ladder_nav_coord1.0 == 0 {
            model.rotate(2, roll)?;
        }
        model.rotate(0, node.pitch())?;
        model.rotate(1, yaw)?;
        model.transform[0][3] += position.x;
        model.transform[1][3] += position.y;
        model.transform[2][3] += position.z;
        model.ensure_finite()?;
        Ok(model)
    }

    fn rotate(&mut self, axis: usize, degrees: f32) -> Result<()> {
        // SetAxisAngle does not spill the degree/radian product before FSIN/FCOS.
        let radians = degrees as f64 * 0.017_453_292_f32 as f64;
        ensure!(
            radians.abs() < (1_u64 << 63) as f64,
            "PAL3 box angle outside native trigonometric range"
        );
        let (sin, cos) = radians.sin_cos();
        let (a, b) = match axis {
            0 => (1, 2),
            1 => (2, 0),
            _ => (0, 1),
        };
        let mut rotation = Mat44::new_identity();
        rotation[a][a] = cos as f32;
        rotation[b][b] = cos as f32;
        rotation[b][a] = sin as f32;
        rotation[a][b] = -sin as f32;
        let previous = self.transform;
        self.transform = Mat44::new_zero();
        for row in 0..4 {
            for column in 0..4 {
                for k in 0..4 {
                    // Native RightMultiply spills the accumulator after every product/add.
                    self.transform[row][column] =
                        (rotation[row][k] as f64 * previous[k][column] as f64
                            + self.transform[row][column] as f64) as f32;
                }
            }
        }
        Ok(())
    }

    fn ensure_finite(&self) -> Result<()> {
        ensure!(
            self.transform
                .floats()
                .iter()
                .flatten()
                .all(|v| v.is_finite())
                && [self.size.x, self.size.y, self.size.z]
                    .iter()
                    .all(|v| v.is_finite()),
            "Invalid PAL3 model box"
        );
        Ok(())
    }

    /// The box must already include its model-owned local frame and native object pose.
    pub fn footprint(
        &self,
        node: &ScnNode,
        model_kind: u32,
        origin: (f32, f32),
        cell_size: f32,
        scene: (&str, &str),
    ) -> Result<Option<ScriptPathFootprint>> {
        self.footprint_for_game(
            node,
            model_kind,
            origin,
            cell_size,
            scene,
            crate::GameType::PAL3,
        )
    }

    pub(super) fn footprint_for_game(
        &self,
        node: &ScnNode,
        model_kind: u32,
        origin: (f32, f32),
        cell_size: f32,
        scene: (&str, &str),
        game: crate::GameType,
    ) -> Result<Option<ScriptPathFootprint>> {
        if node.name.eq_ignore_ascii_case("g01.cvd") || (model_kind == 4 && node.name == "+4") {
            return Ok(None);
        }
        ensure!(
            cell_size.is_finite() && cell_size > 0. && origin.0.is_finite() && origin.1.is_finite(),
            "Invalid PAL3 footprint grid frame"
        );
        self.ensure_finite()?;
        let kind = node.node_type as u8;
        let pal3a = game == crate::GameType::PAL3A;
        let moving_floor_rectangle =
            pal3a && kind == 49 && scene.0.eq_ignore_ascii_case("m17") && scene.1 == "2";
        let size = if kind == 49 {
            if pal3a && pal3a_moving_floor_uses_full_size(scene) {
                self.size
            } else {
                Vec3::new(
                    self.size.x - 1.5 * cell_size,
                    self.size.y,
                    self.size.z - 1.5 * cell_size,
                )
            }
        } else if pal3a && kind == 51 {
            Vec3::new(
                self.size.x + cell_size,
                self.size.y,
                self.size.z + cell_size,
            )
        } else if pal3a && kind == 22 {
            // PAL3A 42d348: M09/2 shrinks both axes by 1.6 cells; other maps
            // expand X and shrink Z by 1.5 cells regardless of model aspect.
            let (x, z) = if scene.0.eq_ignore_ascii_case("m09") && scene.1 == "2" {
                (-1.6_f32, -1.6_f32)
            } else {
                (1.5, -1.5)
            };
            Vec3::new(
                (self.size.x as f64 + x as f64 * cell_size as f64) as f32,
                self.size.y,
                (self.size.z as f64 + z as f64 * cell_size as f64) as f32,
            )
        } else {
            script_box_size(
                kind,
                node.ladder_nav_coord1.0,
                self.size,
                (cell_size, cell_size),
            )
        };
        let half = Vec3::scalar_mul(0.5, &size);
        let faces = [
            [
                [-half.x, half.y, half.z],
                [half.x, half.y, half.z],
                [half.x, -half.y, half.z],
                [-half.x, -half.y, half.z],
            ],
            [
                [-half.x, half.y, -half.z],
                [half.x, half.y, -half.z],
                [half.x, -half.y, -half.z],
                [-half.x, -half.y, -half.z],
            ],
            [
                [-half.x, half.y, half.z],
                [-half.x, half.y, -half.z],
                [-half.x, -half.y, -half.z],
                [-half.x, -half.y, half.z],
            ],
            [
                [half.x, half.y, half.z],
                [half.x, half.y, -half.z],
                [half.x, -half.y, -half.z],
                [half.x, -half.y, half.z],
            ],
            [
                [-half.x, half.y, -half.z],
                [half.x, half.y, -half.z],
                [half.x, half.y, half.z],
                [-half.x, half.y, half.z],
            ],
            [
                [-half.x, -half.y, -half.z],
                [half.x, -half.y, -half.z],
                [half.x, -half.y, half.z],
                [-half.x, -half.y, half.z],
            ],
        ]
        .map(|face| face.map(|point| transform_point(&self.transform, point)));
        let mut min = [f32::MAX; 3];
        let mut max = [f32::MIN; 3];
        for point in faces.iter().flatten() {
            for axis in 0..3 {
                min[axis] = min[axis].min(point[axis]);
                max[axis] = max[axis].max(point[axis]);
            }
        }
        let bounds = [
            grid_coord(min[0], origin.0, cell_size)?,
            grid_coord(min[2], origin.1, cell_size)?,
            grid_coord(max[0], origin.0, cell_size)?,
            grid_coord(max[2], origin.1, cell_size)?,
        ];
        let rectangle = moving_floor_rectangle
            || kind == 11
            || (kind == 23 && scene.0.eq_ignore_ascii_case("m15") && scene.1 == "2")
            || (!pal3a && kind == 22 && scene.0.eq_ignore_ascii_case("m22") && scene.1 == "3");
        let shape = if rectangle {
            ScriptPathFootprintShape::Rectangle
        } else if matches!(kind, 37 | 38 | 42) {
            let center = transform_point(&self.transform, [0.; 3]);
            let width = grid_coord(size.x, 0., cell_size)?;
            let height = grid_coord(size.z, 0., cell_size)?;
            let mut radius = width.min(height) / 2;
            if kind == 38 {
                radius += 1;
            } else if kind == 42 {
                radius = 3;
            }
            ScriptPathFootprintShape::Circle {
                center: (
                    grid_coord(center[0], origin.0, cell_size)?,
                    grid_coord(center[2], origin.1, cell_size)?,
                ),
                radius,
            }
        } else {
            let mut best = 40_000_f32;
            let mut selected = 0;
            for (index, face) in faces.iter().enumerate() {
                let score = face_spread(face, 1).abs();
                if score < best as f64
                    && face_spread(face, 0).abs() > 0.05_f32 as f64
                    && (face_spread(face, 2) as f32).abs() > 0.05_f32
                {
                    best = score as f32;
                    selected = index;
                }
            }
            let mut vertices = [(0, 0); 4];
            for (vertex, point) in vertices.iter_mut().zip(faces[selected]) {
                *vertex = (
                    grid_coord(point[0], origin.0, cell_size)?,
                    grid_coord(point[2], origin.1, cell_size)?,
                );
            }
            ScriptPathFootprintShape::Polygon(vertices)
        };
        Ok(Some(ScriptPathFootprint { bounds, shape }))
    }
}

fn transform_point(m: &Mat44, [x, y, z]: [f32; 3]) -> [f32; 3] {
    let (x, y, z) = (x as f64, y as f64, z as f64);
    // Preserve gbMatrix4's dot-product order and output-coordinate spills.
    [
        ((y * m[0][1] as f64 + x * m[0][0] as f64) + z * m[0][2] as f64 + m[0][3] as f64) as f32,
        ((y * m[1][1] as f64 + z * m[1][2] as f64) + x * m[1][0] as f64 + m[1][3] as f64) as f32,
        ((z * m[2][2] as f64 + y * m[2][1] as f64) + x * m[2][0] as f64 + m[2][3] as f64) as f32,
    ]
}

impl ScriptPathFootprint {
    /// Slot255 blindly erases this shape, including other owners. Native task9
    /// recomputes it at the current pose rather than undoing the previous footprint.
    pub fn publish(&mut self, grid: &mut ScriptPathOccupancy, slot: u8) -> Result<()> {
        match self.shape {
            ScriptPathFootprintShape::Rectangle => grid.write_rectangle(&mut self.bounds, slot),
            ScriptPathFootprintShape::Polygon(vertices) => grid.write_polygon(vertices, slot)?,
            ScriptPathFootprintShape::Circle { center, radius } => {
                grid.write_circle(center, radius, slot)
            }
        }
        Ok(())
    }
}

fn grid_coord(value: f32, origin: f32, cell_size: f32) -> Result<i32> {
    let coordinate = ((value as f64 - origin as f64) / cell_size as f64).trunc();
    ensure!(
        coordinate.is_finite() && coordinate >= i32::MIN as f64 && coordinate <= i32::MAX as f64,
        "PAL3 footprint coordinate outside signed DWORD range"
    );
    Ok(coordinate as i32)
}

fn face_spread(face: &[[f32; 3]; 4], axis: usize) -> f64 {
    let first = (face[0][axis] as f64 - face[1][axis] as f64).abs();
    let second = (face[1][axis] as f64 - face[2][axis] as f64).abs() as f32;
    let third = (face[2][axis] as f64 - face[3][axis] as f64).abs() as f32;
    (first + third as f64) + second as f64
}

pub(super) fn script_box_size(kind: u8, substate: i32, mut size: Vec3, cell: (f32, f32)) -> Vec3 {
    let (x, z) = match kind {
        5 | 23 => (2.5, 2.5),
        11 if substate == 1 => (2.5, 2.5),
        11 | 26 => (0., 0.),
        7 if size.x > size.z => (4.5, -2.5),
        7 => (-2.5, 4.5),
        22 | 34 if size.x > size.z => (1.5, -1.5),
        22 | 34 => (-1.5, 1.5),
        19 => (-3.5, 1.5),
        29 | 33 => (-1.5, -1.5),
        _ => (1.5, 1.5),
    };
    size.x = (size.x as f64 + x * cell.0 as f64) as f32;
    size.z = (size.z as f64 + z * cell.1 as f64) as f32;
    size
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::openpal3::scene::mechanism_tests::node;

    #[test]
    fn queued_removal_recomputes_current_pose_and_blindly_erases_other_slots() {
        use super::super::{ScriptObjectEvent, ScriptObjectQueue, ScriptObjectTask};

        let mut object = node(91, 11, u16::MAX);
        object.ladder_nav_coord1.0 = 0;
        let model = ScriptPathBox {
            transform: Mat44::new_identity(),
            size: Vec3::new(24., 12., 24.),
        };
        let mut grid = ScriptPathOccupancy::new(8, 8).unwrap();
        model
            .at_pose(&object, Vec3::new(24., 0., 24.), 0., 0.)
            .unwrap()
            .footprint(&object, 2, (0., 0.), 12., ("fixture", "x"))
            .unwrap()
            .unwrap()
            .publish(&mut grid, 3)
            .unwrap();
        grid.write_rectangle(&mut [4, 4, 6, 6], 9);
        let mut queue = ScriptObjectQueue::default();
        for task in [
            ScriptObjectTask::Activity(0),
            ScriptObjectTask::Footprint(256),
            ScriptObjectTask::Wait {
                duration: 0.,
                elapsed: 0.,
            },
            ScriptObjectTask::Footprint(0),
        ] {
            queue.push(task).unwrap();
        }
        let mut events = vec![];
        queue
            .drain(|event| {
                events.push(event);
                if let ScriptObjectEvent::Footprint(remove) = event {
                    let mut current = model
                        .at_pose(&object, Vec3::new(60., 0., 60.), 0., 0.)?
                        .footprint(&object, 2, (0., 0.), 12., ("fixture", "x"))?
                        .unwrap();
                    current.publish(&mut grid, if remove == 0 { 3 } else { 255 })?;
                }
                Ok(())
            })
            .unwrap();
        assert_eq!(
            events,
            [
                ScriptObjectEvent::Activity(0),
                ScriptObjectEvent::Footprint(256)
            ]
        );
        assert_eq!(grid.object_at((2, 2)), Some(3));
        assert_eq!(grid.object_at((5, 5)), None);
        assert!(!queue.is_empty());
    }

    #[test]
    #[ignore = "requires PAL3_SCRIPT_OBJECT_MODEL_SWITCH_ORACLE"]
    fn model_switch_matches_original_successful_cached_grid_phases() {
        check_model_switch_cached_phases("PAL3_SCRIPT_OBJECT_MODEL_SWITCH_ORACLE");
    }

    #[test]
    #[ignore = "requires PAL3_SCRIPT_OBJECT_MODEL_RECOVERY_ORACLE"]
    fn model_recovery_matches_original_cached_grid_phases() {
        check_model_switch_cached_phases("PAL3_SCRIPT_OBJECT_MODEL_RECOVERY_ORACLE");
    }

    #[test]
    #[ignore = "requires PAL3_SCRIPT_OBJECT_MODEL_RESOURCE_ORACLE"]
    fn model_replacements_match_original_resource_caches_and_grid_phases() {
        use super::super::{alpha_test_factory, cvd_script_model_box};
        use crate::openpal3::loaders::pol::{script_model_box, try_create_entity_from_pol_model};

        struct Fixture(std::path::PathBuf);
        impl Drop for Fixture {
            fn drop(&mut self) {
                for name in ["fixture.pol", "fixture.cvd"] {
                    let _ = std::fs::remove_file(self.0.join(name));
                }
                let _ = std::fs::remove_dir(&self.0);
            }
        }
        let native: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_SCRIPT_OBJECT_MODEL_RESOURCE_ORACLE").unwrap())
                .unwrap(),
        )
        .unwrap();
        let fixture = Fixture(std::env::temp_dir().join(format!(
            "yaobow-model-replacement-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        )));
        std::fs::create_dir(&fixture.0).unwrap();
        let vfs = mini_fs::MiniFs::new(true).mount("/", mini_fs::LocalFs::new(&fixture.0));
        let factory = alpha_test_factory();
        let load = |source: &serde_json::Value, kind: u64| {
            let bytes: Vec<u8> = source
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_u64().unwrap() as u8)
                .collect();
            let name = if kind == 2 {
                "fixture.pol"
            } else {
                "fixture.cvd"
            };
            std::fs::write(fixture.0.join(name), bytes).unwrap();
            let path = format!("/{name}");
            match kind {
                2 => try_create_entity_from_pol_model(&factory, &vfs, path, "fixture".into(), true)
                    .unwrap(),
                3 => super::super::create_entity_from_cvd_model(
                    factory.clone(),
                    &vfs,
                    path,
                    "fixture".into(),
                    true,
                ),
                _ => panic!("unsupported native resource fixture"),
            }
        };
        let cache = |entity: &crosscom::ComRc<radiance::comdef::IEntity>, kind| {
            if kind == 2 {
                script_model_box(entity)
            } else {
                cvd_script_model_box(entity)
            }
            .unwrap()
        };
        let bits = |model: &ScriptPathBox| {
            let mut values = vec![];
            for column in 0..4 {
                for row in 0..4 {
                    values.extend_from_slice(&model.transform[row][column].to_le_bytes());
                }
            }
            for size in [model.size.x, model.size.y, model.size.z] {
                values.extend_from_slice(&size.to_le_bytes());
            }
            serde_json::json!(values)
        };
        for (index, case) in native["cases"].as_array().unwrap().iter().enumerate() {
            let old_kind = case["old_kind"].as_u64().unwrap();
            let new_kind = case["new_kind"].as_u64().unwrap();
            let old = load(&case["old_model_source"], old_kind);
            assert_eq!(
                bits(&cache(&old, old_kind)),
                case["old_box"],
                "case {index}"
            );
            let new = load(&case["model_source"], new_kind);
            assert_eq!(
                bits(&cache(&new, new_kind)),
                case["new_box"],
                "case {index}"
            );
            drop(new);
            assert_eq!(
                bits(&cache(&old, old_kind)),
                case["old_box"],
                "case {index}"
            );
        }
        check_model_switch_cached_phases("PAL3_SCRIPT_OBJECT_MODEL_RESOURCE_ORACLE");
    }

    fn check_model_switch_cached_phases(variable: &str) {
        use super::super::{ScriptPathCell, ScriptPathObject};

        let native: serde_json::Value =
            serde_json::from_slice(&std::fs::read(std::env::var(variable).unwrap()).unwrap())
                .unwrap();
        let decode_box = |value: &serde_json::Value| {
            let bytes: Vec<u8> = value
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_u64().unwrap() as u8)
                .collect();
            let float = |i| f32::from_le_bytes(bytes[i..i + 4].try_into().unwrap());
            let mut transform = Mat44::new_zero();
            for row in 0..4 {
                for column in 0..4 {
                    transform[row][column] = float((column * 4 + row) * 4);
                }
            }
            ScriptPathBox {
                transform,
                size: Vec3::new(float(64), float(68), float(72)),
            }
        };
        for (case_index, case) in native["cases"].as_array().unwrap().iter().enumerate() {
            // Kind0 leaves the caller's temporary box untouched; it is not a cached-box case.
            if case["success"] == 0 {
                continue;
            }
            let bytes: Vec<u8> = case["source"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_u64().unwrap() as u8)
                .collect();
            let object = crate::openpal3::loaders::scn_loader::read_script_node_fixture(&bytes);
            let layer = object.nav_layer as u8 as usize;
            let initial = &case["initial"];
            let before_grids = case.get("before_grids").unwrap_or(&initial["grids"]);
            let mut grids: Vec<_> = (0..2)
                .map(|layer| {
                    let mut grid = ScriptPathOccupancy::new(8, 8).unwrap();
                    for z in 0..8 {
                        for x in 0..8 {
                            grid.write_rectangle(
                                &mut [x, z, x, z],
                                before_grids[layer][(z * 8 + x) as usize].as_u64().unwrap() as u8,
                            );
                        }
                    }
                    grid
                })
                .collect();
            let old = decode_box(&case["old_box"]);
            let new = decode_box(&case["new_box"]);
            for (step, frame) in case["frames"].as_array().unwrap().iter().enumerate() {
                let remove = frame["remove"] != 0;
                let model = if remove { &old } else { &new };
                let origin = &initial["layers"][layer]["origin"];
                let mut footprint = model
                    .at_pose(&object, object.position, object.rotation, 0.)
                    .unwrap()
                    .footprint(
                        &object,
                        frame["kind"].as_u64().unwrap() as u32,
                        (
                            origin[0].as_f64().unwrap() as f32,
                            origin[1].as_f64().unwrap() as f32,
                        ),
                        12.,
                        ("fixture", "x"),
                    )
                    .unwrap()
                    .unwrap();
                footprint
                    .publish(&mut grids[layer], if remove { 255 } else { 42 })
                    .unwrap();
                assert_eq!(frame["bounds"], serde_json::json!(footprint.bounds));
                for layer in 0..2 {
                    for z in 0..8 {
                        for x in 0..8 {
                            assert_eq!(
                                frame["grids"][layer][(z * 8 + x) as usize],
                                grids[layer].object_at((x, z)).unwrap_or(255),
                                "case {case_index}, step {step}, layer {layer}, ({x},{z})"
                            );
                        }
                    }
                }
            }
            for layer in 0..2 {
                for z in 0..8 {
                    for x in 0..8 {
                        let index = (z * 8 + x) as usize;
                        let owner = grids[layer].object_at((x, z)).map(|slot| {
                            let node = &initial["nodes"][slot as usize];
                            ScriptPathObject {
                                active: node["active"] != 0,
                                kind: node["kind"].as_u64().unwrap() as u8,
                                pass_state: if slot == 42 {
                                    case["final_pass"] != 0
                                } else {
                                    initial["final"][slot as usize]["pass_state"]
                                        .as_bool()
                                        .unwrap()
                                },
                                substate: node["substate"].as_u64().unwrap() as u32,
                            }
                        });
                        let clearance = initial["layers"][layer]["clearances"][index]
                            .as_u64()
                            .unwrap() as u8;
                        assert_eq!(
                            case["walkable"][layer][index],
                            ScriptPathCell::from_object(clearance, owner).walkable,
                            "case {case_index}, layer {layer}, ({x},{z})"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn model_box_keeps_one_mesh_frame_but_merges_multiple_transformed_bounds() {
        let mut frame = Mat44::new_identity();
        frame[0][0] = 0.;
        frame[0][1] = -1.;
        frame[1][0] = 1.;
        frame[1][1] = 0.;
        frame[0][3] = 10.;
        frame[1][3] = 20.;
        frame[2][3] = 30.;
        let mesh = ScriptMeshBounds {
            transform: frame,
            min: Vec3::new(-1., -2., -3.),
            max: Vec3::new(3., 4., 5.),
        };
        let single =
            ScriptPathBox::from_mesh_bounds(Mat44::new_identity(), &[mesh.clone()]).unwrap();
        assert_eq!(single.transform[0][1], -1.);
        assert_eq!([single.size.x, single.size.y, single.size.z], [4., 6., 8.]);
        let merged =
            ScriptPathBox::from_mesh_bounds(Mat44::new_identity(), &[mesh.clone(), mesh]).unwrap();
        assert_eq!(merged.transform[0][1], 0.);
        assert_eq!([merged.size.x, merged.size.y, merged.size.z], [6., 4., 8.]);
        for model in [single, merged] {
            assert_eq!(
                [
                    model.transform[0][3],
                    model.transform[1][3],
                    model.transform[2][3]
                ],
                [9., 21., 31.]
            );
        }
    }

    #[test]
    #[ignore = "requires PAL3_MODEL_BOX_ORACLE from local original geometry box getter"]
    fn model_box_matches_original_geometry_getter() {
        let native: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_MODEL_BOX_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        let matrix = |values: &serde_json::Value| {
            let mut matrix = Mat44::new_zero();
            for row in 0..4 {
                for column in 0..4 {
                    matrix[row][column] =
                        f32::from_bits(values[column * 4 + row].as_u64().unwrap() as u32);
                }
            }
            matrix
        };
        let vector = |values: &serde_json::Value| {
            Vec3::new(
                values[0].as_f64().unwrap() as f32,
                values[1].as_f64().unwrap() as f32,
                values[2].as_f64().unwrap() as f32,
            )
        };
        for (index, case) in native["cases"].as_array().unwrap().iter().enumerate() {
            let meshes: Vec<_> = case["inputs"]
                .as_array()
                .unwrap()
                .iter()
                .map(|input| ScriptMeshBounds {
                    transform: matrix(&input["matrix"]),
                    min: vector(&input["minimum"]),
                    max: vector(&input["maximum"]),
                })
                .collect();
            let model =
                ScriptPathBox::from_mesh_bounds(matrix(&case["root_matrix"]), &meshes).unwrap();
            let expected = matrix(&case["matrix"]);
            for row in 0..4 {
                for column in 0..4 {
                    assert_eq!(
                        model.transform[row][column].to_bits(),
                        expected[row][column].to_bits(),
                        "case {index}, matrix ({row}, {column})"
                    );
                }
            }
            assert_eq!(
                serde_json::json!([
                    model.size.x.to_bits(),
                    model.size.y.to_bits(),
                    model.size.z.to_bits()
                ]),
                case["size"],
                "case {index}, size"
            );
        }
    }

    #[test]
    fn object_box_uses_authored_bounds_only_for_native_volume_types() {
        let mut object = node(2, 20, u16::MAX);
        object.aabb_trigger_coord1 = Vec3::new(-31., 11., -71.);
        object.aabb_trigger_coord2 = Vec3::new(39., 53., 109.);
        for kind in [20, 27] {
            object.node_type = kind;
            let local = ScriptPathBox::local_for_node(&object, None)
                .unwrap()
                .unwrap();
            assert_eq!([local.size.x, local.size.y, local.size.z], [70., 42., 180.]);
            assert_eq!(
                [
                    local.transform[0][3],
                    local.transform[1][3],
                    local.transform[2][3]
                ],
                [4., 32., 19.]
            );
        }
        object.node_type = 7;
        assert!(
            ScriptPathBox::local_for_node(&object, None)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn object_box_pose_keeps_native_angle_precision_and_hazard_only_roll() {
        let mut object = node(2, 7, u16::MAX);
        let mut transform = Mat44::new_identity();
        transform[0][3] = 13.;
        transform[1][3] = -7.;
        transform[2][3] = 19.;
        let local = ScriptPathBox {
            transform,
            size: Vec3::new(80., 30., 200.),
        };
        let world = local
            .at_pose(&object, Vec3::new(21., 3., -15.), 90., 90.)
            .unwrap();
        assert_eq!(world.transform[0][0].to_bits(), 0x32510b46);
        assert_eq!(world.transform[2][2].to_bits(), 0x32510b46);
        assert_eq!(
            [
                world.transform[0][3],
                world.transform[1][3],
                world.transform[2][3]
            ],
            [40., -4., -28.]
        );
        object.node_type = 28;
        object.ladder_nav_coord1.0 = 0;
        let world = local
            .at_pose(&object, Vec3::new(0., 0., 0.), 0., 90.)
            .unwrap();
        assert_eq!(world.transform[0][1], -1.);
        assert_eq!(world.transform[1][0], 1.);
        object.ladder_nav_coord1.0 = 1;
        object.dw184 = vec![30_f32.to_bits()];
        let world = local
            .at_pose(&object, Vec3::new(0., 0., 0.), 0., f32::NAN)
            .unwrap();
        assert_eq!(world.transform[0][1], 0.);
        assert_eq!(world.transform[2][1], 0.5);
    }

    #[test]
    fn pal3a_scene_footprints_keep_native_platform_and_gate_shapes() {
        use crate::GameType::{PAL3, PAL3A};

        let platform = node(1, 22, u16::MAX);
        let model = ScriptPathBox {
            transform: Mat44::new_identity(),
            size: Vec3::new(24., 12., 48.),
        };
        let footprint = |game, scene| {
            model
                .at_pose(&platform, Vec3::new(60., 0., 60.), 0., 0.)
                .unwrap()
                .footprint_for_game(&platform, 2, (0., 0.), 12., scene, game)
                .unwrap()
                .unwrap()
        };
        assert_eq!(footprint(PAL3A, ("m09", "2")).bounds, [4, 3, 5, 6]);
        assert_eq!(footprint(PAL3A, ("m09", "1")).bounds, [3, 3, 6, 6]);
        assert_eq!(footprint(PAL3A, ("m17", "2")).bounds, [3, 3, 6, 6]);
        assert_eq!(footprint(PAL3, ("m09", "2")).bounds, [4, 2, 5, 7]);
        assert_eq!(
            footprint(PAL3, ("m22", "3")).shape,
            ScriptPathFootprintShape::Rectangle
        );
        assert!(matches!(
            footprint(PAL3A, ("m22", "3")).shape,
            ScriptPathFootprintShape::Polygon(_)
        ));

        let gate = node(2, 23, u16::MAX);
        for game in [PAL3, PAL3A] {
            for (scene, rectangle) in [(("m15", "2"), true), (("m15", "1"), false)] {
                let footprint = model
                    .at_pose(&gate, Vec3::new(60., 0., 60.), 45., 0.)
                    .unwrap()
                    .footprint_for_game(&gate, 2, (0., 0.), 12., scene, game)
                    .unwrap()
                    .unwrap();
                assert_eq!(
                    footprint.shape == ScriptPathFootprintShape::Rectangle,
                    rectangle,
                    "{} {scene:?}",
                    game.app_name()
                );
            }
        }
    }

    #[test]
    fn footprint_selects_native_faces_and_preserves_destructive_erasure() {
        let mut object = node(2, 5, u16::MAX);
        let model = ScriptPathBox {
            transform: Mat44::new_identity(),
            size: Vec3::new(80., 30., 200.),
        };
        let mut footprint = model
            .footprint(&object, 2, (-192., -192.), 12., ("fixture", "x"))
            .unwrap()
            .unwrap();
        assert_eq!(
            footprint.shape,
            ScriptPathFootprintShape::Polygon([(11, 6), (20, 6), (20, 25), (11, 25)])
        );
        let mut grid = ScriptPathOccupancy::new(32, 32).unwrap();
        footprint.publish(&mut grid, 17).unwrap();
        assert_eq!(grid.object_at((12, 12)), Some(17));
        footprint.publish(&mut grid, 18).unwrap();
        footprint.publish(&mut grid, 255).unwrap();
        assert_eq!(grid.object_at((12, 12)), None);

        object.node_type = 26;
        let degenerate = ScriptPathBox {
            size: Vec3::new(0., 0., 0.),
            ..model
        };
        assert_eq!(
            degenerate
                .footprint(&object, 2, (0., 0.), 12., ("fixture", "x"))
                .unwrap()
                .unwrap()
                .shape,
            ScriptPathFootprintShape::Polygon([(0, 0); 4])
        );
    }

    #[test]
    fn footprint_rejects_invalid_frames_and_unrepresentable_coordinates() {
        let object = node(2, 5, u16::MAX);
        let mut model = ScriptPathBox {
            transform: Mat44::new_identity(),
            size: Vec3::new(80., 30., 200.),
        };
        assert!(
            model
                .footprint(&object, 2, (0., 0.), 0., ("fixture", "x"))
                .is_err()
        );
        model.transform[1][1] = f32::NAN;
        assert!(
            model
                .footprint(&object, 2, (0., 0.), 12., ("fixture", "x"))
                .is_err()
        );
        model.transform = Mat44::new_identity();
        model.transform[0][3] = f32::MAX;
        assert!(
            model
                .footprint(&object, 2, (0., 0.), 12., ("fixture", "x"))
                .is_err()
        );
    }

    #[test]
    #[ignore = "requires PAL3_SCRIPT_FOOTPRINT_ORACLE from local original object footprints"]
    fn footprint_matches_original_full_publications() {
        let native: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_SCRIPT_FOOTPRINT_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        let float = |value: &serde_json::Value| f32::from_bits(value.as_u64().unwrap() as u32);
        let decode_box = |value: &serde_json::Value| {
            let mut transform = Mat44::new_identity();
            for row in 0..4 {
                for column in 0..4 {
                    transform[row][column] = float(&value["matrix"][column * 4 + row]);
                }
            }
            ScriptPathBox {
                transform,
                size: Vec3::new(
                    float(&value["size"][0]),
                    float(&value["size"][1]),
                    float(&value["size"][2]),
                ),
            }
        };
        let compare_box = |actual: &ScriptPathBox, expected: &serde_json::Value, index| {
            let expected = decode_box(expected);
            for row in 0..4 {
                for column in 0..4 {
                    assert_eq!(
                        actual.transform[row][column].to_bits(),
                        expected.transform[row][column].to_bits(),
                        "case {index}, matrix ({row}, {column})"
                    );
                }
            }
            assert_eq!(
                [actual.size.x, actual.size.y, actual.size.z],
                [expected.size.x, expected.size.y, expected.size.z],
                "case {index}, box sizes"
            );
        };
        for (index, case) in native["cases"].as_array().unwrap().iter().enumerate() {
            let mut object = node(2, case["kind"].as_u64().unwrap() as u16, u16::MAX);
            object.name = case["name"].as_str().unwrap().into();
            object.ladder_nav_coord1.0 = case["substate"].as_i64().unwrap() as i32;
            object.dw184 = vec![(case["pitch"].as_f64().unwrap() as f32).to_bits()];
            object.aabb_trigger_coord1 = Vec3::new(
                float(&case["authored_bounds"][0]),
                float(&case["authored_bounds"][1]),
                float(&case["authored_bounds"][2]),
            );
            object.aabb_trigger_coord2 = Vec3::new(
                float(&case["authored_bounds"][3]),
                float(&case["authored_bounds"][4]),
                float(&case["authored_bounds"][5]),
            );
            let model_kind = case["model_type"].as_u64().unwrap() as u32;
            let cached = decode_box(&case["cached_box"]);
            let model = if case["local_box"].is_null() {
                cached
            } else {
                let local = ScriptPathBox::local_for_node(&object, Some(&cached))
                    .unwrap()
                    .unwrap();
                compare_box(&local, &case["local_box"], index);
                let model = local
                    .at_pose(
                        &object,
                        Vec3::new(
                            case["position"][0].as_f64().unwrap() as f32,
                            case["position"][1].as_f64().unwrap() as f32,
                            case["position"][2].as_f64().unwrap() as f32,
                        ),
                        case["yaw"].as_f64().unwrap() as f32,
                        case["roll"].as_f64().unwrap() as f32,
                    )
                    .unwrap();
                compare_box(&model, &case["box"], index);
                model
            };
            if !case["box"].is_null() {
                let adjusted = script_box_size(
                    object.node_type as u8,
                    object.ladder_nav_coord1.0,
                    model.size,
                    (12., 12.),
                );
                assert_eq!(
                    serde_json::json!([
                        adjusted.x.to_bits(),
                        adjusted.y.to_bits(),
                        adjusted.z.to_bits()
                    ]),
                    case["adjusted"],
                    "case {index}"
                );
                for face in case["faces"].as_array().unwrap() {
                    for vertex in 0..4 {
                        let point =
                            std::array::from_fn(|axis| float(&face["local"][vertex * 3 + axis]));
                        for (axis, coordinate) in
                            transform_point(&model.transform, point).iter().enumerate()
                        {
                            assert_eq!(
                                *coordinate,
                                float(&face["world"][vertex * 3 + axis]),
                                "case {index}, vertex {vertex}, axis {axis}"
                            );
                        }
                    }
                }
            }
            let mut footprint = model
                .footprint(
                    &object,
                    model_kind,
                    (-192., -192.),
                    native["cell_size"].as_f64().unwrap() as f32,
                    (
                        case["scene"].as_str().unwrap(),
                        case["sub_scene"].as_str().unwrap(),
                    ),
                )
                .unwrap();
            let events = case["events"].as_array().unwrap();
            assert_eq!(footprint.is_some(), !events.is_empty(), "case {index}");
            let mut grid = ScriptPathOccupancy::new(32, 32).unwrap();
            if let Some(footprint) = &mut footprint {
                let expected = &events[0];
                let shape = match &footprint.shape {
                    ScriptPathFootprintShape::Rectangle => "rectangle",
                    ScriptPathFootprintShape::Polygon(vertices) => {
                        let points: Vec<_> = vertices.iter().flat_map(|&(x, z)| [x, z]).collect();
                        assert_eq!(
                            serde_json::json!(points),
                            expected["points"],
                            "case {index}"
                        );
                        "polygon"
                    }
                    ScriptPathFootprintShape::Circle { center, radius } => {
                        assert_eq!(serde_json::json!([center.0, center.1]), expected["center"]);
                        assert_eq!(serde_json::json!(radius), expected["radius"]);
                        "circle"
                    }
                };
                assert_eq!(shape, expected["shape"].as_str().unwrap(), "case {index}");
                footprint
                    .publish(&mut grid, expected["slot"].as_u64().unwrap() as u8)
                    .unwrap();
                assert_eq!(
                    serde_json::json!(footprint.bounds),
                    case["bounds"],
                    "case {index}"
                );
            }
            for z in 0..32 {
                for x in 0..32 {
                    let slot = case["cells"][(z * 32 + x) as usize].as_u64().unwrap() as u8;
                    assert_eq!(
                        grid.object_at((x, z)),
                        (slot != 255).then_some(slot),
                        "case {index}, cell ({x}, {z})"
                    );
                }
            }
        }
    }
}
