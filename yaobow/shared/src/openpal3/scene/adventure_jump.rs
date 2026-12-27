use radiance::math::Vec3;

use crate::openpal3::{combat::target_picking::PickRay, loaders::nav_loader::NavUnknown2};

const GRAVITY: f32 = 490.;
const APEX_CLEARANCE: f32 = 50.;
const MAX_RANGE: f32 = 168.;

pub(super) fn capped_target(start: Vec3, target: Vec3) -> Vec3 {
    let displacement = Vec3::sub(&target, &start);
    let distance = displacement.norm();
    if distance > MAX_RANGE {
        Vec3::add(
            &start,
            &Vec3::scalar_mul(MAX_RANGE / distance, &displacement),
        )
    } else {
        target
    }
}

type Cell = (i32, i32);

// 4218b0 / 421820 use distinct predicates and recheck the endpoints after the scan.
pub(super) fn landing_fallback(
    start: Cell,
    target: Cell,
    mut within_fence: impl FnMut(Cell) -> bool,
    mut walkable: impl FnMut(Cell) -> bool,
) -> Option<Cell> {
    let (mut x, mut z) = start;
    let dx = i64::from(target.0) - i64::from(x);
    let dz = i64::from(target.1) - i64::from(z);
    let (ax, az) = (dx.abs(), dz.abs());
    let (major, minor) = (ax.max(az), ax.min(az));
    let (sx, sz) = (dx.signum() as i32, dz.signum() as i32);
    let steep = az > ax;
    let mut error = 2 * minor - major;
    let mut last = start;
    for _ in 0..major {
        if !within_fence((x, z)) {
            return Some(last);
        }
        if walkable((x, z)) {
            last = (x, z);
        }
        if error >= 0 {
            if steep {
                x += sx;
            } else {
                z += sz;
            }
            error -= 2 * major;
        }
        if steep {
            z += sz;
        } else {
            x += sx;
        }
        error += 2 * minor;
    }
    (!walkable(start) || !walkable(target)).then_some(last)
}

pub(super) fn pick_world(
    ray: &PickRay,
    meshes: &[NavUnknown2],
    far_clip: f32,
    actor_height: f32,
) -> Option<(usize, Vec3)> {
    let origin = ray.point_at(far_clip - 300.);
    let direction = ray.direction();
    for (layer, mesh) in meshes.iter().take(2).enumerate().rev() {
        if let Some(point) = pick_mesh(origin, direction, mesh) {
            return Some((layer, point));
        }
    }
    pick_plane(origin, direction, actor_height).map(|point| (0, point))
}

pub(super) fn pick_steering_layer(
    ray: &PickRay,
    mesh: Option<&NavUnknown2>,
    far_clip: f32,
    actor_height: f32,
) -> Option<Vec3> {
    let origin = ray.point_at(far_clip - 300.);
    let direction = ray.direction();
    let visible = |point: &Vec3| {
        let depth = Vec3::dot(&Vec3::sub(point, &ray.point_at(0.)), &direction);
        (0. ..=far_clip).contains(&depth)
    };
    mesh.and_then(|mesh| pick_mesh(origin, direction, mesh))
        .filter(visible)
        .or_else(|| pick_plane(origin, direction, actor_height).filter(visible))
}

fn pick_mesh(origin: Vec3, direction: Vec3, mesh: &NavUnknown2) -> Option<Vec3> {
    let distance = mesh
        .unknown22
        .iter()
        .filter_map(|indices| {
            let a = *mesh.unknown21.get(usize::from(indices.unknown1))?;
            let b = *mesh.unknown21.get(usize::from(indices.unknown2))?;
            let c = *mesh.unknown21.get(usize::from(indices.unknown3))?;
            triangle_distance(origin, direction, a, b, c)
        })
        .min_by(|a, b| a.abs().total_cmp(&b.abs()))?;
    Some(Vec3::add(&origin, &Vec3::scalar_mul(distance, &direction)))
}

fn pick_plane(origin: Vec3, direction: Vec3, actor_height: f32) -> Option<Vec3> {
    let distance = (actor_height - origin.y) / direction.y;
    distance
        .is_finite()
        .then(|| Vec3::add(&origin, &Vec3::scalar_mul(distance, &direction)))
}

fn triangle_distance(origin: Vec3, direction: Vec3, a: Vec3, b: Vec3, c: Vec3) -> Option<f32> {
    let ab = Vec3::sub(&b, &a);
    let ac = Vec3::sub(&c, &a);
    let p = Vec3::cross(&direction, &ac);
    let det = Vec3::dot(&ab, &p);
    if det.abs() < f32::EPSILON {
        return None;
    }
    let t = Vec3::sub(&origin, &a);
    let u = Vec3::dot(&t, &p) / det;
    let q = Vec3::cross(&t, &ab);
    let v = Vec3::dot(&direction, &q) / det;
    let distance = Vec3::dot(&ac, &q) / det;
    (u >= 0. && v >= 0. && u + v <= 1. && distance.is_finite()).then_some(distance)
}

pub(super) struct JumpFlight {
    velocity: Vec3,
    descending: bool,
    target: Vec3,
}

impl JumpFlight {
    pub(super) fn new(start: Vec3, target: Vec3) -> Self {
        let rise = target.y - start.y;
        let time = (2. * APEX_CLEARANCE / GRAVITY).sqrt()
            + (2. * (APEX_CLEARANCE + rise.abs()) / GRAVITY).sqrt();
        Self {
            velocity: Vec3::new(
                (target.x - start.x) / time,
                (2. * GRAVITY * (APEX_CLEARANCE + rise.max(0.))).sqrt(),
                (target.z - start.z) / time,
            ),
            descending: false,
            target,
        }
    }

    pub(super) fn advance(&mut self, position: &mut Vec3, dt: f32) -> bool {
        *position = Vec3::add(position, &Vec3::scalar_mul(dt, &self.velocity));
        self.velocity.y -= GRAVITY * dt;
        if self.descending && position.y < self.target.y {
            *position = self.target;
            return true;
        }
        self.descending |= self.velocity.y < 0.;
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn elevation_limits_horizontal_reach_before_the_landing_cell_is_chosen() {
        let start = Vec3::new(10., 20., 30.);
        for height in [-140., 180.] {
            let landing = capped_target(start, Vec3::new(130., height, 30.));
            assert!((landing.x - 110.8).abs() < 0.001);
            assert_eq!(landing.z, 30.);
        }
        let level = capped_target(start, Vec3::new(130., 20., 30.));
        assert_eq!(level.x, 130.);
    }

    #[test]
    fn landing_ray_skips_non_walkable_cells_but_respects_fences() {
        let walkable = |(x, _)| x != 1 && x != 4;
        assert_eq!(landing_fallback((0, 0), (3, 0), |_| true, walkable), None);
        assert_eq!(
            landing_fallback((0, 0), (4, 0), |_| true, walkable),
            Some((3, 0))
        );
        assert_eq!(
            landing_fallback((0, 0), (4, 0), |(x, _)| x != 2, walkable),
            Some((0, 0))
        );
        assert_eq!(landing_fallback((2, 2), (2, 2), |_| false, |_| true), None);
    }

    #[test]
    fn landing_requires_strict_crossing_after_apex() {
        let mut flight = JumpFlight {
            velocity: Vec3::new(10., -10., 5.),
            descending: true,
            target: Vec3::new(42., 0., 8.),
        };
        let mut position = Vec3::new(0., 5., 0.);
        assert!(!flight.advance(&mut position, 0.5));
        assert_eq!((position.x, position.y, position.z), (5., 0., 2.5));
        assert!(flight.advance(&mut position, 0.01));
        assert_eq!((position.x, position.y, position.z), (42., 0., 8.));
    }

    #[test]
    fn nav_triangle_intersection_is_two_sided_and_accepts_edges() {
        let a = Vec3::new_zeros();
        let b = Vec3::new(0., 0., 4.);
        let c = Vec3::new(4., 0., 0.);
        let origin = Vec3::new(2., 10., 2.);
        assert_eq!(triangle_distance(origin, Vec3::UP, a, b, c), Some(-10.));
        assert_eq!(triangle_distance(origin, Vec3::UP, c, b, a), Some(-10.));
        assert_eq!(
            triangle_distance(Vec3::new(3., 10., 2.), Vec3::UP, a, b, c),
            None
        );
    }
}
