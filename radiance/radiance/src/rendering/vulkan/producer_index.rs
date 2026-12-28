use std::{
    cell::RefCell,
    rc::{Rc, Weak},
};

use crate::{
    comdef::IBillboardComponent,
    math::aabb_visible,
    scene::{CoreEntity, Frustum, VisibleRenderRoster},
};

use super::{
    culling::CullEntity,
    rigid_group::{BoundsSample, membership_epoch},
    shadow_map::CascadeVolume,
    static_prop_index::{BoundsTree, WorldAabb},
};

type ProducerFilter = fn(&CoreEntity) -> bool;

#[derive(Clone, Copy, Default)]
pub(super) struct ProducerPasses(u8);

impl ProducerPasses {
    const MAIN: u8 = 1;
    const MIRROR: u8 = 2;
    const SHADOW: u8 = 4;
    const FALLBACK: Self = Self(Self::MAIN | Self::MIRROR | Self::SHADOW);

    pub(super) fn any(self) -> bool {
        self.0 != 0
    }

    pub(super) fn shadow(self) -> bool {
        self.0 & Self::SHADOW != 0
    }

    pub(super) fn mirror(self) -> bool {
        self.0 & Self::MIRROR != 0
    }
}

#[derive(Default)]
pub(super) struct ProducerIndex {
    roster: Weak<VisibleRenderRoster>,
    filter: Option<ProducerFilter>,
    epoch: u64,
    changes: Rc<RefCell<Vec<usize>>>,
    dirty: Vec<usize>,
    bounds: Vec<Option<WorldAabb>>,
    fallback: Vec<ProducerPasses>,
    tree: BoundsTree,
    admitted: Vec<ProducerPasses>,
}

impl ProducerIndex {
    pub(super) fn reset(&mut self) {
        if self.filter.is_some() {
            *self = Self::default();
        }
    }

    pub(super) fn update(
        &mut self,
        roster: &Rc<VisibleRenderRoster>,
        entities: &[CullEntity<'_>],
        filter: ProducerFilter,
    ) {
        let epoch = membership_epoch();
        let rebuild = self.roster.as_ptr() != Rc::as_ptr(roster)
            || self.epoch != epoch
            || self
                .filter
                .is_none_or(|old| !std::ptr::fn_addr_eq(old, filter));
        if rebuild {
            self.roster = Rc::downgrade(roster);
            self.epoch = epoch;
            self.filter = Some(filter);
            self.changes = Rc::default();
            self.bounds.clear();
            self.bounds
                .extend(entities.iter().enumerate().map(|(slot, entity)| {
                    let core = entity.entity.inner::<CoreEntity>();
                    let bounds = producer_bounds(entity, core, filter);
                    if bounds.is_some() {
                        core.watch_render_bounds(&self.changes, slot);
                    }
                    bounds
                }));
            self.rebuild_tree();
            return;
        }

        std::mem::swap(&mut self.dirty, &mut self.changes.borrow_mut());
        self.dirty.sort_unstable();
        self.dirty.dedup();
        crate::perf::count("vulkan.bucket.producer_dirty", self.dirty.len() as u64);
        let mut membership_changed = false;
        for &slot in &self.dirty {
            let entity = &entities[slot];
            let previous = self.bounds[slot];
            self.bounds[slot] =
                producer_bounds(entity, entity.entity.inner::<CoreEntity>(), filter);
            membership_changed |= previous.is_some() != self.bounds[slot].is_some();
        }
        if membership_changed {
            self.rebuild_tree();
        } else {
            for &slot in &self.dirty {
                if self.bounds[slot].is_some() {
                    self.tree.refit(slot, |slot| self.bounds[slot].unwrap());
                }
            }
        }
        self.dirty.clear();
    }

    fn rebuild_tree(&mut self) {
        self.tree
            .rebuild(self.bounds.len(), |slot| self.bounds[slot]);
        self.fallback.clear();
        self.fallback.extend(self.bounds.iter().map(|bounds| {
            if bounds.is_none() {
                ProducerPasses::FALLBACK
            } else {
                ProducerPasses::default()
            }
        }));
        crate::perf::count("vulkan.bucket.producer_tree_rebuilds", 1);
    }

    pub(super) fn query(
        &mut self,
        main: &Frustum,
        mirrors: &[(Frustum, bool)],
        shadows: &[CascadeVolume],
    ) -> &[ProducerPasses] {
        self.admitted.clone_from(&self.fallback);
        self.tree.visit_matches(
            |(min, max)| aabb_visible(min, max, main),
            |slot| self.admitted[slot].0 |= ProducerPasses::MAIN,
        );
        for (view, _) in mirrors {
            self.tree.visit_matches(
                |(min, max)| aabb_visible(min, max, view),
                |slot| self.admitted[slot].0 |= ProducerPasses::MIRROR,
            );
        }
        for volume in shadows {
            self.tree.visit_matches(
                |(min, max)| volume.intersects_world_aabb(min, max),
                |slot| self.admitted[slot].0 |= ProducerPasses::SHADOW,
            );
        }
        &self.admitted
    }
}

fn producer_bounds(
    entity: &CullEntity<'_>,
    core: &CoreEntity,
    filter: ProducerFilter,
) -> Option<WorldAabb> {
    if entity.rendering.draw_gated_skinning
        || entity
            .entity
            .get_component(IBillboardComponent::uuid())
            .is_some()
        || !filter(core)
    {
        return None;
    }

    match entity
        .rendering
        .rigid_group()
        .sample_world_bounds(&entity.rendering, core.world_transform_ref().matrix())
    {
        BoundsSample::Reused(bounds) | BoundsSample::Updated(bounds) => Some(bounds),
        BoundsSample::Unsupported => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::math::Mat44;

    #[test]
    fn shadow_hit_does_not_admit_a_producer_to_the_mirror() {
        let mut index = ProducerIndex {
            bounds: vec![Some(([2., 0., -3.], [3., 1., -2.])), None],
            ..Default::default()
        };
        index.rebuild_tree();
        let miss = Frustum {
            planes: [[-1., 0., 0., 0.]; 6],
        };
        let hit = Frustum {
            planes: [[1., 0., 0., 0.]; 6],
        };
        let volume = CascadeVolume {
            view: Mat44::new_identity(),
            radius: 10.,
            near: 0.1,
            far: 10.,
        };

        let passes = index.query(&miss, &[(miss.clone(), false)], &[volume]);
        assert!(passes[0].shadow());
        assert!(!passes[0].mirror());
        assert!(passes[1].shadow() && passes[1].mirror());

        let passes = index.query(&miss, &[(hit, false)], &[]);
        assert!(passes[0].mirror());
        assert!(!passes[0].shadow());
    }
}
