use std::{cell::Cell, collections::HashMap};

use common::store_ext::StoreExt2;
use radiance::ui::{UiCursor, UiDrawLayer, UiEvent, UiRect, UiSprite, UiSurface};

use super::Pal5ScriptContext;
pub(super) use crate::openpal5::dialogs::difficulty::{Difficulty, DifficultyDialog as Picker};

struct PickerSurface<'a> {
    surface: &'a dyn UiSurface,
    pictures: &'a HashMap<u32, UiSprite>,
    missing: Cell<Option<u32>>,
}

impl UiSurface for PickerSurface<'_> {
    fn draw_symbol(&self, id: u32, rect: UiRect) {
        if let Some(&sprite) = self.pictures.get(&id) {
            self.surface.draw_sprite(sprite, rect);
        } else {
            self.missing.set(Some(id.saturating_add(1)));
        }
    }

    fn dpi_scale(&self) -> f32 {
        self.surface.dpi_scale()
    }
    fn delta_time(&self) -> f32 {
        self.surface.delta_time()
    }
    fn draw_sprite(&self, sprite: UiSprite, rect: UiRect) {
        self.surface.draw_sprite(sprite, rect);
    }
    fn draw_rect_filled(&self, rect: UiRect, color: [f32; 4], rounding: f32) {
        self.surface.draw_rect_filled(rect, color, rounding);
    }
    fn draw_texture(&self, texture: i32, rect: UiRect) {
        self.surface.draw_texture(texture, rect);
    }
    fn clip_rect(&self, rect: UiRect, body: &mut dyn FnMut()) {
        self.surface.clip_rect(rect, body);
    }
    fn text_width(&self, size: f32, text: &str) -> f32 {
        self.surface.text_width(size, text)
    }
    fn text_height(&self, size: f32, width: f32, text: &str) -> f32 {
        self.surface.text_height(size, width, text)
    }
    fn draw_text(&self, x: f32, y: f32, size: f32, width: f32, color: [f32; 4], text: &str) {
        self.surface.draw_text(x, y, size, width, color, text);
    }
}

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
        let vfs = self.asset_loader.vfs();
        let factory = self.component_factory.as_ref();
        let mut sprites = Vec::new();
        let pictures = picker
            .picture_ids()
            .into_iter()
            .filter_map(|id| {
                self.ui_atlas
                    .bind_sprite(vfs, factory, id.saturating_add(1), &mut sprites)
                    .map(|sprite| (id, sprite))
            })
            .collect();
        let (events, missing) =
            self.ui
                .with_sprite_table_surface(UiDrawLayer::Foreground, 0., &sprites, |surface| {
                    let surface = PickerSurface {
                        surface,
                        pictures: &pictures,
                        missing: Cell::new(None),
                    };
                    let events = picker.present(&surface, display, frame_input.pointer);
                    (events, surface.missing.get())
                });
        if let Some(picture) = missing {
            log::error!("PAL5Q: missing difficulty picker sprite {picture}");
            self.mark_finished();
            return;
        }
        let sound = events.iter().rev().find_map(|event| match event {
            UiEvent::SoundRequested { sound_id } if *sound_id != 0 => Some(*sound_id),
            _ => None,
        });
        if let Some(selected) = picker.settle(events) {
            self.difficulty = selected;
            self.ui.set_mouse_cursor(None);
            log::debug!("PAL5Q: starting with {:?} difficulty", self.difficulty);
        } else {
            self.difficulty_picker = Some(picker);
        }
        if let Some(sound) = sound {
            self.global_play_sound(sound.into(), 100.0);
        }
    }
}
