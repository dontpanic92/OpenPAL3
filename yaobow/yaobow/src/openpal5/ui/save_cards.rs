//! Shared `PlaneSLContent` Save/Load card list renderer driven by
//! `OptionDlg{1280,1440}.xml` (used by both the start menu and in-game Save/Load).

use super::UiCanvas;
use super::widgets::{Pointer, ScrollState, ScrollTarget, caption_pixel_size, render_scrollbar};
use super::xml::{Rect, SaveCardLayout};

/// View data for a single occupied save slot rendered in `PlaneSLContent`.
pub struct SaveCardEntry<'a> {
    pub slot: i32,
    pub summary: &'a str,
    pub play_time_seconds: Option<f32>,
    pub portraits: [Option<u32>; 4],
    pub thumbnail_com_id: Option<i32>,
}

fn last_slot(entries: &[SaveCardEntry<'_>]) -> i32 {
    // The title previously exposed slot 100; keep it reachable if it exists.
    if entries.iter().any(|entry| entry.slot == 100) {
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

fn draw_save_card_caption(canvas: &UiCanvas, rect: Rect, text: &str, font_size: f32, scale: f32) {
    let (rect, size) = save_card_caption_geometry(rect, font_size, scale, canvas.dpi_scale());
    canvas.draw_text(rect, text, size, false, 0.0, Some([1.0; 4]));
}

#[allow(clippy::too_many_arguments)]
pub fn render_save_cards<T: Copy + PartialEq>(
    canvas: &UiCanvas,
    rect: Rect,
    card_layout: &SaveCardLayout,
    entries: &[SaveCardEntry<'_>],
    scale: f32,
    pointer: &mut Pointer<T>,
    scroll: &mut ScrollState,
    controller_step: i32,
    map_slot_target: impl Fn(i32) -> T,
    map_scroll_target: impl Fn(ScrollTarget) -> T,
    is_scrollbar_target: impl Fn(T) -> bool,
) {
    let rows = card_layout.rows.len() as i32;
    if rows == 0 {
        return;
    }
    let fit = |local: Rect| local.scaled(scale, rect.x, rect.y);
    let last = last_slot(entries);
    let max = (last + 1 - rows).max(0) as f32;
    scroll.scroll = (scroll.scroll + controller_step as f32).clamp(0.0, max);
    render_scrollbar(
        canvas,
        fit(card_layout.scrollbar_rect),
        card_layout.scrollbar,
        scale,
        scroll,
        pointer,
        max,
        [1.0, rows as f32],
        card_layout.scrollbar_sound,
        map_scroll_target,
        is_scrollbar_target,
    );
    for (row, slot) in card_layout
        .rows
        .iter()
        .zip(visible_slots(scroll.scroll, last, rows))
    {
        let card = fit(row.rect);
        let child = |local: Rect| {
            fit(Rect {
                x: row.rect.x + local.x,
                y: row.rect.y + local.y,
                ..local
            })
        };
        let entry = entries.iter().find(|entry| entry.slot == slot);
        pointer.button(card, map_slot_target(slot), entry.is_some(), 0);
        let (normal, hover) = if slot == 0 {
            (
                card_layout.auto_normal_picture,
                card_layout.auto_hover_picture,
            )
        } else {
            (row.normal_picture, row.hover_picture)
        };
        canvas.draw_sprite(if pointer.over(card) { hover } else { normal }, card);
        if slot == 0 {
            canvas.draw_sprite(
                card_layout.auto_label_picture,
                child(card_layout.auto_label_rect),
            );
        } else {
            let digit_rects = [row.digit_high, row.digit_low];
            for (digit_rect, digit) in digit_rects.into_iter().zip(format!("{slot:02}").bytes()) {
                canvas.draw_sprite(
                    card_layout.digit_zero_picture + u32::from(digit - b'0'),
                    child(digit_rect),
                );
            }
        }
        if let Some(entry) = entry {
            for (&portrait, portrait_rect) in entry.portraits.iter().zip(row.portraits) {
                if let Some(id) = portrait {
                    canvas.draw_sprite(id, child(portrait_rect));
                }
            }
            draw_save_card_caption(
                canvas,
                child(row.map_name),
                entry.summary,
                row.label_font_size,
                scale,
            );
            if let Some(time) = play_time_label(entry.play_time_seconds) {
                draw_save_card_caption(
                    canvas,
                    child(row.play_time),
                    &time,
                    row.label_font_size,
                    scale,
                );
            }
            if let Some(texture_id) = entry.thumbnail_com_id {
                let screen = child(row.thumbnail);
                canvas.host.image_rect(
                    texture_id,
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

#[cfg(test)]
mod tests {
    use super::*;

    fn slot(slot: i32) -> SaveCardEntry<'static> {
        SaveCardEntry {
            slot,
            summary: "",
            play_time_seconds: None,
            portraits: [None; 4],
            thumbnail_com_id: None,
        }
    }

    #[test]
    fn prequel_save_viewport_starts_with_auto_and_stops_at_99() {
        assert_eq!(visible_slots(0.0, last_slot(&[]), 4), 0..4);
        assert_eq!(visible_slots(96.0, last_slot(&[]), 4), 96..100);
        assert_eq!(visible_slots(200.0, last_slot(&[]), 4), 96..100);
    }

    #[test]
    fn prequel_save_viewport_keeps_existing_slot_100_reachable() {
        let entries = [slot(100)];
        assert_eq!(visible_slots(97.0, last_slot(&entries), 4), 97..101);
    }

    #[test]
    fn saved_play_time_uses_whole_seconds_without_wrapping_hours() {
        assert_eq!(play_time_label(None), None);
        assert_eq!(play_time_label(Some(-1.0)), None);
        assert_eq!(play_time_label(Some(0.9)), Some("00 : 00 : 00".to_string()));
        assert_eq!(
            play_time_label(Some(360_061.4)),
            Some("100 : 01 : 01".to_string())
        );
    }

    #[test]
    fn save_card_caption_centers_its_line_in_framebuffer_pixels() {
        let rect = Rect {
            x: 785.6,
            y: 353.025,
            width: 108.984375,
            height: 18.28125,
        };
        let (aligned, size) = save_card_caption_geometry(rect, 20.0, 0.703125, 1.0);
        assert_eq!(size, 14.0);
        assert_eq!(aligned.y, rect.y + 2.0);
        assert_eq!(aligned.height, rect.height - 2.0);
    }
}
