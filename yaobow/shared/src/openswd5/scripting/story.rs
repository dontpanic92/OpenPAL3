use radiance::{rendering::Sprite, ui::ImmediateUi, utils::interp_value::InterpValue};

use super::{SWD5Context, ui::calc_43_box};
use crate::openswd5::asset_loader::AssetLoader;

const STORY_WIDTH: f32 = 1024.;

#[derive(Default)]
pub(super) struct StoryPresentation {
    backdrop: Option<Sprite>,
    pending_backdrop: Option<BackdropTransition>,
    backdrop_transition: Option<BackdropTransition>,
    pictures: Vec<StoryPicture>,
}

struct BackdropTransition {
    next: Option<Sprite>,
    effect: BackdropEffect,
    keep_pictures: bool,
}

enum BackdropEffect {
    Crossfade(InterpValue<f32>),
    ThroughMask { mask: Sprite, fade: MaskFade },
}

struct MaskFade {
    alpha: f32,
    step: f32,
    revealing: bool,
}

enum FadeEvent {
    Continue,
    Swap,
    Finish,
}

impl MaskFade {
    fn advance(&mut self) -> FadeEvent {
        if self.revealing {
            self.alpha = (self.alpha - self.step).max(0.);
            if self.alpha == 0. {
                return FadeEvent::Finish;
            }
        } else {
            self.alpha = (self.alpha + self.step).min(255.);
            if self.alpha == 255. {
                self.revealing = true;
                return FadeEvent::Swap;
            }
        }
        FadeEvent::Continue
    }
}

struct StoryPicture {
    id: i32,
    sprite: Sprite,
    position: [f32; 2],
    alpha: f32,
    pending: Option<InterpValue<f32>>,
    fade: Option<InterpValue<f32>>,
}

impl StoryPresentation {
    pub(super) fn active(&self) -> bool {
        self.backdrop.is_some()
    }

    fn picture(&mut self, loader: &AssetLoader, id: i32) -> Option<&mut StoryPicture> {
        if let Some(index) = self.pictures.iter().position(|picture| picture.id == id) {
            return self.pictures.get_mut(index);
        }
        let sprite = load_picture(loader, id)?;
        self.pictures.push(StoryPicture {
            id,
            sprite,
            position: [0., 0.],
            alpha: 1.,
            pending: None,
            fade: None,
        });
        self.pictures.last_mut()
    }

    pub(super) fn update(&mut self, delta_sec: f32) {
        if let Some(transition) = &mut self.backdrop_transition {
            match &mut transition.effect {
                BackdropEffect::ThroughMask { fade, .. } => match fade.advance() {
                    FadeEvent::Continue => (),
                    FadeEvent::Swap => {
                        self.backdrop = transition.next.take();
                        if !transition.keep_pictures {
                            self.pictures.clear();
                        }
                    }
                    FadeEvent::Finish => self.backdrop_transition = None,
                },
                BackdropEffect::Crossfade(fade) => {
                    fade.update(delta_sec);
                    if fade.elapsed >= fade.duration_sec {
                        self.backdrop = transition.next.take();
                        self.backdrop_transition = None;
                    }
                }
            }
        }
        for picture in &mut self.pictures {
            if let Some(fade) = &mut picture.fade {
                fade.update(delta_sec);
                picture.alpha = fade.value();
                if fade.elapsed >= fade.duration_sec {
                    picture.fade = None;
                }
            }
        }
    }

    pub(super) fn paint(&self, imm: &ImmediateUi<'_>) {
        let Some(backdrop) = &self.backdrop else {
            return;
        };
        let display = imm.display_size();
        let (origin, size) = calc_43_box(display);
        let end = [origin[0] + size[0], origin[1] + size[1]];
        let scale = size[0] / STORY_WIDTH;
        imm.draw_rect_filled([0., 0.], display, [0., 0., 0., 1.]);
        imm.with_clip_rect(origin, end, false, || {
            paint_picture(imm, backdrop, origin, end, 1.);
            if let Some(BackdropTransition {
                next: Some(next),
                effect: BackdropEffect::Crossfade(fade),
                ..
            }) = &self.backdrop_transition
            {
                paint_picture(imm, next, origin, end, fade.value());
            }
            for picture in &self.pictures {
                let min = [
                    origin[0] + picture.position[0] * scale,
                    origin[1] + picture.position[1] * scale,
                ];
                let max = [
                    min[0] + picture.sprite.width() as f32 * scale,
                    min[1] + picture.sprite.height() as f32 * scale,
                ];
                paint_picture(imm, &picture.sprite, min, max, picture.alpha);
            }
            if let Some(BackdropTransition {
                effect: BackdropEffect::ThroughMask { mask, fade },
                ..
            }) = &self.backdrop_transition
            {
                paint_picture(imm, mask, origin, end, fade.alpha.trunc() / 255.);
            }
        });
    }
}

fn paint_picture(imm: &ImmediateUi<'_>, sprite: &Sprite, min: [f32; 2], max: [f32; 2], alpha: f32) {
    if alpha > 0. {
        imm.draw_sprite(
            sprite,
            min,
            [max[0] - min[0], max[1] - min[1]],
            [0., 0.],
            [1., 1.],
            [1., 1., 1., alpha],
        );
    }
}

fn load_picture(loader: &AssetLoader, id: i32) -> Option<Sprite> {
    match loader.load_story_pic(id) {
        Ok(sprite) => Some(sprite),
        Err(error) => {
            log::error!("Failed to load SWDCF story picture {id}: {error:#}");
            None
        }
    }
}

impl SWD5Context {
    pub(super) fn setpicbg(&mut self, id: f64) {
        self.story_presentation = StoryPresentation {
            backdrop: load_picture(&self.asset_loader, id as i32),
            ..Default::default()
        };
    }

    pub(super) fn closeplaystory(&mut self) {
        self.story_presentation = StoryPresentation::default();
    }

    pub(super) fn set2dpos(&mut self, id: f64, x: f64, y: f64) {
        if let Some(picture) = self
            .story_presentation
            .picture(&self.asset_loader, id as i32)
        {
            picture.position = [x as f32, y as f32];
        }
    }

    pub(super) fn set2dalpha(&mut self, id: f64, alpha: f64) {
        if let Some(picture) = self
            .story_presentation
            .picture(&self.asset_loader, id as i32)
        {
            picture.alpha = alpha.clamp(0., 255.) as f32 / 255.;
            picture.fade = None;
            picture.pending = None;
        }
    }

    pub(super) fn setalph_pic(&mut self, id: f64, from: f64, to: f64, step: f64, ticks: f64) {
        if let Some(picture) = self
            .story_presentation
            .picture(&self.asset_loader, id as i32)
        {
            let from = from.clamp(0., 255.);
            let to = to.clamp(0., 255.);
            let seconds = ((to - from).abs() / step.max(1.)).ceil() * ticks.max(0.) / 60.;
            picture.pending = Some(InterpValue::new(
                from as f32 / 255.,
                to as f32 / 255.,
                seconds as f32,
            ));
        }
    }

    pub(super) fn play_pic(&mut self, id: f64) {
        if let Some(picture) = self
            .story_presentation
            .picture(&self.asset_loader, id as i32)
            && let Some(fade) = picture.pending.take()
        {
            picture.alpha = fade.value();
            picture.fade = Some(fade);
        }
    }

    pub(super) fn isplayend(&mut self, id: f64) -> i32 {
        (!self
            .story_presentation
            .pictures
            .iter()
            .any(|picture| picture.id == id as i32 && picture.fade.is_some())) as i32
    }

    pub(super) fn setchbg(&mut self, id: f64, kind: f64, step: f64, keep_pictures: f64) {
        self.story_presentation.pending_backdrop = None;
        let Some(next) = load_picture(&self.asset_loader, id as i32) else {
            return;
        };
        let mask_id = match kind as i32 {
            3 => Some(9995),
            4 => Some(9996),
            _ => None,
        };
        let effect = if let Some(mask_id) = mask_id {
            if !step.is_finite() || step <= 0. {
                log::warn!("Invalid SWDCF backdrop alpha step {step}");
                return;
            }
            let Some(mask) = load_picture(&self.asset_loader, mask_id) else {
                return;
            };
            BackdropEffect::ThroughMask {
                mask,
                fade: MaskFade {
                    alpha: 0.,
                    step: step as f32,
                    revealing: false,
                },
            }
        } else {
            // Other retail effects are not used by the opening.
            BackdropEffect::Crossfade(InterpValue::new(0., 1., step.max(0.) as f32 * 0.1))
        };
        self.story_presentation.pending_backdrop = Some(BackdropTransition {
            next: Some(next),
            effect,
            keep_pictures: keep_pictures != 0.,
        });
    }

    pub(super) fn playchbg(&mut self) {
        let story = &mut self.story_presentation;
        if let Some(mut transition) = story.pending_backdrop.take() {
            if story.backdrop.is_some() {
                story.backdrop_transition = Some(transition);
            } else {
                story.backdrop = transition.next.take();
            }
        }
    }

    pub(super) fn ischbgend(&mut self) -> i32 {
        self.story_presentation.backdrop_transition.is_none() as i32
    }
}

#[cfg(test)]
mod tests {
    use super::{FadeEvent, MaskFade};

    #[test]
    fn backdrop_mask_swaps_only_at_full_opacity_and_reveals_before_finishing() {
        let mut fade = MaskFade {
            alpha: 0.,
            step: 7.,
            revealing: false,
        };
        for _ in 0..36 {
            assert!(matches!(fade.advance(), FadeEvent::Continue));
        }
        assert_eq!(fade.alpha, 252.);
        assert!(matches!(fade.advance(), FadeEvent::Swap));
        assert_eq!(fade.alpha, 255.);
        for _ in 0..36 {
            assert!(matches!(fade.advance(), FadeEvent::Continue));
        }
        assert_eq!(fade.alpha, 3.);
        assert!(matches!(fade.advance(), FadeEvent::Finish));
    }
}
