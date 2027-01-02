use imgui::{MouseButton, StyleColor};
use radiance::imgui::CachedWidgets;
use radiance::ui::{
    ControlKind, UiEvent, UiInspectionCollector, UiInspectionFrame, UiInspectionSpace, UiInspector,
    UiLayerId, UiNode, UiPaintContext, UiPainter, UiPointer, UiRect, UiScreenId, UiSurface, UiTree,
    UiTreeFrame, UiTreeId,
};

const SLOTS: u32 = 5;
const LOAD_LABEL: &str = "读取";
const SAVE_LABEL: &str = "保存";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SlotCommand {
    Save(i32),
    Load(i32),
}

#[cfg(test)]
mod tests {
    use super::*;
    use radiance_scripting::services::ui_host_recording::RecordingUiHost;
    use std::cell::RefCell;

    #[test]
    fn retained_ui_acceptance_pal5_pause_inspector_picks_inside_imgui_window() {
        let _lock = crate::openpal5::IMGUI_TEST_LOCK.lock().unwrap();
        let mut imgui = imgui::Context::create();
        imgui.set_ini_filename(None);
        imgui.io_mut().display_size = [1280., 800.];
        imgui.fonts().build_rgba32_texture();
        let (_, surface) = RecordingUiHost::create();
        let mut slots = PauseSlots {
            inspector: Some(UiInspector::default()),
            ..Default::default()
        };
        slots.inspector.as_mut().unwrap().arm_pick();
        let mut mouse = [920., 20.];
        let mut frame = |imgui: &mut imgui::Context, down, outside| {
            imgui
                .io_mut()
                .add_mouse_pos_event(if outside { [1250., 760.] } else { mouse });
            imgui
                .io_mut()
                .add_mouse_button_event(MouseButton::Left, down);
            let ui = imgui.frame();
            let blocked = slots.route_inspector(ui.is_mouse_down(MouseButton::Left));
            let (command, snapshot, over) = ui
                .window("Pause fixture")
                .position([900., 300.], imgui::Condition::Always)
                .size([320., 240.], imgui::Condition::Always)
                .movable(false)
                .build(|| {
                    let result = slots.render(ui, &surface, None, &Default::default(), blocked);
                    let save = &result.1.as_ref().unwrap().layers[0].trees[0].nodes[1];
                    mouse = [save.bounds.x + 4., save.bounds.y + 4.];
                    result
                })
                .unwrap();
            let captured = ui.io().want_capture_mouse;
            slots.draw_inspector(ui, snapshot.as_ref(), over);
            let picked = slots.inspector.as_ref().unwrap().selected();
            imgui.render();
            (command, picked, captured)
        };

        frame(&mut imgui, false, false);
        frame(&mut imgui, false, false);
        let (command, picked, captured) = frame(&mut imgui, true, false);
        assert!(captured);
        assert_eq!(
            picked.map(|target| (target.node, target.binding)),
            Some((1, Some(1)))
        );
        assert_eq!(command, None);
        assert_eq!(frame(&mut imgui, false, false).0, None);
        assert_eq!(frame(&mut imgui, true, false).0, None);
        assert_eq!(frame(&mut imgui, true, true).0, None);
        assert_eq!(
            frame(&mut imgui, false, false).0,
            Some(SlotCommand::Save(1))
        );
        assert_eq!(frame(&mut imgui, true, false).0, None);
        assert_eq!(frame(&mut imgui, false, true).0, None);
    }

    #[test]
    fn retained_ui_acceptance_pal5_pause_slots_replay_before_issuing_one_command() {
        let (_, surface) = RecordingUiHost::create();
        let mut slots = PauseSlots::default();
        let layout = std::array::from_fn(|index| {
            UiRect::new((index % 3) as f32 * 50., (index / 3) as f32 * 30., 40., 24.)
        });
        let occupied = [true, false, false, false, false];
        let origin = [100., 50.];
        let point = [210., 60.];
        let (_, command) = slots.prepare(
            &surface,
            origin,
            &layout,
            occupied,
            UiPointer::new(point, true, true),
        );
        assert_eq!(command, None);
        let (outgoing, command) = slots.prepare(
            &surface,
            origin,
            &layout,
            occupied,
            UiPointer::new(point, false, false),
        );
        let calls = RefCell::new(Vec::new());
        let paint = |_: &dyn UiSurface, ctx: UiPaintContext| {
            calls.borrow_mut().push((ctx.id, ctx.bounds));
        };
        outgoing.present(&surface, &paint, None);
        let plain = calls.take();
        let mut inspect =
            UiInspectionCollector::new(UiScreenId(3), 1, UiRect::new(0., 0., 800., 600.), [1.; 2]);
        outgoing.present(&surface, &paint, Some(&mut inspect));
        assert_eq!(plain, calls.take());
        let snapshot = inspect.finish();
        let load = snapshot.pick(point, UiInspectionSpace::Screen).unwrap();
        assert_eq!(load.binding, Some(1));
        assert!(
            snapshot
                .pick([210., 90.], UiInspectionSpace::Screen)
                .is_none()
        );
        assert_eq!(command, Some(SlotCommand::Load(1)));
        assert_eq!(
            slots
                .prepare(
                    &surface,
                    origin,
                    &layout,
                    occupied,
                    UiPointer::new(point, false, false)
                )
                .1,
            None
        );
    }

    #[test]
    fn retained_ui_acceptance_pal5_pause_slots_cancel_hidden_or_reset_capture() {
        let (_, surface) = RecordingUiHost::create();
        let mut slots = PauseSlots::default();
        let layout = std::array::from_fn(|index| {
            UiRect::new((index % 3) as f32 * 50., (index / 3) as f32 * 30., 40., 24.)
        });
        let occupied = [true, false, false, false, false];
        let [load, save] = [[110., 10.], [60., 40.]];
        let press = |point| UiPointer::new(point, true, true);
        let release = |point| UiPointer::new(point, false, false);

        slots.prepare(&surface, [0.; 2], &layout, occupied, press(load));
        assert_eq!(
            slots
                .prepare(&surface, [0.; 2], &layout, [false; 5], release(load))
                .1,
            None
        );
        slots.prepare(&surface, [0.; 2], &layout, occupied, press(save));
        slots.reset();
        assert_eq!(
            slots
                .prepare(&surface, [0.; 2], &layout, occupied, release(save))
                .1,
            None
        );
        slots.prepare(&surface, [0.; 2], &layout, occupied, press(save));
        assert_eq!(
            slots
                .prepare(&surface, [0.; 2], &layout, occupied, release(save))
                .1,
            Some(SlotCommand::Save(2))
        );
    }
}

#[derive(Default)]
pub(super) struct PauseSlots {
    tree: Option<UiTree>,
    inspector: Option<UiInspector>,
    inspection_frame: u64,
    inspector_press: bool,
}

struct PreparedSlots<'a> {
    tree: &'a UiTree,
    frame: UiTreeFrame,
}

impl PreparedSlots<'_> {
    fn present(
        &self,
        surface: &dyn UiSurface,
        painter: &UiPainter<'_>,
        inspection: Option<&mut UiInspectionCollector>,
    ) {
        if let Some(inspection) = inspection {
            inspection.layer(UiLayerId(1), "Pause save slots", true, |layer| {
                layer.present_tree(UiTreeId(1), surface, self.tree, &self.frame, Some(painter));
            });
        } else {
            self.tree.paint_frame_with(surface, &self.frame, painter);
        }
    }
}

impl PauseSlots {
    pub(super) fn reset(&mut self) {
        if let Some(tree) = &mut self.tree {
            tree.reset_pointer();
        }
        self.inspector = None;
        self.inspector_press = false;
    }

    pub(super) fn draw_inspector(
        &mut self,
        ui: &imgui::Ui,
        frame: Option<&UiInspectionFrame>,
        over: bool,
    ) {
        if let Some(inspector) = &mut self.inspector {
            inspector.draw_with_pick_region(ui, frame, UiInspectionSpace::Screen, over);
        }
    }

    pub(super) fn route_inspector(&mut self, down: bool) -> bool {
        if self.inspector.is_none()
            && std::env::var_os("YAOBOW_UI_INSPECTOR").is_some_and(|value| value == "1")
        {
            self.inspector = Some(UiInspector::default());
        }
        let blocked = self.inspector_press
            || self
                .inspector
                .as_ref()
                .is_some_and(UiInspector::blocks_pointer);
        self.inspector_press = blocked && down;
        blocked
    }

    fn prepare(
        &mut self,
        surface: &dyn UiSurface,
        origin: [f32; 2],
        rects: &[UiRect; 15],
        occupied: [bool; 5],
        pointer: UiPointer,
    ) -> (PreparedSlots<'_>, Option<SlotCommand>) {
        let tree = self.tree.get_or_insert_with(|| {
            let roots = (0..SLOTS)
                .flat_map(|row| {
                    [(0, "Save slot summary"), (1, "Save"), (2, "Load")].map(move |(part, name)| {
                        let kind = if part == 0 {
                            ControlKind::Static
                        } else {
                            ControlKind::Button {
                                hover_sound: None,
                                click_sound: None,
                                selected: false,
                            }
                        };
                        let mut node = UiNode::new(row * 3 + part, name, UiRect::default(), kind);
                        node.custom_paint = true;
                        node.set_binding_key(Some(u64::from(row + 1)));
                        node
                    })
                })
                .collect();
            UiTree::from_roots(roots)
        });
        for (index, (node, bounds)) in tree.roots_mut().iter_mut().zip(rects).enumerate() {
            node.rect = *bounds;
            node.set_visible(index % 3 != 2 || occupied[index / 3]);
        }
        let (frame, events) = tree.update_frame(surface, origin, [1.; 2], pointer, None);
        let command = events.into_iter().find_map(|event| {
            let UiEvent::Clicked { id, .. } = event else {
                return None;
            };
            let slot = (id / 3 + 1) as i32;
            match id % 3 {
                1 => Some(SlotCommand::Save(slot)),
                2 => Some(SlotCommand::Load(slot)),
                _ => None,
            }
        });
        (PreparedSlots { tree, frame }, command)
    }

    pub(super) fn render(
        &mut self,
        ui: &imgui::Ui,
        surface: &dyn UiSurface,
        widgets: Option<&CachedWidgets<'_>>,
        summaries: &[Option<String>; 5],
        blocked: bool,
    ) -> (Option<SlotCommand>, Option<UiInspectionFrame>, bool) {
        let labels = std::array::from_fn::<_, 5, _>(|row| {
            let desc = summaries[row].as_deref().unwrap_or("(空)");
            format!("存档 {}: {desc}", row + 1)
        });
        let occupied = std::array::from_fn(|row| summaries[row].is_some());
        let style = ui.clone_style();
        let [pad_x, pad_y] = style.frame_padding;
        let gap = style.item_spacing[0];
        let text_width = |text: &str| {
            widgets.map_or_else(
                || ui.calc_text_size(text),
                |widgets| widgets.text_size(text),
            )[0]
        };
        let save_width = text_width(SAVE_LABEL) + pad_x * 2.;
        let load_width = text_width(LOAD_LABEL) + pad_x * 2.;
        let line_height = ui.frame_height();
        let pitch = ui.frame_height_with_spacing();
        let label_widths = labels.each_ref().map(|label| text_width(label));
        let rects = std::array::from_fn(|index| {
            let (row, part) = (index / 3, index % 3);
            let width = label_widths[row];
            let y = row as f32 * pitch;
            match part {
                0 => UiRect::new(0., y, width, line_height),
                1 => UiRect::new(width + gap, y, save_width, line_height),
                _ => UiRect::new(width + save_width + gap * 2., y, load_width, line_height),
            }
        });
        let origin = ui.cursor_screen_pos();
        let width = rects
            .iter()
            .enumerate()
            .filter(|(index, _)| index % 3 != 2 || occupied[index / 3])
            .map(|(_, rect)| rect.x + rect.width)
            .fold(0., f32::max);
        let height = pitch * (SLOTS - 1) as f32 + line_height;
        let over = ui.is_window_hovered()
            && ui.is_mouse_hovering_rect(origin, [origin[0] + width, origin[1] + height]);
        let mut pointer = UiPointer::new(
            if over {
                ui.io().mouse_pos
            } else {
                // An ordinary drag outside is not a capture cancellation.
                [f32::MIN; 2]
            },
            ui.is_mouse_down(MouseButton::Left),
            over && ui.is_mouse_clicked(MouseButton::Left),
        );
        pointer.released = ui.is_mouse_released(MouseButton::Left);
        if blocked {
            pointer = UiPointer::disabled();
        }
        let mut inspection = self.inspector.as_ref().map(|_| {
            self.inspection_frame += 1;
            let [w, h] = ui.io().display_size;
            UiInspectionCollector::new(
                UiScreenId(3),
                self.inspection_frame,
                UiRect::new(0., 0., w, h),
                ui.io().display_framebuffer_scale,
            )
        });
        let (prepared, command) = self.prepare(surface, origin, &rects, occupied, pointer);
        let color = |kind| {
            let mut rgba = ui.style_color(kind);
            rgba[3] *= style.alpha;
            rgba
        };
        let painter = |_: &dyn UiSurface, ctx: UiPaintContext| {
            let UiRect {
                x,
                y,
                width,
                height,
            } = ctx.bounds;
            let (part, row) = (ctx.id % 3, ctx.id as usize / 3);
            let label = match part {
                0 => labels[row].as_str(),
                1 => SAVE_LABEL,
                _ => LOAD_LABEL,
            };
            if part != 0 {
                let draw = ui.get_window_draw_list();
                let kind = match (ctx.hovered, ctx.pressed) {
                    (true, true) => StyleColor::ButtonActive,
                    (true, false) => StyleColor::ButtonHovered,
                    _ => StyleColor::Button,
                };
                draw.add_rect([x, y], [x + width, y + height], color(kind))
                    .rounding(style.frame_rounding)
                    .filled(true)
                    .build();
                if style.frame_border_size > 0. {
                    draw.add_rect([x, y], [x + width, y + height], color(StyleColor::Border))
                        .rounding(style.frame_rounding)
                        .thickness(style.frame_border_size)
                        .build();
                }
            }
            let pos = [x + if part == 0 { 0. } else { pad_x }, y + pad_y];
            if let Some(widgets) = widgets {
                widgets.text_at(pos, ui.style_color(StyleColor::Text), label);
            } else {
                ui.get_window_draw_list()
                    .add_text(pos, color(StyleColor::Text), label);
            }
        };
        prepared.present(surface, &painter, inspection.as_mut());
        ui.dummy([width, height]);
        (command, inspection.map(UiInspectionCollector::finish), over)
    }
}
