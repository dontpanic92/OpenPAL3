//! Retained UI node tree, pointer interaction, and `IUiTree` COM object.

use std::cell::RefCell;
use std::collections::HashMap;

use crosscom::ComRc;

use crate::comdef::{IUiHost, IUiTreeImpl};

use super::list_box::{ListBoxFrame, capacity as list_capacity};
use super::scrollbar::ScrollBarFrame;
use super::surface::{UiSurface, draw_visual, draw_visual_scaled};
use super::widgets::{
    ListBoxStyle, ScrollTextMetrics, caption_pixel_size, caption_scroll_range, draw_colored_prompt,
    draw_scroll_text, scroll_text_lines, vertically_centered_caption_geometry,
};
use super::{StateVisuals, ThumbVisual, UiRect, UiVisual};

/// Pointer snapshot passed into [`UiTree::render`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct UiPointer {
    pub x: f32,
    pub y: f32,
    pub clicked: bool,
    pub down: bool,
    pub released: bool,
    pub double_clicked: bool,
    pub wheel: f32,
}

impl UiPointer {
    pub fn new(pos: [f32; 2], down: bool, clicked: bool) -> Self {
        Self {
            x: pos[0],
            y: pos[1],
            clicked,
            down,
            released: false,
            double_clicked: false,
            wheel: 0.0,
        }
    }

    /// A pointer that cannot hit a control, even on an offset canvas.
    pub fn disabled() -> Self {
        Self {
            x: f32::NAN,
            y: f32::NAN,
            ..Self::default()
        }
    }

    pub fn over(self, rect: UiRect) -> bool {
        rect.contains(self.x, self.y)
    }

    /// Sample pointer state from an [`IUiHost`] without external state
    /// (`UiTree` derives release edges internally from `down` transitions).
    pub fn sample_host(host: &ComRc<IUiHost>) -> Self {
        Self {
            x: host.mouse_pos_x(),
            y: host.mouse_pos_y(),
            clicked: host.mouse_clicked(0),
            down: host.mouse_down(0),
            released: false,
            double_clicked: false,
            wheel: host.mouse_wheel(),
        }
    }

    /// Sample pointer state from an [`IUiHost`], updating `prev_down` to derive
    /// edge-triggered release events.
    pub fn from_host(host: &ComRc<IUiHost>, prev_down: &mut bool) -> Self {
        let down = host.mouse_down(0);
        let released = *prev_down && !down;
        *prev_down = down;
        Self {
            x: host.mouse_pos_x(),
            y: host.mouse_pos_y(),
            clicked: host.mouse_clicked(0),
            down,
            released,
            double_clicked: false,
            wheel: host.mouse_wheel(),
        }
    }
}

#[derive(Clone, Copy, Default)]
pub(super) struct WidgetInput {
    pub x: f32,
    pub y: f32,
    pub hovered: bool,
    pub pressed: bool,
    pub held: bool,
    pub released: bool,
    pub double_clicked: bool,
}

impl WidgetInput {
    pub fn over(self, rect: UiRect) -> bool {
        self.hovered && rect.contains(self.x, self.y)
    }
}

/// Caption styling for a [`UiNode`].
#[derive(Clone, Copy, Debug)]
pub struct CaptionStyle {
    pub font_size: f32,
    pub color: [f32; 4],
    pub centered: bool,
    pub vertical_center: bool,
    pub colored_markup: bool,
}

impl Default for CaptionStyle {
    fn default() -> Self {
        Self {
            font_size: 16.0,
            color: [1.0, 1.0, 1.0, 1.0],
            centered: false,
            vertical_center: false,
            colored_markup: false,
        }
    }
}

/// Interactive sub-part of a [`ControlKind::ScrollBar`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScrollBarPart {
    Thumb,
    Step(i32),
    Page(i32),
}

/// Behavioral kind of a [`UiNode`].
#[derive(Clone, Debug)]
pub enum ControlKind {
    Panel,
    Static,
    /// A wheel-only scroll region with one step per frame containing wheel input.
    ScrollArea {
        value: f32,
        max: f32,
    },
    Button {
        hover_sound: Option<u32>,
        click_sound: Option<u32>,
        selected: bool,
    },
    CheckBox {
        checked: bool,
    },
    RadioButton {
        group: u32,
        selected: bool,
    },
    ScrollBar {
        vertical: bool,
        min: f32,
        max: f32,
        value: f32,
        step: f32,
        page: f32,
        up: Option<StateVisuals>,
        down: Option<StateVisuals>,
        end_size: f32,
        thumb: ThumbVisual,
        thumb_len: f32,
        click_sound: Option<u32>,
        active_part: Option<ScrollBarPart>,
        repeat_timer: f32,
        thumb_start: (f32, f32),
        track_pad_start: f32,
        track_pad_end: f32,
        /// Optional `(offset, size)` in design pixels along the cross-axis for
        /// the track visual (drawn between the end buttons). When `None`,
        /// `node.visual` fills the full node rect.
        track_cross: Option<(f32, f32)>,
        /// Optional `(offset, size)` in design pixels along the cross-axis for
        /// the thumb. When `None`, the thumb fills the node's cross-axis width.
        thumb_cross: Option<(f32, f32)>,
    },
    ListBox {
        items: Vec<String>,
        /// Optional exclusive logical row ends, one per label, for repeated rows.
        row_ends: Vec<usize>,
        selected: Option<usize>,
        row_height: f32,
        visible_rows: Option<usize>,
        row_pitch: Option<f32>,
        scroll: usize,
        click_sound: Option<u32>,
        activate_on_click: bool,
        style: ListBoxStyle,
    },
    ScrollText {
        scroll: f32,
        pending_step: f32,
        metrics: ScrollTextMetrics,
    },
    ProgressBar {
        value: f32,
        max: f32,
        fill: UiVisual,
        horizontal: bool,
    },
}

/// Semantic events emitted by [`UiTree::render`].
#[derive(Clone, Debug, PartialEq)]
pub enum UiEvent {
    Clicked { id: u32, name: String },
    Pressed { id: u32, name: String },
    ScrollChanged { id: u32, name: String, value: f32 },
    ListSelectionChanged { id: u32, name: String, row: usize },
    ListActivated { id: u32, name: String, row: usize },
    SoundRequested { sound_id: u32 },
}

/// Single node in a retained [`UiTree`].
#[derive(Clone, Debug)]
pub struct UiNode {
    /// Stable identifier, unique within this node's tree.
    pub id: u32,
    /// Identity of the currently bound data, independent of the widget ID.
    /// Changing it invalidates a pointer gesture started with the old binding.
    binding_key: Option<u64>,
    binding_revision: u64,
    pub name: String,
    pub rect: UiRect,
    pub visible: bool,
    pub enabled: bool,
    pub focused: bool,
    pub focus_visual: UiVisual,
    /// Request custom drawing during [`UiTree::paint_frame_with`].
    pub custom_paint: bool,
    /// Omit this node's own paint while retaining its input and children.
    pub skip_self_paint: bool,
    /// Clip this node's custom callback to its screen-space bounds.
    /// Authored visuals and children keep their own clipping policy.
    pub clip_custom_paint: bool,
    pub hovered: bool,
    /// Keep a button's press capture when dragged out, but stop drawing its pressed skin.
    pub press_visual_requires_hover: bool,
    /// Allow a held pointer with no captured node to acquire this control on entry.
    pub press_on_hover_while_held: bool,
    /// Report a pointer-down edge in addition to the normal click on release.
    pub report_pointer_press: bool,
    /// Suppress hit-tested wheel input for the entire captured gesture, including release.
    pub blocks_wheel_while_captured: bool,
    pub scrollbar_policy: super::ScrollBarPolicy,
    pub visual: UiVisual,
    pub state_visuals: Option<StateVisuals>,
    pub overlay: UiVisual,
    pub texture: Option<i32>,
    pub caption: Option<String>,
    pub caption_style: CaptionStyle,
    /// Draw pre-wrapped, left-aligned caption lines at this design-pixel pitch, clipped to the node.
    pub caption_line_height: Option<f32>,
    /// Vertical caption offsets in design pixels, for normal and pressed visuals respectively.
    pub caption_y_offsets: [f32; 2],
    pub kind: ControlKind,
    pub children: Vec<UiNode>,
}

impl UiNode {
    pub fn new(id: u32, name: impl Into<String>, rect: UiRect, kind: ControlKind) -> Self {
        Self {
            id,
            binding_key: None,
            binding_revision: 0,
            name: name.into(),
            rect,
            visible: true,
            enabled: true,
            focused: false,
            focus_visual: UiVisual::None,
            custom_paint: false,
            skip_self_paint: false,
            clip_custom_paint: false,
            hovered: false,
            press_visual_requires_hover: false,
            press_on_hover_while_held: false,
            report_pointer_press: false,
            blocks_wheel_while_captured: false,
            scrollbar_policy: super::ScrollBarPolicy::default(),
            visual: UiVisual::None,
            state_visuals: None,
            overlay: UiVisual::None,
            texture: None,
            caption: None,
            caption_style: CaptionStyle::default(),
            caption_line_height: None,
            caption_y_offsets: [0.; 2],
            kind,
            children: Vec::new(),
        }
    }

    pub fn set_visible(&mut self, visible: bool) {
        self.visible = visible;
    }

    pub fn binding_key(&self) -> Option<u64> {
        self.binding_key
    }

    /// Rebinding invalidates a gesture even if the previous key is restored
    /// before the next update or refresh.
    pub fn set_binding_key(&mut self, key: Option<u64>) {
        if self.binding_key != key {
            self.binding_key = key;
            self.binding_revision = self.binding_revision.wrapping_add(1);
        }
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }

    pub fn set_focused(&mut self, focused: bool) {
        self.focused = focused;
    }

    pub fn set_selected(&mut self, selected: bool) {
        match &mut self.kind {
            ControlKind::Button { selected: sel, .. } => *sel = selected,
            ControlKind::CheckBox { checked } => *checked = selected,
            ControlKind::RadioButton { selected: sel, .. } => *sel = selected,
            _ => self.focused = selected,
        }
    }

    pub fn collect_symbol_ids(&self, out: &mut Vec<u32>) {
        if let Some(id) = self.visual.symbol() {
            out.push(id);
        }
        if let Some(states) = &self.state_visuals {
            states.push_symbols(out);
        }
        if let Some(id) = self.overlay.symbol() {
            out.push(id);
        }
        if let Some(id) = self.focus_visual.symbol() {
            out.push(id);
        }
        match &self.kind {
            ControlKind::ScrollBar {
                up, down, thumb, ..
            } => {
                if let Some(up) = up {
                    up.push_symbols(out);
                }
                if let Some(down) = down {
                    down.push_symbols(out);
                }
                match thumb {
                    ThumbVisual::Single(s) => s.push_symbols(out),
                    ThumbVisual::ThreeSlice { normal, hover, .. } => {
                        for slice in normal.iter().chain(hover.iter()) {
                            if let Some(id) = slice.symbol() {
                                out.push(id);
                            }
                        }
                    }
                }
            }
            ControlKind::ListBox { style, .. } => {
                if let Some(id) = style.selected_bg.symbol() {
                    out.push(id);
                }
                if let Some(id) = style.hover_bg.symbol() {
                    out.push(id);
                }
            }
            _ => {}
        }
        for child in &self.children {
            child.collect_symbol_ids(out);
        }
    }

    pub fn set_caption(&mut self, caption: Option<String>) {
        self.caption = caption;
    }

    pub fn set_visual(&mut self, visual: UiVisual) {
        self.visual = visual;
    }

    pub fn set_state_visuals(&mut self, visuals: Option<StateVisuals>) {
        self.state_visuals = visuals;
    }

    pub fn set_picture(&mut self, symbol_id: Option<u32>) {
        self.visual = symbol_id.map(UiVisual::Symbol).unwrap_or(UiVisual::None);
        if symbol_id.is_none() {
            self.state_visuals = None;
        }
    }

    pub fn set_overlay_picture(&mut self, symbol_id: Option<u32>) {
        self.overlay = symbol_id.map(UiVisual::Symbol).unwrap_or(UiVisual::None);
    }

    pub fn set_texture(&mut self, texture: Option<i32>) {
        self.texture = texture;
    }

    pub fn set_list_items(&mut self, items: Vec<String>, selected: Option<usize>) {
        if let ControlKind::ListBox {
            items: dst,
            row_ends,
            selected: sel,
            scroll,
            row_height,
            visible_rows,
            ..
        } = &mut self.kind
        {
            *dst = items;
            row_ends.clear();
            *sel = selected.filter(|&row| row < dst.len());
            let visible = list_capacity(self.rect.height, *row_height, *visible_rows);
            *scroll = (*scroll).min(dst.len().saturating_sub(visible));
        }
    }

    pub fn reset_list_scroll(&mut self) {
        if let ControlKind::ListBox { scroll, .. } = &mut self.kind {
            *scroll = 0;
        }
    }

    pub fn ensure_list_row_visible(&mut self, row: usize) {
        if let ControlKind::ListBox {
            items,
            row_ends,
            scroll,
            row_height,
            visible_rows,
            ..
        } = &mut self.kind
        {
            let len = super::ListBoxRows::new(items.len(), row_ends).row_count();
            if row >= len {
                return;
            }
            let visible = list_capacity(self.rect.height, *row_height, *visible_rows);
            if row < *scroll {
                *scroll = row;
            } else if row >= *scroll + visible {
                *scroll = row + 1 - visible;
            }
            *scroll = (*scroll).min(len.saturating_sub(visible));
        }
    }

    pub fn list_first_row(&self) -> Option<usize> {
        match self.kind {
            ControlKind::ListBox { scroll, .. } => Some(scroll),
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

    pub fn set_scroll(&mut self, value: f32, max: f32, step_and_page: [f32; 2]) {
        if let ControlKind::ScrollBar {
            max: m,
            value: v,
            step: s,
            page: p,
            ..
        } = &mut self.kind
        {
            *m = max.max(0.0);
            *v = value.clamp(0.0, *m);
            *s = step_and_page[0].max(0.0);
            *p = step_and_page[1].max(0.0);
        }
    }

    pub fn scroll_value(&self) -> Option<f32> {
        match self.kind {
            ControlKind::ScrollBar { value, .. } => Some(value),
            ControlKind::ScrollText { scroll, .. } => Some(scroll),
            _ => None,
        }
    }

    pub fn collect_symbols(&self, out: &mut Vec<u32>) {
        if let Some(id) = self.visual.symbol() {
            out.push(id);
        }
        if let Some(states) = &self.state_visuals {
            states.push_symbols(out);
        }
        if let Some(id) = self.overlay.symbol() {
            out.push(id);
        }
        match &self.kind {
            ControlKind::ScrollBar {
                up, down, thumb, ..
            } => {
                if let Some(states) = up {
                    states.push_symbols(out);
                }
                if let Some(states) = down {
                    states.push_symbols(out);
                }
                thumb.push_symbols(out);
            }
            ControlKind::ListBox { style, .. } => {
                if let Some(id) = style.selected_bg.symbol() {
                    out.push(id);
                }
                if let Some(id) = style.hover_bg.symbol() {
                    out.push(id);
                }
            }
            ControlKind::ProgressBar { fill, .. } => {
                if let Some(id) = fill.symbol() {
                    out.push(id);
                }
            }
            _ => {}
        }
        for child in &self.children {
            child.collect_symbols(out);
        }
    }

    pub fn node(&self, id: u32) -> Option<&UiNode> {
        self.find_id_ref(id)
    }

    pub fn node_mut(&mut self, id: u32) -> Option<&mut UiNode> {
        self.find_id_mut(id)
    }

    /// Look up a descendant by exact name or `/`-separated path relative to `self`.
    pub fn find(&self, path: &str) -> Option<&UiNode> {
        if path.is_empty() || path == self.name {
            return Some(self);
        }
        let mut parts = path.split('/').filter(|s| !s.is_empty());
        let first = parts.next()?;
        let rest: Vec<&str> = parts.collect();
        if rest.is_empty() {
            return self.find_by_name(first);
        }
        if self.name == first {
            return self.walk_children(&rest);
        }
        self.children.iter().find_map(|c| {
            if c.name == first {
                c.walk_children(&rest)
            } else {
                c.find(path)
            }
        })
    }

    pub fn find_mut(&mut self, path: &str) -> Option<&mut UiNode> {
        if path.is_empty() || path == self.name {
            return Some(self);
        }
        let mut parts = path.split('/').filter(|s| !s.is_empty());
        let first = parts.next()?;
        let rest: Vec<&str> = parts.collect();
        if rest.is_empty() {
            return self.find_by_name_mut(first);
        }
        if self.name == first {
            return self.walk_children_mut(&rest);
        }
        self.children.iter_mut().find_map(|c| {
            if c.name == first {
                c.walk_children_mut(&rest)
            } else {
                c.find_mut(path)
            }
        })
    }

    fn walk_children(&self, segments: &[&str]) -> Option<&UiNode> {
        let (first, rest) = segments.split_first()?;
        for child in &self.children {
            if child.name == *first {
                if rest.is_empty() {
                    return Some(child);
                }
                if let Some(found) = child.walk_children(rest) {
                    return Some(found);
                }
            }
        }
        None
    }

    fn walk_children_mut(&mut self, segments: &[&str]) -> Option<&mut UiNode> {
        let (first, rest) = segments.split_first()?;
        for child in &mut self.children {
            if child.name == *first {
                if rest.is_empty() {
                    return Some(child);
                }
                if let Some(found) = child.walk_children_mut(rest) {
                    return Some(found);
                }
            }
        }
        None
    }

    fn find_id_ref(&self, id: u32) -> Option<&UiNode> {
        if self.id == id {
            return Some(self);
        }
        for child in &self.children {
            if let Some(found) = child.find_id_ref(id) {
                return Some(found);
            }
        }
        None
    }

    fn find_id_mut(&mut self, id: u32) -> Option<&mut UiNode> {
        if self.id == id {
            return Some(self);
        }
        for child in &mut self.children {
            if let Some(found) = child.find_id_mut(id) {
                return Some(found);
            }
        }
        None
    }

    fn find_by_name(&self, name: &str) -> Option<&UiNode> {
        if self.name == name {
            return Some(self);
        }
        for child in &self.children {
            if let Some(found) = child.find_by_name(name) {
                return Some(found);
            }
        }
        None
    }

    fn find_by_name_mut(&mut self, name: &str) -> Option<&mut UiNode> {
        if self.name == name {
            return Some(self);
        }
        for child in &mut self.children {
            if let Some(found) = child.find_by_name_mut(name) {
                return Some(found);
            }
        }
        None
    }

    fn screen_rect(
        &self,
        target_id: u32,
        origin: [f32; 2],
        use_local_offset: bool,
        scale: [f32; 2],
    ) -> Option<UiRect> {
        let rect = if use_local_offset {
            self.rect.scaled_xy(origin, scale)
        } else {
            UiRect::new(
                origin[0],
                origin[1],
                self.rect.width * scale[0],
                self.rect.height * scale[1],
            )
        };
        if self.id == target_id {
            return Some(rect);
        }
        for child in &self.children {
            if let Some(found) = child.screen_rect(target_id, [rect.x, rect.y], true, scale) {
                return Some(found);
            }
        }
        None
    }
}

/// Retained UI control tree.
#[derive(Clone, Debug, Default)]
pub struct UiTree {
    roots: Vec<UiNode>,
    /// When `false` (default for [`UiTree::from_node`]), each root is placed
    /// directly at `origin` ignoring `root.rect.{x,y}` while preserving
    /// `root.rect.{x,y}` as design-time metadata. When `true` (default for
    /// [`UiTree::from_roots`]), roots are offset by `root.rect.{x,y} * scale`.
    pub root_uses_local_offset: bool,
    /// Hit the first matching root instead of the last, without changing draw order.
    pub root_hit_first: bool,
    capture: Option<PointerCapture>,
    suppress_held_entry: bool,
    last_hovered_id: Option<u32>,
    prev_down: bool,
}

#[derive(Clone, Copy, Debug)]
struct PointerCapture {
    id: u32,
    binding_key: Option<u64>,
    binding_revision: u64,
}

#[derive(Clone, Copy)]
struct PointerHit {
    interactive: Option<u32>,
    scrollable: Option<u32>,
}

/// Transient layout and interaction visuals prepared by [`UiTree::update_frame`].
pub struct UiTreeFrame {
    origin: [f32; 2],
    scale: [f32; 2],
    hovered: Option<u32>,
    pressed: Option<u32>,
    visual_hover: Option<(u32, bool)>,
    visual_selection: Option<u32>,
    widgets: HashMap<u32, WidgetFrame>,
}

/// Resolved visual state for a control, without inspection metadata.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UiControlState {
    pub id: u32,
    pub visible: bool,
    pub enabled: bool,
    pub hovered: bool,
    /// The pointer is captured by this control, even if it is no longer hovered.
    pub pressed: bool,
    pub focused: bool,
    pub selected: bool,
}

/// The node's declared role in this presentation, independent of whether
/// its current visibility or enabled state allows it to participate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiParticipation {
    PaintOnly,
    InputOnly,
    PaintAndInput,
    Structural,
}

impl UiParticipation {
    fn new(paint: bool, input: bool) -> Self {
        match (paint, input) {
            (true, true) => Self::PaintAndInput,
            (true, false) => Self::PaintOnly,
            (false, true) => Self::InputOnly,
            (false, false) => Self::Structural,
        }
    }
}

/// Read-only node state in one prepared frame, in traversal order.
#[derive(Clone, Debug)]
pub struct UiNodeInspection {
    pub id: u32,
    pub parent: Option<u32>,
    /// Source tree index within the inspection assembled by the caller.
    pub tree_index: usize,
    pub name: String,
    pub bounds: UiRect,
    /// Effective bounds for pointer hits or wheel routing in this tree.
    pub hit_bounds: Option<UiRect>,
    /// Clip configured for custom paint only, not for the whole subtree.
    pub custom_paint_clip: Option<UiRect>,
    pub participation: UiParticipation,
    pub binding_key: Option<u64>,
    pub visible: bool,
    pub enabled: bool,
    pub hovered: bool,
    pub captured: bool,
    pub focused: bool,
    pub interactive: bool,
    pub custom_paint: bool,
    pub selected: bool,
    /// Position among visible paint participants, not a renderer draw-call index.
    pub paint_order: Option<usize>,
}

impl UiTreeFrame {
    /// Record a custom-painted hover independently of input eligibility.
    pub fn with_visual_hover(mut self, id: u32, hovered: bool) -> Self {
        self.visual_hover = Some((id, hovered));
        self
    }

    /// Record a custom selection indicator without making its node interactive.
    pub fn with_visual_selection(mut self, selected: Option<u32>) -> Self {
        self.visual_selection = selected;
        self
    }

    /// Resolve a root's state without allocating. Use a root from the same
    /// tree and layout that prepared this frame, as with `UiTree::paint_frame`.
    pub fn root_control_state(&self, root: &UiNode) -> UiControlState {
        self.visual_control_state(root, root.visible, root.enabled)
    }

    fn visual_hovered(&self, id: u32, hovered: bool) -> bool {
        self.visual_hover
            .filter(|&(target, _)| target == id)
            .map_or(hovered, |(_, hovered)| hovered)
    }

    fn visual_control_state(&self, node: &UiNode, visible: bool, enabled: bool) -> UiControlState {
        let mut state = self.control_state(node, visible, enabled);
        state.hovered = visible && self.visual_hovered(node.id, state.hovered);
        state.selected |= visible && self.visual_selection == Some(node.id);
        state
    }

    fn control_state(&self, node: &UiNode, visible: bool, enabled: bool) -> UiControlState {
        UiControlState {
            id: node.id,
            visible,
            enabled,
            hovered: visible && enabled && self.hovered == Some(node.id),
            pressed: visible && enabled && self.pressed == Some(node.id),
            focused: visible && enabled && node.focused,
            selected: matches!(
                node.kind,
                ControlKind::Button { selected: true, .. }
                    | ControlKind::RadioButton { selected: true, .. }
            ),
        }
    }

    /// Data indices and screen-space bounds prepared for a retained list box.
    /// Use these for row overlays so painting and hit-testing agree after scrolling.
    pub fn list_box_rows(&self, id: u32) -> impl Iterator<Item = (usize, UiRect)> + '_ {
        self.list_box(id).into_iter().flat_map(ListBoxFrame::rows)
    }

    /// Pointer routed to a list's custom row content. `down` means the list
    /// owns capture; coordinates are valid only when the pointer is over it.
    pub fn list_box_pointer(&self, id: u32) -> UiPointer {
        self.list_box(id)
            .map_or_else(UiPointer::disabled, |list| list.pointer)
    }

    fn list_box(&self, id: u32) -> Option<&ListBoxFrame> {
        match self.widgets.get(&id)? {
            WidgetFrame::ListBox(list) => Some(list),
            _ => None,
        }
    }
}

/// Geometry and visual state for a custom paint node. `bounds` is the
/// node's screen-space viewport; painters can clip their content to it.
#[derive(Clone, Copy, Debug)]
pub struct UiPaintContext {
    pub id: u32,
    pub bounds: UiRect,
    /// Bounds in the tree's coordinate space, before the frame origin and scale.
    pub logical_bounds: UiRect,
    pub logical_size: [f32; 2],
    pub scale: [f32; 2],
    pub enabled: bool,
    pub hovered: bool,
    pub pressed: bool,
    pub focused: bool,
}

impl UiPaintContext {
    pub fn local_bounds(&self) -> UiRect {
        UiRect::new(0.0, 0.0, self.logical_size[0], self.logical_size[1])
    }

    pub fn painter<'a>(&self, surface: &'a dyn UiSurface) -> super::UiPaintScope<'a> {
        super::UiPaintScope::new(surface, *self)
    }
}

/// Legacy painter for widgets that still submit screen-space primitives.
pub type UiPainter<'a> = dyn Fn(&dyn UiSurface, UiPaintContext) + 'a;

/// Custom painter bound to the node's drawing surface and local coordinates.
pub type UiScopedPainter<'a> = dyn Fn(&super::UiPaintScope<'_>, UiPaintContext) + 'a;

enum WidgetFrame {
    ScrollBar(ScrollBarFrame),
    ListBox(ListBoxFrame),
    ScrollText(ScrollTextFrame),
}

impl UiTree {
    pub fn from_roots(roots: Vec<UiNode>) -> Self {
        Self {
            roots,
            root_uses_local_offset: true,
            ..Self::default()
        }
    }

    pub fn from_node(root: UiNode) -> Self {
        Self {
            roots: vec![root],
            ..Self::default()
        }
    }

    pub fn root(&self) -> &UiNode {
        &self.roots[0]
    }

    pub fn root_mut(&mut self) -> &mut UiNode {
        &mut self.roots[0]
    }

    pub fn into_root(mut self) -> UiNode {
        self.roots.remove(0)
    }

    pub fn roots(&self) -> &[UiNode] {
        &self.roots
    }

    pub fn roots_mut(&mut self) -> &mut [UiNode] {
        &mut self.roots
    }

    /// Appends a top-level node to the tree.
    pub fn push_root(&mut self, node: UiNode) {
        self.roots.push(node);
    }

    pub fn node(&self, id: u32) -> Option<&UiNode> {
        self.roots.iter().find_map(|r| r.find_id_ref(id))
    }

    pub fn node_mut(&mut self, id: u32) -> Option<&mut UiNode> {
        self.roots.iter_mut().find_map(|r| r.find_id_mut(id))
    }

    pub fn find(&self, path: &str) -> Option<&UiNode> {
        self.roots.iter().find_map(|r| r.find(path))
    }

    pub fn find_mut(&mut self, path: &str) -> Option<&mut UiNode> {
        self.roots.iter_mut().find_map(|r| r.find_mut(path))
    }

    pub fn node_by_name(&self, name: &str) -> Option<&UiNode> {
        self.roots.iter().find_map(|r| r.find_by_name(name))
    }

    pub fn node_by_name_mut(&mut self, name: &str) -> Option<&mut UiNode> {
        self.roots.iter_mut().find_map(|r| r.find_by_name_mut(name))
    }

    /// Resolve a node by exact name or `/`-separated path suffix, returning its ID.
    pub fn find_id(&self, path: &str) -> Option<u32> {
        self.find(path).map(|n| n.id)
    }

    pub fn screen_rect(&self, id: u32, origin: [f32; 2], scale: f32) -> Option<UiRect> {
        self.screen_rect_scaled(id, origin, [scale, scale])
    }

    pub fn screen_rect_scaled(&self, id: u32, origin: [f32; 2], scale: [f32; 2]) -> Option<UiRect> {
        let use_offset = self.root_uses_local_offset;
        self.roots
            .iter()
            .find_map(|r| r.screen_rect(id, origin, use_offset, scale))
    }

    pub fn node_rect(&self, id: u32, origin: [f32; 2], scale: f32) -> Option<UiRect> {
        self.screen_rect(id, origin, scale)
    }

    pub fn set_visible(&mut self, id: u32, visible: bool) {
        if let Some(node) = self.node_mut(id) {
            node.visible = visible;
        }
        if !visible {
            self.invalidate_inactive_capture();
        }
    }

    pub fn set_enabled(&mut self, id: u32, enabled: bool) {
        if let Some(node) = self.node_mut(id) {
            node.enabled = enabled;
        }
        if !enabled {
            self.invalidate_inactive_capture();
        }
    }

    pub fn set_focused(&mut self, id: u32, focused: bool) {
        if let Some(node) = self.node_mut(id) {
            node.focused = focused;
        }
    }

    pub fn set_selected(&mut self, id: u32, selected: bool) {
        if let Some(node) = self.node_mut(id) {
            node.set_selected(selected);
        }
    }

    pub fn collect_symbol_ids(&self) -> Vec<u32> {
        let mut ids = Vec::new();
        for root in &self.roots {
            root.collect_symbol_ids(&mut ids);
        }
        ids
    }

    pub fn set_caption(&mut self, id: u32, caption: Option<String>) {
        if let Some(node) = self.node_mut(id) {
            node.caption = caption;
        }
    }

    pub fn set_visual(&mut self, id: u32, visual: UiVisual) {
        if let Some(node) = self.node_mut(id) {
            node.visual = visual;
        }
    }

    pub fn set_state_visuals(&mut self, id: u32, visuals: Option<StateVisuals>) {
        if let Some(node) = self.node_mut(id) {
            node.state_visuals = visuals;
        }
    }

    pub fn set_overlay(&mut self, id: u32, visual: UiVisual) {
        if let Some(node) = self.node_mut(id) {
            node.overlay = visual;
        }
    }

    pub fn set_picture(&mut self, id: u32, symbol_id: Option<u32>) {
        self.set_visual(
            id,
            symbol_id.map(UiVisual::Symbol).unwrap_or(UiVisual::None),
        );
    }

    pub fn set_overlay_picture(&mut self, id: u32, symbol_id: Option<u32>) {
        self.set_overlay(
            id,
            symbol_id.map(UiVisual::Symbol).unwrap_or(UiVisual::None),
        );
    }

    pub fn set_texture(&mut self, id: u32, texture: Option<i32>) {
        if let Some(node) = self.node_mut(id) {
            node.texture = texture;
        }
    }

    pub fn set_list_items(&mut self, id: u32, items: Vec<String>) {
        if let Some(node) = self.node_mut(id) {
            if let ControlKind::ListBox {
                items: dst,
                row_ends,
                selected,
                scroll,
                ..
            } = &mut node.kind
            {
                *dst = items;
                row_ends.clear();
                if let Some(sel) = *selected {
                    if sel >= dst.len() {
                        *selected = None;
                    }
                }
                *scroll = (*scroll).min(dst.len().saturating_sub(1));
            }
        }
    }

    pub fn set_list_selected(&mut self, id: u32, row: Option<usize>) {
        if let Some(node) = self.node_mut(id) {
            if let ControlKind::ListBox { selected, .. } = &mut node.kind {
                *selected = row;
            }
        }
    }

    pub fn set_scroll(&mut self, id: u32, value: f32, max: f32, step_and_page: [f32; 2]) {
        if let Some(node) = self.node_mut(id) {
            node.set_scroll(value, max, step_and_page);
        }
    }

    pub fn step_scroll(&mut self, id: u32, delta_steps: f32) {
        if let Some(node) = self.node_mut(id) {
            match &mut node.kind {
                ControlKind::ScrollBar {
                    value, max, step, ..
                } => {
                    *value = (*value + delta_steps * (*step).max(1.0)).clamp(0.0, *max);
                }
                ControlKind::ScrollText { pending_step, .. } => {
                    *pending_step += delta_steps;
                }
                _ => {}
            }
        }
    }

    pub fn scroll_value(&self, id: u32) -> Option<f32> {
        self.node(id).and_then(|n| n.scroll_value())
    }

    pub fn set_progress(&mut self, id: u32, value: f32, max: f32) {
        if let Some(node) = self.node_mut(id) {
            if let ControlKind::ProgressBar {
                value: v, max: m, ..
            } = &mut node.kind
            {
                *m = max.max(0.0);
                *v = value.clamp(0.0, *m);
            }
        }
    }

    pub fn progress(&self, id: u32) -> Option<(f32, f32)> {
        self.node(id).and_then(|n| match n.kind {
            ControlKind::ProgressBar { value, max, .. } => Some((value, max)),
            _ => None,
        })
    }

    /// Collect all opaque [`UiVisual::Symbol`] IDs referenced anywhere in the tree.
    pub fn symbol_ids(&self) -> Vec<u32> {
        let mut out = Vec::new();
        for root in &self.roots {
            root.collect_symbols(&mut out);
        }
        out.sort_unstable();
        out.dedup();
        out
    }

    pub fn reset_pointer(&mut self) {
        self.cancel_capture();
        self.suppress_held_entry |= self.prev_down;
        self.last_hovered_id = None;
        self.prev_down = false;
    }

    fn cancel_capture(&mut self) {
        if let Some(capture) = self.capture.take()
            && let Some(node) = self.node_mut(capture.id)
            && let ControlKind::ScrollBar { active_part, .. } = &mut node.kind
        {
            *active_part = None;
        }
    }

    fn invalidate_inactive_capture(&mut self) {
        if self.capture.is_some_and(|capture| {
            !self.roots.iter().any(|root| {
                active_node(root, capture.id).is_some_and(|node| {
                    is_interactive_kind(&node.kind)
                        && node.binding_key == capture.binding_key
                        && node.binding_revision == capture.binding_revision
                })
            })
        }) {
            self.invalidate_capture();
        }
    }

    fn invalidate_capture(&mut self) {
        self.cancel_capture();
        self.suppress_held_entry = true;
    }

    /// Update interaction state, render the tree onto `surface`, and return all
    /// semantic [`UiEvent`]s produced this frame.
    pub fn render(
        &mut self,
        surface: &dyn UiSurface,
        origin: [f32; 2],
        scale: f32,
        pointer: UiPointer,
    ) -> Vec<UiEvent> {
        self.render_scaled(surface, origin, [scale, scale], pointer)
    }

    /// Update interaction state, render the tree onto `surface` using
    /// independent `[sx, sy]` scale factors, and return all semantic
    /// [`UiEvent`]s produced this frame.
    pub fn render_scaled(
        &mut self,
        surface: &dyn UiSurface,
        origin: [f32; 2],
        scale: [f32; 2],
        pointer: UiPointer,
    ) -> Vec<UiEvent> {
        self.render_frame(surface, origin, scale, pointer, None)
    }

    /// Render a tree with an optional logical button activation. The caller
    /// owns focus order and input arbitration; activation uses the click path.
    pub fn render_with_button_activation(
        &mut self,
        surface: &dyn UiSurface,
        origin: [f32; 2],
        scale: f32,
        pointer: UiPointer,
        activate: Option<u32>,
    ) -> Vec<UiEvent> {
        self.render_frame(surface, origin, [scale, scale], pointer, activate)
    }

    /// Paint an artwork tree using pointer IDs mapped from a resolved input frame.
    /// This does not perform input processing or prepare stateful widgets.
    pub fn paint_artwork(
        &self,
        surface: &dyn UiSurface,
        origin: [f32; 2],
        scale: f32,
        hovered: Option<u32>,
        pressed: Option<u32>,
    ) {
        self.paint_frame(
            surface,
            &self.artwork_frame(origin, scale, hovered, pressed),
        );
    }

    /// Prepare mapped artwork state for paint, custom paint, or inspection.
    /// Does not perform input processing or prepare stateful widgets.
    pub fn artwork_frame(
        &self,
        origin: [f32; 2],
        scale: f32,
        hovered: Option<u32>,
        pressed: Option<u32>,
    ) -> UiTreeFrame {
        UiTreeFrame {
            origin,
            scale: [scale; 2],
            hovered,
            pressed,
            visual_hover: None,
            visual_selection: None,
            widgets: HashMap::new(),
        }
    }

    /// Hovered interactive control at a screen position, using render order.
    pub fn pointer_target(&self, origin: [f32; 2], scale: f32, x: f32, y: f32) -> Option<u32> {
        self.hit_test_pointer(origin, [scale, scale], x, y)
            .and_then(|hit| hit.interactive)
    }

    pub fn can_activate_button(&self, id: u32) -> bool {
        self.roots.iter().any(|root| active_button(root, id))
    }

    fn render_frame(
        &mut self,
        surface: &dyn UiSurface,
        origin: [f32; 2],
        scale: [f32; 2],
        pointer: UiPointer,
        activate: Option<u32>,
    ) -> Vec<UiEvent> {
        let (frame, events) = self.update_frame(surface, origin, scale, pointer, activate);
        for event in &events {
            if let UiEvent::SoundRequested { sound_id } = event {
                surface.play_sound(*sound_id);
            }
        }
        self.paint_frame(surface, &frame);
        events
    }

    /// Advance the tree once, using `surface` for text metrics and frame timing.
    /// No drawing or sound playback occurs here. The caller handles returned
    /// events, including any [`UiEvent::SoundRequested`], exactly once.
    /// `activate` optionally routes a logical activation through the button click path.
    pub fn update_frame(
        &mut self,
        surface: &dyn UiSurface,
        origin: [f32; 2],
        scale: [f32; 2],
        pointer: UiPointer,
        activate: Option<u32>,
    ) -> (UiTreeFrame, Vec<UiEvent>) {
        let mut events = Vec::new();

        let hit = self.hit_test_pointer(origin, scale, pointer.x, pointer.y);
        let target = hit.and_then(|hit| hit.interactive);
        if self.capture.is_some() && (!pointer.x.is_finite() || !pointer.y.is_finite()) {
            self.invalidate_capture();
        }
        self.invalidate_inactive_capture();
        let released = pointer.released || (self.prev_down && !pointer.down);
        if pointer.clicked || !pointer.down {
            self.suppress_held_entry = false;
        }
        let hovered_id = target.filter(|id| self.capture.is_none_or(|capture| capture.id == *id));

        if hovered_id != self.last_hovered_id {
            if let Some(id) = hovered_id {
                if let Some(node) = self.node(id) {
                    if let ControlKind::Button {
                        hover_sound: Some(sound_id),
                        ..
                    } = node.kind
                    {
                        events.push(UiEvent::SoundRequested { sound_id });
                    }
                }
            }
            self.last_hovered_id = hovered_id;
        }

        let mut pressed = None;
        if self.capture.is_none()
            && let Some(node) = target.and_then(|id| self.node(id))
            && (pointer.clicked
                || (pointer.down && !self.suppress_held_entry && node.press_on_hover_while_held))
        {
            pressed = Some(node.id);
            if pointer.clicked && node.report_pointer_press {
                events.push(UiEvent::Pressed {
                    id: node.id,
                    name: node.name.clone(),
                });
            }
            self.capture = Some(PointerCapture {
                id: node.id,
                binding_key: node.binding_key,
                binding_revision: node.binding_revision,
            });
        }

        let wheel_blocked = self
            .capture
            .and_then(|capture| self.node(capture.id))
            .is_some_and(|node| node.blocks_wheel_while_captured);
        self.prev_down = pointer.down;

        let released_id = if released {
            self.capture.take().map(|capture| capture.id)
        } else if !pointer.down {
            self.cancel_capture();
            None
        } else {
            None
        };
        let clicked_id = released_id.filter(|&id| Some(id) == hovered_id);

        // Scroll wheel routes to the topmost ScrollText / ScrollBar / ListBox under pointer.
        if !wheel_blocked && pointer.wheel.abs() > f32::EPSILON {
            if let Some(scroll_target) = hit.and_then(|hit| hit.scrollable) {
                let delta = -pointer.wheel;
                if let Some(node) = self.node_mut(scroll_target) {
                    match &mut node.kind {
                        ControlKind::ScrollArea { value, max } => {
                            let next = (*value + delta.signum()).clamp(0.0, *max);
                            if next != *value {
                                *value = next;
                                events.push(UiEvent::ScrollChanged {
                                    id: node.id,
                                    name: node.name.clone(),
                                    value: next,
                                });
                            }
                        }
                        ControlKind::ScrollBar {
                            vertical,
                            min,
                            max,
                            value,
                            step,
                            ..
                        } => {
                            let dir = if *vertical { delta } else { pointer.wheel };
                            let next = (*value + dir * (*step).max(1.0)).clamp(*min, *max);
                            if (next - *value).abs() > f32::EPSILON {
                                *value = next;
                                events.push(UiEvent::ScrollChanged {
                                    id: node.id,
                                    name: node.name.clone(),
                                    value: *value,
                                });
                            }
                        }
                        ControlKind::ScrollText { pending_step, .. } => {
                            *pending_step += delta;
                        }
                        ControlKind::ListBox {
                            items,
                            row_ends,
                            scroll,
                            row_height,
                            visible_rows,
                            ..
                        } => {
                            let visible_rows =
                                list_capacity(node.rect.height, *row_height, *visible_rows);
                            let len = super::ListBoxRows::new(items.len(), row_ends).row_count();
                            let max_scroll = super::bound_list::max_first(len, visible_rows);
                            *scroll = scroll
                                .saturating_add_signed(delta.signum() as isize)
                                .min(max_scroll);
                        }
                        _ => {}
                    }
                }
            }
        }

        let clicked_id = clicked_id.or_else(|| activate.filter(|&id| self.can_activate_button(id)));

        let mut frame = UiTreeFrame {
            origin,
            scale,
            hovered: hovered_id,
            pressed: self.capture.map(|capture| capture.id),
            visual_hover: None,
            visual_selection: None,
            widgets: HashMap::new(),
        };
        let mut update = FrameUpdate {
            surface,
            dt: surface.delta_time(),
            pointer,
            pressed,
            released: released_id,
            clicked: clicked_id,
            events: &mut events,
            frame: &mut frame,
        };
        let use_local_offset = self.root_uses_local_offset;
        for root in &mut self.roots {
            update.node(root, origin, use_local_offset, true);
        }

        // Synchronize radio-button groups if a radio button was clicked.
        if let Some(cid) = clicked_id {
            let group = self.node(cid).and_then(|n| match n.kind {
                ControlKind::RadioButton { group, .. } => Some(group),
                _ => None,
            });
            if let Some(group_id) = group {
                select_radio_in_group(&mut self.roots, group_id, cid);
            }
        }

        (frame, events)
    }

    /// Resolve the current layout after rebinding a frame's presentation.
    /// Use the same screen-space pointer sample sent to `update_frame`.
    /// Invalidates capture if its control or binding is no longer active.
    /// Otherwise leaves interaction untouched: no input edges, events, or timers.
    pub fn refresh_frame(
        &mut self,
        surface: &dyn UiSurface,
        previous: &UiTreeFrame,
        pointer: [f32; 2],
    ) -> UiTreeFrame {
        let [x, y] = pointer;
        let (origin, scale) = (previous.origin, previous.scale);
        self.invalidate_inactive_capture();
        let pressed = self.capture.map(|capture| capture.id);
        let hovered = self
            .hit_test_pointer(origin, scale, x, y)
            .and_then(|hit| hit.interactive)
            .filter(|&id| pressed.is_none_or(|pressed| id == pressed));
        let mut frame = UiTreeFrame {
            origin,
            scale,
            hovered,
            pressed,
            visual_hover: None,
            visual_selection: None,
            widgets: HashMap::new(),
        };
        for root in &self.roots {
            resolve_node(
                root,
                surface,
                origin,
                self.root_uses_local_offset,
                true,
                pointer,
                &mut frame,
            );
        }
        frame
    }

    /// Draw a frame without changing interaction state or playing sounds.
    /// Use the same tree and layout as in `update_frame`; prepare a new frame
    /// after changing the node structure, geometry, visibility, or scrollable content.
    pub fn paint_frame(&self, surface: &dyn UiSurface, frame: &UiTreeFrame) {
        self.paint_prepared(surface, frame, None);
    }

    /// Inspect a frame without updating input or painting. Like `paint_frame`,
    /// this requires the tree and layout used to prepare the frame.
    pub fn inspect_frame(&self, frame: &UiTreeFrame) -> Vec<UiNodeInspection> {
        let mut nodes = Vec::new();
        self.append_inspection(frame, &mut nodes);
        nodes
    }

    /// Inspect input state for a tree that was not traversed for painting.
    pub fn inspect_input_frame(&self, frame: &UiTreeFrame) -> Vec<UiNodeInspection> {
        let mut nodes = self.inspect_frame(frame);
        for node in &mut nodes {
            node.paint_order = None;
            node.custom_paint_clip = None;
            node.participation = match node.participation {
                UiParticipation::InputOnly | UiParticipation::PaintAndInput => {
                    UiParticipation::InputOnly
                }
                _ => UiParticipation::Structural,
            };
        }
        nodes
    }

    /// Append another painted tree to a layer's inspection. Call in paint
    /// order; node and parent IDs remain scoped to their source tree.
    pub fn append_inspection(&self, frame: &UiTreeFrame, nodes: &mut Vec<UiNodeInspection>) {
        let mut paint_order = nodes
            .iter()
            .rev()
            .find_map(|node| node.paint_order)
            .map_or(0, |n| n + 1);
        let tree_index = nodes.last().map_or(0, |node| node.tree_index + 1);
        for root in &self.roots {
            inspect_node(
                root,
                frame,
                frame.origin,
                self.root_uses_local_offset,
                None,
                tree_index,
                &mut paint_order,
                nodes,
            );
        }
    }

    /// Legacy entry point for custom painters that require a raw surface.
    /// Prefer [`Self::paint_frame_scoped`] for node-local painting.
    pub fn paint_frame_with(
        &self,
        surface: &dyn UiSurface,
        frame: &UiTreeFrame,
        painter: &UiPainter<'_>,
    ) {
        self.paint_prepared(surface, frame, Some(painter));
    }

    /// Paint marked custom nodes after their own visuals and before their
    /// children, using only the scope constructed for the node.
    pub fn paint_frame_scoped(
        &self,
        surface: &dyn UiSurface,
        frame: &UiTreeFrame,
        painter: &UiScopedPainter<'_>,
    ) {
        self.paint_frame_with(surface, frame, &|surface, ctx| {
            painter(&ctx.painter(surface), ctx);
        });
    }

    /// Present a prepared tree and optionally append the same tree's inspection.
    /// With no inspection sink this performs only the ordinary paint pass.
    pub fn present_frame(
        &self,
        surface: &dyn UiSurface,
        frame: &UiTreeFrame,
        painter: Option<&UiPainter<'_>>,
        inspection: Option<&mut Vec<UiNodeInspection>>,
    ) {
        self.paint_prepared(surface, frame, painter);
        if let Some(nodes) = inspection {
            self.append_inspection(frame, nodes);
        }
    }

    /// Paint one root of a prepared tree when a host interleaves its layers
    /// with other content. Input and geometry still come from the full frame.
    pub fn paint_root_frame_with(
        &self,
        id: u32,
        surface: &dyn UiSurface,
        frame: &UiTreeFrame,
        painter: &UiPainter<'_>,
    ) {
        if let Some(root) = self.roots.iter().find(|node| node.id == id) {
            paint_node(
                root,
                surface,
                frame.origin,
                [0.; 2],
                self.root_uses_local_offset,
                true,
                frame,
                Some(painter),
            );
        }
    }

    fn paint_prepared(
        &self,
        surface: &dyn UiSurface,
        frame: &UiTreeFrame,
        painter: Option<&UiPainter<'_>>,
    ) {
        for root in &self.roots {
            paint_node(
                root,
                surface,
                frame.origin,
                [0.; 2],
                self.root_uses_local_offset,
                true,
                frame,
                painter,
            );
        }
    }

    fn hit_test_pointer(
        &self,
        origin: [f32; 2],
        scale: [f32; 2],
        x: f32,
        y: f32,
    ) -> Option<PointerHit> {
        let use_offset = self.root_uses_local_offset;
        let hit = |root| hit_test_node(root, origin, use_offset, scale, [x, y]);
        if self.root_hit_first {
            self.roots.iter().find_map(hit)
        } else {
            self.roots.iter().rev().find_map(hit)
        }
    }
}

fn is_interactive_kind(kind: &ControlKind) -> bool {
    matches!(
        kind,
        ControlKind::Button { .. }
            | ControlKind::CheckBox { .. }
            | ControlKind::RadioButton { .. }
            | ControlKind::ScrollBar { .. }
            | ControlKind::ListBox { .. }
    )
}

fn is_scrollable_kind(kind: &ControlKind) -> bool {
    matches!(
        kind,
        ControlKind::ScrollArea { .. }
            | ControlKind::ScrollBar { .. }
            | ControlKind::ScrollText { .. }
            | ControlKind::ListBox { .. }
    )
}

fn hit_test_node(
    node: &UiNode,
    origin: [f32; 2],
    use_local_offset: bool,
    scale: [f32; 2],
    [x, y]: [f32; 2],
) -> Option<PointerHit> {
    if !node.visible || !node.enabled {
        return None;
    }
    let rect = frame_rect(node, origin, use_local_offset, scale);
    let inside = rect.contains(x, y);
    let scrollable = (inside && is_scrollable_kind(&node.kind)).then_some(node.id);
    if let Some(mut hit) = node
        .children
        .iter()
        .rev()
        .find_map(|child| hit_test_node(child, [rect.x, rect.y], true, scale, [x, y]))
    {
        hit.scrollable = hit.scrollable.or(scrollable);
        return Some(hit);
    }
    let interactive = (inside && is_interactive_kind(&node.kind)).then_some(node.id);
    (interactive.is_some() || scrollable.is_some()).then_some(PointerHit {
        interactive,
        scrollable,
    })
}

fn active_button(node: &UiNode, id: u32) -> bool {
    active_node(node, id).is_some_and(|node| matches!(node.kind, ControlKind::Button { .. }))
}

fn active_node(node: &UiNode, id: u32) -> Option<&UiNode> {
    if !node.visible || !node.enabled {
        None
    } else if node.id == id {
        Some(node)
    } else {
        node.children
            .iter()
            .find_map(|child| active_node(child, id))
    }
}

fn select_radio_in_group(nodes: &mut [UiNode], group_id: u32, selected_id: u32) {
    for node in nodes {
        if let ControlKind::RadioButton { group, selected } = &mut node.kind {
            if *group == group_id {
                *selected = node.id == selected_id;
            }
        }
        select_radio_in_group(&mut node.children, group_id, selected_id);
    }
}

struct FrameUpdate<'a> {
    surface: &'a dyn UiSurface,
    dt: f32,
    pointer: UiPointer,
    pressed: Option<u32>,
    released: Option<u32>,
    clicked: Option<u32>,
    events: &'a mut Vec<UiEvent>,
    frame: &'a mut UiTreeFrame,
}

impl FrameUpdate<'_> {
    fn node(
        &mut self,
        node: &mut UiNode,
        origin: [f32; 2],
        local_offset: bool,
        parent_enabled: bool,
    ) {
        if !node.visible {
            return;
        }
        let scale_xy = self.frame.scale;
        let scale = scale_xy[0].min(scale_xy[1]);
        let rect = frame_rect(node, origin, local_offset, scale_xy);
        let enabled = parent_enabled && node.enabled;
        node.hovered = enabled && self.frame.hovered == Some(node.id);
        let input = WidgetInput {
            x: self.pointer.x,
            y: self.pointer.y,
            hovered: node.hovered,
            pressed: self.pressed == Some(node.id),
            held: self.frame.pressed == Some(node.id),
            released: self.released == Some(node.id),
            double_clicked: node.hovered && self.pointer.double_clicked,
        };
        let clicked = enabled && self.clicked == Some(node.id);
        match &mut node.kind {
            ControlKind::Button { click_sound, .. } if clicked => {
                if let Some(sound_id) = *click_sound {
                    self.events.push(UiEvent::SoundRequested { sound_id });
                }
                self.clicked(node);
            }
            ControlKind::CheckBox { checked } if clicked => {
                *checked = !*checked;
                self.clicked(node);
            }
            ControlKind::RadioButton { .. } if clicked => self.clicked(node),
            ControlKind::ScrollBar { value, .. } => {
                let prev_value = *value;
                let frame = ScrollBarFrame::new(&node.kind, rect, scale, enabled, input);
                if let Some(sound_id) =
                    frame.update(&mut node.kind, input, self.dt, node.scrollbar_policy)
                {
                    self.events.push(UiEvent::SoundRequested { sound_id });
                }
                if let ControlKind::ScrollBar { value, .. } = node.kind
                    && (value - prev_value).abs() > f32::EPSILON
                {
                    self.events.push(UiEvent::ScrollChanged {
                        id: node.id,
                        name: node.name.clone(),
                        value,
                    });
                }
                self.frame
                    .widgets
                    .insert(node.id, WidgetFrame::ScrollBar(frame));
            }
            ControlKind::ListBox { .. } => {
                let frame = ListBoxFrame::update(node, rect, scale, enabled, input, self.events);
                self.frame
                    .widgets
                    .insert(node.id, WidgetFrame::ListBox(frame));
            }
            ControlKind::ScrollText { .. } => {
                let frame = ScrollTextFrame::layout(node, self.surface, rect, scale);
                frame.update_before_children(node);
                for child in &mut node.children {
                    self.node(child, [rect.x, rect.y], true, enabled);
                }
                ScrollTextFrame::update_after_children(node);
                self.frame
                    .widgets
                    .insert(node.id, WidgetFrame::ScrollText(frame));
                return;
            }
            _ => {}
        }
        for child in &mut node.children {
            self.node(child, [rect.x, rect.y], true, enabled);
        }
    }

    fn clicked(&mut self, node: &UiNode) {
        self.events.push(UiEvent::Clicked {
            id: node.id,
            name: node.name.clone(),
        });
    }
}

fn frame_rect(
    node: &UiNode,
    origin: [f32; 2],
    use_local_offset: bool,
    scale_xy: [f32; 2],
) -> UiRect {
    if use_local_offset {
        node.rect.scaled_xy(origin, scale_xy)
    } else {
        UiRect::new(
            origin[0],
            origin[1],
            node.rect.width * scale_xy[0],
            node.rect.height * scale_xy[1],
        )
    }
}

fn inspect_node(
    node: &UiNode,
    frame: &UiTreeFrame,
    origin: [f32; 2],
    use_local_offset: bool,
    parent: Option<(u32, bool, bool)>,
    tree_index: usize,
    next_order: &mut usize,
    nodes: &mut Vec<UiNodeInspection>,
) {
    let bounds = frame_rect(node, origin, use_local_offset, frame.scale);
    let visible = node.visible && parent.is_none_or(|(_, visible, _)| visible);
    let enabled = node.enabled && parent.is_none_or(|(_, _, enabled)| enabled);
    let state = frame.visual_control_state(node, visible, enabled);
    let interactive = is_interactive_kind(&node.kind);
    let accepts_input = interactive || is_scrollable_kind(&node.kind);
    let nonempty = bounds.width > 0. && bounds.height > 0.;
    let paints = !node.skip_self_paint;
    let paint_order = (visible && paints).then(|| {
        let order = *next_order;
        *next_order += 1;
        order
    });
    nodes.push(UiNodeInspection {
        id: state.id,
        parent: parent.map(|(id, _, _)| id),
        tree_index,
        name: node.name.clone(),
        bounds,
        hit_bounds: (visible && enabled && accepts_input && nonempty).then_some(bounds),
        custom_paint_clip: (visible
            && paints
            && node.custom_paint
            && node.clip_custom_paint
            && nonempty)
            .then_some(bounds),
        participation: UiParticipation::new(paints, accepts_input),
        binding_key: node.binding_key,
        visible: state.visible,
        enabled: state.enabled,
        hovered: state.hovered,
        captured: state.pressed,
        focused: state.focused,
        interactive,
        custom_paint: node.custom_paint,
        selected: state.selected,
        paint_order,
    });
    for child in &node.children {
        inspect_node(
            child,
            frame,
            [bounds.x, bounds.y],
            true,
            Some((node.id, visible, enabled)),
            tree_index,
            next_order,
            nodes,
        );
    }
}

fn resolve_node(
    node: &UiNode,
    surface: &dyn UiSurface,
    origin: [f32; 2],
    local_offset: bool,
    parent_enabled: bool,
    [x, y]: [f32; 2],
    frame: &mut UiTreeFrame,
) {
    if !node.visible {
        return;
    }
    let rect = frame_rect(node, origin, local_offset, frame.scale);
    let enabled = parent_enabled && node.enabled;
    let scale = frame.scale[0].min(frame.scale[1]);
    let input = WidgetInput {
        x,
        y,
        hovered: enabled && frame.hovered == Some(node.id),
        ..WidgetInput::default()
    };
    let widget = match &node.kind {
        ControlKind::ScrollBar { .. } => Some(WidgetFrame::ScrollBar(ScrollBarFrame::new(
            &node.kind, rect, scale, enabled, input,
        ))),
        ControlKind::ListBox { .. } => Some(WidgetFrame::ListBox(ListBoxFrame::layout(
            node, rect, scale, enabled, input,
        ))),
        ControlKind::ScrollText { .. } => Some(WidgetFrame::ScrollText(ScrollTextFrame::layout(
            node, surface, rect, scale,
        ))),
        _ => None,
    };
    if let Some(widget) = widget {
        frame.widgets.insert(node.id, widget);
    }
    for child in &node.children {
        resolve_node(
            child,
            surface,
            [rect.x, rect.y],
            true,
            enabled,
            [x, y],
            frame,
        );
    }
}

fn paint_node(
    node: &UiNode,
    surface: &dyn UiSurface,
    origin: [f32; 2],
    logical_origin: [f32; 2],
    use_local_offset: bool,
    parent_enabled: bool,
    frame: &UiTreeFrame,
    painter: Option<&UiPainter<'_>>,
) {
    if !node.visible {
        return;
    }
    let scale_xy = frame.scale;
    let scale = scale_xy[0].min(scale_xy[1]);
    let rect = frame_rect(node, origin, use_local_offset, scale_xy);
    let logical_bounds = frame_rect(node, logical_origin, use_local_offset, [1.; 2]);
    let state = frame.control_state(node, true, parent_enabled && node.enabled);
    if node.skip_self_paint {
        for child in &node.children {
            paint_node(
                child,
                surface,
                [rect.x, rect.y],
                [logical_bounds.x, logical_bounds.y],
                true,
                state.enabled,
                frame,
                painter,
            );
        }
        return;
    }
    let UiControlState {
        enabled,
        hovered,
        pressed,
        focused,
        ..
    } = state;
    let pressed_visual = pressed && (!node.press_visual_requires_hover || hovered);
    let paint_custom = || {
        if node.custom_paint
            && let Some(painter) = painter
        {
            let mut draw = || {
                painter(
                    surface,
                    UiPaintContext {
                        id: node.id,
                        bounds: rect,
                        logical_bounds,
                        logical_size: [node.rect.width, node.rect.height],
                        scale: scale_xy,
                        enabled,
                        hovered: frame.visual_hovered(node.id, hovered),
                        pressed: pressed_visual,
                        focused,
                    },
                )
            };
            if node.clip_custom_paint {
                if rect.width > 0. && rect.height > 0. {
                    surface.clip_rect(rect, &mut draw);
                }
            } else {
                draw();
            }
        }
        if focused {
            draw_visual_scaled(surface, &node.focus_visual, rect, scale);
        }
    };

    match &node.kind {
        ControlKind::Panel | ControlKind::Static | ControlKind::ScrollArea { .. } => {
            if let Some(states) = &node.state_visuals {
                let visual = states.pick(enabled, false, false, focused);
                draw_visual_scaled(surface, visual, rect, scale);
            } else {
                draw_visual_scaled(surface, &node.visual, rect, scale);
            }
        }
        ControlKind::Button { selected, .. } => {
            if let Some(states) = &node.state_visuals {
                let visual = if *selected && enabled {
                    states.pick(true, true, hovered, true)
                } else {
                    states.pick(enabled, pressed_visual, hovered || focused, false)
                };
                draw_visual_scaled(surface, visual, rect, scale);
            } else {
                draw_visual_scaled(surface, &node.visual, rect, scale);
            }
        }
        ControlKind::CheckBox { checked } => {
            if let Some(states) = &node.state_visuals {
                let visual = states.pick(enabled, pressed || *checked, hovered, *checked);
                draw_visual(surface, visual, rect);
            } else {
                draw_visual(surface, &node.visual, rect);
            }
        }
        ControlKind::RadioButton { selected, .. } => {
            if let Some(states) = &node.state_visuals {
                let visual = states.pick(enabled, pressed || *selected, hovered, *selected);
                draw_visual(surface, visual, rect);
            } else {
                draw_visual(surface, &node.visual, rect);
            }
        }
        ControlKind::ScrollBar { .. } => {
            if let Some(WidgetFrame::ScrollBar(bar)) = frame.widgets.get(&node.id) {
                draw_visual(surface, &node.visual, bar.track);
                bar.paint_parts(&node.kind, surface, focused);
            }
        }
        ControlKind::ListBox { .. } => {
            draw_visual(surface, &node.visual, rect);
            if let Some(WidgetFrame::ListBox(list)) = frame.widgets.get(&node.id) {
                list.paint(node, surface, scale);
            }
        }
        ControlKind::ScrollText { .. } => {
            if let Some(states) = &node.state_visuals {
                let visual = states.pick(enabled, false, false, false);
                draw_visual(surface, visual, rect);
            } else {
                draw_visual(surface, &node.visual, rect);
            }
            paint_custom();
            for child in &node.children {
                paint_node(
                    child,
                    surface,
                    [rect.x, rect.y],
                    [logical_bounds.x, logical_bounds.y],
                    true,
                    enabled,
                    frame,
                    painter,
                );
            }
            if let Some(WidgetFrame::ScrollText(text)) = frame.widgets.get(&node.id) {
                text.paint(node, surface);
            }
            return;
        }
        ControlKind::ProgressBar {
            value,
            max,
            fill,
            horizontal,
        } => {
            draw_visual(surface, &node.visual, rect);
            let frac = if *max > 0.0 {
                (*value / *max).clamp(0.0, 1.0)
            } else {
                0.0
            };
            if frac > 0.0 && !fill.is_empty() {
                let fill_rect = if *horizontal {
                    UiRect::new(rect.x, rect.y, rect.width * frac, rect.height)
                } else {
                    let h = rect.height * frac;
                    UiRect::new(rect.x, rect.y + rect.height - h, rect.width, h)
                };
                surface.clip_rect(fill_rect, &mut || {
                    draw_visual(surface, fill, rect);
                });
            }
        }
    }

    draw_visual(surface, &node.overlay, rect);

    if let Some(texture_id) = node.texture {
        surface.draw_texture(texture_id, rect);
    }

    if let Some(text) = &node.caption {
        let style = node.caption_style;
        if style.colored_markup {
            draw_colored_prompt(surface, rect, text, style.font_size * scale);
        } else if let Some(pitch) = node.caption_line_height {
            surface.clip_rect(rect, &mut || {
                for (row, line) in text.split('\n').enumerate() {
                    let y = rect.y + row as f32 * pitch * scale_xy[1];
                    if y >= rect.y + rect.height {
                        break;
                    }
                    surface.draw_caption_line(
                        rect.x,
                        y,
                        style.font_size * scale,
                        style.color,
                        line,
                    );
                }
            });
        } else {
            let (text_rect, size) = if style.vertical_center {
                vertically_centered_caption_geometry(
                    rect,
                    style.font_size,
                    scale,
                    surface.dpi_scale(),
                )
            } else {
                (rect, style.font_size * scale)
            };
            let x = if style.centered {
                let w = surface.text_width(size, text);
                text_rect.x + (text_rect.width - w).max(0.0) * 0.5
            } else {
                text_rect.x
            };
            let y_offset = node.caption_y_offsets[usize::from(pressed_visual)] * scale_xy[1];
            surface.draw_text(x, text_rect.y + y_offset, size, 0.0, style.color, text);
        }
    }

    paint_custom();
    for child in &node.children {
        paint_node(
            child,
            surface,
            [rect.x, rect.y],
            [logical_bounds.x, logical_bounds.y],
            true,
            enabled,
            frame,
            painter,
        );
    }
}

struct ScrollTextFrame {
    rect: UiRect,
    lines: Vec<String>,
    size: f32,
    page: usize,
    max_scroll: f32,
    metrics: ScrollTextMetrics,
}

impl ScrollTextFrame {
    fn layout(node: &UiNode, surface: &dyn UiSurface, rect: UiRect, scale: f32) -> Self {
        let ControlKind::ScrollText { metrics, .. } = node.kind else {
            unreachable!("scroll text layout requires a scroll-text node");
        };
        let text = node.caption.as_deref().unwrap_or_default();
        let size = caption_pixel_size(node.caption_style.font_size * scale, surface.dpi_scale());
        let lines = scroll_text_lines(surface, text, rect.width, size, metrics);
        let (page, max) = caption_scroll_range(lines.len(), rect.height, size);
        Self {
            rect,
            lines,
            size,
            page,
            max_scroll: max as f32,
            metrics,
        }
    }

    fn update_before_children(&self, node: &mut UiNode) {
        let ControlKind::ScrollText {
            scroll,
            pending_step,
            ..
        } = &mut node.kind
        else {
            unreachable!("scroll text update requires a scroll-text node");
        };
        *scroll = (*scroll + std::mem::take(pending_step)).clamp(0.0, self.max_scroll);
        for child in &mut node.children {
            child.set_scroll(*scroll, self.max_scroll, [1.0, self.page as f32]);
        }
    }

    fn update_after_children(node: &mut UiNode) {
        let ControlKind::ScrollText { scroll, .. } = &mut node.kind else {
            unreachable!("scroll text update requires a scroll-text node");
        };
        if let Some(value) = node.children.iter().find_map(UiNode::scroll_value) {
            *scroll = value;
        }
    }

    fn paint(&self, node: &UiNode, surface: &dyn UiSurface) {
        let ControlKind::ScrollText { scroll, .. } = node.kind else {
            unreachable!("scroll text painting requires a scroll-text node");
        };
        draw_scroll_text(
            surface,
            self.rect,
            self.lines.iter().skip(scroll as usize).take(self.page),
            self.size,
            self.metrics,
            node.caption_style.centered,
            node.caption_style.color,
        );
    }
}

/// COM/p7 object wrapping a [`UiTree`] behind [`crate::comdef::IUiTree`].
pub struct UiTreeObject {
    inner: RefCell<UiTreeObjectState>,
}

struct UiTreeObjectState {
    tree: UiTree,
    events: Vec<UiEvent>,
    prev_mouse_down: bool,
}

ComObject_UiTreeObject!(super::UiTreeObject);

impl UiTreeObject {
    pub fn new(tree: UiTree) -> Self {
        Self {
            inner: RefCell::new(UiTreeObjectState {
                tree,
                events: Vec::new(),
                prev_mouse_down: false,
            }),
        }
    }

    pub fn into_com(tree: UiTree) -> ComRc<crate::comdef::IUiTree> {
        ComRc::from_object(Self::new(tree))
    }

    pub fn with_tree<R>(&self, f: impl FnOnce(&UiTree) -> R) -> R {
        f(&self.inner.borrow().tree)
    }

    pub fn with_tree_mut<R>(&self, f: impl FnOnce(&mut UiTree) -> R) -> R {
        f(&mut self.inner.borrow_mut().tree)
    }
}

impl IUiTreeImpl for UiTreeObject {
    fn find_node(&self, path: &str) -> i32 {
        self.inner
            .borrow()
            .tree
            .find_id(path)
            .map(|id| id as i32)
            .unwrap_or(-1)
    }

    fn node_visible(&self, id: i32) -> bool {
        if id < 0 {
            return false;
        }
        self.inner
            .borrow()
            .tree
            .node(id as u32)
            .map(|n| n.visible)
            .unwrap_or(false)
    }

    fn set_node_visible(&self, id: i32, visible: bool) {
        if id >= 0 {
            self.inner.borrow_mut().tree.set_visible(id as u32, visible);
        }
    }

    fn node_enabled(&self, id: i32) -> bool {
        if id < 0 {
            return false;
        }
        self.inner
            .borrow()
            .tree
            .node(id as u32)
            .map(|n| n.enabled)
            .unwrap_or(false)
    }

    fn set_node_enabled(&self, id: i32, enabled: bool) {
        if id >= 0 {
            self.inner.borrow_mut().tree.set_enabled(id as u32, enabled);
        }
    }

    fn set_node_caption(&self, id: i32, caption: &str) {
        if id >= 0 {
            let value = if caption.is_empty() {
                None
            } else {
                Some(caption.to_string())
            };
            self.inner.borrow_mut().tree.set_caption(id as u32, value);
        }
    }

    fn set_node_selected(&self, id: i32, selected: bool) {
        if id >= 0 {
            self.inner
                .borrow_mut()
                .tree
                .set_selected(id as u32, selected);
        }
    }

    fn set_node_focused(&self, id: i32, focused: bool) {
        if id >= 0 {
            self.inner.borrow_mut().tree.set_focused(id as u32, focused);
        }
    }

    fn set_node_texture(&self, id: i32, texture_com_id: i32) {
        if id >= 0 {
            let tex = if texture_com_id < 0 {
                None
            } else {
                Some(texture_com_id)
            };
            self.inner.borrow_mut().tree.set_texture(id as u32, tex);
        }
    }

    fn node_rect(&self, id: i32, ox: f32, oy: f32, scale: f32, component: i32) -> f32 {
        if id < 0 {
            return 0.0;
        }
        let Some(rect) = self
            .inner
            .borrow()
            .tree
            .screen_rect(id as u32, [ox, oy], scale)
        else {
            return 0.0;
        };
        match component {
            0 => rect.x,
            1 => rect.y,
            2 => rect.width,
            3 => rect.height,
            _ => 0.0,
        }
    }

    fn reset_pointer(&self) {
        let mut state = self.inner.borrow_mut();
        state.tree.reset_pointer();
        state.prev_mouse_down = false;
    }

    fn render(&self, ui: ComRc<IUiHost>, ox: f32, oy: f32, scale: f32) {
        let mut state = self.inner.borrow_mut();
        let pointer = UiPointer::from_host(&ui, &mut state.prev_mouse_down);
        state.events = state.tree.render(&ui, [ox, oy], scale, pointer);
    }

    fn event_count(&self) -> i32 {
        self.inner.borrow().events.len() as i32
    }

    fn event_kind(&self, index: i32) -> i32 {
        let state = self.inner.borrow();
        let Some(ev) = state.events.get(index as usize) else {
            return -1;
        };
        match ev {
            UiEvent::Clicked { .. } => 0,
            UiEvent::ScrollChanged { .. } => 1,
            UiEvent::ListSelectionChanged { .. } => 2,
            UiEvent::ListActivated { .. } => 3,
            UiEvent::SoundRequested { .. } => 4,
            UiEvent::Pressed { .. } => 5,
        }
    }

    fn event_node_id(&self, index: i32) -> i32 {
        let state = self.inner.borrow();
        let Some(ev) = state.events.get(index as usize) else {
            return -1;
        };
        match ev {
            UiEvent::Clicked { id, .. }
            | UiEvent::Pressed { id, .. }
            | UiEvent::ScrollChanged { id, .. }
            | UiEvent::ListSelectionChanged { id, .. }
            | UiEvent::ListActivated { id, .. } => *id as i32,
            UiEvent::SoundRequested { sound_id } => *sound_id as i32,
        }
    }

    fn event_row(&self, index: i32) -> i32 {
        let state = self.inner.borrow();
        let Some(ev) = state.events.get(index as usize) else {
            return -1;
        };
        match ev {
            UiEvent::ListSelectionChanged { row, .. } | UiEvent::ListActivated { row, .. } => {
                *row as i32
            }
            _ => -1,
        }
    }

    fn event_value(&self, index: i32) -> f32 {
        let state = self.inner.borrow();
        let Some(ev) = state.events.get(index as usize) else {
            return 0.0;
        };
        match ev {
            UiEvent::ScrollChanged { value, .. } => *value,
            _ => 0.0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::surface::mock::{DrawOp, MockUiSurface};
    use super::super::{SpriteFrame, SpriteSequence, UiSprite};
    use super::*;

    #[test]
    fn root_control_state_keeps_capture_when_hover_leaves() {
        let rect = UiRect::new(0., 0., 40., 20.);
        let mut button = UiNode::new(
            2,
            "bound",
            rect,
            ControlKind::Button {
                selected: true,
                hover_sound: None,
                click_sound: None,
            },
        );
        button.focused = true;
        let mut tree = UiTree::from_roots(vec![button]);
        let surface = MockUiSurface::new();
        tree.update_frame(
            &surface,
            [0.; 2],
            [1.; 2],
            UiPointer::new([10., 10.], true, true),
            None,
        );
        let (frame, _) = tree.update_frame(
            &surface,
            [0.; 2],
            [1.; 2],
            UiPointer::new([60., 10.], true, false),
            None,
        );
        let state = frame.root_control_state(tree.root());
        assert!(state.pressed && state.focused && state.selected);
        assert!(!state.hovered);
        let node = &tree.inspect_frame(&frame)[0];
        assert!(node.captured && node.focused && node.selected);
        assert!(!node.hovered);
    }

    #[test]
    fn inspection_reports_frame_capture_and_effective_state_in_paint_order() {
        let rect = UiRect::new(10., 20., 40., 20.);
        let mut button = UiNode::new(
            2,
            "bound",
            rect,
            ControlKind::Button {
                selected: false,
                hover_sound: None,
                click_sound: None,
            },
        );
        button.set_binding_key(Some(3001));
        button.focused = true;
        let mut hidden = UiNode::new(3, "hidden", rect, ControlKind::Panel);
        hidden.visible = false;
        hidden.enabled = false;
        hidden
            .children
            .push(UiNode::new(4, "child", rect, ControlKind::Static));
        let mut root = UiNode::new(1, "root", rect, ControlKind::Panel);
        root.children = vec![button, hidden];
        let mut tree = UiTree::from_node(root);
        let surface = MockUiSurface::new();
        let origin = [100., 200.];
        let scale = [2., 3.];
        let (frame, _) = tree.update_frame(
            &surface,
            origin,
            scale,
            UiPointer::new([125., 270.], true, true),
            None,
        );
        let nodes = tree.inspect_frame(&frame);
        assert_eq!(
            nodes.iter().map(|n| n.paint_order).collect::<Vec<_>>(),
            [Some(0), Some(1), None, None]
        );
        let button = &nodes[1];
        assert_eq!(button.bounds, UiRect::new(120., 260., 80., 60.));
        assert_eq!(button.binding_key, Some(3001));
        assert!(button.captured && button.hovered && button.focused);
        assert_eq!(nodes[3].parent, Some(3));
        assert!(!nodes[3].visible && !nodes[3].enabled);
        let (_, events) = tree.update_frame(
            &surface,
            origin,
            scale,
            UiPointer::new([125., 270.], false, false),
            None,
        );
        assert!(
            events
                .iter()
                .any(|e| matches!(e, UiEvent::Clicked { id: 2, .. }))
        );
        assert!(surface.ops().is_empty());
    }

    #[test]
    fn mixed_tree_preserves_capture_and_child_paint_without_painting_the_hit_region() {
        let mut hit = UiNode::new(
            1,
            "hit region",
            UiRect::new(0., 0., 40., 20.),
            ControlKind::Button {
                selected: false,
                hover_sound: None,
                click_sound: None,
            },
        );
        hit.skip_self_paint = true;
        hit.custom_paint = true;
        hit.clip_custom_paint = true;
        let mut art = UiNode::new(2, "art", UiRect::new(5., 3., 10., 6.), ControlKind::Static);
        art.custom_paint = true;
        art.clip_custom_paint = true;
        hit.children.push(art);
        let mut tree = UiTree::from_roots(vec![hit]);
        let surface = MockUiSurface::new();
        let (frame, _) = tree.update_frame(
            &surface,
            [100., 50.],
            [2.; 2],
            UiPointer::new([103., 55.], true, true),
            None,
        );
        let nodes = tree.inspect_frame(&frame);
        let [hit, art] = nodes.as_slice() else {
            panic!("expected the hit region and its visual child");
        };
        assert!(hit.captured);
        assert_eq!(hit.participation, UiParticipation::InputOnly);
        assert_eq!(hit.hit_bounds, Some(UiRect::new(100., 50., 80., 40.)));
        assert_eq!(hit.paint_order, None);
        assert_eq!(hit.custom_paint_clip, None);
        assert_eq!(art.participation, UiParticipation::PaintOnly);
        assert_eq!(art.hit_bounds, None);
        assert_eq!(art.paint_order, Some(0));
        assert_eq!(
            art.custom_paint_clip,
            Some(UiRect::new(110., 56., 20., 12.))
        );

        let painted = std::cell::RefCell::new(Vec::new());
        tree.paint_frame_with(&surface, &frame, &|_, ctx| {
            painted.borrow_mut().push((ctx.id, ctx.bounds));
        });
        assert_eq!(*painted.borrow(), [(art.id, art.bounds)]);
    }

    #[test]
    fn tree_update_is_silent_and_paint_can_be_repeated_without_another_click() {
        let rect = UiRect::new(0., 0., 40., 20.);
        let mut button = UiNode::new(
            2,
            "accept",
            rect,
            ControlKind::Button {
                hover_sound: Some(7),
                click_sound: Some(8),
                selected: false,
            },
        );
        button.state_visuals = Some(StateVisuals::from_symbols(10, 11, 12, 13));
        let mut panel = UiNode::new(1, "prompt", rect, ControlKind::Panel);
        panel.children.push(button);
        let mut tree = UiTree::from_node(panel);
        let surface = MockUiSurface::new();
        let (_, press) = tree.update_frame(
            &surface,
            [0., 0.],
            [1., 1.],
            UiPointer::new([10., 10.], true, true),
            None,
        );
        assert_eq!(press, [UiEvent::SoundRequested { sound_id: 7 }]);

        let released = UiPointer::new([10., 10.], false, false);
        let (frame, events) = tree.update_frame(&surface, [0., 0.], [1., 1.], released, None);
        assert!(surface.ops().is_empty());
        assert_eq!(
            events,
            [
                UiEvent::SoundRequested { sound_id: 8 },
                UiEvent::Clicked {
                    id: 2,
                    name: "accept".into()
                },
            ],
        );
        tree.paint_frame(&surface, &frame);
        tree.paint_frame(&surface, &frame);
        assert_eq!(
            surface.ops(),
            [DrawOp::Symbol(11, rect), DrawOp::Symbol(11, rect)]
        );
        let (_, idle) = tree.update_frame(&surface, [0., 0.], [1., 1.], released, None);
        assert!(idle.is_empty());
    }

    #[test]
    fn radio_group_paints_committed_selection_on_click_frame() {
        let radio = |id, x, selected| {
            let mut node = UiNode::new(
                id,
                "radio",
                UiRect::new(x, 0., 20., 20.),
                ControlKind::RadioButton { group: 3, selected },
            );
            node.state_visuals = Some(StateVisuals::from_symbols(10, 11, 12, 13));
            node
        };
        let mut tree = UiTree::from_roots(vec![radio(1, 0., true), radio(2, 20., false)]);
        let surface = MockUiSurface::new();
        tree.update_frame(
            &surface,
            [0., 0.],
            [1., 1.],
            UiPointer::new([30., 10.], true, true),
            None,
        );
        let (frame, _) = tree.update_frame(
            &surface,
            [0., 0.],
            [1., 1.],
            UiPointer::new([30., 10.], false, false),
            None,
        );
        assert!(matches!(
            tree.root().kind,
            ControlKind::RadioButton {
                selected: false,
                ..
            }
        ));
        tree.paint_frame(&surface, &frame);
        assert!(matches!(surface.ops()[0], DrawOp::Symbol(10, _)));
        assert!(matches!(surface.ops()[1], DrawOp::Symbol(12, _)));
        surface.ops.borrow_mut().clear();
        let (frame, _) =
            tree.update_frame(&surface, [0., 0.], [1., 1.], UiPointer::disabled(), None);
        tree.paint_frame(&surface, &frame);
        assert!(matches!(surface.ops()[0], DrawOp::Symbol(10, _)));
        assert!(matches!(surface.ops()[1], DrawOp::Symbol(12, _)));
    }

    #[test]
    fn logical_activation_uses_button_events_and_respects_visibility() {
        let button = UiNode::new(
            2,
            "accept",
            UiRect::new(0., 0., 30., 20.),
            ControlKind::Button {
                hover_sound: Some(7),
                click_sound: Some(8),
                selected: false,
            },
        );
        let mut panel = UiNode::new(1, "prompt", UiRect::default(), ControlKind::Panel);
        panel.children.push(button);
        let mut tree = UiTree::from_node(panel);
        let surface = MockUiSurface::new();
        let activate = |tree: &mut UiTree| {
            tree.render_with_button_activation(
                &surface,
                [-5., -5.],
                1.,
                UiPointer::disabled(),
                Some(2),
            )
        };
        assert_eq!(
            activate(&mut tree),
            [
                UiEvent::SoundRequested { sound_id: 8 },
                UiEvent::Clicked {
                    id: 2,
                    name: "accept".into()
                },
            ]
        );
        tree.set_enabled(2, false);
        assert!(activate(&mut tree).is_empty());
        tree.set_enabled(2, true);
        tree.set_enabled(1, false);
        assert!(activate(&mut tree).is_empty());
        tree.set_enabled(1, true);
        tree.set_visible(1, false);
        assert!(activate(&mut tree).is_empty());
    }

    #[test]
    fn centered_caption_uses_surface_metrics_at_draw_size() {
        let surface = MockUiSurface::new();
        {
            let mut node = UiNode::new(
                1,
                "caption",
                UiRect::new(0., 0., 100., 20.),
                ControlKind::Static,
            );
            node.set_caption(Some("Rest".into()));
            node.caption_style = CaptionStyle {
                font_size: 10.,
                centered: true,
                ..Default::default()
            };
            let mut tree = UiTree::from_roots(vec![node]);
            tree.render(&surface, [0., 0.], 2., UiPointer::disabled());
            assert_eq!(
                surface.ops.borrow_mut().pop(),
                Some(DrawOp::Text {
                    x: 70.,
                    y: 0.,
                    size: 20.,
                    wrap_width: 0.,
                    color: [1.; 4],
                    text: "Rest".into(),
                }),
            );
        }
    }

    #[test]
    fn repeated_list_rows_scroll_and_select_by_logical_index() {
        let boundary = i32::MAX as usize;
        let node = UiNode::new(
            1,
            "items",
            UiRect::new(0., 0., 100., 20.),
            ControlKind::ListBox {
                items: vec!["first".into(), "last".into()],
                row_ends: vec![boundary, boundary + 1],
                selected: None,
                row_height: 20.,
                visible_rows: None,
                row_pitch: None,
                scroll: boundary - 1,
                click_sound: None,
                activate_on_click: false,
                style: ListBoxStyle::default(),
            },
        );
        let mut tree = UiTree::from_roots(vec![node]);
        let surface = MockUiSurface::new();
        let (frame, events) = tree.update_frame(
            &surface,
            [0., 0.],
            [1.; 2],
            UiPointer {
                x: 5.,
                y: 5.,
                clicked: true,
                wheel: -1.,
                ..Default::default()
            },
            None,
        );
        assert_eq!(
            frame.list_box_rows(1).collect::<Vec<_>>(),
            [(boundary, UiRect::new(0., 0., 100., 20.))]
        );
        tree.paint_frame(&surface, &frame);
        assert_eq!(
            events,
            [UiEvent::ListSelectionChanged {
                id: 1,
                name: "items".into(),
                row: boundary,
            }]
        );
        assert!(surface.ops().iter().any(|op| matches!(
            op,
            DrawOp::Text { text, .. } if text == "last"
        )));
    }

    #[test]
    fn list_wheel_reveal_and_rebind_share_the_visible_capacity() {
        for (row_height, visible_rows) in [(0., Some(6)), (50., None)] {
            let node = UiNode::new(
                1,
                "items",
                UiRect::new(0., 0., 100., 300.),
                ControlKind::ListBox {
                    items: vec!["item".into(); 20],
                    row_ends: vec![],
                    selected: None,
                    row_height,
                    visible_rows,
                    row_pitch: None,
                    scroll: 0,
                    click_sound: None,
                    activate_on_click: false,
                    style: ListBoxStyle::default(),
                },
            );
            let mut tree = UiTree::from_roots(vec![node]);
            let (frame, _) = tree.update_frame(
                &MockUiSurface::new(),
                [0.; 2],
                [1.5; 2],
                UiPointer {
                    x: 5.,
                    y: 5.,
                    wheel: -1.,
                    ..Default::default()
                },
                None,
            );
            assert_eq!(
                frame
                    .list_box_rows(1)
                    .map(|(row, _)| row)
                    .collect::<Vec<_>>(),
                [1, 2, 3, 4, 5, 6]
            );
            let node = tree.node_mut(1).unwrap();
            node.ensure_list_row_visible(9);
            assert_eq!(node.list_first_row(), Some(4));
            node.set_list_items(vec!["item".into(); 7], None);
            assert_eq!(node.list_first_row(), Some(1));
        }
    }

    #[test]
    fn list_box_update_emits_activation_once_and_paint_is_repeatable() {
        let rect = UiRect::new(0., 0., 100., 40.);
        let node = UiNode::new(
            1,
            "items",
            rect,
            ControlKind::ListBox {
                items: vec!["first".into(), "second".into(), "third".into()],
                row_ends: vec![],
                selected: Some(0),
                row_height: 20.,
                visible_rows: None,
                row_pitch: None,
                scroll: 0,
                click_sound: Some(7),
                activate_on_click: true,
                style: ListBoxStyle {
                    selected_bg: UiVisual::Symbol(9),
                    ..ListBoxStyle::default()
                },
            },
        );
        let button = UiNode::new(
            2,
            "confirm",
            rect,
            ControlKind::Button {
                selected: false,
                hover_sound: None,
                click_sound: None,
            },
        );
        let surface = MockUiSurface::new();
        let mut tree = UiTree::from_roots(vec![node, button]);
        let mut press = UiPointer::new([10., 25.], true, true);
        press.wheel = -1.;
        press.double_clicked = true;
        let (_, events) = tree.update_frame(&surface, [0.; 2], [1.; 2], press, None);
        assert!(events.is_empty());
        let (_, events) = tree.update_frame(
            &surface,
            [0.; 2],
            [1.; 2],
            UiPointer::new([10., 25.], false, false),
            None,
        );
        assert_eq!(
            events,
            [UiEvent::Clicked {
                id: 2,
                name: "confirm".into()
            }]
        );
        tree.set_visible(2, false);
        let (frame, events) = tree.update_frame(
            &surface,
            [0.; 2],
            [1.; 2],
            UiPointer::new([10., 25.], true, true),
            None,
        );
        assert_eq!(
            events,
            [
                UiEvent::SoundRequested { sound_id: 7 },
                UiEvent::ListSelectionChanged {
                    id: 1,
                    name: "items".into(),
                    row: 1
                },
                UiEvent::ListActivated {
                    id: 1,
                    name: "items".into(),
                    row: 1
                },
            ],
        );
        tree.paint_frame(&surface, &frame);
        let first = surface.ops();
        assert!(first.contains(&DrawOp::Symbol(9, UiRect::new(0., 20., 100., 20.))));
        assert!(!first.contains(&DrawOp::Symbol(9, UiRect::new(0., 0., 100., 20.))));
        assert!(!first.iter().any(|op| matches!(op, DrawOp::Sound(_))));
        surface.ops.borrow_mut().clear();
        tree.paint_frame(&surface, &frame);
        assert_eq!(surface.ops(), first);
    }

    #[test]
    fn custom_paint_uses_resolved_bounds_and_draws_before_child_focus_visual() {
        let mut panel = UiNode::new(
            1,
            "preview",
            UiRect::new(10., 20., 50., 40.),
            ControlKind::Panel,
        );
        panel.custom_paint = true;
        panel.clip_custom_paint = true;
        panel.visual = UiVisual::Symbol(1);
        let mut child = UiNode::new(
            2,
            "child",
            UiRect::new(2., 4., 20., 10.),
            ControlKind::Static,
        );
        child.focused = true;
        child.focus_visual = UiVisual::Symbol(3);
        panel.children.push(child);
        let mut tree = UiTree::from_roots(vec![panel]);
        let surface = MockUiSurface::new();
        let (frame, events) =
            tree.update_frame(&surface, [4., 8.], [2., 3.], UiPointer::disabled(), None);
        assert!(events.is_empty());
        let sprite = crate::ui::UiSprite::new(crate::ui::UiTextureId(2), [0., 0., 1., 1.]);
        let paint = |scope: &crate::ui::UiPaintScope<'_>, ctx: UiPaintContext| {
            assert_eq!(ctx.id, 1);
            assert_eq!(scope.scale(), [2., 3.]);
            scope.sprite(sprite, UiRect::new(2., 4., 10., 5.));
        };
        tree.paint_frame_scoped(&surface, &frame, &paint);
        tree.paint_frame_scoped(&surface, &frame, &paint);
        let expected = [
            DrawOp::Symbol(1, UiRect::new(24., 68., 100., 120.)),
            DrawOp::ClipStart(UiRect::new(24., 68., 100., 120.)),
            DrawOp::Sprite(sprite, UiRect::new(28., 80., 20., 15.)),
            DrawOp::ClipEnd,
            DrawOp::Symbol(3, UiRect::new(28., 80., 40., 30.)),
        ];
        assert_eq!(surface.ops(), [&expected[..], &expected[..]].concat());
    }

    #[test]
    fn custom_paint_accumulates_nested_logical_offsets_before_scaling() {
        let mut root = UiNode::new(
            1,
            "root",
            UiRect::new(153., 19., 700., 500.),
            ControlKind::Panel,
        );
        let mut group = UiNode::new(
            2,
            "group",
            UiRect::new(151., 23., 300., 200.),
            ControlKind::Panel,
        );
        let mut leaf = UiNode::new(
            3,
            "leaf",
            UiRect::new(96., 7., 13., 11.),
            ControlKind::Static,
        );
        leaf.custom_paint = true;
        group.children.push(leaf);
        root.children.push(group);
        let mut tree = UiTree::from_roots(vec![root]);
        let surface = MockUiSurface::new();
        for (x, expected) in [(151., 400.), (159., 408.)] {
            tree.node_mut(2).unwrap().rect.x = x;
            let frame = tree.artwork_frame([120., 0.], 1.2, None, None);
            let painted = std::cell::Cell::new(false);
            tree.paint_frame_with(&surface, &frame, &|_, ctx| {
                assert_eq!(ctx.logical_bounds, UiRect::new(expected, 49., 13., 11.));
                painted.set(true);
            });
            assert!(painted.get());
        }
    }

    #[test]
    fn artwork_custom_paint_tracks_parent_visibility_and_clips_only_the_callback() {
        let mut parent = UiNode::new(
            1,
            "parent",
            UiRect::new(10., 20., 80., 60.),
            ControlKind::Panel,
        );
        let mut custom = UiNode::new(
            2,
            "custom",
            UiRect::new(3., 4., 30., 10.),
            ControlKind::Static,
        );
        custom.custom_paint = true;
        custom.clip_custom_paint = true;
        custom.visual = UiVisual::Symbol(1);
        let mut sibling = UiNode::new(3, "sibling", custom.rect, ControlKind::Static);
        sibling.visual = UiVisual::Symbol(3);
        parent.children = vec![custom, sibling];
        let mut tree = UiTree::from_roots(vec![parent]);
        let surface = MockUiSurface::new();
        let paint = |surface: &dyn UiSurface, ctx: UiPaintContext| {
            assert_eq!(ctx.id, 2);
            assert!(ctx.hovered);
            surface.draw_symbol(2, ctx.bounds);
        };
        for (x, expected) in [(10., 30.), (18., 46.)] {
            tree.root_mut().rect.x = x;
            let frame = tree.artwork_frame([4., 8.], 2., Some(2), None);
            let rect = UiRect::new(expected, 56., 60., 20.);
            let ops = [
                DrawOp::Symbol(1, rect),
                DrawOp::ClipStart(rect),
                DrawOp::Symbol(2, rect),
                DrawOp::ClipEnd,
                DrawOp::Symbol(3, rect),
            ];
            surface.ops.borrow_mut().clear();
            tree.paint_frame_with(&surface, &frame, &paint);
            tree.paint_frame_with(&surface, &frame, &paint);
            assert_eq!(surface.ops(), [&ops[..], &ops[..]].concat());
            let nodes = tree.inspect_frame(&frame);
            assert!(nodes[1].custom_paint);
            assert_eq!(nodes[1].bounds, rect);
        }
        tree.root_mut().visible = false;
        let frame = tree.artwork_frame([4., 8.], 2., Some(2), None);
        surface.ops.borrow_mut().clear();
        tree.paint_frame_with(&surface, &frame, &paint);
        assert!(surface.ops().is_empty());
        assert!(!tree.inspect_frame(&frame)[1].visible);
    }

    #[test]
    fn disabled_parent_controls_prepared_widget_art_and_custom_state() {
        let rect = UiRect::new(0., 0., 20., 100.);
        let mut parent = UiNode::new(1, "parent", rect, ControlKind::Panel);
        let mut child = UiNode::new(
            2,
            "scroll",
            rect,
            ControlKind::ScrollBar {
                vertical: true,
                min: 0.,
                max: 10.,
                value: 0.,
                step: 1.,
                page: 2.,
                up: Some(StateVisuals::from_symbols(1, 2, 3, 4)),
                down: None,
                end_size: 10.,
                thumb: ThumbVisual::Single(StateVisuals::from_symbols(5, 6, 7, 8)),
                thumb_len: 20.,
                click_sound: None,
                active_part: None,
                repeat_timer: 0.,
                thumb_start: (0., 0.),
                track_pad_start: 0.,
                track_pad_end: 0.,
                track_cross: None,
                thumb_cross: None,
            },
        );
        child.custom_paint = true;
        child.focused = true;
        child.focus_visual = UiVisual::Symbol(9);
        parent.children.push(child);
        let mut tree = UiTree::from_roots(vec![parent]);
        let surface = MockUiSurface {
            dt: 1.,
            ..MockUiSurface::new()
        };
        let point = [10., 5.];
        let (before, _) = tree.update_frame(
            &surface,
            [0.; 2],
            [1.; 2],
            UiPointer::new(point, true, true),
            None,
        );
        assert!(tree.inspect_frame(&before)[1].captured);
        let active_repeat = |tree: &UiTree| match tree.node(2).unwrap().kind {
            ControlKind::ScrollBar {
                active_part,
                repeat_timer,
                ..
            } => (active_part, repeat_timer),
            _ => unreachable!(),
        };
        let repeat = active_repeat(&tree);
        assert!(repeat.0.is_some());
        let held = tree.refresh_frame(&surface, &before, point);
        assert!(tree.inspect_frame(&held)[1].captured);
        assert_eq!(active_repeat(&tree), repeat);
        assert!(surface.ops().is_empty());
        tree.set_enabled(1, false);
        assert_eq!(tree.pointer_target([0.; 2], 1., point[0], point[1]), None);
        let refreshed = tree.refresh_frame(&surface, &before, point);
        let (updated, events) = tree.update_frame(
            &surface,
            [0.; 2],
            [1.; 2],
            UiPointer::new(point, false, false),
            None,
        );
        assert!(events.is_empty());
        for frame in [&refreshed, &updated] {
            let child = &tree.inspect_frame(frame)[1];
            assert!(
                child.visible
                    && !child.enabled
                    && !child.focused
                    && !child.hovered
                    && !child.captured
            );
            surface.ops.borrow_mut().clear();
            tree.paint_frame_with(&surface, frame, &|_, ctx| {
                assert_eq!(ctx.id, 2);
                assert!(!ctx.enabled && !ctx.focused && !ctx.hovered && !ctx.pressed);
            });
            assert_eq!(
                surface.ops(),
                [
                    DrawOp::Symbol(4, UiRect::new(0., 0., 20., 10.)),
                    DrawOp::Symbol(8, UiRect::new(0., 10., 20., 20.)),
                ]
            );
        }
    }

    #[test]
    fn appended_inspection_keeps_tree_identity_and_composed_order() {
        let make_tree = || {
            let mut root = UiNode::new(1, "root", UiRect::default(), ControlKind::Panel);
            root.children.push(UiNode::new(
                2,
                "child",
                UiRect::default(),
                ControlKind::Static,
            ));
            UiTree::from_roots(vec![root])
        };
        let first = make_tree();
        let mut second = make_tree();
        second.set_visible(2, false);
        let mut nodes = first.inspect_frame(&first.artwork_frame([0.; 2], 1., None, None));
        second.append_inspection(&second.artwork_frame([0.; 2], 1., None, None), &mut nodes);
        assert_eq!(
            nodes
                .iter()
                .map(|n| (n.tree_index, n.id, n.parent, n.paint_order))
                .collect::<Vec<_>>(),
            [
                (0, 1, None, Some(0)),
                (0, 2, Some(1), Some(1)),
                (1, 1, None, Some(2)),
                (1, 2, Some(1), None),
            ],
        );
    }

    #[test]
    fn disabled_ancestors_and_rebinding_cancel_capture_until_a_new_press() {
        let rect = UiRect::new(0., 0., 100., 40.);
        let mut parent = UiNode::new(1, "parent", rect, ControlKind::Panel);
        let mut button = UiNode::new(
            2,
            "row",
            rect,
            ControlKind::Button {
                selected: false,
                hover_sound: None,
                click_sound: None,
            },
        );
        button.press_on_hover_while_held = true;
        button.set_binding_key(Some(10));
        parent.children.push(button);
        let mut tree = UiTree::from_roots(vec![parent]);
        let surface = MockUiSurface::new();
        let update = |tree: &mut UiTree, down, clicked| {
            tree.update_frame(
                &surface,
                [0.; 2],
                [1.; 2],
                UiPointer::new([10., 25.], down, clicked),
                None,
            )
            .1
        };
        for hide in [false, true] {
            update(&mut tree, true, true);
            if hide {
                tree.root_mut().visible = false;
            } else {
                tree.root_mut().enabled = false;
            }
            assert_eq!(tree.pointer_target([0.; 2], 1., 10., 25.), None);
            assert!(update(&mut tree, true, false).is_empty());
            tree.root_mut().visible = true;
            tree.root_mut().enabled = true;
            assert!(update(&mut tree, true, false).is_empty());
            assert!(update(&mut tree, false, false).is_empty());
        }
        for refresh_while_rebound in [true, false] {
            let (pressed, _) = tree.update_frame(
                &surface,
                [0.; 2],
                [1.; 2],
                UiPointer::new([10., 25.], true, true),
                None,
            );
            assert!(tree.inspect_frame(&pressed)[1].captured);
            tree.node_mut(2).unwrap().set_binding_key(Some(11));
            if refresh_while_rebound {
                let refreshed = tree.refresh_frame(&surface, &pressed, [10., 25.]);
                let rows = tree.inspect_frame(&refreshed);
                assert!(rows[1].hovered);
                assert!(!rows[1].captured);
            }
            tree.node_mut(2).unwrap().set_binding_key(Some(10));
            assert!(update(&mut tree, true, false).is_empty());
            assert!(update(&mut tree, false, false).is_empty());
        }
        update(&mut tree, true, true);
        assert_eq!(
            update(&mut tree, false, false),
            [UiEvent::Clicked {
                id: 2,
                name: "row".into()
            }]
        );
    }

    #[test]
    fn scroll_text_applies_child_scroll_before_painting_and_repaint_is_read_only() {
        let rect = UiRect::new(0., 0., 100., 20.);
        let mut node = UiNode::new(
            1,
            "log",
            rect,
            ControlKind::ScrollText {
                scroll: 0.,
                pending_step: 1.,
                metrics: ScrollTextMetrics::Natural,
            },
        );
        node.set_caption(Some("first\nsecond\nthird\nfourth".into()));
        node.children.push(UiNode::new(
            2,
            "scroll",
            UiRect::new(90., 0., 10., 20.),
            ControlKind::ScrollBar {
                vertical: true,
                min: 0.,
                max: 0.,
                value: 0.,
                step: 0.,
                page: 0.,
                up: None,
                down: Some(StateVisuals::default()),
                end_size: 4.,
                thumb: ThumbVisual::default(),
                thumb_len: 4.,
                click_sound: None,
                active_part: None,
                repeat_timer: 0.,
                thumb_start: (0., 0.),
                track_pad_start: 0.,
                track_pad_end: 0.,
                track_cross: None,
                thumb_cross: None,
            },
        ));
        let surface = MockUiSurface::new();
        let mut tree = UiTree::from_roots(vec![node]);
        let events = tree.render(
            &surface,
            [0., 0.],
            1.,
            UiPointer::new([95., 18.], true, true),
        );
        assert_eq!(
            events,
            [UiEvent::ScrollChanged {
                id: 2,
                name: "scroll".into(),
                value: 2.
            }]
        );
        assert_eq!(tree.scroll_value(1), Some(2.));
        let drawn_rows = |surface: &MockUiSurface| {
            surface
                .ops()
                .into_iter()
                .filter_map(|op| match op {
                    DrawOp::Text { text, .. } => Some(text),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(drawn_rows(&surface), ["third"]);
        let frame = ScrollTextFrame::layout(tree.root(), &surface, rect, 1.);
        surface.ops.borrow_mut().clear();
        frame.paint(tree.root(), &surface);
        frame.paint(tree.root(), &surface);
        assert_eq!(drawn_rows(&surface), ["third", "third"]);
    }

    #[test]
    fn button_hover_press_click_emits_events_and_picks_state_visual() {
        let mut btn = UiNode::new(
            10,
            "ok_btn",
            UiRect::new(10.0, 20.0, 100.0, 40.0),
            ControlKind::Button {
                hover_sound: Some(7),
                click_sound: Some(8),
                selected: false,
            },
        );
        btn.state_visuals = Some(StateVisuals::from_symbols(100, 101, 102, 103));
        let mut tree = UiTree::from_roots(vec![btn]);
        let surface = MockUiSurface::new();

        // Hover enters -> hover sound + hover symbol 101.
        let ev = tree.render(
            &surface,
            [0.0, 0.0],
            1.0,
            UiPointer {
                x: 50.0,
                y: 30.0,
                ..Default::default()
            },
        );
        assert_eq!(ev, vec![UiEvent::SoundRequested { sound_id: 7 }]);
        assert!(
            surface
                .ops()
                .iter()
                .any(|op| matches!(op, DrawOp::Symbol(101, _)))
        );

        // Press down -> pressed symbol 102.
        surface.ops.borrow_mut().clear();
        let ev = tree.render(
            &surface,
            [0.0, 0.0],
            1.0,
            UiPointer {
                x: 50.0,
                y: 30.0,
                clicked: true,
                down: true,
                ..Default::default()
            },
        );
        assert!(ev.is_empty());
        assert!(
            surface
                .ops()
                .iter()
                .any(|op| matches!(op, DrawOp::Symbol(102, _)))
        );

        // Release inside -> click sound + Clicked event.
        let ev = tree.render(
            &surface,
            [0.0, 0.0],
            1.0,
            UiPointer {
                x: 50.0,
                y: 30.0,
                released: true,
                ..Default::default()
            },
        );
        assert_eq!(
            ev,
            vec![
                UiEvent::SoundRequested { sound_id: 8 },
                UiEvent::Clicked {
                    id: 10,
                    name: "ok_btn".to_string()
                }
            ]
        );
    }

    #[test]
    fn progress_bar_clips_fill_proportionally() {
        let fill = UiSprite {
            texture_id: 3,
            uv: [0.0, 0.0, 1.0, 1.0],
        };
        let node = UiNode::new(
            1,
            "hp",
            UiRect::new(0.0, 0.0, 200.0, 20.0),
            ControlKind::ProgressBar {
                value: 50.0,
                max: 200.0,
                fill: UiVisual::Sprite(fill),
                horizontal: true,
            },
        );
        let mut tree = UiTree::from_roots(vec![node]);
        let surface = MockUiSurface::new();
        tree.render(&surface, [0.0, 0.0], 1.0, UiPointer::default());
        assert!(surface.ops().iter().any(|op| matches!(
            op,
            DrawOp::ClipStart(r) if (r.width - 50.0).abs() < 0.01 && (r.height - 20.0).abs() < 0.01
        )));
    }

    #[test]
    fn animated_visual_samples_by_elapsed_time() {
        let s0 = UiSprite {
            texture_id: 1,
            uv: [0.0, 0.0, 0.5, 1.0],
        };
        let s1 = UiSprite {
            texture_id: 1,
            uv: [0.5, 0.0, 1.0, 1.0],
        };
        let seq = SpriteSequence {
            frames: vec![
                SpriteFrame {
                    sprite: s0,
                    duration: 0.25,
                },
                SpriteFrame {
                    sprite: s1,
                    duration: 0.25,
                },
            ],
            loop_count: 0,
        };
        assert_eq!(seq.sample(0.1), Some(s0));
        assert_eq!(seq.sample(0.3), Some(s1));
        assert_eq!(seq.sample(0.6), Some(s0));
    }

    #[test]
    fn com_ui_tree_finds_nested_path_and_mutates_nodes() {
        let mut root = UiNode::new(
            1,
            "root",
            UiRect::new(10.0, 20.0, 300.0, 200.0),
            ControlKind::Panel,
        );
        root.children.push(UiNode::new(
            2,
            "label",
            UiRect::new(5.0, 6.0, 80.0, 20.0),
            ControlKind::Static,
        ));
        let com = UiTreeObject::into_com(UiTree::from_roots(vec![root]));
        assert_eq!(com.find_node("root/label"), 2);
        assert!(com.node_visible(2));
        com.set_node_visible(2, false);
        assert!(!com.node_visible(2));
        assert!((com.node_rect(2, 100.0, 50.0, 2.0, 0) - 130.0).abs() < 0.01);
        assert!((com.node_rect(2, 100.0, 50.0, 2.0, 1) - 102.0).abs() < 0.01);
    }

    #[test]
    fn scrollbar_cross_axis_insets_and_horizontal_wheel() {
        let surface = MockUiSurface::default();
        let mut vbar = UiNode::new(
            1,
            "vbar",
            UiRect::new(0.0, 0.0, 34.0, 200.0),
            ControlKind::ScrollBar {
                vertical: true,
                min: 0.0,
                max: 100.0,
                value: 0.0,
                step: 10.0,
                page: 50.0,
                up: None,
                down: None,
                end_size: 29.0,
                thumb: ThumbVisual::Single(StateVisuals {
                    normal: UiVisual::Sprite(UiSprite {
                        texture_id: 2,
                        uv: [0.0, 0.0, 1.0, 1.0],
                    }),
                    ..StateVisuals::default()
                }),
                thumb_len: 40.0,
                click_sound: None,
                active_part: None,
                repeat_timer: 0.0,
                thumb_start: (0.0, 0.0),
                track_pad_start: 0.0,
                track_pad_end: 0.0,
                track_cross: Some((15.0, 5.0)),
                thumb_cross: Some((11.0, 12.0)),
            },
        );
        vbar.visual = UiVisual::Sprite(UiSprite {
            texture_id: 1,
            uv: [0.0, 0.0, 1.0, 1.0],
        });

        let hbar = UiNode::new(
            2,
            "hbar",
            UiRect::new(50.0, 0.0, 125.0, 20.0),
            ControlKind::ScrollBar {
                vertical: false,
                min: 0.0,
                max: 100.0,
                value: 50.0,
                step: 1.0,
                page: 1.0,
                up: None,
                down: None,
                end_size: 0.0,
                thumb: ThumbVisual::Single(StateVisuals {
                    normal: UiVisual::Sprite(UiSprite {
                        texture_id: 3,
                        uv: [0.0, 0.0, 1.0, 1.0],
                    }),
                    hover: UiVisual::Sprite(UiSprite {
                        texture_id: 4,
                        uv: [0.0, 0.0, 1.0, 1.0],
                    }),
                    ..StateVisuals::default()
                }),
                thumb_len: 25.0,
                click_sound: None,
                active_part: None,
                repeat_timer: 0.0,
                thumb_start: (0.0, 0.0),
                track_pad_start: 0.0,
                track_pad_end: 0.0,
                track_cross: None,
                thumb_cross: None,
            },
        );

        let mut tree = UiTree::from_roots(vec![vbar, hbar]);
        tree.find_mut("hbar").unwrap().focused = true;
        let events = tree.render(
            &surface,
            [0.0, 0.0],
            1.0,
            UiPointer {
                x: 80.0,
                y: 10.0,
                wheel: 2.0,
                ..UiPointer::default()
            },
        );
        assert!(events.iter().any(|ev| matches!(
            ev,
            UiEvent::ScrollChanged { name, value, .. } if name == "hbar" && (*value - 52.0).abs() < 0.01
        )));
        let ops = surface.ops.borrow();
        assert!(ops.iter().any(|op| matches!(
            op,
            DrawOp::Sprite(s, rect)
                if s.texture_id == 1
                    && (rect.x - 15.0).abs() < 0.01
                    && (rect.y - 29.0).abs() < 0.01
                    && (rect.width - 5.0).abs() < 0.01
                    && (rect.height - 142.0).abs() < 0.01
        )));
        assert!(ops.iter().any(|op| matches!(
            op,
            DrawOp::Sprite(s, rect)
                if s.texture_id == 2
                    && (rect.x - 11.0).abs() < 0.01
                    && (rect.width - 12.0).abs() < 0.01
        )));
        // Focused horizontal slider uses its hover/highlight thumb texture (4).
        assert!(
            ops.iter()
                .any(|op| matches!(op, DrawOp::Sprite(s, _) if s.texture_id == 4))
        );
        drop(ops);
        tree.render(
            &surface,
            [0.; 2],
            1.,
            UiPointer::new([110., 10.], true, true),
        );
        tree.render(
            &surface,
            [0.; 2],
            1.,
            UiPointer::new([120., 50.], true, false),
        );
        assert_eq!(tree.scroll_value(2), Some(62.));
        let events = tree.render(
            &surface,
            [0.; 2],
            1.,
            UiPointer::new([190., 50.], false, false),
        );
        assert!(
            events
                .iter()
                .any(|event| matches!(event, UiEvent::ScrollChanged { value: 100., .. }))
        );
        assert_eq!(tree.scroll_value(2), Some(100.));
        for cancel in 0..3 {
            tree.set_scroll(2, 50., 100., [1., 1.]);
            tree.render(
                &surface,
                [0.; 2],
                1.,
                UiPointer::new([110., 10.], true, true),
            );
            let release = match cancel {
                0 => {
                    tree.reset_pointer();
                    UiPointer::new([160., 10.], false, false)
                }
                1 => {
                    tree.node_mut(2).unwrap().set_binding_key(Some(2));
                    UiPointer::new([160., 10.], false, false)
                }
                _ => UiPointer::disabled(),
            };
            let events = tree.render(&surface, [0.; 2], 1., release);
            assert!(events.is_empty());
            assert_eq!(tree.scroll_value(2), Some(50.));
        }
        tree.render(
            &surface,
            [0.; 2],
            1.,
            UiPointer::new([0., 50.], true, false),
        );
        assert_eq!(tree.scroll_value(2), Some(50.));
    }

    #[test]
    fn render_scaled_applies_non_uniform_axes() {
        let surface = MockUiSurface::default();
        let mut btn = UiNode::new(
            1,
            "BtnAttack",
            UiRect::new(100.0, 50.0, 40.0, 20.0),
            ControlKind::Button {
                hover_sound: None,
                click_sound: None,
                selected: false,
            },
        );
        btn.state_visuals = Some(StateVisuals {
            normal: UiVisual::Sprite(UiSprite {
                texture_id: 10,
                uv: [0.0, 0.0, 1.0, 1.0],
            }),
            ..StateVisuals::default()
        });
        let mut tree = UiTree::from_roots(vec![btn]);
        // Non-uniform 16:9-like scale [2.0, 1.5]: screen rect is (200, 75, 80, 30).
        let rect = tree.screen_rect_scaled(1, [0.0, 0.0], [2.0, 1.5]).unwrap();
        assert!((rect.x - 200.0).abs() < 0.01);
        assert!((rect.y - 75.0).abs() < 0.01);
        assert!((rect.width - 80.0).abs() < 0.01);
        assert!((rect.height - 30.0).abs() < 0.01);

        let _ = tree.render_scaled(
            &surface,
            [0.0, 0.0],
            [2.0, 1.5],
            UiPointer {
                x: 240.0,
                y: 90.0,
                down: true,
                clicked: true,
                ..UiPointer::default()
            },
        );
        let events = tree.render_scaled(
            &surface,
            [0.0, 0.0],
            [2.0, 1.5],
            UiPointer {
                x: 240.0,
                y: 90.0,
                down: false,
                released: true,
                ..UiPointer::default()
            },
        );
        assert!(
            events
                .iter()
                .any(|ev| matches!(ev, UiEvent::Clicked { name, .. } if name == "BtnAttack"))
        );
    }
}
