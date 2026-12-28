use anyhow::{Context, ensure};
use fileformats::{pal4::evf::EvfAtomicMesh, rwbs::sector::Sector};
use radiance::math::{Mat44, Vec3};

use super::native_math::sqrt_lookup;

const PROBE_OFFSET: f32 = 14.96;
const PRIMARY_MIN: f32 = 19.;
const RECOVERY_MIN: f32 = 5.;
const RECOVERY_RATE: f32 = 106.9;
const BOX_EPSILON: f32 = 0.005;
const EDGE_EPSILON: f32 = 1e-5;

fn probe_hit_point(start: Vec3, delta: Vec3, fraction: f32) -> Vec3 {
    // Both retail hit wrappers spill Z's product but keep X/Y wide through the add.
    Vec3::new(
        fraction.mul_add(delta.x, start.x),
        fraction.mul_add(delta.y, start.y),
        start.z + fraction * delta.z,
    )
}

#[derive(Default)]
pub(super) struct CameraCollision {
    meshes: Vec<CameraMesh>,
    incomplete_bsp: bool,
}

struct CameraMesh {
    min: Vec3,
    max: Vec3,
    vertices: Vec<Vec3>,
    indices: Vec<[u16; 3]>,
    front_only: bool,
    evf: Option<(usize, bool)>,
}

impl CameraCollision {
    pub fn add_bsp(&mut self, sector: &Sector) -> anyhow::Result<()> {
        let result = self.add_bsp_sector(sector);
        self.incomplete_bsp |= result.is_err();
        result
    }

    fn add_bsp_sector(&mut self, sector: &Sector) -> anyhow::Result<()> {
        match sector {
            Sector::PlaneSector(plane) => {
                self.add_bsp_sector(&plane.left_child)?;
                self.add_bsp_sector(&plane.right_child)
            }
            Sector::AtomicSector(atomic) => {
                let Some(triangles) = atomic.collision_triangles()? else {
                    return Ok(());
                };
                self.add_mesh(
                    atomic
                        .vertices
                        .iter()
                        .map(|v| Vec3::new(v.x, v.y, v.z))
                        .collect(),
                    triangles,
                    true,
                    None,
                )
            }
        }
    }

    #[cfg(test)]
    pub(super) fn has_npc_bsp(&self) -> bool {
        !self.incomplete_bsp && self.meshes.iter().any(|mesh| mesh.front_only)
    }

    pub(super) fn npc_bsp_clear(&self, a: Vec3, b: Vec3) -> bool {
        if self.incomplete_bsp {
            return false;
        }
        let directed_hit = |origin, end| {
            let delta = Vec3::sub(&end, &origin);
            self.meshes
                .iter()
                .filter(|mesh| mesh.front_only)
                .any(|mesh| {
                    mesh.intersects(origin, delta, 1. + EDGE_EPSILON)
                        && mesh.indices.iter().any(|triangle| {
                            let [a, b, c] = triangle.map(|index| mesh.vertices[usize::from(index)]);
                            CameraMesh::bsp_triangle_fraction(a, b, c, origin, delta).is_some()
                        })
                })
        };
        !directed_hit(a, b) && !directed_hit(b, a)
    }

    pub fn add_occluder(&mut self, id: usize, mesh: EvfAtomicMesh) -> anyhow::Result<()> {
        let vertices = Self::evf_world_vertices(&mesh)?;
        self.add_mesh(
            vertices,
            mesh.geometry.triangles.iter().map(|t| t.index).collect(),
            false,
            Some((id, true)),
        )
    }

    pub(super) fn evf_world_vertices(mesh: &EvfAtomicMesh) -> anyhow::Result<Vec<Vec3>> {
        let mut matrix = Mat44::new_identity();
        let mut frame_index = mesh.frame;
        for _ in 0..mesh.frames.len() {
            let frame = mesh
                .frames
                .get(frame_index)
                .context("invalid EVF frame parent")?;
            matrix = Mat44::multiplied(&crate::loaders::dff::frame_transform(frame), &matrix);
            if frame.parent == -1 {
                let vertices = mesh
                    .geometry
                    .morph_targets
                    .first()
                    .and_then(|target| target.vertices.as_ref())
                    .context("missing EVF vertices")?;
                return Ok(vertices
                    .iter()
                    .map(|v| Vec3::crossed_mat(&Vec3::new(v.x, v.y, v.z), &matrix))
                    .collect());
            }
            frame_index = usize::try_from(frame.parent).context("invalid EVF frame parent")?;
        }
        anyhow::bail!("cyclic EVF frame hierarchy");
    }

    fn add_mesh(
        &mut self,
        vertices: Vec<Vec3>,
        indices: Vec<[u16; 3]>,
        front_only: bool,
        evf: Option<(usize, bool)>,
    ) -> anyhow::Result<()> {
        if indices.is_empty() {
            return Ok(());
        }
        ensure!(
            indices
                .iter()
                .flatten()
                .all(|&index| usize::from(index) < vertices.len()),
            "invalid camera triangle index"
        );
        let mut min = Vec3::new(f32::INFINITY, f32::INFINITY, f32::INFINITY);
        let mut max = Vec3::new(f32::NEG_INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY);
        for v in &vertices {
            ensure!(
                [v.x, v.y, v.z].into_iter().all(f32::is_finite),
                "invalid camera vertex"
            );
            min = Vec3::new(min.x.min(v.x), min.y.min(v.y), min.z.min(v.z));
            max = Vec3::new(max.x.max(v.x), max.y.max(v.y), max.z.max(v.z));
        }
        if front_only {
            let pad = |min: f32, max: f32| {
                let (min, max) = (f64::from(min), f64::from(max));
                // Two barycentric weights can each be slightly negative at a corner.
                let margin = 2. * f64::from(EDGE_EPSILON) * (max - min);
                (
                    ((min - margin) as f32).next_down(),
                    ((max + margin) as f32).next_up(),
                )
            };
            let (min_x, max_x) = pad(min.x, max.x);
            let (min_y, max_y) = pad(min.y, max.y);
            let (min_z, max_z) = pad(min.z, max.z);
            min = Vec3::new(min_x, min_y, min_z);
            max = Vec3::new(max_x, max_y, max_z);
        }
        self.meshes.push(CameraMesh {
            min,
            max,
            vertices,
            indices,
            front_only,
            evf,
        });
        Ok(())
    }

    pub fn set_occluder_enabled(&mut self, id: usize, enabled: bool) {
        if let Some(index) = self
            .meshes
            .iter()
            .position(|mesh| mesh.evf.is_some_and(|(key, _)| key == id))
        {
            let mut mesh = self.meshes.remove(index);
            mesh.evf = Some((id, enabled));
            self.meshes.push(mesh);
        }
    }

    fn cast_segment(&self, origin: Vec3, delta: Vec3) -> Option<f32> {
        let mut nearest: Option<f32> = None;
        for sector in &self.meshes {
            if matches!(sector.evf, Some((_, false))) {
                continue;
            }
            let segment_end = if sector.front_only {
                1. + EDGE_EPSILON
            } else {
                1.
            };
            let bound = nearest.map_or(segment_end, |value| value.min(segment_end));
            if sector.intersects(origin, delta, bound)
                && let Some(hit) = sector.cast(origin, delta, bound)
                && nearest.is_none_or(|value| hit < value)
            {
                nearest = Some(hit);
            }
        }
        nearest
    }

    #[cfg(test)]
    fn cast(&self, origin: Vec3, away: Vec3, limit: f32) -> Option<f32> {
        self.cast_segment(origin, Vec3::scalar_mul(limit, &away))
            .map(|fraction| limit * fraction)
    }
}

impl CameraMesh {
    fn cast(&self, origin: Vec3, delta: Vec3, bound: f32) -> Option<f32> {
        self.indices
            .iter()
            .filter_map(|indices| {
                let [a, b, c] = indices.map(|index| self.vertices[usize::from(index)]);
                if self.front_only {
                    return Self::bsp_triangle_fraction(a, b, c, origin, delta);
                }
                let ab = Vec3::sub(&b, &a);
                let ac = Vec3::sub(&c, &a);
                let cross = Vec3::cross(&delta, &ac);
                let det = Vec3::dot(&ab, &cross);
                if det.abs() <= 1e-8 {
                    return None;
                }
                let from_a = Vec3::sub(&origin, &a);
                let u = Vec3::dot(&from_a, &cross) / det;
                if !(-EDGE_EPSILON..=1. + EDGE_EPSILON).contains(&u) {
                    return None;
                }
                let cross = Vec3::cross(&from_a, &ab);
                let v = Vec3::dot(&delta, &cross) / det;
                let fraction = Vec3::dot(&ac, &cross) / det;
                (v >= -EDGE_EPSILON
                    && u + v <= 1. + EDGE_EPSILON
                    && fraction >= -EDGE_EPSILON
                    && fraction <= bound + EDGE_EPSILON)
                    .then(|| fraction.clamp(0., bound))
            })
            .min_by(f32::total_cmp)
    }

    fn bsp_triangle_fraction(a: Vec3, b: Vec3, c: Vec3, origin: Vec3, delta: Vec3) -> Option<f32> {
        let wide = |v: Vec3| [v.x, v.y, v.z].map(f64::from);
        let dot = |[x, y, z]: [f64; 3], [a, b, c]: [f64; 3]| x * a + y * b + z * c;
        let cross = |[x, y, z]: [f64; 3], [a, b, c]: [f64; 3]| {
            [y * c - z * b, z * a - x * c, x * b - y * a]
        };
        let ab = wide(Vec3::sub(&b, &a));
        let ac = wide(Vec3::sub(&c, &a));
        let delta = wide(delta);
        let mut p = cross(delta, ac);
        // The BSP routine uses C-A's unrounded Z for the first cross component only.
        p[0] = delta[1] * (f64::from(c.z) - f64::from(a.z)) - delta[2] * ac[1];
        let determinant = dot(ab, p);
        if determinant <= f64::from(1e-8_f32) {
            return None;
        }
        let determinant = determinant as f32;
        let lower = -EDGE_EPSILON * determinant;
        let upper = determinant - lower;
        let from_a = wide(Vec3::sub(&origin, &a));
        let u = dot(from_a, p) as f32;
        if !(lower..=upper).contains(&u) {
            return None;
        }
        let q = cross(from_a, ab).map(|value| f64::from(value as f32));
        let v = dot(delta, q);
        let t = dot(ac, q);
        if v < f64::from(lower) || f64::from(u) + v > f64::from(upper) {
            return None;
        }
        // Keep the raw signed fraction after the determinant-scaled endpoint test.
        (f64::from(lower)..=f64::from(upper))
            .contains(&t)
            .then(|| (t as f32) / determinant)
    }

    fn intersects(&self, origin: Vec3, delta: Vec3, mut end: f32) -> bool {
        let mut start = if self.front_only { -EDGE_EPSILON } else { 0. };
        if start > end {
            return false;
        }
        for (origin, dir, min, max) in [
            (origin.x, delta.x, self.min.x, self.max.x),
            (origin.y, delta.y, self.min.y, self.max.y),
            (origin.z, delta.z, self.min.z, self.max.z),
        ] {
            if dir == 0. {
                if origin < min || origin > max {
                    return false;
                }
            } else {
                let a = (min - origin) / dir;
                let b = (max - origin) / dir;
                start = start.max(a.min(b));
                end = end.min(a.max(b));
                if start > end {
                    return false;
                }
            }
        }
        true
    }
}

#[derive(Clone, Copy)]
struct Hit {
    point: Vec3,
    radius: f32,
}

#[derive(Default)]
pub(super) struct FollowCameraCollision {
    orbit: Option<(u64, f32)>,
    radius: f32,
    hit: Option<Hit>,
}

pub(super) struct CameraAxes {
    pub target: Vec3,
    pub away: Vec3,
    pub right: Vec3,
    pub up: Vec3,
}

impl CameraAxes {
    pub fn eye(&self, radius: f32) -> Vec3 {
        // The retail follow pose spills the Y/Z products but keeps X wide to the add.
        Vec3::new(
            radius.mul_add(self.away.x, self.target.x),
            self.target.y + radius * self.away.y,
            self.target.z + radius * self.away.z,
        )
    }

    fn probes(&self, radius: f32) -> [[Vec3; 2]; 4] {
        // Retail spills one component of each scaled vector before adding it.
        let offset = |point: Vec3, axis: Vec3, scale: f32, spill_x: bool| {
            let component = |p: f32, v: f32, spill| {
                let product = f64::from(v) * f64::from(scale);
                let product = if spill {
                    f64::from(product as f32)
                } else {
                    product
                };
                (f64::from(p) + product) as f32
            };
            Vec3::new(
                component(point.x, axis.x, spill_x),
                component(point.y, axis.y, false),
                component(point.z, axis.z, !spill_x),
            )
        };
        [
            (self.up, false),
            (Vec3::scalar_mul(-1., &self.up), true),
            (Vec3::scalar_mul(-1., &self.right), true),
            (self.right, false),
        ]
        .map(|(axis, spill_x)| {
            let start = offset(self.target, axis, PROBE_OFFSET, spill_x);
            [start, offset(start, self.away, radius, !spill_x)]
        })
    }

    fn cache_box_contains(&self, radius: f32, point: Vec3) -> bool {
        let forward = Vec3::scalar_mul(-1., &self.away);
        let basis = [self.right, self.up, forward];
        let eye = self.eye(radius);
        let basis = basis.map(|axis| [axis.x, axis.y, axis.z].map(f64::from));
        let eye = [eye.x, eye.y, eye.z].map(f64::from);
        let inverse_position =
            basis.map(|[x, y, z]| (-(eye[0] * x + eye[1] * y + eye[2] * z)) as f32);
        let transform = |point: [f32; 3], translation: [f32; 3]| {
            let [x, y, z] = point.map(f64::from);
            std::array::from_fn::<_, 3, _>(|i| {
                let [a, b, c] = basis[i];
                // Scalar RenderWare spills the X product on Y/Z and the Y dot
                // product before adding translation.
                let first = if i == 0 {
                    x * a
                } else {
                    f64::from((x * a) as f32)
                };
                let local = first + y * b + z * c;
                let local = if i == 1 {
                    f64::from(local as f32)
                } else {
                    local
                };
                (local + f64::from(translation[i])) as f32
            })
        };
        let mut min = [f32::INFINITY; 3];
        let mut max = [f32::NEG_INFINITY; 3];
        for endpoint in self.probes(radius).into_iter().flatten() {
            let local = transform([endpoint.x, endpoint.y, endpoint.z], inverse_position);
            for (i, local) in local.into_iter().enumerate() {
                min[i] = min[i].min(local);
                max[i] = max[i].max(local);
            }
        }
        let center = std::array::from_fn::<_, 3, _>(|i| {
            ((f64::from(min[i]) + f64::from(max[i])) * 0.5) as f32
        });
        // The native test rotates both the local center and the local point
        // before projecting their difference onto the inverse matrix's axes.
        let center = transform(center, [0.; 3]);
        let point = transform(
            transform([point.x, point.y, point.z], inverse_position),
            [0.; 3],
        );
        let [x, y, z] = std::array::from_fn(|i| f64::from(point[i]) - f64::from(center[i]));
        (0..3).all(|i| {
            let projected = (x * basis[0][i] + y * basis[1][i] + z * basis[2][i]) as f32;
            let extent = ((f64::from(max[i]) - f64::from(min[i])) * 0.5) as f32;
            f64::from(projected.abs()) - f64::from(extent) < f64::from(BOX_EPSILON)
        })
    }
}

impl FollowCameraCollision {
    pub fn update(
        &mut self,
        geometry: &CameraCollision,
        axes: &CameraAxes,
        orbit: (u64, f32),
        enabled: bool,
        dt: f32,
    ) -> f32 {
        let desired = orbit.1;
        if self.orbit != Some(orbit) {
            self.orbit = Some(orbit);
            self.radius = desired;
            self.hit = None;
        }

        let old_radius = self.radius;
        if !enabled {
            return old_radius;
        }
        let recovering = old_radius < desired;
        let trial = if recovering {
            // Retail stores the radius once, after the x87 multiply and add.
            dt.mul_add(RECOVERY_RATE, old_radius).min(desired)
        } else {
            desired
        };
        let mut primary = None;
        let mut nearest = f32::INFINITY;
        for [start, end] in axes.probes(trial) {
            let delta = Vec3::sub(&end, &start);
            if let Some(fraction) = geometry.cast_segment(start, delta)
                && fraction < nearest
            {
                nearest = fraction;
                primary = Some(probe_hit_point(start, delta, fraction));
            }
        }
        if let Some(point) = primary {
            let Vec3 { x, y, z } = Vec3::sub(&point, &axes.target);
            // The field camera runs at RenderWare's 24-bit x87 precision.
            let radius = sqrt_lookup(x * x + y * y + z * z).max(PRIMARY_MIN);
            self.hit = Some(Hit { point, radius });
            self.radius = radius.min(desired);
        } else if recovering {
            self.radius = self
                .hit
                .filter(|hit| axes.cache_box_contains(old_radius, hit.point))
                .map_or(trial, |hit| hit.radius);
        }
        if recovering {
            self.radius = self.radius.max(RECOVERY_MIN);
            self.radius
        } else {
            // The full-radius branch records the hit but doesn't rebuild the pose.
            old_radius
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn original_camera_world_collision_geometry() {
        use std::io::Cursor;

        use common::store_ext::StoreExt2;
        use fileformats::{binrw::BinRead, pal4::evf::EvfFile};

        let root = std::env::var("PAL4_ASSET_ROOT").unwrap();
        let vfs = packfs::init_virtual_fs(&root, None);
        for (scene, block, sectors) in [("M17", "2", 9), ("Q01", "Q01", 31), ("Q05", "Q05", 87)] {
            let path = format!("/gamedata/PALWorld/{scene}/{block}/{block}.bsp");
            let bytes = vfs.read_to_end(&path).unwrap();
            let worlds = fileformats::rwbs::read_bsp(&bytes).unwrap();
            let mut collision = CameraCollision::default();
            collision.add_bsp(&worlds[0].sector).unwrap();
            assert_eq!(collision.meshes.len(), sectors, "{path}");
        }

        let bytes = vfs
            .read_to_end("/gamedata/scenedata/Q05/Q05/Q05.evf")
            .unwrap();
        let events = EvfFile::read(&mut Cursor::new(bytes)).unwrap();
        let mut occluders = CameraCollision::default();
        for (index, event) in events.events.into_iter().enumerate() {
            if let Some(mesh) = event.camera_occluder().unwrap() {
                occluders.add_occluder(index, mesh).unwrap();
            }
        }
        assert_eq!(occluders.meshes.len(), 10);
        let panel = &occluders.meshes[0];
        let [a, b, c] = panel.indices[0].map(|index| panel.vertices[usize::from(index)]);
        let center = Vec3::scalar_mul(1. / 3., &Vec3::add(&Vec3::add(&a, &b), &c));
        let normal = Vec3::normalized(&Vec3::cross(&Vec3::sub(&b, &a), &Vec3::sub(&c, &a)));
        let origin = Vec3::sub(&center, &Vec3::scalar_mul(10., &normal));
        assert!((occluders.cast(origin, normal, 20.).unwrap() - 10.).abs() < 0.01);
        let event_ids: Vec<_> = occluders
            .meshes
            .iter()
            .filter_map(|m| m.evf.map(|e| e.0))
            .collect();
        for id in &event_ids {
            occluders.set_occluder_enabled(*id, false);
        }
        assert!(occluders.cast(origin, normal, 20.).is_none());
        occluders.set_occluder_enabled(event_ids[0], true);
        assert!((occluders.cast(origin, normal, 20.).unwrap() - 10.).abs() < 0.01);
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn original_q05_follow_camera_collision_and_recovery() {
        use std::io::Cursor;

        use common::store_ext::StoreExt2;
        use fileformats::{binrw::BinRead, pal4::evf::EvfFile, rwbs::read_bsp};

        let root = std::env::var("PAL4_ASSET_ROOT").unwrap();
        let vfs = packfs::init_virtual_fs(&root, None);
        let bsp = vfs
            .read_to_end("/gamedata/PALWorld/Q05/Q05/Q05.bsp")
            .unwrap();
        let evf = vfs
            .read_to_end("/gamedata/scenedata/Q05/Q05/Q05.evf")
            .unwrap();
        let mut geometry = CameraCollision::default();
        geometry
            .add_bsp(&read_bsp(&bsp).unwrap()[0].sector)
            .unwrap();
        let mut cam_wall = [None; 2];
        for (index, event) in EvfFile::read(&mut Cursor::new(evf))
            .unwrap()
            .events
            .into_iter()
            .enumerate()
        {
            if let Some(mesh) = event.camera_occluder().unwrap() {
                match event.name.to_string().unwrap().as_str() {
                    "camWall01" => cam_wall[0] = Some(index),
                    "camWall04" => cam_wall[1] = Some(index),
                    _ => {}
                }
                geometry.add_occluder(index, mesh).unwrap();
            }
        }
        let [cache_wall, nearer_wall] = cam_wall.map(Option::unwrap);
        let mut axes = CameraAxes {
            target: Vec3::new(-700., 200., 2060.),
            away: Vec3::UP,
            right: Vec3::EAST,
            up: Vec3::BACK,
        };
        let [up, down, _, _] = axes.probes(150.);
        let assert_navigation = |geometry: &CameraCollision| {
            assert!(!geometry.npc_bsp_clear(up[0], up[1]));
            assert!(geometry.npc_bsp_clear(down[0], down[1]));
        };
        assert_navigation(&geometry);

        let dt = 0.1;
        let orbit = (0, 150.);
        let hit_point = |state: &FollowCameraCollision| {
            let point = state.hit.as_ref().unwrap().point;
            [point.x, point.y, point.z]
        };
        let mut state = FollowCameraCollision::default();
        let radius = state.update(&geometry, &axes, orbit, true, dt);
        assert_eq!(axes.eye(radius).y, 350.);
        assert_eq!(state.radius.to_bits(), 0x4281_f03e);
        assert_eq!(hit_point(&state), [-685.04, 263.22607, 2060.]);
        let radius = state.update(&geometry, &axes, orbit, true, dt);
        assert_eq!(axes.eye(radius).y, 264.96924);

        geometry.set_occluder_enabled(nearer_wall, false);
        assert_navigation(&geometry);
        let radius = state.update(&geometry, &axes, orbit, true, dt);
        assert_eq!(hit_point(&state), [-700., 266.206, 2074.96]);
        assert_eq!(radius.to_bits(), 0x4287_bff5);
        assert_eq!(axes.eye(radius).y, 267.8749);

        let mut bsp_only = FollowCameraCollision::default();
        let radius = bsp_only.update(&geometry, &axes, orbit, true, dt);
        assert_eq!(axes.eye(radius).y, 350.);
        assert_eq!(bsp_only.radius.to_bits(), 0x4287_bff5);
        let radius = bsp_only.update(&geometry, &axes, orbit, true, dt);
        assert_eq!(axes.eye(radius).y, 267.8749);

        axes.target.y = 1000.;
        let radius = state.update(&geometry, &axes, orbit, true, dt);
        assert_eq!(radius.to_bits(), 0x429d_213d);
        assert_eq!(axes.eye(radius).y, 1078.565);

        axes.target = Vec3::new(-1300., 80., -525.);
        let mut state = FollowCameraCollision::default();
        let radius = state.update(&geometry, &axes, orbit, true, dt);
        assert_eq!(axes.eye(radius).y, 230.);
        let shortened = state.update(&geometry, &axes, orbit, true, dt);
        assert!((shortened - 56.418068).abs() <= 0.00002);

        geometry.set_occluder_enabled(cache_wall, false);
        assert!(
            axes.probes(150.)
                .into_iter()
                .all(|[a, b]| geometry.cast_segment(a, Vec3::sub(&b, &a)).is_none())
        );
        assert_eq!(state.update(&geometry, &axes, orbit, true, dt), shortened);
        axes.target.y = 1000.;
        let radius = state.update(&geometry, &axes, orbit, true, dt);
        assert!((radius - 67.10807).abs() <= 0.00002);
    }

    #[test]
    fn bsp_triangles_reject_backfaces_without_changing_clump_sidedness() {
        let mut obstacle = panel(Vec3::new(0., 0., 40.));
        let from = Vec3::new_zeros();
        let to = Vec3::new(0., 0., 100.);
        obstacle.meshes[0].evf = Some((1, true));
        assert_eq!(obstacle.cast(from, Vec3::BACK, 100.), Some(40.));
        assert!(obstacle.npc_bsp_clear(from, to));
        obstacle.meshes[0].evf = None;
        obstacle.meshes[0].front_only = true;
        assert_eq!(obstacle.cast(from, Vec3::BACK, 100.), None);
        assert!(!obstacle.npc_bsp_clear(from, to));
        let hit = obstacle.cast(to, Vec3::FRONT, 100.).unwrap();
        assert!((hit - 60.).abs() < 0.001);
    }

    fn panel(center: Vec3) -> CameraCollision {
        let mut world = CameraCollision::default();
        world
            .add_mesh(
                [(-1., -1.), (1., -1.), (1., 1.), (-1., 1.)]
                    .map(|(x, y)| Vec3::new(center.x + x, center.y + y, center.z))
                    .to_vec(),
                vec![[0, 1, 2], [0, 2, 3]],
                false,
                None,
            )
            .unwrap();
        world
    }

    fn axes() -> CameraAxes {
        CameraAxes {
            target: Vec3::new_zeros(),
            away: Vec3::BACK,
            right: Vec3::EAST,
            up: Vec3::UP,
        }
    }

    #[test]
    fn offset_hit_is_delayed_one_update_and_recovery_is_rate_limited() {
        let mut state = FollowCameraCollision::default();
        let mut axes = axes();
        let obstacle = panel(Vec3::new(0., PROBE_OFFSET, 40.));
        assert_eq!(obstacle.cast(axes.target, axes.away, 100.), None);
        assert_eq!(
            obstacle.cast(Vec3::new(0., PROBE_OFFSET, 0.), axes.away, 39.),
            None
        );
        assert_eq!(state.update(&obstacle, &axes, (0, 100.), true, 0.1), 100.);
        let shortened = f32::from_bits(0x422a_d257);
        assert_eq!(
            state.update(&obstacle, &axes, (0, 100.), true, 0.1),
            shortened
        );
        axes.target.x = 2.; // The old hit is inside the box despite all four probe misses.
        assert!((state.update(&obstacle, &axes, (0, 100.), true, 0.1) - shortened).abs() < 0.001);
        axes.target.x = 20.;
        assert!(
            (state.update(&obstacle, &axes, (0, 100.), true, 0.1) - shortened - 10.69).abs()
                < 0.001
        );
        assert_eq!(state.update(&obstacle, &axes, (0, 100.), true, 1.), 100.);
    }

    #[test]
    fn closest_probe_wins_and_explicit_reset_discards_collision_radius() {
        let mut state = FollowCameraCollision::default();
        let axes = axes();
        let mut obstacles = panel(Vec3::new(0., PROBE_OFFSET, 40.));
        obstacles
            .meshes
            .extend(panel(Vec3::new(-PROBE_OFFSET, 0., 2.)).meshes);
        assert_eq!(state.update(&obstacles, &axes, (0, 100.), true, 0.1), 100.);
        assert_eq!(
            state.update(&obstacles, &axes, (0, 100.), true, 0.1),
            PRIMARY_MIN
        );
        assert_eq!(
            state.update(&obstacles, &axes, (0, 100.), false, 0.1),
            PRIMARY_MIN
        );
        assert_eq!(state.update(&obstacles, &axes, (1, 100.), false, 0.1), 100.);
    }

    #[test]
    fn unobstructed_recovery_matches_retail_single_rounding_and_radius_cap() {
        let geometry = CameraCollision::default();
        let axes = axes();
        for (dt, expected) in [
            (1. / 60., 0x41a6_40db),
            (0.05, 0x41c2_c28f),
            (0.8, 0x42c8_0000),
        ] {
            let mut state = FollowCameraCollision {
                orbit: Some((0, 100.)),
                radius: PRIMARY_MIN,
                hit: None,
            };
            assert_eq!(
                state
                    .update(&geometry, &axes, (0, 100.), true, dt)
                    .to_bits(),
                expected
            );
        }
    }

    #[test]
    fn tied_side_probes_cache_the_left_hit_for_recovery() {
        let mut state = FollowCameraCollision::default();
        let mut axes = axes();
        let mut obstacles = panel(Vec3::new(-PROBE_OFFSET, 0., 40.));
        obstacles
            .meshes
            .extend(panel(Vec3::new(PROBE_OFFSET, 0., 40.)).meshes);
        assert_eq!(state.update(&obstacles, &axes, (0, 100.), true, 0.1), 100.);

        axes.target.x = -2.;
        let clear = CameraCollision::default();
        let shortened = f32::from_bits(0x422a_d257);
        assert_eq!(state.update(&clear, &axes, (0, 100.), true, 0.1), shortened);

        axes.target.x = 2.;
        assert!(state.update(&clear, &axes, (0, 100.), true, 0.1) > shortened);
    }

    #[test]
    fn cached_hit_uses_unrounded_face_excess_for_recovery() {
        let clear = CameraCollision::default();
        let orbit = (0, 100.);
        for (x_bits, holds) in [(0x416f_70a3, true), (0x416f_70a4, false)] {
            let mut state = FollowCameraCollision {
                orbit: Some(orbit),
                radius: 40.,
                hit: Some(Hit {
                    point: Vec3::new(f32::from_bits(x_bits), 0., 10.),
                    radius: 40.,
                }),
            };
            let radius = state.update(&clear, &axes(), orbit, true, 0.1);
            assert_eq!(radius, if holds { 40. } else { 50.69 });
        }
    }

    #[test]
    fn translated_oblique_cache_box_matches_the_retail_side_edge() {
        let (sin, cos) = 0.7_f64.sin_cos();
        let (sin, cos) = (sin as f32, cos as f32);
        let axes = CameraAxes {
            target: Vec3::new(8000., 200., 6000.),
            away: Vec3::new(-sin, 0., -cos),
            right: Vec3::new(cos, 0., -sin),
            up: Vec3::new(0., 1., 0.),
        };
        let orbit = (0, 100.);
        let clear = CameraCollision::default();
        for (x_bits, holds) in [(0x45fa_2808, true), (0x45fa_2809, false)] {
            let mut state = FollowCameraCollision {
                orbit: Some(orbit),
                radius: 40.,
                hit: Some(Hit {
                    point: Vec3::new(f32::from_bits(x_bits), 200., f32::from_bits(0x45ba_f5b0)),
                    radius: 40.,
                }),
            };
            let radius = state.update(&clear, &axes, orbit, true, 0.1);
            assert_eq!(radius, if holds { 40. } else { 50.69 });
        }
    }

    #[test]
    fn oblique_probe_segments_match_retail_endpoint_bits() {
        let vec = |bits: [u32; 3]| {
            let [x, y, z] = bits.map(f32::from_bits);
            Vec3::new(x, y, z)
        };
        let axes = CameraAxes {
            target: Vec3::new(8.125, 7.625, -4.25),
            away: vec([0xbf1d_f1ff, 0x3ec3_9a6a, 0xbf30_22fe]),
            right: vec([0x3f3e_9805, 0, 0xbf2a_e8c8]),
            up: vec([0x3e82_9668, 0x3f6c_94e3, 0x3e91_a0c3]),
        };
        let endpoints = axes
            .probes(f32::from_bits(0x42a4_b3b6))
            .map(|pair| pair.map(|v| [v.x.to_bits(), v.y.to_bits(), v.z.to_bits()]));
        assert_eq!(
            endpoints,
            [
                [
                    [0x413f_0cb7, 0x41ab_9a16, 0x3ba6_0c00],
                    [0xc21b_78a2, 0x4253_a547, 0xc262_9ef0],
                ],
                [
                    [0x4089_e692, 0xc0c6_6857, 0xc108_14c2],
                    [0xc239_fefd, 0x41ca_1662, 0xc282_54a9],
                ],
                [
                    [0xc040_d228, 0x40f4_0000, 0x40b7_99b3],
                    [0xc257_48f2, 0x421c_583c, 0xc24b_b0eb],
                ],
                [
                    [0x419a_1a45, 0x40f4_0000, 0xc163_ccda],
                    [0xc1fc_5d5b, 0x421c_583c, 0xc28d_cbac],
                ],
            ]
        );
    }

    #[test]
    fn probe_hit_point_matches_retail_world_and_evf_wrappers() {
        let start = f32::from_bits(0xc06a_25ed);
        let delta = f32::from_bits(0x4106_4f78) - start;
        let point = probe_hit_point(
            Vec3::new(start, start, start),
            Vec3::new(delta, delta, delta),
            f32::from_bits(0x3f5c_ae6f),
        );
        assert_eq!(
            [point.x.to_bits(), point.y.to_bits(), point.z.to_bits()],
            [0x40d7_68b9, 0x40d7_68b9, 0x40d7_68ba],
        );
    }

    #[test]
    fn follow_eye_matches_retail_wide_x_and_rounded_yz() {
        let mut axes = axes();
        axes.target = Vec3::new(48.25, -25., 126.75);
        axes.away = Vec3::new(
            f32::from_bits(0xbf41_579a),
            f32::from_bits(0x3e6d_fae9),
            f32::from_bits(0xbf1c_956a),
        );
        let eye = axes.eye(91.25);
        assert_eq!(
            [eye.x.to_bits(), eye.y.to_bits(), eye.z.to_bits()],
            [0xc1a5_53cd, 0xc072_c508, 0x428d_df7c],
        );
    }

    #[test]
    fn bsp_bounds_preserve_retail_triangle_tolerance() {
        let mut world = CameraCollision::default();
        world
            .add_mesh(
                vec![
                    Vec3::new(-1., -1., 0.),
                    Vec3::new(-1., 1., 0.),
                    Vec3::new(1., -1., 0.),
                ],
                vec![[0, 1, 2]],
                true,
                None,
            )
            .unwrap();
        for (start, end, expected) in [
            (5e-6, 1.000005, Some(0xb6a7_c5ac)),
            (2e-5, 1.00002, None),
            (-1., -5e-6, Some(0x3f80_002a)),
            (-1., -2e-5, None),
        ] {
            let origin = Vec3::new(-0.1, -0.1, start);
            let delta = Vec3::new(0., 0., end - start);
            assert_eq!(
                world.cast_segment(origin, delta).map(f32::to_bits),
                expected
            );
        }

        for (x, y, expected) in [
            (-1.00001, -0.5, Some(0.5)),
            (-1.00003, -0.5, None),
            (-1.00001, -1.00001, Some(0.5)),
            (-1.00003, -1.00003, None),
        ] {
            let origin = Vec3::new(x, y, -1.);
            assert_eq!(world.cast_segment(origin, Vec3::new(0., 0., 2.)), expected);
        }
    }

    #[test]
    fn oblique_bsp_triangle_fraction_matches_retail_edge_math() {
        let vec = |bits: [u32; 3]| {
            let [x, y, z] = bits.map(f32::from_bits);
            Vec3::new(x, y, z)
        };
        for (input, expected) in [
            (
                [
                    [0x43c2_66d4, 0x4358_753c, 0x43bf_771f],
                    [0x4355_a88e, 0x4249_3377, 0xc295_ffdc],
                    [0x43c4_574c, 0xc327_49ab, 0x4222_2f19],
                    [0x432d_9447, 0xc1a4_a36e, 0x4385_f835],
                    [0x43ac_6856, 0x4347_1fb1, 0xc32a_2caa],
                ],
                Some(0x3f00_0000),
            ),
            (
                [
                    [0x43af_c441, 0xc105_538a, 0x4370_db7a],
                    [0xc36c_8bf0, 0x4233_dfe4, 0xc364_6e03],
                    [0x438d_30c0, 0x42ce_90ce, 0x4394_6307],
                    [0x4382_6b5d, 0x4396_138c, 0xc376_2be1],
                    [0xc3ed_ecc9, 0xc3e2_06b2, 0x440c_2bb0],
                ],
                None,
            ),
        ] {
            let [a, b, c, origin, delta] = input.map(vec);
            let mut world = CameraCollision::default();
            world
                .add_mesh(vec![a, b, c], vec![[0, 1, 2]], true, None)
                .unwrap();
            assert_eq!(
                world.cast_segment(origin, delta).map(f32::to_bits),
                expected
            );
        }
    }
}
