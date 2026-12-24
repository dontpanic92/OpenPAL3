use std::cell::{Cell, RefCell};
use std::rc::Rc;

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
    pal3a: bool,
    choice_chrome: [Option<ComRc<ISprite>>; 9],
    highlight: Option<ComRc<ISprite>>,
    selection: RefCell<Selection>,
    timed: RefCell<TimedDialog>,
    opening: Cell<DialogOpening>,
    timer_background: Option<ComRc<ISprite>>,
    timer_fill: Option<ComRc<ISprite>>,
    pal3a_background: Option<ComRc<ISprite>>,
}

struct Selection {
    lines: Rc<Vec<String>>,
    selected: i32,
    pointer: Option<(f32, f32)>,
    first_frame: bool,
    was_down: bool,
    click_cycle: u8,
    released_at: i32,
}

impl Default for Selection {
    fn default() -> Self {
        Self {
            lines: Rc::default(),
            selected: -1,
            pointer: None,
            first_frame: true,
            was_down: false,
            click_cycle: 0,
            released_at: 0,
        }
    }
}

#[derive(Clone, Copy)]
struct TimedDialog {
    active: bool,
    elapsed: f32,
    result: i32,
}

impl Default for TimedDialog {
    fn default() -> Self {
        Self {
            active: false,
            elapsed: 0.,
            result: -1,
        }
    }
}

#[derive(Clone, Copy)]
struct DialogOpening {
    elapsed: f32,
    y: f32,
    ready: bool,
    was_ready: bool,
}

impl Default for DialogOpening {
    fn default() -> Self {
        Self {
            elapsed: 0.,
            y: 600.,
            ready: true,
            was_ready: true,
        }
    }
}

impl DialogOpening {
    fn rect(self, pal3a: bool) -> [f64; 4] {
        if pal3a {
            let top = f64::from(self.y.trunc());
            return [0., top, 800., top + 128.];
        }
        if self.ready {
            return [0., 458., 800., 594.];
        }
        let phase = self.elapsed / 0.25 * std::f32::consts::PI;
        let weight = (1. - phase.cos()) * 0.5;
        std::array::from_fn(|index| {
            let start = [384., 510., 416., 542.][index];
            let end = [0., 458., 800., 594.][index];
            f64::from((start * (1. - weight) + end * weight).trunc())
        })
    }
}

ComObject_Pal3DialogRenderer!(super::Pal3DialogRenderer);

impl Pal3DialogRenderer {
    pub fn create(sprites: ComRc<ISpriteService>) -> ComRc<IPal3DialogRenderer> {
        Self::create_for_game(sprites, crate::GameType::PAL3)
    }

    pub fn create_for_game(
        sprites: ComRc<ISpriteService>,
        game: crate::GameType,
    ) -> ComRc<IPal3DialogRenderer> {
        let chrome = std::array::from_fn(|index| {
            sprites.load_sprite(&format!("/basedata/basedata/ui/flex/dlg{index}.tga"))
        });
        let decoration = sprites.load_sprite("/basedata/basedata/ui/scene/timeclose.tga");
        let indicators = std::array::from_fn(|index| {
            sprites.load_sprite(&format!("/basedata/basedata/ui/scene/page{index}.tga"))
        });
        let choice_chrome = std::array::from_fn(|index| {
            sprites.load_sprite(&format!("/basedata/basedata/ui/flex/note{index}.tga"))
        });
        let highlight = sprites.load_sprite("/basedata/basedata/ui/scene/SelPic.tga");
        let pal3a = game == crate::GameType::PAL3A;
        let timer_background = (!pal3a)
            .then(|| sprites.load_sprite("/basedata/basedata/ui/scene/timebk.tga"))
            .flatten();
        let timer_fill = (!pal3a)
            .then(|| sprites.load_sprite("/basedata/basedata/ui/scene/timep.tga"))
            .flatten();
        let pal3a_background = pal3a
            .then(|| sprites.load_sprite("/basedata/basedata/ui/flex/dlg.tga"))
            .flatten();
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
            pal3a,
            choice_chrome,
            highlight,
            selection: RefCell::new(Selection::default()),
            timed: RefCell::new(TimedDialog::default()),
            opening: Cell::new(DialogOpening::default()),
            timer_background,
            timer_fill,
            pal3a_background,
        })
    }

    fn paint_pal3a_background(&self, ui: &ComRc<IUiHost>, canvas: DialogCanvas, rect: [f64; 4]) {
        let Some(sprite) = self.pal3a_background.as_ref() else {
            return;
        };
        let quad = canvas.rect(rect);
        let w = (rect[2] - rect[0]).abs() as f32;
        let h = (rect[3] - rect[1]).abs() as f32;
        let u_frac = if sprite.width() > 0 && w < sprite.width() as f32 {
            w / sprite.width() as f32
        } else {
            1.
        };
        let v_frac = if sprite.height() > 0 && h < sprite.height() as f32 {
            h / sprite.height() as f32
        } else {
            1.
        };
        ui.image_rect(
            sprite.com_id(),
            quad[0],
            quad[1],
            quad[2],
            quad[3],
            sprite.u0(),
            sprite.v0(),
            sprite.u0() + (sprite.u1() - sprite.u0()) * u_frac,
            sprite.v0() + (sprite.v1() - sprite.v0()) * v_frac,
        );
    }

    fn paint_dialog(&self, ui: &ComRc<IUiHost>, canvas: DialogCanvas, text: &str) {
        let opening = self.opening.get();
        if !opening.ready {
            if self.pal3a {
                self.paint_pal3a_background(ui, canvas, opening.rect(true));
            } else {
                self.paint_panel(ui, canvas, &self.chrome, opening.rect(false));
            }
            return;
        }
        if self.pal3a {
            self.paint_pal3a_background(ui, canvas, [0., 472., 800., 600.]);
        } else {
            self.paint_panel(ui, canvas, &self.chrome, [0., 458., 800., 594.]);
        }
        let timed = *self.timed.borrow();
        if timed.active && !self.pal3a {
            canvas.sprite(
                ui,
                self.timer_background.as_ref(),
                [333., 568., 467., 600.],
                false,
            );
            if let Some(sprite) = &self.timer_fill {
                let fraction = (timed.elapsed / 4.).clamp(0., 1.);
                if fraction > 0. {
                    let fill = canvas.rect([337., 577., 337. + 126. * f64::from(fraction), 591.]);
                    ui.image_rect(
                        sprite.com_id(),
                        fill[0],
                        fill[1],
                        fill[2],
                        fill[3],
                        sprite.u0(),
                        sprite.v0(),
                        sprite.u0() + (sprite.u1() - sprite.u0()) * fraction,
                        sprite.v1(),
                    );
                }
            }
        } else if !self.pal3a {
            canvas.sprite(
                ui,
                self.decoration.as_ref(),
                [333., 580., 467., 600.],
                false,
            );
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
            if self.pal3a { 548. } else { 18. }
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
            if self.pal3a { (36., 508.) } else { (54., 480.) }
        } else if self.pal3a {
            (248., 508.)
        } else {
            (276., 480.)
        };
        self.paint_text(ui, canvas, text, text_x, text_width);
    }

    fn paint_panel(
        &self,
        ui: &ComRc<IUiHost>,
        canvas: DialogCanvas,
        chrome: &[Option<ComRc<ISprite>>; 9],
        [x0, y0, x1, y1]: [f64; 4],
    ) {
        let [tl, bl, br, tr, left, bottom, right, top, center] = chrome;
        let width = |sprite: &Option<ComRc<ISprite>>| {
            sprite
                .as_ref()
                .map_or(0., |s| f64::from(s.width()))
                .min(((x1 - x0) * 0.5).floor())
        };
        let height = |sprite: &Option<ComRc<ISprite>>| {
            sprite
                .as_ref()
                .map_or(0., |s| f64::from(s.height()))
                .min(((y1 - y0) * 0.5).floor())
        };
        let tl_x = x0 + width(tl);
        let tl_y = y0 + height(tl);
        let bl_x = x0 + width(bl);
        let bl_y = y1 - height(bl);
        let br_x = x1 - width(br);
        let br_y = y1 - height(br);
        let tr_x = x1 - width(tr);
        let tr_y = y0 + height(tr);
        for (sprite, rect) in [
            (tl, [x0, y0, tl_x, tl_y]),
            (bl, [x0, bl_y, bl_x, y1]),
            (br, [br_x, br_y, x1, y1]),
            (tr, [tr_x, y0, x1, tr_y]),
            (left, [x0, tl_y, x0 + width(left), bl_y]),
            (bottom, [bl_x, y1 - height(bottom), br_x, y1]),
            (right, [x1 - width(right), tr_y, x1, br_y]),
            (top, [tl_x, y0, tr_x, y0 + height(top)]),
            (center, [tl_x, tl_y, br_x, br_y]),
        ] {
            canvas.sprite(ui, sprite.as_ref(), rect, false);
        }
    }

    fn choice_rect(&self, lines: &[String]) -> [f64; 4] {
        let length = lines
            .iter()
            .map(|line| {
                let (bytes, _, had_errors) = encoding_rs::GBK.encode(line);
                if !had_errors {
                    return bytes.len();
                }
                line.chars()
                    .map(|ch| {
                        let mut buf = [0u8; 4];
                        let (b, _, err) = encoding_rs::GBK.encode(ch.encode_utf8(&mut buf));
                        if err { 1 } else { b.len() }
                    })
                    .sum()
            })
            .max()
            .unwrap_or(0);
        let width = (length as f64 + 6.) * 10.;
        let height = (lines.len() as f64 + 2.) * 20.;
        let x = ((800. - width) / 2.).trunc();
        let y = ((600. - height) / 2.).trunc();
        [x, y, x + width, y + height]
    }

    fn paint_selection(
        &self,
        ui: &ComRc<IUiHost>,
        canvas: DialogCanvas,
        lines: &[String],
        selected: i32,
    ) {
        let rect @ [x0, y0, x1, _] = self.choice_rect(lines);
        self.paint_panel(ui, canvas, &self.choice_chrome, rect);
        let text_y = y0 + if self.pal3a { 20. } else { 18. };
        for (index, line) in lines.iter().enumerate() {
            let y = text_y + index as f64 * 20.;
            if selected == index as i32 {
                let bounds = canvas.rect([x0 + 14., y, x1 - 28., y + 18.]);
                if let Some(sprite) = &self.highlight {
                    ui.image_rect_tinted(
                        sprite.com_id(),
                        bounds[0],
                        bounds[1],
                        bounds[2],
                        bounds[3],
                        sprite.u0(),
                        sprite.v0(),
                        sprite.u1(),
                        sprite.v1(),
                        168. / 255.,
                        168. / 255.,
                        168. / 255.,
                        200. / 255.,
                    );
                } else {
                    ui.fill_rect(
                        bounds[0],
                        bounds[1],
                        bounds[2],
                        bounds[3],
                        168. / 255.,
                        168. / 255.,
                        168. / 255.,
                        200. / 255.,
                    );
                }
            }
            let position = canvas.rect([x0 + 18., y, x0 + 18., y]);
            ui.text_at_size(
                position[0],
                position[1],
                (20. * canvas.scale) as f32,
                250. / 255.,
                250. / 255.,
                1.,
                1.,
                line,
            );
        }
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
        let text_height = if self.pal3a {
            if self.timed.borrow().active {
                74.
            } else {
                100.
            }
        } else {
            120.
        };
        self.has_more.set(false);
        while let Some(c) = chars.next() {
            if c == '\n' {
                y += font_size + line_gap;
                x = 0.;
                continue;
            }
            if c == '\\' {
                match chars.peek().copied() {
                    Some('p') => {
                        chars.next();
                        page += 1;
                        x = 0.;
                        y = 0.;
                        if page > self.page.get() {
                            self.has_more.set(true);
                            break;
                        }
                        continue;
                    }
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
                    Some('t') => {
                        chars.next();
                        let half = font_size * 0.5;
                        let col = (x / half).round() as i32;
                        let next_col = ((col + 8) / 8) * 8;
                        x = f64::from(next_col) * half;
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
            if y + font_size > text_height * canvas.scale + 0.01 {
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
                    (canvas.y + if self.pal3a { 486. } else { 474. } * canvas.scale + y) as f32,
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
    fn begin_dialog(&self) {
        self.page.set(0);
        self.has_more.set(false);
        *self.timed.borrow_mut() = TimedDialog::default();
        self.opening.set(DialogOpening {
            ready: false,
            was_ready: false,
            ..DialogOpening::default()
        });
    }

    fn render_dialog(&self, ui: ComRc<IUiHost>, text: &str, dt: f32) {
        self.update_opening(dt);
        self.render_frame(ui, DialogContent::Text(text.to_owned()), dt);
    }

    fn begin_selection(&self) {
        *self.selection.borrow_mut() = Selection::default();
    }

    fn add_selection(&self, text: &str) {
        Rc::make_mut(&mut self.selection.borrow_mut().lines).push(text.to_owned());
    }

    fn render_selection(&self, ui: ComRc<IUiHost>, up: bool, down: bool, confirm: bool) -> i32 {
        let Some(canvas) = DialogCanvas::fitted(&ui) else {
            return -1;
        };
        let mut selection = self.selection.borrow_mut();
        let pointer = (ui.mouse_pos_x(), ui.mouse_pos_y());
        let now = ui.time_milliseconds();
        let held = ui.mouse_down(0);
        let pressed = held && !selection.was_down;
        let mut result = -1;
        if !selection.first_frame {
            let [x0, y0, x1, _] = self.choice_rect(&selection.lines);
            let x = (f64::from(pointer.0) - canvas.x) / canvas.scale;
            let y = (f64::from(pointer.1) - canvas.y) / canvas.scale
                - y0
                - if self.pal3a { 20. } else { 18. };
            let hovered = if x >= x0 + 10.
                && x < x1 - 10.
                && y >= 0.
                && y < selection.lines.len() as f64 * 20.
            {
                (y / 20.) as i32
            } else {
                -1
            };
            if selection.pointer != Some(pointer) || pressed {
                selection.selected = hovered;
            }
            if !selection.lines.is_empty() {
                let last = selection.lines.len() as i32 - 1;
                if up {
                    if selection.selected >= 0 {
                        selection.selected = (selection.selected - 1).max(0);
                    } else if self.pal3a {
                        selection.selected = last;
                    }
                } else if down {
                    if selection.selected >= 0 {
                        selection.selected = (selection.selected + 1).min(last);
                    } else if self.pal3a {
                        selection.selected = 0;
                    }
                }
            }
            if !held {
                if selection.was_down {
                    selection.released_at = now;
                } else if now.wrapping_sub(selection.released_at) > 100 {
                    selection.click_cycle = 0;
                }
            } else if pressed {
                selection.click_cycle = if selection.click_cycle == 1 { 2 } else { 1 };
            }
            if confirm {
                result = selection.selected;
            } else if pressed && selection.click_cycle == 1 {
                result = hovered;
            }
        }
        selection.pointer = if selection.first_frame {
            None
        } else {
            Some(pointer)
        };
        selection.first_frame = false;
        selection.was_down = held;
        let content = DialogContent::Selection(selection.lines.clone(), selection.selected);
        drop(selection);
        self.render_frame(ui, content, 0.);
        result
    }

    fn begin_timed_dialog(&self) {
        self.begin_dialog();
        *self.timed.borrow_mut() = TimedDialog {
            active: true,
            ..TimedDialog::default()
        };
    }

    fn render_timed_dialog(
        &self,
        ui: ComRc<IUiHost>,
        text: &str,
        dt: f32,
        acknowledge: bool,
    ) -> i32 {
        let dt = if dt.is_finite() { dt.max(0.) } else { 0. };
        let mut timed = self.timed.borrow_mut();
        if timed.result >= 0 {
            return timed.result;
        }
        self.update_opening(dt);
        if self.pal3a && !self.opening.get().ready {
            drop(timed);
            self.render_frame(ui, DialogContent::Text(text.to_owned()), dt);
            return -1;
        }
        if acknowledge {
            timed.result = 1;
        }
        let elapsed = f64::from(timed.elapsed) + f64::from(dt);
        timed.elapsed = elapsed as f32;
        // Native code checks the deadline after input, so timeout wins a simultaneous acknowledgment.
        if elapsed > 4. {
            timed.elapsed = 4.;
            timed.result = 0;
        }
        let result = timed.result;
        drop(timed);
        self.render_frame(ui, DialogContent::Text(text.to_owned()), dt);
        result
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
        *self.timed.borrow_mut() = TimedDialog::default();
        self.opening.set(DialogOpening::default());
    }

    fn advance_page(&self) -> bool {
        let opening = self.opening.get();
        // Native input runs before painting, so the first fully-open frame still sees pending text.
        if !opening.ready || !opening.was_ready {
            return true;
        }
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

impl Pal3DialogRenderer {
    fn update_opening(&self, dt: f32) {
        let dt = if dt.is_finite() { dt.max(0.) } else { 0. };
        let mut opening = self.opening.get();
        opening.was_ready = opening.ready;
        if !opening.ready {
            if self.pal3a {
                opening.y -= dt * 426.26;
                if opening.y < 472. {
                    opening.y = 472.;
                    opening.ready = true;
                }
            } else {
                opening.elapsed += dt;
                if opening.elapsed >= 0.25 {
                    opening.ready = true;
                }
            }
        }
        self.opening.set(opening);
    }

    fn render_frame(&self, ui: ComRc<IUiHost>, content: DialogContent, dt: f32) {
        let width = f64::from(ui.display_size_x());
        let height = f64::from(ui.display_size_y());
        if width <= 0. || height <= 0. {
            return;
        }
        let dt = if dt.is_finite() { dt.max(0.) } else { 0. };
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
                content,
            }),
        );
        if !ui.mouse_down(0) {
            ui.set_press_latch(-1);
        }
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
    fn fitted(ui: &ComRc<IUiHost>) -> Option<Self> {
        let width = f64::from(ui.display_size_x());
        let height = f64::from(ui.display_size_y());
        if width <= 0. || height <= 0. {
            return None;
        }
        let scale = (width / 800.).min(height / 600.);
        Some(Self {
            x: (width - 800. * scale) / 2.,
            y: (height - 600. * scale) / 2.,
            scale,
        })
    }

    fn rect(self, [x0, y0, x1, y1]: [f64; 4]) -> [f32; 4] {
        [
            (self.x + x0 * self.scale) as f32,
            (self.y + y0 * self.scale) as f32,
            (self.x + x1 * self.scale) as f32,
            (self.y + y1 * self.scale) as f32,
        ]
    }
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
    content: DialogContent,
}

enum DialogContent {
    Text(String),
    Selection(Rc<Vec<String>>, i32),
}

ComObject_Pal3DialogFrame!(super::Pal3DialogFrame);

impl IActionImpl for Pal3DialogFrame {
    fn invoke(&self) {
        let renderer = self.renderer.inner::<Pal3DialogRenderer>();
        match &self.content {
            DialogContent::Text(text) => renderer.paint_dialog(&self.ui, self.canvas, text),
            DialogContent::Selection(lines, selected) => {
                renderer.paint_selection(&self.ui, self.canvas, lines, *selected)
            }
        }
    }
}
