use crate::math::{BoundingSphere, aabb_visible};

use super::{Camera, Frustum};

/// Lightweight BSP used by deferred world effects, separate from the static
/// geometry and its tight mesh bounds.
pub enum BspVisibility {
    Leaf {
        min: [f32; 3],
        max: [f32; 3],
    },
    Split {
        axis: usize,
        left_max: f32,
        right_min: f32,
        left: Box<Self>,
        right: Box<Self>,
    },
}

pub(crate) struct BspView<'a> {
    tree: &'a BspVisibility,
    frustum: &'a Frustum,
    min: [f32; 3],
    max: [f32; 3],
}

impl<'a> BspView<'a> {
    pub(crate) fn new(tree: &'a BspVisibility, camera: &Camera, frustum: &'a Frustum) -> Self {
        let projection = camera.projection_matrix();
        let world = camera.transform().matrix();
        let mut min = [f32::INFINITY; 3];
        let mut max = [f32::NEG_INFINITY; 3];
        for depth in [camera.near_clip(), camera.far_clip()] {
            let extent = if projection[3][3] == 1.0 { 1.0 } else { depth };
            let x = extent / projection[0][0];
            let y = extent / projection[1][1];
            for dx in [-x, x] {
                for dy in [-y, y] {
                    for i in 0..3 {
                        let coord =
                            world[i][0] * dx + world[i][1] * dy - world[i][2] * depth + world[i][3];
                        min[i] = min[i].min(coord);
                        max[i] = max[i].max(coord);
                    }
                }
            }
        }
        Self {
            tree,
            frustum,
            min,
            max,
        }
    }

    pub(crate) fn admits(&self, sphere: BoundingSphere) -> bool {
        self.admits_in(self.tree, sphere)
    }

    fn admits_in(&self, node: &BspVisibility, sphere: BoundingSphere) -> bool {
        match node {
            BspVisibility::Leaf { min, max } => aabb_visible(*min, *max, self.frustum),
            BspVisibility::Split {
                axis,
                left_max,
                right_min,
                left,
                right,
            } => {
                let center = sphere.center[*axis];
                let camera_visits_left = self.min[*axis] < *left_max;
                let camera_visits_right = !camera_visits_left || self.max[*axis] > *right_min;
                (camera_visits_left
                    && center - sphere.radius < *left_max
                    && self.admits_in(left, sphere))
                    || (camera_visits_right
                        && center + sphere.radius > *right_min
                        && self.admits_in(right, sphere))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sector_admission_requires_a_tie_to_a_visible_leaf() {
        let tree = BspVisibility::Split {
            axis: 0,
            left_max: 0.0,
            right_min: 0.0,
            left: Box::new(BspVisibility::Leaf {
                min: [-3.0, -2.0, -2.0],
                max: [0.0, 2.0, 2.0],
            }),
            right: Box::new(BspVisibility::Leaf {
                min: [0.0, -2.0, -2.0],
                max: [3.0, 2.0, 2.0],
            }),
        };
        let frustum = Frustum {
            planes: [[-1.0, 0.0, 0.0, 0.0]; 6],
        };
        let view = BspView {
            tree: &tree,
            frustum: &frustum,
            min: [-2.0; 3],
            max: [0.0; 3],
        };
        let sphere = |x, radius| BoundingSphere {
            center: [x, 0.0, 0.0],
            radius,
        };
        assert!(view.admits(sphere(-1.0, 1.0)));
        assert!(view.admits(sphere(0.5, 1.0)));
        assert!(!view.admits(sphere(1.0, 1.0)));
        assert!(!view.admits(sphere(0.0, 0.0)));

        let view_reaching_right = BspView {
            max: [0.5; 3],
            ..view
        };
        assert!(view_reaching_right.admits(sphere(1.0, 1.0)));
    }
}
