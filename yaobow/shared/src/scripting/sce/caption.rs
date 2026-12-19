use crosscom::ComRc;
use radiance::comdef::IUiHost;
use radiance_scripting::comdef::services::ISprite;

pub(super) struct CaptionState {
    sprite: ComRc<ISprite>,
    timing: CaptionTiming,
}

struct CaptionTiming {
    rows: i32,
    column: i32,
    elapsed: f32,
}

impl CaptionState {
    pub(super) fn new(sprite: ComRc<ISprite>, rows: i32) -> Self {
        Self {
            sprite,
            timing: CaptionTiming {
                rows,
                column: 0,
                elapsed: 0.,
            },
        }
    }

    pub(super) fn advance(&mut self, delta: f32, fast_forward: bool) -> bool {
        self.timing.advance(delta, fast_forward)
    }

    pub(super) fn render(&self, ui: &ComRc<IUiHost>) {
        let (width, height) = (self.sprite.width(), self.sprite.height());
        if width <= 0 || height <= 0 {
            return;
        }
        let (screen_w, screen_h) = (ui.display_size_x() as f32, ui.display_size_y() as f32);
        if screen_w <= 0. || screen_h <= 0. {
            return;
        }
        let scale = (screen_w / 800.).min(screen_h / 600.);
        let columns = self
            .timing
            .rows
            .saturating_add(1)
            .min((width as f32 / 42.).ceil() as i32);
        let right = (screen_w + columns as f32 * 42. * scale) * 0.5;
        let top = (screen_h - height as f32 * scale) * 0.5;
        let bottom = top + height as f32 * scale;
        for column in 0..columns.min(self.timing.column.saturating_add(1)) {
            let alpha = self.timing.alpha(column);
            if alpha <= 0. {
                continue;
            }
            let u1 = 1. - column as f32 * 42. / width as f32;
            let u0 = (u1 - 42. / width as f32).max(0.);
            let u0 = self.sprite.u0() + (self.sprite.u1() - self.sprite.u0()) * u0;
            let u1 = self.sprite.u0() + (self.sprite.u1() - self.sprite.u0()) * u1;
            let x1 = right - column as f32 * 42. * scale;
            let x0 = x1 - 42. * scale;
            ui.image_rect_tinted(
                self.sprite.com_id(),
                x0,
                top,
                x1,
                bottom,
                u0,
                self.sprite.v0(),
                u1,
                self.sprite.v1(),
                1.,
                1.,
                1.,
                alpha,
            );
        }
    }
}

impl CaptionTiming {
    fn advance(&mut self, delta: f32, fast_forward: bool) -> bool {
        if fast_forward {
            return false;
        }
        self.elapsed += delta.max(0.);
        if self.column <= self.rows {
            if self.elapsed >= 2. {
                self.column += 1;
                self.elapsed = 0.;
            }
        } else if self.elapsed >= 8. {
            return false;
        }
        true
    }

    fn alpha(&self, column: i32) -> f32 {
        if self.column > self.rows {
            (1. - (self.elapsed - 5.).max(0.) / 3.).clamp(0., 1.)
        } else if column < self.column {
            1.
        } else {
            (self.elapsed / 2.).clamp(0., 1.)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caption_reveals_columns_every_two_seconds_then_holds_and_fades() {
        let mut state = CaptionTiming {
            rows: 1,
            column: 0,
            elapsed: 0.,
        };
        assert_eq!(state.alpha(0), 0.);
        assert!(state.advance(1., false));
        assert_eq!(state.alpha(0), 0.5);
        assert!(state.advance(1., false));
        assert_eq!(state.column, 1);
        assert_eq!(state.alpha(0), 1.);
        assert_eq!(state.alpha(1), 0.);
        assert!(state.advance(2., false));
        assert_eq!(state.column, 2);
        assert!(state.advance(5., false));
        assert_eq!(state.alpha(0), 1.);
        assert!(state.advance(1.5, false));
        assert_eq!(state.alpha(0), 0.5);
        assert!(!state.advance(1.5, false));
        assert!(!state.advance(0., true));
    }
}
