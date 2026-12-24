use std::collections::HashMap;

use crosscom::ComRc;
use radiance::comdef::IUiHost;
use radiance_scripting::comdef::services::{ISprite, ISpriteService};

use super::{
    canvas::{Canvas, Pointer, variant},
    menu::wrap_description,
    save_load::BrowserKeys,
};
use crate::openpal3::{
    comdef::IPal3UiAtlas,
    loaders::stats::StatsData,
    smelting::{Action, Phase, Smelting},
    states::inventory::InventoryState,
};

pub(super) const FLAG: &str = "ui/Assistant/Smelting/smt_Flag.tga";
pub(super) const WORD: &str = "ui/GameMainUI/Communal/Smelt_word.tga";
pub(super) const FRAME: &str = "ui/GameMainUI/Magic/ListFrame.tga";
pub(super) const GRID: &str = "ui/Assistant/Smelting/List_Grid.tga";
pub(super) const SELECTION: &str = "ui/Assistant/Communal/ListBoxSelPic.tga";
const SCROLL: &str = "ui/GameMainUI/Communal/Scroll/scrollbar";
const ROWS: usize = 10;
const PAGE: [f64; 4] = [637., 510., 661., 542.];

pub(crate) struct SmeltingView<'a> {
    pub session: &'a Smelting,
    pub data: &'a StatsData,
    pub inventory: &'a InventoryState,
    pub preview: i32,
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
        view: SmeltingView<'_>,
        keys: BrowserKeys,
    ) -> Option<Action> {
        let SmeltingView {
            session,
            data,
            inventory,
            preview,
        } = view;
        let rows = &session.rows;
        let phase = session.phase;
        let browse = phase.list_enabled();
        let busy = matches!(phase, Phase::Heating { .. });
        let c = Canvas::fitted(ui, None)?;
        let p = Pointer {
            x: (f64::from(ui.mouse_pos_x()) - c.x) / c.scale,
            y: (f64::from(ui.mouse_pos_y()) - c.y) / c.scale,
            press: ui.mouse_clicked(0),
            release: false,
            down: ui.mouse_down(0),
        };
        let cache = &mut self.art;
        let mut draw_art = |name: &str, rect, cropped: bool| {
            let sprite = cache.entry(name.into()).or_insert_with(|| {
                atlas
                    .sprite(name)
                    .or_else(|| sprites.load_sprite(&format!("/basedata/basedata/{name}")))
            });
            if cropped {
                c.sprite_cropped(sprite.as_ref(), rect);
            } else {
                c.sprite(sprite.as_ref(), rect);
            }
            sprite.is_some()
        };
        c.fill([0., 0., 800., 600.], [0., 0., 0., 0.8]);
        if phase == Phase::Parent {
            draw_art(
                "ui/Assistant/Deal/FlagT.tga",
                [360., 136., 428., 168.],
                false,
            );
            draw_art(
                "ui/Assistant/Deal/FlagB.tga",
                [360., 244., 428., 255.],
                false,
            );
            let mut action = None;
            for (y, id, label, choice, enabled) in [
                (168., 181, "冶炼", Action::OpenList, true),
                (194., 163, "聊天", Action::Chat, session.can_chat()),
                (218., 166, "退出", Action::Exit, true),
            ] {
                let over = p.over(350., y, 90., 26.);
                let style = if enabled {
                    format!("rawbtn{}", variant(over, p.down))
                } else {
                    "unrawbtn".into()
                };
                draw_art(
                    "ui/Assistant/Deal/FlagM.tga",
                    [350., y, 440., y + 26.],
                    false,
                );
                if draw_art(
                    &format!("SubGame/HockShop/Control/{style}.tga"),
                    [350., y, 440., y + 26.],
                    true,
                ) {
                    c.small_text(370., y + 3., session.text(id, label));
                } else {
                    c.menu_text(370., y + 3., session.text(id, label), enabled);
                }
                if over && p.press && enabled {
                    action = Some(choice);
                }
            }
            return action;
        }
        let mut art = |name: &str, rect| draw_art(name, rect, false);
        art(FLAG, [220., 6., 348., 134.]);
        art(WORD, [265., 150., 281., 182.]);
        art(FRAME, [342., 20., 715., 414.]);

        let last = rows.len().saturating_sub(ROWS);
        self.first = self.first.min(last);
        let up = p.over(660., 68., 38., 27.);
        let down = p.over(660., 341., 38., 27.);
        let track = p.over(660., 95., 38., 246.);
        if browse && last > 0 {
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
        for (x, key, label) in [
            (360., 52, "尸块"),
            (468., 4, "数量"),
            (506., 53, "矿石"),
            (614., 4, "数量"),
        ] {
            text(x, 41., session.text(key, label));
        }
        let mut action = None;
        for index in 0..ROWS {
            let y = 70. + index as f64 * 29.;
            art(GRID, [362., y, 695., y + 29.]);
            let Some(&recipe) = rows.get(self.first + index) else {
                continue;
            };
            let over = p.over(363., y, 297., 29.);
            let enabled = recipe.available(inventory);
            if session.selected == Some(recipe) || over && browse && enabled {
                if !art(SELECTION, [363., y, 660., y + 29.]) {
                    c.fill([363., y, 660., y + 29.], [0.3, 0.2, 0.1, 0.8]);
                }
            }
            let name = |id| data.item(id).map_or("", |item| item.name.as_str());
            let color = if enabled {
                [0.94, 0.94, 0.8, 1.]
            } else {
                [0.56, 0.55, 0.51, 1.]
            };
            for (x, value) in [
                (366., name(recipe.ingredient)),
                (477., &inventory.quantity(recipe.ingredient).to_string()),
                (513., name(recipe.input)),
                (624., &inventory.quantity(recipe.input).to_string()),
            ] {
                c.text(x, y + 5., 16., color, value);
            }
            if browse && enabled && over && p.press {
                action = Some(Action::Select(recipe));
            }
        }
        if last > 0 {
            let state = |over: bool| {
                if !over || !browse {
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
        let start = browse
            && session
                .selected
                .is_some_and(|recipe| rows.contains(&recipe) && recipe.available(inventory));
        let cancel = matches!(phase, Phase::Prompt(_));
        let yes_over = p.over(206., 570., 92., 26.);
        let no_over = p.over(502., 570., 92., 26.);
        let exit_over = p.over(762., 549., 38., 48.);
        let yes = if start {
            format!("Yes{}", variant(yes_over, p.down))
        } else {
            "UnYes".into()
        };
        let exit = if busy || cancel {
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
        let no = if cancel {
            format!("No{}", variant(no_over, p.down))
        } else {
            "UnNo".into()
        };
        if !art(
            &format!("ui/GameMainUI/MUIDialog/Normal/{no}.tga"),
            [502., 570., 594., 596.],
        ) {
            text(522., 573., "取消");
        }
        if !art(
            &format!("ui/GameMainUI/Communal/StpCtl/{exit}.tga"),
            [762., 549., 800., 597.],
        ) {
            text(763., 559., "离开");
        }
        let can_acknowledge = matches!(
            phase,
            Phase::Intro
                | Phase::Prompt(_)
                | Phase::Cancelled
                | Phase::Result {
                    acknowledged: false,
                    ..
                }
                | Phase::Leaving
        );
        let dialogue = match phase {
            Phase::Intro => Some((356, "请选择要冶炼的材料。")),
            Phase::Prompt(_) => Some((357, "确定冶炼吗？")),
            Phase::Cancelled => Some((358, "冶炼已取消。")),
            Phase::Result {
                acknowledged: false,
                ..
            } => Some((359, "冶炼成功。")),
            Phase::Leaving => Some((361, "下次再来。")),
            Phase::Browse if rows.is_empty() => Some((362, "没有可冶炼的材料。")),
            _ => None,
        };
        if let Some((id, message)) = dialogue {
            for (i, line) in wrap_description(session.text(id, message), 34)
                .iter()
                .enumerate()
            {
                text(395., 428. + i as f64 * 20., line);
            }
            if can_acknowledge {
                let frame = (ui.time_milliseconds() / 500) % 2;
                if !art(&format!("ui/scene/page{frame}.tga"), PAGE) {
                    text(PAGE[0], PAGE[1], "▼");
                }
            }
        }
        if busy {
            text(395., 428., session.text(267, "冶炼中…"));
        }
        if let Phase::Result { recipe, .. } = phase
            && let Some(item) = data.item(recipe.output)
        {
            art("ui/GameMainUI/Communal/Info.tga", [80., 132., 312., 546.]);
            if preview != 0 {
                c.image(preview, [93., 159., 303., 369.], [0., 0., 1., 1.]);
            }
            let result_text = |y, value: &str| c.small_text(92., y, value);
            result_text(
                380.,
                &format!("{}: {}", session.text(51, "成品"), item.name),
            );
            for (i, line) in wrap_description(&item.description, 26)
                .iter()
                .take(5)
                .enumerate()
            {
                result_text(400. + i as f64 * 18., line);
            }
            result_text(
                506.,
                &format!("{}: {}", session.text(157, "得到"), item.name),
            );
            if let (Some(ingredient), Some(input)) =
                (data.item(recipe.ingredient), data.item(recipe.input))
            {
                result_text(
                    524.,
                    &format!(
                        "{}: {} {}",
                        session.text(158, "失去"),
                        ingredient.name,
                        input.name
                    ),
                );
            }
        }
        if p.press && yes_over && start {
            Some(Action::Stage)
        } else if cancel && (p.press && no_over || ui.mouse_clicked(1)) {
            Some(Action::Cancel)
        } else if p.press && exit_over && !busy && !cancel {
            Some(Action::Exit)
        } else if can_acknowledge
            && (keys.confirm || keys.space || p.press && p.over(395., 428., 282., 128.))
        {
            Some(Action::Acknowledge)
        } else {
            action
        }
    }
}
