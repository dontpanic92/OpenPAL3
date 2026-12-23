//! Generic OIRAMLOOK retained control tree (`UiTree` / `UiNode`), recursive
//! XML loader, name/path lookup & mutation API, and generic renderer.
//!
//! Matches retail OIRAMLOOK's two-layer separation: the UI runtime owns the
//! widget hierarchy, relative layout, hit-testing, and drawing, while
//! game-side dialog controllers only mutate named nodes and handle `UiEvent`s.

use anyhow::{anyhow, bail};
use crosscom::ComRc;
use radiance::comdef::IUiHost;

use super::UiCanvas;
use super::widgets::{
    ListBoxRow, Pointer, ScrollState, ScrollTarget, ScrollTextMetrics, caption_pixel_size,
    caption_scroll_range, draw_colored_prompt, draw_panel_text_lines, draw_prequel_caption,
    panel_text_height, prequel_caption_lines, render_list_box, render_scrollbar,
};
use super::xml::{
    ListBoxStyle, PictureStates, Rect, Scrollbar, argb_color, decode_gbk_xml, local_rect,
    panel_pictures, parse_list_box_style, parse_scrollbar,
};

/// Per-frame pointer input snapshot passed into [`UiTree::render`].
///
/// Cross-frame pointer capture (`pressed`) is owned by [`UiTree`] itself,
/// matching OIRAMLOOK's retained UI runtime.
#[derive(Clone, Copy, Debug)]
pub struct PointerInput {
    pub pos: [f32; 2],
    pub down: bool,
    pub clicked: bool,
}

impl PointerInput {
    pub fn new(pos: [f32; 2], down: bool, clicked: bool) -> Self {
        Self { pos, down, clicked }
    }

    pub fn from_host(ui: &ComRc<IUiHost>) -> Self {
        Self {
            pos: [ui.mouse_pos_x(), ui.mouse_pos_y()],
            down: ui.mouse_down(0),
            clicked: ui.mouse_clicked(0),
        }
    }

    pub fn disabled() -> Self {
        Self {
            pos: [-1.0, -1.0],
            down: false,
            clicked: false,
        }
    }

    pub fn over(self, rect: Rect) -> bool {
        self.pos[0] >= rect.x
            && self.pos[0] < rect.x + rect.width
            && self.pos[1] >= rect.y
            && self.pos[1] < rect.y + rect.height
    }
}

/// Stable handle identifying a node within a [`UiTree`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct UiNodeId(pub usize);

/// Interactive target inside a [`UiTree`] for pointer capture/activation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UiTarget {
    Node(UiNodeId),
    Scroll(UiNodeId, ScrollTarget),
    ListRow(UiNodeId, usize),
}

/// Semantic UI events emitted by [`UiTree::render_with_pointer`].
#[derive(Debug, Clone, PartialEq)]
pub enum UiEvent {
    Clicked {
        id: UiNodeId,
        name: String,
    },
    ScrollChanged {
        id: UiNodeId,
        name: String,
        value: f32,
    },
    ListActivated {
        id: UiNodeId,
        name: String,
        row: usize,
    },
}

/// Text presentation properties for a [`UiNode`] caption.
#[derive(Debug, Clone, PartialEq)]
pub struct CaptionStyle {
    pub font_size: f32,
    pub centered: bool,
    pub vertical_center: bool,
    pub colored_markup: bool,
    pub color: Option<[f32; 4]>,
}

impl Default for CaptionStyle {
    fn default() -> Self {
        Self {
            font_size: 16.0,
            centered: false,
            vertical_center: false,
            colored_markup: false,
            color: None,
        }
    }
}

/// Widget specialization for a [`UiNode`].
#[derive(Clone)]
pub enum ControlKind {
    Panel,
    Label,
    Button {
        selected: bool,
        focused: bool,
    },
    ScrollBar {
        style: Scrollbar,
        state: ScrollState,
        max: f32,
        steps: [f32; 2],
    },
    ListBox {
        style: ListBoxStyle,
        rows: Vec<String>,
        selected: Option<usize>,
        first_row: usize,
        row_pitch: Option<f32>,
    },
    ScrollText {
        scroll: f32,
        pending_step: f32,
        metrics: ScrollTextMetrics,
    },
}

/// A single node in an OIRAMLOOK UI hierarchy.
#[derive(Clone)]
pub struct UiNode {
    pub id: UiNodeId,
    pub name: String,
    pub local_rect: Rect,
    pub kind: ControlKind,
    pub visible: bool,
    pub enabled: bool,
    pub down_sound: u32,
    pub pictures: Option<PictureStates>,
    /// Optional overlay sprite drawn on top of this node's own sprite.
    pub overlay_picture: Option<u32>,
    /// Optional dynamic texture COM ID (e.g. save-slot screenshot thumbnail).
    pub texture: Option<i32>,
    pub caption: Option<String>,
    pub caption_style: CaptionStyle,
    pub children: Vec<UiNode>,
}

impl UiNode {
    pub fn set_visible(&mut self, visible: bool) {
        self.visible = visible;
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }

    pub fn set_pictures(&mut self, pictures: Option<PictureStates>) {
        self.pictures = pictures;
    }

    pub fn set_picture(&mut self, picture: Option<u32>) {
        self.pictures = picture.map(|id| PictureStates {
            normal: id,
            hover: id,
            down: id,
            disabled: id,
        });
    }

    pub fn set_texture(&mut self, texture: Option<i32>) {
        self.texture = texture;
    }

    pub fn set_caption(&mut self, text: Option<String>) {
        self.caption = text;
    }

    pub fn set_selected(&mut self, value: bool) {
        if let ControlKind::Button { selected, .. } = &mut self.kind {
            *selected = value;
        }
    }

    pub fn set_focused(&mut self, value: bool) {
        if let ControlKind::Button { focused, .. } = &mut self.kind {
            *focused = value;
        }
    }

    pub fn set_overlay_picture(&mut self, picture: Option<u32>) {
        self.overlay_picture = picture;
    }

    pub fn set_list_items(&mut self, items: Vec<String>, selected: Option<usize>) {
        if let ControlKind::ListBox {
            style,
            rows,
            selected: current,
            first_row,
            ..
        } = &mut self.kind
        {
            let visible = style.visible_rows.max(1);
            *rows = items;
            *current = selected;
            *first_row = (*first_row).min(rows.len().saturating_sub(visible));
        }
    }

    pub fn reset_list_scroll(&mut self) {
        if let ControlKind::ListBox { first_row, .. } = &mut self.kind {
            *first_row = 0;
        }
    }

    pub fn ensure_list_row_visible(&mut self, row: usize) {
        if let ControlKind::ListBox {
            style,
            rows,
            first_row,
            ..
        } = &mut self.kind
        {
            let visible = style.visible_rows.max(1);
            let max_first = rows.len().saturating_sub(visible);
            let min_first = (row + 1).saturating_sub(visible);
            *first_row = (*first_row).clamp(min_first, row).min(max_first);
        }
    }

    pub fn list_first_row(&self) -> Option<usize> {
        match &self.kind {
            ControlKind::ListBox { first_row, .. } => Some(*first_row),
            _ => None,
        }
    }

    pub fn set_list_row_pitch(&mut self, pitch: Option<f32>) {
        if let ControlKind::ListBox { row_pitch, .. } = &mut self.kind {
            *row_pitch = pitch;
        }
    }

    pub fn set_scroll_text_metrics(&mut self, new_metrics: ScrollTextMetrics) {
        if let ControlKind::ScrollText { metrics, .. } = &mut self.kind {
            *metrics = new_metrics;
        }
    }

    pub fn nudge_scroll_text(&mut self, steps: f32) {
        if let ControlKind::ScrollText { pending_step, .. } = &mut self.kind {
            *pending_step += steps;
        }
    }

    pub fn scroll_value(&self) -> Option<f32> {
        match &self.kind {
            ControlKind::ScrollBar { state, .. } => Some(state.scroll),
            _ => None,
        }
    }

    pub fn set_scroll(&mut self, value: f32, max: f32, steps: [f32; 2]) {
        if let ControlKind::ScrollBar {
            state,
            max: bar_max,
            steps: bar_steps,
            ..
        } = &mut self.kind
        {
            *bar_max = max.max(0.0);
            *bar_steps = steps;
            state.scroll = value.clamp(0.0, *bar_max);
        }
    }

    pub fn find(&self, path: &str) -> Option<&UiNode> {
        if let Some((head, tail)) = path.split_once('/') {
            let child = self.find(head)?;
            child.find_descendant(tail)
        } else {
            self.find_descendant(path)
        }
    }

    pub fn find_mut(&mut self, path: &str) -> Option<&mut UiNode> {
        if let Some((head, tail)) = path.split_once('/') {
            let child = self.find_mut(head)?;
            child.find_descendant_mut(tail)
        } else {
            self.find_descendant_mut(path)
        }
    }

    fn find_descendant(&self, name: &str) -> Option<&UiNode> {
        if self.name == name {
            return Some(self);
        }
        self.children
            .iter()
            .find_map(|child| child.find_descendant(name))
    }

    fn find_descendant_mut(&mut self, name: &str) -> Option<&mut UiNode> {
        if self.name == name {
            return Some(self);
        }
        self.children
            .iter_mut()
            .find_map(|child| child.find_descendant_mut(name))
    }

    pub fn node(&self, id: UiNodeId) -> Option<&UiNode> {
        if self.id == id {
            return Some(self);
        }
        self.children.iter().find_map(|child| child.node(id))
    }

    pub fn node_mut(&mut self, id: UiNodeId) -> Option<&mut UiNode> {
        if self.id == id {
            return Some(self);
        }
        self.children
            .iter_mut()
            .find_map(|child| child.node_mut(id))
    }

    fn collect_picture_ids(&self, out: &mut Vec<u32>) {
        if let Some(pictures) = self.pictures {
            out.extend(pictures.all());
        }
        if let Some(overlay) = self.overlay_picture {
            out.push(overlay);
        }
        match &self.kind {
            ControlKind::ScrollBar { style, .. } => {
                for states in [style.up, style.thumb, style.down] {
                    out.extend(states.all());
                }
            }
            ControlKind::ListBox { style, .. } => out.push(style.highlight),
            ControlKind::Panel
            | ControlKind::Label
            | ControlKind::Button { .. }
            | ControlKind::ScrollText { .. } => {}
        }
        for child in &self.children {
            child.collect_picture_ids(out);
        }
    }

    fn find_rect(
        &self,
        id: UiNodeId,
        parent_origin: [f32; 2],
        is_root: bool,
        scale: f32,
    ) -> Option<Rect> {
        let rect = if is_root {
            Rect {
                x: parent_origin[0],
                y: parent_origin[1],
                width: self.local_rect.width * scale,
                height: self.local_rect.height * scale,
            }
        } else {
            self.local_rect
                .scaled(scale, parent_origin[0], parent_origin[1])
        };
        if self.id == id {
            return Some(rect);
        }
        self.children
            .iter()
            .find_map(|child| child.find_rect(id, [rect.x, rect.y], false, scale))
    }
}

/// Retained OIRAMLOOK control tree parsed from an XML plane/subtree.
#[derive(Clone)]
pub struct UiTree {
    root: UiNode,
    pressed: Option<UiTarget>,
}

impl UiTree {
    /// Parses a named element subtree (e.g. `PlaneSLContent`, `PlaneMusic`,
    /// `AskBox`) from GBK-encoded OIRAMLOOK XML bytes.
    pub fn parse_subtree(bytes: &[u8], tag: &str) -> anyhow::Result<Self> {
        let text = decode_gbk_xml(bytes, tag)?;
        let document = roxmltree::Document::parse(&text)?;
        let root_xml = document
            .descendants()
            .find(|node| node.is_element() && node.has_tag_name(tag))
            .ok_or_else(|| anyhow!("XML has no <{tag}> element"))?;
        Self::from_xml_node(root_xml)
    }

    /// Parses an already-located XML element subtree into a [`UiTree`].
    pub fn from_xml_node(root_xml: roxmltree::Node) -> anyhow::Result<Self> {
        let mut next_id = 0usize;
        let root = parse_node(root_xml, &mut next_id)?;
        Ok(Self {
            root,
            pressed: None,
        })
    }

    /// Wraps an already-parsed [`UiNode`] subtree as a standalone [`UiTree`].
    pub fn from_node(root: UiNode) -> Self {
        Self {
            root,
            pressed: None,
        }
    }

    /// Consumes this tree and returns its root [`UiNode`].
    pub fn into_root(self) -> UiNode {
        self.root
    }

    pub fn node_rect(&self, id: UiNodeId, origin: [f32; 2], scale: f32) -> Option<Rect> {
        self.root.find_rect(id, origin, true, scale)
    }

    pub fn root(&self) -> &UiNode {
        &self.root
    }

    pub fn root_mut(&mut self) -> &mut UiNode {
        &mut self.root
    }

    pub fn find(&self, path: &str) -> Option<&UiNode> {
        self.root.find(path)
    }

    pub fn find_mut(&mut self, path: &str) -> Option<&mut UiNode> {
        self.root.find_mut(path)
    }

    pub fn node(&self, id: UiNodeId) -> Option<&UiNode> {
        self.root.node(id)
    }

    pub fn node_mut(&mut self, id: UiNodeId) -> Option<&mut UiNode> {
        self.root.node_mut(id)
    }

    pub fn picture_ids(&self) -> Vec<u32> {
        let mut ids = Vec::new();
        self.root.collect_picture_ids(&mut ids);
        ids
    }

    /// Clears any in-flight pointer capture held by this tree.
    pub fn reset_pointer(&mut self) {
        self.pressed = None;
    }

    /// Renders the visible tree rooted at screen `origin` with uniform `scale`,
    /// tracking pointer capture internally and returning semantic [`UiEvent`]s
    /// triggered this frame.
    pub fn render(
        &mut self,
        canvas: &UiCanvas,
        origin: [f32; 2],
        scale: f32,
        input: PointerInput,
    ) -> Vec<UiEvent> {
        let mut pointer = Pointer {
            x: input.pos[0],
            y: input.pos[1],
            down: input.down,
            clicked: input.clicked,
            pressed: self.pressed,
            activated: None,
        };
        let mut events = Vec::new();
        render_node(
            &mut self.root,
            canvas,
            origin,
            true,
            scale,
            &mut pointer,
            |target| target,
            |target| matches!(target, UiTarget::Scroll(_, _)),
            &mut events,
        );
        self.pressed = if pointer.down { pointer.pressed } else { None };
        if let Some((_, sound)) = pointer.activated {
            canvas.play_sound(sound);
        }
        events
    }
}

fn parse_node(node: roxmltree::Node, next_id: &mut usize) -> anyhow::Result<UiNode> {
    let id = UiNodeId(*next_id);
    *next_id += 1;
    let name = node.tag_name().name().to_string();
    let rect = local_rect(&node)?;

    let kind = if node.attribute("Type") == Some("8") {
        ControlKind::ScrollBar {
            style: parse_scrollbar(&node)?,
            state: ScrollState::default(),
            max: 0.0,
            steps: [1.0, 1.0],
        }
    } else if node.attribute("InBPic").is_some()
        && node.attribute("NormalCapFontFColor").is_some()
        && node.attribute("MouseInCapFontFColor").is_some()
        && node.attribute("MouseDownSound").is_some()
    {
        ControlKind::ListBox {
            style: parse_list_box_style(&node)?,
            rows: Vec::new(),
            selected: None,
            first_row: 0,
            row_pitch: None,
        }
    } else if name.starts_with("Button")
        || node.attribute("Type") == Some("1")
        || node.attribute("MouseOnPic").is_some()
    {
        ControlKind::Button {
            selected: false,
            focused: false,
        }
    } else if name.starts_with("Plane") || name.starts_with("Panel") {
        ControlKind::Panel
    } else {
        ControlKind::Label
    };

    let has_picture = node
        .attribute("NormalPic")
        .and_then(|value| value.parse::<u32>().ok())
        .unwrap_or(0)
        > 0
        || ["MouseOnPic", "MouseDownPic", "DisablePic"]
            .iter()
            .any(|attr| {
                node.attribute(*attr)
                    .and_then(|value| value.parse::<u32>().ok())
                    .unwrap_or(0)
                    > 0
            });
    let pictures = (node.attribute("NormalPic").is_some() && has_picture)
        .then(|| panel_pictures(&node, ""))
        .transpose()?;
    let caption = node
        .attribute("CapText")
        .filter(|text| !text.is_empty())
        .map(|text| text.replace("\\n", "\n"));
    let caption_style = CaptionStyle {
        font_size: node
            .attribute("CapFontSize")
            .and_then(|value| value.parse().ok())
            .unwrap_or(16.0),
        centered: node.attribute("ALignH") == Some("1")
            || node
                .attribute("CapPos")
                .and_then(|value| value.parse::<u32>().ok())
                .is_some_and(|pos| pos % 3 == 1),
        vertical_center: false,
        colored_markup: false,
        color: node
            .attribute("NormalCapFontFColor")
            .or_else(|| node.attribute("CapFontFColor"))
            .and_then(|value| value.parse::<i32>().ok())
            .map(argb_color),
    };

    let mut children = Vec::new();
    for child in node.children().filter(|child| child.is_element()) {
        if child.attribute("Width").is_some() && child.attribute("Height").is_some() {
            children.push(parse_node(child, next_id)?);
        }
    }

    let kind = if caption.is_some()
        && children
            .iter()
            .any(|child| matches!(child.kind, ControlKind::ScrollBar { .. }))
    {
        ControlKind::ScrollText {
            scroll: 0.0,
            pending_step: 0.0,
            metrics: ScrollTextMetrics::Default,
        }
    } else {
        kind
    };

    if rect.width < 0.0 || rect.height < 0.0 {
        bail!("<{name}> has negative dimensions");
    }

    Ok(UiNode {
        id,
        name,
        local_rect: rect,
        kind,
        visible: node.attribute("Visible") != Some("0"),
        enabled: node.attribute("Enabled") != Some("0"),
        down_sound: node
            .attribute("DownSound")
            .and_then(|value| value.parse().ok())
            .unwrap_or(0),
        pictures,
        overlay_picture: None,
        texture: None,
        caption,
        caption_style,
        children,
    })
}

pub(crate) fn vertically_centered_caption_geometry(
    rect: Rect,
    font_size: f32,
    scale: f32,
    dpi: f32,
) -> (Rect, f32) {
    let size = caption_pixel_size(font_size * scale, dpi);
    let inset_pixels = ((rect.height * dpi).floor() - (size * dpi).round()).max(0.0);
    let inset = (inset_pixels * 0.5).floor() / dpi;
    (
        Rect {
            y: rect.y + inset,
            height: rect.height - inset,
            ..rect
        },
        size,
    )
}

#[allow(clippy::too_many_arguments)]
fn render_node<T: Copy + PartialEq>(
    node: &mut UiNode,
    canvas: &UiCanvas,
    parent_origin: [f32; 2],
    is_root: bool,
    scale: f32,
    pointer: &mut Pointer<T>,
    map_target: impl Fn(UiTarget) -> T + Copy,
    is_scrollbar_target: impl Fn(T) -> bool + Copy,
    events: &mut Vec<UiEvent>,
) {
    if !node.visible {
        return;
    }

    let rect = if is_root {
        Rect {
            x: parent_origin[0],
            y: parent_origin[1],
            width: node.local_rect.width * scale,
            height: node.local_rect.height * scale,
        }
    } else {
        node.local_rect
            .scaled(scale, parent_origin[0], parent_origin[1])
    };

    match &mut node.kind {
        ControlKind::Panel | ControlKind::Label => {
            if let Some(pictures) = node.pictures {
                let id = if node.enabled {
                    pictures.normal
                } else {
                    pictures.disabled
                };
                canvas.draw_sprite(id, rect);
            }
        }
        ControlKind::Button { selected, focused } => {
            let target = map_target(UiTarget::Node(node.id));
            let prev_activated = pointer.activated;
            let hovered = canvas.button(pointer, rect, target, node.enabled, node.down_sound);
            if pointer.activated != prev_activated
                && pointer
                    .activated
                    .is_some_and(|(active, _)| active == target)
            {
                events.push(UiEvent::Clicked {
                    id: node.id,
                    name: node.name.clone(),
                });
            }
            if let Some(pictures) = node.pictures {
                let id = if *selected && node.enabled {
                    pictures.down
                } else {
                    pointer.picture(pictures, node.enabled, hovered || *focused, target)
                };
                canvas.draw_sprite(id, rect);
            }
        }
        ControlKind::ScrollBar {
            style,
            state,
            max,
            steps,
        } => {
            let prev = state.scroll;
            render_scrollbar(
                canvas,
                rect,
                *style,
                scale,
                state,
                pointer,
                *max,
                *steps,
                node.down_sound,
                |scroll_target| map_target(UiTarget::Scroll(node.id, scroll_target)),
                is_scrollbar_target,
            );
            if (state.scroll - prev).abs() > f32::EPSILON {
                events.push(UiEvent::ScrollChanged {
                    id: node.id,
                    name: node.name.clone(),
                    value: state.scroll,
                });
            }
        }
        ControlKind::ListBox {
            style,
            rows,
            selected,
            first_row,
            row_pitch,
        } => {
            let visible = style.visible_rows.max(1);
            *first_row = (*first_row).min(rows.len().saturating_sub(visible));
            let row_height = row_pitch
                .map(|pitch| pitch * scale)
                .unwrap_or_else(|| rect.height / visible as f32);
            let mut list_rows = Vec::with_capacity(visible.min(rows.len()));
            for (visual_row, (index, label)) in rows
                .iter()
                .enumerate()
                .skip(*first_row)
                .take(visible)
                .enumerate()
            {
                let row_rect = Rect {
                    y: rect.y + row_height * visual_row as f32,
                    height: row_height,
                    ..rect
                };
                let hovered = node.enabled && pointer.over(row_rect);
                if hovered && pointer.clicked {
                    pointer.clicked = false;
                    if style.sound != 0 {
                        canvas.play_sound(style.sound);
                    }
                    events.push(UiEvent::ListActivated {
                        id: node.id,
                        name: node.name.clone(),
                        row: index,
                    });
                }
                list_rows.push(ListBoxRow {
                    label: label.as_str(),
                    selected: *selected == Some(index),
                    hovered,
                });
            }
            render_list_box(
                canvas,
                rect,
                *style,
                row_height,
                node.caption_style.font_size,
                scale,
                list_rows,
            );
        }
        ControlKind::ScrollText {
            scroll,
            pending_step,
            metrics,
        } => {
            if let Some(pictures) = node.pictures {
                let id = if node.enabled {
                    pictures.normal
                } else {
                    pictures.disabled
                };
                canvas.draw_sprite(id, rect);
            }
            let text = node.caption.as_deref().unwrap_or_default();
            let prequel_caption = canvas.sound_on_press;
            let raw_size = node.caption_style.font_size * scale;
            let size = if prequel_caption {
                caption_pixel_size(raw_size, canvas.dpi_scale())
            } else {
                raw_size
            };
            let (lines, max, step, page) = if prequel_caption {
                let lines = prequel_caption_lines(canvas.manager, text, rect.width, size, *metrics);
                let (page, max) = caption_scroll_range(lines.len(), rect.height, size);
                (lines, max as f32, 1.0, page as f32)
            } else {
                let lines: Vec<_> = text.split('\n').collect();
                let height = panel_text_height(canvas.manager, &lines, rect.width, size);
                (lines, (height - rect.height).max(0.0), size, rect.height)
            };
            let steps = std::mem::take(pending_step);
            *scroll = (*scroll + steps * step).clamp(0.0, max);

            for child in &mut node.children {
                if matches!(child.kind, ControlKind::ScrollBar { .. }) {
                    child.set_scroll(*scroll, max, [step, page]);
                }
            }
            for child in &mut node.children {
                render_node(
                    child,
                    canvas,
                    [rect.x, rect.y],
                    false,
                    scale,
                    pointer,
                    map_target,
                    is_scrollbar_target,
                    events,
                );
            }
            for child in &node.children {
                if let Some(value) = child.scroll_value() {
                    *scroll = value;
                    break;
                }
            }
            let color = if prequel_caption {
                node.caption_style.color
            } else {
                None
            };
            if prequel_caption {
                draw_prequel_caption(
                    canvas.manager,
                    rect,
                    lines.into_iter().skip(*scroll as usize).take(page as usize),
                    size,
                    *metrics,
                    node.caption_style.centered,
                    color,
                );
            } else {
                draw_panel_text_lines(
                    canvas.manager,
                    rect,
                    lines,
                    size,
                    node.caption_style.centered,
                    *scroll,
                    color,
                    rect.width,
                );
            }
            return;
        }
    }

    if let Some(overlay) = node.overlay_picture {
        canvas.draw_sprite(overlay, rect);
    }

    if let (Some(host), Some(texture_id)) = (canvas.host, node.texture) {
        host.image_rect(
            texture_id,
            rect.x,
            rect.y,
            rect.x + rect.width,
            rect.y + rect.height,
            0.0,
            0.0,
            1.0,
            1.0,
        );
    }

    if let Some(text) = &node.caption {
        if node.caption_style.colored_markup {
            draw_colored_prompt(canvas, rect, text, node.caption_style.font_size * scale);
        } else if node.caption_style.vertical_center {
            let (text_rect, size) = vertically_centered_caption_geometry(
                rect,
                node.caption_style.font_size,
                scale,
                canvas.dpi_scale(),
            );
            canvas.draw_text(
                text_rect,
                text,
                size,
                node.caption_style.centered,
                0.0,
                node.caption_style.color,
            );
        } else {
            canvas.draw_text(
                rect,
                text,
                node.caption_style.font_size * scale,
                node.caption_style.centered,
                0.0,
                node.caption_style.color,
            );
        }
    }

    for child in &mut node.children {
        render_node(
            child,
            canvas,
            [rect.x, rect.y],
            false,
            scale,
            pointer,
            map_target,
            is_scrollbar_target,
            events,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_PLANE_XML: &str = r#"
    <Head><Plane ID="0" Width="1280" Height="1024" Left="0" Top="0">
      <PlaneSLContent ID="0" Left="616" Top="416" Width="635" Height="356">
        <ButtonRow1 Left="0" Top="13" Width="582" Height="78" NormalPic="2529" MouseOnPic="2530">
          <LabelMapName1 Left="332" Top="12" Width="155" Height="26" CapFontSize="20" />
          <LabelNumHigh5 Left="23" Top="24" Width="38" Height="27" NormalPic="2778" Visible="0" />
        </ButtonRow1>
        <ScrollBar Left="599" Top="10" Width="30" Height="337" Type="8"
          Btn0NormalPic="2316" Btn0MouseOnPic="2317" Btn0MouseDownPic="2318" Btn0DisablePic="2319"
          Btn1NormalPic="2324" Btn1MouseOnPic="2325" Btn1MouseDownPic="2326" Btn1DisablePic="2327"
          Btn2NormalPic="2320" Btn2MouseOnPic="2321" Btn2MouseDownPic="2322" Btn2DisablePic="2323"
          SideSize="30" MidSize="30" DownSound="1210" />
      </PlaneSLContent>
    </Plane></Head>
    "#;

    #[test]
    fn parses_hierarchical_tree_and_supports_path_lookup_and_mutations() {
        let mut tree =
            UiTree::parse_subtree(SAMPLE_PLANE_XML.as_bytes(), "PlaneSLContent").unwrap();
        assert_eq!(tree.root().name, "PlaneSLContent");
        assert_eq!(tree.root().children.len(), 2);

        let row = tree.find("ButtonRow1").unwrap();
        assert_eq!(row.local_rect.y, 13.0);
        assert_eq!(row.pictures.unwrap().normal, 2528);
        assert_eq!(row.pictures.unwrap().hover, 2529);

        let auto_label = tree.find("ButtonRow1/LabelNumHigh5").unwrap();
        assert!(!auto_label.visible);
        assert_eq!(auto_label.pictures.unwrap().normal, 2777);

        let map_label = tree.find_mut("ButtonRow1/LabelMapName1").unwrap();
        assert_eq!(map_label.caption_style.font_size, 20.0);
        map_label.set_caption(Some("开封".to_string()));
        assert_eq!(
            tree.find("LabelMapName1").unwrap().caption.as_deref(),
            Some("开封")
        );

        let bar = tree.find_mut("ScrollBar").unwrap();
        assert_eq!(bar.down_sound, 1210);
        bar.set_scroll(3.0, 96.0, [1.0, 4.0]);
        assert_eq!(bar.scroll_value(), Some(3.0));
    }

    #[test]
    fn list_box_tracks_viewport_scroll_and_resets_cleanly() {
        let xml = r#"
        <Head><Plane Left="0" Top="0" Width="400" Height="300">
          <ListBoxlLeft Left="10" Top="10" Width="200" Height="200"
            InBPic="100" NormalCapFontFColor="-1" MouseInCapFontFColor="-256"
            MouseDownSound="1001" ItemShowCount="5" CapFontSize="18" />
        </Plane></Head>
        "#;
        let mut tree = UiTree::parse_subtree(xml.as_bytes(), "Plane").unwrap();
        let list = tree.find_mut("ListBoxlLeft").unwrap();
        list.set_list_items((0..6).map(|i| format!("Track {i}")).collect(), None);
        assert_eq!(list.list_first_row(), Some(0));

        list.ensure_list_row_visible(5);
        assert_eq!(list.list_first_row(), Some(1));
        list.ensure_list_row_visible(0);
        assert_eq!(list.list_first_row(), Some(0));

        list.ensure_list_row_visible(5);
        list.reset_list_scroll();
        assert_eq!(list.list_first_row(), Some(0));

        list.ensure_list_row_visible(5);
        list.set_list_items((0..3).map(|i| format!("Short {i}")).collect(), None);
        assert_eq!(list.list_first_row(), Some(0));
    }

    #[test]
    fn vertically_centered_caption_centers_line_in_framebuffer_pixels() {
        let rect = Rect {
            x: 100.0,
            y: 200.0,
            width: 155.0,
            height: 26.0,
        };
        let (centered, size) = vertically_centered_caption_geometry(rect, 20.0, 1.0, 1.0);
        assert_eq!(size, 20.0);
        assert_eq!(centered.y, 203.0);
        assert_eq!(centered.height, 23.0);
    }
}
