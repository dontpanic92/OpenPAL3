use imgui::DrawListMut;
use radiance::{rendering::Sprite, utils::interp_value::InterpValue};

use super::{SWD5Context, ui::calc_43_box};
use crate::openswd5::asset_loader::AssetLoader;

const STORY_WIDTH: f32 = 1024.;

#[derive(Default)]
pub(super) struct StoryPresentation {
    backdrop: Option<Sprite>,
    next_backdrop: Option<Sprite>,
    backdrop_duration: f32,
    backdrop_fade: Option<InterpValue<f32>>,
    pictures: Vec<StoryPicture>,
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
        if let Some(fade) = &mut self.backdrop_fade {
            fade.update(delta_sec);
            if fade.elapsed >= fade.duration_sec {
                self.backdrop = self.next_backdrop.take();
                self.backdrop_fade = None;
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

    pub(super) fn paint(&self, ui: &imgui::Ui) {
        let Some(backdrop) = &self.backdrop else {
            return;
        };
        let (origin, size) = calc_43_box(ui);
        let end = [origin[0] + size[0], origin[1] + size[1]];
        let scale = size[0] / STORY_WIDTH;
        let display = ui.io().display_size;
        let padding = ui.push_style_var(imgui::StyleVar::WindowPadding([0., 0.]));
        ui.window("swdcf_story")
            .position([0., 0.], imgui::Condition::Always)
            .size(display, imgui::Condition::Always)
            .no_decoration()
            .no_inputs()
            .draw_background(false)
            .bring_to_front_on_focus(false)
            .build(|| {
                let draw = ui.get_window_draw_list();
                draw.add_rect([0., 0.], display, [0., 0., 0., 1.])
                    .filled(true)
                    .build();
                draw.with_clip_rect(origin, end, || {
                    paint_picture(&draw, backdrop, origin, end, 1.);
                    if let (Some(next), Some(fade)) = (&self.next_backdrop, &self.backdrop_fade) {
                        paint_picture(&draw, next, origin, end, fade.value());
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
                        paint_picture(&draw, &picture.sprite, min, max, picture.alpha);
                    }
                });
            });
        padding.pop();
    }
}

fn paint_picture(
    draw: &DrawListMut<'_>,
    sprite: &Sprite,
    min: [f32; 2],
    max: [f32; 2],
    alpha: f32,
) {
    if alpha > 0. {
        draw.add_image(sprite.imgui_texture_id(), min, max)
            .col([1., 1., 1., alpha])
            .build();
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

    pub(super) fn setchbg(&mut self, id: f64, _kind: f64, time: f64, _direction: f64) {
        // Use a crossfade until the retail transition styles are implemented.
        self.story_presentation.next_backdrop = load_picture(&self.asset_loader, id as i32);
        self.story_presentation.backdrop_duration = time.max(0.) as f32 * 0.1;
    }

    pub(super) fn playchbg(&mut self) {
        let story = &mut self.story_presentation;
        if story.next_backdrop.is_some() {
            if story.backdrop.is_some() {
                story.backdrop_fade = Some(InterpValue::new(0., 1., story.backdrop_duration));
            } else {
                story.backdrop = story.next_backdrop.take();
            }
        }
    }

    pub(super) fn ischbgend(&mut self) -> i32 {
        self.story_presentation.backdrop_fade.is_none() as i32
    }
}
