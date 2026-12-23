use radiance::math::Mat44;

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

/// Affine point transform with the accumulation order of RenderWare's Windows SSE backends.
pub fn transform_renderware_point(mat: &Mat44, [x, y, z]: [f32; 3]) -> [f32; 3] {
    [0, 1, 2].map(|i| {
        let [a, b, c, t] = mat[i];
        (a * x + t) + (b * y + c * z)
    })
}

/// Extension trait adding RenderWare-compatible point transforms to `Mat44`.
pub trait RenderWareMat44Ext {
    fn transform_renderware_point(&self, point: [f32; 3]) -> [f32; 3];
}

impl RenderWareMat44Ext for Mat44 {
    fn transform_renderware_point(&self, point: [f32; 3]) -> [f32; 3] {
        transform_renderware_point(self, point)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renderware_sqrt_rounds_positive_normals_to_table_grid() {
        let v = 2.0001_f32;
        let expected = f32::from_bits((v.to_bits() + 0x800) & !0xfff).sqrt();
        assert_eq!(renderware_sqrt(v).to_bits(), expected.to_bits());
        assert_eq!(renderware_sqrt(0.0), 0.0);
    }

    #[test]
    fn transform_renderware_point_matches_sse_accumulation_order() {
        let mut m = Mat44::new_identity();
        m[0] = [1.5, 2.0, -0.5, 10.0];
        m[1] = [0.25, -3.0, 4.0, -5.0];
        m[2] = [-1.0, 0.5, 2.5, 7.0];
        let p = [3.0, -2.0, 5.0];
        let out = transform_renderware_point(&m, p);
        assert_eq!(
            out,
            [
                (1.5 * 3.0 + 10.0) + (2.0 * -2.0 + -0.5 * 5.0),
                (0.25 * 3.0 + -5.0) + (-3.0 * -2.0 + 4.0 * 5.0),
                (-1.0 * 3.0 + 7.0) + (0.5 * -2.0 + 2.5 * 5.0),
            ]
        );
    }
}
