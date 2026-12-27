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

#[derive(Default)]
pub(super) struct ProducerIndex {
    roster: Weak<VisibleRenderRoster>,
    filter: Option<ProducerFilter>,
    epoch: u64,
    changes: Rc<RefCell<Vec<usize>>>,
    dirty: Vec<usize>,
    bounds: Vec<Option<WorldAabb>>,
    fallback: Vec<bool>,
    tree: BoundsTree,
    admitted: Vec<bool>,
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
        self.fallback
            .extend(self.bounds.iter().map(Option::is_none));
        crate::perf::count("vulkan.bucket.producer_tree_rebuilds", 1);
    }

    pub(super) fn query(
        &mut self,
        main: &Frustum,
        mirrors: &[(Frustum, bool)],
        shadows: &[CascadeVolume],
    ) -> &[bool] {
        self.admitted.clone_from(&self.fallback);
        let mut emit = |slot| self.admitted[slot] = true;
        for view in std::iter::once(main).chain(mirrors.iter().map(|(view, _)| view)) {
            self.tree
                .visit_matches(|(min, max)| aabb_visible(min, max, view), &mut emit);
        }
        for volume in shadows {
            self.tree.visit_matches(
                |(min, max)| volume.intersects_world_aabb(min, max),
                &mut emit,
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
