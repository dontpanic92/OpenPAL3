use anyhow::{Context, Result, ensure};
use crosscom::ComRc;
use radiance::{
    comdef::IUiHost,
    ui::{UiEvent, UiFocusEntry, UiOrderedNavigation, UiPointer, UiRect, UiTree, UiVisual},
};
use radiance_scripting::comdef::services::IUiLayoutHandle;

use super::{IPal4Service, LoadInput, Pal4Service, Rect, build_title_tree};
use crate::{loaders::cegui::ui_tree::nine_slice_visual, ui::dialog_markup};

const LAYOUT: &str = "/gamedata/ui/layouts/CommonDialog.xml";
const MESSAGE: i32 = 229;

pub(super) enum Answer {
    Yes,
    No,
    Cancel,
}

pub(super) struct LoadConfirmation {
    _layout: ComRc<IUiLayoutHandle>,
    tree: UiTree,
    navigation: UiOrderedNavigation,
    bounds: UiRect,
    yes: u32,
    no: u32,
}

impl LoadConfirmation {
    pub(super) fn load(service: &ComRc<IPal4Service>) -> Result<Self> {
        let catalog = service.inner::<Pal4Service>().title_gameplay_catalog()?;
        let message = catalog
            .game_strings
            .get(&MESSAGE)
            .context("missing GameString 229")?;
        let layout = service.open_layout(LAYOUT).context(LAYOUT)?;
        Self::with_layout(layout, message)
    }

    fn with_layout(layout: ComRc<IUiLayoutHandle>, message: &str) -> Result<Self> {
        let mut tree = build_title_tree(&layout, "Message");
        for (name, prefix, edge) in [
            ("FrameMessage", "wentikuang", 17.),
            ("FrameButton", "wentikuangb", 13.),
        ] {
            let frame = tree
                .find_mut(name)
                .with_context(|| format!("missing {name}"))?;
            let visual = nine_slice_visual(&layout, "duihuakuang0", prefix, edge);
            ensure!(!visual.is_empty(), "missing CommonDialog art for {name}");
            frame.set_visual(visual);
            frame.state_visuals = None;
        }

        Self::new(layout, tree, message)
    }

    fn new(layout: ComRc<IUiLayoutHandle>, mut tree: UiTree, message: &str) -> Result<Self> {
        let frame = |name| {
            tree.find(name)
                .map(|node| node.rect)
                .with_context(|| format!("missing {name}"))
        };
        let [message_frame, button_frame] = [frame("FrameMessage")?, frame("FrameButton")?];
        let left = message_frame.x.min(button_frame.x);
        let top = message_frame.y.min(button_frame.y);
        let right =
            (message_frame.x + message_frame.width).max(button_frame.x + button_frame.width);
        let bottom =
            (message_frame.y + message_frame.height).max(button_frame.y + button_frame.height);
        let bounds = UiRect::new(left, top, right - left, bottom - top);
        ensure!(
            bounds.width > 0. && bounds.height > 0.,
            "invalid CommonDialog frame bounds"
        );

        let caption = tree.find_mut("Message").context("missing Message")?;
        let mut colored = String::new();
        for run in dialog_markup::parse(message, caption.caption_style.color) {
            use std::fmt::Write as _;
            let [r, g, b, a] = run.color.map(|component| (component * 255.).round() as u8);
            write!(&mut colored, "\\C{a:02X}{r:02X}{g:02X}{b:02X}{}", run.text)?;
        }
        caption.caption = Some(colored);
        caption.caption_style.colored_markup = true;
        if let Some(ok) = tree.find_mut("BtOk") {
            ok.visible = false;
        }
        let mut enable = |name| -> Result<u32> {
            let id = tree
                .find_id(name)
                .with_context(|| format!("missing {name}"))?;
            tree.set_visible(id, true);
            tree.set_enabled(id, true);
            ensure!(
                tree.can_activate_button(id),
                "{name} is not an active button"
            );
            tree.node_mut(id).unwrap().focus_visual = UiVisual::Outline {
                color: [1., 0.9, 0.55, 1.],
                thickness: 2.,
            };
            Ok(id)
        };
        let yes = enable("BtYes")?;
        let no = enable("BtNo")?;
        Ok(Self {
            _layout: layout,
            tree,
            navigation: UiOrderedNavigation::new(vec![no, yes], true)
                .with_focus_entry(UiFocusEntry::Default(no)),
            bounds,
            yes,
            no,
        })
    }

    pub(super) fn open(&mut self, pointer: UiPointer) {
        self.navigation.enter(&mut self.tree, pointer);
    }

    pub(super) fn run_frame(
        &mut self,
        ui: &ComRc<IUiHost>,
        viewport: Rect,
        scale: f32,
        input: LoadInput,
    ) -> Option<Answer> {
        let bounds = self.bounds;
        let origin = [
            viewport.x + (viewport.w - bounds.width * scale) * 0.5 - bounds.x * scale,
            viewport.y + (viewport.h - bounds.height * scale) * 0.5 - bounds.y * scale,
        ];
        let routed =
            self.navigation
                .route(&mut self.tree, origin, scale, input.frame, input.keys, true);
        let (frame, events) =
            self.tree
                .update_frame(ui, origin, [scale; 2], routed.pointer, routed.activate);
        self.tree.paint_frame(ui, &frame);
        if routed.cancelled {
            return Some(Answer::Cancel);
        }
        events.into_iter().find_map(|event| match event {
            UiEvent::Clicked { id, .. } if id == self.yes => Some(Answer::Yes),
            UiEvent::Clicked { id, .. } if id == self.no => Some(Answer::No),
            _ => None,
        })
    }

    #[cfg(test)]
    pub(super) fn fixture(layout: ComRc<IUiLayoutHandle>) -> Self {
        use radiance::ui::{ControlKind, UiNode};

        let button = |id, name, x| {
            UiNode::new(
                id,
                name,
                UiRect::new(x, 70., 60., 26.),
                ControlKind::Button {
                    selected: false,
                    hover_sound: None,
                    click_sound: None,
                },
            )
        };
        Self::new(
            layout,
            UiTree::from_roots(vec![
                UiNode::new(
                    1,
                    "FrameMessage",
                    UiRect::new(0., 0., 240., 66.),
                    ControlKind::Panel,
                ),
                UiNode::new(
                    2,
                    "FrameButton",
                    UiRect::new(0., 66., 240., 34.),
                    ControlKind::Panel,
                ),
                UiNode::new(
                    3,
                    "Message",
                    UiRect::new(5., 5., 230., 56.),
                    ControlKind::Static,
                ),
                button(4, "BtYes", 20.),
                button(5, "BtNo", 160.),
                button(6, "BtOk", 90.),
            ]),
            "Load this save?",
        )
        .unwrap()
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use radiance::ui::UiSprite;
    use radiance_scripting::services::{
        texture_cache::ImguiTextureCache,
        ui_host_recording::{RecordingUiHost, UiCall},
    };

    use super::*;
    use crate::{
        loaders::cegui::ui_layout_handle::UiLayoutHandle,
        openpal4::{gameplay::GameplayCatalog, object_blend::tests::Factory},
    };

    #[test]
    #[ignore = "requires local PAL4 assets; set PAL4_ASSET_ROOT"]
    fn shipped_load_confirmation_paints_authored_buttons_and_message_at_both_aspects() {
        let root = std::env::var_os("PAL4_ASSET_ROOT").expect("set PAL4_ASSET_ROOT");
        let vfs = packfs::init_virtual_fs(root, None);
        let cache = Rc::new(RefCell::new(ImguiTextureCache::new(Rc::new(
            Factory::default(),
        ))));
        let layout = UiLayoutHandle::try_create(&vfs, LAYOUT, cache).unwrap();
        let catalog = GameplayCatalog::load(&vfs).unwrap();
        let mut dialog =
            LoadConfirmation::with_layout(layout, &catalog.game_strings[&MESSAGE]).unwrap();
        assert_eq!(dialog.bounds, UiRect::new(0., 0., 273., 107.));
        let buttons = [dialog.yes, dialog.no].map(|id| {
            let button = dialog.tree.node(id).unwrap();
            let UiVisual::Sprite(UiSprite { texture_id, uv }) =
                button.state_visuals.as_ref().unwrap().normal
            else {
                panic!("{} has no shipped button sprite", button.name);
            };
            (button.rect, texture_id, uv)
        });
        assert_eq!(buttons[0].0, UiRect::new(43., 77., 60., 26.));
        assert_eq!(buttons[1].0, UiRect::new(172., 77., 60., 26.));
        assert_ne!(buttons[0].2, buttons[1].2);

        for (width, height) in [(800, 600), (1920, 1080)] {
            let (recorder, ui) = RecordingUiHost::create();
            recorder.set_display_size(width, height);
            let (viewport, scale) = Rect::viewport(&ui).fit(800., 600.);
            dialog.run_frame(&ui, viewport, scale, LoadInput::default());
            let calls = recorder.calls.borrow();
            let x = (width as f32 - 273. * scale) * 0.5;
            let y = (height as f32 - 107. * scale) * 0.5;
            for (rect, texture_id, uv) in buttons {
                assert!(calls.iter().any(|call| matches!(
                    call, UiCall::ImageRect { texture_com_id, x0, y0, x1, y1, u0, v0, u1, v1, .. }
                        if *texture_com_id == texture_id && [*u0, *v0, *u1, *v1] == uv
                        && [*x0, *y0, *x1, *y1].into_iter().zip([
                            x + rect.x * scale, y + rect.y * scale,
                            x + (rect.x + rect.width) * scale, y + (rect.y + rect.height) * scale,
                        ]).all(|(actual, expected)| (actual - expected).abs() < 0.01)
                )));
            }
            assert!(calls.iter().any(|call| matches!(
                call, UiCall::TextAt { s, r, g, b, .. }
                    if s.contains("读取这个进度") && *r > 0.8 && *g > 0.4 && *b < 0.3
            )));
            assert!(!calls.iter().any(|call| matches!(
                call, UiCall::TextAt { s, .. } if s.contains("<colour") || s.contains("<dc0>")
            )));
        }
    }
}
