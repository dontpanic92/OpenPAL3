use std::cell::RefCell;

use anyhow::Context;
use common::store_ext::StoreExt2;
use crosscom::ComRc;
use mini_fs::MiniFs;
use radiance::{
    comdef::{IArmatureComponent, IUiHost},
    ui::{ControlKind, UiNode, UiPointer, UiRect, UiTree},
};

use crate::loaders::cegui::{sequence::SequenceAnimation, ui_tree::build_ui_tree};

use super::native_ui::{NativeLayout, Rect, Sprite};

pub(super) const EFFECT_TAG: &str = "special-touch:repeat-penalty";
const SPEED: f32 = 2. / 3.;
const START_X: f32 = 14.;
const END_X: f32 = 269.;
const CLICK_BUTTON: &str = "kuaisuanniu";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Mode {
    Click,
    Damage,
    TimedWalk,
}

impl Mode {
    pub(super) fn layout_path(self) -> &'static str {
        match self {
            Self::Click => "/gamedata/ui/layouts/ClickGameWindow.xml",
            _ => "/gamedata/ui/layouts/RepeatGameWindow.xml",
        }
    }

    fn layout_index(self) -> usize {
        usize::from(self == Self::Click)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Outcome {
    Success,
    Damage,
    TimedWalk,
    ClickClosed,
}

struct ClickButton {
    frames: Vec<(Sprite, f32)>,
    period: f32,
    elapsed: f32,
    frame: Option<usize>,
}

impl ClickButton {
    fn load(art: &NativeLayout, vfs: &MiniFs) -> anyhow::Result<Self> {
        let name = art.property(CLICK_BUTTON, "SegImage");
        anyhow::ensure!(!name.is_empty(), "missing click button SegImage");
        let path = format!("/gamedata/ui/sequence_images/{name}.seqimage");
        let sequence = SequenceAnimation::parse(&vfs.read_to_end(&path)?)
            .with_context(|| format!("loading {path}"))?;
        anyhow::ensure!(sequence.loops == 0, "expected a looping click button");
        let frames: Vec<_> = sequence
            .frames
            .into_iter()
            .map(|(image, duration)| (art.sprite(&image.set, &image.image), duration))
            .collect();
        anyhow::ensure!(
            frames.iter().all(|(sprite, _)| sprite.texture() != 0),
            "unresolved click button frame in {path}"
        );
        Ok(Self {
            period: frames.iter().map(|(_, duration)| duration).sum(),
            frames,
            elapsed: 0.,
            frame: None,
        })
    }

    fn advance(&mut self, dt: f32) {
        self.elapsed += dt;
        // The native update subtracts at most one period and keeps the last image
        // if no frame covers the resulting phase.
        if self.elapsed > self.period {
            self.elapsed -= self.period;
        }
        let mut end = 0.;
        for (index, (_, duration)) in self.frames.iter().enumerate() {
            end += f64::from(*duration);
            if end > f64::from(self.elapsed) {
                self.frame = Some(index);
                break;
            }
        }
    }

    fn sprite(&self) -> Option<&Sprite> {
        self.frame.map(|index| &self.frames[index].0)
    }
}

#[derive(Default)]
pub(super) struct RepeatTouch {
    active: Option<(Mode, f32)>,
    pending: Option<Outcome>,
    click_elapsed: f32,
    just_opened: bool,
    click_armed: bool,
    slow_elapsed: Option<f32>,
    frozen: Option<ComRc<IArmatureComponent>>,
    art: [Option<NativeLayout>; 2],
    trees: RefCell<[Option<UiTree>; 2]>,
    click_button: Option<ClickButton>,
}

impl RepeatTouch {
    pub(super) fn start(&mut self, mode: Mode) {
        self.active = Some((mode, 0.));
        self.click_elapsed = 0.;
        self.just_opened = true;
        self.click_armed = false;
    }

    pub(super) fn freeze(&mut self, armature: ComRc<IArmatureComponent>) {
        self.unfreeze();
        armature.pause();
        self.frozen = Some(armature);
    }

    fn unfreeze(&mut self) {
        if let Some(armature) = self.frozen.take() {
            armature.play();
        }
    }

    pub(super) fn mode(&self) -> Option<Mode> {
        self.active.map(|(mode, _)| mode)
    }

    pub(super) fn busy(&self) -> bool {
        self.active.is_some() || self.pending.is_some()
    }

    pub(super) fn art(&self, mode: Mode) -> Option<&NativeLayout> {
        self.art[mode.layout_index()].as_ref()
    }

    pub(super) fn set_art(&mut self, mode: Mode, art: NativeLayout, vfs: &MiniFs) {
        let mut tree = art.0.as_ref().map(build_ui_tree);
        if mode == Mode::Click {
            // ImgBar is frame-only; resolve its authored fill from the shared atlas
            // and attach it as a ProgressBar child of "di" so it draws right after
            // "di" and behind "ImgBar".
            let click_fill = art.sprite("youshang0", "nenliangtiao");
            if let Some(tree) = tree.as_mut() {
                let bar_rect = art.rect("ImgBar");
                if let Some(di) = tree.node_by_name_mut("di") {
                    let local_rect = UiRect::new(
                        bar_rect.x - di.rect.x,
                        bar_rect.y - di.rect.y,
                        bar_rect.w,
                        bar_rect.h,
                    );
                    di.children.push(UiNode::new(
                        u32::MAX,
                        "__click_fill",
                        local_rect,
                        ControlKind::ProgressBar {
                            value: 0.0,
                            max: 1.0,
                            fill: click_fill.to_ui_visual(),
                            horizontal: true,
                        },
                    ));
                }
            }
            match ClickButton::load(&art, vfs) {
                Ok(button) => self.click_button = Some(button),
                Err(error) => log::warn!("PAL4 click-game button animation: {error:#}"),
            }
        }
        self.trees.get_mut()[mode.layout_index()] = tree;
        self.art[mode.layout_index()] = Some(art);
    }

    pub(super) fn poll(
        &mut self,
        enter: bool,
        mouse_pressed: bool,
        mouse_released: bool,
    ) -> Option<Outcome> {
        if self.pending.is_some() {
            return self.take_outcome();
        }
        if std::mem::take(&mut self.just_opened) {
            return None;
        }
        self.click_armed |= mouse_pressed;
        let click = self.click_armed && mouse_released;
        if click {
            self.click_armed = false;
        }
        let (mode, progress) = self.active.as_mut()?;
        if *mode == Mode::Click {
            for _ in 0..u8::from(enter) + u8::from(click) {
                *progress += 1. / 36.;
            }
            if *progress >= 1. {
                self.close(Outcome::ClickClosed);
            }
        } else if enter || click {
            let outcome = pointer_outcome(*mode, *progress);
            self.close(outcome);
        }
        self.take_outcome()
    }

    pub(super) fn advance_window(&mut self, dt: f32) {
        let Some((mode, progress)) = self.active.as_mut() else {
            return;
        };
        if *mode == Mode::Click {
            if let Some(button) = self.click_button.as_mut() {
                button.advance(dt);
            }
            self.click_elapsed += dt;
            if self.click_elapsed >= 30. {
                self.close(Outcome::ClickClosed);
            }
        } else {
            *progress += SPEED * dt;
            if *progress >= 1. {
                let outcome = pointer_outcome(*mode, *progress);
                self.close(outcome);
            }
        }
    }

    fn close(&mut self, outcome: Outcome) {
        self.active = None;
        self.pending = Some(outcome);
    }

    fn take_outcome(&mut self) -> Option<Outcome> {
        let outcome = self.pending.take()?;
        if outcome == Outcome::ClickClosed {
            self.slow_elapsed = None;
        }
        self.unfreeze();
        Some(outcome)
    }

    pub(super) fn start_slow(&mut self) {
        if self.slow_elapsed.is_none() {
            self.slow_elapsed = Some(0.);
        }
    }

    pub(super) fn slowed(&self) -> bool {
        self.slow_elapsed.is_some()
    }

    pub(super) fn advance_slow(&mut self, dt: f32) -> bool {
        let Some(elapsed) = &mut self.slow_elapsed else {
            return false;
        };
        *elapsed += dt;
        if *elapsed < 20. {
            return false;
        }
        self.slow_elapsed = None;
        true
    }

    pub(super) fn draw(&self, ui: &ComRc<IUiHost>) {
        let Some((mode, progress)) = self.active else {
            return;
        };
        let Some(art) = self.art(mode) else { return };
        let mut trees = self.trees.borrow_mut();
        let Some(tree) = trees[mode.layout_index()].as_mut() else {
            return;
        };
        let (screen, scale) = Rect::viewport(ui).fit(800., 600.);
        if mode != Mode::Click {
            let bar = art.rect("kuaisuanjian");
            if let Some(node) = tree.node_by_name_mut("ImgPointer") {
                node.rect.x = bar.x + pointer_x(progress);
            }
        } else {
            if let Some(sprite) = self.click_button.as_ref().and_then(ClickButton::sprite)
                && let Some(node) = tree.node_by_name_mut(CLICK_BUTTON)
            {
                node.visual = sprite.to_ui_visual();
            }
            tree.set_progress(u32::MAX, progress, 1.0);
        }
        tree.render(ui, [screen.x, screen.y], scale, UiPointer::disabled());
    }
}

impl Drop for RepeatTouch {
    fn drop(&mut self) {
        self.unfreeze();
    }
}

fn pointer_x(progress: f32) -> f32 {
    // RenderWare leaves x87 in single precision, rounding the product before the add.
    (END_X - START_X) * progress + START_X
}

fn pointer_outcome(mode: Mode, progress: f32) -> Outcome {
    if (133. ..=153.).contains(&pointer_x(progress)) {
        Outcome::Success
    } else if mode == Mode::Damage {
        Outcome::Damage
    } else {
        Outcome::TimedWalk
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeat_touch_resolves_the_published_pointer_and_times_out() {
        let mut touch = RepeatTouch::default();
        touch.start(Mode::TimedWalk);
        assert_eq!(
            touch.active.map(|(_, progress)| pointer_x(progress)),
            Some(14.)
        );
        touch.poll(false, false, false);
        touch.advance_window(0.75);
        assert!(
            touch
                .active
                .is_some_and(|(_, p)| (pointer_x(p) - 141.5).abs() < 0.001)
        );
        assert_eq!(touch.poll(true, false, false), Some(Outcome::Success));
        assert_eq!(touch.poll(true, false, false), None);
        touch.start(Mode::Damage);
        touch.poll(false, false, false);
        assert_eq!(touch.poll(true, false, false), Some(Outcome::Damage));
        touch.start(Mode::TimedWalk);
        touch.advance_window(1.499);
        assert_eq!(touch.mode(), Some(Mode::TimedWalk));
        touch.advance_window(0.0011);
        assert_eq!(touch.mode(), None);
        assert_eq!(touch.poll(false, false, false), Some(Outcome::TimedWalk));
    }

    #[test]
    fn repeat_penalty_expires_without_extending_on_a_second_failure() {
        let mut touch = RepeatTouch::default();
        touch.start_slow();
        assert!(!touch.advance_slow(19.5));
        touch.start_slow();
        assert!(touch.advance_slow(0.5));
        assert!(!touch.slowed());
        assert!(!touch.advance_slow(1.));
    }

    #[test]
    fn repeat_touch_native_rounding_publishes_the_inclusive_left_edge() {
        let mut touch = RepeatTouch::default();
        touch.active = Some((Mode::Damage, 0.375));
        touch.advance_window(f32::from_bits(0x3e0c_ccc8));
        assert_eq!(
            touch.active.map(|(_, progress)| pointer_x(progress)),
            Some(133.),
        );
        assert_eq!(touch.poll(true, false, false), Some(Outcome::Success));
    }

    #[test]
    fn repeat_touch_native_rounding_expires_both_clocks_on_the_stored_boundary() {
        let just_under_one = f32::from_bits(0x3f7f_ffff);
        let mut touch = RepeatTouch::default();
        touch.start_slow();
        assert!(!touch.advance_slow(19.));
        assert!(touch.advance_slow(just_under_one));

        touch.start(Mode::Click);
        touch.advance_window(29.);
        assert_eq!(touch.mode(), Some(Mode::Click));
        touch.advance_window(just_under_one);
        assert_eq!(touch.mode(), None);
        assert_eq!(touch.poll(false, false, false), Some(Outcome::ClickClosed),);
    }

    #[test]
    fn repeat_touch_ignores_opening_edges_and_requires_a_complete_click() {
        let mut touch = RepeatTouch::default();
        touch.start(Mode::TimedWalk);
        assert_eq!(touch.poll(true, true, false), None);
        touch.advance_window(0.75);
        assert_eq!(touch.poll(false, false, true), None);
        assert_eq!(touch.poll(false, true, false), None);
        assert_eq!(touch.poll(false, false, true), Some(Outcome::Success));
    }

    #[test]
    fn repeat_touch_blocks_field_input_only_until_resolution_and_preserves_fast_selection() {
        use super::super::session::{FieldLocomotion, Pal4Session};

        let session = Pal4Session::new();
        session.cycle_field_locomotion();
        session.repeat_touch().borrow_mut().start(Mode::TimedWalk);
        assert!(session.player_input_blocked());
        session.repeat_touch().borrow_mut().advance_window(1.5);
        assert!(
            session.player_input_blocked(),
            "timeout awaits the field poll"
        );
        let mut touch = session.repeat_touch().borrow_mut();
        assert_eq!(touch.poll(false, false, false), Some(Outcome::TimedWalk));
        touch.start_slow();
        drop(touch);
        assert!(!session.player_input_blocked());
        assert_eq!(session.effective_field_locomotion(), FieldLocomotion::Walk);
        session.cycle_field_locomotion();
        assert!(session.repeat_touch().borrow_mut().advance_slow(20.));
        assert_eq!(session.effective_field_locomotion(), FieldLocomotion::Fast);
    }

    #[test]
    fn click_touch_closes_immediately_on_the_36th_confirmation() {
        let mut touch = RepeatTouch::default();
        touch.start(Mode::Click);
        assert_eq!(touch.poll(false, false, false), None);
        for _ in 0..35 {
            assert_eq!(touch.poll(true, false, false), None);
        }
        assert_eq!(touch.poll(false, true, true), Some(Outcome::ClickClosed));
        assert_eq!(touch.mode(), None);
        assert!(!touch.busy());
    }

    #[test]
    fn click_button_keeps_native_frame_boundaries_and_retains_phase_when_detached() {
        let mut touch = RepeatTouch::default();
        touch.click_button = Some(ClickButton {
            frames: vec![(Sprite::default(), 0.1); 2],
            period: 0.2,
            elapsed: 0.,
            frame: None,
        });
        let frame = |touch: &RepeatTouch| touch.click_button.as_ref().unwrap().frame;
        touch.start(Mode::Click);
        assert_eq!(frame(&touch), None);
        for (dt, expected) in [
            (0., 0),
            (0.1, 1),
            (0.1, 1),
            (0.55, 1),
            (0., 1),
            (0., 1),
            (0.05, 0),
        ] {
            touch.advance_window(dt);
            assert_eq!(frame(&touch), Some(expected), "delta {dt}");
        }
        touch.advance_window(0.1);
        touch.poll(false, false, false);
        for _ in 0..36 {
            touch.poll(true, false, false);
        }
        assert_eq!(touch.mode(), None);
        touch.advance_window(0.15);
        touch.start(Mode::Click);
        touch.advance_window(0.);
        assert_eq!(frame(&touch), Some(1));
        touch.advance_window(0.15);
        assert_eq!(frame(&touch), Some(0));
    }

    #[test]
    #[ignore = "requires original PAL4 UI assets; set PAL4_ASSET_ROOT"]
    fn shipped_click_button_resolves_both_sequence_frames_in_its_layout_atlas() {
        use crate::loaders::cegui::{layout, ui_layout_handle::ImagesetIndex};

        let vfs = packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
        let layout = layout::load_layout(&vfs, Mode::Click.layout_path()).unwrap();
        let window = layout
            .windows
            .iter()
            .find(|win| win.name == CLICK_BUTTON)
            .unwrap();
        let name = window.seg_image.as_ref().unwrap();
        let base = window.image.as_ref().unwrap();
        let path = format!("/gamedata/ui/sequence_images/{name}.seqimage");
        let sequence = SequenceAnimation::parse(&vfs.read_to_end(&path).unwrap()).unwrap();
        let mut index = ImagesetIndex::new("/gamedata/ui/imagesets".into());
        let (atlas, _) = index.load(&vfs, &base.set).unwrap();
        assert_eq!(sequence.loops, 0);
        assert_eq!(
            sequence
                .frames
                .iter()
                .map(|(image, duration)| (image.image.as_str(), *duration))
                .collect::<Vec<_>>(),
            [("kuaisuanniu1", 0.1), ("kuaisuanniu2", 0.1)],
        );
        for (image, _) in sequence.frames {
            assert_eq!(image.set, base.set);
            assert!(atlas.images.contains_key(&image.image), "{}", image.image);
        }
    }
}
