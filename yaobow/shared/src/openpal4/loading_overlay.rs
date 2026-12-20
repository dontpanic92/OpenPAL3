use std::cell::Cell;

use crosscom::ComRc;
use radiance::comdef::IUiHost;
use radiance_scripting::comdef::services::IUiLayoutHandle;

use super::{
    comdef::{IPal4LoadingOverlay, IPal4LoadingOverlayImpl},
    ui_action::ui_action,
};

pub(super) const LAYOUT_PATH: &str = "/gamedata/ui/layouts/loading.xml";
const IDLE: i32 = 0;
const PAINTING: i32 = 1;
const READY: i32 = 2;
const HOLDING: i32 = 3;
const DONE: i32 = 4;
const FAIRY_DT_CAP: f32 = 0.0333333;
const FAIRY_FPS: f32 = 8.;
const PAINT_TIMEOUT: f32 = 0.1;

pub(crate) struct Pal4LoadingOverlay {
    layout: Option<ComRc<IUiLayoutHandle>>,
    phase: Cell<i32>,
    frames_drawn: Cell<i32>,
    paint_elapsed: Cell<f32>,
    target_progress: Cell<f32>,
    fairy_t: Cell<f32>,
    fairy_index: Cell<i32>,
    fairy_dir: Cell<i32>,
}

ComObject_Pal4LoadingOverlay!(super::Pal4LoadingOverlay);

impl Pal4LoadingOverlay {
    pub fn create(layout: Option<ComRc<IUiLayoutHandle>>) -> ComRc<IPal4LoadingOverlay> {
        ComRc::from_object(Self {
            layout,
            phase: Cell::new(IDLE),
            frames_drawn: Cell::new(0),
            paint_elapsed: Cell::new(0.),
            target_progress: Cell::new(0.),
            fairy_t: Cell::new(0.),
            fairy_index: Cell::new(0),
            fairy_dir: Cell::new(1),
        })
    }

    fn advance_fairy(&self, dt: f32) {
        self.fairy_t.set(self.fairy_t.get() + dt.min(FAIRY_DT_CAP));
        let period = 1. / FAIRY_FPS;
        while self.fairy_t.get() >= period {
            self.fairy_t.set(self.fairy_t.get() - period);
            let index = self.fairy_index.get() + self.fairy_dir.get();
            if index >= 3 {
                self.fairy_index.set(3);
                self.fairy_dir.set(-1);
            } else if index <= 0 {
                self.fairy_index.set(0);
                self.fairy_dir.set(1);
            } else {
                self.fairy_index.set(index);
            }
        }
    }
}

impl IPal4LoadingOverlayImpl for Pal4LoadingOverlay {
    fn request(&self, _scene_name: &str, _block_name: &str) {
        self.frames_drawn.set(0);
        self.paint_elapsed.set(0.);
        self.phase.set(PAINTING);
        self.target_progress.set(0.);
        self.fairy_t.set(0.);
        self.fairy_index.set(0);
        self.fairy_dir.set(1);
    }

    fn set_progress(&self, target: f32) {
        let target = target.clamp(0., 1.);
        if target > self.target_progress.get() {
            self.target_progress.set(target);
        }
    }

    fn tick(&self, dt: f32) -> i32 {
        match self.phase.get() {
            IDLE => return IDLE,
            _ => {}
        }
        self.advance_fairy(dt);
        match self.phase.get() {
            PAINTING => {
                self.paint_elapsed.set(self.paint_elapsed.get() + dt);
                if self.frames_drawn.get() >= 1
                    || self.paint_elapsed.get() >= PAINT_TIMEOUT
                    || self.layout.is_none()
                {
                    self.phase.set(READY);
                }
            }
            READY => {}
            HOLDING => self.phase.set(DONE),
            _ => {
                self.phase.set(IDLE);
                self.target_progress.set(0.);
            }
        }
        self.phase.get()
    }

    fn notify_load_complete(&self) {
        if self.phase.get() == READY {
            self.phase.set(DONE);
        }
        self.target_progress.set(1.);
    }

    fn is_active(&self) -> bool {
        self.phase.get() != IDLE
    }

    fn cancel(&self) {
        self.phase.set(IDLE);
        self.frames_drawn.set(0);
        self.paint_elapsed.set(0.);
        self.target_progress.set(0.);
        self.fairy_t.set(0.);
        self.fairy_index.set(0);
        self.fairy_dir.set(1);
    }

    fn render(&self, ui: ComRc<IUiHost>, dt: f32) {
        if self.phase.get() == IDLE {
            return;
        }
        self.advance_fairy(dt);
        if let Some(layout) = &self.layout {
            let layout = layout.clone();
            let progress = self.target_progress.get();
            let fairy = self.fairy_index.get();
            let paint_ui = ui.clone();
            ui.window_fullscreen(
                "##pal4_loading",
                128,
                ui_action(move || paint(&paint_ui, &layout, progress, fairy)),
            );
        } else {
            ui.window_fullscreen("##pal4_loading", 128, ui_action(|| {}));
        }
        self.frames_drawn
            .set((self.frames_drawn.get() + 1).min(1000));
    }
}

fn paint(ui: &ComRc<IUiHost>, layout: &ComRc<IUiLayoutHandle>, progress: f32, fairy: i32) {
    let w = ui.display_size_x() as f32;
    let h = ui.display_size_y() as f32;
    let nw = layout.native_width() as f32;
    let nh = layout.native_height() as f32;
    if w <= 0. || h <= 0. || nw <= 0. || nh <= 0. {
        return;
    }
    let scale = (w / nw).min(h / nh);
    let x = (w - nw * scale) * 0.5;
    let y = (h - nh * scale) * 0.5;
    let count = layout.draw_count();
    for i in 0..count {
        if layout.window_name(layout.draw_window_id(i)) == "ditu" {
            let texture = layout.draw_texture_com_id(i);
            if texture != 0 {
                ui.set_cursor_pos(0., 0.);
                ui.image_uv(
                    texture,
                    w,
                    h,
                    layout.draw_u0(i),
                    layout.draw_v0(i),
                    layout.draw_u1(i),
                    layout.draw_v1(i),
                );
            }
            break;
        }
    }
    let mut bar_left = -1.;
    let mut bar_width = 0.;
    for i in 0..count {
        if layout.window_name(layout.draw_window_id(i)) == "blanklightfull" {
            bar_left = x + layout.draw_x(i) * scale;
            bar_width = layout.draw_w(i) * scale;
            break;
        }
    }
    for i in 0..count {
        let cx = x + layout.draw_x(i) * scale;
        let cy = y + layout.draw_y(i) * scale;
        let cw = layout.draw_w(i) * scale;
        let ch = layout.draw_h(i) * scale;
        if cw <= 0. || ch <= 0. {
            continue;
        }
        let name = layout.window_name(layout.draw_window_id(i));
        if name == "ditu" {
            continue;
        }
        if name == "ImgMask" {
            if progress >= 1. {
                continue;
            }
            let new_w = cw * (1. - progress);
            let texture = layout.draw_texture_com_id(i);
            if texture != 0 && new_w > 0. {
                ui.set_cursor_pos(cx + cw - new_w, cy);
                ui.image_uv(
                    texture,
                    new_w,
                    ch,
                    layout.draw_u0(i),
                    layout.draw_v0(i),
                    layout.draw_u1(i),
                    layout.draw_v1(i),
                );
            }
            continue;
        }
        let frames = layout.draw_frame_count(i);
        if frames > 0 {
            let frame = fairy.clamp(0, frames - 1);
            let texture = layout.draw_frame_texture_com_id(i, frame);
            if texture != 0 {
                let draw_x = if bar_left >= 0. && bar_width > 0. {
                    bar_left + progress * bar_width - cw * 0.5
                } else {
                    cx
                };
                ui.set_cursor_pos(draw_x, cy);
                ui.image_uv(
                    texture,
                    cw,
                    ch,
                    layout.draw_frame_u0(i, frame),
                    layout.draw_frame_v0(i, frame),
                    layout.draw_frame_u1(i, frame),
                    layout.draw_frame_v1(i, frame),
                );
            }
            continue;
        }
        let texture = layout.draw_texture_com_id(i);
        if texture != 0 {
            ui.set_cursor_pos(cx, cy);
            ui.image_uv(
                texture,
                cw,
                ch,
                layout.draw_u0(i),
                layout.draw_v0(i),
                layout.draw_u1(i),
                layout.draw_v1(i),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use radiance_scripting::services::ui_host_recording::{RecordingUiHost, UiCall};

    use super::*;

    #[test]
    fn native_loading_overlay_reports_real_progress_with_zero_hold() {
        let overlay = Pal4LoadingOverlay::create(None);
        assert!(!overlay.is_active());
        overlay.request("scene", "block");
        assert!(overlay.is_active());
        assert_eq!(overlay.tick(0.05), READY);
        overlay.set_progress(0.4);
        overlay.set_progress(0.2);
        assert_eq!(
            overlay.inner::<Pal4LoadingOverlay>().target_progress.get(),
            0.4
        );
        overlay.notify_load_complete();
        assert_eq!(
            overlay.inner::<Pal4LoadingOverlay>().target_progress.get(),
            1.
        );
        assert_eq!(overlay.tick(0.016), IDLE);
        assert!(!overlay.is_active());
    }

    #[test]
    fn native_loading_overlay_waits_for_a_paint_or_headless_timeout() {
        let overlay = Pal4LoadingOverlay::create(None);
        overlay.request("", "");
        let (recorder, ui) = RecordingUiHost::create();
        overlay.render(ui, 0.016);
        assert!(
            recorder
                .calls
                .borrow()
                .iter()
                .any(|call| matches!(call, UiCall::WindowFullscreen { .. }))
        );
        assert_eq!(overlay.tick(0.01), READY);
        overlay.cancel();
        assert_eq!(overlay.tick(0.5), IDLE);
    }
}
