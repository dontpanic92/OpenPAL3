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

/// RenderWare rounds positive normal inputs to the square-root table grid
/// before taking the square root.
pub fn renderware_sqrt(value: f32) -> f32 {
    if value.is_normal() && value > 0.0 {
        let rounded = f32::from_bits((value.to_bits() + 0x800) & !0xfff);
        if rounded.is_finite() {
            return rounded.sqrt();
        }
    }
    value.sqrt()
}
