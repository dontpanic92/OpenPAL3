use std::rc::Rc;

use crate::math::Vec3;

use super::{AARayDirection, RayHit};

struct Triangle {
    indices: [u32; 3],
    aabb_min: Vec3,
    aabb_max: Vec3,
}

impl Triangle {
    pub fn new(indices: [u32; 3], vertices: &Vec<Vec3>) -> Self {
        let a = vertices[indices[0] as usize];
        let b = vertices[indices[1] as usize];
        let c = vertices[indices[2] as usize];
        let aabb_min = Vec3::new(
            a.x.min(b.x).min(c.x),
            a.y.min(b.y).min(c.y),
            a.z.min(b.z).min(c.z),
        );
        let aabb_max = Vec3::new(
            a.x.max(b.x).max(c.x),
            a.y.max(b.y).max(c.y),
            a.z.max(b.z).max(c.z),
        );

        Self {
            indices,
            aabb_min,
            aabb_max,
        }
    }

    pub fn cast_aaray(
        &self,
        ray_origin: &Vec3,
        aaray: AARayDirection,
        vertices: &Vec<Vec3>,
    ) -> Option<f32> {
        let aabb_min = self.aabb_min;
        let aabb_max = self.aabb_max;
        let ray_direction = aaray.get_direction();

        if ray_direction.x != 0. {
            if ray_origin.y < aabb_min.y
                || ray_origin.y > aabb_max.y
                || ray_origin.z < aabb_min.z
                || ray_origin.z > aabb_max.z
            {
                return None;
            }
        } else if ray_direction.y != 0. {
            if ray_origin.x < aabb_min.x
                || ray_origin.x > aabb_max.x
                || ray_origin.z < aabb_min.z
                || ray_origin.z > aabb_max.z
            {
                return None;
            }
        } else if ray_direction.z != 0. {
            if ray_origin.x < aabb_min.x
                || ray_origin.x > aabb_max.x
                || ray_origin.y < aabb_min.y
                || ray_origin.y > aabb_max.y
            {
                return None;
            }
        }

        self.cast_ray(ray_origin, &ray_direction, vertices)
    }

    pub fn cast_ray(
        &self,
        ray_origin: &Vec3,
        ray_direction: &Vec3,
        vertices: &Vec<Vec3>,
    ) -> Option<f32> {
        const EPSILON: f32 = 0.00001;
        let edge1 = Vec3::sub(
            &vertices[self.indices[1] as usize],
            &vertices[self.indices[0] as usize],
        );
        let edge2 = Vec3::sub(
            &vertices[self.indices[2] as usize],
            &vertices[self.indices[0] as usize],
        );

        let h = Vec3::cross(&ray_direction, &edge2);
        let a = Vec3::dot(&edge1, &h);

        if a > -EPSILON && a < EPSILON {
            // println!("none1");
            return None;
        }

        let f = 1.0 / a;
        let s = Vec3::sub(&ray_origin, &vertices[self.indices[0] as usize]);
        let u = f * Vec3::dot(&s, &h);
        if u < 0.0 || u > 1.0 {
            // println!("none2");
            return None;
        }

        let q = Vec3::cross(&s, &edge1);
        let v = f * Vec3::dot(&ray_direction, &q);

        if v < 0.0 || u + v > 1.0 {
            // println!("none3");
            return None;
        }

        let t = f * Vec3::dot(&edge2, &q);

        if t > EPSILON {
            Some(t)
        } else {
            // println!("none4 t: {}", t);
            None
        }
    }

    fn sphere_contact(&self, center: &Vec3, radius: f32, vertices: &[Vec3]) -> Option<Vec3> {
        let min = self.aabb_min;
        let max = self.aabb_max;
        if center.x < min.x - radius
            || center.x > max.x + radius
            || center.y < min.y - radius
            || center.y > max.y + radius
            || center.z < min.z - radius
            || center.z > max.z + radius
        {
            return None;
        }

        let [a, b, c] = self.indices.map(|index| vertices[index as usize]);
        let n = Vec3::cross(&Vec3::sub(&b, &a), &Vec3::sub(&c, &a));
        let n2 = n.norm2();
        if n2 > 0. {
            let plane_offset = Vec3::dot(&Vec3::sub(center, &a), &n) / n2;
            let projected = Vec3::sub(center, &Vec3::scalar_mul(plane_offset, &n));
            if [(a, b), (b, c), (c, a)].into_iter().all(|(start, end)| {
                let edge = Vec3::sub(&end, &start);
                let to_point = Vec3::sub(&projected, &start);
                Vec3::dot(&Vec3::cross(&edge, &to_point), &n) >= 0.
            }) {
                return (plane_offset * plane_offset * n2 < radius * radius).then_some(projected);
            }
        }

        [(a, b), (b, c), (c, a)]
            .into_iter()
            .map(|(start, end)| {
                let edge = Vec3::sub(&end, &start);
                let len2 = edge.norm2();
                let fraction = if len2 > 0. {
                    (Vec3::dot(&Vec3::sub(center, &start), &edge) / len2).clamp(0., 1.)
                } else {
                    0.
                };
                let point = Vec3::add(&start, &Vec3::scalar_mul(fraction, &edge));
                (Vec3::sub(center, &point).norm2(), point)
            })
            .filter(|(distance2, _)| *distance2 < radius * radius)
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(_, point)| point)
    }
}

pub struct Mesh {
    vertices: Vec<Vec3>,
    triangles: Vec<Triangle>,
    prelight: Option<Rc<[u32]>>,
}

impl Mesh {
    /// Closest triangle contact inside the sphere, including edges and vertices.
    pub fn sphere_contact(&self, center: &Vec3, radius: f32) -> Option<Vec3> {
        self.triangles
            .iter()
            .filter_map(|triangle| triangle.sphere_contact(center, radius, &self.vertices))
            .min_by(|a, b| {
                Vec3::sub(center, a)
                    .norm2()
                    .total_cmp(&Vec3::sub(center, b).norm2())
            })
    }

    pub fn new(vertices: Vec<Vec3>, indices: Vec<u32>, prelight: Option<Rc<[u32]>>) -> Self {
        let mut triangles = Vec::new();
        for i in (0..indices.len()).step_by(3) {
            triangles.push(Triangle::new(
                [indices[i], indices[i + 1], indices[i + 2]],
                &vertices,
            ));
        }

        let prelight = prelight.filter(|colors| colors.len() == vertices.len());
        Self {
            vertices,
            triangles,
            prelight,
        }
    }

    pub(super) fn cast_aaray_hit(
        &self,
        origin: &Vec3,
        direction: AARayDirection,
    ) -> Option<RayHit> {
        self.nearest_triangle(|triangle| triangle.cast_aaray(origin, direction, &self.vertices))
    }

    pub fn cast_ray(&self, origin: &Vec3, direction: &Vec3) -> Option<f32> {
        self.cast_ray_hit(origin, direction).map(|hit| hit.depth)
    }

    pub(super) fn cast_ray_hit(&self, origin: &Vec3, direction: &Vec3) -> Option<RayHit> {
        self.nearest_triangle(|triangle| triangle.cast_ray(origin, direction, &self.vertices))
    }

    fn nearest_triangle(&self, cast: impl Fn(&Triangle) -> Option<f32>) -> Option<RayHit> {
        let mut nearest: Option<(f32, &Triangle)> = None;
        for triangle in &self.triangles {
            if let Some(depth) = cast(triangle)
                && nearest.is_none_or(|(best, _)| depth < best)
            {
                nearest = Some((depth, triangle));
            }
        }
        let (depth, triangle) = nearest?;
        Some(RayHit {
            depth,
            prelight: self
                .prelight
                .as_ref()
                .map(|rgba| triangle.indices.map(|index| rgba[index as usize])),
        })
    }
}
