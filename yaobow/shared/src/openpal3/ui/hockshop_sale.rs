use crate::openpal3::{
    hockshop_sale::{Action, CATEGORIES, SaleDraft},
    loaders::stats::StatsData,
    states::inventory::InventoryState,
};

use super::canvas::{Canvas, Pointer, variant};

const COMMON: &str = "ui/Assistant/Communal";
const ROWS: usize = 12;

#[derive(Default)]
pub(super) struct SaleWindow {
    tab: usize,
    first: usize,
    captured: Option<Action>,
    scroll_drag: bool,
    art: HashMap<String, Option<ComRc<ISprite>>>,
}

impl SaleWindow {
    pub fn reset(&mut self) {
        self.tab = 0;
        self.first = 0;
        self.captured = None;
        self.scroll_drag = false;
    }

    pub fn draw(
        &mut self,
        c: &Canvas,
        sprites: &ComRc<ISpriteService>,
        draft: &SaleDraft,
        data: &StatsData,
        inventory: &InventoryState,
        money: i32,
    ) -> Option<Action> {
        let press = c.ui.mouse_clicked(0);
        let down = c.ui.mouse_down(0);
        let p = Pointer {
            x: (f64::from(c.ui.mouse_pos_x()) - c.x) / c.scale,
            y: (f64::from(c.ui.mouse_pos_y()) - c.y) / c.scale,
            press,
            release: !press && !down,
            down,
        };
        if p.press {
            self.captured = None;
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
        art("ui/Flex/framebar.tga", [0., 564., 800., 599.]);
        art(&format!("{COMMON}/Frame.tga"), [0., 0., 206., 600.]);
        art(&format!("{COMMON}/SaleFlag.tga"), [266., 22., 482., 150.]);
        let mut action = None;
        for (i, (prefix, label)) in [
            ("Prop/Resume", "恢复"),
            ("Prop/Treasure", "物品"),
            ("Prop/Attack", "攻击"),
            ("Prop/Smelt", "冶炼"),
            ("Prop/Ancient", "古董"),
            ("Equip/Cloth", "装备"),
        ]
        .into_iter()
        .enumerate()
        {
            let x = 472. + i as f64 * 53.;
            let over = p.over(x, 30., 42., 50.);
            let state = if self.tab == i {
                "2"
            } else {
                variant(over, false)
            };
            if !art(
                &format!("ui/GameMainUI/{prefix}{state}.tga"),
                [x, 30., x + 42., 80.],
            ) {
                c.menu_text(x, 47., label, self.tab == i || over);
            }
            if over && p.press && self.tab != i {
                self.tab = i;
                self.first = 0;
                action = Some(Action::Select(
                    SaleDraft::items(inventory, data)
                        .find(|(item, _)| CATEGORIES[i].contains(item, false))
                        .map(|(item, _)| item.id),
                ));
            }
        }
        let rows: Vec<_> = SaleDraft::items(inventory, data)
            .filter(|(item, _)| CATEGORIES[self.tab].contains(item, false))
            .collect();
        let last = rows.len().saturating_sub(ROWS);
        self.first = self.first.min(last);
        if last > 0 {
            if p.over(472., 106., 298., 278.) {
                let wheel = c.ui.mouse_wheel();
                if wheel > 0. {
                    self.first = self.first.saturating_sub(1);
                } else if wheel < 0. {
                    self.first = (self.first + 1).min(last);
                }
            }
            if p.press {
                self.scroll_drag = p.over(750., 106., 20., 278.);
            }
            if self.scroll_drag && p.down {
                self.first = (((p.y - 120.) / 250.).clamp(0., 1.) * last as f64).round() as usize;
            }
            if !p.down {
                self.scroll_drag = false;
            }
            c.fill([757., 106., 763., 384.], [0.26, 0.18, 0.10, 1.]);
            let top = 106. + self.first as f64 / last as f64 * 250.;
            if !art(
                "ui/GameMainUI/Communal/Scroll/scrollbar0.tga",
                [750., top, 770., top + 28.],
            ) {
                c.fill([750., top, 770., top + 28.], [0.60, 0.38, 0.16, 1.]);
            }
        }
        let mut quantity = None;
        for (i, &(item, owned)) in rows.iter().skip(self.first).take(ROWS).enumerate() {
            let y = 106. + i as f64 * 23.;
            let selected = match action {
                Some(Action::Select(id)) => id,
                _ => draft.selected(),
            } == Some(item.id);
            let over = p.over(472., y, 237., 23.);
            let rect = [472., y, 728., y + 23.];
            c.fill(
                rect,
                if selected || over {
                    [0.34, 0.24, 0.13, 1.]
                } else {
                    [0.16, 0.12, 0.08, 1.]
                },
            );
            art(&format!("{COMMON}/Sale_Grid.tga"), rect);
            if selected {
                art(&format!("{COMMON}/ListBoxSelPic.tga"), rect);
                quantity = Some((item, owned));
            }
            c.small_text(478., y + 3., &item.name);
            c.small_text(
                618.,
                y + 3.,
                &format!("{}/{}", draft.quantity(item.id), owned),
            );
            c.small_text(685., y + 3., &SaleDraft::unit_price(item).to_string());
            if p.press && over {
                action = Some(Action::Select(Some(item.id)));
            }
        }
        let captured = &mut self.captured;
        let mut button = |target, rect: [f64; 4], prefix: Option<&str>, label, enabled| {
            let over = p.over(rect[0], rect[1], rect[2] - rect[0], rect[3] - rect[1]);
            if p.press && over && enabled {
                *captured = Some(target);
            }
            let armed = *captured == Some(target);
            if !prefix.is_some_and(|prefix| {
                let state = variant(over, p.down && armed);
                art(&format!("{prefix}{state}.tga"), rect)
            }) {
                c.fill(
                    rect,
                    if over && enabled {
                        [0.38, 0.27, 0.14, 1.]
                    } else {
                        [0.20, 0.15, 0.10, 1.]
                    },
                );
                c.menu_text(rect[0] + 8., rect[1] + 4., label, enabled);
            }
            (p.release && over && enabled && armed).then_some(target)
        };
        // The host keeps quantity controls below the list rather than overlaying rows.
        if let Some((item, owned)) = quantity {
            let staged = draft.quantity(item.id);
            c.small_text(481., 430., &format!("{}  {staged}/{owned}", item.name));
            action = button(
                Action::Subtract,
                [650., 428., 686., 454.],
                None,
                "-",
                staged > 0,
            )
            .or(action);
            action = button(
                Action::Add,
                [697., 428., 733., 454.],
                None,
                "+",
                staged < owned,
            )
            .or(action);
        }
        c.small_text(478., 392., &format!("金钱：{money}"));
        let total = draft
            .total(data)
            .map_or_else(|| "-".into(), |total| total.to_string());
        c.small_text(638., 392., &format!("合计：{total}"));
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
            action = button(target, rect, Some(prefix), label, true).or(action);
        }
        if p.release {
            self.captured = None;
        }
        action
    }
}
use std::collections::HashMap;

use crosscom::ComRc;
use radiance_scripting::comdef::services::{ISprite, ISpriteService};
