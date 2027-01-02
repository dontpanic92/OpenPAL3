use std::cell::{Cell, RefCell};

use common::store_ext::StoreExt2;
use radiance::ui::{UiCursor, UiDrawLayer, UiRect};
use radiance_scripting::services::ui_host::UiManagerImmediateExt;

use super::Pal5ScriptContext;
pub(super) use crate::openpal5::dialogs::difficulty::{Difficulty, DifficultyDialog as Picker};
use crate::openpal5::ui::xml::Rect;
use crate::openpal5::ui::{UiCanvas, UiPointer};

impl Pal5ScriptContext {
    pub fn global_get_game_mode(&mut self) -> f64 {
        self.difficulty as i32 as f64
    }

    pub fn ui_show_model_dialog(&mut self) {
        let path = Picker::path(self.ui.frame_input().viewport.size);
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
        let Some(mut picker) = self.difficulty_picker.take() else {
            return;
        };
        let frame_input = self.ui.frame_input();
        let display = frame_input.viewport.size;
        if display[0] <= 0.0 || display[1] <= 0.0 {
            self.difficulty_picker = Some(picker);
            return;
        }
        self.ui.set_mouse_cursor(Some(UiCursor::Arrow));
        let (mouse_pos, left_down, left_clicked) = (
            [frame_input.pointer.x, frame_input.pointer.y],
            frame_input.pointer.down,
            frame_input.pointer.clicked,
        );

        let missing = Cell::new(None);
        let sound = Cell::new(None);
        let confirmed = self.ui.with_foreground_ui_host(|host| {
            self.ui.with_surface(UiDrawLayer::Foreground, |surface| {
                surface.draw_rect_filled(
                    UiRect::new(0.0, 0.0, display[0], display[1]),
                    [0.0, 0.0, 0.0, 1.0],
                    0.0,
                );
            });
            let vfs = self.asset_loader.vfs();
            let factory = self.component_factory.as_ref();
            let atlas = RefCell::new(&mut self.ui_atlas);
            let draw_sprite = |id: u32, rect: Rect| {
                let pic = id.saturating_add(1);
                if !atlas.borrow_mut().draw_on_layer(
                    vfs,
                    factory,
                    &self.ui,
                    UiDrawLayer::Foreground,
                    pic,
                    ([rect.x, rect.y], [rect.width, rect.height]),
                    false,
                    [1.0; 4],
                ) {
                    missing.set(Some(pic));
                }
            };
            let play_sound = |id: u32| sound.set(Some(id));
            let canvas = UiCanvas::new(host, &draw_sprite, &play_sound);
            picker.render(
                &canvas,
                display,
                UiPointer::new(mouse_pos, left_down, left_clicked),
            )
        });
        let Some(confirmed) = confirmed else {
            log::error!("PAL5Q: difficulty picker UI host has no texture resolver");
            self.difficulty_picker = Some(picker);
            return;
        };

        if let Some(picture) = missing.get() {
            log::error!("PAL5Q: missing difficulty picker sprite {picture}");
            self.mark_finished();
            return;
        }
        if let Some(selected) = confirmed {
            self.difficulty = selected;
            self.ui.set_mouse_cursor(None);
            log::debug!("PAL5Q: starting with {:?} difficulty", self.difficulty);
        } else {
            self.difficulty_picker = Some(picker);
        }
        if let Some(sound) = sound.get() {
            self.global_play_sound(sound.into(), 100.0);
        }
    }
}
