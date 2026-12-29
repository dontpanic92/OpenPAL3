use crosscom::ComRc;
use radiance::{
    comdef::IUiHost,
    ui::{UiEvent, UiLayeredPointer, UiNodeInspection, UiPointer, UiTree, UiTreeFrame},
};
use radiance_scripting::comdef::services::IUiLayoutHandle;

use super::{MenuFrameContext, NativeLayout, ui_action};
#[cfg(feature = "agent")]
use crate::openpal4::agent_ui_inspection::{BoundsSpace, InspectionCollector};
use crate::openpal4::{comdef::IPal4MenuState, menu_shell::Pal4MenuShell, native_ui::hit_button};

pub(in crate::openpal4) const TAB_NAMES: [&str; 7] = [
    "Role",
    "Property",
    "Equipment",
    "Magic",
    "Forging",
    "Task",
    "System",
];
const HELP: u32 = TAB_NAMES.len() as u32;
const CLOSE: u32 = HELP + 1;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ToolbarAction {
    OpenTab(i32),
    Help,
    Close,
}

#[derive(Clone, Copy)]
pub(super) enum ToolbarLayer {
    Tabs = 4,
    Frame = 5,
    Info = 6,
}

pub(super) struct MenuToolbar {
    layouts: [NativeLayout; 3],
    tree: UiTree,
    pointer: UiLayeredPointer,
}

impl MenuToolbar {
    pub(super) fn new(
        tabs: Option<ComRc<IUiLayoutHandle>>,
        frame: Option<ComRc<IUiLayoutHandle>>,
        info: Option<ComRc<IUiLayoutHandle>>,
    ) -> Self {
        let layouts = [NativeLayout(tabs), NativeLayout(frame), NativeLayout(info)];
        let tree = UiTree::from_roots(
            [
                hit_button(HELP, "btnHelp", layouts[2].rect("btnHelp")),
                hit_button(CLOSE, "btnClose", layouts[1].rect("btnClose")),
            ]
            .into_iter()
            .chain(
                TAB_NAMES
                    .into_iter()
                    .enumerate()
                    .map(|(i, name)| hit_button(i as u32, name, layouts[0].rect(name))),
            )
            .collect(),
        );
        Self {
            layouts,
            tree,
            pointer: UiLayeredPointer::default(),
        }
    }

    pub(super) fn reset(&mut self) {
        self.tree.reset_pointer();
        self.pointer = UiLayeredPointer::default();
    }

    pub(super) fn install_art(&self, shell: &Pal4MenuShell) {
        for (layer, name, required) in [
            (ToolbarLayer::Tabs, "sysToolBar", TAB_NAMES.as_slice()),
            (ToolbarLayer::Frame, "frameToolbar", &["btnClose"]),
            (ToolbarLayer::Info, "gameInfo", &["btnHelp"]),
        ] {
            if let Some(layout) = &self.art(layer).0 {
                shell.install_retained_art(
                    layer as i32,
                    name,
                    layout,
                    &self.tree,
                    required.iter().copied(),
                );
            }
        }
    }

    pub(super) fn update(
        &mut self,
        surface: &dyn radiance::ui::UiSurface,
        game: &ComRc<IPal4MenuState>,
        pointer: UiPointer,
        tab: i32,
        blocked: bool,
        portable: bool,
    ) -> (UiPointer, Option<ToolbarAction>, UiTreeFrame) {
        if blocked {
            self.reset();
        }
        let selected_tab = if portable { 1 } else { tab };
        for node in self.tree.roots_mut() {
            node.enabled = match node.id {
                HELP => tab != 6,
                CLOSE => true,
                id => game.tab_enabled(id as i32),
            };
            node.set_selected(node.id as i32 == selected_tab);
        }
        let (body_pointer, toolbar_pointer) = if blocked {
            (UiPointer::disabled(), UiPointer::disabled())
        } else if matches!(tab, 0..=6) {
            let over = self
                .tree
                .pointer_target([0.; 2], 1., pointer.x, pointer.y)
                .is_some();
            self.pointer.route(pointer, over)
        } else {
            (UiPointer::disabled(), pointer)
        };
        let (frame, events) =
            self.tree
                .update_frame(surface, [0.; 2], [1.; 2], toolbar_pointer, None);
        let action = if toolbar_pointer.released {
            events.into_iter().find_map(|event| match event {
                UiEvent::Clicked { id: HELP, .. } => Some(ToolbarAction::Help),
                UiEvent::Clicked { id: CLOSE, .. } => Some(ToolbarAction::Close),
                UiEvent::Clicked { id, .. } => Some(ToolbarAction::OpenTab(id as i32)),
                _ => None,
            })
        } else {
            None
        };
        (body_pointer, action, frame)
    }

    pub(super) fn art(&self, layer: ToolbarLayer) -> &NativeLayout {
        &self.layouts[layer as usize - ToolbarLayer::Tabs as usize]
    }

    pub(super) fn inspect(&self, frame: &UiTreeFrame) -> Vec<UiNodeInspection> {
        self.tree.inspect_frame(frame)
    }

    #[cfg(feature = "agent")]
    pub(super) fn collect_inspection(
        &self,
        frame: &UiTreeFrame,
        inspection: &mut InspectionCollector<'_>,
    ) {
        inspection.add_layer("toolbar", &self.inspect(frame), BoundsSpace::MenuLocal);
    }

    pub(super) fn paint(
        &self,
        frame: MenuFrameContext<'_>,
        shell: &Pal4MenuShell,
        layer: ToolbarLayer,
        controls: &UiTreeFrame,
    ) {
        if let Some(layout) = &self.art(layer).0 {
            shell.paint_retained_art(frame, layout, layer as i32, (&self.tree, controls));
        }
    }

    pub(super) fn paint_labels(&self, frame: MenuFrameContext<'_>, game: &ComRc<IPal4MenuState>) {
        let MenuFrameContext {
            ui, origin, scale, ..
        } = frame;
        self.label(ui, "staticMoney", &game.money().to_string(), origin, scale);
        self.label(
            ui,
            "staticTimeInfo",
            &play_time(game.play_seconds(false)),
            origin,
            scale,
        );
        self.label(
            ui,
            "staticGameTimeInfo",
            &play_time(game.play_seconds(true)),
            origin,
            scale,
        );
    }

    fn label(&self, ui: &ComRc<IUiHost>, name: &str, text: &str, [ox, oy]: [f32; 2], scale: f32) {
        let art = self.art(ToolbarLayer::Info);
        let r = art.rect(name);
        if r.w <= 0. || r.h <= 0. {
            return;
        }
        let font = if art.property(name, "Font") == "systemBold" {
            0
        } else {
            1
        };
        let width = ui.text_width_native(font, 13., text);
        let offset = match art.property(name, "HorzFormatting").as_str() {
            "RightAligned" => (r.w - width).max(0.),
            "HorzCentred" => ((r.w - width) / 2.).max(0.),
            _ => 0.,
        };
        let colors = [
            art.color(name, 0),
            art.color(name, 1),
            art.color(name, 2),
            art.color(name, 3),
        ];
        let paint_ui = ui.clone();
        let text = text.to_owned();
        ui.clip_rect(
            ox + r.x * scale,
            oy + r.y * scale,
            ox + (r.x + r.w) * scale,
            oy + (r.y + r.h) * scale,
            ui_action(move || {
                paint_ui.text_at_native(
                    font,
                    ox + (r.x + offset) * scale,
                    oy + r.y * scale,
                    13. * scale,
                    0.,
                    0.,
                    colors[0],
                    colors[1],
                    colors[2],
                    colors[3],
                    &text,
                )
            }),
        );
    }

    #[cfg(test)]
    pub(super) fn replace_help_bounds(
        &mut self,
        bounds: radiance::ui::UiRect,
    ) -> radiance::ui::UiRect {
        std::mem::replace(&mut self.tree.node_mut(HELP).unwrap().rect, bounds)
    }
}

fn play_time(seconds: i32) -> String {
    format!(
        "{:02}:{:02}:{:02}",
        seconds / 3600,
        (seconds / 60) % 60,
        seconds % 60
    )
}
