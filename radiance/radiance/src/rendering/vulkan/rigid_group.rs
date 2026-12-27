use std::cell::Cell;

use crate::math::{Mat44, transform_aabb};
use crate::rendering::{RenderObject, RenderingComponent};

use super::static_prop_index::WorldAabb;

thread_local! {
    // Objects can be shared by multiple rendering components on the render thread.
    // A rare eligibility change invalidates their snapshots without scanning for owners.
    static MEMBERSHIP_EPOCH: Cell<u64> = const { Cell::new(0) };
}

pub(crate) fn invalidate_membership() {
    MEMBERSHIP_EPOCH.with(|epoch| epoch.set(epoch.get().wrapping_add(1)));
}

pub(super) fn membership_epoch() -> u64 {
    MEMBERSHIP_EPOCH.with(Cell::get)
}

#[derive(Default)]
pub(crate) struct RigidGroup {
    local: Cell<Option<(u64, Option<WorldAabb>)>>,
    world: Cell<Option<(Mat44, Option<WorldAabb>)>>,
}

pub(super) enum BoundsSample {
    Unsupported,
    Reused(WorldAabb),
    Updated(WorldAabb),
}

impl RigidGroup {
    pub(super) fn sample_world_bounds(
        &self,
        rendering: &RenderingComponent,
        world: &Mat44,
    ) -> BoundsSample {
        let epoch = membership_epoch();
        let bounds = if let Some((_, bounds)) = self.local.get().filter(|(at, _)| *at == epoch) {
            bounds
        } else {
            let bounds = Self::local_bounds(rendering);
            self.local.set(Some((epoch, bounds)));
            self.world.set(None);
            bounds
        };
        let Some(bounds) = bounds else {
            return BoundsSample::Unsupported;
        };
        if let Some((previous, bounds)) = self.world.get()
            && previous.floats() == world.floats()
        {
            return bounds.map_or(BoundsSample::Unsupported, BoundsSample::Reused);
        }
        let bounds = finite(transform_aabb(bounds.0, bounds.1, world));
        self.world.set(Some((*world, bounds)));
        bounds.map_or(BoundsSample::Unsupported, BoundsSample::Updated)
    }

    fn local_bounds(rendering: &RenderingComponent) -> Option<WorldAabb> {
        let mut group: Option<WorldAabb> = None;
        for object in rendering.vulkan_render_objects() {
            if !object.can_group_rigid_bounds() {
                return None;
            }
            let (min, max) = finite(object.local_aabb()?)?;
            group = Some(group.map_or((min, max), |(lo, hi)| {
                (
                    std::array::from_fn(|i| lo[i].min(min[i])),
                    std::array::from_fn(|i| hi[i].max(max[i])),
                )
            }));
        }
        for object in rendering.vulkan_render_objects() {
            object.track_rigid_group_membership();
        }
        group
    }
}

fn finite((min, max): WorldAabb) -> Option<WorldAabb> {
    (0..3)
        .all(|i| min[i].is_finite() && max[i].is_finite() && min[i] <= max[i])
        .then_some((min, max))
}
