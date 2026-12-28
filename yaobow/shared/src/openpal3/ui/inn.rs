use crosscom::ComRc;
use radiance::ui::{
    CaptionStyle, ControlKind, UiButtonCommand, UiButtonFocus, UiEvent, UiInputFrame, UiInputMode,
    UiInputRouter, UiNode, UiRect, UiSurface, UiTree,
};
use radiance_scripting::comdef::services::{ISprite, ISpriteService};

use super::{
    canvas::{button_visuals, sprite_visual},
    confirmation::{ConfirmationArt, ConfirmationLayout, NO, YES},
    save_font::NATIVE_SIZE,
};
use crate::{GameType, openpal3::comdef::IPal3UiAtlas};

const FLAGS: [&str; 3] = [
    "ui/Assistant/Deal/FlagT.tga",
    "ui/Assistant/Deal/FlagM.tga",
    "ui/Assistant/Deal/FlagB.tga",
];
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

#[derive(Clone, Copy)]
pub(crate) struct InnKeyboard {
    pub enter: bool,
    pub escape: bool,
    pub space: bool,
    pub tab: bool,
    pub up: bool,
    pub down: bool,
}

impl InnKeyboard {
    pub(crate) fn price_answer(self, game: GameType) -> Option<bool> {
        if self.enter || (game == GameType::PAL3A && self.space) {
            Some(true)
        } else if self.escape {
            Some(false)
        } else {
            None
        }
    }
}

pub(super) struct InnFrame<'a> {
    pub surface: &'a dyn UiSurface,
    pub origin: [f32; 2],
    pub scale: f32,
    pub input: UiInputFrame,
    pub keys: InnKeyboard,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct InnUiState {
    tree: UiTree,
    layout: Option<(GameType, bool)>,
    focus: UiButtonFocus,
    router: UiInputRouter,
}

pub(super) struct InnArt {
    flags: [Option<ComRc<ISprite>>; 3],
    raw: [Option<ComRc<ISprite>>; 3],
    confirmation: ConfirmationArt,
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
            confirmation: ConfirmationArt::load(load),
        }
    }

    pub(super) fn render(
        &self,
        frame: InnFrame<'_>,
        game: GameType,
        view: InnView<'_>,
        state: &mut InnUiState,
    ) -> Option<InnAction> {
        state.ensure_layout(game, &view, self);
        let picked = state.update(frame, game, &view);
        match view {
            InnView::Choice(_) => {
                picked.map(|id| [InnAction::Chat, InnAction::Rest, InnAction::Leave][id as usize])
            }
            InnView::Price { .. } => picked.map(|id| InnAction::Answer(id == YES)),
        }
    }

    fn choice_tree(&self, pal3a: bool, labels: &[String; 3]) -> UiTree {
        let (x, y, w, h, top) = choice_layout(pal3a);
        let flag = |id, name, rect, index: usize| {
            let mut node = UiNode::new(id, name, rect, ControlKind::Static);
            node.set_visual(sprite_visual(&self.flags[index]));
            node
        };
        let mut nodes = vec![flag(5, "flag_top", top, 0)];
        let inset = if pal3a { 0. } else { 1. };
        let offset = if pal3a { 3. } else { 2. };
        let pressed_offset = if pal3a { 4. } else { 6. };
        for (i, (name, label)) in ["chat", "rest", "leave"]
            .into_iter()
            .zip(labels)
            .enumerate()
        {
            let row_y = y + h * i as f32;
            nodes.push(flag(
                6 + i as u32,
                "flag_middle",
                UiRect::new(
                    x + 1.,
                    row_y + inset,
                    if pal3a { 87. } else { 86. },
                    h - 2. * inset,
                ),
                1,
            ));
            let mut button = UiNode::new(
                i as u32,
                name,
                UiRect::new(x, row_y, w, h),
                ControlKind::Button {
                    hover_sound: None,
                    click_sound: None,
                    selected: false,
                },
            );
            button.set_state_visuals(Some(button_visuals(&self.raw)));
            button.press_visual_requires_hover = true;
            button.set_caption(Some(label.clone()));
            button.caption_style = CaptionStyle {
                font_size: NATIVE_SIZE,
                color: [0.05, 0.05, 0.08, 1.],
                centered: true,
                ..Default::default()
            };
            // Retail moves the top of the caption rectangle before centering in it.
            button.caption_y_offsets = [offset, offset + pressed_offset]
                .map(|top| top + ((h - top - NATIVE_SIZE) * 0.5).trunc());
            nodes.push(button);
        }
        nodes.push(flag(
            9,
            "flag_bottom",
            UiRect::new(
                top.x,
                y + h * 3.,
                top.width - if pal3a { 1. } else { 0. },
                11.,
            ),
            2,
        ));
        UiTree::from_roots(nodes)
    }
}

impl InnUiState {
    fn ensure_layout(&mut self, game: GameType, view: &InnView<'_>, art: &InnArt) {
        let price = matches!(view, InnView::Price { .. });
        if self.layout == Some((game, price)) {
            return;
        }
        self.layout = Some((game, price));
        self.focus = UiButtonFocus::default();
        let pal3a = game == GameType::PAL3A;
        self.tree = match view {
            InnView::Price { text, .. } => {
                let layout = price_layout(pal3a);
                if pal3a {
                    art.confirmation.build(layout, text)
                } else {
                    // The retail PAL3 price formatter adds this before the localized message.
                    art.confirmation
                        .build(layout, &format!("\n          {text}"))
                }
            }
            InnView::Choice(labels) => art.choice_tree(pal3a, labels),
        };
    }

    fn update(&mut self, frame: InnFrame<'_>, game: GameType, view: &InnView<'_>) -> Option<u32> {
        use UiButtonCommand::*;

        let price = matches!(view, InnView::Price { .. });
        let ready = !matches!(view, InnView::Price { ready: false, .. });
        if price {
            self.tree.set_visible(YES, ready);
            self.tree.set_visible(NO, ready);
        }

        let order: &[u32] = if price { &[YES, NO] } else { &[0, 1, 2] };
        let routed = self.router.route(&mut self.tree, frame.input, ready);
        if let Some([x, y]) = routed.focus_pointer
            && let Some(id) = self.tree.pointer_target(frame.origin, frame.scale, x, y)
        {
            self.focus.select(&self.tree, order, id);
        }
        let [horizontal, vertical] = routed.direction;
        let command = match routed.mode {
            Some(UiInputMode::Pad) if price => {
                self.focus.apply(&self.tree, order, FocusDefault(NO));
                if horizontal != 0 {
                    self.focus.apply(
                        &self.tree,
                        order,
                        MoveFocus {
                            step: isize::from(horizontal),
                            wrap: false,
                        },
                    );
                }
                if routed.back {
                    Some(ActivateButton(NO))
                } else if routed.confirm && routed.direction == [0, 0] {
                    Some(ActivateFocused)
                } else {
                    None
                }
            }
            Some(UiInputMode::Pad) => Some({
                if routed.back {
                    ActivateButton(2)
                } else if vertical != 0 {
                    MoveFocus {
                        step: -isize::from(vertical),
                        wrap: false,
                    }
                } else if routed.confirm {
                    ActivateFocusedOrFocus(0)
                } else {
                    FocusDefault(0)
                }
            }),
            Some(UiInputMode::Keyboard) if price => frame
                .keys
                .price_answer(game)
                .map(|yes| ActivateButton(if yes { YES } else { NO })),
            Some(UiInputMode::Keyboard) => {
                if frame.keys.tab {
                    Some(MoveFocus {
                        step: 1,
                        wrap: true,
                    })
                } else if frame.keys.up || frame.keys.down {
                    let step = if frame.keys.up { -1 } else { 1 };
                    Some(MoveFocus { step, wrap: false })
                } else if frame.keys.enter {
                    Some(ActivateFocused)
                } else {
                    None
                }
            }
            _ => None,
        };
        let activate = command.and_then(|command| self.focus.apply(&self.tree, order, command));
        self.focus.sync(
            &mut self.tree,
            order,
            matches!(routed.mode, Some(UiInputMode::Keyboard | UiInputMode::Pad)),
        );
        self.tree
            .render_with_button_activation(
                frame.surface,
                frame.origin,
                frame.scale,
                routed.pointer,
                activate,
            )
            .into_iter()
            .find_map(|event| match event {
                UiEvent::Clicked { id, .. } => Some(id),
                _ => None,
            })
    }
}

fn choice_layout(pal3a: bool) -> (f32, f32, f32, f32, UiRect) {
    if pal3a {
        (357., 173., 89., 25., UiRect::new(367., 147., 67., 26.))
    } else {
        (350., 168., 90., 24., UiRect::new(360., 136., 68., 32.))
    }
}

fn price_layout(pal3a: bool) -> ConfirmationLayout {
    let (right, bottom, inset) = if pal3a {
        (556., 328., 5.)
    } else {
        (608., 309., 6.)
    };
    let y = bottom - inset - 25.;
    let no = right - 26. - 89.;
    ConfirmationLayout {
        panel: [300., 200., right, bottom],
        answers: [[326., y, 415., y + 25.], [no, y, no + 89., y + 25.]],
        text_rect: [308., 208., right - 8., bottom - 8.],
        text_color: if pal3a {
            [1.; 4]
        } else {
            [1., 251. / 255., 31. / 255., 1.]
        },
        center_text: pal3a,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::openpal3::ui::confirmation::PROMPT_ART;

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
