//! Grid-atlas sprite-animation component.
//!
//! Plays a frame sequence packed into a single texture atlas (a
//! `cols × rows` grid) by driving its owning entity's render-object
//! material UV affine (`set_uv_xform`) every frame so the shader's
//! `uv = inTexCoord * scale + offset` addresses the current cell. The
//! quad/geometry is authored with full-cell UVs in `[0, 1]`; this
//! component scales them down to one cell and offsets to the active
//! frame.
//!
//! It **self-ticks** via `IComponent::on_updating` (the scene/entity
//! dispatches the per-frame update), so callers attach it once and are
//! done. Used by PAL3 `EffectScn` effects (candle / torch / fire flames)
//! to drive an additive billboard through its frame loop.
//!
//! The animated material must be `make_unique()` so the renderer
//! allocates a per-object params UBO for it (otherwise the UV affine
//! would leak onto every material sharing the same cache key).

use std::cell::Cell;

use crosscom::ComRc;

use crate::comdef::{IComponentImpl, IEntity, IEntityExt};

pub struct FrameAnimationComponent {
    entity: ComRc<IEntity>,
    cols: u32,
    rows: u32,
    frames: u32,
    interval: f32,
    elapsed: Cell<f32>,
    frame: Cell<u32>,
}

ComObject_FrameAnimationComponent!(super::FrameAnimationComponent);

impl FrameAnimationComponent {
    pub fn create(
        entity: ComRc<IEntity>,
        cols: u32,
        rows: u32,
        frames: u32,
        fps: f32,
    ) -> ComRc<crate::comdef::IFrameAnimationComponent> {
        ComRc::from_object(Self {
            entity,
            cols: cols.max(1),
            rows: rows.max(1),
            frames: frames.max(1),
            interval: 1.0 / fps.max(0.001),
            elapsed: Cell::new(0.0),
            frame: Cell::new(0),
        })
    }

    fn apply_frame(&self, col: u32, row: u32) {
        let Some(rc) = self.entity.get_rendering_component() else {
            return;
        };
        let scale = [1.0 / self.cols as f32, 1.0 / self.rows as f32];
        let offset = [col as f32 / self.cols as f32, row as f32 / self.rows as f32];
        for obj in rc.render_objects() {
            obj.as_dyn().set_uv_xform(scale, offset);
        }
    }
}

impl IComponentImpl for FrameAnimationComponent {
    fn on_loading(&self) -> crosscom::Void {
        self.apply_frame(self.frame.get() % self.cols, self.frame.get() / self.cols);
    }

    fn on_updating(&self, delta_sec: f32) -> crosscom::Void {
        let elapsed = self.elapsed.get() + delta_sec;
        // EffectScn advances once per update, retaining overshoot for later updates.
        if elapsed > self.interval {
            self.elapsed.set(elapsed - self.interval);
            self.frame.set((self.frame.get() + 1) % self.frames);
        } else {
            self.elapsed.set(elapsed);
        }
        let frame = self.frame.get();
        self.apply_frame(frame % self.cols, frame / self.cols);
    }

    fn on_unloading(&self) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flame_clock_waits_at_the_boundary_and_carries_overshoot_one_step_at_a_time() {
        let entity = crate::scene::CoreEntity::create("flame".into(), true);
        let anim = FrameAnimationComponent::create(entity, 4, 4, 16, 10.);
        let anim = anim.inner::<FrameAnimationComponent>();
        anim.on_updating(0.1);
        assert_eq!(anim.frame.get(), 0);
        anim.on_updating(0.27);
        assert_eq!(anim.frame.get(), 1);
        anim.on_updating(0.01);
        assert_eq!(anim.frame.get(), 2);
        anim.on_updating(0.01);
        assert_eq!(anim.frame.get(), 3);
        anim.on_updating(0.001);
        assert_eq!(anim.frame.get(), 3);
        for _ in 0..13 {
            anim.on_updating(0.11);
        }
        assert_eq!(anim.frame.get(), 0);
    }
}
