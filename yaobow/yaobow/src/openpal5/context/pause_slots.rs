use radiance::ui::{
    ControlKind, UiEvent, UiFont, UiFrameHost, UiFrameInput, UiInspectionCollector,
    UiInspectionFrame, UiInspectionSpace, UiInspector, UiLayerId, UiNode, UiPaintContext,
    UiPainter, UiPointer, UiRect, UiScreenId, UiSurface, UiTree, UiTreeFrame, UiTreeId,
};

const SLOTS: u32 = 5;
const LOAD_LABEL: &str = "读取";
const SAVE_LABEL: &str = "保存";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SlotCommand {
    Save(i32),
    Load(i32),
}

#[derive(Clone, Copy, Debug)]
pub(super) struct PauseSlotStyle {
    pub padding: [f32; 2],
    pub gap: f32,
    pub line_height: f32,
    pub pitch: f32,
    pub rounding: f32,
    pub border_size: f32,
    pub button_color: [f32; 4],
    pub button_hovered_color: [f32; 4],
    pub button_active_color: [f32; 4],
    pub border_color: [f32; 4],
    pub text_color: [f32; 4],
}

pub(super) struct PauseSlotRender {
    pub command: Option<SlotCommand>,
    pub inspection: Option<UiInspectionFrame>,
    pub hovered: bool,
    pub size: [f32; 2],
}

#[cfg(test)]
mod tests {
    use super::*;
    use imgui::{MouseButton, StyleColor};
    use radiance::imgui::{ImguiFrameHost, ImguiUiSurface};
    use radiance::ui::UiDrawLayer;
    use radiance_scripting::services::ui_host_recording::RecordingUiHost;
    use std::cell::RefCell;

    fn test_style(ui: &imgui::Ui) -> PauseSlotStyle {
        let style = ui.clone_style();
        let color = |kind| {
            let mut rgba = ui.style_color(kind);
            rgba[3] *= style.alpha;
            rgba
        };
        PauseSlotStyle {
            padding: style.frame_padding,
            gap: style.item_spacing[0],
            line_height: ui.frame_height(),
            pitch: ui.frame_height_with_spacing(),
            rounding: style.frame_rounding,
            border_size: style.frame_border_size,
            button_color: color(StyleColor::Button),
            button_hovered_color: color(StyleColor::ButtonHovered),
            button_active_color: color(StyleColor::ButtonActive),
            border_color: color(StyleColor::Border),
            text_color: color(StyleColor::Text),
        }
    }

    #[test]
    fn retained_ui_acceptance_pal5_pause_inspector_picks_inside_imgui_window() {
        let _lock = crate::openpal5::IMGUI_TEST_LOCK.lock().unwrap();
        let mut imgui = imgui::Context::create();
        imgui.set_ini_filename(None);
        imgui.io_mut().display_size = [1280., 800.];
        imgui.fonts().build_rgba32_texture();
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
            let frame_input = radiance::imgui::frame_input(ui);
            let blocked = slots.route_inspector(frame_input.pointer.down);
            let rendered = ui
                .window("Pause fixture")
                .position([900., 300.], imgui::Condition::Always)
                .size([320., 240.], imgui::Condition::Always)
                .movable(false)
                .build(|| {
                    let style = test_style(ui);
                    let origin = ui.cursor_screen_pos();
                    let window_hovered = ui.is_window_hovered();
                    let surface = ImguiUiSurface::new(ui, None, None, UiDrawLayer::Window, 1.);
                    let result = slots.render(
                        &surface,
                        origin,
                        window_hovered,
                        frame_input,
                        style,
                        &Default::default(),
                        blocked,
                    );
                    ui.dummy(result.size);
                    let save = &result.inspection.as_ref().unwrap().layers[0].trees[0].nodes[1];
                    mouse = [save.bounds.x + 4., save.bounds.y + 4.];
                    result
                })
                .unwrap();
            let captured = ui.io().want_capture_mouse;
            let host = ImguiFrameHost::new(ui, None, None, 1.);
            slots.draw_inspector(&host, rendered.inspection.as_ref(), rendered.hovered);
            let picked = slots.inspector.as_ref().unwrap().selected();
            imgui.render();
            (rendered.command, picked, captured)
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

    #[test]
    fn retained_ui_acceptance_pal5_pause_slots_render_without_imgui() {
        use radiance::ui::{UiSprite, UiViewport};

        #[derive(Default)]
        struct HeadlessSurface {
            fills: RefCell<Vec<(UiRect, [f32; 4], f32)>>,
            strokes: RefCell<Vec<(UiRect, [f32; 4], f32, f32)>>,
            texts: RefCell<Vec<String>>,
        }

        impl UiSurface for HeadlessSurface {
            fn dpi_scale(&self) -> f32 {
                1.
            }
            fn delta_time(&self) -> f32 {
                1. / 60.
            }
            fn elapsed_time(&self) -> f32 {
                0.
            }
            fn viewport(&self) -> UiViewport {
                UiViewport {
                    size: [800., 600.],
                    framebuffer_scale: [1., 1.],
                }
            }
            fn draw_sprite(&self, _: UiSprite, _: UiRect) {}
            fn draw_symbol(&self, _: u32, _: UiRect) {}
            fn draw_texture(&self, _: i32, _: UiRect) {}
            fn draw_rect_filled(&self, rect: UiRect, color: [f32; 4], rounding: f32) {
                self.fills.borrow_mut().push((rect, color, rounding));
            }
            fn draw_rect_stroked(
                &self,
                rect: UiRect,
                color: [f32; 4],
                thickness: f32,
                rounding: f32,
            ) {
                self.strokes
                    .borrow_mut()
                    .push((rect, color, thickness, rounding));
            }
            fn clip_rect(&self, _: UiRect, body: &mut dyn FnMut()) {
                body();
            }
            fn text_width(&self, size: f32, text: &str) -> f32 {
                text.chars().count() as f32 * size * 0.5
            }
            fn text_height(&self, size: f32, _: f32, _: &str) -> f32 {
                size
            }
            fn measure_text_with_font(
                &self,
                _: UiFont,
                size: Option<f32>,
                _: f32,
                text: &str,
            ) -> [f32; 2] {
                let h = size.unwrap_or(14.);
                [text.chars().count() as f32 * 8., h]
            }
            fn draw_text(&self, _: f32, _: f32, _: f32, _: f32, _: [f32; 4], _: &str) {}
            fn draw_text_with_font(
                &self,
                _: UiFont,
                _: [f32; 2],
                _: Option<f32>,
                _: f32,
                _: [f32; 4],
                text: &str,
            ) {
                self.texts.borrow_mut().push(text.to_string());
            }
        }

        let surface = HeadlessSurface::default();
        let mut slots = PauseSlots::default();
        let style = PauseSlotStyle {
            padding: [6., 4.],
            gap: 8.,
            line_height: 22.,
            pitch: 28.,
            rounding: 2.,
            border_size: 1.,
            button_color: [0.2, 0.2, 0.2, 1.],
            button_hovered_color: [0.4, 0.4, 0.4, 1.],
            button_active_color: [0.6, 0.6, 0.6, 1.],
            border_color: [0.8, 0.8, 0.8, 1.],
            text_color: [1., 1., 1., 1.],
        };
        let summaries = [Some("Slot 1".to_string()), None, None, None, None];
        let input = UiFrameInput {
            viewport: surface.viewport(),
            ..Default::default()
        };

        let render = slots.render(&surface, [20., 30.], true, input, style, &summaries, false);

        assert_eq!(render.command, None);
        // 5 Save buttons + 1 occupied Load button = 6 visible buttons
        assert_eq!(surface.fills.borrow().len(), 6);
        assert_eq!(surface.strokes.borrow().len(), 6);
        // 5 slot summaries + 5 Save labels + 1 Load label = 11 text labels
        assert_eq!(surface.texts.borrow().len(), 11);
        assert!(render.size[0] > 0. && render.size[1] > 0.);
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
        host: &dyn UiFrameHost,
        frame: Option<&UiInspectionFrame>,
        over: bool,
    ) {
        if let Some(inspector) = &mut self.inspector {
            host.draw_inspector(inspector, frame, UiInspectionSpace::Screen, Some(over));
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
        surface: &dyn UiSurface,
        origin: [f32; 2],
        window_hovered: bool,
        frame_input: UiFrameInput,
        style: PauseSlotStyle,
        summaries: &[Option<String>; 5],
        blocked: bool,
    ) -> PauseSlotRender {
        let labels = std::array::from_fn::<_, 5, _>(|row| {
            let desc = summaries[row].as_deref().unwrap_or("(空)");
            format!("存档 {}: {desc}", row + 1)
        });
        let occupied = std::array::from_fn(|row| summaries[row].is_some());
        let [pad_x, pad_y] = style.padding;
        let gap = style.gap;
        let text_width =
            |text: &str| surface.measure_text_with_font(UiFont::Current, None, 0., text)[0];
        let save_width = text_width(SAVE_LABEL) + pad_x * 2.;
        let load_width = text_width(LOAD_LABEL) + pad_x * 2.;
        let line_height = style.line_height;
        let pitch = style.pitch;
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
        let width = rects
            .iter()
            .enumerate()
            .filter(|(index, _)| index % 3 != 2 || occupied[index / 3])
            .map(|(_, rect)| rect.x + rect.width)
            .fold(0., f32::max);
        let height = pitch * (SLOTS - 1) as f32 + line_height;
        let over = window_hovered
            && UiRect::new(origin[0], origin[1], width, height)
                .contains(frame_input.pointer.x, frame_input.pointer.y);
        let mut pointer = UiPointer::new(
            if over {
                [frame_input.pointer.x, frame_input.pointer.y]
            } else {
                // An ordinary drag outside is not a capture cancellation.
                [f32::MIN; 2]
            },
            frame_input.pointer.down,
            over && frame_input.pointer.clicked,
        );
        pointer.released = frame_input.pointer.released;
        if blocked {
            pointer = UiPointer::disabled();
        }
        let mut inspection = self.inspector.as_ref().map(|_| {
            self.inspection_frame += 1;
            let [w, h] = frame_input.viewport.size;
            UiInspectionCollector::new(
                UiScreenId(3),
                self.inspection_frame,
                UiRect::new(0., 0., w, h),
                frame_input.viewport.framebuffer_scale,
            )
        });
        let (prepared, command) = self.prepare(surface, origin, &rects, occupied, pointer);
        let painter = |surface: &dyn UiSurface, ctx: UiPaintContext| {
            let scope = ctx.painter(surface);
            let (part, row) = (ctx.id % 3, ctx.id as usize / 3);
            let label = match part {
                0 => labels[row].as_str(),
                1 => SAVE_LABEL,
                _ => LOAD_LABEL,
            };
            if part != 0 {
                let fill = match (ctx.hovered, ctx.pressed) {
                    (true, true) => style.button_active_color,
                    (true, false) => style.button_hovered_color,
                    _ => style.button_color,
                };
                scope.fill_rect(ctx.local_bounds(), fill, style.rounding);
                if style.border_size > 0. {
                    scope.stroke_rect(
                        ctx.local_bounds(),
                        style.border_color,
                        style.border_size,
                        style.rounding,
                    );
                }
            }
            let pos = [if part == 0 { 0. } else { pad_x }, pad_y];
            scope.text(UiFont::Current, pos, None, style.text_color, label);
        };
        prepared.present(surface, &painter, inspection.as_mut());
        PauseSlotRender {
            command,
            inspection: inspection.map(UiInspectionCollector::finish),
            hovered: over,
            size: [width, height],
        }
    }
}
