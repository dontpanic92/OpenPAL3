use crosscom::ComRc;
use radiance::comdef::IUiHost;
use radiance_scripting::comdef::services::ISprite;

pub(super) struct CaptionState {
    sprite: ComRc<ISprite>,
    timing: CaptionTiming,
    continuation: Option<(ComRc<ISprite>, CaptionTiming)>,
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
            continuation: None,
        }
    }

    pub(super) fn continue_with(&mut self, sprite: ComRc<ISprite>, rows: i32) {
        self.continuation = Some((
            sprite,
            CaptionTiming {
                rows,
                column: 0,
                elapsed: 0.,
            },
        ));
    }

    pub(super) fn advance(&mut self, delta: f32, fast_forward: bool) -> bool {
        if fast_forward {
            return false;
        }
        if let Some((_, continuation)) = &mut self.continuation {
            return self.timing.advance_pair(continuation, delta);
        }
        self.timing.advance(delta, false)
    }

    pub(super) fn render(&self, ui: &ComRc<IUiHost>) {
        let (screen_w, screen_h) = (ui.display_size_x() as f32, ui.display_size_y() as f32);
        if screen_w <= 0. || screen_h <= 0. {
            return;
        }
        let scale = (screen_w / 800.).min(screen_h / 600.);
        if let Some((next_sprite, next)) = &self.continuation {
            let right = (screen_w - 800. * scale) * 0.5 + 760. * scale;
            let top = (screen_h - 600. * scale) * 0.5 + 50. * scale;
            let fading = next.column > next.rows;
            let first_revealed = self.timing.column > self.timing.rows;
            let columns = if first_revealed {
                self.timing.rows.saturating_add(1)
            } else {
                self.timing.column.saturating_add(1)
            };
            Self::draw_columns(&self.sprite, ui, [right, top, scale], columns, |column| {
                if fading {
                    next.pair_alpha()
                } else if first_revealed {
                    1.
                } else {
                    self.timing.alpha(column)
                }
            });
            if first_revealed {
                // Retail omits the continuation's last reveal column during the joint fade.
                Self::draw_columns(
                    next_sprite,
                    ui,
                    [right, top + 262. * scale, scale],
                    if fading {
                        next.rows
                    } else {
                        next.column.saturating_add(1)
                    },
                    |column| {
                        if fading {
                            next.pair_alpha()
                        } else {
                            next.alpha(column)
                        }
                    },
                );
            }
            return;
        }

        let columns = self
            .timing
            .rows
            .saturating_add(1)
            .min((self.sprite.width() as f32 / 42.).ceil() as i32);
        let right = (screen_w + columns as f32 * 42. * scale) * 0.5;
        let top = (screen_h - self.sprite.height() as f32 * scale) * 0.5;
        Self::draw_columns(
            &self.sprite,
            ui,
            [right, top, scale],
            columns.min(self.timing.column.saturating_add(1)),
            |column| self.timing.alpha(column),
        );
    }

    fn draw_columns(
        sprite: &ComRc<ISprite>,
        ui: &ComRc<IUiHost>,
        [right, top, scale]: [f32; 3],
        columns: i32,
        alpha: impl Fn(i32) -> f32,
    ) {
        let (width, height) = (sprite.width(), sprite.height());
        if width <= 0 || height <= 0 {
            return;
        }
        let bottom = top + height as f32 * scale;
        for column in 0..columns.min((width as f32 / 42.).ceil() as i32) {
            let alpha = alpha(column);
            if alpha <= 0. {
                continue;
            }
            let u1 = 1. - column as f32 * 42. / width as f32;
            let u0 = (u1 - 42. / width as f32).max(0.);
            let u0 = sprite.u0() + (sprite.u1() - sprite.u0()) * u0;
            let u1 = sprite.u0() + (sprite.u1() - sprite.u0()) * u1;
            let x1 = right - column as f32 * 42. * scale;
            let x0 = x1 - 42. * scale;
            ui.image_rect_tinted(
                sprite.com_id(),
                x0,
                top,
                x1,
                bottom,
                u0,
                sprite.v0(),
                u1,
                sprite.v1(),
                1.,
                1.,
                1.,
                alpha,
            );
        }
    }
}

impl CaptionTiming {
    fn advance_pair(&mut self, next: &mut Self, delta: f32) -> bool {
        let track = if self.column <= self.rows { self } else { next };
        track.elapsed += delta.max(0.);
        if track.column <= track.rows {
            if track.elapsed > 2. {
                track.column += 1;
                track.elapsed = 0.;
            }
            true
        } else {
            track.pair_alpha() > 0.
        }
    }

    fn pair_alpha(&self) -> f32 {
        (1. - (self.elapsed - 3.).max(0.) / 3.).clamp(0., 1.)
    }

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
    fn pal3a_opcode_183_reveals_both_captions_then_fades_together() {
        let mut first = CaptionTiming {
            rows: 13,
            column: 0,
            elapsed: 0.,
        };
        let mut second = CaptionTiming {
            rows: 14,
            column: 0,
            elapsed: 0.,
        };
        assert!(first.advance_pair(&mut second, 2.));
        assert_eq!(first.column, 0);
        assert_eq!(first.alpha(0), 1.);
        for _ in 0..14 {
            assert!(first.advance_pair(&mut second, 2.01));
        }
        assert_eq!(first.column, 14);
        assert_eq!(second.elapsed, 0.);
        assert!(first.advance_pair(&mut second, 1.));
        assert_eq!(first.alpha(13), 1.);
        assert_eq!(second.alpha(0), 0.5);
        for _ in 0..15 {
            assert!(first.advance_pair(&mut second, 2.01));
        }
        assert_eq!(second.column, 15);
        assert!(first.advance_pair(&mut second, 3.));
        assert_eq!(second.pair_alpha(), 1.);
        assert!(first.advance_pair(&mut second, 1.5));
        assert_eq!(second.pair_alpha(), 0.5);
        assert!(!first.advance_pair(&mut second, 1.5));
    }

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
