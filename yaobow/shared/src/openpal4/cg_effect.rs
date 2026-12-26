use std::rc::Rc;

use radiance::radiance::{FrameRenderCallback, FrameRenderSlot};

pub(super) struct CgEffect {
    frame_render: FrameRenderSlot,
    callback: FrameRenderCallback,
    active: Option<ActiveCg>,
}

struct ActiveCg {
    key: i32,
    previous_callback: FrameRenderCallback,
}

impl Default for CgEffect {
    fn default() -> Self {
        Self::new(FrameRenderSlot::default())
    }
}

impl CgEffect {
    pub(super) fn new(frame_render: FrameRenderSlot) -> Self {
        // CG composition is unported. Its callback owns the frame slot,
        // but still sends the unchanged frame to the normal renderer.
        Self {
            frame_render,
            callback: Rc::new(|renderer, scene, viewport, ui| renderer.render(scene, viewport, ui)),
            active: None,
        }
    }

    pub(super) fn play(&mut self, script_id: i32) {
        self.stop();
        let key = script_id.wrapping_add(1);
        let key = if key > 16 { 15 } else { key };
        if !(1..=15).contains(&key) {
            return;
        }

        self.active = Some(ActiveCg {
            key,
            previous_callback: self.frame_render.replace(self.callback.clone()),
        });
    }

    pub(super) fn stop(&mut self) {
        if let Some(active) = self.active.take() {
            self.frame_render.replace(active.previous_callback);
            log::debug!("PAL4 cleared CG controller selection {}", active.key);
        }
    }
}

impl Drop for CgEffect {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_cg_index_edges_replace_or_stop_playback() {
        let slot = FrameRenderSlot::default();
        let baseline = slot.current();
        let mut cg = CgEffect::new(slot.clone());
        for (script_id, key) in [
            (0, Some(1)),
            (13, Some(14)),
            (14, Some(15)),
            (16, Some(15)),
            (15, None),
            (14, Some(15)),
            (-1, None),
            (14, Some(15)),
            (i32::MAX, None),
        ] {
            cg.play(script_id);
            assert_eq!(cg.active.as_ref().map(|active| active.key), key);
            let expected = if key.is_some() {
                &cg.callback
            } else {
                &baseline
            };
            assert!(Rc::ptr_eq(&slot.current(), expected));
        }
    }

    #[test]
    fn stop_and_drop_restore_the_callback_saved_before_replacement() {
        let slot = FrameRenderSlot::default();
        let baseline: FrameRenderCallback = Rc::new(|_, _, _, _| {});
        slot.replace(baseline.clone());
        {
            let mut cg = CgEffect::new(slot.clone());
            cg.stop();
            assert!(Rc::ptr_eq(&slot.current(), &baseline));
            cg.play(0);
            cg.play(1);
            cg.stop();
            assert!(Rc::ptr_eq(&slot.current(), &baseline));
            cg.play(2);
            assert!(!Rc::ptr_eq(&slot.current(), &baseline));
        }
        assert!(Rc::ptr_eq(&slot.current(), &baseline));
    }
}
