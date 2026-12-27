use super::{Geometry, skinned_mesh::SkinMatrix};

type Aabb = ([f32; 3], [f32; 3]);

#[derive(Clone, Copy)]
struct Box3 {
    min: [f32; 3],
    max: [f32; 3],
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        math::{Mat44, Vec3},
        rendering::{MaterialDef, TEXTURED_NO_LIGHT_PROGRAM},
    };

    #[test]
    fn draw_bounds_cover_weighted_and_first_joint_poses() {
        let points = [Vec3::new(2., -1., 6.), Vec3::new(-3., 7., 0.)];
        let geometry = Geometry::new(
            &points,
            None,
            &[],
            vec![0, 1],
            MaterialDef::builder(&TEXTURED_NO_LIGHT_PROGRAM).build(),
        );
        let mut first = Mat44::new_identity();
        first[0][3] = -80.;
        let mut second = Mat44::new_identity();
        second[0][0] = -2.;
        second[0][1] = 0.5;
        second[0][3] = 120.;
        let palette = [SkinMatrix::new(first), SkinMatrix::new(second)];
        let bounds = SkinBounds::new(
            &[geometry],
            &[[0, 1, 0, 0], [9, 1, 0, 0]],
            &[[0., 1.00009, 0., 0.], [0.; 4]],
            2,
        )
        .unwrap();
        let (min, max) = bounds.posed(&palette).unwrap();
        let weighted = Vec3::scalar_mul(1.00009, &palette[1].position(&points[0]));
        for p in [weighted, palette[0].position(&points[0]), points[1]] {
            for (axis, v) in [p.x, p.y, p.z].into_iter().enumerate() {
                assert!((min[axis]..=max[axis]).contains(&v));
            }
        }
        first[3][3] = 2.;
        assert!(
            bounds
                .posed(&[SkinMatrix::new(first), palette[1]])
                .is_none()
        );
    }
}

impl Box3 {
    const EMPTY: Self = Self {
        min: [f32::INFINITY; 3],
        max: [f32::NEG_INFINITY; 3],
    };

    fn extend(&mut self, p: [f32; 3]) {
        for (i, x) in p.into_iter().enumerate() {
            self.min[i] = self.min[i].min(x);
            self.max[i] = self.max[i].max(x);
        }
    }
}

pub(super) struct SkinBounds {
    joints: Vec<(usize, Box3)>,
    untransformed: Box3,
}

impl SkinBounds {
    pub(super) fn new(
        geometries: &[Geometry],
        indices: &[[usize; 4]],
        weights: &[[f32; 4]],
        joint_count: usize,
    ) -> Option<Self> {
        if joint_count == 0 {
            return None;
        }
        let mut boxes = vec![Box3::EMPTY; joint_count];
        let mut untransformed = Box3::EMPTY;
        for geometry in geometries {
            for i in 0..geometry.vertices.count() {
                let v = geometry.vertices.position(i)?;
                let p = [v.x, v.y, v.z];
                let ids = indices.get(i)?;
                let weights = weights.get(i)?;
                if !p.into_iter().all(f32::is_finite) {
                    return None;
                }
                let mut sum = 0.;
                for (&joint, &weight) in ids.iter().zip(weights) {
                    if !weight.is_finite() || weight < 0. {
                        return None;
                    }
                    if weight > 0.
                        && let Some(bounds) = boxes.get_mut(joint)
                    {
                        bounds.extend(p);
                        sum += weight;
                    }
                }
                if sum != 0. && !(0.5..=2.).contains(&sum) {
                    return None;
                }
                // The shadow pose always uses the first influence, as does the
                // visible pose when no usable weight remains.
                if let Some(bounds) = boxes.get_mut(ids[0]) {
                    bounds.extend(p);
                } else {
                    untransformed.extend(p);
                }
            }
        }
        Some(Self {
            joints: boxes
                .into_iter()
                .enumerate()
                .filter(|(_, bounds)| bounds.min[0].is_finite())
                .collect(),
            untransformed,
        })
    }

    pub(super) fn posed(&self, matrices: &[SkinMatrix]) -> Option<Aabb> {
        let mut min = self.untransformed.min.map(f64::from);
        let mut max = self.untransformed.max.map(f64::from);
        let mut magnitude = [0.0_f64; 3];
        for &(joint, bounds) in &self.joints {
            let skin = matrices.get(joint)?;
            if skin.position_divisor != 1. {
                return None;
            }
            for (axis, row) in skin.matrix.floats()[..3].iter().enumerate() {
                let mut lo = f64::from(row[3]);
                let mut hi = lo;
                let mut abs = lo.abs();
                for (i, &coefficient) in row[..3].iter().enumerate() {
                    let a = f64::from(bounds.min[i]) * f64::from(coefficient);
                    let b = f64::from(bounds.max[i]) * f64::from(coefficient);
                    lo += a.min(b);
                    hi += a.max(b);
                    abs += a.abs().max(b.abs());
                }
                if !abs.is_finite() || abs > f64::from(f32::MAX) / 16. {
                    return None;
                }
                min[axis] = min[axis].min(lo);
                max[axis] = max[axis].max(hi);
                magnitude[axis] = magnitude[axis].max(abs);
            }
        }
        for i in 0..3 {
            // Nonnegative normalized blends are within the union. Allow for
            // f32 arithmetic and the skin kernel's near-one weight tolerance.
            let pad = magnitude[i] * 0.00011 + f64::from(f32::MIN_POSITIVE);
            min[i] -= pad;
            max[i] += pad;
        }
        let min = min.map(|v| v as f32);
        let max = max.map(|v| v as f32);
        min.into_iter()
            .chain(max)
            .all(f32::is_finite)
            .then_some((min, max))
    }
}
