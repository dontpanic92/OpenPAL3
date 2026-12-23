use common::store_ext::StoreExt2;
use crosscom::ComRc;
use radiance::comdef::IUiHost;
use radiance_scripting::comdef::services::ISprite;

use super::canvas::{Canvas, Pointer, variant};
use crate::openpal3::{
    asset_manager::AssetManager,
    comdef::IPal3UiAtlas,
    encampment::language_entry,
    ghost_hunt::{GhostHuntArena, GhostHuntEarnings, GhostHuntResult, GhostHuntWinPage},
};

const VICTORY_BANNER: &str = "ui/subgame/zg/yxsl.tga";
const DIALOG_ART: &str = "ui/GameMainUI/MUIDialog/Normal";
const LANGUAGE: &str = "/basedata/basedata/AssisLang.lang";

// Native PAL3A 0x51bb73–0x51c087 & MUIDialog 0x49b7d3–0x49bcd4 (800x600 virtual space).
const VICTORY_RECT: [f64; 4] = [243., 50., 625., 150.];
const EARNINGS_RECT: [f64; 4] = [243., 192., 623., 360.];
const COMPLETE_RECT: [f64; 4] = [284., 184., 516., 316.];
const CHOICE_RECT: [f64; 4] = [250., 200., 506., 328.];
const YES_BUTTON: [f64; 4] = [276., 298., 366., 323.];
const NO_BUTTON: [f64; 4] = [390., 298., 480., 323.];
const EARNINGS_TEXT_POS: [f64; 2] = [271., 210.];
const COMPLETE_TEXT_POS: [f64; 2] = [296., 196.];
const NEXT_ROUND_TEXT_POS: [f64; 2] = [308., 226.];
const RETRY_TEXT_POS: [f64; 2] = [294., 226.];

// UIStaticFlex (0x44bd54) opens/closes over 0.5s; MUIDialog (0x49be69) arms after > 600ms.
const FLEX_ANIM_SEC: f32 = 0.5;
const MODAL_ARM_SEC: f32 = 0.6;

pub(crate) struct ResultText {
    next: String,
    retry: String,
    complete: String,
    score: [String; 6],
}

impl ResultText {
    pub(crate) fn load(assets: &AssetManager) -> Self {
        let language = assets.vfs().read_to_end_from_gbk(LANGUAGE);
        if let Err(error) = &language {
            log::warn!("Cannot read PAL3A Ghost Hunt result text: {error}");
        }
        Self::from_language(language.as_deref().ok())
    }

    fn from_language(language: Option<&str>) -> Self {
        let label = |key, fallback: &str| {
            if let Some(language) = language {
                if let Some(text) = language_entry(language, key) {
                    return text.trim().to_owned();
                }
                log::warn!("Missing PAL3A Ghost Hunt result string {key}");
            }
            fallback.to_owned()
        };
        Self {
            next: label("Lang406", "是否进行下一关"),
            retry: label("Lang407", "游戏失败，是否重玩"),
            complete: label("Lang421", "五关全部完成"),
            score: [
                label("Lang445", "积分计算"),
                label("Lang446", "剩余时间"),
                label("Lang447", "连击次数"),
                label("Lang448", "消耗金钱"),
                label("Lang449", "总 积 分"),
                label("Lang450", "奖    金"),
            ],
        }
    }

    /// Formats the earnings breakdown matching native PAL3A 0x51ca8b–0x51cbcb (`0x5f96a0`).
    fn format_earnings(&self, score: &GhostHuntEarnings) -> String {
        let [title, time, combo, costs, subtotal, payout] = &self.score;
        let pad = |value: u32| {
            if value >= 100 {
                format!("{value}")
            } else if value >= 10 {
                format!("{value} ")
            } else {
                format!("{value}  ")
            }
        };
        let time_points = score.seconds_left as i32 * GhostHuntEarnings::TIME_RATE;
        let combo_points = score.combo_links as i32 * GhostHuntEarnings::COMBO_RATE;
        let cost_points = GhostHuntEarnings::BASE - score.costs;
        format!(
            "                {title}\n    {time}: {}   x40     {time_points}\n    {combo}: {}   x700    {combo_points}\n    {costs}:               {cost_points}\n    {subtotal}:               {}\n    {payout}:               {}",
            pad(score.seconds_left),
            pad(score.combo_links),
            score.subtotal,
            score.payout,
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ModalKind {
    Victory,
    Earnings,
    NextRound,
    Complete,
    Retry,
}

impl ModalKind {
    fn from_state(result: GhostHuntResult, win_page: Option<GhostHuntWinPage>) -> Option<Self> {
        if result != GhostHuntResult::Won {
            return Some(Self::Retry);
        }
        match win_page {
            Some(GhostHuntWinPage::Victory) => Some(Self::Victory),
            Some(GhostHuntWinPage::Earnings) => Some(Self::Earnings),
            Some(GhostHuntWinPage::NextRound) => Some(Self::NextRound),
            Some(GhostHuntWinPage::Complete) => Some(Self::Complete),
            Some(GhostHuntWinPage::Dismissed) | None => None,
        }
    }

    fn is_flex(self) -> bool {
        matches!(self, Self::Earnings | Self::Complete)
    }

    fn target_rect(self) -> [f64; 4] {
        match self {
            Self::Victory => VICTORY_RECT,
            Self::Earnings => EARNINGS_RECT,
            Self::Complete => COMPLETE_RECT,
            Self::NextRound | Self::Retry => CHOICE_RECT,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct ResultInput {
    pub enter: bool,
    pub space: bool,
    pub escape: bool,
    pub any_key_or_click: bool,
}

impl ResultInput {
    pub(crate) fn from_imgui(ui: &imgui::Ui, escape: bool) -> Self {
        let enter = ui.is_key_pressed_no_repeat(imgui::Key::Enter)
            || ui.is_key_pressed_no_repeat(imgui::Key::KeypadEnter);
        let space = ui.is_key_pressed_no_repeat(imgui::Key::Space);
        let any_key_or_click = enter
            || space
            || escape
            || ui.is_mouse_clicked(imgui::MouseButton::Left)
            || ui.is_mouse_clicked(imgui::MouseButton::Right)
            || ui.is_mouse_clicked(imgui::MouseButton::Middle)
            || [
                imgui::Key::Tab,
                imgui::Key::LeftArrow,
                imgui::Key::RightArrow,
                imgui::Key::UpArrow,
                imgui::Key::DownArrow,
                imgui::Key::Escape,
            ]
            .into_iter()
            .any(|key| ui.is_key_pressed_no_repeat(key));
        Self {
            enter,
            space,
            escape,
            any_key_or_click,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ResultAction {
    Idle,
    Acknowledge,
    Next,
    Retry,
    Exit,
}

#[derive(Debug, Default)]
pub(crate) struct ResultPanelState {
    kind: Option<ModalKind>,
    open_elapsed: f32,
    arm_elapsed: Option<f32>,
    close_elapsed: Option<f32>,
    held: i32,
}

impl ResultPanelState {
    pub(crate) fn reset(&mut self) {
        self.kind = None;
        self.open_elapsed = 0.;
        self.arm_elapsed = None;
        self.close_elapsed = None;
        self.held = -1;
    }

    fn sync_kind(&mut self, kind: ModalKind) {
        if self.kind != Some(kind) {
            self.kind = Some(kind);
            self.open_elapsed = 0.;
            self.arm_elapsed = None;
            self.close_elapsed = None;
            self.held = -1;
        }
    }

    fn ready(&self) -> bool {
        self.arm_elapsed
            .is_some_and(|elapsed| elapsed > MODAL_ARM_SEC)
    }

    fn flex_open(&self) -> bool {
        self.open_elapsed >= FLEX_ANIM_SEC && self.close_elapsed.is_none()
    }

    fn animated_rect(&self, target: [f64; 4]) -> [f64; 4] {
        if let Some(close) = self.close_elapsed {
            let t = (close / FLEX_ANIM_SEC).clamp(0., 1.) as f64;
            lerp_rect(target, center_box(target), t)
        } else if self.open_elapsed < FLEX_ANIM_SEC {
            let t = (self.open_elapsed / FLEX_ANIM_SEC).clamp(0., 1.) as f64;
            lerp_rect(center_box(target), target, t)
        } else {
            target
        }
    }

    fn step(
        &mut self,
        kind: ModalKind,
        dt: f32,
        input: ResultInput,
        pointer: Pointer,
    ) -> ResultAction {
        self.sync_kind(kind);

        if kind == ModalKind::Victory {
            return if input.any_key_or_click {
                ResultAction::Acknowledge
            } else {
                ResultAction::Idle
            };
        }

        // Native MUIDialog::Update (0x49be69 / 0x4509e8): first frame seeds the timer,
        // then strictly > 600ms arms dismissal/buttons.
        if !self.ready() {
            self.arm_elapsed = Some(self.arm_elapsed.map_or(0., |elapsed| elapsed + dt));
        }

        if kind.is_flex() {
            if let Some(close) = &mut self.close_elapsed {
                *close += dt;
                return if *close >= FLEX_ANIM_SEC {
                    ResultAction::Acknowledge
                } else {
                    ResultAction::Idle
                };
            }
            self.open_elapsed = (self.open_elapsed + dt).min(FLEX_ANIM_SEC);
            if self.ready() && input.any_key_or_click {
                self.close_elapsed = Some(0.);
            }
            return ResultAction::Idle;
        }

        // Choice modal (MUIDialog type 2, DLG_YESNO): 0x49beca–0x49bf68.
        if !self.ready() {
            if pointer.release {
                self.held = -1;
            }
            return ResultAction::Idle;
        }

        let [yx0, yy0, yx1, yy1] = YES_BUTTON;
        let [nx0, ny0, nx1, ny1] = NO_BUTTON;
        let yes_click = pointer.button(
            &mut self.held,
            0,
            pointer.over(yx0, yy0, yx1 - yx0, yy1 - yy0),
        );
        let no_click = pointer.button(
            &mut self.held,
            1,
            pointer.over(nx0, ny0, nx1 - nx0, ny1 - ny0),
        );
        if pointer.release {
            self.held = -1;
        }

        let accepted = match kind {
            ModalKind::NextRound => ResultAction::Next,
            ModalKind::Retry => ResultAction::Retry,
            _ => ResultAction::Idle,
        };
        if yes_click || input.enter || input.space {
            accepted
        } else if no_click || input.escape {
            ResultAction::Exit
        } else {
            ResultAction::Idle
        }
    }
}

pub(crate) fn update_and_draw(
    host: &ComRc<IUiHost>,
    atlas: &IPal3UiAtlas,
    dialog_background: Option<&ComRc<ISprite>>,
    note_sprites: &[Option<ComRc<ISprite>>; 9],
    arena: &mut GhostHuntArena,
    result: GhostHuntResult,
    input: ResultInput,
    delta_sec: f32,
    advance: bool,
) -> ResultAction {
    let win_page = arena.win_page();
    if result == GhostHuntResult::Won && win_page == Some(GhostHuntWinPage::Dismissed) {
        return ResultAction::Exit;
    }
    let Some(kind) = ModalKind::from_state(result, win_page) else {
        return ResultAction::Idle;
    };
    let Some(canvas) = Canvas::fitted(host, None) else {
        return ResultAction::Idle;
    };

    let press = host.mouse_clicked(0);
    let down = host.mouse_down(0);
    let pointer = Pointer {
        x: (f64::from(host.mouse_pos_x()) - canvas.x) / canvas.scale,
        y: (f64::from(host.mouse_pos_y()) - canvas.y) / canvas.scale,
        press,
        release: !press && !down,
        down,
    };

    let action = if advance {
        arena.result_panel.step(kind, delta_sec, input, pointer)
    } else {
        arena.result_panel.sync_kind(kind);
        ResultAction::Idle
    };

    match kind {
        ModalKind::Victory => {
            if let Some(sprite) = atlas.sprite(VICTORY_BANNER) {
                canvas.sprite(Some(&sprite), VICTORY_RECT);
            } else {
                canvas.fill(VICTORY_RECT, [0.12, 0.10, 0.08, 0.92]);
                canvas.text(390., 90., 22., [1., 1., 1., 1.], "捉鬼成功");
            }
        }
        ModalKind::Earnings => {
            let rect = arena.result_panel.animated_rect(kind.target_rect());
            paint_flex_note(&canvas, note_sprites, rect);
            if arena.result_panel.flex_open()
                && let Some(score) = arena.earnings()
            {
                let body = arena.result_text.format_earnings(&score);
                let [tx, ty] = EARNINGS_TEXT_POS;
                canvas.text(tx, ty, 16., [1., 1., 1., 1.], &body);
            }
        }
        ModalKind::Complete => {
            let rect = arena.result_panel.animated_rect(kind.target_rect());
            paint_flex_note(&canvas, note_sprites, rect);
            if arena.result_panel.flex_open() {
                let [tx, ty] = COMPLETE_TEXT_POS;
                let body = format!("\n{}", arena.result_text.complete);
                canvas.text(tx, ty, 16., [1., 1., 1., 1.], &body);
            }
        }
        ModalKind::NextRound | ModalKind::Retry => {
            if let Some(bg) = dialog_background {
                canvas.sprite(Some(bg), CHOICE_RECT);
            } else {
                paint_flex_note(&canvas, note_sprites, CHOICE_RECT);
            }
            let (body, [tx, ty]) = if kind == ModalKind::NextRound {
                (&arena.result_text.next, NEXT_ROUND_TEXT_POS)
            } else {
                (&arena.result_text.retry, RETRY_TEXT_POS)
            };
            canvas.text(tx, ty, 16., [1., 1., 1., 1.], body);
            paint_choice_button(
                &canvas,
                atlas,
                "Yes",
                "是",
                YES_BUTTON,
                pointer,
                arena.result_panel.held == 0,
            );
            paint_choice_button(
                &canvas,
                atlas,
                "No",
                "否",
                NO_BUTTON,
                pointer,
                arena.result_panel.held == 1,
            );
        }
    }

    action
}

fn center_box([x0, y0, x1, y1]: [f64; 4]) -> [f64; 4] {
    let cx = ((x0 + x1) * 0.5).floor();
    let cy = ((y0 + y1) * 0.5).floor();
    [cx - 16., cy - 16., cx + 16., cy + 16.]
}

fn lerp_rect(a: [f64; 4], b: [f64; 4], t: f64) -> [f64; 4] {
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t)
}

fn paint_flex_note(c: &Canvas, notes: &[Option<ComRc<ISprite>>; 9], [x0, y0, x1, y1]: [f64; 4]) {
    if notes.iter().any(Option::is_none) {
        c.fill([x0, y0, x1, y1], [0.12, 0.10, 0.08, 0.92]);
        return;
    }
    let cw = 32_f64.min(((x1 - x0) * 0.5).floor());
    let ch = 32_f64.min(((y1 - y0) * 0.5).floor());
    for (sprite, rect) in notes.iter().zip([
        [x0, y0, x0 + cw, y0 + ch],
        [x0, y1 - ch, x0 + cw, y1],
        [x1 - cw, y1 - ch, x1, y1],
        [x1 - cw, y0, x1, y0 + ch],
        [x0, y0 + ch, x0 + cw, y1 - ch],
        [x0 + cw, y1 - ch, x1 - cw, y1],
        [x1 - cw, y0 + ch, x1, y1 - ch],
        [x0 + cw, y0, x1 - cw, y0 + ch],
        [x0 + cw, y0 + ch, x1 - cw, y1 - ch],
    ]) {
        c.sprite(sprite.as_ref(), rect);
    }
}

fn paint_choice_button(
    c: &Canvas,
    atlas: &IPal3UiAtlas,
    stem: &str,
    fallback_label: &str,
    rect: [f64; 4],
    pointer: Pointer,
    held: bool,
) {
    let [x0, y0, x1, y1] = rect;
    let over = pointer.over(x0, y0, x1 - x0, y1 - y0);
    let state = variant(over, held && pointer.down);
    if let Some(sprite) = atlas.sprite(&format!("{DIALOG_ART}/{stem}{state}.tga")) {
        c.sprite(Some(&sprite), rect);
    } else {
        c.fill(
            rect,
            if over {
                [0.28, 0.22, 0.14, 1.]
            } else {
                [0.18, 0.14, 0.08, 1.]
            },
        );
        c.text(x0 + 36., y0 + 4., 16., [1., 1., 1., 1.], fallback_label);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn idle_pointer() -> Pointer {
        Pointer {
            x: 0.,
            y: 0.,
            press: false,
            release: false,
            down: false,
        }
    }

    fn at_pointer(x: f64, y: f64, press: bool, release: bool, down: bool) -> Pointer {
        Pointer {
            x,
            y,
            press,
            release,
            down,
        }
    }

    #[test]
    fn earnings_formatting_matches_native_pal3a_padding_and_layout() {
        let text = ResultText::from_language(None);
        let score = GhostHuntEarnings {
            seconds_left: 9,
            combo_links: 12,
            costs: 1_500,
            subtotal: 43_260,
            payout: 58_260,
        };
        assert_eq!(
            text.format_earnings(&score),
            "                积分计算\n    剩余时间: 9     x40     360\n    连击次数: 12    x700    8400\n    消耗金钱:               34500\n    总 积 分:               43260\n    奖    金:               58260"
        );
    }

    #[test]
    fn flex_modal_opens_arms_and_closes_over_native_timings() {
        let mut panel = ResultPanelState::default();
        let any = ResultInput {
            any_key_or_click: true,
            ..Default::default()
        };
        let idle = ResultInput::default();

        // First frame seeds arm timer at 0; still opening (t = 0.25s).
        assert_eq!(
            panel.step(ModalKind::Earnings, 0.25, any, idle_pointer()),
            ResultAction::Idle
        );
        assert!(!panel.flex_open());
        let mid = panel.animated_rect(EARNINGS_RECT);
        assert!(mid[0] > EARNINGS_RECT[0] && mid[2] < EARNINGS_RECT[2]);

        // Reaches 0.5s open (text now visible), but arm timer is only 0.25s <= 0.6s.
        assert_eq!(
            panel.step(ModalKind::Earnings, 0.25, any, idle_pointer()),
            ResultAction::Idle
        );
        assert!(panel.flex_open());
        assert_eq!(panel.animated_rect(EARNINGS_RECT), EARNINGS_RECT);

        // Exactly 0.6s is still not armed (strictly > 600ms per 0x450a10 jbe).
        assert_eq!(
            panel.step(ModalKind::Earnings, 0.35, any, idle_pointer()),
            ResultAction::Idle
        );
        assert!(panel.close_elapsed.is_none());

        // Past 0.6s: any key/click starts the 0.5s closing animation and hides text.
        assert_eq!(
            panel.step(ModalKind::Earnings, 0.01, any, idle_pointer()),
            ResultAction::Idle
        );
        assert!(panel.close_elapsed.is_some());
        assert!(!panel.flex_open());

        // Halfway through close animation: still Idle and shrinking toward center.
        assert_eq!(
            panel.step(ModalKind::Earnings, 0.25, idle, idle_pointer()),
            ResultAction::Idle
        );
        let closing = panel.animated_rect(EARNINGS_RECT);
        assert!(closing[0] > EARNINGS_RECT[0] && closing[2] < EARNINGS_RECT[2]);

        // Close finishes at 0.5s and emits Acknowledge.
        assert_eq!(
            panel.step(ModalKind::Earnings, 0.25, idle, idle_pointer()),
            ResultAction::Acknowledge
        );
    }

    #[test]
    fn choice_modal_requires_arming_and_button_press_release_or_shortcuts() {
        let mut panel = ResultPanelState::default();
        let idle = ResultInput::default();
        let yes_press = at_pointer(320., 310., true, false, true);
        let yes_release = at_pointer(320., 310., false, true, false);
        let no_press = at_pointer(435., 310., true, false, true);
        let no_release = at_pointer(435., 310., false, true, false);

        // Unarmed: Enter, Escape, and clicks are ignored.
        assert_eq!(
            panel.step(
                ModalKind::NextRound,
                0.5,
                ResultInput {
                    enter: true,
                    ..idle
                },
                yes_press
            ),
            ResultAction::Idle
        );
        assert_eq!(
            panel.step(ModalKind::NextRound, 0.6, idle, yes_release),
            ResultAction::Idle
        );

        // Armed (> 0.6s after seed): stray click outside buttons does nothing.
        assert_eq!(
            panel.step(
                ModalKind::NextRound,
                0.01,
                ResultInput {
                    any_key_or_click: true,
                    ..idle
                },
                idle_pointer()
            ),
            ResultAction::Idle
        );

        // Press and release inside Yes -> Next.
        assert_eq!(
            panel.step(ModalKind::NextRound, 0.016, idle, yes_press),
            ResultAction::Idle
        );
        assert_eq!(
            panel.step(ModalKind::NextRound, 0.016, idle, yes_release),
            ResultAction::Next
        );

        // Press and release inside No -> Exit.
        assert_eq!(
            panel.step(ModalKind::Retry, 0.0, idle, idle_pointer()),
            ResultAction::Idle
        );
        assert_eq!(
            panel.step(ModalKind::Retry, 0.61, idle, no_press),
            ResultAction::Idle
        );
        assert_eq!(
            panel.step(ModalKind::Retry, 0.016, idle, no_release),
            ResultAction::Exit
        );

        // Keyboard shortcuts on armed Retry: Space/Enter -> Retry, Escape -> Exit.
        assert_eq!(
            panel.step(
                ModalKind::Retry,
                0.016,
                ResultInput {
                    space: true,
                    ..idle
                },
                idle_pointer()
            ),
            ResultAction::Retry
        );
        assert_eq!(
            panel.step(
                ModalKind::Retry,
                0.016,
                ResultInput {
                    escape: true,
                    ..idle
                },
                idle_pointer()
            ),
            ResultAction::Exit
        );
    }

    #[test]
    #[ignore = "requires PAL3A_ASSET_PATH"]
    fn shipped_ghost_hunt_result_art_and_text_are_present() {
        let vfs = packfs::init_virtual_fs(std::env::var("PAL3A_ASSET_PATH").unwrap(), None);
        let language = vfs.read_to_end_from_gbk(LANGUAGE).unwrap();
        for key in [
            "Lang406", "Lang407", "Lang421", "Lang445", "Lang446", "Lang447", "Lang448", "Lang449",
            "Lang450",
        ] {
            assert!(
                language_entry(&language, key).is_some_and(|text| !text.trim().is_empty()),
                "{key}"
            );
        }
        let manifest = vfs
            .read_to_end("/basedata/basedata/ui/UIArtist.plug")
            .unwrap();
        let atlas = crate::openpal3::loaders::pos::parse(&manifest);
        let sprite = atlas.get(VICTORY_BANNER).unwrap();
        assert_eq!((sprite.w, sprite.h), (380, 100));
        assert!(
            !vfs.read_to_end(format!("/basedata/basedata/ui/UILib/{}", sprite.lib))
                .unwrap()
                .is_empty()
        );
        for name in [
            "DlgBackground.tga",
            "Yes0.tga",
            "Yes1.tga",
            "Yes2.tga",
            "No0.tga",
            "No1.tga",
            "No2.tga",
        ] {
            let key = format!("{DIALOG_ART}/{name}");
            let in_atlas = atlas.get(&key).is_some();
            let raw_path = format!("/basedata/basedata/{key}");
            assert!(
                in_atlas
                    || vfs
                        .read_to_end(&raw_path)
                        .is_ok_and(|bytes| !bytes.is_empty()),
                "missing PAL3A MUIDialog art {key}"
            );
        }
        for i in 0..9 {
            let path = format!("/basedata/basedata/ui/flex/Note{i}.tga");
            assert!(
                vfs.read_to_end(&path).is_ok_and(|bytes| !bytes.is_empty()),
                "missing PAL3A flex note art {path}"
            );
        }
    }
}
