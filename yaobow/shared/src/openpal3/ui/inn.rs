use crosscom::ComRc;
use imgui::{Key, Ui};
use radiance::comdef::IUiHost;
use radiance_scripting::comdef::services::{ISprite, ISpriteService};

use super::canvas::{Canvas, Pointer};
use crate::{GameType, openpal3::comdef::IPal3UiAtlas};

const FLAGS: [&str; 3] = [
    "ui/Assistant/Deal/FlagT.tga",
    "ui/Assistant/Deal/FlagM.tga",
    "ui/Assistant/Deal/FlagB.tga",
];
const PROMPT_ART: &str = "ui/GameMainUI/MUIDialog/Normal";

fn raw_root(game: GameType) -> &'static str {
    if game == GameType::PAL3A {
        "ui/SubGame/HockShop/Control"
    } else {
        "SubGame/HockShop/Control"
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InnAction {
    Chat,
    Rest,
    Leave,
    Answer(bool),
}

pub(crate) enum InnView<'a> {
    Choice(&'a [String; 3]),
    Price { text: &'a str, ready: bool },
}

#[derive(Clone, Debug)]
pub(crate) struct InnInput {
    held: i32,
    focus: Option<usize>,
    keyboard_focus: bool,
}

impl Default for InnInput {
    fn default() -> Self {
        Self {
            held: -1,
            focus: None,
            keyboard_focus: false,
        }
    }
}

pub(super) struct InnArt {
    flags: [Option<ComRc<ISprite>>; 3],
    raw: [Option<ComRc<ISprite>>; 3],
    prompt: Option<ComRc<ISprite>>,
    answers: [[Option<ComRc<ISprite>>; 3]; 2],
}

impl InnArt {
    pub(super) fn load(atlas: &IPal3UiAtlas, sprites: &ISpriteService, game: GameType) -> Self {
        let load = |path: &str| {
            let sprite = atlas
                .sprite(path)
                .or_else(|| sprites.load_sprite(&format!("/basedata/basedata/{path}")));
            if sprite.is_none() {
                log::warn!("Cannot load inn artwork {path}");
            }
            sprite
        };
        Self {
            flags: FLAGS.map(load),
            raw: std::array::from_fn(|i| load(&format!("{}/rawbtn{i}.tga", raw_root(game)))),
            prompt: load(&format!("{PROMPT_ART}/DlgBackground.tga")),
            answers: ["Yes", "No"]
                .map(|name| std::array::from_fn(|i| load(&format!("{PROMPT_ART}/{name}{i}.tga")))),
        }
    }

    pub(super) fn paint(
        &self,
        host: &ComRc<IUiHost>,
        ui: &Ui,
        game: GameType,
        view: InnView<'_>,
        input: &mut InnInput,
    ) -> Option<InnAction> {
        let c = Canvas::fitted(host, None)?;
        let p = Pointer {
            x: (f64::from(host.mouse_pos_x()) - c.x) / c.scale,
            y: (f64::from(host.mouse_pos_y()) - c.y) / c.scale,
            press: ui.is_mouse_clicked(imgui::MouseButton::Left),
            release: ui.is_mouse_released(imgui::MouseButton::Left),
            down: host.mouse_down(0),
        };
        let pal3a = game == GameType::PAL3A;
        let event = match view {
            InnView::Choice(labels) => {
                let (x, y, w, h, top) = choice_layout(pal3a);
                c.sprite(self.flags[0].as_ref(), top);
                let hovered = (0..3).find(|&i| p.over(x, y + h * i as f64, w, h));
                let key = |key| ui.is_key_pressed_no_repeat(key);
                let keyboard = pal3a
                    .then(|| {
                        input.focus_choice(
                            hovered,
                            key(Key::Tab),
                            key(Key::UpArrow),
                            key(Key::DownArrow),
                            key(Key::Enter),
                        )
                    })
                    .flatten();
                let mut picked = keyboard;
                for (i, label) in labels.iter().enumerate() {
                    let y = y + h * i as f64;
                    let over = hovered == Some(i);
                    if p.button(&mut input.held, i as i32, over) {
                        picked = Some(i);
                    }
                    let state = button_state(
                        p,
                        input.held,
                        i as i32,
                        over,
                        input.keyboard_focus && input.focus == Some(i),
                    );
                    let inset = if pal3a { 0. } else { 1. };
                    c.sprite(
                        self.flags[1].as_ref(),
                        [
                            x + 1.,
                            y + inset,
                            x + if pal3a { 88. } else { 87. },
                            y + h - inset,
                        ],
                    );
                    c.sprite(self.raw[state].as_ref(), [x, y, x + w, y + h]);
                    let width = f64::from(host.text_width_size(18., label));
                    let offset = if pal3a { 3. } else { 2. } + if state == 2 { 6. } else { 0. };
                    c.menu_text(x + (w - width) * 0.5, y + offset, label, false);
                }
                let y = y + h * 3.;
                c.sprite(
                    self.flags[2].as_ref(),
                    [top[0], y, top[2] - if pal3a { 1. } else { 0. }, y + 11.],
                );
                picked.map(|i| [InnAction::Chat, InnAction::Rest, InnAction::Leave][i])
            }
            InnView::Price { text, ready } => {
                let (panel, yes, no) = price_layout(pal3a);
                c.sprite(self.prompt.as_ref(), panel);
                c.text_wrapped(
                    [panel[0] + 6., panel[1] + 6., panel[2] - 6., panel[3] - 38.],
                    18.,
                    if pal3a {
                        [1.; 4]
                    } else {
                        [1., 251. / 255., 31. / 255., 1.]
                    },
                    text,
                );
                let mut answer = None;
                if ready {
                    for (i, [x, y, right, bottom]) in [yes, no].into_iter().enumerate() {
                        let over = p.over(x, y, right - x, bottom - y);
                        let id = 3 + i as i32;
                        if p.button(&mut input.held, id, over) {
                            answer = Some(InnAction::Answer(i == 0));
                        }
                        let state = button_state(p, input.held, id, over, false);
                        c.sprite(self.answers[i][state].as_ref(), [x, y, right, bottom]);
                    }
                }
                answer
            }
        };
        if !p.down {
            input.held = -1;
        }
        event
    }
}

impl InnInput {
    fn focus_choice(
        &mut self,
        hovered: Option<usize>,
        tab: bool,
        up: bool,
        down: bool,
        enter: bool,
    ) -> Option<usize> {
        if let Some(i) = hovered {
            self.focus = Some(i);
            self.keyboard_focus = false;
            if enter && !tab && !down && !up {
                return self.focus;
            }
        } else if tab {
            self.focus = Some(self.focus.map_or(0, |i| (i + 1) % 3));
            self.keyboard_focus = true;
        } else if down {
            self.focus = Some(self.focus.map_or(0, |i| (i + 1).min(2)));
            self.keyboard_focus = true;
        } else if up {
            self.focus = Some(self.focus.map_or(0, |i| i.saturating_sub(1)));
            self.keyboard_focus = true;
        } else if enter {
            return self.focus;
        }
        None
    }
}

fn button_state(p: Pointer, held: i32, id: i32, over: bool, focused: bool) -> usize {
    if over && p.down && held == id {
        2
    } else {
        usize::from(over || focused)
    }
}

fn choice_layout(pal3a: bool) -> (f64, f64, f64, f64, [f64; 4]) {
    if pal3a {
        (357., 173., 89., 25., [367., 147., 434., 173.])
    } else {
        (350., 168., 90., 24., [360., 136., 428., 168.])
    }
}

fn price_layout(pal3a: bool) -> ([f64; 4], [f64; 4], [f64; 4]) {
    let (right, bottom, inset) = if pal3a {
        (556., 328., 5.)
    } else {
        (608., 309., 6.)
    };
    let y = bottom - inset - 25.;
    let no = right - 26. - 89.;
    (
        [300., 200., right, bottom],
        [326., y, 415., y + 25.],
        [no, y, no + 89., y + 25.],
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inn_sequel_focus_does_not_activate_before_selection_and_wraps_only_with_tab() {
        let mut input = InnInput::default();
        assert_eq!(input.focus_choice(None, false, false, false, true), None);
        assert_eq!(input.focus_choice(None, false, false, true, false), None);
        assert_eq!(input.focus_choice(None, false, false, true, false), None);
        assert_eq!(input.focus_choice(None, false, false, true, false), None);
        assert_eq!(input.focus_choice(None, false, false, true, false), None);
        assert_eq!(input.focus_choice(None, false, false, false, true), Some(2));
        assert_eq!(input.focus_choice(None, true, false, false, false), None);
        assert_eq!(input.focus_choice(None, false, false, false, true), Some(0));
        assert_eq!(
            input.focus_choice(Some(1), false, false, false, true),
            Some(1)
        );
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH and PAL3A_ASSET_PATH"]
    fn inn_uses_shipped_art_for_both_titles() {
        use crate::openpal3::{
            loaders::{pos, tli::TliDict},
            ui_atlas::{AtlasManifest, Pal3UiAtlas},
        };
        use common::store_ext::StoreExt2;
        use mini_fs::StoreExt;

        for (game, key, kind) in [
            (GameType::PAL3, "PAL3_ASSET_PATH", AtlasManifest::Tli),
            (GameType::PAL3A, "PAL3A_ASSET_PATH", AtlasManifest::Plug),
        ] {
            let vfs = packfs::init_virtual_fs(std::env::var(key).unwrap(), None);
            let bytes = vfs.read_to_end(Pal3UiAtlas::manifest_path(kind)).unwrap();
            let atlas = match kind {
                AtlasManifest::Tli => TliDict::parse(&bytes),
                AtlasManifest::Plug => pos::parse(&bytes),
            };
            let names =
                FLAGS
                    .map(str::to_owned)
                    .into_iter()
                    .chain((0..3).map(|i| format!("{}/rawbtn{i}.tga", raw_root(game))))
                    .chain(std::iter::once(format!("{PROMPT_ART}/DlgBackground.tga")))
                    .chain(["Yes", "No"].into_iter().flat_map(|name| {
                        (0..3).map(move |i| format!("{PROMPT_ART}/{name}{i}.tga"))
                    }));
            for name in names {
                assert!(
                    atlas.get(&name).is_some()
                        || vfs.open(&format!("/basedata/basedata/{name}")).is_ok(),
                    "{game:?}: {name}"
                );
            }
        }
    }
}
