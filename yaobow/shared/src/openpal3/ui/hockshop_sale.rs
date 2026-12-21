use crate::openpal3::{
    hockshop_sale::{Action, CATEGORIES, SaleDraft},
    loaders::stats::StatsData,
    states::inventory::InventoryState,
};

use super::canvas::{Canvas, Pointer, variant};

#[cfg(test)]
#[test]
fn hockshop_sale_keyboard_category_step_reselects_endpoints_and_cancels_capture() {
    let mut window = SaleWindow {
        first: 3,
        captured: Some((Action::Add, Some(1))),
        quantity_held_ms: 600,
        scroll_drag: true,
        ..Default::default()
    };
    assert_eq!(window.step_category(-1), 0);
    assert_eq!(window.first, 0);
    assert_eq!(window.captured, None);
    assert_eq!(window.quantity_held_ms, 0);
    assert!(!window.scroll_drag);
    for tab in 1..=5 {
        assert_eq!(window.step_category(1), tab);
    }
    assert_eq!(window.step_category(1), 5);
    assert_eq!(window.step_category(-1), 4);
}

const COMMON: &str = "ui/Assistant/Communal";
const ROWS: usize = 12;
const ROW_X: f64 = 472.;
const ROW_Y: f64 = 106.;
const ROW_HEIGHT: f64 = 23.;
const QUANTITY_REPEAT_DELAY_MS: i32 = 500;

#[derive(Default)]
pub(super) struct SaleWindow {
    tab: usize,
    first: usize,
    captured: Option<(Action, Option<u32>)>,
    last_sample_ms: Option<i32>,
    quantity_held_ms: i32,
    scroll_drag: bool,
    art: HashMap<String, Option<ComRc<ISprite>>>,
}

impl SaleWindow {
    pub fn reset(&mut self) {
        self.tab = 0;
        self.first = 0;
        self.captured = None;
        self.last_sample_ms = None;
        self.quantity_held_ms = 0;
        self.scroll_drag = false;
    }

    pub fn step_category(&mut self, step: i32) -> usize {
        let tab = (self.tab as i32 + step).clamp(0, CATEGORIES.len() as i32 - 1) as usize;
        self.reset();
        self.tab = tab;
        tab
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
        let now = c.ui.time_milliseconds();
        // The UI clock wraps at 31 bits.
        let elapsed_ms = self
            .last_sample_ms
            .replace(now)
            .map_or(0, |previous| now.wrapping_sub(previous) & i32::MAX);
        if p.press {
            self.captured = None;
            self.quantity_held_ms = 0;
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
            let target = Action::SelectCategory(i);
            if p.press && over {
                if self.tab == i {
                    action = Some(Action::RejectCategory);
                } else {
                    self.captured = Some((target, None));
                }
            }
            let armed = self.captured == Some((target, None));
            if over && p.release && armed {
                self.tab = i;
                self.first = 0;
                self.captured = None;
                action = Some(target);
            }
            let state = if self.tab == i {
                "2"
            } else {
                variant(over, p.down && armed)
            };
            if !art(
                &format!("ui/GameMainUI/{prefix}{state}.tga"),
                [x, 30., x + 42., 80.],
            ) {
                c.menu_text(x, 47., label, self.tab == i || over);
            }
        }
        let rows: Vec<_> = SaleDraft::items(inventory, data)
            .filter(|(item, _)| CATEGORIES[self.tab].contains(item, false))
            .collect();
        let last = rows.len().saturating_sub(ROWS);
        let previous_first = self.first;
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
        if self.first != previous_first && self.captured.is_some_and(|(_, item)| item.is_some()) {
            self.captured = None;
        }
        let selected = match action {
            Some(Action::SelectCategory(tab)) => SaleDraft::first_in_category(inventory, data, tab),
            _ => draft.selected(),
        };
        let visible = rows.iter().skip(self.first).take(ROWS);
        let quantity = visible
            .clone()
            .enumerate()
            .find_map(|(row, &(item, owned))| {
                (selected == Some(item.id)).then(|| (item.id, owned, quantity_rects(row)))
            });
        let hits_quantity =
            quantity.is_some_and(|(_, _, rects)| rects.into_iter().any(|rect| inside(p, rect)));
        if self.captured.is_some_and(|(_, id)| {
            id.is_some() && id != quantity.map(|(visible_id, _, _)| visible_id)
        }) {
            self.captured = None;
        }
        if !p.down || !hits_quantity || self.captured.is_none() {
            self.quantity_held_ms = 0;
        }
        for (i, &(item, owned)) in visible.enumerate() {
            let y = ROW_Y + i as f64 * ROW_HEIGHT;
            let selected = selected == Some(item.id);
            let over = p.over(ROW_X, y, 237., ROW_HEIGHT) && !hits_quantity;
            let rect = [ROW_X, y, 728., y + ROW_HEIGHT];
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
            }
            c.small_text(478., y + 3., &item.name);
            c.small_text(
                588.,
                y + 3.,
                &format!("{}/{}", draft.quantity(item.id), owned),
            );
            c.small_text(705., y + 3., &SaleDraft::unit_price(item).to_string());
            if p.press && over {
                action = Some(Action::Select(Some(item.id)));
            }
        }
        c.small_text(478., 392., &format!("金钱：{money}"));
        let total = draft
            .total(data)
            .map_or_else(|| "-".into(), |total| total.to_string());
        c.small_text(638., 392., &format!("合计：{total}"));
        let captured = &mut self.captured;
        let quantity_held_ms = &mut self.quantity_held_ms;
        let mut button =
            |target, item, rect: [f64; 4], prefix: &str, disabled: Option<&str>, label, enabled| {
                let over = inside(p, rect);
                let identity = Some((target, item));
                if p.press && over && enabled {
                    *captured = identity;
                }
                let armed = *captured == identity;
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
                    c.menu_text(rect[0] + 8., rect[1] + 4., label, enabled);
                }
                if !over || !enabled || !armed {
                    return None;
                }
                if item.is_some() && p.down {
                    // 0x474ab0 repeats on each held update after 0.5 s, without restarting the timer.
                    *quantity_held_ms = quantity_held_ms.saturating_add(elapsed_ms);
                    if *quantity_held_ms > QUANTITY_REPEAT_DELAY_MS {
                        return Some(target);
                    }
                }
                p.release.then_some(target)
            };
        if let Some((item, owned, [left, right])) = quantity {
            let staged = draft.quantity(item);
            action = button(
                Action::Subtract,
                Some(item),
                left,
                "ui/Assistant/Communal/Add",
                Some("ui/Assistant/Communal/UnAdd.tga"),
                "-",
                staged > 0,
            )
            .or(action);
            action = button(
                Action::Add,
                Some(item),
                right,
                "ui/Assistant/Communal/Sub",
                Some("ui/Assistant/Communal/UnSub.tga"),
                "+",
                staged < owned,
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
            action = button(target, None, rect, prefix, None, label, true).or(action);
        }

        if p.release {
            self.captured = None;
        }
        action
    }
}

fn quantity_rects(row: usize) -> [[f64; 4]; 2] {
    // Sale's horizontal layout (0x47222a, 0x47853a) puts Subtract first.
    let x = ROW_X + 162.;
    let y = ROW_Y + row as f64 * ROW_HEIGHT - 4.;
    [[x, y, x + 24., y + 40.], [x + 44., y, x + 68., y + 40.]]
}

fn inside(p: Pointer, rect: [f64; 4]) -> bool {
    p.over(rect[0], rect[1], rect[2] - rect[0], rect[3] - rect[1])
}
use std::collections::HashMap;

use crosscom::ComRc;
use radiance_scripting::comdef::services::{ISprite, ISpriteService};
