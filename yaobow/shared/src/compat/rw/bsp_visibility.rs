//! RenderWare world BSP sector visibility tree.
//!
//! Lightweight BSP with loose visibility bounds, separate from draw geometry.

use radiance::{
    math::{BoundingSphere, aabb_visible},
    scene::{Camera, Frustum},
};

pub enum BspVisibility {
    Leaf {
        /// Zero-based index in authored left-to-right leaf order, including empty leaves.
        ordinal: usize,
        min: [f32; 3],
        max: [f32; 3],
    },
    Split {
        axis: usize,
        split: f32,
        left_max: f32,
        right_min: f32,
        left: Box<Self>,
        right: Box<Self>,
    },
}

pub(crate) struct BspView<'a> {
    tree: &'a BspVisibility,
    frustum: &'a Frustum,
    eye: [f32; 3],
    min: [f32; 3],
    max: [f32; 3],
}

impl<'a> BspView<'a> {
    pub(crate) fn compute_bounds(camera: &Camera) -> ([f32; 3], [f32; 3], [f32; 3]) {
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
        ([world[0][3], world[1][3], world[2][3]], min, max)
    }

    pub(crate) fn from_bounds(
        tree: &'a BspVisibility,
        frustum: &'a Frustum,
        eye: [f32; 3],
        min: [f32; 3],
        max: [f32; 3],
    ) -> Self {
        Self {
            tree,
            frustum,
            eye,
            min,
            max,
        }
    }

    pub(crate) fn new(tree: &'a BspVisibility, camera: &Camera, frustum: &'a Frustum) -> Self {
        let (eye, min, max) = Self::compute_bounds(camera);
        Self::from_bounds(tree, frustum, eye, min, max)
    }

    pub(crate) fn first_visible_tie(
        &self,
        sphere: BoundingSphere,
    ) -> Option<(&'a BspVisibility, Option<u64>)> {
        self.first_visible_tie_in(self.tree, sphere, 0, 0)
    }

    pub(crate) fn visible_leaf_ordinals(&self) -> Vec<usize> {
        fn visit(view: &BspView<'_>, node: &BspVisibility, leaves: &mut Vec<usize>) {
            match node {
                BspVisibility::Leaf { ordinal, min, max } => {
                    if aabb_visible(*min, *max, view.frustum) {
                        leaves.push(*ordinal);
                    }
                }
                BspVisibility::Split { .. } => {
                    for (child, visible) in view.view_branches(node, None) {
                        if visible {
                            visit(view, child, leaves);
                        }
                    }
                }
            }
        }
        let mut leaves = Vec::new();
        visit(self, self.tree, &mut leaves);
        leaves
    }

    fn view_branches<'b>(
        &self,
        node: &'b BspVisibility,
        sphere: Option<BoundingSphere>,
    ) -> [(&'b BspVisibility, bool); 2] {
        let BspVisibility::Split {
            axis,
            split,
            left_max,
            right_min,
            left,
            right,
        } = node
        else {
            unreachable!("view branches require a BSP split");
        };
        let axis = *axis;
        let camera_visits_left = self.min[axis] < *left_max;
        let camera_visits_right = !camera_visits_left || self.max[axis] > *right_min;
        let left = (
            left.as_ref(),
            camera_visits_left && sphere.is_none_or(|s| s.center[axis] - s.radius < *left_max),
        );
        let right = (
            right.as_ref(),
            camera_visits_right && sphere.is_none_or(|s| s.center[axis] + s.radius > *right_min),
        );
        // Streamed worlds default to visiting the far side first.
        if self.eye[axis] > *split {
            [left, right]
        } else {
            [right, left]
        }
    }

    fn first_visible_tie_in(
        &self,
        node: &'a BspVisibility,
        sphere: BoundingSphere,
        path: u64,
        depth: u32,
    ) -> Option<(&'a BspVisibility, Option<u64>)> {
        match node {
            BspVisibility::Leaf { min, max, .. } => aabb_visible(*min, *max, self.frustum)
                .then_some((node, (depth <= u64::BITS).then_some(path))),
            BspVisibility::Split { .. } => {
                self.view_branches(node, Some(sphere))
                    .into_iter()
                    .enumerate()
                    .find_map(|(rank, (child, tied))| {
                        if tied {
                            // Leaf paths are prefix-free. The first differing branch
                            // gives the same order as the camera's visible leaf list.
                            let bit = if depth < u64::BITS {
                                (rank as u64) << (u64::BITS - depth - 1)
                            } else {
                                0
                            };
                            self.first_visible_tie_in(child, sphere, path | bit, depth + 1)
                        } else {
                            None
                        }
                    })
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
            split: 0.0,
            left_max: 0.0,
            right_min: 0.0,
            left: Box::new(BspVisibility::Leaf {
                ordinal: 0,
                min: [-3.0, -2.0, -2.0],
                max: [0.0, 2.0, 2.0],
            }),
            right: Box::new(BspVisibility::Leaf {
                ordinal: 1,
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
            eye: [0.0; 3],
            min: [-2.0; 3],
            max: [0.0; 3],
        };
        let sphere = |x, radius| BoundingSphere {
            center: [x, 0.0, 0.0],
            radius,
        };
        assert!(view.first_visible_tie(sphere(-1.0, 1.0)).is_some());
        assert!(view.first_visible_tie(sphere(0.5, 1.0)).is_some());
        assert!(view.first_visible_tie(sphere(1.0, 1.0)).is_none());
        assert!(view.first_visible_tie(sphere(0.0, 0.0)).is_none());

        let view_reaching_right = BspView {
            max: [0.5; 3],
            ..view
        };
        assert!(
            view_reaching_right
                .first_visible_tie(sphere(1.0, 1.0))
                .is_some()
        );
    }

    #[test]
    fn first_tie_uses_streamed_far_side_order_and_actual_split() {
        let leaf = |ordinal, min, max| {
            Box::new(BspVisibility::Leaf {
                ordinal,
                min: [min, -2.0, -2.0],
                max: [max, 2.0, 2.0],
            })
        };
        let tree = BspVisibility::Split {
            axis: 0,
            split: -0.5,
            left_max: 1.0,
            right_min: -1.0,
            left: leaf(0, -3.0, 1.0),
            right: leaf(1, -1.0, 3.0),
        };
        let BspVisibility::Split { left, right, .. } = &tree else {
            unreachable!();
        };
        let frustum = Frustum {
            planes: [[0.0, 0.0, 0.0, 1.0]; 6],
        };
        let sphere = BoundingSphere {
            center: [0.0; 3],
            radius: 0.25,
        };
        for (x, expected) in [(-0.75, right), (-0.5, right), (-0.25, left)] {
            let view = BspView {
                tree: &tree,
                frustum: &frustum,
                eye: [x, 0.0, 0.0],
                min: [-3.0; 3],
                max: [3.0; 3],
            };
            assert!(std::ptr::eq(
                view.first_visible_tie(sphere).unwrap().0,
                expected.as_ref()
            ));
            assert_eq!(
                view.visible_leaf_ordinals(),
                if x > -0.5 { [0, 1] } else { [1, 0] }
            );
            let sector = |x| {
                view.first_visible_tie(BoundingSphere {
                    center: [x, 0.0, 0.0],
                    radius: 0.25,
                })
                .unwrap()
                .1
                .unwrap()
            };
            assert_eq!(sector(-2.0) < sector(2.0), x > -0.5);
        }
    }
}
