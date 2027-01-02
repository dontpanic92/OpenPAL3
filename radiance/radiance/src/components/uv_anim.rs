//! Generic UV-animation component.
//!
//! Drives a per-frame UV affine transform
//! on the render objects of its owning entity whose source material has
//! an explicit binding to a track in the animation set it was built with. All
//! other render objects (and non-Vulkan backends whose
//! [`RenderObject::set_uv_affine`] is a no-op) are left untouched.
//!
//! The component **self-ticks**: the owning container (scene / entity)
//! dispatches `IComponent::on_updating` every frame while it is active,
//! so callers only have to attach it once — no external driver holds or
//! ticks it.
//!
//! The keyframe specs ([`MaterialUvAnim`]) are decoded by the caller
//! (e.g. a game-specific `.uva` decoder) and handed in at construction;
//! this component is format-agnostic.
//!
//! ## Required renderer infrastructure
//!
//! Two renderer-side prerequisites must be in place for per-material UV
//! mutation to be correct:
//!
//! 1. **Per-object descriptor binding** — each draw must bind its own
//!    material params descriptor, not a group-representative material's,
//!    or mutating one material's UBO leaks the UV transform onto every
//!    other render object sharing the same `MaterialKey`.
//! 2. **Material cache opt-out** — setting a UV binding makes the material
//!    unique so it never shares mutable UV state with another material.

use std::cell::Cell;
use std::collections::HashMap;

use crosscom::ComRc;

use crate::comdef::{IComponentImpl, IEntity, IEntityExt};
use crate::rendering::{RenderObject, UvTransform};

/// One UV keyframe: an affine `(scale, offset)` applied to texture
/// coordinates.
#[derive(Copy, Clone, Debug)]
pub struct UvKey {
    pub scale: [f32; 2],
    pub offset: [f32; 2],
}

impl UvKey {
    pub const fn identity() -> Self {
        Self {
            scale: [1.0, 1.0],
            offset: [0.0, 0.0],
        }
    }
}

/// A looping UV animation, looked up by the material's authored binding.
#[derive(Clone, Debug)]
pub struct MaterialUvAnim<K = UvKey> {
    pub keys: [K; 2],
    pub period: f32,
    /// Interior keys in ascending time order, in seconds since cycle start.
    pub interior_keys: Vec<(f32, K)>,
}

impl<K: Copy> MaterialUvAnim<K> {
    pub fn segment_at(&self, t: f32) -> (K, K, f32) {
        let period = self.period.max(0.001);
        let fraction = (t / period).fract();
        if self.interior_keys.is_empty() {
            (self.keys[0], self.keys[1], fraction)
        } else {
            let time = fraction * period;
            let next = self.interior_keys.partition_point(|(at, _)| *at <= time);
            let (start, from) = next
                .checked_sub(1)
                .map_or((0.0, self.keys[0]), |i| self.interior_keys[i]);
            let (end, to) = self
                .interior_keys
                .get(next)
                .copied()
                .unwrap_or((period, self.keys[1]));
            (from, to, (time - start) / (end - start))
        }
    }
}

impl MaterialUvAnim {
    pub fn sample(&self, t: f32) -> ([f32; 2], [f32; 2]) {
        let (from, to, alpha) = self.segment_at(t);
        let lerp = |a: f32, b: f32| a + (b - a) * alpha;
        let s = [
            lerp(from.scale[0], to.scale[0]),
            lerp(from.scale[1], to.scale[1]),
        ];
        let o = [
            lerp(from.offset[0], to.offset[0]),
            lerp(from.offset[1], to.offset[1]),
        ];
        (s, o)
    }
}

pub trait UvSampler {
    fn sample_transform(&self, time: f32) -> UvTransform;
}

impl UvSampler for MaterialUvAnim {
    fn sample_transform(&self, time: f32) -> UvTransform {
        let (scale, offset) = self.sample(time);
        UvTransform::diagonal(scale, offset)
    }
}

pub struct UvAnimationComponent {
    entity: ComRc<IEntity>,
    anims_by_material: HashMap<String, Box<dyn UvSampler>>,
    elapsed: Cell<f32>,
    draw_gated: bool,
}

ComObject_UvAnimationComponent!(super::UvAnimationComponent);

impl UvAnimationComponent {
    pub fn restart(&self) {
        self.elapsed.set(0.);
        self.visit_materials(&self.entity, &|obj, anim| {
            if self.draw_gated {
                obj.reset_uv_draw_clock();
            }
            obj.set_uv_affine(anim.sample_transform(0.));
        });
    }

    pub fn create(
        entity: ComRc<IEntity>,
        anims_by_material: HashMap<String, Box<dyn UvSampler>>,
        draw_gated: bool,
    ) -> ComRc<crate::comdef::IUvAnimationComponent> {
        ComRc::from_object(Self {
            entity,
            anims_by_material,
            elapsed: Cell::new(0.0),
            draw_gated,
        })
    }

    fn visit_materials(
        &self,
        entity: &ComRc<IEntity>,
        visit: &impl Fn(&dyn RenderObject, &dyn UvSampler),
    ) {
        if let Some(rc) = entity.get_rendering_component() {
            for obj in rc.render_objects() {
                let obj = obj.as_dyn();
                if let Some(anim) = obj
                    .uv_animation_binding()
                    .and_then(|name| self.anims_by_material.get(name))
                {
                    visit(obj, anim.as_ref());
                }
            }
        }
        for child in entity.children() {
            self.visit_materials(&child, visit);
        }
    }
}

impl IComponentImpl for UvAnimationComponent {
    fn on_loading(&self) -> crosscom::Void {
        if self.draw_gated {
            self.restart();
        }
    }

    fn on_updating(&self, delta_sec: f32) -> crosscom::Void {
        if self.anims_by_material.is_empty() {
            return;
        }
        let t = (!self.draw_gated).then(|| {
            let t = self.elapsed.get() + delta_sec;
            self.elapsed.set(t);
            t
        });
        self.visit_materials(&self.entity, &|obj, anim| {
            if let Some(t) = t.or_else(|| obj.advance_uv_draw_clock(delta_sec)) {
                obj.set_uv_affine(anim.sample_transform(t));
            }
        });
    }

    fn on_unloading(&self) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sample_sawtooth_lerps_linearly_across_period() {
        let a = MaterialUvAnim {
            keys: [
                UvKey {
                    scale: [1.0, 1.0],
                    offset: [0.0, 0.0],
                },
                UvKey {
                    scale: [2.0, 2.0],
                    offset: [-1.0, 1.0],
                },
            ],
            period: 2.0,
            interior_keys: Vec::new(),
        };
        // At t=0 alpha=0 → kf0
        let (s, o) = a.sample(0.0);
        assert_eq!(s, [1.0, 1.0]);
        assert_eq!(o, [0.0, 0.0]);
        // At t=1.0 (mid-period) alpha=0.5 → midpoint
        let (s, o) = a.sample(1.0);
        assert_eq!(s, [1.5, 1.5]);
        assert_eq!(o, [-0.5, 0.5]);
        // At t=2.0 (full period) alpha=0 (wraps to start)
        let (s, o) = a.sample(2.0);
        assert_eq!(s, [1.0, 1.0]);
        assert_eq!(o, [0.0, 0.0]);
        // Just before wrap, alpha ≈ 1 → near kf1
        let (s, o) = a.sample(1.99);
        assert!((s[0] - 1.995).abs() < 1e-3, "s[0]={}", s[0]);
        assert!((o[0] - (-0.995)).abs() < 1e-3, "o[0]={}", o[0]);
    }
}
