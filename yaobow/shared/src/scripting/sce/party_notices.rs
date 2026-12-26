use crosscom::ComRc;
use radiance::comdef::IUiHost;

use crate::GameType;

#[derive(Default)]
pub(super) struct PartyNotices {
    rows: Vec<Row>,
    backdrop: Option<Backdrop>,
}

struct Row {
    text: String,
    bytes: usize,
    age: f32,
    drawn_at_zero: bool,
}

struct Backdrop {
    width: usize,
    bottom: usize,
    alpha: u8,
}

fn alpha(age: f32) -> u8 {
    let fade = (f64::from(age) - 1.5).clamp(0., 2.5);
    ((1. - fade * 0.4) * 255.) as u8
}

impl PartyNotices {
    pub(super) fn enqueue(&mut self, text: String, game: GameType) {
        let bytes = encoding_rs::GBK.encode(&text).0.len();
        self.rows.push(Row {
            text,
            bytes,
            age: 0.,
            drawn_at_zero: false,
        });
        if game == GameType::PAL3A {
            self.update(0.);
        }
    }

    pub(super) fn update(&mut self, delta: f32) {
        self.rows.retain(|row| !row.drawn_at_zero);
        let mut max_bytes = 0;
        let mut max_alpha = 0;
        for row in &mut self.rows {
            row.age += delta.max(0.);
            max_bytes = max_bytes.max(row.bytes);
            max_alpha = max_alpha.max(alpha(row.age));
        }
        self.backdrop = (!self.rows.is_empty()).then(|| Backdrop {
            width: 64 + 10 * max_bytes,
            bottom: 30 + 24 * self.rows.len(),
            alpha: max_alpha,
        });
    }

    pub(super) fn draw(&mut self, ui: &ComRc<IUiHost>, backdrop: impl FnOnce([f64; 4], u8)) {
        let screen_width = f64::from(ui.display_size_x());
        if let Some(panel) = &self.backdrop {
            let width = panel.width as f64;
            let left = ((screen_width - width) * 0.5).floor().max(0.);
            backdrop([left, 5., left + width, panel.bottom as f64], panel.alpha);
        }
        for (index, row) in self.rows.iter_mut().enumerate() {
            if row.drawn_at_zero {
                continue;
            }
            let opacity = alpha(row.age);
            ui.text_at_size(
                ((screen_width - 10. * row.bytes as f64) * 0.5).floor() as f32,
                40. + 24. * index as f32,
                20.,
                1.,
                1.,
                1.,
                f32::from(opacity) / 255.,
                &row.text,
            );
            row.drawn_at_zero = opacity == 0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use radiance_scripting::services::ui_host_recording::{RecordingUiHost, UiCall};

    fn draw(stack: &mut PartyNotices) -> (Option<([f64; 4], u8)>, Vec<(String, f32, f32, u8)>) {
        let (recording, ui) = RecordingUiHost::create();
        recording.set_display_size(800, 600);
        let mut backdrop = None;
        stack.draw(&ui, |rect, alpha| {
            assert!(recording.calls.borrow().is_empty());
            backdrop = Some((rect, alpha));
        });
        let rows = recording
            .calls
            .borrow()
            .iter()
            .filter_map(|call| match call {
                UiCall::TextAt { x, y, a, s, .. } => {
                    Some((s.clone(), *x, *y, (a * 255.).round() as u8))
                }
                _ => None,
            })
            .collect();
        (backdrop, rows)
    }

    #[test]
    fn party_notice_enqueue_refreshes_the_backdrop_only_in_pal3a() {
        for game in [GameType::PAL3, GameType::PAL3A] {
            let mut stack = PartyNotices::default();
            stack.enqueue("短".into(), game);
            let first = Some(([358., 5., 442., 54.], 255));
            assert_eq!(
                draw(&mut stack).0,
                if game == GameType::PAL3A { first } else { None }
            );
            stack.update(2.75);
            stack.enqueue("这条更长".into(), game);
            let full = Some(([328., 5., 472., 78.], 255));
            let (panel, rows) = draw(&mut stack);
            assert_eq!(
                panel,
                if game == GameType::PAL3A {
                    full
                } else {
                    Some(([358., 5., 442., 54.], 127))
                }
            );
            assert_eq!(
                rows,
                [
                    ("短".into(), 390., 40., 127),
                    ("这条更长".into(), 360., 64., 255)
                ]
            );
            stack.update(0.);
            assert_eq!(draw(&mut stack).0, full);
        }
    }

    #[test]
    fn party_notice_zero_alpha_draw_retires_on_next_update_without_resetting_survivor() {
        for game in [GameType::PAL3, GameType::PAL3A] {
            let mut stack = PartyNotices::default();
            stack.enqueue("南宫煌加入队伍".into(), game);
            stack.update(2.0);
            stack.enqueue("温慧离开队伍".into(), game);
            stack.update(1.990);
            let full = Some(([298., 5., 502., 78.], 205));
            assert_eq!(
                draw(&mut stack),
                (
                    full,
                    vec![
                        ("南宫煌加入队伍".into(), 330., 40., 1),
                        ("温慧离开队伍".into(), 340., 64., 205),
                    ]
                )
            );

            stack.update(0.001);
            stack.update(0.);
            let (panel, rows) = draw(&mut stack);
            assert_eq!(panel, Some(([298., 5., 502., 78.], 204)));
            assert_eq!(
                rows,
                [
                    ("南宫煌加入队伍".into(), 330., 40., 0),
                    ("温慧离开队伍".into(), 340., 64., 204),
                ]
            );
            stack.update(0.);
            assert_eq!(
                draw(&mut stack),
                (
                    Some(([308., 5., 492., 54.], 204)),
                    vec![("温慧离开队伍".into(), 340., 40., 204)],
                )
            );

            stack.update(2.01);
            stack.update(0.);
            assert_eq!(
                draw(&mut stack),
                (
                    Some(([308., 5., 492., 54.], 0)),
                    vec![("温慧离开队伍".into(), 340., 40., 0)],
                )
            );
            stack.update(0.);
            assert_eq!(draw(&mut stack), (None, vec![]));
        }
    }
}
