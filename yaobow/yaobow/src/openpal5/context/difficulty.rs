use anyhow::{Context, Result, ensure};
use common::store_ext::StoreExt2;
use imgui::MouseButton;

use super::Pal5ScriptContext;
use crate::openpal5::start_menu::layout::{
    LayoutVariant, MenuLayout, PictureStates, Rect, absolute_rect,
};

#[cfg(test)]
#[path = "difficulty_tests.rs"]
mod tests;

#[derive(Clone, Copy, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub(super) enum Difficulty {
    Easy = 1,
    #[default]
    Normal = 2,
    Hard = 3,
}

const MODES: [Difficulty; 3] = [Difficulty::Easy, Difficulty::Normal, Difficulty::Hard];
const START: usize = MODES.len();

struct Button {
    rect: Rect,
    pictures: PictureStates,
    sound: u32,
}

pub(super) struct Picker {
    canvas: Rect,
    panel: Rect,
    panel_picture: u32,
    buttons: [Button; 4],
    selected: Difficulty,
    pressed: Option<usize>,
}

impl Picker {
    fn path(display: [f32; 2]) -> &'static str {
        match MenuLayout::for_display(display[0], display[1]) {
            LayoutVariant::Standard => "/UI/ModeDlg1280.xml",
            LayoutVariant::Widescreen => "/UI/ModeDlg1440.xml",
        }
    }

    fn parse(bytes: &[u8]) -> Result<Self> {
        let doc = roxmltree::Document::parse(std::str::from_utf8(bytes)?)?;
        let root = doc
            .descendants()
            .find(|node| node.has_tag_name("Plane"))
            .context("missing mode dialog canvas")?;
        let panel = root
            .children()
            .find(|node| node.has_tag_name("Label"))
            .context("missing mode dialog panel")?;
        let number = |node: roxmltree::Node<'_, '_>, attr| -> Result<u32> {
            Ok(node
                .attribute(attr)
                .with_context(|| format!("missing {attr} on {}", node.tag_name().name()))?
                .parse()?)
        };
        let button = |name| -> Result<Button> {
            let node = panel
                .children()
                .find(|node| node.has_tag_name(name))
                .with_context(|| format!("missing mode dialog button {name}"))?;
            Ok(Button {
                rect: absolute_rect(&node, &root)?,
                pictures: PictureStates {
                    normal: number(node, "NormalPic")?,
                    hover: number(node, "MouseOnPic")?,
                    down: number(node, "MouseDownPic")?,
                    disabled: number(node, "DisablePic")?,
                },
                sound: number(node, "DownSound")?,
            })
        };
        let canvas = absolute_rect(&root, &root)?;
        ensure!(
            canvas.width > 0.0 && canvas.height > 0.0,
            "invalid mode dialog canvas"
        );
        Ok(Self {
            canvas,
            panel: absolute_rect(&panel, &root)?,
            panel_picture: number(panel, "NormalPic")?,
            buttons: [
                button("ButtonEasy")?,
                button("ButtonGeneral")?,
                button("ButtonHard")?,
                button("ButtonStart")?,
            ],
            selected: Difficulty::default(),
            pressed: None,
        })
    }

    fn fit(&self, rect: Rect, [w, h]: [f32; 2]) -> Rect {
        let scale = (w / self.canvas.width).min(h / self.canvas.height);
        rect.scaled(
            scale,
            (w - self.canvas.width * scale) * 0.5,
            (h - self.canvas.height * scale) * 0.5,
        )
    }

    fn pointer(
        &mut self,
        hit: Option<usize>,
        clicked: bool,
        released: bool,
    ) -> (Option<u32>, Option<usize>) {
        let hit = hit.filter(|&index| MODES.get(index) != Some(&self.selected));
        let sound = if clicked {
            self.pressed = hit;
            hit.map(|index| self.buttons[index].sound)
        } else {
            None
        };
        if !released {
            return (sound, None);
        }
        let pressed = self.pressed.take();
        let activated = hit.filter(|&index| pressed == Some(index));
        if let Some(&mode) = activated.and_then(|index| MODES.get(index)) {
            self.selected = mode;
        }
        (sound, activated)
    }
}

impl Pal5ScriptContext {
    pub fn global_clear_timer(&mut self) {
        // The title timers are owned by the title director and dropped on handoff.
        // The story VM doesn't schedule AddTimer callbacks yet.
        log::debug!("PAL5: ClearTimer (no active story timers)");
    }

    pub fn global_get_game_mode(&mut self) -> f64 {
        self.difficulty as i32 as f64
    }

    pub fn ui_show_model_dialog(&mut self) {
        let path = Picker::path(self.ui.ui().io().display_size);
        let picker = (|| Picker::parse(&self.asset_loader.vfs().read_to_end(path)?))();
        match picker {
            Ok(picker) => self.difficulty_picker = Some(picker),
            Err(error) => {
                log::error!("PAL5Q: cannot open difficulty picker {path}: {error:#}");
                self.mark_finished();
            }
        }
    }

    pub fn is_difficulty_picker_active(&self) -> bool {
        self.difficulty_picker.is_some()
    }

    pub(super) fn update_difficulty_picker(&mut self) {
        let Some(picker) = self.difficulty_picker.as_mut() else {
            return;
        };
        let ui = self.ui.ui();
        let display = ui.io().display_size;
        if display[0] <= 0.0 || display[1] <= 0.0 {
            return;
        }
        ui.set_mouse_cursor(Some(imgui::MouseCursor::Arrow));
        let [x, y] = ui.io().mouse_pos;
        let rects = picker
            .buttons
            .each_ref()
            .map(|button| picker.fit(button.rect, display));
        let hit = rects.iter().position(|rect| rect.contains(x, y));
        let (sound, activated) = picker.pointer(
            hit,
            ui.is_mouse_clicked(MouseButton::Left),
            ui.is_mouse_released(MouseButton::Left),
        );
        let draw = ui.get_foreground_draw_list();
        draw.add_rect([0.0, 0.0], display, [0.0, 0.0, 0.0, 1.0])
            .filled(true)
            .build();
        let mut sprite = |picture, rect: Rect| {
            self.ui_atlas.draw(
                self.asset_loader.vfs(),
                self.component_factory.as_ref(),
                &draw,
                picture,
                ([rect.x, rect.y], [rect.width, rect.height]),
                false,
            )
        };
        let mut missing = (!sprite(picker.panel_picture, picker.fit(picker.panel, display)))
            .then_some(picker.panel_picture);
        for (index, (button, rect)) in picker.buttons.iter().zip(rects).enumerate() {
            let picture = if MODES.get(index) == Some(&picker.selected) {
                button.pictures.disabled
            } else if hit != Some(index) {
                button.pictures.normal
            } else if picker.pressed == Some(index) && ui.is_mouse_down(MouseButton::Left) {
                button.pictures.down
            } else {
                button.pictures.hover
            };
            if !sprite(picture, rect) {
                missing = Some(picture);
            }
        }

        drop(draw);
        if let Some(picture) = missing {
            log::error!("PAL5Q: missing difficulty picker sprite {picture}");
            self.difficulty_picker = None;
            self.mark_finished();
            return;
        }
        if activated == Some(START) {
            self.difficulty = picker.selected;
            self.difficulty_picker = None;
            ui.set_mouse_cursor(None);
            log::debug!("PAL5Q: starting with {:?} difficulty", self.difficulty);
        }
        if let Some(sound) = sound {
            self.global_play_sound(sound.into(), 100.0);
        }
    }
}
