use std::cell::Cell;

use super::canvas::Canvas;
use crate::{
    openpal3::states::persistent_state::HOCKSHOP_MAX, scripting::sce::commands::HockShopLevels,
};

pub(crate) const CONFIRM: i32 = 303;
pub(crate) const CANCEL: i32 = 304;
pub(crate) const AMOUNT_BASE: i32 = 1000;
pub(crate) const AMOUNT_END: i32 = AMOUNT_BASE + HOCKSHOP_MAX;

const YES: [f64; 4] = [238., 287., 328., 313.];
const NO: [f64; 4] = [428., 287., 518., 313.];
// 0x524584..0x52463a: 403-pixel track, two-pixel insets, 26 by 28 thumb.
const TRAVEL: f64 = 399.;
const BAR_PREFIX: &str = "ui/GameMainUI/Communal/scroll/scrollbar";
const BUTTON_PREFIX: &str = "ui/GameMainUI/MUIDialog/Normal/";

#[derive(Clone, Copy)]
enum Gesture {
    Thumb { last_x: f64 },
    Yes,
    No,
}

#[derive(Default)]
pub(super) struct InvestmentInput {
    gesture: Cell<Option<Gesture>>,
    offset: Cell<f64>,
}

impl InvestmentInput {
    pub fn reset(&self) {
        self.gesture.set(None);
        self.offset.set(0.);
    }

    pub fn draw(
        &self,
        c: &Canvas,
        principal: i32,
        selected: i32,
        money: i32,
        frame_available: bool,
    ) -> i32 {
        let max = HockShopLevels::investment_max(principal, money);
        let selected = selected.clamp(0, max);
        let down = c.ui.mouse_down(0);
        let press = c.ui.mouse_clicked(0);
        let x = ((f64::from(c.ui.mouse_pos_x()) - c.x) / c.scale).trunc();
        let y = (f64::from(c.ui.mouse_pos_y()) - c.y) / c.scale;
        let hit = |[l, t, r, b]: [f64; 4]| (l..r).contains(&x) && (t..b).contains(&y);
        let thumb = |offset: f64| [175. + offset, 220., 201. + offset, 248.];
        let mut offset = if max == 0 { 0. } else { self.offset.get() };
        if press {
            self.gesture.set(if max > 0 && hit(thumb(offset)) {
                Some(Gesture::Thumb { last_x: x })
            } else if selected > 0 && hit(YES) {
                Some(Gesture::Yes)
            } else if hit(NO) {
                Some(Gesture::No)
            } else {
                None
            });
        }

        let gesture = self.gesture.get();
        let mut amount = selected;
        let mut action = -1;
        if down
            && max > 0
            && let Some(Gesture::Thumb { last_x }) = gesture
        {
            offset = (offset + (x - last_x)).clamp(0., TRAVEL);
            self.gesture.set(Some(Gesture::Thumb { last_x: x }));
            // 0x43d657..0x43d757 sends the truncated value, not a percent or a fixed step.
            amount = if offset == TRAVEL {
                max
            } else {
                (offset as f32 * (max as f32 / TRAVEL as f32)) as i32
            };
            if amount != selected {
                action = AMOUNT_BASE + amount;
            }
        } else if !down && !press {
            action = match gesture {
                Some(Gesture::Yes) if selected > 0 && hit(YES) => CONFIRM,
                Some(Gesture::No) if hit(NO) => CANCEL,
                _ => -1,
            };
            self.gesture.set(None);
        }
        self.offset.set(offset);

        let thumb_rect = thumb(offset);
        let thumb_state = if down && matches!(gesture, Some(Gesture::Thumb { .. })) {
            2
        } else {
            usize::from(hit(thumb_rect))
        };
        let atlas = c.atlas;
        let bar = atlas.and_then(|atlas| {
            atlas
                .sprite(&format!("{BAR_PREFIX}{thumb_state}.tga"))
                .or_else(|| atlas.sprite(&format!("{BAR_PREFIX}0.tga")))
        });
        if let Some(bar) = bar.as_ref() {
            c.sprite(Some(bar), thumb_rect);
        } else {
            c.fill(thumb_rect, [0.9, 0.85, 0.68, 1.]);
        }
        for (rect, label, enabled, armed) in [
            (
                YES,
                "Yes",
                amount > 0,
                matches!(gesture, Some(Gesture::Yes)),
            ),
            (NO, "No", true, matches!(gesture, Some(Gesture::No))),
        ] {
            let over = hit(rect);
            let state = if !over {
                0
            } else if down && armed {
                2
            } else {
                1
            };
            let name = if enabled {
                format!("{BUTTON_PREFIX}{label}{state}.tga")
            } else {
                format!("{BUTTON_PREFIX}Un{label}.tga")
            };
            if let Some(button) = atlas.and_then(|atlas| atlas.sprite(&name)) {
                c.sprite(Some(&button), rect);
            } else {
                c.text(
                    rect[0] + 8.,
                    rect[1] + 3.,
                    16.,
                    [1., 1., 1., if enabled { 1. } else { 0.5 }],
                    label,
                );
            }
        }

        for (x, y, label, value) in [
            (284., 126., "Limit", HOCKSHOP_MAX),
            (558., 126., "Principal", principal + amount),
            (284., 166., "Money", money - amount),
            (558., 166., "Amount", amount),
        ] {
            let text = if frame_available {
                value.to_string()
            } else {
                format!("{label}: {value}")
            };
            c.text(x, y, 16., [1., 0.92, 0.7, 1.], &text);
        }
        action
    }
}
