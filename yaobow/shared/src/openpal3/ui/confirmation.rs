use crosscom::ComRc;
use radiance::ui::{CaptionStyle, ControlKind, UiNode, UiRect, UiTree};
use radiance_scripting::comdef::services::ISprite;

use super::{
    canvas::{button_visuals, sprite_visual},
    save_font::{NATIVE_SIZE, bitmap_lines, bitmap_text_width},
};

pub(super) const PROMPT_ART: &str = "ui/GameMainUI/MUIDialog/Normal";
pub(super) const YES: u32 = 3;
pub(super) const NO: u32 = 4;

pub(super) struct ConfirmationLayout {
    pub panel: [f64; 4],
    pub answers: [[f64; 4]; 2],
    pub text_rect: [f64; 4],
    pub text_color: [f32; 4],
    pub center_text: bool,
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

    pub fn build(&self, layout: ConfirmationLayout, text: &str) -> UiTree {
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
        let mut left = x;
        bitmap_lines(text, NATIVE_SIZE, wrap_width, |line| {
            let top = y;
            y += font_height;
            let line_left = std::mem::replace(&mut left, layout.text_rect[0]);
            if line.is_empty() || top + font_height > bottom {
                return;
            }
            let mut label = UiNode::new(
                5 + panel.children.len() as u32,
                "message_line",
                rect([line_left, top, right, top + font_height], panel_origin),
                ControlKind::Static,
            );
            label.set_caption(Some(line.to_owned()));
            label.caption_style = CaptionStyle {
                font_size: NATIVE_SIZE,
                color: layout.text_color,
                ..Default::default()
            };
            panel.children.push(label);
        });
        for (i, (id, name)) in [(YES, "yes"), (NO, "no")].into_iter().enumerate() {
            let mut button = UiNode::new(
                id,
                name,
                rect(layout.answers[i], panel_origin),
                ControlKind::Button {
                    hover_sound: None,
                    click_sound: None,
                    selected: false,
                },
            );
            button.set_state_visuals(Some(button_visuals(&self.answers[i])));
            button.press_visual_requires_hover = true;
            panel.children.push(button);
        }
        UiTree::from_roots(vec![panel])
    }
}

fn rect([x, y, right, bottom]: [f64; 4], [ox, oy]: [f64; 2]) -> UiRect {
    UiRect::new(
        (x - ox) as f32,
        (y - oy) as f32,
        (right - x) as f32,
        (bottom - y) as f32,
    )
}
