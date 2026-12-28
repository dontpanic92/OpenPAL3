use std::rc::Rc;

use radiance::{
    radiance::{FrameRenderCallback, FrameRenderSlot},
    rendering::{CustomFullscreenEffect, FullscreenSource},
};

#[cfg(not(vita))]
mod stock_fx;

pub(super) struct CgEffect {
    frame_render: FrameRenderSlot,
    active: Option<ActiveCg>,
    #[cfg(not(vita))]
    shaders: Option<stock_fx::Shaders>,
}

struct ActiveCg {
    key: i32,
    previous_callback: Option<FrameRenderCallback>,
}

impl Default for CgEffect {
    fn default() -> Self {
        Self::new(FrameRenderSlot::default())
    }
}

impl CgEffect {
    pub(super) fn new(frame_render: FrameRenderSlot) -> Self {
        Self {
            frame_render,
            active: None,
            #[cfg(not(vita))]
            shaders: None,
        }
    }

    pub(super) fn for_story(frame_render: FrameRenderSlot, vfs: Rc<mini_fs::MiniFs>) -> Self {
        #[cfg(not(vita))]
        {
            Self {
                frame_render,
                active: None,
                shaders: Some(stock_fx::Shaders::new(vfs)),
            }
        }
        #[cfg(vita)]
        {
            let _ = vfs;
            Self::new(frame_render)
        }
    }

    pub(super) fn play(&mut self, script_id: i32) {
        self.stop();
        let key = script_id.wrapping_add(1);
        let key = if key > 16 { 15 } else { key };
        if !(1..=15).contains(&key) {
            return;
        }

        #[cfg(not(vita))]
        let effect = if key == 6 {
            Some(CustomFullscreenEffect::frame_history())
        } else {
            self.shaders
                .as_ref()
                .and_then(|shaders| shaders.effect(key))
        };
        #[cfg(vita)]
        let effect = None;
        self.install(key, effect);
    }

    fn install(&mut self, key: i32, effect: Option<CustomFullscreenEffect>) {
        let previous_callback = effect.map(|effect| {
            let previous = self.frame_render.current();
            let draw = previous.clone();
            self.frame_render
                .replace(Rc::new(move |renderer, scene, viewport, ui, delta_sec| {
                    let mut effect = effect.clone();
                    if let FullscreenSource::History(history) = &mut effect.source {
                        history.delta_sec = delta_sec;
                    }
                    let prior_effect = renderer.replace_custom_fullscreen_effect(Some(effect));
                    draw(renderer, scene, viewport, ui, delta_sec);
                    renderer.replace_custom_fullscreen_effect(prior_effect);
                }))
        });
        self.active = Some(ActiveCg {
            key,
            previous_callback,
        });
    }

    pub(super) fn stop(&mut self) {
        if let Some(active) = self.active.take() {
            if let Some(previous) = active.previous_callback {
                self.frame_render.replace(previous);
            }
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
            assert!(Rc::ptr_eq(&slot.current(), &baseline));
        }
    }

    #[test]
    fn stop_and_drop_restore_the_callback_saved_before_replacement() {
        let slot = FrameRenderSlot::default();
        let baseline: FrameRenderCallback = Rc::new(|_, _, _, _, _| {});
        slot.replace(baseline.clone());
        {
            let mut cg = CgEffect::new(slot.clone());
            cg.stop();
            assert!(Rc::ptr_eq(&slot.current(), &baseline));
            let fixture = || CustomFullscreenEffect {
                id: "test.cg",
                source: FullscreenSource::StaticShader(&[]),
                push_constants: [0; 4],
                push_constant_bytes: 0,
                capture_ui: true,
            };
            cg.install(2, Some(fixture()));
            assert!(!Rc::ptr_eq(&slot.current(), &baseline));
            cg.play(0);
            assert!(Rc::ptr_eq(&slot.current(), &baseline));
            cg.install(2, Some(fixture()));
            cg.stop();
            assert!(Rc::ptr_eq(&slot.current(), &baseline));
            cg.install(2, Some(fixture()));
            assert!(!Rc::ptr_eq(&slot.current(), &baseline));
        }
        assert!(Rc::ptr_eq(&slot.current(), &baseline));
    }

    #[cfg(not(vita))]
    #[test]
    fn missing_stock_shader_keeps_the_original_callback() {
        let slot = FrameRenderSlot::default();
        let baseline = slot.current();
        let mut cg = CgEffect::for_story(slot.clone(), Rc::new(mini_fs::MiniFs::new(false)));
        cg.play(1);
        assert_eq!(cg.active.as_ref().map(|active| active.key), Some(2));
        assert!(Rc::ptr_eq(&slot.current(), &baseline));
    }

    #[cfg(not(vita))]
    #[test]
    fn history_uses_the_capture_callback_and_clears_it_on_replacement() {
        let slot = FrameRenderSlot::default();
        let baseline = slot.current();
        let mut cg = CgEffect::new(slot.clone());
        cg.play(5);
        let first = slot.current();
        assert!(!Rc::ptr_eq(&first, &baseline));
        cg.play(5);
        assert!(!Rc::ptr_eq(&slot.current(), &first));
        cg.play(0);
        assert!(Rc::ptr_eq(&slot.current(), &baseline));
        cg.play(5);
        cg.stop();
        assert!(Rc::ptr_eq(&slot.current(), &baseline));
    }
}
