use std::rc::Rc;

use crate::math::Vec3;

mod mesh;
mod script;

pub use script::{ScriptRayCaster, wrap_ray_caster};

pub struct RayCaster {
    colliders: Vec<mesh::Mesh>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RayHit {
    pub depth: f32,
    /// Authored RenderWare RGBA bytes, packed in little-endian order.
    pub prelight: Option<[u32; 3]>,
}

impl RayCaster {
    pub fn new() -> Self {
        Self {
            colliders: Vec::new(),
        }
    }

    pub fn add_mesh(&mut self, vertices: Vec<Vec3>, indices: Vec<u32>) {
        self.add_mesh_with_prelight(vertices, indices, None);
    }

    pub(crate) fn add_mesh_with_prelight(
        &mut self,
        vertices: Vec<Vec3>,
        indices: Vec<u32>,
        prelight: Option<Rc<[u32]>>,
    ) {
        self.colliders
            .push(mesh::Mesh::new(vertices, indices, prelight));
    }

    pub fn is_empty(&self) -> bool {
        self.colliders.is_empty()
    }

    pub fn meshes(&self) -> impl Iterator<Item = &mesh::Mesh> {
        self.colliders.iter()
    }

    pub fn cast_aaray(&self, ray_origin: &Vec3, ray_direction: AARayDirection) -> Option<f32> {
        self.cast_aaray_hit(ray_origin, ray_direction)
            .map(|hit| hit.depth)
    }

    pub fn cast_ray(&self, ray_origin: &Vec3, ray_direction: &Vec3) -> Option<f32> {
        self.cast_ray_hit(ray_origin, ray_direction)
            .map(|hit| hit.depth)
    }

    pub fn cast_aaray_hit(&self, origin: &Vec3, direction: AARayDirection) -> Option<RayHit> {
        self.nearest_hit(|mesh| mesh.cast_aaray_hit(origin, direction))
    }

    pub fn cast_ray_hit(&self, origin: &Vec3, direction: &Vec3) -> Option<RayHit> {
        self.nearest_hit(|mesh| mesh.cast_ray_hit(origin, direction))
    }

    fn nearest_hit(&self, cast: impl Fn(&mesh::Mesh) -> Option<RayHit>) -> Option<RayHit> {
        let mut min_distance = f32::MAX;
        let mut nearest = None;
        for hit in self.colliders.iter().filter_map(cast) {
            if hit.depth < min_distance {
                min_distance = hit.depth;
                nearest = Some(hit);
            }
        }
        nearest
    }
}

#[derive(Clone, Copy)]
pub enum AARayDirection {
    X,
    Y,
    Z,
    NX,
    NY,
    NZ,
}

impl AARayDirection {
    pub fn get_direction(&self) -> Vec3 {
        match self {
            AARayDirection::X => Vec3::new(1., 0., 0.),
            AARayDirection::Y => Vec3::new(0., 1., 0.),
            AARayDirection::Z => Vec3::new(0., 0., 1.),
            AARayDirection::NX => Vec3::new(-1., 0., 0.),
            AARayDirection::NY => Vec3::new(0., -1., 0.),
            AARayDirection::NZ => Vec3::new(0., 0., -1.),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ray_hit_keeps_the_winning_triangles_prelight_and_first_tie() {
        let mut caster = RayCaster::new();
        let triangle = |y| {
            [
                Vec3::new(0., y, 0.),
                Vec3::new(4., y, 0.),
                Vec3::new(0., y, 4.),
            ]
        };
        let vertices = [triangle(1.), triangle(2.), triangle(2.)].concat();
        caster.add_mesh_with_prelight(
            vertices,
            (0..9).collect(),
            Some(Rc::from([1, 2, 3, 4, 5, 6, 7, 8, 9])),
        );
        caster.add_mesh_with_prelight(
            triangle(2.).to_vec(),
            vec![0, 1, 2],
            Some(Rc::from([10, 11, 12])),
        );
        let origin = Vec3::new(1., 5., 1.);
        let expected = RayHit {
            depth: 3.,
            prelight: Some([4, 5, 6]),
        };
        assert_eq!(
            caster.cast_aaray_hit(&origin, AARayDirection::NY),
            Some(expected)
        );
        assert_eq!(
            caster.cast_ray_hit(&origin, &Vec3::new(0., -1., 0.)),
            Some(expected)
        );
        caster.add_mesh(triangle(3.).to_vec(), vec![0, 1, 2]);
        assert_eq!(
            caster.cast_aaray_hit(&origin, AARayDirection::NY),
            Some(RayHit {
                depth: 2.,
                prelight: None
            })
        );
    }
}
