use common::store_ext::StoreExt2;
use crosscom::ComRc;
use radiance::comdef::IUiHost;

use super::canvas::Canvas;
use crate::openpal3::{
    asset_manager::AssetManager,
    comdef::IPal3UiAtlas,
    encampment::language_entry,
    ghost_hunt::{GhostHuntArena, GhostHuntEarnings, GhostHuntResult, GhostHuntWinPage},
};

const VICTORY_BANNER: &str = "ui/subgame/zg/yxsl.tga";
const LANGUAGE: &str = "/basedata/basedata/AssisLang.lang";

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
}

#[derive(PartialEq, Eq)]
pub(crate) enum ResultAction {
    Idle,
    Acknowledge,
    Next,
    Retry,
    Exit,
}

pub(crate) fn draw_victory_banner(ui: &ComRc<IUiHost>, atlas: &IPal3UiAtlas) -> bool {
    let Some(canvas) = Canvas::fitted(ui, None) else {
        return false;
    };
    let Some(sprite) = atlas.sprite(VICTORY_BANNER) else {
        return false;
    };
    // Native PAL3A 0x51bb73 places the victory sprite at (243, 50).
    canvas.sprite(Some(&sprite), [243., 50., 623., 150.]);
    true
}

pub(crate) fn draw(
    ui: &imgui::Ui,
    arena: &GhostHuntArena,
    result: GhostHuntResult,
    banner_drawn: bool,
    escape: bool,
) -> ResultAction {
    use ResultAction::*;

    let confirm = ui.is_key_pressed_no_repeat(imgui::Key::Enter)
        || ui.is_key_pressed_no_repeat(imgui::Key::Space);
    if banner_drawn {
        return if confirm || escape || ui.is_mouse_clicked(imgui::MouseButton::Left) {
            Acknowledge
        } else {
            Idle
        };
    }

    let text = &arena.result_text;
    let center = ui.io().display_size.map(|size| size * 0.5);
    ui.window("捉鬼小游戏##ghost_hunt_result")
        .position(center, imgui::Condition::Always)
        .position_pivot([0.5, 0.5])
        .size_constraints([280., 0.], [440., f32::MAX])
        .always_auto_resize(true)
        .movable(false)
        .collapsible(false)
        .build(|| {
            if result != GhostHuntResult::Won {
                ui.text(&text.retry);
                return choice(ui, confirm, escape, Retry);
            }
            match arena.win_page() {
                Some(GhostHuntWinPage::Victory) => ui.text("捉鬼成功"),
                Some(GhostHuntWinPage::Earnings) => {
                    if let Some(score) = arena.earnings() {
                        let [title, time, combo, costs, subtotal, payout] = &text.score;
                        let time_rate = GhostHuntEarnings::TIME_RATE;
                        let combo_rate = GhostHuntEarnings::COMBO_RATE;
                        let base = GhostHuntEarnings::BASE;
                        ui.text(title);
                        ui.separator();
                        ui.text(format!(
                            "{time}: {} × {time_rate} = {}",
                            score.seconds_left,
                            score.seconds_left as i32 * time_rate
                        ));
                        ui.text(format!(
                            "{combo}: {} × {combo_rate} = {}",
                            score.combo_links,
                            score.combo_links as i32 * combo_rate
                        ));
                        ui.text(format!(
                            "{costs}: {base} - {} = {}",
                            score.costs,
                            base - score.costs
                        ));
                        ui.text(format!("{subtotal}: {}", score.subtotal));
                        ui.text(format!("{payout}: {}", score.payout));
                    }
                }
                Some(GhostHuntWinPage::NextRound) => {
                    ui.text(&text.next);
                    return choice(ui, confirm, escape, Next);
                }
                Some(GhostHuntWinPage::Complete) => {
                    ui.text_wrapped(&text.complete);
                }
                Some(GhostHuntWinPage::Dismissed) => return Exit,
                None => return Idle,
            }
            if ui.button("确定") || confirm || escape {
                Acknowledge
            } else {
                Idle
            }
        })
        .unwrap_or(Idle)
}

fn choice(ui: &imgui::Ui, confirm: bool, escape: bool, accepted: ResultAction) -> ResultAction {
    let yes = ui.button("是");
    ui.same_line();
    if ui.button("否") || escape {
        ResultAction::Exit
    } else if yes || confirm {
        accepted
    } else {
        ResultAction::Idle
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
    }
}
