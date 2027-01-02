use std::{
    collections::{HashMap, hash_map::Entry},
    rc::{Rc, Weak},
};

use anyhow::Context;
use radiance::{radiance::UiManager, rendering::Sprite, ui::UiDrawLayer};

use crate::loaders::cegui::{layout, ui_layout_handle::ImagesetIndex};

use super::{
    asset_loader::AssetLoader,
    native_dialog::{Canvas, image_uvs},
};

const GLYPHS: usize = 28;
const GLYPHS_PER_LINE: usize = 7;
const REVEAL_STEP: f32 = 0.618;
const LINE_HOLD: f32 = 1.5;
const FADE_RATE: f32 = 0.3;

#[derive(Default)]
struct Playback {
    cursor: usize,
    elapsed: f32,
    hold: Option<f32>,
    alpha: [f32; GLYPHS],
}

impl Playback {
    fn advance(&mut self, delta: f32) -> bool {
        if !delta.is_finite() || delta <= 0. {
            return true;
        }
        if self.hold.is_none() {
            if self.cursor == GLYPHS {
                self.elapsed += delta * FADE_RATE;
                if self.elapsed >= 1. {
                    return false;
                }
                self.alpha.fill(1. - self.elapsed);
            } else {
                self.elapsed += delta;
                for alpha in &mut self.alpha[..self.cursor] {
                    *alpha = (*alpha + delta).min(1.);
                }
                self.alpha[self.cursor] = self.elapsed.min(1.);
                let end_of_line = (self.cursor + 1).is_multiple_of(GLYPHS_PER_LINE);
                let threshold = if end_of_line { 1. } else { REVEAL_STEP };
                if self.elapsed >= threshold {
                    self.cursor += 1;
                    self.elapsed = 0.;
                    if end_of_line {
                        self.hold = Some(LINE_HOLD);
                    }
                }
            }
        }
        // The UI timer runs after the window update and counts the scheduling frame.
        if let Some(remaining) = self.hold {
            self.hold = (remaining >= delta).then_some(remaining - delta);
        }
        true
    }
}

struct Glyph {
    rect: [f32; 4],
    uv: [[f32; 2]; 2],
    atlas: Rc<Sprite>,
}

pub(super) struct PoetryWindow {
    glyphs: Vec<Glyph>,
    playback: Playback,
    lifetime: Rc<()>,
}

impl PoetryWindow {
    pub(super) fn load(loader: &AssetLoader, id: i32) -> anyhow::Result<Self> {
        let path = format!("/gamedata/ui/layouts/PoetryWindow{id}.xml");
        let layout = layout::load_layout(loader.vfs(), &path)?;
        let mut rects: Vec<[f32; 4]> = Vec::new();
        for node in &layout.windows {
            let [px, py, pw, ph] = node
                .parent
                .map_or([0., 0., 800., 600.], |i| rects[i as usize]);
            let (x, y, w, h) = node.area.resolve(pw, ph);
            rects.push([px + x, py + y, w, h]);
        }

        let mut index = ImagesetIndex::new("/gamedata/ui/imagesets".into());
        let mut atlases = HashMap::new();
        let mut glyphs = Vec::with_capacity(GLYPHS);
        for number in 1..=GLYPHS {
            let name = format!("No{number:02}");
            let (index_in_layout, image) = layout
                .windows
                .iter()
                .enumerate()
                .find(|(_, node)| node.name == name)
                .and_then(|(i, node)| Some((i, node.image.as_ref()?)))
                .with_context(|| format!("missing image for {path}/{name}"))?;
            let (atlas, sprite) = match atlases.entry(&image.set) {
                Entry::Occupied(entry) => entry.into_mut(),
                Entry::Vacant(entry) => {
                    let (atlas, png) = index.load(loader.vfs(), &image.set)?;
                    let sprite = Sprite::load_from_image(
                        image::load_from_memory(&png)?.to_rgba8(),
                        loader.component_factory().as_ref(),
                    );
                    entry.insert((atlas, Rc::new(sprite)))
                }
            };
            let cell = atlas.get(&image.image).with_context(|| {
                format!("missing {}:{} for {path}/{name}", image.set, image.image)
            })?;
            glyphs.push(Glyph {
                rect: rects[index_in_layout],
                uv: image_uvs(
                    [cell.x, cell.y, cell.width, cell.height],
                    [sprite.width(), sprite.height()],
                    false,
                ),
                atlas: sprite.clone(),
            });
        }
        Ok(Self {
            glyphs,
            playback: Playback::default(),
            lifetime: Rc::new(()),
        })
    }

    pub(super) fn token(&self) -> Weak<()> {
        Rc::downgrade(&self.lifetime)
    }

    pub(super) fn advance(&mut self, delta: f32) -> bool {
        self.playback.advance(delta)
    }

    pub(super) fn draw(&self, manager: &UiManager) {
        let canvas = Canvas::new(manager.frame_input().viewport.size);
        for (glyph, alpha) in self.glyphs.iter().zip(self.playback.alpha) {
            if alpha > 0. {
                let [x, y, w, h] = glyph.rect;
                let min = canvas.point(x, y);
                let max = canvas.point(x + w, y + h);
                manager.draw_sprite_on_layer(
                    UiDrawLayer::Foreground,
                    &glyph.atlas,
                    min,
                    [max[0] - min[0], max[1] - min[1]],
                    glyph.uv[0],
                    glyph.uv[1],
                    [1., 1., 1., alpha],
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn poetry_reveals_one_glyph_per_pulse_and_fades_after_the_fourth_hold() {
        let mut p = Playback::default();
        p.advance(0.5);
        assert_eq!((p.cursor, p.alpha[0]), (0, 0.5));
        p.advance(REVEAL_STEP - 0.5);
        assert_eq!((p.cursor, p.alpha[0]), (1, REVEAL_STEP));
        p.advance(4.);
        assert_eq!(p.cursor, 2);
        assert_eq!(&p.alpha[..3], &[1., 1., 0.]);

        for next in 3..=GLYPHS {
            p.advance(REVEAL_STEP);
            if next % GLYPHS_PER_LINE == 0 {
                assert_eq!(p.cursor, next - 1);
                let completion_delta = 1. - REVEAL_STEP;
                p.advance(completion_delta);
                assert_eq!(p.hold, Some(LINE_HOLD - completion_delta));
                p.advance(LINE_HOLD - completion_delta);
                assert_eq!(p.hold, Some(0.));
                p.advance(0.125);
                assert_eq!(p.hold, None);
                assert_eq!(p.elapsed, 0.);
                assert_eq!(p.alpha[next - 1], 1.);
            }
            assert_eq!(p.cursor, next);
        }
        assert!(p.advance(1.));
        assert!(p.alpha.iter().all(|&a| a == 0.7));
        assert!(!p.advance(3.));
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn stock_poetry_layouts_resolve_all_glyphs_in_native_number_order() {
        use super::super::{object_blend::tests::eft_fixture_loader, session::Pal4Session};

        let root = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap());
        let vfs = mini_fs::MiniFs::new(false).mount(
            "/gamedata/ui",
            packfs::cpk::CpkFs::new(root.join("gamedata/ui.cpk")).unwrap(),
        );
        let loader = eft_fixture_loader(vfs);
        let mut session = Pal4Session::new();
        let mut token: Weak<()> = Weak::new();
        for (id, x, w, h) in [(0, 635., 40., 40.), (1, 245., 42., 44.)] {
            let window = PoetryWindow::load(&loader, id).unwrap();
            assert_eq!(window.glyphs.len(), GLYPHS);
            assert_eq!(window.glyphs[0].rect, [x, 70., w, h]);
            assert_eq!(window.glyphs[6].rect, [x, 310., w, h]);
            assert!(window.glyphs[7].rect[0] < x);
            let next = window.token();
            session.replace_poetry(Some(window));
            assert_eq!(token.strong_count(), 0);
            assert_eq!(next.strong_count(), 1);
            token = next;
        }
        assert!(PoetryWindow::load(&loader, -1).is_err());
        for _ in 0..GLYPHS {
            session.advance_poetry(2.);
        }
        assert!(session.poetry().is_some());
        session.advance_poetry(4.);
        assert_eq!(token.strong_count(), 0);
        assert!(session.poetry().is_none());
    }
}
