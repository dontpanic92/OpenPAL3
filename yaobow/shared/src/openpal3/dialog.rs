use std::cell::{Cell, RefCell};

use crosscom::{ComRc, IActionImpl};
use radiance::comdef::IUiHost;
use radiance_scripting::comdef::services::{ISprite, ISpriteService};

use super::comdef::{IPal3DialogRenderer, IPal3DialogRendererImpl};

pub struct Pal3DialogRenderer {
    sprites: ComRc<ISpriteService>,
    chrome: [Option<ComRc<ISprite>>; 9],
    decoration: Option<ComRc<ISprite>>,
    indicators: [Option<ComRc<ISprite>>; 2],
    avatar: RefCell<Option<ComRc<ISprite>>>,
    avatar_side: Cell<i32>,
    curtain: Cell<f32>,
    // Preserve p7's accumulation precision at the 0.5/1.0 blink boundaries.
    indicator_time: Cell<f64>,
    page: Cell<usize>,
    has_more: Cell<bool>,
}

ComObject_Pal3DialogRenderer!(super::Pal3DialogRenderer);

impl Pal3DialogRenderer {
    pub fn create(sprites: ComRc<ISpriteService>) -> ComRc<IPal3DialogRenderer> {
        let chrome = std::array::from_fn(|index| {
            sprites.load_sprite(&format!("/basedata/basedata/ui/flex/dlg{index}.tga"))
        });
        let decoration = sprites.load_sprite("/basedata/basedata/ui/scene/timeclose.tga");
        let indicators = std::array::from_fn(|index| {
            sprites.load_sprite(&format!("/basedata/basedata/ui/scene/page{index}.tga"))
        });
        ComRc::from_object(Self {
            sprites,
            chrome,
            decoration,
            indicators,
            avatar: RefCell::new(None),
            avatar_side: Cell::new(0),
            curtain: Cell::new(0.),
            indicator_time: Cell::new(0.),
            page: Cell::new(0),
            has_more: Cell::new(false),
        })
    }

    fn paint_dialog(&self, ui: &ComRc<IUiHost>, canvas: DialogCanvas, text: &str) {
        let [tl, bl, br, tr, left, bottom, right, top, center] = &self.chrome;
        let width =
            |sprite: &Option<ComRc<ISprite>>| sprite.as_ref().map_or(0., |s| f64::from(s.width()));
        let height =
            |sprite: &Option<ComRc<ISprite>>| sprite.as_ref().map_or(0., |s| f64::from(s.height()));
        let tl_x = width(tl);
        let tl_y = 458. + height(tl);
        let bl_x = width(bl);
        let bl_y = 594. - height(bl);
        let br_x = 800. - width(br);
        let br_y = 594. - height(br);
        let tr_x = 800. - width(tr);
        let tr_y = 458. + height(tr);
        for (sprite, rect) in [
            (tl, [0., 458., tl_x, tl_y]),
            (bl, [0., bl_y, bl_x, 594.]),
            (br, [br_x, br_y, 800., 594.]),
            (tr, [tr_x, 458., 800., tr_y]),
            (left, [0., tl_y, width(left), bl_y]),
            (bottom, [bl_x, 594. - height(bottom), br_x, 594.]),
            (right, [800. - width(right), tr_y, 800., br_y]),
            (top, [tl_x, 458., tr_x, 458. + height(top)]),
            (center, [tl_x, tl_y, br_x, br_y]),
            (&self.decoration, [333., 580., 467., 600.]),
        ] {
            canvas.sprite(ui, sprite.as_ref(), rect, false);
        }

        let avatar = self.avatar.borrow().clone();
        let at_right = self.avatar_side.get() == 1;
        if let Some(sprite) = &avatar {
            if sprite.width() > 0 && sprite.height() > 0 {
                let x = if at_right { 544. } else { 0. };
                canvas.sprite(ui, Some(sprite), [x, 88., x + 256., 600.], !at_right);
            }
        }
        let indicator = if self.indicator_time.get() > 0.5 {
            0
        } else {
            1
        };
        let x = if avatar.is_some() && at_right {
            18.
        } else {
            760.
        };
        canvas.sprite(
            ui,
            self.indicators[indicator].as_ref(),
            [x, 552., x + 32., 584.],
            false,
        );
        let (text_x, text_width) = if avatar.is_none() {
            (36., 720.)
        } else if at_right {
            (54., 480.)
        } else {
            (276., 480.)
        };
        self.paint_text(ui, canvas, text, text_x, text_width);
    }

    fn paint_text(
        &self,
        ui: &ComRc<IUiHost>,
        canvas: DialogCanvas,
        text: &str,
        text_x: f64,
        text_width: f64,
    ) {
        let scale = 120. * canvas.scale / 120.;
        let mut font_size = 20. * scale;
        let line_gap = 2. * scale;
        let mut x = 0.;
        let mut y = 0.;
        let mut page = 0;
        let mut blue = 1.;
        let mut chars = text.chars().peekable();
        self.has_more.set(false);
        while let Some(c) = chars.next() {
            if c == '\n' {
                y += font_size + line_gap;
                x = 0.;
                continue;
            }
            if c == '\\' {
                match chars.peek().copied() {
                    Some(next @ ('i' | 'r')) => {
                        blue = if next == 'i' { 0. } else { 1. };
                        chars.next();
                        continue;
                    }
                    Some(next @ ('b' | 's' | 'n')) => {
                        if next == 'b' {
                            font_size = 24. * scale;
                        }
                        y += font_size + line_gap;
                        x = 0.;
                        if next == 's' {
                            font_size = 20. * scale;
                        }
                        chars.next();
                        continue;
                    }
                    _ => {}
                }
            }
            let advance = if c.is_ascii() {
                font_size * 0.5
            } else {
                font_size
            };
            if x > 0. && x + advance > text_width * canvas.scale + 0.01 {
                y += font_size + line_gap;
                x = 0.;
            }
            if y + font_size > 120. * canvas.scale + 0.01 {
                page += 1;
                y = 0.;
                x = 0.;
            }
            if page > self.page.get() {
                self.has_more.set(true);
                break;
            }
            if page == self.page.get() {
                ui.text_at_size(
                    (canvas.x + text_x * canvas.scale + x) as f32,
                    (canvas.y + 474. * canvas.scale + y) as f32,
                    font_size as f32,
                    1.,
                    1.,
                    blue,
                    1.,
                    c.encode_utf8(&mut [0; 4]),
                );
            }
            x += advance;
        }
    }
}

impl IPal3DialogRendererImpl for Pal3DialogRenderer {
    fn render_dialog(&self, ui: ComRc<IUiHost>, text: &str, dt: f32) {
        let width = f64::from(ui.display_size_x());
        let height = f64::from(ui.display_size_y());
        if width <= 0. || height <= 0. {
            return;
        }
        let elapsed = self.indicator_time.get() + f64::from(dt);
        self.indicator_time
            .set(if elapsed > 1. { 0. } else { elapsed });
        let scale = (width / 800.).min(height / 600.);
        let canvas = DialogCanvas {
            x: (width - 800. * scale) * 0.5,
            y: (height - 600. * scale) * 0.5,
            scale: 800. * scale / 800.,
        };
        ui.clip_rect(
            canvas.x as f32,
            canvas.y as f32,
            (canvas.x + 800. * scale) as f32,
            (canvas.y + 600. * scale) as f32,
            ComRc::from_object(Pal3DialogFrame {
                renderer: ComRc::from_self(self),
                ui: ui.clone(),
                canvas,
                text: text.to_owned(),
            }),
        );
        if !ui.mouse_down(0) {
            ui.set_press_latch(-1);
        }
    }

    fn render_curtain(&self, ui: ComRc<IUiHost>) {
        let curtain = self.curtain.get();
        if curtain == 0. {
            return;
        }
        let width = ui.display_size_x() as f32;
        let height = ui.display_size_y() as f32;
        if width <= 0. || height <= 0. {
            return;
        }
        let shade = if curtain < 0. { 1. } else { 0. };
        ui.fill_rect(0., 0., width, height, shade, shade, shade, curtain.abs());
        if !ui.mouse_down(0) {
            ui.set_press_latch(-1);
        }
    }

    fn set_avatar(&self, role: &str, face: &str, side: i32) {
        let avatar = self
            .sprites
            .load_sprite(&format!("/basedata/basedata/ROLE/{role}/{face}.tga"));
        *self.avatar.borrow_mut() = avatar;
        self.avatar_side.set(side);
    }

    fn clear_avatar(&self) {
        *self.avatar.borrow_mut() = None;
        self.page.set(0);
        self.has_more.set(false);
    }

    fn advance_page(&self) -> bool {
        if !self.has_more.replace(false) {
            return false;
        }
        self.page.set(self.page.get() + 1);
        true
    }

    fn set_curtain(&self, value: f32) {
        self.curtain.set(value);
    }
}

#[derive(Clone, Copy)]
struct DialogCanvas {
    // Match the scripted layout arithmetic before narrowing at the UI boundary.
    x: f64,
    y: f64,
    scale: f64,
}

impl DialogCanvas {
    fn sprite(
        self,
        ui: &ComRc<IUiHost>,
        sprite: Option<&ComRc<ISprite>>,
        [x0, y0, x1, y1]: [f64; 4],
        mirrored: bool,
    ) {
        let Some(sprite) = sprite else { return };
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        let (u0, u1) = if mirrored {
            (sprite.u1(), sprite.u0())
        } else {
            (sprite.u0(), sprite.u1())
        };
        let x = self.x + x0 * self.scale;
        let y = self.y + y0 * self.scale;
        ui.image_rect(
            sprite.com_id(),
            x as f32,
            y as f32,
            (x + (x1 - x0) * self.scale) as f32,
            (y + (y1 - y0) * self.scale) as f32,
            u0,
            sprite.v0(),
            u1,
            sprite.v1(),
        );
    }
}

struct Pal3DialogFrame {
    renderer: ComRc<IPal3DialogRenderer>,
    ui: ComRc<IUiHost>,
    canvas: DialogCanvas,
    text: String,
}

ComObject_Pal3DialogFrame!(super::Pal3DialogFrame);

impl IActionImpl for Pal3DialogFrame {
    fn invoke(&self) {
        self.renderer
            .inner::<Pal3DialogRenderer>()
            .paint_dialog(&self.ui, self.canvas, &self.text);
    }
}
