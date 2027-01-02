use std::{cell::RefCell, rc::Rc};

use crosscom::{ComRc, IActionImpl};
use radiance::{
    comdef::IUiHost,
    ui::{ControlKind, UiNode, UiPaintContext, UiRect, UiSprite, UiVisual},
};
use radiance_scripting::comdef::services::ISprite;

use crate::openpal3::comdef::IPal3UiAtlas;

pub(super) fn sprite_visual(sprite: &Option<ComRc<ISprite>>) -> UiVisual {
    sprite.as_ref().map_or(UiVisual::None, |sprite| {
        UiVisual::Sprite(UiSprite {
            texture_id: sprite.com_id(),
            uv: [sprite.u0(), sprite.v0(), sprite.u1(), sprite.v1()],
        })
    })
}

pub(super) fn sprite_button(
    id: u32,
    name: &str,
    rect: UiRect,
    sprites: &[Option<ComRc<ISprite>>; 3],
) -> UiNode {
    let [normal, hover, pressed] = sprites.each_ref().map(sprite_visual);
    let mut button = UiNode::new(
        id,
        name,
        rect,
        ControlKind::Button {
            hover_sound: None,
            click_sound: None,
            selected: false,
        },
    );
    button.set_state_visuals(Some(radiance::ui::StateVisuals {
        normal,
        hover,
        pressed,
        ..Default::default()
    }));
    button.press_visual_requires_hover = true;
    button
}

#[derive(Clone)]
pub(super) struct Canvas<'a> {
    pub ui: &'a ComRc<IUiHost>,
    pub atlas: Option<&'a ComRc<IPal3UiAtlas>>,
    pub x: f64,
    pub y: f64,
    pub scale: f64,
    pending: Option<Rc<RefCell<Vec<Draw>>>>,
}

impl<'a> Canvas<'a> {
    pub fn screen(ui: &'a ComRc<IUiHost>, atlas: Option<&'a ComRc<IPal3UiAtlas>>) -> Self {
        Self {
            ui,
            atlas,
            x: 0.,
            y: 0.,
            scale: 1.,
            pending: None,
        }
    }

    pub fn fitted(ui: &'a ComRc<IUiHost>, atlas: Option<&'a ComRc<IPal3UiAtlas>>) -> Option<Self> {
        let ([x, y], scale) = Self::fitted_transform(ui)?;
        Some(Self {
            x,
            y,
            scale,
            ..Self::screen(ui, atlas)
        })
    }

    pub fn fitted_transform(ui: &ComRc<IUiHost>) -> Option<([f64; 2], f64)> {
        let w = f64::from(ui.display_size_x());
        let h = f64::from(ui.display_size_y());
        if w <= 0. || h <= 0. {
            return None;
        }
        let scale = (w / 800.).min(h / 600.);
        Some(([(w - 800. * scale) * 0.5, (h - 600. * scale) * 0.5], scale))
    }

    pub fn blit(&self, name: &str, x: f64, y: f64, w: f64, h: f64) {
        if let Some(sprite) = self.atlas.and_then(|atlas| atlas.sprite(name)) {
            self.sprite(Some(&sprite), [x, y, x + w, y + h]);
        }
    }

    pub fn blit_additive_overlay(&self, name: &str, rect: [f64; 4]) {
        if let Some(sprite) = self.atlas.and_then(|atlas| atlas.sprite(name)) {
            self.emit(Draw::Additive(sprite, self.rect(rect)));
        }
    }

    /// Resolve a sprite's `(x, y)` from PAL3A's `UIPos.pos` when available,
    /// falling back to `fallback` when absent (e.g. PAL3 or synthetic tests).
    pub fn pos(&self, name: &str, fallback: (f64, f64)) -> (f64, f64) {
        self.atlas
            .filter(|atlas| atlas.has_position(name))
            .map(|atlas| (f64::from(atlas.pos_x(name)), f64::from(atlas.pos_y(name))))
            .unwrap_or(fallback)
    }

    /// Blit a sprite at its `UIPos.pos` coordinates (and natural atlas size
    /// when `UIPos.pos` is present), falling back to `fallback = [x, y, w, h]`.
    pub fn blit_pos(&self, name: &str, fallback: [f64; 4]) {
        if let Some(atlas) = self.atlas {
            if let Some(sprite) = atlas.sprite(name) {
                let (x, y, w, h) = if atlas.has_position(name) {
                    (
                        f64::from(atlas.pos_x(name)),
                        f64::from(atlas.pos_y(name)),
                        f64::from(sprite.width()),
                        f64::from(sprite.height()),
                    )
                } else {
                    (fallback[0], fallback[1], fallback[2], fallback[3])
                };
                self.sprite(Some(&sprite), [x, y, x + w, y + h]);
            }
        }
    }

    pub fn sprite(&self, sprite: Option<&ComRc<ISprite>>, rect: [f64; 4]) {
        if let Some(sprite) = sprite {
            self.sprite_uv(
                sprite,
                rect,
                [
                    sprite.u0().into(),
                    sprite.v0().into(),
                    sprite.u1().into(),
                    sprite.v1().into(),
                ],
            );
        }
    }

    /// Draw a sprite using retail `UIRenderQuad` bottom-left UV cropping when
    /// it is a standalone power-of-two TGA; atlas sub-rects keep their UVs.
    pub fn sprite_cropped(&self, sprite: Option<&ComRc<ISprite>>, rect: [f64; 4]) {
        if let Some(sprite) = sprite {
            let ([u0, v0], [u1, v1]) = crate::openpal3::ui_art::sprite_cropped_uvs(
                sprite,
                (rect[2] - rect[0]) as f32,
                (rect[3] - rect[1]) as f32,
            );
            self.sprite_uv(sprite, rect, [u0.into(), v0.into(), u1.into(), v1.into()]);
        }
    }

    pub fn sprite_uv(&self, sprite: &ComRc<ISprite>, rect: [f64; 4], uv: [f64; 4]) {
        self.emit(Draw::Image(
            sprite.com_id(),
            self.rect(rect),
            uv.map(|v| v as f32),
            Some(sprite.clone()),
        ));
    }

    pub fn image(&self, id: i32, rect: [f64; 4], uv: [f64; 4]) {
        self.emit(Draw::Image(id, self.rect(rect), uv.map(|v| v as f32), None));
    }

    pub fn image_tinted(&self, id: i32, rect: [f64; 4], color: [f64; 4]) {
        self.emit(Draw::Tinted(
            id,
            self.rect(rect),
            [0., 0., 1., 1.],
            color.map(|v| v as f32),
            None,
        ));
    }

    pub fn sprite_uv_tinted(
        &self,
        sprite: &ComRc<ISprite>,
        rect: [f64; 4],
        uv: [f64; 4],
        color: [f64; 4],
    ) {
        self.emit(Draw::Tinted(
            sprite.com_id(),
            self.rect(rect),
            uv.map(|v| v as f32),
            color.map(|v| v as f32),
            Some(sprite.clone()),
        ));
    }

    pub fn fill(&self, rect: [f64; 4], color: [f64; 4]) {
        self.emit(Draw::Fill(self.rect(rect), color.map(|v| v as f32)));
    }

    pub fn text(&self, x: f64, y: f64, size: f64, color: [f64; 4], text: &str) {
        self.emit(Draw::Text(
            [
                (self.x + x * self.scale) as f32,
                (self.y + y * self.scale) as f32,
            ],
            (size * self.scale) as f32,
            color.map(|v| v as f32),
            text.to_owned(),
        ));
    }

    pub fn text_wrapped(&self, rect: [f64; 4], size: f64, color: [f64; 4], text: &str) {
        for_wrapped_text_line(rect, size, text, |x, y, line| {
            self.text(x, y, size, color, line)
        });
    }

    pub fn menu_text(&self, x: f64, y: f64, text: &str, light: bool) {
        let v = if light { 0.94 } else { 0.05 };
        self.text(x, y, 18., [v, v, if light { 0.80 } else { 0.08 }, 1.], text);
    }

    pub fn system_text(&self, x: f64, y: f64, text: &str, light: bool) {
        self.text(
            x,
            y,
            18.,
            if light {
                [0.94, 0.94, 0.80, 1.]
            } else {
                [1., 0.984, 0.122, 1.]
            },
            text,
        );
    }

    pub fn small_text(&self, x: f64, y: f64, text: &str) {
        self.text(x, y, 16., [0.047, 0.122, 0., 1.], text);
    }

    // Record only clipped subtrees, so callbacks own their data without
    // extending scoped Rust borrows across the COM boundary.
    pub fn clip(&self, rect: [f64; 4], paint: impl FnOnce(&Self)) {
        let commands = self.capture(paint);
        self.emit(Draw::Clip(self.rect(rect), commands.into()));
    }

    pub fn defer(&self, paint: impl FnOnce(&Self)) -> DeferredDraw<'_, 'a> {
        DeferredDraw {
            canvas: self,
            commands: self.capture(paint),
        }
    }

    pub(super) fn record_component(
        &self,
        [x, y]: [f64; 2],
        paint: impl FnOnce(&Self),
    ) -> RecordedPaint {
        let local = Self {
            x: -x,
            y: -y,
            scale: 1.,
            ..self.clone()
        };
        RecordedPaint(local.capture(paint).into())
    }

    fn capture(&self, paint: impl FnOnce(&Self)) -> Vec<Draw> {
        let pending = Rc::new(RefCell::new(Vec::new()));
        let child = Self {
            pending: Some(pending.clone()),
            ..self.clone()
        };
        paint(&child);
        std::mem::take(&mut *pending.borrow_mut())
    }

    fn rect(&self, [x0, y0, x1, y1]: [f64; 4]) -> [f32; 4] {
        [
            (self.x + x0 * self.scale) as f32,
            (self.y + y0 * self.scale) as f32,
            (self.x + x1 * self.scale) as f32,
            (self.y + y1 * self.scale) as f32,
        ]
    }

    fn emit(&self, draw: Draw) {
        if let Some(pending) = &self.pending {
            pending.borrow_mut().push(draw);
        } else {
            draw.paint(self.ui, PaintTransform::IDENTITY);
        }
    }
}

pub(super) struct DeferredDraw<'canvas, 'ui> {
    canvas: &'canvas Canvas<'ui>,
    commands: Vec<Draw>,
}

impl DeferredDraw<'_, '_> {
    pub(super) fn paint(self) {
        for command in self.commands {
            self.canvas.emit(command);
        }
    }
}

pub(super) struct RecordedPaint(Rc<[Draw]>);

impl RecordedPaint {
    pub fn submit(&self, canvas: &Canvas, context: UiPaintContext) {
        canvas.emit(Draw::Component(
            PaintTransform {
                origin: [context.bounds.x, context.bounds.y],
                scale: context.scale,
            },
            self.0.clone(),
        ));
    }
}

#[derive(Clone, Copy)]
struct PaintTransform {
    origin: [f32; 2],
    scale: [f32; 2],
}

impl PaintTransform {
    const IDENTITY: Self = Self {
        origin: [0.; 2],
        scale: [1.; 2],
    };

    fn point(self, [x, y]: [f32; 2]) -> [f32; 2] {
        [
            (f64::from(self.origin[0]) + f64::from(x) * f64::from(self.scale[0])) as f32,
            (f64::from(self.origin[1]) + f64::from(y) * f64::from(self.scale[1])) as f32,
        ]
    }

    fn rect(self, [x0, y0, x1, y1]: [f32; 4]) -> [f32; 4] {
        let [x0, y0] = self.point([x0, y0]);
        let [x1, y1] = self.point([x1, y1]);
        [x0, y0, x1, y1]
    }

    fn then(self, local: Self) -> Self {
        Self {
            origin: self.point(local.origin),
            scale: [
                self.scale[0] * local.scale[0],
                self.scale[1] * local.scale[1],
            ],
        }
    }
}

enum Draw {
    Image(i32, [f32; 4], [f32; 4], Option<ComRc<ISprite>>),
    Additive(ComRc<ISprite>, [f32; 4]),
    Tinted(i32, [f32; 4], [f32; 4], [f32; 4], Option<ComRc<ISprite>>),
    Text([f32; 2], f32, [f32; 4], String),
    Fill([f32; 4], [f32; 4]),
    Clip([f32; 4], Rc<[Draw]>),
    Component(PaintTransform, Rc<[Draw]>),
}

impl Draw {
    fn paint(&self, ui: &ComRc<IUiHost>, transform: PaintTransform) {
        match self {
            Self::Image(id, bounds, [u0, v0, u1, v1], _owner) => {
                let [x0, y0, x1, y1] = transform.rect(*bounds);
                ui.image_rect(*id, x0, y0, x1, y1, *u0, *v0, *u1, *v1)
            }
            Self::Additive(sprite, bounds) => {
                let [x0, y0, x1, y1] = transform.rect(*bounds);
                ui.image_rect_additive(
                    sprite.com_id(),
                    x0,
                    y0,
                    x1,
                    y1,
                    sprite.u0(),
                    sprite.v0(),
                    sprite.u1(),
                    sprite.v1(),
                    1.,
                    1.,
                    1.,
                    1.,
                );
            }
            Self::Tinted(id, bounds, [u0, v0, u1, v1], [r, g, b, a], _owner) => {
                let [x0, y0, x1, y1] = transform.rect(*bounds);
                ui.image_rect_tinted(*id, x0, y0, x1, y1, *u0, *v0, *u1, *v1, *r, *g, *b, *a)
            }
            Self::Text(origin, size, [r, g, b, a], text) => {
                let [x, y] = transform.point(*origin);
                ui.text_at_size(x, y, *size * transform.scale[1], *r, *g, *b, *a, text)
            }
            Self::Fill(bounds, [r, g, b, a]) => {
                let [x0, y0, x1, y1] = transform.rect(*bounds);
                ui.fill_rect(x0, y0, x1, y1, *r, *g, *b, *a)
            }
            Self::Clip(bounds, commands) => {
                let [x0, y0, x1, y1] = transform.rect(*bounds);
                ui.clip_rect(
                    x0,
                    y0,
                    x1,
                    y1,
                    ComRc::from_object(Pal3UiPaint {
                        ui: ui.clone(),
                        commands: commands.clone(),
                        transform,
                    }),
                );
            }
            Self::Component(local, commands) => {
                let transform = transform.then(*local);
                for command in commands.iter() {
                    command.paint(ui, transform);
                }
            }
        }
    }
}

struct Pal3UiPaint {
    ui: ComRc<IUiHost>,
    commands: Rc<[Draw]>,
    transform: PaintTransform,
}

ComObject_Pal3UiPaint!(super::Pal3UiPaint);

impl IActionImpl for Pal3UiPaint {
    fn invoke(&self) {
        for command in self.commands.iter() {
            command.paint(&self.ui, self.transform);
        }
    }
}

pub(super) fn inside(mx: f64, my: f64, x: f64, y: f64, w: f64, h: f64) -> bool {
    mx >= x && my >= y && mx < x + w && my < y + h
}

pub(super) fn variant(over: bool, down: bool) -> &'static str {
    if over && down {
        "2"
    } else if over {
        "1"
    } else {
        "0"
    }
}

pub(super) fn for_wrapped_text_line(
    [x0, y0, x1, y1]: [f64; 4],
    size: f64,
    text: &str,
    mut line_at: impl FnMut(f64, f64, &str),
) {
    let max_cols = (((x1 - x0) / (size * 0.95)).floor() as usize).max(6);
    let line_height = size + 4.;
    let mut y = y0;
    for paragraph in text.lines() {
        let mut line = String::new();
        let mut count = 0usize;
        for ch in paragraph.chars() {
            let weight = if ch.is_ascii() { 1 } else { 2 };
            if count + weight > max_cols * 2 && !line.is_empty() {
                if y + size <= y1 {
                    line_at(x0, y, &line);
                }
                y += line_height;
                line.clear();
                count = 0;
            }
            line.push(ch);
            count += weight;
        }
        if !line.is_empty() && y + size <= y1 {
            line_at(x0, y, &line);
            y += line_height;
        }
    }
}

pub(super) fn button(held: &mut i32, id: i32, over: bool, press: bool, release: bool) -> bool {
    if press && over {
        *held = id;
    }
    release && over && *held == id
}

#[derive(Clone, Copy)]
pub(super) struct Pointer {
    pub x: f64,
    pub y: f64,
    pub press: bool,
    pub release: bool,
    pub down: bool,
}

impl Pointer {
    pub fn over(self, x: f64, y: f64, w: f64, h: f64) -> bool {
        inside(self.x, self.y, x, y, w, h)
    }

    pub fn button(self, held: &mut i32, id: i32, over: bool) -> bool {
        button(held, id, over, self.press, self.release)
    }
}

pub(super) fn two(n: i32) -> String {
    if n < 10 {
        format!("0{n}")
    } else {
        n.to_string()
    }
}
