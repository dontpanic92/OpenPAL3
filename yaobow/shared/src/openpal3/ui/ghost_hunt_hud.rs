use crosscom::ComRc;
use radiance::comdef::IUiHost;
use radiance_scripting::comdef::services::ISprite;

use super::canvas::{Canvas, Pointer, variant};
use crate::openpal3::{
    comdef::IPal3UiAtlas,
    ghost_hunt::{CURSE_TOOL, GhostHuntArena, SHADOW_TOOL},
    loaders::stats::StatsData,
};

// Native PAL3A 0x51ae40–0x51bb70 (800x600 virtual canvas).
const SETUP_BG: &str = "ui/subgame/zg/zgdb.tga";
const TOOL_BAR_BG: &str = "ui/subgame/zg/zgdj.tga";
const HP_PANEL_BG: &str = "ui/subgame/zg/zgxb.tga";
const HP_BAR_BG: &str = "ui/subgame/zg/zgxc.tga";
const HP_BAR_FILL: &str = "ui/subgame/zg/zgxc1.tga";
const PLAYER_ICON: &str = "ui/subgame/zg/ngh.tga";
const BOSS_ICON: &str = "ui/subgame/zg/lk.tga";
const TIMER_BADGE: &str = "ui/subgame/zg/sjb.tga";
const ACTION_BTN: &str = "ui/subgame/zg/zgan";

const SETUP_PANEL_RECT: [f64; 4] = [577., 0., 800., 600.];
const TRAP_COLS: [f64; 3] = [605., 665., 725.];
const TRAP_ROWS: [f64; 3] = [294., 352., 410.];
const TRAP_W: f64 = 60.;
const TRAP_H: f64 = 58.;
const ROTATE_RECT: [f64; 4] = [628., 90., 773., 118.];
const START_BTN_RECT: [f64; 4] = [603., 472., 784., 504.];
const UNDO_BTN_RECT: [f64; 4] = [603., 506., 784., 538.];
const SETUP_EXIT_RECT: [f64; 4] = [603., 542., 784., 574.];

const HP_PANEL_RECT: [f64; 4] = [0., 0., 139., 104.];
const PLAYER_BAR_RECT: [f64; 4] = [1., 11., 137., 47.];
const BOSS_BAR_RECT: [f64; 4] = [1., 55., 137., 91.];
const PLAYER_ICON_RECT: [f64; 4] = [14., 12., 46., 44.];
const BOSS_ICON_RECT: [f64; 4] = [14., 57., 46., 89.];
const TIMER_BADGE_RECT: [f64; 4] = [682., 57., 800., 92.];
const ACTIVE_SHOP_RECT: [f64; 4] = [682., 102., 794., 132.];
const ACTIVE_EXIT_RECT: [f64; 4] = [682., 136., 794., 166.];

const TOOL_BAR_RECT: [f64; 4] = [0., 543., 269., 600.];
const TOOL_XS: [f64; 5] = [3., 56., 109., 162., 215.];
const TOOL_Y: f64 = 543.;
const TOOL_W: f64 = 54.;
const TOOL_H: f64 = 55.;

const SHOP_PANEL_RECT: [f64; 4] = [168., 96., 632., 504.];
const SHOP_DEC_RECT: [f64; 4] = [446., 136., 476., 162.];
const SHOP_INC_RECT: [f64; 4] = [534., 136., 564., 162.];
const SHOP_BACK_RECT: [f64; 4] = [310., 456., 490., 488.];

const GOLD: [f64; 4] = [1.0, 0.984, 0.122, 1.0];
const CREAM: [f64; 4] = [0.96, 0.95, 0.86, 1.0];
const MUTED: [f64; 4] = [0.72, 0.74, 0.78, 1.0];
const FACINGS: [&str; 4] = ["东", "南", "西", "北"];

#[derive(Default)]
pub(crate) struct HudOutput {
    pub selected_trap: usize,
    pub trap_facing: usize,
    pub start: bool,
    pub undo: bool,
    pub shop: bool,
    pub exit: bool,
    pub use_tool: Option<u32>,
    pub pointer_captured: bool,
}

#[derive(Default)]
pub(crate) struct ShopOutput {
    pub quantity: i32,
    pub buy: Option<u32>,
    pub close: bool,
}

fn pointer_from_canvas(canvas: &Canvas<'_>) -> Pointer {
    let ui = canvas.ui;
    Pointer {
        x: (f64::from(ui.mouse_pos_x()) - canvas.x) / canvas.scale,
        y: (f64::from(ui.mouse_pos_y()) - canvas.y) / canvas.scale,
        press: ui.mouse_clicked(0),
        release: false,
        down: ui.mouse_down(0),
    }
}

fn draw_panel_bg(
    canvas: &Canvas<'_>,
    atlas: &IPal3UiAtlas,
    path: &str,
    fallback_sprite: Option<&ComRc<ISprite>>,
    rect: [f64; 4],
) {
    if let Some(sprite) = atlas.sprite(path) {
        canvas.sprite(Some(&sprite), rect);
    } else if let Some(sprite) = fallback_sprite {
        canvas.sprite(Some(sprite), rect);
    } else {
        canvas.fill(rect, [0.06, 0.08, 0.15, 0.92]);
    }
}

fn draw_border(canvas: &Canvas<'_>, [x0, y0, x1, y1]: [f64; 4], thickness: f64, color: [f64; 4]) {
    canvas.fill([x0, y0, x1, y0 + thickness], color);
    canvas.fill([x0, y1 - thickness, x1, y1], color);
    canvas.fill([x0, y0, x0 + thickness, y1], color);
    canvas.fill([x1 - thickness, y0, x1, y1], color);
}

fn draw_action_button(
    canvas: &Canvas<'_>,
    atlas: &IPal3UiAtlas,
    pointer: Pointer,
    rect: [f64; 4],
    label: &str,
    enabled: bool,
) -> bool {
    let [x0, y0, x1, y1] = rect;
    let over = enabled && pointer.over(x0, y0, x1 - x0, y1 - y0);
    let suffix = if !enabled {
        "0"
    } else {
        variant(over, pointer.down)
    };
    let path = format!("{ACTION_BTN}{suffix}.tga");
    if let Some(sprite) = atlas
        .sprite(&path)
        .or_else(|| atlas.sprite(&format!("{ACTION_BTN}0.tga")))
    {
        canvas.sprite(Some(&sprite), rect);
    } else {
        let fill = if !enabled {
            [0.10, 0.12, 0.18, 0.72]
        } else if over && pointer.down {
            [0.28, 0.36, 0.52, 0.95]
        } else if over {
            [0.20, 0.28, 0.44, 0.95]
        } else {
            [0.12, 0.17, 0.30, 0.92]
        };
        canvas.fill(rect, fill);
        draw_border(canvas, rect, 1., [0.55, 0.62, 0.76, 0.8]);
    }
    let text_color = if !enabled {
        MUTED
    } else if over {
        GOLD
    } else {
        CREAM
    };
    let approx_width = label.chars().count() as f64 * 14.;
    let tx = (x0 + (x1 - x0 - approx_width) * 0.5).max(x0 + 6.);
    let ty = y0 + (y1 - y0 - 15.) * 0.5;
    canvas.text(tx, ty, 15., text_color, label);
    over && pointer.press
}

fn draw_wrapped_text(
    canvas: &Canvas<'_>,
    text: &str,
    [x0, y0, x1, y1]: [f64; 4],
    font_size: f64,
    color: [f64; 4],
) {
    let max_cols = (((x1 - x0) / (font_size * 0.95)).floor() as usize).max(6);
    let line_height = font_size + 4.;
    let mut y = y0;
    for paragraph in text.lines() {
        let mut line = String::new();
        let mut count = 0usize;
        for ch in paragraph.chars() {
            let weight = if ch.is_ascii() { 1 } else { 2 };
            if count + weight > max_cols * 2 && !line.is_empty() {
                if y + font_size <= y1 {
                    canvas.text(x0, y, font_size, color, &line);
                }
                y += line_height;
                line.clear();
                count = 0;
            }
            line.push(ch);
            count += weight;
        }
        if !line.is_empty() && y + font_size <= y1 {
            canvas.text(x0, y, font_size, color, &line);
            y += line_height;
        }
    }
}

fn draw_hp_bar(
    canvas: &Canvas<'_>,
    atlas: &IPal3UiAtlas,
    bar_rect: [f64; 4],
    icon_path: &str,
    icon_rect: [f64; 4],
    value: i32,
    max_value: i32,
) {
    let [x0, y0, x1, y1] = bar_rect;
    if let Some(bg) = atlas.sprite(HP_BAR_BG) {
        canvas.sprite(Some(&bg), bar_rect);
    } else {
        canvas.fill(bar_rect, [0.10, 0.10, 0.16, 0.85]);
    }
    let ratio = (f64::from(value.max(0)) / f64::from(max_value.max(1))).clamp(0., 1.);
    if ratio > 0. {
        let fill_x1 = x0 + (x1 - x0) * ratio;
        if let Some(fill) = atlas.sprite(HP_BAR_FILL) {
            let u0 = f64::from(fill.u0());
            let u1 = u0 + (f64::from(fill.u1()) - u0) * ratio;
            canvas.sprite_uv(
                &fill,
                [x0, y0, fill_x1, y1],
                [u0, f64::from(fill.v0()), u1, f64::from(fill.v1())],
            );
        } else {
            canvas.fill(
                [x0 + 2., y0 + 2., fill_x1 - 2., y1 - 2.],
                [0.85, 0.20, 0.20, 0.92],
            );
        }
    }
    if let Some(icon) = atlas.sprite(icon_path) {
        canvas.sprite(Some(&icon), icon_rect);
    }
    canvas.text(
        icon_rect[2] + 8.,
        y0 + 10.,
        15.,
        CREAM,
        &format!("{}", value.max(0)),
    );
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_hud(
    ui: &ComRc<IUiHost>,
    atlas: &IPal3UiAtlas,
    arena: &GhostHuntArena,
    stats: &StatsData,
    held: [(u32, i32); 5],
    money: i32,
    counters: Option<(u32, i32)>,
    rotate_key: bool,
    escape: bool,
) -> HudOutput {
    let mut out = HudOutput {
        selected_trap: arena.selected_trap,
        trap_facing: arena.trap_facing,
        exit: escape,
        ..Default::default()
    };
    let Some(canvas) = Canvas::fitted(ui, None) else {
        return out;
    };
    let pointer = pointer_from_canvas(&canvas);

    match counters {
        None => {
            draw_panel_bg(&canvas, atlas, SETUP_BG, None, SETUP_PANEL_RECT);
            out.pointer_captured = pointer.over(
                SETUP_PANEL_RECT[0],
                SETUP_PANEL_RECT[1],
                SETUP_PANEL_RECT[2] - SETUP_PANEL_RECT[0],
                SETUP_PANEL_RECT[3] - SETUP_PANEL_RECT[1],
            );

            canvas.text(618., 8., 15., GOLD, &format!("第 {} 关", arena.level()));
            canvas.text(688., 8., 15., GOLD, &format!("金钱 {money}"));

            if let Some(trap) = arena.traps().get(out.selected_trap) {
                canvas.text(628., 44., 15., CREAM, &trap.name);
                canvas.text(628., 68., 14., GOLD, &format!("费用：{}", trap.price));
                if trap.trigger == 1 {
                    let rot_clicked = draw_action_button(
                        &canvas,
                        atlas,
                        pointer,
                        ROTATE_RECT,
                        &format!("方向：{}", FACINGS[out.trap_facing % 4]),
                        true,
                    );
                    if rot_clicked || rotate_key {
                        out.trap_facing = (out.trap_facing + 1) % 4;
                    }
                } else {
                    canvas.text(628., 94., 13., MUTED, "左键点击地面布置");
                }
                draw_wrapped_text(
                    &canvas,
                    &trap.description,
                    [623., 131., 778., 274.],
                    13.,
                    CREAM,
                );
            }

            // 3x3 trap selector grid (retail zg0..zg8 at X=[605,665,725], Y=[294,352,410], 60x58).
            for (index, trap) in arena.traps().iter().take(9).enumerate() {
                let x = TRAP_COLS[index % 3];
                let y = TRAP_ROWS[index / 3];
                let rect = [x, y, x + TRAP_W, y + TRAP_H];
                let affordable = money >= trap.price;
                let over = pointer.over(x, y, TRAP_W, TRAP_H);
                let sprite = if !affordable {
                    atlas
                        .sprite(&format!("ui/subgame/zg/zg{index}3.tga"))
                        .or_else(|| atlas.sprite(&format!("ui/subgame/zg/zg{index}0.tga")))
                } else {
                    let v = variant(over || index == out.selected_trap, pointer.down && over);
                    atlas
                        .sprite(&format!("ui/subgame/zg/zg{index}{v}.tga"))
                        .or_else(|| atlas.sprite(&format!("ui/subgame/zg/zg{index}0.tga")))
                };
                if let Some(sprite) = sprite {
                    canvas.sprite(Some(&sprite), rect);
                } else {
                    canvas.fill(
                        rect,
                        if index == out.selected_trap {
                            [0.24, 0.30, 0.46, 0.92]
                        } else {
                            [0.10, 0.13, 0.22, 0.88]
                        },
                    );
                    canvas.text(x + 6., y + 20., 13., CREAM, &format!("{}", index + 1));
                }
                if index == out.selected_trap {
                    draw_border(&canvas, rect, 2., GOLD);
                }
                if over && pointer.press {
                    out.selected_trap = index;
                }
            }

            if draw_action_button(&canvas, atlas, pointer, START_BTN_RECT, "开始捉鬼", true) {
                out.start = true;
            }
            if draw_action_button(&canvas, atlas, pointer, UNDO_BTN_RECT, "撤销机关", true) {
                out.undo = true;
            }
            if draw_action_button(&canvas, atlas, pointer, SETUP_EXIT_RECT, "退出游戏", true) {
                out.exit = true;
            }
        }
        Some((seconds, health)) => {
            // Top-left HP panel (retail zgxb.tga [0,0,139,104]).
            draw_panel_bg(&canvas, atlas, HP_PANEL_BG, None, HP_PANEL_RECT);
            draw_hp_bar(
                &canvas,
                atlas,
                PLAYER_BAR_RECT,
                PLAYER_ICON,
                PLAYER_ICON_RECT,
                health,
                100,
            );
            draw_hp_bar(
                &canvas,
                atlas,
                BOSS_BAR_RECT,
                BOSS_ICON,
                BOSS_ICON_RECT,
                arena.boss_health().unwrap_or(0),
                100,
            );

            // Top-right timer badge (retail sjb.tga [682,57,800,92] + digits y=20..70).
            if let Some(badge) = atlas.sprite(TIMER_BADGE) {
                canvas.sprite(Some(&badge), TIMER_BADGE_RECT);
            } else {
                canvas.fill(TIMER_BADGE_RECT, [0.08, 0.10, 0.18, 0.88]);
            }
            let timer_color = if seconds < 30 {
                [1.0, 0.35, 0.25, 1.0]
            } else {
                GOLD
            };
            canvas.text(
                694.,
                22.,
                28.,
                timer_color,
                &format!("{:02}:{:02}", seconds / 60, seconds % 60),
            );

            if draw_action_button(&canvas, atlas, pointer, ACTIVE_SHOP_RECT, "道具商店", true) {
                out.shop = true;
            }
            if draw_action_button(&canvas, atlas, pointer, ACTIVE_EXIT_RECT, "退出游戏", true) {
                out.exit = true;
            }

            // Bottom-left 5-tool bar (retail zgdj.tga [0,543,269,600], zgdj1..5 at X=[3,56,109,162,215]).
            draw_panel_bg(&canvas, atlas, TOOL_BAR_BG, None, TOOL_BAR_RECT);
            let mut hovered_tip: Option<String> = None;
            for (slot, (item, count)) in held.into_iter().enumerate() {
                let x = TOOL_XS[slot];
                let rect = [x, TOOL_Y, x + TOOL_W, TOOL_Y + TOOL_H];
                let available = if item == CURSE_TOOL {
                    (health - 1).max(0)
                } else {
                    count
                };
                let enabled =
                    available > 0 && !(item == SHADOW_TOOL && !cfg!(any(vulkan, wgpu_web)));
                let aiming = arena.aiming_tool() == Some(item);
                let over = pointer.over(x, TOOL_Y, TOOL_W, TOOL_H);
                let idx = slot + 1;
                let sprite = if !enabled {
                    atlas
                        .sprite(&format!("ui/subgame/zg/zgdj{idx}3.tga"))
                        .or_else(|| atlas.sprite(&format!("ui/subgame/zg/zgdj{idx}0.tga")))
                } else {
                    let v = variant(over || aiming, pointer.down && over);
                    atlas
                        .sprite(&format!("ui/subgame/zg/zgdj{idx}{v}.tga"))
                        .or_else(|| atlas.sprite(&format!("ui/subgame/zg/zgdj{idx}0.tga")))
                };
                if let Some(sprite) = sprite {
                    canvas.sprite(Some(&sprite), rect);
                } else {
                    canvas.fill(
                        rect,
                        if enabled {
                            [0.14, 0.18, 0.30, 0.90]
                        } else {
                            [0.08, 0.08, 0.12, 0.72]
                        },
                    );
                }
                if aiming {
                    draw_border(&canvas, rect, 2., GOLD);
                }
                let badge = if item == CURSE_TOOL {
                    "1HP".to_owned()
                } else {
                    format!("{available}")
                };
                canvas.text(
                    x + 6.,
                    TOOL_Y + TOOL_H - 16.,
                    12.,
                    if enabled { GOLD } else { MUTED },
                    &badge,
                );
                if over {
                    if let Some(def) = stats.item(item) {
                        hovered_tip = Some(if aiming {
                            format!("取消投掷{}", def.name)
                        } else if item == CURSE_TOOL {
                            format!("{}（消耗1体力）", def.name)
                        } else {
                            format!("{}（持有 {available}）", def.name)
                        });
                    }
                    if enabled && pointer.press {
                        out.use_tool = Some(item);
                    }
                }
            }

            if let Some(tip) =
                hovered_tip.or_else(|| arena.aiming_tool().map(|_| "左键选择投掷方向".to_owned()))
            {
                canvas.fill([4., 514., 269., 539.], [0.06, 0.08, 0.15, 0.86]);
                canvas.text(10., 519., 14., GOLD, &tip);
            }

            out.pointer_captured = pointer.over(
                HP_PANEL_RECT[0],
                HP_PANEL_RECT[1],
                HP_PANEL_RECT[2] - HP_PANEL_RECT[0],
                HP_PANEL_RECT[3] - HP_PANEL_RECT[1],
            ) || pointer.over(
                TOOL_BAR_RECT[0],
                TOOL_BAR_RECT[1],
                TOOL_BAR_RECT[2] - TOOL_BAR_RECT[0],
                TOOL_BAR_RECT[3] - TOOL_BAR_RECT[1],
            ) || pointer.over(680., 16., 120., 154.);
        }
    }

    out
}

pub(crate) fn draw_shop(
    ui: &ComRc<IUiHost>,
    atlas: &IPal3UiAtlas,
    dialog_bg: Option<&ComRc<ISprite>>,
    stats: &StatsData,
    held: [(u32, i32); 5],
    money: i32,
    quantity: i32,
    escape: bool,
) -> ShopOutput {
    let mut out = ShopOutput {
        quantity: quantity.clamp(1, 99),
        buy: None,
        close: escape,
    };
    let Some(canvas) = Canvas::fitted(ui, None) else {
        return out;
    };
    let pointer = pointer_from_canvas(&canvas);

    canvas.fill([0., 0., 800., 600.], [0.0, 0.0, 0.0, 0.45]);
    draw_panel_bg(
        &canvas,
        atlas,
        "ui/GameMainUI/MUIDialog/Normal/DlgBackground.tga",
        dialog_bg,
        SHOP_PANEL_RECT,
    );

    canvas.text(196., 114., 18., GOLD, "捉鬼道具商店");
    canvas.text(196., 140., 15., CREAM, &format!("金钱：{money}"));
    canvas.text(392., 140., 15., CREAM, "数量：");
    if draw_action_button(
        &canvas,
        atlas,
        pointer,
        SHOP_DEC_RECT,
        "-",
        out.quantity > 1,
    ) {
        out.quantity = (out.quantity - 1).max(1);
    }
    canvas.text(494., 140., 15., GOLD, &format!("{}", out.quantity));
    if draw_action_button(
        &canvas,
        atlas,
        pointer,
        SHOP_INC_RECT,
        "+",
        out.quantity < 99,
    ) {
        out.quantity = (out.quantity + 1).min(99);
    }

    for (slot, (id, count)) in held.into_iter().enumerate() {
        let Some(item) = stats.item(id) else {
            continue;
        };
        let row_y = 178. + slot as f64 * 54.;
        let icon_rect = [194., row_y, 240., row_y + 46.];
        if let Some(icon) = atlas.sprite(&format!("ui/subgame/zg/zgdj{}0.tga", slot + 1)) {
            canvas.sprite(Some(&icon), icon_rect);
        } else {
            canvas.fill(icon_rect, [0.12, 0.16, 0.28, 0.90]);
        }
        canvas.text(252., row_y + 4., 15., CREAM, &item.name);
        canvas.text(
            252.,
            row_y + 24.,
            13.,
            MUTED,
            &format!("单价：{}   持有：{count}", item.price),
        );
        let can_buy =
            count + out.quantity <= 99 && money >= item.price.saturating_mul(out.quantity);
        let buy_rect = [504., row_y + 8., 606., row_y + 38.];
        if draw_action_button(&canvas, atlas, pointer, buy_rect, "购买", can_buy) {
            out.buy = Some(id);
        }
    }

    if draw_action_button(&canvas, atlas, pointer, SHOP_BACK_RECT, "返回捉鬼", true) {
        out.close = true;
    }

    out
}
