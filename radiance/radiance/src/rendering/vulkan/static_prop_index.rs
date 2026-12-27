use std::{ops::Range, rc::Weak};

use crate::{
    comdef::{IBillboardComponent, IEntityExt},
    math::{Mat44, transform_aabb},
    rendering::{RenderObject, RenderingComponent},
};

use super::culling::CullEntity;

pub(super) type WorldAabb = ([f32; 3], [f32; 3]);

#[derive(Default)]
pub(super) struct StaticPropIndex {
    props: Vec<Prop>,
    entity_slots: Vec<Option<usize>>,
    tree: BoundsTree,
    changed_slots: Vec<usize>,
}

#[derive(Default)]
pub(super) struct BoundsTree {
    leaves: Vec<usize>,
    nodes: Vec<Node>,
    slot_leaves: Vec<Option<usize>>,
}

struct Prop {
    rendering: Weak<RenderingComponent>,
    world: Mat44,
    bounds: Option<(WorldAabb, Vec<WorldAabb>)>,
}

struct Node {
    bounds: WorldAabb,
    contents: Contents,
    parent: Option<usize>,
}

enum Contents {
    Branch([usize; 2]),
    Leaf(Range<usize>),
}

fn union((a_min, a_max): WorldAabb, (b_min, b_max): WorldAabb) -> WorldAabb {
    (
        std::array::from_fn(|i| a_min[i].min(b_min[i])),
        std::array::from_fn(|i| a_max[i].max(b_max[i])),
    )
}

impl StaticPropIndex {
    pub(super) fn update(
        &mut self,
        entities: &[CullEntity<'_>],
        visible_count: usize,
        tag: Option<&str>,
    ) {
        self.entity_slots.clear();
        let Some(tag) = tag else {
            *self = Self::default();
            crate::perf::count("vulkan.bucket.static_index_available", 0);
            return;
        };
        crate::perf::count("vulkan.bucket.static_index_available", 1);
        self.entity_slots.resize(visible_count, None);
        let mut count = 0;
        self.changed_slots.clear();
        let mut rebuild = false;
        let mut billboard_count = 0;
        for &CullEntity {
            index: entity_index,
            entity,
            ref rendering,
        } in entities
        {
            if !entity.has_tag(tag) {
                continue;
            }
            if entity.get_component(IBillboardComponent::uuid()).is_some() {
                billboard_count += 1;
                continue;
            }
            let world = *entity.world_transform().matrix();
            let key = std::rc::Rc::downgrade(rendering);
            let objects = rendering.vulkan_render_objects();
            let previous = self.props.get_mut(count);
            let new_producer = previous
                .as_ref()
                .is_none_or(|prop| !prop.rendering.ptr_eq(&key));
            if new_producer
                || previous.as_ref().is_some_and(|prop| {
                    prop.world.floats() != world.floats()
                        || (prop.bounds.is_some()
                            && objects.iter().any(|obj| !obj.has_static_culling_bounds()))
                })
            {
                let bounds = objects
                    .iter()
                    .map(|obj| {
                        if !obj.has_static_culling_bounds() {
                            return None;
                        }
                        let (min, max) = obj.local_aabb()?;
                        let bounds = transform_aabb(min, max, &world);
                        bounds
                            .0
                            .into_iter()
                            .chain(bounds.1)
                            .all(f32::is_finite)
                            .then_some(bounds)
                    })
                    .collect::<Option<Vec<_>>>()
                    .and_then(|parts| parts.iter().copied().reduce(union).map(|all| (all, parts)));
                let prop = Prop {
                    rendering: key,
                    world,
                    bounds,
                };
                if let Some(previous) = previous {
                    let old_bounds = previous.bounds.as_ref().map(|b| b.0);
                    let new_bounds = prop.bounds.as_ref().map(|b| b.0);
                    rebuild |= new_producer || old_bounds.is_some() != new_bounds.is_some();
                    if !rebuild && old_bounds != new_bounds {
                        self.changed_slots.push(count);
                    }
                    *previous = prop;
                } else {
                    self.props.push(prop);
                    rebuild = true;
                }
            }
            if self.props[count].bounds.is_some() {
                self.entity_slots[entity_index] = Some(count);
            }
            count += 1;
        }
        rebuild |= count != self.props.len();
        if rebuild {
            self.props.truncate(count);
            self.tree
                .rebuild(count, |slot| self.props[slot].bounds.as_ref().map(|b| b.0));
        } else {
            for &slot in &self.changed_slots {
                self.tree
                    .refit(slot, |slot| self.props[slot].bounds.as_ref().unwrap().0);
            }
        }
        crate::perf::count("vulkan.bucket.static_tree_rebuilds", u64::from(rebuild));
        if !rebuild {
            crate::perf::count(
                "vulkan.bucket.static_tree_refits",
                self.changed_slots.len() as u64,
            );
        }
        crate::perf::count(
            "vulkan.bucket.static_tagged",
            count as u64 + billboard_count,
        );
        crate::perf::count("vulkan.bucket.static_billboards", billboard_count);
        crate::perf::count(
            "vulkan.bucket.static_bounds_ready",
            self.tree.leaves.len() as u64,
        );
    }

    pub(super) fn slot(&self, entity: usize) -> Option<usize> {
        self.entity_slots.get(entity).copied().flatten()
    }

    pub(super) fn bounds(&self, slot: usize, object: usize) -> WorldAabb {
        self.props[slot].bounds.as_ref().unwrap().1[object]
    }

    pub(super) fn query(&self, matches: &mut Vec<bool>, intersects: impl Fn(WorldAabb) -> bool) {
        self.tree.query(matches, intersects);
    }
}

impl BoundsTree {
    pub(super) fn rebuild(
        &mut self,
        slot_count: usize,
        bounds_of: impl Fn(usize) -> Option<WorldAabb>,
    ) {
        self.nodes.clear();
        self.leaves.clear();
        self.slot_leaves.clear();
        self.slot_leaves.resize(slot_count, None);
        self.leaves
            .extend((0..slot_count).filter(|&slot| bounds_of(slot).is_some()));
        if !self.leaves.is_empty() {
            build(
                &|slot| bounds_of(slot).unwrap(),
                &mut self.nodes,
                &mut self.leaves,
                &mut self.slot_leaves,
                0,
                None,
            );
        }
    }

    // Membership is unchanged. Recompute the whole leaf so bounds can shrink
    // as well as expand, and stop propagating as soon as the union is unchanged.
    pub(super) fn refit(&mut self, slot: usize, bounds_of: impl Fn(usize) -> WorldAabb) {
        let mut node = self.slot_leaves[slot].expect("refit requires an indexed slot");
        loop {
            let bounds = match &self.nodes[node].contents {
                Contents::Leaf(range) => self.leaves[range.clone()]
                    .iter()
                    .copied()
                    .map(&bounds_of)
                    .reduce(union)
                    .unwrap(),
                Contents::Branch([left, right]) => {
                    union(self.nodes[*left].bounds, self.nodes[*right].bounds)
                }
            };
            if self.nodes[node].bounds == bounds {
                break;
            }
            self.nodes[node].bounds = bounds;
            let Some(parent) = self.nodes[node].parent else {
                break;
            };
            node = parent;
        }
    }

    pub(super) fn query(&self, matches: &mut Vec<bool>, intersects: impl Fn(WorldAabb) -> bool) {
        matches.clear();
        matches.resize(self.slot_leaves.len(), false);
        self.visit_matches(intersects, |slot| matches[slot] = true);
    }

    pub(super) fn visit_matches(
        &self,
        intersects: impl Fn(WorldAabb) -> bool,
        mut emit: impl FnMut(usize),
    ) {
        if !self.nodes.is_empty() {
            self.visit(0, &intersects, &mut emit);
        }
    }

    fn visit(
        &self,
        node: usize,
        intersects: &impl Fn(WorldAabb) -> bool,
        emit: &mut impl FnMut(usize),
    ) {
        let node = &self.nodes[node];
        if !intersects(node.bounds) {
            return;
        }
        match &node.contents {
            Contents::Branch([left, right]) => {
                self.visit(*left, intersects, emit);
                self.visit(*right, intersects, emit);
            }
            Contents::Leaf(range) => {
                for &slot in &self.leaves[range.clone()] {
                    emit(slot);
                }
            }
        }
    }
}

fn build(
    bounds_of: &impl Fn(usize) -> WorldAabb,
    nodes: &mut Vec<Node>,
    slots: &mut [usize],
    slot_leaves: &mut [Option<usize>],
    start: usize,
    parent: Option<usize>,
) -> usize {
    let bounds = slots.iter().copied().map(bounds_of).reduce(union).unwrap();
    let id = nodes.len();
    nodes.push(Node {
        bounds,
        contents: Contents::Leaf(start..start + slots.len()),
        parent,
    });
    if slots.len() > 4 {
        let spread = |i: usize| bounds.1[i] - bounds.0[i];
        let axis = (0..3)
            .max_by(|&a, &b| spread(a).total_cmp(&spread(b)))
            .unwrap();
        let center = |slot| {
            let (min, max) = bounds_of(slot);
            0.5 * min[axis] + 0.5 * max[axis]
        };
        let mid = slots.len() / 2;
        slots.select_nth_unstable_by(mid, |&a, &b| center(a).total_cmp(&center(b)));
        let (left, right) = slots.split_at_mut(mid);
        let left = build(bounds_of, nodes, left, slot_leaves, start, Some(id));
        let right = build(bounds_of, nodes, right, slot_leaves, start + mid, Some(id));
        nodes[id].contents = Contents::Branch([left, right]);
    } else {
        for &slot in slots.iter() {
            slot_leaves[slot] = Some(id);
        }
    }
    id
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pal5_static_prop_index_queries_disjoint_pass_volumes_without_losing_edge_hits() {
        let mut index = StaticPropIndex::default();
        for i in 0..8 {
            let x = i as f32 * 10.0;
            let bounds = ([x, 0., 0.], [x + 10., 1., 1.]);
            index.props.push(Prop {
                rendering: Weak::new(),
                world: Mat44::new_identity(),
                bounds: Some((bounds, vec![bounds])),
            });
        }
        index
            .tree
            .rebuild(8, |slot| index.props[slot].bounds.as_ref().map(|b| b.0));
        let mut matches = Vec::new();
        index.query(&mut matches, |(min, max)| min[0] <= 5. && max[0] >= 0.);
        assert!(matches[0] && !matches[7]);
        index.query(&mut matches, |(min, max)| min[0] <= 60. && max[0] >= 50.);
        assert!(!matches[0] && matches[4..=6].iter().all(|&hit| hit));
        index.query(&mut matches, |(min, max)| min[0] <= 40. && max[0] >= 40.);
        assert!(matches[3] && matches[4]);
    }

    #[test]
    fn bounds_tree_refit_updates_all_passes_and_preserves_unindexed_slots() {
        let mut parts: Vec<_> = (0..16)
            .map(|i| ([i as f32 * 10., 0., 0.], [i as f32 * 10. + 1., 1., 1.]))
            .collect();
        let mut tree = BoundsTree::default();
        tree.rebuild(parts.len(), |slot| (slot != 3).then_some(parts[slot]));
        let mut matches = Vec::new();
        for (slot, x) in [(0, 210.), (15, -60.), (0, 310.)] {
            let old = parts[slot].0[0];
            parts[slot] = ([x, 0., 0.], [x + 1., 1., 1.]);
            tree.refit(slot, |slot| parts[slot]);
            for x in [old, x, 30., 70.] {
                tree.query(&mut matches, |(min, max)| min[0] <= x && x <= max[0]);
                for (i, &(min, max)) in parts.iter().enumerate() {
                    if i != 3 && min[0] <= x && x <= max[0] {
                        assert!(matches[i], "slot {i} lost at x={x}");
                    }
                }
                assert!(!matches[3]);
            }
        }
        parts[0] = ([2., 0., 0.], [3., 1., 1.]);
        tree.refit(0, |slot| parts[slot]);
        tree.query(&mut matches, |(min, max)| min[0] <= 310. && 310. <= max[0]);
        assert!(!matches.iter().any(|&hit| hit));
    }
}
