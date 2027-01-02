use radiance::ui::{
    ControlKind, UiEvent, UiFont, UiFrameHost, UiFrameInput, UiInspectionCollector,
    UiInspectionFrame, UiInspectionSpace, UiInspector, UiLayerId, UiNode, UiPaintContext,
    UiPaintScope, UiPointer, UiRect, UiScreenId, UiSurface, UiTree, UiTreeId,
};

const FONT: UiFont = UiFont::Native(0);
const PAD: f32 = 8.;
const GAP: f32 = 4.;
const PICKER_WIDTH: f32 = 180.;
const PICKER_ROWS: usize = 8;
const TEXT: [f32; 4] = [1.; 4];
const BORDER: [f32; 4] = [0.43, 0.43, 0.5, 0.5];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PauseCommand {
    Save(i32),
    Load(i32),
    Equip(i32, Option<i32>),
    Resume,
}

#[cfg(test)]
mod tests {
    use super::*;
    use radiance::comdef::IUiHost;
    use radiance::ui::UiViewport;
    use radiance_scripting::services::ui_host_recording::{RecordingUiHost, UiCall};

    fn model(summaries: &[Option<String>; 5]) -> PauseModel<'_> {
        PauseModel {
            scene: "Test scene and progress".into(),
            party: "Test party and money".into(),
            summaries,
            titles: None,
            titles_available: false,
            status: Some("Test status"),
        }
    }

    fn frame(
        screen: &mut PauseScreen,
        surface: &crosscom::ComRc<IUiHost>,
        model: &PauseModel<'_>,
        pointer: UiPointer,
        escape: bool,
    ) -> PresentedPause {
        screen
            .present(
                surface,
                UiFrameInput {
                    viewport: UiViewport {
                        size: [640., 480.],
                        framebuffer_scale: [1.; 2],
                    },
                    pointer,
                    ..Default::default()
                },
                model,
                escape,
            )
            .unwrap()
    }

    fn point(frame: &PresentedPause, name: &str, action: Action) -> [f32; 2] {
        let nodes = &frame.inspection.as_ref().unwrap().layers[0].trees[0].nodes;
        let bounds = nodes
            .iter()
            .find(|node| node.name == name && node.binding_key == Some(action.binding()))
            .unwrap()
            .bounds;
        [
            bounds.x + bounds.width * 0.5,
            bounds.y + bounds.height * 0.5,
        ]
    }

    #[test]
    fn retained_ui_acceptance_pal5_pause_paints_the_whole_outgoing_screen_before_resume() {
        let (recording, surface) = RecordingUiHost::create();
        let mut screen = PauseScreen::default();
        let summaries = [Some("Occupied".into()), None, None, None, None];
        let model = model(&summaries);
        let rendered = frame(&mut screen, &surface, &model, UiPointer::disabled(), true);
        assert_eq!(rendered.command, Some(PauseCommand::Resume));
        let calls = recording.calls.borrow();
        let labels: Vec<_> = calls
            .iter()
            .filter_map(|call| match call {
                UiCall::TextAt { s, .. } => Some(s.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(labels.iter().filter(|&&s| s == "保存").count(), 5);
        assert_eq!(labels.iter().filter(|&&s| s == "读取").count(), 1);
        assert_eq!(
            &labels[..3],
            [
                "仙剑奇侠传五 — 系统菜单",
                model.scene.as_str(),
                model.party.as_str()
            ]
        );
        assert_eq!(
            &labels[labels.len() - 2..],
            ["Test status", "继续游戏 (Esc)"]
        );
    }

    #[test]
    fn retained_ui_acceptance_pal5_pause_load_capture_is_bound_to_the_visible_slot() {
        let (_, surface) = RecordingUiHost::create();
        let mut screen = PauseScreen {
            inspector: Some(UiInspector::default()),
            ..Default::default()
        };
        let summaries = [Some("Occupied".into()), None, None, None, None];
        let empty = Default::default();
        let model = model(&summaries);
        let initial = frame(&mut screen, &surface, &model, UiPointer::disabled(), false);
        let load = point(&initial, "Load", Action::Command(PauseCommand::Load(1)));
        let press = UiPointer::new(load, true, true);
        let release = UiPointer::new(load, false, false);
        assert_eq!(
            frame(&mut screen, &surface, &model, press, false).command,
            None
        );
        let empty_model = PauseModel {
            summaries: &empty,
            ..self::model(&summaries)
        };
        assert_eq!(
            frame(&mut screen, &surface, &empty_model, release, false).command,
            None
        );
        assert_eq!(
            frame(&mut screen, &surface, &model, press, false).command,
            None
        );
        assert_eq!(
            frame(&mut screen, &surface, &model, release, false).command,
            Some(PauseCommand::Load(1))
        );
        assert_eq!(
            frame(&mut screen, &surface, &model, release, false).command,
            None
        );
    }

    #[test]
    fn retained_ui_acceptance_pal5_pause_title_picker_blocks_underlying_controls() {
        let (_, surface) = RecordingUiHost::create();
        let mut screen = PauseScreen {
            inspector: Some(UiInspector::default()),
            ..Default::default()
        };
        let summaries = Default::default();
        let mut model = model(&summaries);
        model.titles_available = true;
        model.titles = Some(vec![TitleRow {
            role: 4,
            name: "Role",
            current: None,
            preview: "Unequipped".into(),
            choices: vec![(None, "Unequipped".into()), (Some(42), "Title 42".into())],
        }]);
        let initial = frame(&mut screen, &surface, &model, UiPointer::disabled(), false);
        let selector = point(&initial, "Title selector", Action::OpenTitles(4));
        let save = point(&initial, "Save", Action::Command(PauseCommand::Save(1)));
        let press = |at| UiPointer::new(at, true, true);
        let release = |at| UiPointer::new(at, false, false);
        for pointer in [
            press(selector),
            release(selector),
            press(save),
            release(save),
        ] {
            assert_eq!(
                frame(&mut screen, &surface, &model, pointer, false).command,
                None
            );
        }
        assert_eq!(screen.title_picker_role(), None);
        model.titles.as_mut().unwrap()[0]
            .choices
            .extend((43..52).map(|id| (Some(id), format!("Title {id}"))));
        for pointer in [press(selector), release(selector)] {
            assert_eq!(
                frame(&mut screen, &surface, &model, pointer, false).command,
                None
            );
        }
        let open = frame(&mut screen, &surface, &model, UiPointer::disabled(), false);
        let first = point(
            &open,
            "Title option",
            Action::Command(PauseCommand::Equip(4, None)),
        );
        let scroll = UiPointer {
            wheel: -1.,
            ..UiPointer::new(first, true, false)
        };
        assert_eq!(
            frame(&mut screen, &surface, &model, press(first), false).command,
            None
        );
        assert_eq!(
            frame(&mut screen, &surface, &model, scroll, false).command,
            None
        );
        let scrolled = frame(&mut screen, &surface, &model, release(first), false);
        assert_eq!(scrolled.command, None);
        let action = PauseCommand::Equip(4, Some(42));
        let option = point(&scrolled, "Title option", Action::Command(action));
        assert_eq!(option, first);
        assert_eq!(
            frame(&mut screen, &surface, &model, press(option), false).command,
            None
        );
        let outgoing = frame(&mut screen, &surface, &model, release(option), false);
        assert_eq!(outgoing.command, Some(action));
        assert_eq!(
            point(&outgoing, "Title option", Action::Command(action)),
            option
        );
        assert_eq!(screen.title_picker_role(), None);
    }
}

pub(super) struct TitleRow {
    pub role: i32,
    pub name: &'static str,
    pub current: Option<i32>,
    pub preview: String,
    pub choices: Vec<(Option<i32>, String)>,
}

pub(super) struct PauseModel<'a> {
    pub scene: String,
    pub party: String,
    pub summaries: &'a [Option<String>; 5],
    pub titles: Option<Vec<TitleRow>>,
    pub titles_available: bool,
    pub status: Option<&'a str>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Action {
    Command(PauseCommand),
    OpenTitles(i32),
}

impl Action {
    fn binding(self) -> u64 {
        match self {
            Self::Command(PauseCommand::Save(slot)) => 1 + slot as u64,
            Self::Command(PauseCommand::Load(slot)) => 8 + slot as u64,
            Self::Command(PauseCommand::Resume) => 16,
            Self::OpenTitles(role) => 32 + u64::from(role as u32),
            Self::Command(PauseCommand::Equip(_, title)) => {
                (1 << 63) | title.map_or(0, |id| 1 + u64::from(id as u32))
            }
        }
    }
}

enum Art {
    Panel,
    Rule,
    Text(String, [f32; 4]),
    Button(String, bool),
}

struct Item {
    name: &'static str,
    rect: UiRect,
    art: Art,
    action: Option<Action>,
}

struct PresentedPause {
    command: Option<PauseCommand>,
    inspection: Option<UiInspectionFrame>,
    hovered: bool,
}

fn item(name: &'static str, rect: UiRect, art: Art) -> Item {
    Item {
        name,
        rect,
        art,
        action: None,
    }
}

fn button(name: &'static str, rect: UiRect, label: String, selected: bool, action: Action) -> Item {
    Item {
        name,
        rect,
        art: Art::Button(label, selected),
        action: Some(action),
    }
}

#[derive(Default)]
pub(super) struct PauseScreen {
    tree: UiTree,
    picker: Option<(i32, usize)>,
    inspector: Option<UiInspector>,
    inspector_press: bool,
    inspection_frame: u64,
}

impl PauseScreen {
    pub(super) fn title_picker_role(&self) -> Option<i32> {
        self.picker.map(|(role, _)| role)
    }

    pub(super) fn reset(&mut self) {
        *self = Self::default();
    }

    pub(super) fn render(
        &mut self,
        host: &dyn UiFrameHost,
        model: &PauseModel<'_>,
        escape: bool,
    ) -> Option<PauseCommand> {
        let input = host.input();
        if self.inspector.is_none()
            && std::env::var_os("YAOBOW_UI_INSPECTOR").is_some_and(|v| v == "1")
        {
            self.inspector = Some(UiInspector::default());
        }
        let mut result = None;
        host.with_surface(radiance::ui::UiDrawLayer::Foreground, &mut |surface| {
            result = self.present(surface, input, model, escape);
        });
        let Some(result) = result else {
            return escape.then_some(PauseCommand::Resume);
        };
        if let Some(inspector) = &mut self.inspector {
            host.draw_inspector(
                inspector,
                result.inspection.as_ref(),
                UiInspectionSpace::Screen,
                Some(result.hovered),
            );
        }
        result.command
    }

    fn present(
        &mut self,
        surface: &dyn UiSurface,
        input: UiFrameInput,
        model: &PauseModel<'_>,
        escape: bool,
    ) -> Option<PresentedPause> {
        let [w, h] = input.viewport.size;
        if !w.is_finite() || !h.is_finite() || w <= 0. || h <= 0. {
            self.tree.reset_pointer();
            return None;
        }
        let blocked = self.inspector_press
            || self
                .inspector
                .as_ref()
                .is_some_and(UiInspector::blocks_pointer);
        self.inspector_press = blocked && input.pointer.down;
        let measure = |text: &str| surface.measure_text_with_font(FONT, None, 0., text)[0];
        let text_height = surface.measure_text_with_font(FONT, None, 0., "Ag")[1].max(1.);
        let row = text_height + 6.;
        let pitch = row + GAP;
        let mut items = vec![item("Pause panel", UiRect::default(), Art::Panel)];
        let mut y = PAD;
        let mut right = PAD;
        let text = |items: &mut Vec<Item>, name, label: String, x, y, color| {
            let width = measure(&label);
            items.push(item(
                name,
                UiRect::new(x, y, width, row),
                Art::Text(label, color),
            ));
            width
        };
        let rule = |items: &mut Vec<Item>, y| {
            items.push(item("Separator", UiRect::new(PAD, y, 0., 1.), Art::Rule));
        };
        text(
            &mut items,
            "Heading",
            "仙剑奇侠传五 — 系统菜单".into(),
            PAD,
            y,
            TEXT,
        );
        y += pitch;
        rule(&mut items, y);
        y += GAP;
        text(
            &mut items,
            "Scene and progress",
            model.scene.clone(),
            PAD,
            y,
            TEXT,
        );
        y += pitch;
        text(
            &mut items,
            "Party and money",
            model.party.clone(),
            PAD,
            y,
            TEXT,
        );
        y += pitch;
        rule(&mut items, y);
        y += GAP;
        for (index, summary) in model.summaries.iter().enumerate() {
            let slot = index as i32 + 1;
            let label = format!("存档 {slot}: {}", summary.as_deref().unwrap_or("(空)"));
            let width = text(&mut items, "Save slot summary", label, PAD, y, TEXT);
            let mut x = PAD + width + GAP * 2.;
            for (name, label, command) in [
                ("Save", "保存", PauseCommand::Save(slot)),
                ("Load", "读取", PauseCommand::Load(slot)),
            ] {
                if matches!(command, PauseCommand::Load(_)) && summary.is_none() {
                    continue;
                }
                let width = measure(label) + PAD;
                items.push(button(
                    name,
                    UiRect::new(x, y, width, row),
                    label.into(),
                    false,
                    Action::Command(command),
                ));
                x += width + GAP * 2.;
            }
            y += pitch;
        }
        let mut anchor = None;
        if let Some(titles) = &model.titles {
            rule(&mut items, y);
            y += GAP;
            text(&mut items, "Titles", "称号".into(), PAD, y, TEXT);
            y += pitch;
            if !model.titles_available {
                text(
                    &mut items,
                    "Titles unavailable",
                    "称号资料不可用".into(),
                    PAD,
                    y,
                    [0.55, 0.55, 0.55, 1.],
                );
                y += pitch;
            }
            for title in titles {
                let width = text(&mut items, "Party member", title.name.into(), PAD, y, TEXT);
                let label = format!("{}  ▾", title.preview);
                let rect = UiRect::new(
                    PAD + width + GAP * 2.,
                    y,
                    PICKER_WIDTH.max(measure(&label) + PAD),
                    row,
                );
                items.push(button(
                    "Title selector",
                    rect,
                    label,
                    false,
                    Action::OpenTitles(title.role),
                ));
                if self.picker.is_some_and(|(role, _)| role == title.role) {
                    anchor = Some((rect, title));
                }
                y += pitch;
            }
        }
        if let Some(status) = model.status {
            rule(&mut items, y);
            y += GAP;
            text(
                &mut items,
                "Status",
                status.into(),
                PAD,
                y,
                [0.5, 1., 0.5, 1.],
            );
            y += pitch;
        }
        rule(&mut items, y);
        y += GAP;
        let resume = "继续游戏 (Esc)";
        let width = measure(resume) + PAD;
        items.push(button(
            "Resume",
            UiRect::new(PAD, y, width, row),
            resume.into(),
            false,
            Action::Command(PauseCommand::Resume),
        ));
        for item in &items {
            right = right.max(item.rect.x + item.rect.width);
        }
        let panel = UiRect::new(0., 0., right + PAD, y + row + PAD);
        items[0].rect = panel;
        for item in &mut items {
            if matches!(item.art, Art::Rule) {
                item.rect.width = panel.width - 2. * PAD;
            }
        }

        let scale = (w / (panel.width + 2. * PAD))
            .min(h / (panel.height + 2. * PAD))
            .min(1.);
        let origin = [
            (w - panel.width * scale) * 0.5,
            (h - panel.height * scale) * 0.5,
        ];
        let popup_range = items.len();
        let mut next_picker = self.picker;
        let mut outside = false;
        if let Some((anchor, title)) = anchor.filter(|(_, title)| !title.choices.is_empty()) {
            let top = -origin[1] / scale;
            let bottom = (h - origin[1]) / scale;
            let below = bottom - anchor.y - row;
            let above = anchor.y - top;
            let rows = (((below.max(above) - 2. * GAP) / row).floor() as usize)
                .clamp(1, PICKER_ROWS)
                .min(title.choices.len());
            let max_first = title.choices.len() - rows;
            let first = self.picker.unwrap().1.min(max_first);
            let height = row * rows as f32 + 2. * GAP;
            let width = title
                .choices
                .iter()
                .map(|(_, label)| measure(label) + 2. * PAD)
                .fold(anchor.width, f32::max)
                .min(w / scale);
            let x = anchor.x.min((w - origin[0]) / scale - width);
            let y = if below >= height || below >= above {
                anchor.y + row
            } else {
                anchor.y - height
            };
            let popup = UiRect::new(x, y, width, height);
            items.push(item("Title picker", popup, Art::Panel));
            for (index, (id, label)) in title.choices.iter().skip(first).take(rows).enumerate() {
                items.push(button(
                    "Title option",
                    UiRect::new(x + GAP, y + GAP + index as f32 * row, width - 2. * GAP, row),
                    label.clone(),
                    *id == title.current,
                    Action::Command(PauseCommand::Equip(title.role, *id)),
                ));
            }
            let over = input.pointer.over(popup.scaled_xy(origin, [scale; 2]));
            outside = input.pointer.clicked && !over;
            if !blocked && !escape && over && input.pointer.wheel != 0. {
                next_picker = Some((
                    title.role,
                    first
                        .saturating_add_signed(-input.pointer.wheel.signum() as isize)
                        .min(max_first),
                ));
            }
        } else {
            next_picker = None;
        }

        let popup_open = items.len() > popup_range;
        if self.tree.roots().len() != items.len() {
            self.tree = UiTree::from_roots(
                items
                    .iter()
                    .enumerate()
                    .map(|(index, item)| {
                        let mut node =
                            UiNode::new(index as u32, item.name, item.rect, ControlKind::Static);
                        node.custom_paint = true;
                        node.clip_custom_paint = true;
                        node
                    })
                    .collect(),
            );
        }
        for (index, (node, item)) in self.tree.roots_mut().iter_mut().zip(&items).enumerate() {
            node.rect = item.rect;
            if node.name != item.name {
                node.name = item.name.into();
            }
            node.set_binding_key(item.action.map(Action::binding));
            node.kind = if item.action.is_some() && (!popup_open || index >= popup_range) {
                ControlKind::Button {
                    hover_sound: None,
                    click_sound: None,
                    selected: false,
                }
            } else {
                ControlKind::Static
            };
        }
        let pointer = if blocked || escape || self.picker != next_picker {
            UiPointer::disabled()
        } else {
            input.pointer
        };
        let (frame, events) = self
            .tree
            .update_frame(surface, origin, [scale; 2], pointer, None);
        let paint = |scope: &UiPaintScope<'_>, ctx: UiPaintContext| {
            let rect = ctx.local_bounds();
            let font_size = (scale < 1.).then_some(text_height);
            match &items[ctx.id as usize].art {
                Art::Panel => {
                    scope.fill_rect(rect, [0.06, 0.06, 0.08, 0.92], 4.);
                    scope.stroke_rect(rect, BORDER, 1., 4.);
                }
                Art::Rule => scope.fill_rect(rect, BORDER, 0.),
                Art::Text(label, color) => scope.text(FONT, [0., 3.], font_size, *color, label),
                Art::Button(label, selected) => {
                    let color = match (ctx.hovered, ctx.pressed, *selected) {
                        (true, true, _) => [0.06, 0.53, 0.98, 1.],
                        (true, false, _) => [0.26, 0.59, 0.98, 1.],
                        (_, _, true) => [0.26, 0.59, 0.98, 0.55],
                        _ => [0.26, 0.59, 0.98, 0.4],
                    };
                    scope.fill_rect(rect, color, 3.);
                    scope.text(FONT, [PAD * 0.5, 3.], font_size, TEXT, label);
                }
            }
        };
        let inspection = if self.inspector.is_some() {
            self.inspection_frame += 1;
            let mut inspection = UiInspectionCollector::new(
                UiScreenId(3),
                self.inspection_frame,
                UiRect::new(0., 0., w, h),
                input.viewport.framebuffer_scale,
            );
            inspection.layer(UiLayerId(1), "Pause menu", true, |layer| {
                layer.present_tree_scoped(UiTreeId(1), surface, &self.tree, &frame, &paint);
            });
            Some(inspection.finish())
        } else {
            self.tree.paint_frame_scoped(surface, &frame, &paint);
            None
        };
        let action = events.into_iter().find_map(|event| match event {
            UiEvent::Clicked { id, .. } => items[id as usize].action,
            _ => None,
        });
        let command = if escape {
            Some(PauseCommand::Resume)
        } else if !blocked && outside {
            next_picker = None;
            None
        } else {
            match action {
                Some(Action::OpenTitles(role)) => {
                    next_picker = Some((role, 0));
                    None
                }
                Some(Action::Command(command)) => {
                    if matches!(command, PauseCommand::Equip(..)) {
                        next_picker = None;
                    }
                    Some(command)
                }
                None => None,
            }
        };
        if self.picker != next_picker {
            self.tree.reset_pointer();
        }
        self.picker = next_picker;
        let hovered = popup_open || input.pointer.over(panel.scaled_xy(origin, [scale; 2]));
        Some(PresentedPause {
            command,
            inspection,
            hovered,
        })
    }
}
