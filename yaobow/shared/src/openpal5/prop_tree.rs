use anyhow::{Context, ensure};
use fileformats::{nod::Node, rwbs::clump::Clump};
use radiance::{math::BoundingSphere, scene::Frustum};

use super::{alpha_queue::rw_vector_length, placed_prop::placed_root};
use crate::loaders::dff::{frame_transform, pal5_authored_atomic_flags};

#[derive(Clone, Copy)]
struct Bounds {
    min: [f32; 3],
    max: [f32; 3],
}

impl Bounds {
    fn contains_xz(self, point: [f32; 3]) -> bool {
        [0, 2]
            .into_iter()
            .all(|i| (self.min[i]..=self.max[i]).contains(&point[i]))
    }

    fn sphere(self) -> BoundingSphere {
        let half = [0, 1, 2].map(|i| (self.max[i] - self.min[i]) * 0.5);
        BoundingSphere {
            center: [0, 1, 2].map(|i| self.min[i] + half[i]),
            radius: rw_vector_length(half),
        }
    }
}

struct Partition {
    bounds: Bounds,
    content: Bounds,
}

pub(super) struct PropTree {
    nodes: Vec<Partition>,
}

impl PropTree {
    pub fn from_mp_header(header: &[u8]) -> anyhow::Result<Self> {
        let word = |offset| {
            header
                .get(offset..offset + 4)
                .and_then(|bytes| bytes.try_into().ok())
                .map(i32::from_le_bytes)
                .context("truncated MP partition header")
        };
        let (width, subdivisions, unit) = (word(0x1c)?, word(0x20)?, word(0x2c)?);
        ensure!(
            width > 0 && width <= 64 && subdivisions > 0 && unit > 0,
            "unsupported MP partition dimensions"
        );
        let span = f64::from(width) * f64::from(subdivisions) * f64::from(unit);
        let bounds = Bounds {
            min: [0.; 3],
            max: [span as f32, unit as f32 * 5., span as f32],
        };
        let depth = (width as u32).next_power_of_two().trailing_zeros();
        let count = (4usize.pow(depth + 1) - 1) / 3;
        let mut tree = Self {
            nodes: (0..count)
                .map(|_| Partition {
                    bounds,
                    content: bounds,
                })
                .collect(),
        };
        tree.split(0);
        Ok(tree)
    }

    fn split(&mut self, index: usize) {
        let parent = self.nodes[index].bounds;
        for child in 0..4 {
            let slot = 4 * index + 1 + child;
            if slot >= self.nodes.len() {
                break;
            }
            let mut bounds = parent;
            for (bit, axis) in [0, 2].into_iter().enumerate() {
                let center = (parent.min[axis] + parent.max[axis]) * 0.5;
                if child & (1 << bit) == 0 {
                    bounds.max[axis] = center;
                } else {
                    bounds.min[axis] = center;
                }
            }
            self.nodes[slot] = Partition {
                bounds,
                content: bounds,
            };
            self.split(slot);
        }
    }

    /// Return the ordinary-list node, not the pre-gate node or the grid cell.
    pub fn register(&mut self, node: &Node, clumps: &[Clump]) -> anyhow::Result<Option<usize>> {
        let [clump] = clumps else {
            anyhow::bail!("expected one placed clump")
        };
        let mut eligible = false;
        for atomic in clump.atomics.iter().take(256) {
            let frame = clump
                .frames
                .get(atomic.frame as usize)
                .context("missing placed frame")?;
            let geometry = clump
                .geometries
                .get(atomic.geometry as usize)
                .context("missing placed geometry")?;
            let (flags, _) = pal5_authored_atomic_flags(frame, &geometry.materials);
            if flags & 0x80000000 != 0 {
                continue;
            }
            eligible = true;
            if self.nodes[0].bounds.contains_xz(node.position) {
                return if flags & 0x80 == 0 {
                    self.insert(node, node.position).map(Some)
                } else {
                    // This list is collected before the root's content gate;
                    // inserting into it does not expand the ordinary content.
                    Ok(None)
                };
            }
        }
        if eligible {
            let mut roots = clump.frames.iter().filter(|frame| frame.parent < 0);
            let root = roots.next().context("missing placed fallback root")?;
            ensure!(roots.next().is_none(), "multiple placed fallback roots");
            let model = placed_root(
                frame_transform(root),
                node.position,
                node.scale,
                node.rotation,
            );
            let point = [0, 1, 2].map(|axis| model[axis][3]);
            if self.nodes[0].bounds.contains_xz(point) {
                return self.insert(node, point).map(Some);
            }
        }
        Ok(None)
    }

    fn insert(&mut self, node: &Node, point: [f32; 3]) -> anyhow::Result<usize> {
        let size = [0, 1, 2].map(|i| node.aabb[i + 3] - node.aabb[i]);
        let corners = Bounds {
            min: [0, 1, 2].map(|i| node.aabb[i] + node.position[i]),
            max: [0, 1, 2].map(|i| node.aabb[i + 3] + node.position[i]),
        };
        ensure!(
            size.into_iter().all(|v| v.is_finite() && v >= 0.)
                && corners
                    .min
                    .into_iter()
                    .chain(corners.max)
                    .all(f32::is_finite),
            "invalid placed content bounds"
        );
        let mut index = 0;
        let count = self.nodes.len();
        loop {
            let Partition { bounds, content } = &mut self.nodes[index];
            for axis in 0..3 {
                content.min[axis] = content.min[axis].min(corners.min[axis]);
                content.max[axis] = content.max[axis].max(corners.max[axis]);
            }
            let first = index * 4 + 1;
            if first >= count
                || [0, 2]
                    .into_iter()
                    .any(|i| size[i] > bounds.max[i] - bounds.min[i])
            {
                return Ok(index);
            }
            index = (first..first + 4)
                .find(|&child| self.nodes[child].bounds.contains_xz(point))
                .context("placed point did not hit a partition child")?;
        }
    }

    pub fn finish(self) -> Vec<BoundingSphere> {
        self.nodes
            .into_iter()
            .map(|node| node.content.sphere())
            .collect()
    }
}

pub(super) fn path_admits(nodes: &[BoundingSphere], mut index: usize, frustum: &Frustum) -> bool {
    loop {
        if !sphere_admits(nodes[index], frustum) {
            return false;
        }
        if index == 0 {
            return true;
        }
        index = (index - 1) / 4;
    }
}

pub(super) fn sphere_admits(sphere: BoundingSphere, frustum: &Frustum) -> bool {
    let [x, y, z] = sphere.center.map(f64::from);
    !frustum.planes.iter().any(|&[nx, ny, nz, offset]| {
        let dot = (f64::from(nx) * x + f64::from(ny) * y + f64::from(nz) * z) as f32;
        let distance = dot + offset;
        distance.is_finite() && distance < -sphere.radius
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree() -> PropTree {
        let mut header = [0; 0x30];
        for (offset, value) in [(0x1c, 4_i32), (0x20, 2), (0x2c, 5)] {
            header[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        }
        PropTree::from_mp_header(&header).unwrap()
    }

    fn node(width: f32, position: [f32; 3]) -> Node {
        Node {
            name: "".into(),
            position,
            scale: [1.; 3],
            rotation: [0.; 3],
            unknown_f32: [0.; 3],
            id: 0,
            asset_id: 0,
            reflection_veto: 0,
            aabb: [0., -30., 0., width, 10., 2.],
            unknown3: [0; 7],
        }
    }

    #[test]
    fn placed_prop_tree_uses_full_span_and_first_child_at_split() {
        let mut tree = tree();
        let boundary = [20., 100., 20.];
        assert_eq!(tree.insert(&node(20., boundary), boundary).unwrap(), 8);
        assert_eq!(tree.insert(&node(20.1, boundary), boundary).unwrap(), 1);
        assert_eq!(tree.insert(&node(40.1, boundary), boundary).unwrap(), 0);
    }

    #[test]
    fn placed_prop_tree_expands_each_ancestor_and_tests_tangency() {
        let mut tree = tree();
        let position = [5., 0., 5.];
        let leaf = tree.insert(&node(5., position), position).unwrap();
        assert_eq!(leaf, 5);
        let nodes = tree.finish();
        assert_eq!(nodes[leaf].center, [5., -2.5, 5.]);
        assert_eq!(nodes[1].center, [10., -2.5, 10.]);
        assert_eq!(nodes[0].center, [20., -2.5, 20.]);
        assert_eq!(nodes[2].center, [30., 12.5, 10.]);
        let camera = Frustum {
            planes: [[1., 0., 0., -12.]; 6],
        };
        assert!(path_admits(&nodes, leaf, &camera));
        let camera = Frustum {
            planes: [[1., 0., 0., -50.]; 6],
        };
        assert!(!path_admits(&nodes, leaf, &camera));
        let sphere = BoundingSphere {
            center: [0.; 3],
            radius: 3.,
        };
        assert!(sphere_admits(
            sphere,
            &Frustum {
                planes: [[1., 0., 0., -3.]; 6]
            }
        ));
        assert!(!sphere_admits(
            sphere,
            &Frustum {
                planes: [[1., 0., 0., -3.001]; 6]
            }
        ));
    }

    #[test]
    fn placed_prop_tree_rejects_an_intersecting_child_below_a_rejected_parent() {
        let parent = BoundingSphere {
            center: [0.; 3],
            radius: 5.,
        };
        let child = BoundingSphere {
            center: [4., 0., 0.],
            radius: 4.,
        };
        let frustum = Frustum {
            planes: [[1., 0., 0., -6.]; 6],
        };
        assert!(sphere_admits(child, &frustum));
        assert!(!path_admits(&[parent, child], 1, &frustum));
    }
}
