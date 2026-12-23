use std::cell::{Cell, RefCell};
use std::rc::Rc;

use crosscom::ComRc;
use radiance::{
    comdef::IUiHost,
    ui::{UiPointer, UiRect, UiSprite, UiTree, UiVisual},
};
use radiance_scripting::comdef::services::IUiLayoutHandle;

use crate::loaders::cegui::ui_tree::build_ui_tree;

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
/// Default frame durations from `gamedata/ui/sequence_images/juaner.seqimage`
/// (`LoopCount="0"`, 4 frames: 0.15s, 0.15s, 0.10s, 0.10s).
const DEFAULT_FAIRY_DURATIONS: [f32; 4] = [0.15, 0.15, 0.10, 0.10];
const PAINT_TIMEOUT: f32 = 0.1;

struct LoadingTree {
    tree: UiTree,
    mask_orig: Option<UiRect>,
    fairy_node_id: Option<u32>,
    fairy_orig_x: f32,
    fairy_frames: Vec<UiSprite>,
    fairy_durations: Vec<f32>,
}

impl LoadingTree {
    fn from_layout(layout: &ComRc<IUiLayoutHandle>) -> Self {
        let mut tree = build_ui_tree(layout);
        let mask_orig = tree.find("ImgMask").map(|node| node.rect);
        let mut fairy_node_id = None;
        let mut fairy_orig_x = 0.0;
        let mut fairy_frames = Vec::new();
        let mut fairy_durations = Vec::new();
        for root in tree.roots_mut() {
            if let UiVisual::Animated(seq) = &root.visual {
                fairy_node_id = Some(root.id);
                fairy_orig_x = root.rect.x;
                fairy_frames = seq.frames.iter().map(|f| f.sprite).collect();
                fairy_durations = seq
                    .frames
                    .iter()
                    .enumerate()
                    .map(|(i, f)| {
                        if f.duration > 0.0 {
                            f.duration
                        } else {
                            DEFAULT_FAIRY_DURATIONS[i % DEFAULT_FAIRY_DURATIONS.len()]
                        }
                    })
                    .collect();
                break;
            }
        }
        Self {
            tree,
            mask_orig,
            fairy_node_id,
            fairy_orig_x,
            fairy_frames,
            fairy_durations,
        }
    }
}

pub(crate) struct Pal4LoadingOverlay {
    layout: Option<ComRc<IUiLayoutHandle>>,
    loading_tree: Rc<RefCell<Option<LoadingTree>>>,
    phase: Cell<i32>,
    frames_drawn: Cell<i32>,
    paint_elapsed: Cell<f32>,
    target_progress: Cell<f32>,
    fairy_t: Cell<f32>,
    fairy_index: Cell<i32>,
}

ComObject_Pal4LoadingOverlay!(super::Pal4LoadingOverlay);

impl Pal4LoadingOverlay {
    pub fn create(layout: Option<ComRc<IUiLayoutHandle>>) -> ComRc<IPal4LoadingOverlay> {
        let loading_tree = layout.as_ref().map(LoadingTree::from_layout);
        ComRc::from_object(Self {
            layout,
            loading_tree: Rc::new(RefCell::new(loading_tree)),
            phase: Cell::new(IDLE),
            frames_drawn: Cell::new(0),
            paint_elapsed: Cell::new(0.),
            target_progress: Cell::new(0.),
            fairy_t: Cell::new(0.),
            fairy_index: Cell::new(0),
        })
    }

    fn advance_fairy(&self, dt: f32) {
        let dt = dt.clamp(0.0, FAIRY_DT_CAP);
        if dt <= 0.0 {
            return;
        }
        let lt_ref = self.loading_tree.borrow();
        let durations: &[f32] = lt_ref
            .as_ref()
            .filter(|lt| !lt.fairy_durations.is_empty())
            .map(|lt| lt.fairy_durations.as_slice())
            .unwrap_or(&DEFAULT_FAIRY_DURATIONS);
        let frame_count = durations.len();
        let mut elapsed = self.fairy_t.get() + dt;
        let mut index = (self.fairy_index.get().max(0) as usize) % frame_count;
        loop {
            let period = durations[index].max(0.01);
            if elapsed < period {
                break;
            }
            elapsed -= period;
            index = (index + 1) % frame_count;
        }
        self.fairy_t.set(elapsed);
        self.fairy_index.set(index as i32);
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
    }

    fn render(&self, ui: ComRc<IUiHost>, dt: f32) {
        if self.phase.get() == IDLE {
            return;
        }
        self.advance_fairy(dt);
        if let Some(layout) = &self.layout {
            let layout = layout.clone();
            let loading_tree = self.loading_tree.clone();
            let progress = self.target_progress.get();
            let fairy = self.fairy_index.get();
            let paint_ui = ui.clone();
            ui.window_fullscreen(
                "##pal4_loading",
                128,
                ui_action(move || {
                    if let Some(lt) = loading_tree.borrow_mut().as_mut() {
                        paint(&paint_ui, &layout, lt, progress, fairy);
                    }
                }),
            );
        } else {
            ui.window_fullscreen("##pal4_loading", 128, ui_action(|| {}));
        }
        self.frames_drawn
            .set((self.frames_drawn.get() + 1).min(1000));
    }
}

fn paint(
    ui: &ComRc<IUiHost>,
    layout: &ComRc<IUiLayoutHandle>,
    lt: &mut LoadingTree,
    progress: f32,
    fairy: i32,
) {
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

    if let Some(ditu) = lt.tree.find_mut("ditu") {
        ditu.rect = UiRect::new(-x / scale, -y / scale, w / scale, h / scale);
    }
    if let (Some(orig), Some(mask)) = (lt.mask_orig, lt.tree.find_mut("ImgMask")) {
        mask.visible = progress < 1.0;
        let new_w = orig.width * (1.0 - progress);
        mask.rect = UiRect::new(orig.x + orig.width - new_w, orig.y, new_w, orig.height);
    }
    if let Some(fairy_id) = lt.fairy_node_id {
        let frame_sprite = lt
            .fairy_frames
            .get(fairy.clamp(0, (lt.fairy_frames.len() as i32 - 1).max(0)) as usize)
            .copied();
        if let Some(node) = lt.tree.node_mut(fairy_id) {
            node.visual = frame_sprite.map(UiVisual::Sprite).unwrap_or(UiVisual::None);
            node.rect.x = pal4_loading_fairy_x(lt.fairy_orig_x, lt.mask_orig, progress);
        }
    }
    lt.tree.render(ui, [x, y], scale, UiPointer::disabled());
}

/// In `loading.xml`, `ImgPoser` starts at `x = 241` (30px left of `ImgMask`'s
/// left edge `271`) and advances across `ImgMask`'s 258px progress track
/// (`241..499`) as `ImgMask` recedes from `271` to `529`.
fn pal4_loading_fairy_x(fairy_orig_x: f32, mask_orig: Option<UiRect>, progress: f32) -> f32 {
    let progress = progress.clamp(0.0, 1.0);
    if let Some(mask) = mask_orig
        && mask.width > 0.0
    {
        fairy_orig_x + progress * mask.width
    } else {
        fairy_orig_x
    }
}

#[cfg(test)]
mod tests {
    use radiance_scripting::services::ui_host_recording::{RecordingUiHost, UiCall};

    use super::*;

    #[test]
    fn pal4_loading_fairy_tracks_img_mask_from_xml_origin() {
        let mask = Some(UiRect::new(271.0, 514.0, 258.0, 12.0));
        assert_eq!(pal4_loading_fairy_x(241.0, mask, 0.0), 241.0);
        assert_eq!(pal4_loading_fairy_x(241.0, mask, 0.5), 370.0);
        assert_eq!(pal4_loading_fairy_x(241.0, mask, 1.0), 499.0);
    }

    #[test]
    fn pal4_loading_fairy_loops_forward_with_seqimage_durations() {
        let overlay = Pal4LoadingOverlay::create(None);
        overlay.request("scene", "block");
        let inner = overlay.inner::<Pal4LoadingOverlay>();
        assert_eq!(inner.fairy_index.get(), 0);
        // Frame 0 lasts 0.15s (each step is under FAIRY_DT_CAP = 1/30s).
        for _ in 0..4 {
            inner.advance_fairy(0.031);
        }
        assert_eq!(inner.fairy_index.get(), 0);
        inner.advance_fairy(0.031);
        assert_eq!(inner.fairy_index.get(), 1);
        // Frame 1 lasts 0.15s -> advances to frame 2.
        for _ in 0..5 {
            inner.advance_fairy(0.031);
        }
        assert_eq!(inner.fairy_index.get(), 2);
        // Frame 2 lasts 0.10s -> advances to frame 3.
        for _ in 0..3 {
            inner.advance_fairy(0.031);
        }
        assert_eq!(inner.fairy_index.get(), 3);
        // Frame 3 lasts 0.10s -> wraps to frame 0 (LoopCount="0").
        for _ in 0..4 {
            inner.advance_fairy(0.031);
        }
        assert_eq!(inner.fairy_index.get(), 0);
    }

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
