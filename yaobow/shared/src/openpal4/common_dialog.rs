use std::{cell::RefCell, rc::Rc};

use anyhow::{Context, Result, ensure};
use crosscom::ComRc;
use radiance::comdef::IUiHost;
use radiance::ui::{
    ControlKind, UiEvent, UiFocusEntry, UiInputFrame, UiNavigationKeys, UiNode, UiNodeInspection,
    UiOrderedNavigation, UiPaintContext, UiPointer, UiRect, UiSurface, UiTree, UiTreeFrame,
    UiVisual,
};
use radiance_scripting::comdef::services::IUiLayoutHandle;

use super::native_ui::{
    NativePainter, Rect, build_title_tree, confirmation_text, group_nodes, hit_button, paint_region,
};
use crate::{
    loaders::cegui::ui_tree::{build_pal4_dialog_tree, nine_slice_visual},
    ui::dialog_markup,
};

pub(super) const LAYOUT: &str = "/gamedata/ui/layouts/CommonDialog.xml";
const MESSAGE: u32 = u32::MAX - 50;
const MENU_DIALOG: u32 = MESSAGE - 1;

pub(super) fn modal_shade(id: u32, name: &str) -> radiance::ui::UiNode {
    let mut node = paint_region(
        id,
        name,
        Rect {
            w: 800.,
            h: 524.,
            ..Rect::default()
        },
    );
    node.clip_custom_paint = false;
    node
}

pub(super) fn paint_modal_shade(ui: &ComRc<IUiHost>, ctx: UiPaintContext) {
    paint_shade(ui, ctx, 0.35);
}

fn paint_shade(ui: &ComRc<IUiHost>, ctx: UiPaintContext, opacity: f32) {
    let r = ctx.bounds;
    ui.fill_rect(r.x, r.y, r.x + r.width, r.y + r.height, 0., 0., 0., opacity);
}

pub(super) struct ViewportShade {
    tree: RefCell<UiTree>,
    opacity: f32,
}

impl ViewportShade {
    pub fn new(name: &str, opacity: f32) -> Self {
        let mut node = paint_region(0, name, Rect::default());
        node.clip_custom_paint = false;
        Self {
            tree: RefCell::new(UiTree::from_roots(vec![node])),
            opacity,
        }
    }

    pub fn paint(&self, ui: &ComRc<IUiHost>, inspection: Option<&mut Vec<UiNodeInspection>>) {
        let mut tree = self.tree.borrow_mut();
        let viewport = Rect::viewport(ui);
        tree.roots_mut()[0].rect = UiRect::new(0., 0., viewport.w, viewport.h);
        let frame = tree.artwork_frame([0.; 2], 1., None, None);
        tree.paint_frame_with(ui, &frame, &|_, ctx| paint_shade(ui, ctx, self.opacity));
        if let Some(nodes) = inspection {
            tree.append_inspection(&frame, nodes);
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum DialogButtons {
    Ok,
    YesNo,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DialogResult {
    Ok,
    Yes,
    No,
    Cancel,
}

pub(super) struct CommonDialog {
    _layout: Option<ComRc<IUiLayoutHandle>>,
    tree: Rc<UiTree>,
    navigation: UiOrderedNavigation,
    bounds: UiRect,
    buttons: Vec<(u32, DialogResult)>,
}

pub(super) struct PreparedDialogControls {
    tree: Rc<UiTree>,
    frame: UiTreeFrame,
}

impl PreparedDialogControls {
    #[cfg(feature = "agent")]
    pub fn inspect(&self) -> Vec<UiNodeInspection> {
        self.tree.inspect_frame(&self.frame)
    }

    pub fn paint_message(
        &self,
        ui: &ComRc<IUiHost>,
        text: &str,
        inspection: Option<&mut Vec<UiNodeInspection>>,
    ) {
        CommonDialog::present_message_with(
            &self.tree,
            ui,
            &self.frame,
            inspection,
            |painter, bounds| {
                painter.wrapped_label(bounds, 0, [1.; 4], text);
            },
        );
    }

    pub fn paint_unclipped_message(&self, ui: &ComRc<IUiHost>, text: &str) {
        CommonDialog::present_message_with(&self.tree, ui, &self.frame, None, |painter, bounds| {
            painter.font_label([0.; 2], bounds.w, 0, [1.; 4], text);
        });
    }
}

pub(super) struct MenuDialogs {
    confirm: CommonDialog,
    notice: CommonDialog,
}

impl MenuDialogs {
    pub(super) fn with_message(mut self, height: f32) -> Self {
        for dialog in [&mut self.confirm, &mut self.notice] {
            let mut node = paint_region(
                MESSAGE,
                "DialogMessage",
                Rect {
                    x: 22.,
                    y: 18.,
                    w: 232.,
                    h: height,
                },
            );
            node.clip_custom_paint = false;
            Rc::make_mut(&mut dialog.tree)
                .root_mut()
                .children
                .push(node);
        }
        self
    }

    pub(super) fn install(layout: Option<ComRc<IUiLayoutHandle>>, menu: &str) -> Option<Self> {
        match Self::from_layout(layout?) {
            Ok(dialogs) => Some(dialogs),
            Err(err) => {
                log::warn!("could not install PAL4 {menu} dialogs: {err:#}");
                None
            }
        }
    }

    pub(super) fn from_layout(layout: ComRc<IUiLayoutHandle>) -> Result<Self> {
        let tree = build_pal4_dialog_tree(&layout, 273., 73., 34.);
        let make = |mut tree: UiTree, mode| -> Result<CommonDialog> {
            for node in tree.roots_mut() {
                node.visible = node.name.starts_with("__panel_");
            }
            let mut dialog = CommonDialog::new(
                Some(layout.clone()),
                tree,
                mode,
                ["__panel_top", "__panel_bottom"],
                true,
            )?;
            let mut nodes = dialog.tree.roots().to_vec();
            group_nodes(
                &mut nodes,
                MENU_DIALOG,
                "MenuDialog",
                Rect::default(),
                |_| true,
            );
            dialog.tree = Rc::new(UiTree::from_roots(nodes));
            Ok(dialog)
        };
        Ok(Self {
            confirm: make(tree.clone(), DialogButtons::YesNo)?,
            notice: make(tree, DialogButtons::Ok)?,
        })
    }

    pub(super) fn fallback() -> Self {
        let make = |mode| {
            let outline = UiVisual::Outline {
                color: [1., 0.9, 0.55, 1.],
                thickness: 1.,
            };
            let mut panel = UiNode::new(
                MENU_DIALOG,
                "MenuDialog",
                UiRect::default(),
                ControlKind::Panel,
            );
            panel.children = [
                (0, "MessageFrame", UiRect::new(0., 0., 273., 73.)),
                (1, "ButtonFrame", UiRect::new(0., 73., 273., 34.)),
            ]
            .map(|(id, name, rect)| {
                let mut node = UiNode::new(id, name, rect, ControlKind::Panel);
                node.visual = outline.clone();
                node
            })
            .to_vec();
            for (id, name, caption, x) in [
                (2, "BtOk", "确定", 101.),
                (3, "BtNo", "取消", 52.),
                (4, "BtYes", "确定", 153.),
            ] {
                let mut button = hit_button(
                    id,
                    name,
                    Rect {
                        x,
                        y: 78.,
                        w: 70.,
                        h: 24.,
                    },
                );
                button.caption = Some(caption.into());
                button.visual = outline.clone();
                panel.children.push(button);
            }
            CommonDialog::new(
                None,
                UiTree::from_roots(vec![panel]),
                mode,
                ["MessageFrame", "ButtonFrame"],
                true,
            )
            .expect("fallback dialog defines valid frame bounds and all three buttons")
        };
        Self {
            confirm: make(DialogButtons::YesNo),
            notice: make(DialogButtons::Ok),
        }
    }

    pub(super) fn get_mut(&mut self, mode: DialogButtons) -> &mut CommonDialog {
        match mode {
            DialogButtons::YesNo => &mut self.confirm,
            DialogButtons::Ok => &mut self.notice,
        }
    }

    pub(super) fn get(&self, mode: DialogButtons) -> &CommonDialog {
        match mode {
            DialogButtons::YesNo => &self.confirm,
            DialogButtons::Ok => &self.notice,
        }
    }

    pub(super) fn reset(&mut self) {
        Rc::make_mut(&mut self.confirm.tree).reset_pointer();
        Rc::make_mut(&mut self.notice.tree).reset_pointer();
    }

    #[cfg(test)]
    pub(super) fn button_rect(&self, name: &str, origin: [f32; 2], scale: f32) -> Option<UiRect> {
        let dialog = if name == "BtOk" {
            &self.notice
        } else {
            &self.confirm
        };
        dialog
            .tree
            .screen_rect(dialog.tree.find_id(name)?, origin, scale)
    }
}

impl CommonDialog {
    pub(super) fn set_button_caption(&mut self, result: DialogResult, caption: &str) {
        let id = self
            .buttons
            .iter()
            .find(|&&(_, answer)| answer == result)
            .expect("caption requires a configured dialog button")
            .0;
        Rc::make_mut(&mut self.tree)
            .node_mut(id)
            .unwrap()
            .set_caption(Some(caption.into()));
    }

    pub(super) fn from_layout(
        layout: ComRc<IUiLayoutHandle>,
        buttons: DialogButtons,
    ) -> Result<Self> {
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

        ensure!(
            tree.find("Message").is_some(),
            "missing CommonDialog Message"
        );
        Self::new(
            Some(layout),
            tree,
            buttons,
            ["FrameMessage", "FrameButton"],
            false,
        )
    }

    fn new(
        layout: Option<ComRc<IUiLayoutHandle>>,
        mut tree: UiTree,
        mode: DialogButtons,
        frames: [&str; 2],
        pointer_only: bool,
    ) -> Result<Self> {
        let frame = |name| {
            tree.find(name)
                .map(|node| node.rect)
                .with_context(|| format!("missing {name}"))
        };
        let [message_frame, button_frame] = [frame(frames[0])?, frame(frames[1])?];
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

        for name in ["BtOk", "BtYes", "BtNo"] {
            if let Some(node) = tree.find_mut(name) {
                node.visible = false;
            }
        }
        let order: &[(&str, DialogResult)] = match mode {
            DialogButtons::Ok => &[("BtOk", DialogResult::Ok)],
            DialogButtons::YesNo => &[("BtNo", DialogResult::No), ("BtYes", DialogResult::Yes)],
        };
        let mut buttons = Vec::with_capacity(order.len());
        for &(name, result) in order {
            let id = tree
                .find_id(name)
                .with_context(|| format!("missing {name}"))?;
            tree.set_visible(id, true);
            tree.set_enabled(id, true);
            ensure!(
                tree.can_activate_button(id),
                "{name} is not an active button"
            );
            if !pointer_only {
                tree.node_mut(id).unwrap().focus_visual = UiVisual::Outline {
                    color: [1., 0.9, 0.55, 1.],
                    thickness: 2.,
                };
            }
            buttons.push((id, result));
        }
        Ok(Self {
            _layout: layout,
            tree: Rc::new(tree),
            navigation: UiOrderedNavigation::new(buttons.iter().map(|&(id, _)| id).collect(), true)
                .with_focus_entry(if pointer_only {
                    UiFocusEntry::FollowPointer
                } else {
                    UiFocusEntry::Default(buttons[0].0)
                }),
            bounds,
            buttons,
        })
    }

    pub(super) fn set_message(&mut self, message: &str, centered: bool) {
        let caption = Rc::make_mut(&mut self.tree)
            .find_mut("Message")
            .expect("authored CommonDialog Message");
        caption.caption_style.colored_markup = true;
        let mut colored = String::new();
        for run in dialog_markup::parse(message, caption.caption_style.color) {
            use std::fmt::Write as _;
            let [r, g, b, a] = run.color.map(|component| (component * 255.).round() as u8);
            write!(&mut colored, "\\C{a:02X}{r:02X}{g:02X}{b:02X}{}", run.text)
                .expect("writing to a String cannot fail");
        }
        caption.caption = Some(colored);
        caption.caption_style.centered = centered;
    }

    pub(super) fn open(&mut self, pointer: UiPointer) {
        self.navigation.enter(Rc::make_mut(&mut self.tree), pointer);
    }

    pub(super) fn run_frame(
        &mut self,
        surface: &dyn UiSurface,
        viewport: Rect,
        scale: f32,
        input: UiInputFrame,
        keys: UiNavigationKeys,
    ) -> Option<DialogResult> {
        let bounds = self.bounds;
        let origin = [
            viewport.x + (viewport.w - bounds.width * scale) * 0.5 - bounds.x * scale,
            viewport.y + (viewport.h - bounds.height * scale) * 0.5 - bounds.y * scale,
        ];
        let routed = self.navigation.route(
            Rc::make_mut(&mut self.tree),
            origin,
            scale,
            input,
            keys,
            true,
        );
        let (frame, result) = self.resolve(surface, origin, scale, routed.pointer, routed.activate);
        self.present(surface, &frame, None);
        if routed.cancelled {
            Some(DialogResult::Cancel)
        } else {
            result
        }
    }

    pub(super) fn resolve_pointer(
        &mut self,
        surface: &dyn UiSurface,
        origin: [f32; 2],
        scale: f32,
        pointer: UiPointer,
    ) -> (UiTreeFrame, Option<DialogResult>) {
        self.resolve(surface, origin, scale, pointer, None)
    }

    pub(super) fn prepare_pointer(
        &mut self,
        surface: &dyn UiSurface,
        origin: [f32; 2],
        scale: f32,
        pointer: UiPointer,
    ) -> (PreparedDialogControls, Option<DialogResult>) {
        let (frame, result) = self.resolve_pointer(surface, origin, scale, pointer);
        (
            PreparedDialogControls {
                tree: self.tree.clone(),
                frame,
            },
            result,
        )
    }

    fn resolve(
        &mut self,
        surface: &dyn UiSurface,
        origin: [f32; 2],
        scale: f32,
        pointer: UiPointer,
        activate: Option<u32>,
    ) -> (UiTreeFrame, Option<DialogResult>) {
        let (frame, events) = Rc::make_mut(&mut self.tree)
            .update_frame(surface, origin, [scale; 2], pointer, activate);
        let result = events.into_iter().find_map(|event| match event {
            UiEvent::Clicked { id, .. } => self
                .buttons
                .iter()
                .find_map(|&(button, result)| (button == id).then_some(result)),
            _ => None,
        });
        (frame, result)
    }

    pub(super) fn present(
        &self,
        surface: &dyn UiSurface,
        frame: &UiTreeFrame,
        inspection: Option<&mut Vec<UiNodeInspection>>,
    ) {
        if let Some(nodes) = inspection {
            *nodes = self.tree.inspect_frame(frame);
        }
        self.tree.paint_frame(surface, frame);
    }

    pub(super) fn present_message(
        &self,
        ui: &ComRc<IUiHost>,
        frame: &UiTreeFrame,
        prompt: Option<&str>,
        text: &str,
        inspection: Option<&mut Vec<UiNodeInspection>>,
    ) {
        Self::present_message_with(&self.tree, ui, frame, inspection, |painter, bounds| {
            if let Some(prompt) = prompt {
                confirmation_text(painter, bounds, prompt, text);
            } else {
                painter.wrapped_label(bounds, 0, [1.; 4], text);
            }
        });
    }

    fn present_message_with(
        tree: &UiTree,
        ui: &ComRc<IUiHost>,
        frame: &UiTreeFrame,
        inspection: Option<&mut Vec<UiNodeInspection>>,
        paint: impl Fn(NativePainter<'_>, Rect),
    ) {
        if let Some(nodes) = inspection {
            *nodes = tree.inspect_frame(frame);
        }
        tree.paint_frame_with(ui, frame, &|_, ctx| {
            if ctx.id == MESSAGE {
                let [w, h] = ctx.logical_size;
                paint(
                    NativePainter::for_node(ui, ctx),
                    Rect {
                        w,
                        h,
                        ..Rect::default()
                    },
                );
            }
        });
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
        let mut dialog = Self::new(
            Some(layout),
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
            DialogButtons::YesNo,
            ["FrameMessage", "FrameButton"],
            false,
        )
        .unwrap();
        dialog.set_message("Load this save?", false);
        dialog
    }
}

#[cfg(test)]
pub(super) fn shipped_dialog_layout(vfs: &mini_fs::MiniFs) -> ComRc<IUiLayoutHandle> {
    use std::{cell::RefCell, rc::Rc};

    use radiance_scripting::services::texture_cache::ImguiTextureCache;

    use crate::{
        loaders::cegui::ui_layout_handle::UiLayoutHandle, openpal4::object_blend::tests::Factory,
    };

    let cache = Rc::new(RefCell::new(ImguiTextureCache::new(Rc::new(
        Factory::default(),
    ))));
    UiLayoutHandle::try_create(vfs, LAYOUT, cache).unwrap()
}

#[cfg(test)]
mod tests {
    use radiance::ui::UiSprite;
    use radiance_scripting::services::ui_host_recording::{RecordingUiHost, UiCall};

    use super::*;
    use crate::openpal4::gameplay::GameplayCatalog;

    fn shipped_dialog(mode: DialogButtons) -> (CommonDialog, GameplayCatalog) {
        let root = std::env::var_os("PAL4_ASSET_ROOT").expect("set PAL4_ASSET_ROOT");
        let vfs = packfs::init_virtual_fs(root, None);
        let catalog = GameplayCatalog::load(&vfs).unwrap();
        (
            CommonDialog::from_layout(shipped_dialog_layout(&vfs), mode).unwrap(),
            catalog,
        )
    }

    #[test]
    #[ignore = "requires local PAL4 assets; set PAL4_ASSET_ROOT"]
    fn shipped_load_confirmation_paints_authored_buttons_and_message_at_both_aspects() {
        let (mut dialog, catalog) = shipped_dialog(DialogButtons::YesNo);
        dialog.set_message(&catalog.game_strings[&229], false);
        assert_eq!(dialog.bounds, UiRect::new(0., 0., 273., 107.));
        let buttons = ["BtYes", "BtNo"].map(|name| {
            let button = dialog.tree.find(name).unwrap();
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
            let x = (width as f32 - 273. * scale) * 0.5;
            let y = (height as f32 - 107. * scale) * 0.5;
            let center = |rect: UiRect| {
                [
                    x + (rect.x + rect.width * 0.5) * scale,
                    y + (rect.y + rect.height * 0.5) * scale,
                ]
            };
            let parked = UiPointer::new(center(buttons[0].0), false, false);
            dialog.open(parked);
            let mut input = UiInputFrame {
                pointer: parked,
                ..Default::default()
            };
            let keys = UiNavigationKeys::default();
            assert!(
                dialog
                    .run_frame(&ui, viewport, scale, input, keys)
                    .is_none()
            );
            let calls = recorder.calls.borrow();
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
            drop(calls);

            for (index, (rect, ..)) in buttons.into_iter().enumerate() {
                dialog.open(parked);
                input.pointer = UiPointer::new(center(rect), true, true);
                assert!(
                    dialog
                        .run_frame(&ui, viewport, scale, input, keys)
                        .is_none()
                );
                input.pointer = UiPointer::new(center(rect), false, false);
                assert!(matches!(
                    (index, dialog.run_frame(&ui, viewport, scale, input, keys)),
                    (0, Some(DialogResult::Yes)) | (1, Some(DialogResult::No))
                ));
            }
        }
    }

    #[test]
    #[ignore = "requires local PAL4 assets; set PAL4_ASSET_ROOT"]
    fn shipped_quiz_result_uses_ok_only_and_replaces_the_message_on_reopen() {
        let (mut dialog, catalog) = shipped_dialog(DialogButtons::Ok);
        let (recorder, ui) = RecordingUiHost::create();
        recorder.set_display_size(800, 600);
        let viewport = Rect::viewport(&ui);
        let frame = |dialog: &mut CommonDialog, pos, down, clicked| {
            dialog.run_frame(
                &ui,
                viewport,
                1.,
                UiInputFrame {
                    pointer: UiPointer::new(pos, down, clicked),
                    ..Default::default()
                },
                UiNavigationKeys::default(),
            )
        };
        let mut previous = Vec::new();
        for id in [215, 216] {
            assert!(!dialog.tree.find("BtYes").unwrap().visible);
            assert!(!dialog.tree.find("BtNo").unwrap().visible);
            let message = &catalog.game_strings[&id];
            dialog.set_message(message, true);
            dialog.open(UiPointer::default());
            recorder.calls.borrow_mut().clear();
            assert_eq!(frame(&mut dialog, [0., 0.], false, false), None);
            let rendered: Vec<_> = recorder
                .calls
                .borrow()
                .iter()
                .filter_map(|call| match call {
                    UiCall::TextAt { s, .. } => Some(s.clone()),
                    _ => None,
                })
                .collect();
            let text: String = dialog_markup::parse(message, [1.; 4])
                .into_iter()
                .map(|run| run.text)
                .collect();
            assert_eq!(rendered.concat(), text);
            assert_ne!(rendered, previous);
            previous = rendered;
            assert_eq!(frame(&mut dialog, [336., 337.], true, true), None);
            assert_eq!(frame(&mut dialog, [336., 337.], false, false), None);
            assert_eq!(frame(&mut dialog, [400., 337.], true, true), None);
            assert_eq!(
                frame(&mut dialog, [400., 337.], false, false),
                Some(DialogResult::Ok)
            );
        }
    }
}
