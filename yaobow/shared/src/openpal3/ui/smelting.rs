use std::collections::HashMap;

use crosscom::ComRc;
use fileformats::pal3::gdb::ItemDefinition;
use radiance::comdef::IUiHost;
use radiance_scripting::comdef::services::{ISprite, ISpriteService};

use super::canvas::{Canvas, Pointer, variant};
use crate::openpal3::{
    comdef::IPal3UiAtlas, loaders::stats::StatsData, states::inventory::InventoryState,
};

pub(super) const FLAG: &str = "ui/Assistant/Smelting/smt_Flag.tga";
pub(super) const WORD: &str = "ui/GameMainUI/Communal/Smelt_word.tga";
pub(super) const FRAME: &str = "ui/GameMainUI/Magic/ListFrame.tga";
pub(super) const GRID: &str = "ui/Assistant/Smelting/List_Grid.tga";
pub(super) const SELECTION: &str = "ui/Assistant/Communal/ListBoxSelPic.tga";
const SCROLL: &str = "ui/GameMainUI/Communal/Scroll/scrollbar";
const ROWS: usize = 10;

pub(crate) struct SmeltingRow<'a> {
    ingredient: &'a ItemDefinition,
    input: &'a ItemDefinition,
    ingredient_quantity: i32,
    input_quantity: i32,
}

impl SmeltingRow<'_> {
    pub(crate) fn ids(&self) -> (u32, u32) {
        (self.ingredient.id, self.input.id)
    }

    fn available(&self) -> bool {
        self.ingredient_quantity > 0
            && self.input_quantity > i32::from(self.ingredient.id == self.input.id)
    }
}

pub(crate) fn recipes<'a>(data: &'a StatsData, inventory: &InventoryState) -> Vec<SmeltingRow<'a>> {
    let mut rows = data
        .items()
        .filter_map(|ingredient| {
            if ingredient.category != 12
                || ingredient.smelt_input == 0
                || ingredient.smelt_output == 0
            {
                return None;
            }
            data.item(ingredient.smelt_output)?;
            let input = data.item(ingredient.smelt_input)?;
            let row = SmeltingRow {
                ingredient,
                input,
                ingredient_quantity: inventory.quantity(ingredient.id),
                input_quantity: inventory.quantity(input.id),
            };
            row.available().then_some(row)
        })
        .collect::<Vec<_>>();
    rows.sort_unstable_by_key(SmeltingRow::ids);
    rows
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum SmeltingAction {
    Select((u32, u32)),
    Start,
    Exit,
}

#[derive(Default)]
pub(super) struct SmeltingWindow {
    art: HashMap<String, Option<ComRc<ISprite>>>,
    first: usize,
    dragging: bool,
}

impl SmeltingWindow {
    pub(super) fn reset(&mut self) {
        self.first = 0;
        self.dragging = false;
    }

    pub(super) fn paint(
        &mut self,
        ui: &ComRc<IUiHost>,
        atlas: &ComRc<IPal3UiAtlas>,
        sprites: &ComRc<ISpriteService>,
        rows: &[SmeltingRow<'_>],
        selected: Option<(u32, u32)>,
        busy: bool,
    ) -> Option<SmeltingAction> {
        let c = Canvas::fitted(ui, None)?;
        let p = Pointer {
            x: (f64::from(ui.mouse_pos_x()) - c.x) / c.scale,
            y: (f64::from(ui.mouse_pos_y()) - c.y) / c.scale,
            press: ui.mouse_clicked(0),
            release: false,
            down: ui.mouse_down(0),
        };
        let cache = &mut self.art;
        let mut art = |name: &str, rect| {
            let sprite = cache.entry(name.into()).or_insert_with(|| {
                atlas
                    .sprite(name)
                    .or_else(|| sprites.load_sprite(&format!("/basedata/basedata/{name}")))
            });
            c.sprite(sprite.as_ref(), rect);
            sprite.is_some()
        };
        c.fill([0., 0., 800., 600.], [0., 0., 0., 0.8]);
        art(FLAG, [220., 6., 348., 134.]);
        art(WORD, [265., 150., 281., 182.]);
        art(FRAME, [342., 20., 715., 414.]);

        let last = rows.len().saturating_sub(ROWS);
        self.first = self.first.min(last);
        let up = p.over(660., 68., 38., 27.);
        let down = p.over(660., 341., 38., 27.);
        let track = p.over(660., 95., 38., 246.);
        if !busy && last > 0 {
            if p.over(362., 68., 336., 300.) {
                let wheel = ui.mouse_wheel();
                if wheel.is_finite() && wheel != 0. {
                    self.first = self
                        .first
                        .saturating_add_signed(-wheel.signum() as isize)
                        .min(last);
                }
            }
            if p.press {
                self.dragging = track;
                if up {
                    self.first = self.first.saturating_sub(1);
                } else if down {
                    self.first = (self.first + 1).min(last);
                }
            }
            if !p.down {
                self.dragging = false;
            }
            if self.dragging {
                let position = ((p.y - 108.5) / 219.).clamp(0., 1.);
                self.first = (position * last as f64).round() as usize;
            }
        } else {
            self.dragging = false;
        }

        let text = |x, y, value: &str| c.text(x, y, 16., [0.94, 0.94, 0.8, 1.], value);
        for (x, label) in [
            (360., "尸块"),
            (468., "数量"),
            (506., "矿石"),
            (614., "数量"),
        ] {
            text(x, 41., label);
        }
        let mut action = None;
        for index in 0..ROWS {
            let y = 70. + index as f64 * 29.;
            art(GRID, [362., y, 695., y + 29.]);
            let Some(row) = rows.get(self.first + index) else {
                continue;
            };
            let over = p.over(363., y, 297., 29.);
            if selected == Some(row.ids()) || over && !busy {
                if !art(SELECTION, [363., y, 660., y + 29.]) {
                    c.fill([363., y, 660., y + 29.], [0.3, 0.2, 0.1, 0.8]);
                }
            }
            text(366., y + 5., &row.ingredient.name);
            text(477., y + 5., &row.ingredient_quantity.to_string());
            text(513., y + 5., &row.input.name);
            text(624., y + 5., &row.input_quantity.to_string());
            if !busy && over && p.press {
                action = Some(SmeltingAction::Select(row.ids()));
            }
        }
        if last > 0 {
            let state = |over: bool| {
                if !over || busy {
                    0
                } else if p.down {
                    2
                } else {
                    1
                }
            };
            let thumb = 95. + 219. * self.first as f64 / last as f64;
            for (id, y) in [(4 + state(up), 68.), (0, thumb), (7 + state(down), 341.)] {
                art(&format!("{SCROLL}{id}.tga"), [660., y, 698., y + 27.]);
            }
        }
        let start = !busy && selected.is_some_and(|id| rows.iter().any(|row| row.ids() == id));
        let yes_over = p.over(206., 570., 92., 26.);
        let exit_over = p.over(762., 549., 38., 48.);
        let yes = if start {
            format!("Yes{}", variant(yes_over, p.down))
        } else {
            "UnYes".into()
        };
        let exit = if busy {
            "UnExit".into()
        } else {
            format!("Exit{}", variant(exit_over, p.down))
        };
        if !art(
            &format!("ui/GameMainUI/MUIDialog/Normal/{yes}.tga"),
            [206., 570., 298., 596.],
        ) {
            text(226., 573., "确定");
        }
        if !art(
            &format!("ui/GameMainUI/Communal/StpCtl/{exit}.tga"),
            [762., 549., 800., 597.],
        ) {
            text(763., 559., "离开");
        }
        if busy {
            text(362., 378., "冶炼中…");
        } else if rows.is_empty() {
            text(366., 76., "没有可冶炼的材料");
        }
        if p.press && yes_over && start {
            Some(SmeltingAction::Start)
        } else if p.press && exit_over && !busy {
            Some(SmeltingAction::Exit)
        } else {
            action
        }
    }
}
