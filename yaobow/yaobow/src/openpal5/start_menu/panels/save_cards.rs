use super::*;

// PlaneSLContent from both OptionDlg variants is attached to ButtonLoadContent.
const ROWS: i32 = 4;
const AUTO_LABEL: u32 = 2777;
const DIGIT_ZERO: u32 = 2530;
const LABEL_FONT_SIZE: f32 = 20.0;

const fn states(first: u32) -> PictureStates {
    PictureStates {
        normal: first,
        hover: first + 1,
        down: first + 2,
        disabled: first + 3,
    }
}

const SCROLLBAR: Scrollbar = Scrollbar {
    up: states(2315),
    thumb: states(2323),
    down: states(2319),
    end_size: 30.0,
    thumb_size: 30.0,
};

pub(super) fn picture_ids() -> impl Iterator<Item = u32> {
    (2526..=2539).chain(2315..=2326).chain([AUTO_LABEL])
}

fn last_slot(saves: &[SaveSlot]) -> i32 {
    // The title previously exposed slot 100; keep it reachable if it exists.
    if saves.iter().any(|save| save.slot == 100) {
        100
    } else {
        99
    }
}

fn visible_slots(scroll: f32, last: i32) -> std::ops::Range<i32> {
    let first = (scroll as i32).clamp(0, last + 1 - ROWS);
    first..first + ROWS
}

fn play_time_label(seconds: Option<f32>) -> Option<String> {
    let seconds = seconds.filter(|seconds| seconds.is_finite() && *seconds >= 0.0)? as u64;
    Some(format!(
        "{:02} : {:02} : {:02}",
        seconds / 3600,
        seconds / 60 % 60,
        seconds % 60
    ))
}

fn save_card_caption_geometry(rect: Rect, scale: f32, dpi: f32) -> (Rect, f32) {
    let size = caption_pixel_size(LABEL_FONT_SIZE * scale, dpi);
    let inset_pixels = ((rect.height * dpi).floor() - (size * dpi).round()).max(0.0);
    let inset = (inset_pixels * 0.5).floor() / dpi;
    (
        Rect {
            y: rect.y + inset,
            height: rect.height - inset,
            ..rect
        },
        size,
    )
}

impl Pal5StartMenuDirector {
    fn draw_save_card_caption(&self, rect: Rect, text: &str, scale: f32) {
        let (rect, size) = save_card_caption_geometry(rect, scale, self.ui.dpi_scale());
        self.draw_panel_text(rect, text, size, false, 0.0, Some([1.0; 4]));
    }

    pub(super) fn render_save_cards(
        &self,
        ui: &ComRc<IUiHost>,
        rect: Rect,
        scale: f32,
        pointer: &mut Pointer,
        state: &mut PanelState,
        controller_step: i32,
    ) {
        let fit = |x, y, width, height| {
            Rect {
                x,
                y,
                width,
                height,
            }
            .scaled(scale, rect.x, rect.y)
        };
        let slots = self.save_slots.borrow();
        let last = last_slot(&slots);
        let max = (last + 1 - ROWS) as f32;
        state.scroll = (state.scroll + controller_step as f32).clamp(0.0, max);
        self.panel_scrollbar(
            ui,
            fit(599.0, 10.0, 30.0, 337.0),
            SCROLLBAR,
            scale,
            state,
            pointer,
            max,
            [1.0, ROWS as f32],
            1210,
        );
        for (row, slot) in visible_slots(state.scroll, last).enumerate() {
            let top = 13.0 + row as f32 * 84.0;
            let card = fit(0.0, top, 582.0, 78.0);
            let entry = slots.iter().find(|entry| entry.slot == slot);
            pointer.button(card, Target::Load(slot), entry.is_some(), 0);
            let normal = if slot == 0 { 2526 } else { 2528 };
            self.draw_sprite_id(ui, normal + u32::from(pointer.over(card)), card);
            if slot == 0 {
                self.draw_sprite_id(ui, AUTO_LABEL, fit(23.0, top + 24.0, 38.0, 27.0));
            } else {
                for (column, digit) in format!("{slot:02}").bytes().enumerate() {
                    self.draw_sprite_id(
                        ui,
                        DIGIT_ZERO + u32::from(digit - b'0'),
                        fit(23.0 + column as f32 * 16.0, top + 24.0, 15.0, 27.0),
                    );
                }
            }
            if let Some(entry) = entry {
                for (column, &portrait) in entry.portraits.iter().enumerate() {
                    if let Some(id) = portrait {
                        self.draw_sprite_id(
                            ui,
                            id,
                            fit(67.0 + column as f32 * 62.0, top + 7.0, 50.0, 60.0),
                        );
                    }
                }
                self.draw_save_card_caption(
                    fit(332.0, top + 12.0, 155.0, 26.0),
                    &entry.summary,
                    scale,
                );
                if let Some(time) = play_time_label(entry.play_time_seconds) {
                    self.draw_save_card_caption(fit(332.0, top + 39.0, 150.0, 26.0), &time, scale);
                }
                if let Some(thumbnail) = &entry.thumbnail {
                    let screen = fit(489.0, top + 10.0, 80.0, 60.0);
                    ui.image_rect(
                        thumbnail.com_id(),
                        screen.x,
                        screen.y,
                        screen.x + screen.width,
                        screen.y + screen.height,
                        0.0,
                        0.0,
                        1.0,
                        1.0,
                    );
                }
            }
        }
    }

    pub(super) fn render_load_confirmation(
        &self,
        ui: &ComRc<IUiHost>,
        panel: &MenuPanel,
        fit: impl Fn(Rect) -> Rect,
        scale: f32,
        pointer: &mut Pointer,
    ) {
        self.draw_sprite_id(ui, panel.picture, fit(panel.rect));
        for control in &panel.controls {
            let rect = fit(control.rect);
            let target = match control.name.as_str() {
                "ButtonOK" => Target::ConfirmLoad,
                "ButtonCancel" => Target::CancelLoad,
                "LabelInfo" => {
                    let text = self
                        .music_gallery
                        .as_ref()
                        .and_then(|gallery| gallery.system_label(33))
                        .unwrap_or("你确定要\\1\\2c35f3ff|读取\\1\\2cffffff|吗?");
                    self.draw_load_prompt(rect, text, control.text_size * scale);
                    continue;
                }
                _ => continue,
            };
            if let Some(pictures) = control.pictures {
                let hovered =
                    self.panel_button(pointer, rect, target, control.enabled, control.down_sound);
                self.draw_sprite_id(
                    ui,
                    pointer.picture(pictures, control.enabled, hovered, target),
                    rect,
                );
            }
        }
    }

    fn draw_load_prompt(&self, rect: Rect, text: &str, size: f32) {
        let raw = self.ui.ui();
        let _font = radiance::imgui::native_game_font().map(|(id, _)| raw.push_font(id));
        let mut parts = text.split("\\1\\2c");
        let first = parts.next().unwrap_or_default();
        let runs = std::iter::once((first, [1.0; 4])).chain(parts.filter_map(|part| {
            let (rgb, text) = part.split_once('|')?;
            let [_, r, g, b] = u32::from_str_radix(rgb, 16).ok()?.to_be_bytes();
            Some((
                text,
                [r.into(), g.into(), b.into(), 255.0].map(|c| c / 255.0),
            ))
        }));
        let width = |text| text_bounds(text, size, 0.0).x;
        let total_width: f32 = runs.clone().map(|(text, _)| width(text)).sum();
        let mut x = rect.x + (rect.width - total_width) * 0.5;
        let y = rect.y + (rect.height - size) * 0.5;
        for (text, color) in runs {
            let run_width = width(text);
            self.draw_panel_text(
                Rect {
                    x,
                    y,
                    width: rect.x + rect.width - x,
                    height: size,
                },
                text,
                size,
                false,
                0.0,
                Some(color),
            );
            x += run_width;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn save_card_caption_centers_its_line_in_framebuffer_pixels() {
        let label = Rect {
            x: 332.0,
            y: 12.0,
            width: 155.0,
            height: 26.0,
        };
        for (scale, dpi, line_height, top_padding) in [
            (1.0, 1.0, 20.0, 3.0),
            (0.8, 1.0, 16.0, 2.0),
            (0.8, 1.5, 24.0, 3.0),
        ] {
            let rect = label.scaled(scale, 0.0, 0.0);
            let (draw, size) = save_card_caption_geometry(rect, scale, dpi);
            assert_eq!(size * dpi, line_height);
            assert!(((draw.y - rect.y) * dpi - top_padding).abs() < 0.0001);
            assert!((draw.y + draw.height - rect.y - rect.height).abs() < 0.0001);
        }
    }

    #[test]
    fn prequel_save_viewport_starts_with_auto_and_stops_at_99() {
        let last = last_slot(&[]);
        assert_eq!(visible_slots(0.0, last), 0..4);
        assert_eq!(visible_slots(1.0, last), 1..5);
        assert_eq!(visible_slots(5.0, last), 5..9);
        assert_eq!(visible_slots(100.0, last), 96..100);
    }

    #[test]
    fn prequel_save_viewport_keeps_existing_slot_100_reachable() {
        let last = last_slot(&[SaveSlot {
            slot: 100,
            summary: String::new(),
            play_time_seconds: None,
            portraits: [None; 4],
            thumbnail: None,
        }]);
        assert_eq!(visible_slots(100.0, last), 97..101);
    }

    #[test]
    fn saved_play_time_uses_whole_seconds_without_wrapping_hours() {
        for (seconds, expected) in [
            (59.99, "00 : 00 : 59"),
            (60.0, "00 : 01 : 00"),
            (3600.0, "01 : 00 : 00"),
            (3723.75, "01 : 02 : 03"),
            (360_000.0, "100 : 00 : 00"),
        ] {
            assert_eq!(play_time_label(Some(seconds)).as_deref(), Some(expected));
        }
        assert_eq!(play_time_label(None), None);
        assert_eq!(play_time_label(Some(-1.0)), None);
    }
}
