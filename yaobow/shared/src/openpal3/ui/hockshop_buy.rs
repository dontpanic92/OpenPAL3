use std::collections::HashMap;

use crosscom::ComRc;
use radiance_scripting::comdef::services::{ISprite, ISpriteService};

use crate::openpal3::{
    hockshop_buy::{Action, BuyDraft},
    loaders::stats::StatsData,
};

use super::{
    canvas::{Canvas, Pointer, variant},
    menu::wrap_description,
};

const COMMON: &str = "ui/Assistant/Communal";
const ROWS: usize = 13;
pub(super) const NO_CASH_LABEL: &str = "商人：\n对不起，您的钱不够，请再考虑考虑吧！";
const WARNING_PAGE: [f64; 4] = [709., 510., 733., 542.];

#[derive(Default)]
pub(super) struct BuyWindow {
    first: usize,
    held: Option<(Action, Option<u32>)>,
    quantity_held: f32,
    warning_page: usize,
    warning_elapsed: f32,
    art: HashMap<String, Option<ComRc<ISprite>>>,
}

impl BuyWindow {
    pub fn reset(&mut self) {
        self.first = 0;
        self.held = None;
        self.quantity_held = 0.;
        self.warning_page = 0;
        self.warning_elapsed = 0.;
    }

    pub fn draw(
        &mut self,
        c: &Canvas,
        sprites: &ComRc<ISpriteService>,
        draft: &BuyDraft,
        data: &StatsData,
        money: i32,
        dt: f32,
    ) -> Option<Action> {
        let press = c.ui.mouse_clicked(0);
        let down = c.ui.mouse_down(0);
        let p = Pointer {
            x: (f64::from(c.ui.mouse_pos_x()) - c.x) / c.scale,
            y: (f64::from(c.ui.mouse_pos_y()) - c.y) / c.scale,
            press,
            down,
            release: !press && !down,
        };
        if p.press {
            self.held = None;
        }
        let cache = &mut self.art;
        let mut art = |name: &str, rect| {
            let sprite = cache.entry(name.into()).or_insert_with(|| {
                c.atlas
                    .and_then(|atlas| atlas.sprite(name))
                    .or_else(|| sprites.load_sprite(&format!("/basedata/basedata/{name}")))
            });
            c.sprite(sprite.as_ref(), rect);
            sprite.is_some()
        };
        c.fill([0., 0., 800., 600.], [0., 0., 0., 0.8]);
        for (path, rect) in [
            ("ui/Flex/framebar.tga", [0., 564., 800., 599.]),
            ("ui/Assistant/Communal/BuyFlag.tga", [266., 22., 482., 150.]),
            ("ui/Assistant/Communal/Frame.tga", [0., 0., 206., 600.]),
            ("ui/GameMainUI/Equip/ListFrame.tga", [454., 32., 790., 425.]),
            ("ui/GameMainUI/Communal/Info.tga", [218., 142., 450., 556.]),
        ] {
            art(path, rect);
        }
        let last = draft.offers.len().saturating_sub(ROWS);
        self.first = self.first.min(last);
        if last > 0 && p.over(476., 79., 293., 306.) && !p.down {
            let wheel = c.ui.mouse_wheel();
            if wheel > 0. {
                self.first = self.first.saturating_sub(1);
            } else if wheel < 0. {
                self.first = (self.first + 1).min(last);
            }
        }
        let visible = draft.offers.iter().skip(self.first).take(ROWS);
        let quantity = visible
            .clone()
            .position(|offer| Some(offer.id) == draft.selected)
            .map(|row| {
                // 0x470669 anchors the stacked buttons at row x + 200, y - 4.
                let y = 79. + row as f64 * 23. - 4.;
                [[676., y, 700., y + 40.], [676., y + 60., 700., y + 100.]]
            });
        let hits_quantity = quantity.is_some_and(|rects| rects.into_iter().any(|r| inside(p, r)));
        if self
            .held
            .is_some_and(|(_, row)| row.is_some() && (row != draft.selected || quantity.is_none()))
        {
            self.held = None;
        }
        if p.press || !p.down || !hits_quantity || self.held.is_none() {
            self.quantity_held = 0.;
        }
        let mut action = None;
        for (row, offer) in visible.enumerate() {
            let y = 79. + row as f64 * 23.;
            let rect = [476., y, 769., y + 23.];
            let selected = Some(offer.id) == draft.selected;
            let over = inside(p, rect) && !hits_quantity;
            let staged = draft.staged(offer.id);
            c.fill(
                rect,
                if selected || over {
                    [0.34, 0.24, 0.13, 1.]
                } else {
                    [0.16, 0.12, 0.08, 1.]
                },
            );
            art(&format!("{COMMON}/Buy_Grid.tga"), [476., y, 732., y + 23.]);
            if selected {
                art(&format!("{COMMON}/ListBoxSelPic.tga"), rect);
            }
            if let Some(item) = data.item(offer.id) {
                c.small_text(482., y + 3., &item.name);
            }
            c.small_text(622., y + 3., &offer.price.to_string());
            c.small_text(733., y + 3., if staged { "1" } else { "0" });
            if p.press && over {
                action = Some(Action::Select(offer.id));
            }
        }
        if let Some(item) = draft.selected.and_then(|id| data.item(id)) {
            c.small_text(232., 386., &item.name);
            for (row, line) in wrap_description(&item.description, 24)
                .iter()
                .take(6)
                .enumerate()
            {
                c.small_text(232., 410. + 20. * row as f64, line);
            }
        }
        c.small_text(478., 392., &format!("金钱：{money}"));
        let total = draft
            .total()
            .map_or_else(|| "-".into(), |total| total.to_string());
        c.small_text(638., 392., &format!("合计：{total}"));
        if draft.insufficient_funds {
            for (row, line) in wrap_description(NO_CASH_LABEL, 32).iter().enumerate() {
                c.small_text(489., 446. + row as f64 * 20., line);
            }
            self.warning_elapsed += dt;
            // Retail advances at most one frame per update and discards the excess.
            if self.warning_elapsed > 0.5 {
                self.warning_elapsed = 0.;
                self.warning_page ^= 1;
            }
            if !art(
                &format!("ui/scene/page{}.tga", self.warning_page),
                WARNING_PAGE,
            ) {
                c.small_text(WARNING_PAGE[0], WARNING_PAGE[1], "▼");
            }
        }

        let held = &mut self.held;
        let quantity_held = &mut self.quantity_held;
        let mut button = |target, rect, prefix: &str, disabled: Option<&str>, label, enabled| {
            let row = if matches!(target, Action::Add | Action::Subtract) {
                draft.selected
            } else {
                None
            };
            let identity = Some((target, row));
            let over = inside(p, rect);
            if p.press && over && enabled {
                *held = identity;
            }
            let armed = *held == identity;
            let drawn = if enabled {
                let state = variant(over, p.down && armed);
                art(&format!("{prefix}{state}.tga"), rect)
            } else {
                disabled.is_some_and(|name| art(name, rect))
            };
            if !drawn {
                c.fill(
                    rect,
                    if over && enabled {
                        [0.38, 0.27, 0.14, 1.]
                    } else {
                        [0.20, 0.15, 0.10, 1.]
                    },
                );
                c.menu_text(rect[0] + 5., rect[1] + 4., label, enabled);
            }
            if !over || !armed {
                return None;
            }
            if row.is_some() && p.down && !p.press {
                if dt.is_finite() && dt > 0. {
                    *quantity_held += dt;
                }
                // Retail repeats at the limit; only an enabled press starts host capture.
                if *quantity_held > 0.5 {
                    return Some(target);
                }
            }
            (p.release && enabled).then_some(target)
        };
        if let (Some([upper, lower]), Some(id)) = (quantity, draft.selected) {
            let staged = draft.staged(id);
            action = button(
                Action::Subtract,
                upper,
                "ui/Assistant/Communal/Add",
                Some("ui/Assistant/Communal/UnAdd.tga"),
                "-",
                staged,
            )
            .or(action);
            action = button(
                Action::Add,
                lower,
                "ui/Assistant/Communal/Sub",
                Some("ui/Assistant/Communal/UnSub.tga"),
                "+",
                !staged,
            )
            .or(action);
        }
        for (target, rect, prefix, label) in [
            (
                Action::Checkout,
                [300., 569., 390., 594.],
                "ui/GameMainUI/MUIDialog/Normal/Yes",
                "确定",
            ),
            (
                Action::Clear,
                [522., 569., 612., 594.],
                "ui/GameMainUI/MUIDialog/Normal/No",
                "取消",
            ),
            (
                Action::Exit,
                [762., 550., 800., 598.],
                "ui/GameMainUI/Communal/StpCtl/Exit",
                "返回",
            ),
        ] {
            action = button(target, rect, prefix, None, label, true).or(action);
        }
        if p.release {
            self.held = None;
        }
        action
    }
}

fn inside(p: Pointer, rect: [f64; 4]) -> bool {
    p.over(rect[0], rect[1], rect[2] - rect[0], rect[3] - rect[1])
}
