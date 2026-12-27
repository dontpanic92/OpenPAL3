use radiance::{
    math::{Mat44, Vec3},
    scene::Camera,
};

use super::movement::{finite, normalize};

pub(in super::super) struct PickRay {
    origin: Vec3,
    direction: Vec3,
}

impl PickRay {
    pub(crate) fn direction(&self) -> Vec3 {
        self.direction
    }

    pub fn point_at(&self, distance: f32) -> Vec3 {
        Vec3::add(&self.origin, &Vec3::scalar_mul(distance, &self.direction))
    }

    pub(crate) fn bounds_depth(&self, min: [f32; 3], max: [f32; 3], far: f32) -> Option<f32> {
        let mut near = 0_f32;
        let mut far = far;
        let origin = [self.origin.x, self.origin.y, self.origin.z];
        let direction = [self.direction.x, self.direction.y, self.direction.z];
        for i in 0..3 {
            if !min[i].is_finite() || !max[i].is_finite() || min[i] > max[i] {
                return None;
            }
            if direction[i].abs() <= f32::EPSILON {
                if origin[i] < min[i] || origin[i] > max[i] {
                    return None;
                }
            } else {
                let a = (min[i] - origin[i]) / direction[i];
                let b = (max[i] - origin[i]) / direction[i];
                near = near.max(a.min(b));
                far = far.min(a.max(b));
                if near > far {
                    return None;
                }
            }
        }
        Some(near)
    }

    /// Original 41cac0 -> gbCamera::GetRayToScreen. Scene picking uses the
    /// whole viewport, independently of the centered 800x600 HUD canvas.
    pub fn from_screen(camera: &Camera, size: [f32; 2], mouse: [f32; 2]) -> Option<Self> {
        if size
            .into_iter()
            .any(|value| !value.is_finite() || value < 1.)
            || mouse
                .into_iter()
                .any(|value| !value.is_finite() || value.abs() > i32::MAX as f32)
        {
            return None;
        }
        let ndc = std::array::from_fn::<_, 2, _>(|axis| {
            (f64::from(mouse[axis] as i32) / (f64::from(size[axis] as i32) * 0.5) - 1.) as f32
        });
        let projection = camera.projection_matrix();
        let near = camera.near_clip();
        let half_width = (f64::from(near) / f64::from(projection[0][0])) as f32;
        let half_height = (f64::from(near) / f64::from(projection[1][1])) as f32;
        let local = [ndc[0] * half_width, -ndc[1] * half_height, -near];
        let transform = camera.transform().matrix();
        let rotated: [f32; 3] = std::array::from_fn(|row| {
            (0..3)
                .map(|axis| f64::from(transform[row][axis]) * f64::from(local[axis]))
                .sum::<f64>() as f32
        });
        let origin = camera.transform().position();
        let direction = normalize(Vec3::new(rotated[0], rotated[1], rotated[2]));
        (finite(origin) && finite(direction)).then_some(Self { origin, direction })
    }

    /// Original 50a560 builds a yaw-only box from the active clip's bounds;
    /// gbRay::IsColOBB tests an unbounded line, not a forward near/far segment.
    pub fn hits_actor(&self, min: Vec3, max: Vec3, transform: &Mat44) -> bool {
        if !finite(min) || !finite(max) || min.x > max.x || min.y > max.y || min.z > max.z {
            return false;
        }
        let yaw = f64::from(transform[0][2].atan2(transform[2][2]));
        let (sin, cos) = (yaw.sin() as f32, yaw.cos() as f32);
        let axes = [Vec3::new(cos, 0., -sin), Vec3::UP, Vec3::new(sin, 0., cos)];
        let minimum = [min.x, min.y, min.z];
        let maximum = [max.x, max.y, max.z];
        let center: [f32; 3] = std::array::from_fn(|axis| {
            ((f64::from(minimum[axis]) + f64::from(maximum[axis])) * 0.5) as f32
        });
        let half: [f32; 3] = std::array::from_fn(|axis| (maximum[axis] - minimum[axis]) * 0.5);
        let rotate = |point: [f32; 3]| {
            Vec3::new(
                (f64::from(point[0]) * f64::from(cos) + f64::from(point[2]) * f64::from(sin))
                    as f32,
                point[1],
                (-f64::from(point[0]) * f64::from(sin) + f64::from(point[2]) * f64::from(cos))
                    as f32,
            )
        };
        let mut center = rotate(center);
        center.x += transform[0][3];
        center.y += transform[1][3];
        center.z += transform[2][3];
        let offset = rotate(half);
        let positive = Vec3::new(
            center.x + offset.x,
            center.y + offset.y,
            center.z + offset.z,
        );
        let negative = Vec3::new(
            center.x - offset.x,
            center.y - offset.y,
            center.z - offset.z,
        );
        self.hits_box_planes(axes, positive, negative)
    }

    pub(crate) fn hits_oriented_box(&self, transform: &Mat44, size: Vec3) -> bool {
        if !finite(size) || size.x < 0. || size.y < 0. || size.z < 0. {
            return false;
        }
        let axes =
            std::array::from_fn(|i| Vec3::new(transform[0][i], transform[1][i], transform[2][i]));
        let corner = |sign: f64| {
            let component = |row: usize| {
                ((f64::from(transform[row][2]) * f64::from(size.z)
                    + f64::from(transform[row][1]) * f64::from(size.y)
                    + f64::from(transform[row][0]) * f64::from(size.x))
                    * (sign * 0.5)
                    + f64::from(transform[row][3])) as f32
            };
            Vec3::new(component(0), component(1), component(2))
        };
        self.hits_box_planes(axes, corner(1.), corner(-1.))
    }

    fn hits_box_planes(&self, axes: [Vec3; 3], positive: Vec3, negative: Vec3) -> bool {
        if !finite(positive) || !finite(negative) {
            return false;
        }
        let mut lower = f32::NEG_INFINITY;
        let mut upper = f32::INFINITY;
        for axis in axes {
            let denominator = dot(axis, self.direction) as f32;
            let intersection = |point: Vec3| {
                // Native uses FLT_MAX for BOTH planes when nearly parallel,
                // including a line whose origin is inside that slab.
                if f64::from(denominator).abs() < 0.000001 {
                    f32::MAX
                } else {
                    let delta = Vec3::new(
                        point.x - self.origin.x,
                        point.y - self.origin.y,
                        point.z - self.origin.z,
                    );
                    (dot(delta, axis) / f64::from(denominator)) as f32
                }
            };
            let first = intersection(positive);
            let second = intersection(negative);
            lower = lower.max(first.min(second));
            upper = upper.min(first.max(second));
        }
        lower <= upper
    }
}

fn dot(a: Vec3, b: Vec3) -> f64 {
    f64::from(a.x) * f64::from(b.x)
        + f64::from(a.y) * f64::from(b.y)
        + f64::from(a.z) * f64::from(b.z)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::openpal3::combat::{camera::configure_projection, movement::apply_heading};
    use radiance::math::Transform;

    #[test]
    fn native_line_hits_behind_eye_but_rejects_an_inside_parallel_slab() {
        let ray = PickRay {
            origin: Vec3::new(0., 0., 0.),
            direction: normalize(Vec3::new(1., 1., 1.)),
        };
        let min = Vec3::new(-1., -1., -1.);
        let max = Vec3::new(1., 1., 1.);
        let mut transform = Transform::new();
        transform.set_position(&Vec3::new(-10., -10., -10.));
        assert!(ray.hits_actor(min, max, transform.matrix()));
        let parallel = PickRay {
            origin: Vec3::new(0., 0., 0.),
            direction: Vec3::new(0., 0., -1.),
        };
        assert!(!parallel.hits_actor(min, max, &Mat44::new_identity()));
        assert!(PickRay::from_screen(&Camera::new(), [0., 600.], [1., 1.]).is_none());
    }

    #[test]
    #[ignore = "requires PAL3_TARGET_PICKING_ORACLE from local original EXE/DLL"]
    fn screen_rays_and_active_clip_boxes_match_original() {
        let native: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_TARGET_PICKING_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        let vector = |value: &serde_json::Value| {
            Vec3::new(
                value[0].as_f64().unwrap() as f32,
                value[1].as_f64().unwrap() as f32,
                value[2].as_f64().unwrap() as f32,
            )
        };
        let reflect = |value: Vec3| Vec3::new(-value.x, value.y, -value.z);
        for case in native["rays"].as_array().unwrap() {
            let size = [
                case["width"].as_f64().unwrap() as f32,
                case["height"].as_f64().unwrap() as f32,
            ];
            let mouse = [
                case["mouse"][0].as_f64().unwrap() as f32,
                case["mouse"][1].as_f64().unwrap() as f32,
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
            let actual = PickRay::from_screen(&camera, size, mouse).unwrap();
            let expected = case["ray"].as_array().unwrap();
            for (index, value) in [
                actual.origin.x,
                actual.origin.y,
                actual.origin.z,
                actual.direction.x,
                actual.direction.y,
                actual.direction.z,
            ]
            .into_iter()
            .enumerate()
            {
                let expected = expected[index].as_f64().unwrap() as f32
                    * if index % 3 == 1 { 1. } else { -1. };
                assert!(
                    (value - expected).abs() < 0.00001,
                    "{index}: {value} vs {expected}, {case}"
                );
            }
        }
        for case in native["collisions"].as_array().unwrap() {
            let mut transform = Transform::new();
            apply_heading(&mut transform, case["yaw"].as_f64().unwrap() as f32);
            transform.set_position(&reflect(vector(&case["position"])));
            let min = vector(&case["minimum"]);
            let max = vector(&case["maximum"]);
            let ray = PickRay {
                origin: reflect(vector(&case["origin"])),
                direction: reflect(vector(&case["direction"])),
            };
            let actual = ray.hits_actor(
                Vec3::new(-max.x, min.y, -max.z),
                Vec3::new(-min.x, max.y, -min.z),
                transform.matrix(),
            );
            assert_eq!(actual, case["hit"].as_bool().unwrap(), "{case}");
        }
    }
}
