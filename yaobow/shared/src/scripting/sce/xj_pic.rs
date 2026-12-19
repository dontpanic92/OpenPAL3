use crosscom::ComRc;
use radiance::comdef::IUiHost;
use radiance_scripting::comdef::services::ISprite;

pub(super) struct XjPicState {
    sprite: Option<ComRc<ISprite>>,
    elapsed: f32,
}

impl XjPicState {
    pub(super) fn new(sprite: Option<ComRc<ISprite>>) -> Self {
        Self {
            sprite,
            elapsed: 0.,
        }
    }

    pub(super) fn advance(&mut self, delta: f32, fast_forward: bool) -> bool {
        if fast_forward {
            return false;
        }
        self.elapsed = (self.elapsed + delta.max(0.)).min(4.);
        self.elapsed < 4.
    }

    fn alpha(elapsed: f32) -> f32 {
        ((elapsed * std::f32::consts::FRAC_PI_4).sin() * 160. / 255.).clamp(0., 1.)
    }

    pub(super) fn render(&self, ui: &ComRc<IUiHost>) {
        let Some(sprite) = &self.sprite else { return };
        let alpha = Self::alpha(self.elapsed);
        if alpha <= 0. {
            return;
        }
        ui.image_rect_tinted(
            sprite.com_id(),
            0.,
            0.,
            256.,
            256.,
            sprite.u0(),
            sprite.v0(),
            sprite.u1(),
            sprite.v1(),
            1.,
            1.,
            1.,
            alpha,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xj_picture_fades_over_four_seconds_even_without_a_sprite() {
        assert_eq!(XjPicState::alpha(0.), 0.);
        assert!((XjPicState::alpha(2.) - 160. / 255.).abs() < 1e-6);
        assert_eq!(XjPicState::alpha(4.), 0.);
        let mut state = XjPicState::new(None);
        assert!(state.advance(2., false));
        assert!(state.advance(1.99, false));
        assert!(!state.advance(0.01, false));
        assert!(!state.advance(0., true));
    }
}
