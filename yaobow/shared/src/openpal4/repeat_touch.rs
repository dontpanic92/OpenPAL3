use crosscom::ComRc;
use radiance::comdef::{IArmatureComponent, IUiHost};

use super::native_ui::{NativeLayout, Rect};

pub(super) const LAYOUT_PATH: &str = "/gamedata/ui/layouts/RepeatGameWindow.xml";
pub(super) const EFFECT_TAG: &str = "special-touch:repeat-penalty";
const SPEED: f64 = 0.6666666865348816;
const START_X: f32 = 14.;
const END_X: f32 = 269.;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Mode {
    Damage,
    TimedWalk,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Outcome {
    Success,
    Failure(Mode),
}

#[derive(Default)]
pub(super) struct RepeatTouch {
    active: Option<(Mode, f32)>,
    just_opened: bool,
    click_armed: bool,
    slow_elapsed: Option<f32>,
    frozen: Option<ComRc<IArmatureComponent>>,
    pub(super) art: Option<NativeLayout>,
}

impl RepeatTouch {
    pub(super) fn start(&mut self, mode: Mode) {
        self.active = Some((mode, 0.));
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

    pub(super) fn pointer_x(&self) -> Option<f32> {
        self.active.map(|(_, progress)| pointer_x(progress))
    }

    pub(super) fn tick(
        &mut self,
        dt: f32,
        enter: bool,
        mouse_pressed: bool,
        mouse_released: bool,
    ) -> Option<Outcome> {
        if std::mem::take(&mut self.just_opened) {
            return None;
        }
        self.click_armed |= mouse_pressed;
        self.advance(dt, enter || (self.click_armed && mouse_released))
    }

    fn advance(&mut self, dt: f32, confirm: bool) -> Option<Outcome> {
        let (mode, progress) = self.active.as_mut()?;
        if !confirm {
            *progress = (f64::from(*progress) + SPEED * f64::from(dt)) as f32;
            if *progress < 1. {
                return None;
            }
        }
        let outcome = if (133. ..=153.).contains(&pointer_x(*progress)) {
            Outcome::Success
        } else {
            Outcome::Failure(*mode)
        };
        self.active = None;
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
        let next = f64::from(*elapsed) + f64::from(dt);
        *elapsed = next as f32;
        if next < 20. {
            return false;
        }
        self.slow_elapsed = None;
        true
    }
}

impl Drop for RepeatTouch {
    fn drop(&mut self) {
        self.unfreeze();
    }
}

fn pointer_x(progress: f32) -> f32 {
    (f64::from(END_X - START_X) * f64::from(progress) + f64::from(START_X)) as f32
}

pub(super) fn draw(ui: &ComRc<IUiHost>, art: &NativeLayout, pointer_x: f32) {
    let Some(layout) = &art.0 else { return };
    let (screen, scale) = Rect::viewport(ui).fit(800., 600.);
    let bar = art.rect("kuaisuanjian");
    for i in 0..layout.draw_count() {
        let id = layout.draw_window_id(i);
        let mut rect = art.window_rect(id);
        match layout.window_name(id) {
            "kuaisuanjian" => {}
            "ImgPointer" => rect.x = bar.x + pointer_x,
            _ => continue,
        }
        art.draw_sprite(i, 0)
            .draw(ui, rect, screen.x, screen.y, scale);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeat_touch_resolves_the_published_pointer_and_times_out() {
        let mut touch = RepeatTouch::default();
        touch.start(Mode::TimedWalk);
        assert_eq!(touch.pointer_x(), Some(14.));
        assert_eq!(touch.advance(0.75, false), None);
        assert!(touch.pointer_x().is_some_and(|x| (x - 141.5).abs() < 0.001));
        assert_eq!(touch.advance(0.1, true), Some(Outcome::Success));
        assert_eq!(touch.advance(0., true), None);
        touch.start(Mode::Damage);
        assert_eq!(
            touch.advance(0., true),
            Some(Outcome::Failure(Mode::Damage))
        );
        touch.start(Mode::TimedWalk);
        assert_eq!(touch.advance(1.499, false), None);
        assert_eq!(
            touch.advance(0.0011, false),
            Some(Outcome::Failure(Mode::TimedWalk))
        );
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
    fn repeat_touch_ignores_opening_edges_and_requires_a_complete_click() {
        let mut touch = RepeatTouch::default();
        touch.start(Mode::TimedWalk);
        assert_eq!(touch.tick(0., true, true, false), None);
        assert_eq!(touch.tick(0.75, false, false, true), None);
        assert_eq!(touch.tick(0., false, true, false), None);
        assert_eq!(touch.tick(0.1, false, false, true), Some(Outcome::Success));
    }

    #[test]
    fn repeat_touch_blocks_field_input_only_until_resolution_and_preserves_fast_selection() {
        use super::super::session::{FieldLocomotion, Pal4Session};

        let session = Pal4Session::new();
        session.cycle_field_locomotion();
        session.repeat_touch().borrow_mut().start(Mode::TimedWalk);
        assert!(session.player_input_blocked());
        {
            let mut touch = session.repeat_touch().borrow_mut();
            assert_eq!(
                touch.advance(1.5, false),
                Some(Outcome::Failure(Mode::TimedWalk))
            );
            touch.start_slow();
        }
        assert!(!session.player_input_blocked());
        assert_eq!(session.effective_field_locomotion(), FieldLocomotion::Walk);
        session.cycle_field_locomotion();
        assert!(session.repeat_touch().borrow_mut().advance_slow(20.));
        assert_eq!(session.effective_field_locomotion(), FieldLocomotion::Fast);
    }
}
