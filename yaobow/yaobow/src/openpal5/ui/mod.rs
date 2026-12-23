//! Shared OIRAMLOOK UI runtime for PAL5 / PAL5Q menus and in-game overlays:
//! XML dialog/control parsing (`xml`), reusable widgets (`widgets`), and the
//! retained hierarchical control tree (`tree`).

pub mod tree;
pub mod widgets;
pub mod xml;

use crosscom::ComRc;
use radiance::comdef::IUiHost;
use radiance::radiance::UiManager;

use self::widgets::{Pointer, draw_panel_text, draw_panel_text_lines, panel_text_height};
use self::xml::Rect;

/// Drawing and sound surface passed to generic OIRAMLOOK widgets so they do
/// not depend on any specific director (start menu, pause menu, dialog, etc.).
pub struct UiCanvas<'a> {
    pub host: Option<&'a ComRc<IUiHost>>,
    pub manager: &'a UiManager,
    pub sound_on_press: bool,
    draw_sprite_fn: &'a dyn Fn(u32, Rect),
    play_sound_fn: &'a dyn Fn(u32),
}

impl<'a> UiCanvas<'a> {
    pub fn new(
        host: &'a ComRc<IUiHost>,
        manager: &'a UiManager,
        sound_on_press: bool,
        draw_sprite_fn: &'a dyn Fn(u32, Rect),
        play_sound_fn: &'a dyn Fn(u32),
    ) -> Self {
        Self {
            host: Some(host),
            manager,
            sound_on_press,
            draw_sprite_fn,
            play_sound_fn,
        }
    }

    pub fn without_host(
        manager: &'a UiManager,
        sound_on_press: bool,
        draw_sprite_fn: &'a dyn Fn(u32, Rect),
        play_sound_fn: &'a dyn Fn(u32),
    ) -> Self {
        Self {
            host: None,
            manager,
            sound_on_press,
            draw_sprite_fn,
            play_sound_fn,
        }
    }

    pub fn dpi_scale(&self) -> f32 {
        self.manager.dpi_scale()
    }

    pub fn delta_time(&self) -> f32 {
        self.manager.ui().io().delta_time
    }

    pub fn draw_sprite(&self, id: u32, rect: Rect) {
        (self.draw_sprite_fn)(id, rect);
    }

    pub fn play_sound(&self, id: u32) {
        if id != 0 {
            (self.play_sound_fn)(id);
        }
    }

    pub fn button<T: Copy + PartialEq>(
        &self,
        pointer: &mut Pointer<T>,
        rect: Rect,
        target: T,
        enabled: bool,
        sound: u32,
    ) -> bool {
        let hovered = pointer.button(
            rect,
            target,
            enabled,
            if self.sound_on_press { 0 } else { sound },
        );
        if self.sound_on_press && hovered && pointer.clicked && sound != 0 {
            self.play_sound(sound);
        }
        hovered
    }

    pub fn text_height(&self, lines: &[&str], width: f32, size: f32) -> f32 {
        panel_text_height(self.manager, lines, width, size)
    }

    pub fn draw_text(
        &self,
        rect: Rect,
        text: &str,
        size: f32,
        centered: bool,
        scroll: f32,
        color: Option<[f32; 4]>,
    ) {
        draw_panel_text(self.manager, rect, text, size, centered, scroll, color);
    }

    pub fn draw_text_lines<'b>(
        &self,
        rect: Rect,
        lines: impl IntoIterator<Item = &'b str>,
        size: f32,
        centered: bool,
        scroll: f32,
        color: Option<[f32; 4]>,
        wrap_width: f32,
    ) {
        draw_panel_text_lines(
            self.manager,
            rect,
            lines,
            size,
            centered,
            scroll,
            color,
            wrap_width,
        );
    }
}
