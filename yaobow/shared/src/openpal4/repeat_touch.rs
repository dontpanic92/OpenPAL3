use crosscom::ComRc;
use radiance::comdef::{IArmatureComponent, IUiHost};

use super::native_ui::{NativeLayout, Rect, Sprite};

pub(super) const EFFECT_TAG: &str = "special-touch:repeat-penalty";
const SPEED: f64 = 0.6666666865348816;
const START_X: f32 = 14.;
const END_X: f32 = 269.;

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

#[derive(Default)]
pub(super) struct RepeatTouch {
    active: Option<(Mode, f32)>,
    click_elapsed: f32,
    just_opened: bool,
    click_armed: bool,
    slow_elapsed: Option<f32>,
    frozen: Option<ComRc<IArmatureComponent>>,
    art: [Option<NativeLayout>; 2],
    click_fill: Sprite,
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

    pub(super) fn art(&self, mode: Mode) -> Option<&NativeLayout> {
        self.art[mode.layout_index()].as_ref()
    }

    pub(super) fn set_art(&mut self, mode: Mode, art: NativeLayout) {
        if mode == Mode::Click {
            // ImgBar is frame-only; capture its authored fill from the shared atlas.
            self.click_fill = art.capture("di", "youshang0", "nenliangtiao");
            art.image("di", 0, "youshang0", "nenliangditiao");
        }
        self.art[mode.layout_index()] = Some(art);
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
        let click = self.click_armed && mouse_released;
        if click {
            self.click_armed = false;
        }
        if self.mode() == Some(Mode::Click) {
            let (_, progress) = self.active.as_mut()?;
            for _ in 0..u8::from(enter) + u8::from(click) {
                *progress += 1. / 36.;
            }
            let elapsed = f64::from(self.click_elapsed) + f64::from(dt);
            self.click_elapsed = elapsed as f32;
            if *progress >= 1. || elapsed >= 30. {
                self.active = None;
                self.slow_elapsed = None;
                self.unfreeze();
                return Some(Outcome::ClickClosed);
            }
            return None;
        }
        self.advance(dt, enter || click)
    }

    fn advance(&mut self, dt: f32, confirm: bool) -> Option<Outcome> {
        let (mode, progress) = self.active.as_mut()?;
        if !confirm {
            *progress = (f64::from(*progress) + SPEED * f64::from(dt)) as f32;
            if *progress < 1. {
                return None;
            }
        }
        let outcome = match mode {
            Mode::Click => return None,
            _ if (133. ..=153.).contains(&pointer_x(*progress)) => Outcome::Success,
            Mode::Damage => Outcome::Damage,
            Mode::TimedWalk => Outcome::TimedWalk,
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

    pub(super) fn draw(&self, ui: &ComRc<IUiHost>) {
        let Some((mode, progress)) = self.active else {
            return;
        };
        let Some(art) = self.art(mode) else { return };
        let Some(layout) = &art.0 else { return };
        let (screen, scale) = Rect::viewport(ui).fit(800., 600.);
        let bar = art.rect("kuaisuanjian");
        for i in 0..layout.draw_count() {
            let id = layout.draw_window_id(i);
            let name = layout.window_name(id);
            let mut rect = art.window_rect(id);
            if mode != Mode::Click && name == "ImgPointer" {
                rect.x = bar.x + pointer_x(progress);
            }
            art.draw_sprite(i, 0)
                .draw(ui, rect, screen.x, screen.y, scale);
            if mode == Mode::Click && name == "di" && progress > 0. {
                self.click_fill.draw_fraction(
                    ui,
                    art.rect("ImgBar"),
                    screen.x,
                    screen.y,
                    scale,
                    progress,
                );
            }
        }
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
        assert_eq!(touch.advance(0.75, false), None);
        assert!(
            touch
                .active
                .is_some_and(|(_, p)| (pointer_x(p) - 141.5).abs() < 0.001)
        );
        assert_eq!(touch.advance(0.1, true), Some(Outcome::Success));
        assert_eq!(touch.advance(0., true), None);
        touch.start(Mode::Damage);
        assert_eq!(touch.advance(0., true), Some(Outcome::Damage));
        touch.start(Mode::TimedWalk);
        assert_eq!(touch.advance(1.499, false), None);
        assert_eq!(touch.advance(0.0011, false), Some(Outcome::TimedWalk));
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
            assert_eq!(touch.advance(1.5, false), Some(Outcome::TimedWalk));
            touch.start_slow();
        }
        assert!(!session.player_input_blocked());
        assert_eq!(session.effective_field_locomotion(), FieldLocomotion::Walk);
        session.cycle_field_locomotion();
        assert!(session.repeat_touch().borrow_mut().advance_slow(20.));
        assert_eq!(session.effective_field_locomotion(), FieldLocomotion::Fast);
    }

    #[test]
    fn click_touch_closes_on_36_confirmations_or_30_seconds() {
        let mut touch = RepeatTouch::default();
        touch.start(Mode::Click);
        assert_eq!(touch.tick(0., false, false, false), None);
        for _ in 0..35 {
            assert_eq!(touch.tick(0., true, false, false), None);
        }
        assert_eq!(
            touch.tick(0., false, true, true),
            Some(Outcome::ClickClosed)
        );
        assert_eq!(touch.mode(), None);
        touch.start(Mode::Click);
        touch.tick(0., false, false, false);
        assert_eq!(touch.tick(29.5, false, false, false), None);
        assert_eq!(
            touch.tick(0.5, false, false, false),
            Some(Outcome::ClickClosed)
        );
    }
}
