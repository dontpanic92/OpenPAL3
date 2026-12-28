//! Retained UI node tree, pointer interaction, and `IUiTree` COM object.

use std::cell::RefCell;

use crosscom::ComRc;

use crate::comdef::{IUiHost, IUiTreeImpl};

use super::surface::{UiSurface, draw_visual, draw_visual_scaled};
use super::widgets::{
    ListBoxRow, ListBoxStyle, ScrollTextMetrics, caption_pixel_size, caption_scroll_range,
    draw_colored_prompt, draw_scroll_text, render_list_box, scroll_text_lines,
    vertically_centered_caption_geometry,
};
use super::{StateVisuals, ThumbVisual, UiRect, UiVisual};

/// Pointer snapshot passed into [`UiTree::render`].
#[derive(Clone, Copy, Debug, Default)]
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
    ScrollChanged { id: u32, name: String, value: f32 },
    ListSelectionChanged { id: u32, name: String, row: usize },
    ListActivated { id: u32, name: String, row: usize },
    SoundRequested { sound_id: u32 },
}

/// Single node in a retained [`UiTree`].
#[derive(Clone, Debug)]
pub struct UiNode {
    pub id: u32,
    pub name: String,
    pub rect: UiRect,
    pub visible: bool,
    pub enabled: bool,
    pub focused: bool,
    pub hovered: bool,
    /// Keep a button's press capture when dragged out, but stop drawing its pressed skin.
    pub press_visual_requires_hover: bool,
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
            name: name.into(),
            rect,
            visible: true,
            enabled: true,
            focused: false,
            hovered: false,
            press_visual_requires_hover: false,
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
            visible_rows,
            ..
        } = &mut self.kind
        {
            *dst = items;
            row_ends.clear();
            *sel = selected.filter(|&row| row < dst.len());
            let visible = visible_rows.unwrap_or(1).max(1);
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
            visible_rows,
            ..
        } = &mut self.kind
        {
            let len = row_ends.last().copied().unwrap_or(items.len());
            if row >= len {
                return;
            }
            let visible = visible_rows.unwrap_or(1).max(1);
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
    pressed_id: Option<u32>,
    last_hovered_id: Option<u32>,
    prev_down: bool,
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
    }

    pub fn set_enabled(&mut self, id: u32, enabled: bool) {
        if let Some(node) = self.node_mut(id) {
            node.enabled = enabled;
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
        self.pressed_id = None;
        self.last_hovered_id = None;
        self.prev_down = false;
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

    /// Hovered interactive control at a screen position, using render order.
    pub fn pointer_target(&self, origin: [f32; 2], scale: f32, x: f32, y: f32) -> Option<u32> {
        self.hit_test_interactive(origin, [scale, scale], x, y)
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
        let mut events = Vec::new();

        // Topmost interactive node under pointer.
        let hovered_id = self.hit_test_interactive(origin, scale, pointer.x, pointer.y);

        if hovered_id != self.last_hovered_id {
            if let Some(id) = hovered_id {
                if let Some(node) = self.node(id) {
                    if let ControlKind::Button {
                        hover_sound: Some(sound_id),
                        ..
                    } = node.kind
                    {
                        surface.play_sound(sound_id);
                        events.push(UiEvent::SoundRequested { sound_id });
                    }
                }
            }
            self.last_hovered_id = hovered_id;
        }

        if pointer.clicked {
            self.pressed_id = hovered_id;
        }

        let released = pointer.released || (self.prev_down && !pointer.down);
        self.prev_down = pointer.down;

        let mut clicked_id = None;
        if released {
            if let Some(pressed) = self.pressed_id.take() {
                if Some(pressed) == hovered_id {
                    clicked_id = Some(pressed);
                }
            }
        } else if !pointer.down {
            self.pressed_id = None;
        }

        // Scroll wheel routes to the topmost ScrollText / ScrollBar / ListBox under pointer.
        if pointer.wheel.abs() > f32::EPSILON {
            if let Some(scroll_target) =
                self.hit_test_scrollable(origin, scale, pointer.x, pointer.y)
            {
                let delta = -pointer.wheel;
                if let Some(node) = self.node_mut(scroll_target) {
                    match &mut node.kind {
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
                            ..
                        } => {
                            let visible_rows =
                                (node.rect.height / row_height.max(1.0)).floor().max(1.0) as usize;
                            let len = row_ends.last().copied().unwrap_or(items.len());
                            let max_scroll = len.saturating_sub(visible_rows);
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

        // Render every root recursively.
        let pressed_id = self.pressed_id;
        let use_local_offset = self.root_uses_local_offset;
        for root in &mut self.roots {
            render_node(
                root,
                surface,
                origin,
                use_local_offset,
                scale,
                pointer,
                hovered_id,
                pressed_id,
                clicked_id,
                &mut events,
            );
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

        events
    }

    fn hit_test_interactive(
        &self,
        origin: [f32; 2],
        scale: [f32; 2],
        x: f32,
        y: f32,
    ) -> Option<u32> {
        let mut hit = None;
        let use_offset = self.root_uses_local_offset;
        for root in &self.roots {
            hit_test_node(
                root,
                origin,
                use_offset,
                scale,
                x,
                y,
                &mut hit,
                is_interactive_kind,
            );
            if self.root_hit_first && hit.is_some() {
                break;
            }
        }
        hit
    }

    fn hit_test_scrollable(
        &self,
        origin: [f32; 2],
        scale: [f32; 2],
        x: f32,
        y: f32,
    ) -> Option<u32> {
        let mut hit = None;
        let use_offset = self.root_uses_local_offset;
        for root in &self.roots {
            hit_test_node(
                root,
                origin,
                use_offset,
                scale,
                x,
                y,
                &mut hit,
                is_scrollable_kind,
            );
        }
        hit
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
        ControlKind::ScrollBar { .. }
            | ControlKind::ScrollText { .. }
            | ControlKind::ListBox { .. }
    )
}

#[allow(clippy::too_many_arguments)]
fn hit_test_node(
    node: &UiNode,
    origin: [f32; 2],
    use_local_offset: bool,
    scale: [f32; 2],
    x: f32,
    y: f32,
    out: &mut Option<u32>,
    predicate: fn(&ControlKind) -> bool,
) {
    if !node.visible {
        return;
    }
    let rect = if use_local_offset {
        node.rect.scaled_xy(origin, scale)
    } else {
        UiRect::new(
            origin[0],
            origin[1],
            node.rect.width * scale[0],
            node.rect.height * scale[1],
        )
    };
    if node.enabled && predicate(&node.kind) && rect.contains(x, y) {
        *out = Some(node.id);
    }
    for child in &node.children {
        hit_test_node(child, [rect.x, rect.y], true, scale, x, y, out, predicate);
    }
}

fn active_button(node: &UiNode, id: u32) -> bool {
    node.visible
        && node.enabled
        && ((node.id == id && matches!(node.kind, ControlKind::Button { .. }))
            || node.children.iter().any(|child| active_button(child, id)))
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

#[allow(clippy::too_many_arguments)]
fn render_node(
    node: &mut UiNode,
    surface: &dyn UiSurface,
    origin: [f32; 2],
    use_local_offset: bool,
    scale_xy: [f32; 2],
    pointer: UiPointer,
    hovered_id: Option<u32>,
    pressed_id: Option<u32>,
    clicked_id: Option<u32>,
    events: &mut Vec<UiEvent>,
) {
    if !node.visible {
        return;
    }

    let scale = scale_xy[0].min(scale_xy[1]);
    let rect = if use_local_offset {
        node.rect.scaled_xy(origin, scale_xy)
    } else {
        UiRect::new(
            origin[0],
            origin[1],
            node.rect.width * scale_xy[0],
            node.rect.height * scale_xy[1],
        )
    };
    let hovered = hovered_id == Some(node.id);
    let pressed = pressed_id == Some(node.id);
    let pressed_visual = pressed && (!node.press_visual_requires_hover || hovered);
    let clicked = clicked_id == Some(node.id);
    node.hovered = hovered;

    match &mut node.kind {
        ControlKind::Panel | ControlKind::Static => {
            if let Some(states) = &node.state_visuals {
                let visual = states.pick(node.enabled, false, false, node.focused);
                draw_visual_scaled(surface, visual, rect, scale);
            } else {
                draw_visual_scaled(surface, &node.visual, rect, scale);
            }
        }
        ControlKind::Button {
            click_sound,
            selected,
            ..
        } => {
            if let Some(states) = &node.state_visuals {
                let visual = if *selected && node.enabled {
                    states.pick(true, true, hovered, true)
                } else {
                    states.pick(node.enabled, pressed_visual, hovered || node.focused, false)
                };
                draw_visual_scaled(surface, visual, rect, scale);
            } else {
                draw_visual_scaled(surface, &node.visual, rect, scale);
            }
            if clicked && node.enabled {
                if let Some(sound_id) = *click_sound {
                    surface.play_sound(sound_id);
                    events.push(UiEvent::SoundRequested { sound_id });
                }
                events.push(UiEvent::Clicked {
                    id: node.id,
                    name: node.name.clone(),
                });
            }
        }
        ControlKind::CheckBox { checked } => {
            if clicked && node.enabled {
                *checked = !*checked;
                events.push(UiEvent::Clicked {
                    id: node.id,
                    name: node.name.clone(),
                });
            }
            if let Some(states) = &node.state_visuals {
                let visual = states.pick(node.enabled, pressed || *checked, hovered, *checked);
                draw_visual(surface, visual, rect);
            } else {
                draw_visual(surface, &node.visual, rect);
            }
        }
        ControlKind::RadioButton { selected, .. } => {
            if clicked && node.enabled {
                *selected = true;
                events.push(UiEvent::Clicked {
                    id: node.id,
                    name: node.name.clone(),
                });
            }
            if let Some(states) = &node.state_visuals {
                let visual = states.pick(node.enabled, pressed || *selected, hovered, *selected);
                draw_visual(surface, visual, rect);
            } else {
                draw_visual(surface, &node.visual, rect);
            }
        }
        ControlKind::ScrollBar {
            vertical,
            min,
            max,
            value,
            step,
            page,
            up,
            down,
            end_size,
            thumb,
            thumb_len,
            click_sound,
            active_part,
            repeat_timer,
            thumb_start,
            track_pad_start,
            track_pad_end,
            track_cross,
            thumb_cross,
        } => {
            let prev_value = *value;
            let end = *end_size * scale;
            let pad_start = *track_pad_start * scale + end;
            let pad_end = *track_pad_end * scale + end;
            let track_origin = if *vertical {
                rect.y + pad_start
            } else {
                rect.x + pad_start
            };
            let track_span =
                (if *vertical { rect.height } else { rect.width } - pad_start - pad_end).max(0.0);
            let track_rect = match *track_cross {
                Some((off, size)) if *vertical => {
                    UiRect::new(rect.x + off * scale, track_origin, size * scale, track_span)
                }
                Some((off, size)) => {
                    UiRect::new(track_origin, rect.y + off * scale, track_span, size * scale)
                }
                None => rect,
            };
            draw_visual(surface, &node.visual, track_rect);
            let t_len = (*thumb_len * scale).clamp(1.0, track_span.max(1.0));
            let travel = (track_span - t_len).max(0.0);
            let range = (*max - *min).max(0.0);
            let bar_enabled = node.enabled && range > 0.0 && travel > 0.0;
            let delta = surface.delta_time();

            let thumb_pos_for = |val: f32| -> f32 {
                if range > 0.0 {
                    track_origin + ((val - *min) / range).clamp(0.0, 1.0) * travel
                } else {
                    track_origin
                }
            };
            let thumb_rect_at = |pos: f32| -> UiRect {
                match (*vertical, *thumb_cross) {
                    (true, Some((off, size))) => {
                        UiRect::new(rect.x + off * scale, pos, size * scale, t_len)
                    }
                    (true, None) => UiRect::new(rect.x, pos, rect.width, t_len),
                    (false, Some((off, size))) => {
                        UiRect::new(pos, rect.y + off * scale, t_len, size * scale)
                    }
                    (false, None) => UiRect::new(pos, rect.y, t_len, rect.height),
                }
            };
            let thumb_pos = thumb_pos_for(*value);
            let thumb_rect = thumb_rect_at(thumb_pos);

            let up_rect = if *vertical {
                UiRect::new(rect.x, rect.y, rect.width, end)
            } else {
                UiRect::new(rect.x, rect.y, end, rect.height)
            };
            let down_rect = if *vertical {
                UiRect::new(rect.x, rect.y + rect.height - end, rect.width, end)
            } else {
                UiRect::new(rect.x + rect.width - end, rect.y, end, rect.height)
            };

            let cursor = if *vertical { pointer.y } else { pointer.x };
            let thumb_hovered = bar_enabled && thumb_rect.contains(pointer.x, pointer.y);
            let up_hovered =
                bar_enabled && end > 0.0 && up.is_some() && up_rect.contains(pointer.x, pointer.y);
            let down_hovered = bar_enabled
                && end > 0.0
                && down.is_some()
                && down_rect.contains(pointer.x, pointer.y);

            if !bar_enabled || !pointer.down {
                *active_part = None;
            } else if pointer.clicked {
                if thumb_hovered {
                    *active_part = Some(ScrollBarPart::Thumb);
                    *thumb_start = (cursor, *value);
                    if let Some(sound_id) = *click_sound {
                        surface.play_sound(sound_id);
                        events.push(UiEvent::SoundRequested { sound_id });
                    }
                } else if up_hovered {
                    *active_part = Some(ScrollBarPart::Step(-1));
                    *repeat_timer = 0.3;
                    *value = (*value - (*step).max(1.0)).clamp(*min, *max);
                    if let Some(sound_id) = *click_sound {
                        surface.play_sound(sound_id);
                        events.push(UiEvent::SoundRequested { sound_id });
                    }
                } else if down_hovered {
                    *active_part = Some(ScrollBarPart::Step(1));
                    *repeat_timer = 0.3;
                    *value = (*value + (*step).max(1.0)).clamp(*min, *max);
                    if let Some(sound_id) = *click_sound {
                        surface.play_sound(sound_id);
                        events.push(UiEvent::SoundRequested { sound_id });
                    }
                } else if rect.contains(pointer.x, pointer.y) {
                    let dir = if cursor < thumb_pos { -1 } else { 1 };
                    *active_part = Some(ScrollBarPart::Page(dir));
                    *repeat_timer = 0.3;
                    *value = (*value + dir as f32 * (*page).max(1.0)).clamp(*min, *max);
                }
            } else if let Some(part) = *active_part {
                match part {
                    ScrollBarPart::Thumb => {
                        let (grab, start_val) = *thumb_start;
                        let delta_val =
                            f64::from(cursor - grab) * f64::from(range) / f64::from(travel);
                        *value = (f64::from(start_val) + delta_val)
                            .ceil()
                            .clamp(f64::from(*min), f64::from(*max))
                            as f32;
                    }
                    ScrollBarPart::Step(dir) => {
                        *repeat_timer -= delta;
                        if *repeat_timer <= 0.0 {
                            *repeat_timer = 0.1 - (-*repeat_timer).rem_euclid(0.1);
                            *value = (*value + dir as f32 * (*step).max(1.0)).clamp(*min, *max);
                        }
                    }
                    ScrollBarPart::Page(dir) => {
                        let page_rect = if dir < 0 {
                            if *vertical {
                                UiRect::new(
                                    rect.x,
                                    track_origin,
                                    rect.width,
                                    (thumb_pos - track_origin).max(0.0),
                                )
                            } else {
                                UiRect::new(
                                    track_origin,
                                    rect.y,
                                    (thumb_pos - track_origin).max(0.0),
                                    rect.height,
                                )
                            }
                        } else {
                            let after = thumb_pos + t_len;
                            let limit = track_origin + track_span;
                            if *vertical {
                                UiRect::new(rect.x, after, rect.width, (limit - after).max(0.0))
                            } else {
                                UiRect::new(after, rect.y, (limit - after).max(0.0), rect.height)
                            }
                        };
                        if page_rect.contains(pointer.x, pointer.y) {
                            *repeat_timer -= delta;
                            if *repeat_timer <= 0.0 {
                                *repeat_timer = 0.1 - (-*repeat_timer).rem_euclid(0.1);
                                *value = (*value + dir as f32 * (*page).max(1.0)).clamp(*min, *max);
                            }
                        }
                    }
                }
            }

            if (*value - prev_value).abs() > f32::EPSILON {
                events.push(UiEvent::ScrollChanged {
                    id: node.id,
                    name: node.name.clone(),
                    value: *value,
                });
            }

            let part_pressed = *active_part;
            if let Some(up_states) = up {
                let p = part_pressed == Some(ScrollBarPart::Step(-1));
                let h = if part_pressed.is_some() {
                    p
                } else {
                    up_hovered
                };
                draw_visual(surface, up_states.pick(bar_enabled, p, h, false), up_rect);
            }
            if let Some(down_states) = down {
                let p = part_pressed == Some(ScrollBarPart::Step(1));
                let h = if part_pressed.is_some() {
                    p
                } else {
                    down_hovered
                };
                draw_visual(
                    surface,
                    down_states.pick(bar_enabled, p, h, false),
                    down_rect,
                );
            }

            let final_thumb_pos = thumb_pos_for(*value);
            let final_thumb_rect = thumb_rect_at(final_thumb_pos);
            let t_pressed = part_pressed == Some(ScrollBarPart::Thumb);
            let t_hovered = if part_pressed.is_some() {
                t_pressed
            } else {
                thumb_hovered
            };
            if bar_enabled || (up.is_some() && *thumb_len > 0.0) {
                draw_thumb(
                    surface,
                    thumb,
                    final_thumb_rect,
                    scale,
                    bar_enabled,
                    t_pressed,
                    t_hovered || node.focused,
                );
            }
        }
        ControlKind::ListBox {
            items,
            row_ends,
            selected,
            row_height,
            visible_rows,
            row_pitch,
            scroll,
            click_sound,
            activate_on_click,
            style,
        } => {
            draw_visual(surface, &node.visual, rect);
            let max_visible = visible_rows.unwrap_or_else(|| {
                (rect.height / (*row_height * scale).max(1.0))
                    .floor()
                    .max(1.0) as usize
            });
            let len = row_ends.last().copied().unwrap_or(items.len());
            *scroll = (*scroll).min(len.saturating_sub(max_visible.max(1)));
            let rh = row_pitch.map(|pitch| pitch * scale).unwrap_or_else(|| {
                if let Some(v) = visible_rows {
                    rect.height / (*v).max(1) as f32
                } else {
                    (*row_height * scale).max(1.0)
                }
            });
            let mut list_rows = Vec::new();
            for (offset, index) in (*scroll..len).take(max_visible.max(1)).enumerate() {
                let label = if row_ends.is_empty() {
                    &items[index]
                } else {
                    &items[row_ends.partition_point(|&end| end <= index)]
                };
                let row_y = rect.y + offset as f32 * rh;
                if row_y + rh > rect.y + rect.height + 0.5 && row_pitch.is_none() {
                    break;
                }
                let row_rect = UiRect::new(rect.x, row_y, rect.width, rh);
                let row_hovered = node.enabled && row_rect.contains(pointer.x, pointer.y);
                if row_hovered && pointer.clicked {
                    if let Some(sound_id) = *click_sound {
                        surface.play_sound(sound_id);
                        events.push(UiEvent::SoundRequested { sound_id });
                    }
                    if *selected != Some(index) {
                        *selected = Some(index);
                        events.push(UiEvent::ListSelectionChanged {
                            id: node.id,
                            name: node.name.clone(),
                            row: index,
                        });
                    }
                    if *activate_on_click {
                        events.push(UiEvent::ListActivated {
                            id: node.id,
                            name: node.name.clone(),
                            row: index,
                        });
                    }
                }
                if row_hovered && pointer.double_clicked && !*activate_on_click {
                    *selected = Some(index);
                    events.push(UiEvent::ListActivated {
                        id: node.id,
                        name: node.name.clone(),
                        row: index,
                    });
                }
                list_rows.push(ListBoxRow {
                    label: label.as_str(),
                    selected: *selected == Some(index),
                    hovered: row_hovered,
                });
            }
            render_list_box(
                surface,
                rect,
                style,
                rh,
                node.caption_style.font_size * scale,
                scale,
                list_rows,
            );
        }
        ControlKind::ScrollText {
            scroll,
            pending_step,
            metrics,
        } => {
            if let Some(states) = &node.state_visuals {
                let visual = states.pick(node.enabled, false, false, false);
                draw_visual(surface, visual, rect);
            } else {
                draw_visual(surface, &node.visual, rect);
            }
            let text = node.caption.as_deref().unwrap_or_default();
            let size =
                caption_pixel_size(node.caption_style.font_size * scale, surface.dpi_scale());
            let lines = scroll_text_lines(surface, text, rect.width, size, *metrics);
            let (page, max) = caption_scroll_range(lines.len(), rect.height, size);
            let (max_f, step_f, page_f) = (max as f32, 1.0, page as f32);
            let steps = std::mem::take(pending_step);
            *scroll = (*scroll + steps * step_f).clamp(0.0, max_f);

            for child in &mut node.children {
                if matches!(child.kind, ControlKind::ScrollBar { .. }) {
                    child.set_scroll(*scroll, max_f, [step_f, page_f]);
                }
            }
            for child in &mut node.children {
                render_node(
                    child,
                    surface,
                    [rect.x, rect.y],
                    true,
                    scale_xy,
                    pointer,
                    hovered_id,
                    pressed_id,
                    clicked_id,
                    events,
                );
            }
            for child in &node.children {
                if let Some(value) = child.scroll_value() {
                    *scroll = value;
                    break;
                }
            }
            draw_scroll_text(
                surface,
                rect,
                lines.into_iter().skip(*scroll as usize).take(page),
                size,
                *metrics,
                node.caption_style.centered,
                node.caption_style.color,
            );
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

    for child in &mut node.children {
        render_node(
            child,
            surface,
            [rect.x, rect.y],
            true,
            scale_xy,
            pointer,
            hovered_id,
            pressed_id,
            clicked_id,
            events,
        );
    }
}

fn draw_thumb(
    surface: &dyn UiSurface,
    thumb: &ThumbVisual,
    rect: UiRect,
    scale: f32,
    enabled: bool,
    dragging: bool,
    hovered: bool,
) {
    match thumb {
        ThumbVisual::Single(states) => {
            let visual = states.pick(enabled, dragging, hovered, false);
            draw_visual(surface, visual, rect);
        }
        ThumbVisual::ThreeSlice {
            normal,
            hover,
            cap_h,
        } => {
            let slice = if dragging || hovered { hover } else { normal };
            let cap = (*cap_h * scale).min(rect.height * 0.5);
            let mid_h = (rect.height - cap * 2.0).max(0.0);
            draw_visual(
                surface,
                &slice[0],
                UiRect::new(rect.x, rect.y, rect.width, cap),
            );
            if mid_h > 0.0 {
                draw_visual(
                    surface,
                    &slice[1],
                    UiRect::new(rect.x, rect.y + cap, rect.width, mid_h),
                );
            }
            draw_visual(
                surface,
                &slice[2],
                UiRect::new(rect.x, rect.y + cap + mid_h, rect.width, cap),
            );
        }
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
        }
    }

    fn event_node_id(&self, index: i32) -> i32 {
        let state = self.inner.borrow();
        let Some(ev) = state.events.get(index as usize) else {
            return -1;
        };
        match ev {
            UiEvent::Clicked { id, .. }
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
        let events = tree.render(
            &surface,
            [0., 0.],
            1.,
            UiPointer {
                x: 5.,
                y: 5.,
                clicked: true,
                wheel: -1.,
                ..Default::default()
            },
        );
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
