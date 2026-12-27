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
    leaves: Vec<usize>,
    nodes: Vec<Node>,
}

struct Prop {
    rendering: Weak<RenderingComponent>,
    world: Mat44,
    bounds: Option<(WorldAabb, Vec<WorldAabb>)>,
}

struct Node {
    bounds: WorldAabb,
    contents: Contents,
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
            return;
        };
        self.entity_slots.resize(visible_count, None);
        let mut count = 0;
        let mut changed = false;
        for &CullEntity {
            index: entity_index,
            entity,
            ref rendering,
        } in entities
        {
            if !entity.has_tag(tag) || entity.get_component(IBillboardComponent::uuid()).is_some() {
                continue;
            }
            let world = *entity.world_transform().matrix();
            let key = std::rc::Rc::downgrade(rendering);
            let objects = rendering.vulkan_render_objects();
            let previous = self.props.get_mut(count);
            if previous.as_ref().is_none_or(|prop| {
                !prop.rendering.ptr_eq(&key)
                    || prop.world.floats() != world.floats()
                    || (prop.bounds.is_some()
                        && objects.iter().any(|obj| !obj.has_static_culling_bounds()))
            }) {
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
                    *previous = prop;
                } else {
                    self.props.push(prop);
                }
                changed = true;
            }
            if self.props[count].bounds.is_some() {
                self.entity_slots[entity_index] = Some(count);
            }
            count += 1;
        }
        if changed || count != self.props.len() {
            self.props.truncate(count);
            self.nodes.clear();
            self.leaves.clear();
            self.leaves
                .extend((0..count).filter(|&i| self.props[i].bounds.is_some()));
            if !self.leaves.is_empty() {
                build(&self.props, &mut self.nodes, &mut self.leaves, 0);
            }
        }
    }

    pub(super) fn slot(&self, entity: usize) -> Option<usize> {
        self.entity_slots.get(entity).copied().flatten()
    }

    pub(super) fn bounds(&self, slot: usize, object: usize) -> WorldAabb {
        self.props[slot].bounds.as_ref().unwrap().1[object]
    }

    pub(super) fn query(&self, matches: &mut Vec<bool>, intersects: impl Fn(WorldAabb) -> bool) {
        matches.clear();
        matches.resize(self.props.len(), false);
        if !self.nodes.is_empty() {
            self.visit(0, matches, &intersects);
        }
    }

    fn visit(&self, node: usize, matches: &mut [bool], intersects: &impl Fn(WorldAabb) -> bool) {
        let node = &self.nodes[node];
        if !intersects(node.bounds) {
            return;
        }
        match &node.contents {
            Contents::Branch([left, right]) => {
                self.visit(*left, matches, intersects);
                self.visit(*right, matches, intersects);
            }
            Contents::Leaf(range) => {
                for &slot in &self.leaves[range.clone()] {
                    matches[slot] = true;
                }
            }
        }
    }
}

fn build(props: &[Prop], nodes: &mut Vec<Node>, slots: &mut [usize], start: usize) -> usize {
    let bounds_of = |slot: usize| props[slot].bounds.as_ref().unwrap().0;
    let bounds = slots.iter().copied().map(bounds_of).reduce(union).unwrap();
    let id = nodes.len();
    nodes.push(Node {
        bounds,
        contents: Contents::Leaf(start..start + slots.len()),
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
        let left = build(props, nodes, left, start);
        let right = build(props, nodes, right, start + mid);
        nodes[id].contents = Contents::Branch([left, right]);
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
        index.leaves.extend(0..8);
        build(&index.props, &mut index.nodes, &mut index.leaves, 0);
        let mut matches = Vec::new();
        index.query(&mut matches, |(min, max)| min[0] <= 5. && max[0] >= 0.);
        assert!(matches[0] && !matches[7]);
        index.query(&mut matches, |(min, max)| min[0] <= 60. && max[0] >= 50.);
        assert!(!matches[0] && matches[4..=6].iter().all(|&hit| hit));
        index.query(&mut matches, |(min, max)| min[0] <= 40. && max[0] >= 40.);
        assert!(matches[3] && matches[4]);
    }
}
