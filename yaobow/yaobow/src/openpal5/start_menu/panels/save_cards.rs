use super::*;
use layout::SaveCardLayout;

fn last_slot(saves: &[SaveSlot]) -> i32 {
    // The title previously exposed slot 100; keep it reachable if it exists.
    if saves.iter().any(|save| save.slot == 100) {
        100
    } else {
        99
    }
}

fn visible_slots(scroll: f32, last: i32, rows: i32) -> std::ops::Range<i32> {
    let first = (scroll as i32).clamp(0, (last + 1 - rows).max(0));
    first..first + rows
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

fn save_card_caption_geometry(rect: Rect, font_size: f32, scale: f32, dpi: f32) -> (Rect, f32) {
    let size = caption_pixel_size(font_size * scale, dpi);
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
    fn draw_save_card_caption(&self, rect: Rect, text: &str, font_size: f32, scale: f32) {
        let (rect, size) = save_card_caption_geometry(rect, font_size, scale, self.ui.dpi_scale());
        self.draw_panel_text(rect, text, size, false, 0.0, Some([1.0; 4]));
    }

    pub(super) fn render_save_cards(
        &self,
        ui: &ComRc<IUiHost>,
        rect: Rect,
        card_layout: &SaveCardLayout,
        scale: f32,
        pointer: &mut Pointer,
        state: &mut PanelState,
        controller_step: i32,
    ) {
        let rows = card_layout.rows.len() as i32;
        if rows == 0 {
            return;
        }
        let fit = |local: Rect| local.scaled(scale, rect.x, rect.y);
        let slots = self.save_slots.borrow();
        let last = last_slot(&slots);
        let max = (last + 1 - rows).max(0) as f32;
        state.scroll = (state.scroll + controller_step as f32).clamp(0.0, max);
        self.panel_scrollbar(
            ui,
            fit(card_layout.scrollbar_rect),
            card_layout.scrollbar,
            scale,
            state,
            pointer,
            max,
            [1.0, rows as f32],
            card_layout.scrollbar_sound,
        );
        for (row, slot) in card_layout
            .rows
            .iter()
            .zip(visible_slots(state.scroll, last, rows))
        {
            let card = fit(row.rect);
            let child = |local: Rect| {
                fit(Rect {
                    x: row.rect.x + local.x,
                    y: row.rect.y + local.y,
                    ..local
                })
            };
            let entry = slots.iter().find(|entry| entry.slot == slot);
            pointer.button(card, Target::Load(slot), entry.is_some(), 0);
            let (normal, hover) = if slot == 0 {
                (
                    card_layout.auto_normal_picture,
                    card_layout.auto_hover_picture,
                )
            } else {
                (row.normal_picture, row.hover_picture)
            };
            self.draw_sprite_id(ui, if pointer.over(card) { hover } else { normal }, card);
            if slot == 0 {
                self.draw_sprite_id(
                    ui,
                    card_layout.auto_label_picture,
                    child(card_layout.auto_label_rect),
                );
            } else {
                let digit_rects = [row.digit_high, row.digit_low];
                for (digit_rect, digit) in digit_rects.into_iter().zip(format!("{slot:02}").bytes())
                {
                    self.draw_sprite_id(
                        ui,
                        card_layout.digit_zero_picture + u32::from(digit - b'0'),
                        child(digit_rect),
                    );
                }
            }
            if let Some(entry) = entry {
                for (&portrait, portrait_rect) in entry.portraits.iter().zip(row.portraits) {
                    if let Some(id) = portrait {
                        self.draw_sprite_id(ui, id, child(portrait_rect));
                    }
                }
                self.draw_save_card_caption(
                    child(row.map_name),
                    &entry.summary,
                    row.label_font_size,
                    scale,
                );
                if let Some(time) = play_time_label(entry.play_time_seconds) {
                    self.draw_save_card_caption(
                        child(row.play_time),
                        &time,
                        row.label_font_size,
                        scale,
                    );
                }
                if let Some(thumbnail) = &entry.thumbnail {
                    let screen = child(row.thumbnail);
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
            let (draw, size) = save_card_caption_geometry(rect, 20.0, scale, dpi);
            assert_eq!(size * dpi, line_height);
            assert!(((draw.y - rect.y) * dpi - top_padding).abs() < 0.0001);
            assert!((draw.y + draw.height - rect.y - rect.height).abs() < 0.0001);
        }
    }

    #[test]
    fn prequel_save_viewport_starts_with_auto_and_stops_at_99() {
        let last = last_slot(&[]);
        assert_eq!(visible_slots(0.0, last, 4), 0..4);
        assert_eq!(visible_slots(1.0, last, 4), 1..5);
        assert_eq!(visible_slots(5.0, last, 4), 5..9);
        assert_eq!(visible_slots(100.0, last, 4), 96..100);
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
        assert_eq!(visible_slots(100.0, last, 4), 97..101);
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
