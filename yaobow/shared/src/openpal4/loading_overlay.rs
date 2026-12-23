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
const FAIRY_FPS: f32 = 8.;
const PAINT_TIMEOUT: f32 = 0.1;

struct LoadingTree {
    tree: UiTree,
    bar_range: Option<(f32, f32)>,
    mask_orig: Option<UiRect>,
    fairy_node_id: Option<u32>,
    fairy_orig_x: f32,
    fairy_frames: Vec<UiSprite>,
}

impl LoadingTree {
    fn from_layout(layout: &ComRc<IUiLayoutHandle>) -> Self {
        let mut tree = build_ui_tree(layout);
        let bar_range = tree
            .find("blanklightfull")
            .map(|node| (node.rect.x, node.rect.width));
        let mask_orig = tree.find("ImgMask").map(|node| node.rect);
        let mut fairy_node_id = None;
        let mut fairy_orig_x = 0.0;
        let mut fairy_frames = Vec::new();
        for root in tree.roots_mut() {
            if let UiVisual::Animated(seq) = &root.visual {
                fairy_node_id = Some(root.id);
                fairy_orig_x = root.rect.x;
                fairy_frames = seq.frames.iter().map(|f| f.sprite).collect();
                break;
            }
        }
        Self {
            tree,
            bar_range,
            mask_orig,
            fairy_node_id,
            fairy_orig_x,
            fairy_frames,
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
    fairy_dir: Cell<i32>,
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
            node.rect.x = if let Some((bar_x, bar_w)) = lt.bar_range {
                if bar_w > 0.0 {
                    bar_x + progress * bar_w - node.rect.width * 0.5
                } else {
                    lt.fairy_orig_x
                }
            } else {
                lt.fairy_orig_x
            };
        }
    }
    lt.tree.render(ui, [x, y], scale, UiPointer::disabled());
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
