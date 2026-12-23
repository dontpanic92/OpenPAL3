use crosscom::ComRc;
use radiance::comdef::IUiHost;
use radiance_scripting::comdef::services::IUiLayoutHandle;

use crate::loaders::cegui::layout::parse_image_ref;

use super::{comdef::IPal4SaveSlots, ui_action::ui_action};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn contains(self, x: f32, y: f32) -> bool {
        self.w > 0.
            && self.h > 0.
            && x >= self.x
            && x < self.x + self.w
            && y >= self.y
            && y < self.y + self.h
    }

    pub fn fit(self, width: f32, height: f32) -> (Self, f32) {
        if self.w <= 0. || self.h <= 0. || width <= 0. || height <= 0. {
            return (Self::default(), 0.);
        }
        let scale = (self.w / width).min(self.h / height);
        (
            Self {
                x: self.x + (self.w - width * scale) * 0.5,
                y: self.y + (self.h - height * scale) * 0.5,
                w: width * scale,
                h: height * scale,
            },
            scale,
        )
    }

    pub fn viewport(ui: &ComRc<IUiHost>) -> Self {
        Self {
            x: 0.,
            y: 0.,
            w: ui.display_size_x() as f32,
            h: ui.display_size_y() as f32,
        }
    }
}

#[derive(Clone, Default)]
pub(crate) struct Sprite {
    texture: i32,
    uv: [f32; 4],
}

impl Sprite {
    pub fn texture(&self) -> i32 {
        self.texture
    }

    pub fn from_parts(texture: i32, uv: [f32; 4]) -> Self {
        Self { texture, uv }
    }

    pub fn to_ui_visual(&self) -> radiance::ui::UiVisual {
        if self.texture == 0 {
            radiance::ui::UiVisual::None
        } else {
            radiance::ui::UiVisual::Sprite(radiance::ui::UiSprite {
                texture_id: self.texture,
                uv: self.uv,
            })
        }
    }

    pub fn draw(&self, ui: &ComRc<IUiHost>, r: Rect, ox: f32, oy: f32, scale: f32) {
        if self.texture != 0 {
            ui.image_rect(
                self.texture,
                ox + r.x * scale,
                oy + r.y * scale,
                ox + (r.x + r.w) * scale,
                oy + (r.y + r.h) * scale,
                self.uv[0],
                self.uv[1],
                self.uv[2],
                self.uv[3],
            );
        }
    }

    pub fn draw_tinted(
        &self,
        ui: &ComRc<IUiHost>,
        r: Rect,
        ox: f32,
        oy: f32,
        scale: f32,
        color: [f32; 3],
    ) {
        if self.texture != 0 {
            ui.image_rect_tinted(
                self.texture,
                ox + r.x * scale,
                oy + r.y * scale,
                ox + (r.x + r.w) * scale,
                oy + (r.y + r.h) * scale,
                self.uv[0],
                self.uv[1],
                self.uv[2],
                self.uv[3],
                color[0],
                color[1],
                color[2],
                1.,
            );
        }
    }

    pub fn draw_screen_fraction(
        &self,
        ui: &ComRc<IUiHost>,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        fraction: f32,
    ) {
        if self.texture == 0 {
            return;
        }
        let ratio = fraction.clamp(0.0, 1.0);
        if ratio <= 0.001 {
            return;
        }
        ui.image_rect(
            self.texture,
            x,
            y,
            x + w * ratio,
            y + h,
            self.uv[0],
            self.uv[1],
            self.uv[0] + (self.uv[2] - self.uv[0]) * ratio,
            self.uv[3],
        );
    }

    pub fn draw_fraction(
        &self,
        ui: &ComRc<IUiHost>,
        r: Rect,
        ox: f32,
        oy: f32,
        scale: f32,
        fraction: f32,
    ) {
        if self.texture != 0 {
            ui.image_rect(
                self.texture,
                ox + r.x * scale,
                oy + r.y * scale,
                ox + (r.x + r.w * fraction) * scale,
                oy + (r.y + r.h) * scale,
                self.uv[0],
                self.uv[1],
                self.uv[0] + (self.uv[2] - self.uv[0]) * fraction,
                self.uv[3],
            );
        }
    }
}

pub(crate) struct NativeLayout(pub Option<ComRc<IUiLayoutHandle>>);

impl NativeLayout {
    pub fn find(&self, name: &str) -> Option<i32> {
        let handle = self.0.as_ref()?;
        (0..handle.window_count()).find(|&i| handle.window_name(i) == name)
    }

    pub fn rect(&self, name: &str) -> Rect {
        let Some(handle) = &self.0 else {
            return Rect::default();
        };
        let Some(id) = self.find(name) else {
            return Rect::default();
        };
        Rect {
            x: handle.window_rect(id, 0),
            y: handle.window_rect(id, 1),
            w: handle.window_rect(id, 2),
            h: handle.window_rect(id, 3),
        }
    }

    pub fn draw_rect(&self, name: &str) -> Option<Rect> {
        let handle = self.0.as_ref()?;
        (0..handle.draw_count()).find_map(|i| {
            if handle.window_name(handle.draw_window_id(i)) != name {
                return None;
            }
            Some(Rect {
                x: handle.draw_x(i),
                y: handle.draw_y(i),
                w: handle.draw_w(i),
                h: handle.draw_h(i),
            })
        })
    }

    pub fn window_rect(&self, id: i32) -> Rect {
        let Some(handle) = &self.0 else {
            return Rect::default();
        };
        Rect {
            x: handle.window_rect(id, 0),
            y: handle.window_rect(id, 1),
            w: handle.window_rect(id, 2),
            h: handle.window_rect(id, 3),
        }
    }

    pub fn property(&self, name: &str, property: &str) -> String {
        let Some(id) = self.find(name) else {
            return String::new();
        };
        self.0.as_ref().map_or_else(String::new, |handle| {
            handle.window_property(id, property).to_owned()
        })
    }

    pub fn color(&self, name: &str, component: i32) -> f32 {
        let Some(id) = self.find(name) else {
            return if component == 3 { 1. } else { 0. };
        };
        self.0
            .as_ref()
            .map_or(if component == 3 { 1. } else { 0. }, |handle| {
                handle.window_text_color(id, component)
            })
    }

    pub fn draw_sprite(&self, i: i32, state: i32) -> Sprite {
        let Some(handle) = &self.0 else {
            return Sprite::default();
        };
        let (texture, uv) = match state {
            4 if handle.draw_selected_texture_com_id(i) != 0 => (
                handle.draw_selected_texture_com_id(i),
                [
                    handle.draw_selected_u0(i),
                    handle.draw_selected_v0(i),
                    handle.draw_selected_u1(i),
                    handle.draw_selected_v1(i),
                ],
            ),
            3 if handle.draw_disabled_texture_com_id(i) != 0 => (
                handle.draw_disabled_texture_com_id(i),
                [
                    handle.draw_disabled_u0(i),
                    handle.draw_disabled_v0(i),
                    handle.draw_disabled_u1(i),
                    handle.draw_disabled_v1(i),
                ],
            ),
            2 if handle.draw_pressed_texture_com_id(i) != 0 => (
                handle.draw_pressed_texture_com_id(i),
                [
                    handle.draw_pressed_u0(i),
                    handle.draw_pressed_v0(i),
                    handle.draw_pressed_u1(i),
                    handle.draw_pressed_v1(i),
                ],
            ),
            1 if handle.draw_hover_texture_com_id(i) != 0 => (
                handle.draw_hover_texture_com_id(i),
                [
                    handle.draw_hover_u0(i),
                    handle.draw_hover_v0(i),
                    handle.draw_hover_u1(i),
                    handle.draw_hover_v1(i),
                ],
            ),
            _ => (
                handle.draw_texture_com_id(i),
                [
                    handle.draw_u0(i),
                    handle.draw_v0(i),
                    handle.draw_u1(i),
                    handle.draw_v1(i),
                ],
            ),
        };
        Sprite::from_parts(texture, uv)
    }

    pub fn image(&self, name: &str, state: i32, set: &str, image: &str) {
        if let (Some(handle), Some(id)) = (&self.0, self.find(name)) {
            handle.set_window_image(id, state, set, image);
        }
    }

    pub fn sprite(&self, set: &str, image: &str) -> Sprite {
        let Some(handle) = &self.0 else {
            return Sprite::default();
        };
        let texture = handle.image_texture(set, image);
        if texture == 0 {
            return Sprite::default();
        }
        Sprite {
            texture,
            uv: [
                handle.image_uv(set, image, 0),
                handle.image_uv(set, image, 1),
                handle.image_uv(set, image, 2),
                handle.image_uv(set, image, 3),
            ],
        }
    }

    pub fn property_sprite(&self, name: &str, property: &str) -> Sprite {
        let value = self.property(name, property);
        let Some(refr) = parse_image_ref(&value) else {
            return Sprite::default();
        };
        self.sprite(&refr.set, &refr.image)
    }

    pub fn bitmap_font(&self, name: &str) -> Vec<(Sprite, f32, f32)> {
        let Some(handle) = &self.0 else {
            return Vec::new();
        };
        let texture = handle.bitmap_font_texture(name);
        if texture == 0 {
            return Vec::new();
        }
        let mut glyphs = Vec::new();
        for digit in 0..10 {
            let codepoint = 48 + digit;
            let w = handle.bitmap_font_glyph(name, codepoint, 0);
            let h = handle.bitmap_font_glyph(name, codepoint, 1);
            if w <= 0. || h <= 0. {
                return Vec::new();
            }
            glyphs.push((
                Sprite::from_parts(
                    texture,
                    [
                        handle.bitmap_font_glyph(name, codepoint, 2),
                        handle.bitmap_font_glyph(name, codepoint, 3),
                        handle.bitmap_font_glyph(name, codepoint, 4),
                        handle.bitmap_font_glyph(name, codepoint, 5),
                    ],
                ),
                w,
                h,
            ));
        }
        glyphs
    }
}

pub(crate) fn bitmap_level(
    glyphs: &[(Sprite, f32, f32)],
    ui: &ComRc<IUiHost>,
    value: i32,
    rect: Rect,
    ox: f32,
    oy: f32,
    scale: f32,
) -> bool {
    if glyphs.len() != 10 || rect.w <= 0. || rect.h <= 0. {
        return false;
    }
    let rows = if value <= 0 || value >= 100 {
        vec![0]
    } else if value < 10 {
        vec![value, -1, -1]
    } else {
        vec![
            value / 10,
            if value % 10 == 0 { -1 } else { 0 },
            if value % 10 == 0 { 0 } else { value % 10 },
            -1,
            -1,
        ]
    };
    let height = glyphs.iter().map(|(_, _, h)| *h).fold(0_f32, f32::max);
    let y = rect.y + (rect.h - height * rows.len() as f32) / 2.;
    for (row, digit) in rows.iter().enumerate() {
        if *digit < 0 {
            continue;
        }
        let (sprite, w, h) = &glyphs[*digit as usize];
        sprite.draw(
            ui,
            Rect {
                x: rect.x + (rect.w - w) / 2.,
                y: y + row as f32 * height,
                w: *w,
                h: *h,
            },
            ox,
            oy,
            scale,
        );
    }
    true
}

pub(crate) fn track_press(
    ui: &ComRc<IUiHost>,
    key: i32,
    hovered: bool,
    held: bool,
    click: impl FnOnce(),
) {
    let was = ui.press_latch();
    if hovered && held && was == -1 {
        ui.set_press_latch(key);
    }
    if was == key && !held && hovered {
        ui.set_press_latch(-1);
        click();
    }
}

pub(crate) fn end_press(ui: &ComRc<IUiHost>) {
    if !ui.mouse_down(0) {
        ui.set_press_latch(-1);
    }
}

pub(crate) fn confirmation_text(
    ui: &ComRc<IUiHost>,
    r: Rect,
    prefix: &str,
    name: &str,
    ox: f32,
    oy: f32,
    scale: f32,
) {
    if r.w <= 0. || r.h <= 0. || scale <= 0. {
        return;
    }
    let line_height = ui.text_line_height_native(0, 13.);
    if line_height <= 0. {
        return;
    }
    let segments = [prefix.to_owned(), name.to_owned(), "吗？".to_owned()];
    let paint_ui = ui.clone();
    ui.clip_rect(
        ox + r.x * scale,
        oy + r.y * scale,
        ox + (r.x + r.w) * scale,
        oy + (r.y + r.h) * scale,
        ui_action(move || {
            let (mut x, mut y) = (0., 0.);
            for (index, value) in segments.iter().enumerate() {
                let (mut run, mut width) = (String::new(), 0.);
                for ch in value.chars() {
                    let advance = paint_ui.text_width_native(0, 13., &ch.to_string());
                    if ch == '\n' || (x + width > 0. && x + width + advance > r.w) {
                        if !run.is_empty() {
                            let color = if index == 1 { 187. / 255. } else { 1. };
                            paint_ui.text_at_native(
                                0,
                                ox + (r.x + x) * scale,
                                oy + (r.y + y) * scale,
                                13. * scale,
                                0.,
                                0.,
                                1.,
                                color,
                                if index == 1 { 0. } else { 1. },
                                1.,
                                &run,
                            );
                        }
                        x = 0.;
                        y += line_height;
                        run.clear();
                        width = 0.;
                    }
                    if y >= r.h {
                        break;
                    }
                    if ch != '\n' {
                        run.push(ch);
                        width += advance;
                    }
                }
                if !run.is_empty() {
                    let color = if index == 1 { 187. / 255. } else { 1. };
                    paint_ui.text_at_native(
                        0,
                        ox + (r.x + x) * scale,
                        oy + (r.y + y) * scale,
                        13. * scale,
                        0.,
                        0.,
                        1.,
                        color,
                        if index == 1 { 0. } else { 1. },
                        1.,
                        &run,
                    );
                }
                x += width;
            }
        }),
    );
}

#[derive(Clone, Default)]
pub(crate) struct ListChrome {
    pub row_sep: Sprite,
    pub selection: Sprite,
    pub hover: Sprite,
    pub col_sep: Sprite,
    pub track: Sprite,
    pub up: [Sprite; 3],
    pub down: [Sprite; 3],
    pub thumb: [Sprite; 3],
    pub thumb_hover: [Sprite; 3],
}

impl ListChrome {
    /// Resolves all list & vertical-scrollbar sprites from an
    /// `OiramLook/MultiColumnList` window's declared XML `ol*` properties.
    pub fn from_window(art: &NativeLayout, window: &str) -> Self {
        let prop = |name: &str| art.property_sprite(window, name);
        Self {
            row_sep: prop("olRowSegImage"),
            selection: prop("olSelectionBrushImage"),
            hover: prop("olHoverRowImage"),
            col_sep: prop("olColumnSegImage"),
            track: prop("olxVertScrollbarBodyImage"),
            up: [
                prop("olxVertScrollbarxUpButtonNormalImage"),
                prop("olxVertScrollbarxUpButtonHighlightImage"),
                prop("olxVertScrollbarxUpButtonPushedImage"),
            ],
            down: [
                prop("olxVertScrollbarxDownButtonNormalImage"),
                prop("olxVertScrollbarxDownButtonHighlightImage"),
                prop("olxVertScrollbarxDownButtonPushedImage"),
            ],
            thumb: [
                prop("olxVertScrollbarxThumbNormalTopImage"),
                prop("olxVertScrollbarxThumbNormalMiddleImage"),
                prop("olxVertScrollbarxThumbNormalBottomImage"),
            ],
            thumb_hover: [
                prop("olxVertScrollbarxThumbHighlightTopImage"),
                prop("olxVertScrollbarxThumbHighlightMiddleImage"),
                prop("olxVertScrollbarxThumbHighlightBottomImage"),
            ],
        }
    }

    pub fn draw_thumb(
        &self,
        ui: &ComRc<IUiHost>,
        thumb: Rect,
        cap_h: f32,
        hovered: bool,
        ox: f32,
        oy: f32,
        scale: f32,
    ) {
        let parts = if hovered {
            &self.thumb_hover
        } else {
            &self.thumb
        };
        let mid_h = (thumb.h - cap_h * 2.).max(0.);
        parts[0].draw(ui, Rect { h: cap_h, ..thumb }, ox, oy, scale);
        if mid_h > 0. {
            parts[1].draw(
                ui,
                Rect {
                    y: thumb.y + cap_h,
                    h: mid_h,
                    ..thumb
                },
                ox,
                oy,
                scale,
            );
        }
        parts[2].draw(
            ui,
            Rect {
                y: thumb.y + thumb.h - cap_h,
                h: cap_h,
                ..thumb
            },
            ox,
            oy,
            scale,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw_scrollbar(
        &self,
        ui: &ComRc<IUiHost>,
        up: Rect,
        down_btn: Rect,
        track: Rect,
        thumb_x: f32,
        thumb_w: f32,
        cap_h: f32,
        page: f32,
        content: f32,
        scroll: f32,
        ox: f32,
        oy: f32,
        scale: f32,
        x: f32,
        y: f32,
        mouse_down: bool,
    ) {
        self.track.draw(ui, track, ox, oy, scale);
        let btn_state = |r: Rect| {
            if r.contains(x, y) {
                if mouse_down { 2 } else { 1 }
            } else {
                0
            }
        };
        self.up[btn_state(up)].draw(ui, up, ox, oy, scale);
        self.down[btn_state(down_btn)].draw(ui, down_btn, ox, oy, scale);
        let min_thumb = cap_h * 2.;
        let max_scroll = (content - page).max(0.);
        if max_scroll <= 0. || track.h < min_thumb {
            return;
        }
        let thumb_h = min_thumb.max(track.h.min(track.h * (page / page.max(content))));
        let thumb_y = track.y + (track.h - thumb_h) * (scroll / max_scroll).clamp(0., 1.);
        let thumb = Rect {
            x: thumb_x,
            y: thumb_y,
            w: thumb_w,
            h: thumb_h,
        };
        self.draw_thumb(ui, thumb, cap_h, thumb.contains(x, y), ox, oy, scale);
    }
}

#[derive(Clone, Default)]
pub(crate) struct SaveRows {
    frames: Vec<Sprite>,
    portraits: Vec<Sprite>,
    arrows: Vec<Sprite>,
}

impl SaveRows {
    pub fn new(handle: Option<ComRc<IUiLayoutHandle>>, mask: &str) -> Self {
        let art = NativeLayout(handle);
        let frames = vec![
            art.sprite("kuang0", "kuang21"),
            art.sprite("kuang20", "kuang21"),
            art.sprite("gy0", "xuanzhekuang2"),
        ];
        let portraits = (1..=4)
            .map(|role| art.sprite("gy0", &format!("tou{role}")))
            .collect();
        let arrows = vec![
            art.sprite("gy0", "fangjiao"),
            art.sprite("gy0", "fangjiaob"),
        ];
        art.image(mask, 0, "gy0", "touming");
        Self {
            frames,
            portraits,
            arrows,
        }
    }

    pub fn row(list: Rect, visible: i32) -> Rect {
        Rect {
            x: list.x + 2.,
            y: list.y + 26. + visible as f32 * 91.,
            w: 601_f32.min(list.w - 34.),
            h: 91.,
        }
    }

    pub fn arrow(list: Rect, direction: i32) -> Rect {
        Rect {
            x: list.x + list.w - 32.,
            y: if direction == 0 {
                list.y
            } else {
                list.y + list.h - 23.
            },
            w: 32.,
            h: 23.,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn paint(
        &self,
        ui: &ComRc<IUiHost>,
        slots: &ComRc<IPal4SaveSlots>,
        list: Rect,
        page: i32,
        first: i32,
        selected: i32,
        ox: f32,
        oy: f32,
        scale: f32,
    ) {
        let rows = self.clone();
        let slots = slots.clone();
        let paint_ui = ui.clone();
        ui.clip_rect(
            ox + list.x * scale,
            oy + list.y * scale,
            ox + (list.x + list.w) * scale,
            oy + (list.y + list.h) * scale,
            ui_action(move || {
                for visible in 0..4 {
                    let index = first + visible;
                    if index >= 10 {
                        continue;
                    }
                    let slot = page * 10 + index + 1;
                    let r = Self::row(list, visible);
                    let status = slots.status(slot);
                    if rows.frames.len() == 3 {
                        rows.frames[usize::from(status == 1)].draw(&paint_ui, r, ox, oy, scale);
                        if selected == index {
                            rows.frames[2].draw(&paint_ui, r, ox, oy, scale);
                        }
                    }
                    text(
                        &paint_ui,
                        r.x + 7.,
                        r.y + 35.,
                        26.,
                        &slot.to_string(),
                        ox,
                        oy,
                        scale,
                    );
                    if status == 1 {
                        let leader = slots.leader(slot);
                        if let Some(portrait) = usize::try_from(leader)
                            .ok()
                            .and_then(|i| rows.portraits.get(i))
                        {
                            portrait.draw(
                                &paint_ui,
                                Rect {
                                    x: r.x + 26.,
                                    y: r.y + 4.,
                                    w: 53.,
                                    h: 65.,
                                },
                                ox,
                                oy,
                                scale,
                            );
                        }
                        text(
                            &paint_ui,
                            r.x + 42.,
                            r.y + 73.,
                            90.,
                            &format!("{}级", slots.level(slot)),
                            ox,
                            oy,
                            scale,
                        );
                        text(
                            &paint_ui,
                            r.x + 258.,
                            r.y + 10.,
                            228.,
                            slots.detail(slot, 0),
                            ox,
                            oy,
                            scale,
                        );
                        text(
                            &paint_ui,
                            r.x + 258.,
                            r.y + 37.,
                            65.,
                            slots.detail(slot, 2),
                            ox,
                            oy,
                            scale,
                        );
                        text(
                            &paint_ui,
                            r.x + 324.,
                            r.y + 37.,
                            162.,
                            slots.detail(slot, 1),
                            ox,
                            oy,
                            scale,
                        );
                        text(
                            &paint_ui,
                            r.x + 258.,
                            r.y + 64.,
                            228.,
                            slots.detail(slot, 3),
                            ox,
                            oy,
                            scale,
                        );
                        if let Some(image) = slots.thumbnail(slot) {
                            paint_ui.image_rect(
                                image.com_id(),
                                ox + (r.x + 495.) * scale,
                                oy + (r.y + 7.) * scale,
                                ox + (r.x + 593.) * scale,
                                oy + (r.y + 82.) * scale,
                                0.,
                                0.,
                                1.,
                                1.,
                            );
                        }
                    } else if status == 2 {
                        text(
                            &paint_ui,
                            r.x + 258.,
                            r.y + 37.,
                            228.,
                            "存档损坏或无法读取",
                            ox,
                            oy,
                            scale,
                        );
                    }
                }
            }),
        );
        if self.arrows.len() == 2 {
            for (direction, arrow) in self.arrows.iter().enumerate() {
                arrow.draw(ui, Self::arrow(list, direction as i32), ox, oy, scale);
            }
        }
    }
}

fn text(
    ui: &ComRc<IUiHost>,
    x: f32,
    y: f32,
    width: f32,
    value: &str,
    ox: f32,
    oy: f32,
    scale: f32,
) {
    let paint_ui = ui.clone();
    let value = value.to_owned();
    ui.clip_rect(
        ox + x * scale,
        oy + y * scale,
        ox + (x + width) * scale,
        oy + (y + 20.) * scale,
        ui_action(move || {
            paint_ui.text_at_native(
                1,
                ox + x * scale,
                oy + y * scale,
                13. * scale,
                0.,
                0.,
                0.,
                0.,
                0.,
                1.,
                &value,
            )
        }),
    );
}

#[cfg(test)]
mod tests {
    use radiance_scripting::services::ui_host_recording::RecordingUiHost;

    use super::*;

    #[test]
    fn native_ui_fit_hit_tests_and_save_rows() {
        let (fitted, scale) = Rect {
            x: 0.,
            y: 0.,
            w: 1200.,
            h: 600.,
        }
        .fit(800., 600.);
        assert_eq!(
            (fitted.x, fitted.y, fitted.w, fitted.h, scale),
            (200., 0., 800., 600., 1.)
        );
        assert!(!fitted.contains(200., 600.));
        assert!(fitted.contains(200., 599.));
        let list = Rect {
            x: 10.,
            y: 20.,
            w: 640.,
            h: 400.,
        };
        assert_eq!(
            SaveRows::row(list, 0),
            Rect {
                x: 12.,
                y: 46.,
                w: 601.,
                h: 91.
            }
        );
        assert_eq!(
            SaveRows::arrow(list, 1),
            Rect {
                x: 618.,
                y: 397.,
                w: 32.,
                h: 23.
            }
        );
    }

    #[test]
    fn native_ui_press_latch_clears_after_release() {
        let (recorder, ui) = RecordingUiHost::create();
        let mut clicked = false;
        track_press(&ui, 42, true, true, || clicked = true);
        assert_eq!(recorder.press_latch.get(), 42);
        assert!(!clicked);
        track_press(&ui, 42, true, false, || clicked = true);
        assert!(clicked);
        assert_eq!(recorder.press_latch.get(), -1);
        recorder.press_latch.set(42);
        end_press(&ui);
        assert_eq!(recorder.press_latch.get(), -1);
    }
}
