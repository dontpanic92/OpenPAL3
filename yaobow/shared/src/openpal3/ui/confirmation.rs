use crosscom::ComRc;
use radiance::ui::{
    CaptionStyle, ControlKind, UiEvent, UiLayerInspection, UiNode, UiPointer, UiRect, UiSurface,
    UiTree, UiTreeFrame, UiTreeId,
};
use radiance_scripting::comdef::services::ISprite;

use super::{
    canvas::{Canvas, Pointer, sprite_button, sprite_visual},
    save_font::{BitmapTextSurface, NATIVE_SIZE, SaveFont, bitmap_lines, bitmap_text_width},
};

pub(super) const PROMPT_ART: &str = "ui/GameMainUI/MUIDialog/Normal";
pub(super) const YES: u32 = 3;
pub(super) const NO: u32 = 4;
pub(super) const ANSWERS: [u32; 2] = [YES, NO];

#[derive(Clone, Copy)]
pub(super) struct ConfirmationLayout {
    pub panel: [f64; 4],
    pub answers: [[f64; 4]; 2],
    pub text_rect: [f64; 4],
    pub text_color: [f32; 4],
    pub center_text: bool,
    pub fallback_size: f32,
}

pub(super) struct ConfirmationArt {
    background: Option<ComRc<ISprite>>,
    answers: [[Option<ComRc<ISprite>>; 3]; 2],
}

impl ConfirmationArt {
    pub fn load(load: impl Fn(&str) -> Option<ComRc<ISprite>>) -> Self {
        Self {
            background: load(&format!("{PROMPT_ART}/DlgBackground.tga")),
            answers: ["Yes", "No"]
                .map(|name| std::array::from_fn(|i| load(&format!("{PROMPT_ART}/{name}{i}.tga")))),
        }
    }

    pub fn build(&self, layout: ConfirmationLayout, text: &str, bitmap: bool) -> UiTree {
        let panel_origin = [layout.panel[0], layout.panel[1]];
        let mut panel = UiNode::new(
            0,
            "confirmation",
            rect(layout.panel, [0.; 2]),
            ControlKind::Panel,
        );
        panel.set_visual(sprite_visual(&self.background));
        let [mut x, mut y, right, bottom] = layout.text_rect;
        let font_height = f64::from(NATIVE_SIZE);
        let wrap_width = (right - x) as f32;
        if layout.center_text {
            let width = f64::from(bitmap_text_width(NATIVE_SIZE, text));
            x += ((right - x - width) * 0.5).trunc();
            y += ((bottom - y - font_height) * 0.5).trunc();
        }
        let mut add_label = |line: &str, bounds, font_size| {
            let mut label = UiNode::new(
                5 + panel.children.len() as u32,
                "message_line",
                rect(bounds, panel_origin),
                ControlKind::Static,
            );
            label.set_caption(Some(line.to_owned()));
            label.caption_style = CaptionStyle {
                font_size,
                color: layout.text_color,
                ..Default::default()
            };
            panel.children.push(label);
        };
        if bitmap {
            let mut left = x;
            bitmap_lines(text, NATIVE_SIZE, wrap_width, |line| {
                let top = y;
                y += font_height;
                let line_left = std::mem::replace(&mut left, layout.text_rect[0]);
                if !line.is_empty() && top + font_height <= bottom {
                    add_label(
                        line,
                        [line_left, top, right, top + font_height],
                        NATIVE_SIZE,
                    );
                }
            });
        } else {
            add_label(text, [x, y, right, bottom], layout.fallback_size);
        }
        for (i, (id, name)) in [(YES, "yes"), (NO, "no")].into_iter().enumerate() {
            panel.children.push(sprite_button(
                id,
                name,
                rect(layout.answers[i], panel_origin),
                &self.answers[i],
            ));
        }
        UiTree::from_roots(vec![panel])
    }
}

#[derive(Default)]
pub(super) struct ConfirmationDialog(Option<(UiTree, ConfirmationArt)>);

pub(super) struct PreparedConfirmation<'a> {
    tree: &'a UiTree,
    frame: UiTreeFrame,
    font: Option<&'a SaveFont>,
    clip: UiRect,
}

impl PreparedConfirmation<'_> {
    pub fn present(&self, canvas: &Canvas, mut inspection: Option<&mut UiLayerInspection>) {
        with_surface(canvas, self.font, |surface| {
            surface.clip_rect(self.clip, &mut || {
                if let Some(layer) = inspection.take() {
                    layer.present_tree(UiTreeId(1), surface, self.tree, &self.frame, None);
                } else {
                    self.tree.paint_frame(surface, &self.frame);
                }
            });
        });
    }
}

fn with_surface<T>(
    canvas: &Canvas,
    font: Option<&SaveFont>,
    f: impl FnOnce(&dyn UiSurface) -> T,
) -> T {
    let bitmap = font.map(|font| BitmapTextSurface {
        host: canvas.ui,
        font,
    });
    f(bitmap
        .as_ref()
        .map_or(canvas.ui as &dyn UiSurface, |surface| surface))
}

pub(super) fn shortcut(yes: bool, no: bool) -> Option<bool> {
    yes.then_some(true).or(no.then_some(false))
}

#[derive(Clone, Copy)]
pub(super) struct ConfirmationInput(bool, Option<bool>);

impl ConfirmationInput {
    pub fn gated(ready: bool, shortcut: Option<bool>) -> Self {
        Self(ready && shortcut.is_none(), shortcut.filter(|_| ready))
    }

    pub fn block_pointer(self, blocked: bool) -> Self {
        Self(self.0 && !blocked, self.1)
    }

    pub fn prefer(ready: bool, answer: Option<bool>, yes_wins: bool) -> Self {
        // A winning shortcut disables pointer input; otherwise a captured click wins.
        Self(ready && answer != Some(yes_wins), answer.filter(|_| ready))
    }
}

impl ConfirmationDialog {
    pub fn reset(&mut self) {
        self.0 = None;
    }

    pub fn standard(
        &mut self,
        canvas: &Canvas,
        font: Option<&SaveFont>,
        text: &str,
        pointer: Pointer,
        input: ConfirmationInput,
    ) -> Option<bool> {
        let (prepared, answer) = self.prepare_standard(canvas, font, text, pointer, input);
        prepared.present(canvas, None);
        if answer.is_some()
            && let Some((tree, _)) = &mut self.0
        {
            tree.reset_pointer();
        }
        answer
    }

    pub fn prepare_standard<'a>(
        &'a mut self,
        canvas: &Canvas,
        font: Option<&'a SaveFont>,
        text: &str,
        pointer: Pointer,
        input: ConfirmationInput,
    ) -> (PreparedConfirmation<'a>, Option<bool>) {
        let inset = if font.is_some() { 8. } else { 6. };
        let (prepared, events) = self.prepare(
            canvas,
            font,
            ConfirmationLayout {
                panel: [250., 200., 558., 309.],
                answers: [[276., 277., 366., 303.], [442., 277., 532., 303.]],
                text_rect: [250. + inset, 200. + inset, 558. - inset, 309. - inset],
                text_color: [219. / 255., 219. / 255., 0., 1.],
                center_text: false,
                fallback_size: 18.,
            },
            text,
            pointer,
            input,
            || ConfirmationArt::load(|path| canvas.atlas.and_then(|atlas| atlas.sprite(path))),
        );
        (prepared, clicked_button(events).map(|id| id == YES))
    }

    pub fn render(
        &mut self,
        canvas: &Canvas,
        font: Option<&SaveFont>,
        layout: ConfirmationLayout,
        text: &str,
        pointer: Pointer,
        input: ConfirmationInput,
        load: impl FnOnce() -> ConfirmationArt,
    ) -> Option<bool> {
        let (prepared, events) = self.prepare(canvas, font, layout, text, pointer, input, load);
        with_surface(canvas, font, |surface| {
            for event in &events {
                if let UiEvent::SoundRequested { sound_id } = event {
                    surface.play_sound(*sound_id);
                }
            }
        });
        prepared.present(canvas, None);
        let answer = clicked_button(events).map(|id| id == YES);
        if answer.is_some()
            && let Some((tree, _)) = &mut self.0
        {
            tree.reset_pointer();
        }
        answer
    }

    fn prepare<'a>(
        &'a mut self,
        canvas: &Canvas,
        font: Option<&'a SaveFont>,
        layout: ConfirmationLayout,
        text: &str,
        pointer: Pointer,
        ConfirmationInput(pointer_active, key): ConfirmationInput,
        load: impl FnOnce() -> ConfirmationArt,
    ) -> (PreparedConfirmation<'a>, Vec<UiEvent>) {
        let (tree, _) = self.0.get_or_insert_with(|| {
            let art = load();
            (art.build(layout, text, font.is_some()), art)
        });
        if !pointer_active {
            tree.reset_pointer();
        }
        let origin = [canvas.x as f32, canvas.y as f32];
        let scale = canvas.scale as f32;
        let pointer = UiPointer {
            x: (canvas.x + pointer.x * canvas.scale) as f32,
            y: (canvas.y + pointer.y * canvas.scale) as f32,
            clicked: pointer_active && pointer.press,
            released: pointer_active && pointer.release,
            down: pointer.down,
            ..Default::default()
        };
        let clip = UiRect::new(origin[0], origin[1], 800. * scale, 600. * scale);
        let (frame, events) = with_surface(canvas, font, |surface| {
            tree.update_frame(surface, origin, [scale; 2], pointer, key.map(answer_id))
        });
        (
            PreparedConfirmation {
                tree,
                frame,
                font,
                clip,
            },
            events,
        )
    }
}

pub(super) fn answer_id(yes: bool) -> u32 {
    if yes { YES } else { NO }
}

pub(super) fn pick_button(
    tree: &mut UiTree,
    surface: &dyn UiSurface,
    origin: [f32; 2],
    scale: f32,
    pointer: UiPointer,
    activate: Option<u32>,
) -> Option<u32> {
    clicked_button(tree.render_with_button_activation(surface, origin, scale, pointer, activate))
}

fn clicked_button(events: Vec<UiEvent>) -> Option<u32> {
    events.into_iter().find_map(|event| match event {
        UiEvent::Clicked { id, .. } => Some(id),
        _ => None,
    })
}

fn rect([x, y, right, bottom]: [f64; 4], [ox, oy]: [f64; 2]) -> UiRect {
    UiRect::new(
        (x - ox) as f32,
        (y - oy) as f32,
        (right - x) as f32,
        (bottom - y) as f32,
    )
}
