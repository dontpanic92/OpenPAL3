mod aabb;
mod mat;
mod quaternion;
mod rect;
mod transform;
mod vec;

pub use aabb::{aabb_visible, transform_aabb};
pub use mat::Mat44;
pub use quaternion::Quaternion;
pub use rect::Rect;
pub use transform::Transform;
pub use vec::{Vec2, Vec3};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BoundingSphere {
    pub center: [f32; 3],
    pub radius: f32,
}

