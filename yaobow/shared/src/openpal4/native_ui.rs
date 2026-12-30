use crosscom::ComRc;
use radiance::{
    comdef::IUiHost,
    ui::{ControlKind, UiNode, UiPaintContext, UiPointer, UiRect, UiSurface, UiTree, UiTreeFrame},
};
use radiance_scripting::comdef::services::{ISprite, IUiLayoutHandle};

use crate::loaders::cegui::{
    layout::parse_image_ref,
    ui_tree::{attach_pal4_scrollbar, build_ui_tree, layout_visual, sync_pal4_scrollbar},
};

use super::comdef::IPal4SaveSlots;

mod list;
pub(super) mod quantity;
pub(super) use list::{InteractiveList, NativeList, NativeListRow, NativeListStyle, NativeTable};

#[derive(Clone, Copy)]
pub(super) struct MenuFrameContext<'a> {
    pub ui: &'a ComRc<IUiHost>,
    pub origin: [f32; 2],
    pub scale: f32,
    /// Pointer in the authored menu's local coordinates, after input routing if applicable.
    pub pointer: UiPointer,
    pub clock: f32,
}

#[cfg(test)]
pub(super) fn acceptance_viewports() -> impl Iterator<Item = (Rect, f32)> {
    [(800., 600.), (1440., 900.), (1280., 891.)]
        .into_iter()
        .map(|(w, h)| Rect { x: 0., y: 0., w, h }.fit(800., 600.))
}

impl<'a> MenuFrameContext<'a> {
    pub fn painter(self) -> NativePainter<'a> {
        NativePainter::new(self.ui, self.origin, self.scale)
    }

    pub fn from_viewport(
        ui: &'a ComRc<IUiHost>,
        was_down: bool,
        guarded: bool,
        clock: f32,
    ) -> Option<Self> {
        let (fitted, scale) = Rect::viewport(ui).fit(800., 600.);
        if scale <= 0. {
            return None;
        }
        let down = ui.mouse_down(0);
        Some(Self {
            ui,
            origin: [fitted.x, fitted.y],
            scale,
            pointer: UiPointer {
                x: (ui.mouse_pos_x() - fitted.x) / scale,
                y: (ui.mouse_pos_y() - fitted.y) / scale,
                down,
                clicked: down && !was_down && !guarded,
                released: !down && was_down && !guarded,
                wheel: ui.mouse_wheel(),
                ..UiPointer::default()
            },
            clock,
        })
    }

    pub fn with_pointer(self, pointer: UiPointer) -> Self {
        Self { pointer, ..self }
    }

    pub fn translated_panel(self, offset: [f32; 2]) -> Self {
        let [dx, dy] = offset;
        if offset == [0.; 2] {
            return self;
        }
        Self {
            origin: self.painter().point(dx, dy),
            pointer: UiPointer {
                x: self.pointer.x - dx,
                y: self.pointer.y - dy,
                ..self.pointer
            },
            ..self
        }
    }

    pub fn screen_pointer(self) -> UiPointer {
        let [x, y] = self.painter().point(self.pointer.x, self.pointer.y);
        UiPointer {
            x,
            y,
            ..self.pointer
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct NativePainter<'a> {
    ui: &'a ComRc<IUiHost>,
    origin: [f32; 2],
    scale: f32,
}

#[derive(Clone, Copy)]
pub(super) enum NativeCellText {
    Wrapped,
    SnappedLeft,
    Centered,
}

impl<'a> NativePainter<'a> {
    pub fn new(ui: &'a ComRc<IUiHost>, origin: [f32; 2], scale: f32) -> Self {
        Self { ui, origin, scale }
    }

    pub fn for_node(ui: &'a ComRc<IUiHost>, ctx: UiPaintContext) -> Self {
        Self::new(
            ui,
            [ctx.bounds.x, ctx.bounds.y],
            ctx.scale[0].min(ctx.scale[1]),
        )
    }

    pub fn sprite(self, sprite: &Sprite, bounds: Rect) {
        self.visual(&sprite.to_ui_visual(), bounds);
    }

    pub fn visual(self, visual: &radiance::ui::UiVisual, bounds: Rect) {
        radiance::ui::surface::draw_visual_scaled(self.ui, visual, self.rect(bounds), self.scale);
    }

    pub fn texture(self, id: i32, bounds: Rect) {
        self.ui.draw_texture(id, self.rect(bounds));
    }

    pub fn mask_gauge(self, bounds: Rect, fraction: f32) {
        let [left, top] = self.point(bounds.x + bounds.w * fraction.clamp(0., 1.), bounds.y);
        let [right, bottom] = self.point(bounds.x + bounds.w, bounds.y + bounds.h);
        self.ui.fill_rect(left, top, right, bottom, 0., 0., 0., 1.);
    }

    fn point(self, x: f32, y: f32) -> [f32; 2] {
        [
            self.origin[0] + x * self.scale,
            self.origin[1] + y * self.scale,
        ]
    }

    fn rect(self, bounds: Rect) -> UiRect {
        let [x, y] = self.point(bounds.x, bounds.y);
        UiRect::new(x, y, bounds.w * self.scale, bounds.h * self.scale)
    }

    pub fn clipped(self, bounds: Rect, mut draw: impl FnMut(Self)) {
        if bounds.w > 0. && bounds.h > 0. {
            UiSurface::clip_rect(self.ui, self.rect(bounds), &mut || draw(self));
        }
    }

    fn list_label(self, x: f32, y: f32, gray: f32, text: &str) {
        self.font_label([x, y], 0., 1, [gray, gray, gray, 1.], text);
    }

    fn clipped_label(self, bounds: Rect, text: &str) {
        self.clipped(bounds, |painter| {
            painter.list_label(bounds.x, bounds.y, 0., text)
        });
    }

    pub fn wrapped_label(self, bounds: Rect, font: i32, color: [f32; 4], text: &str) {
        self.clipped(bounds, |painter| {
            painter.font_label([bounds.x, bounds.y], bounds.w, font, color, text);
        });
    }

    pub fn cell_label(
        self,
        bounds: Rect,
        mode: NativeCellText,
        [r, g, b, a]: [f32; 4],
        text: &str,
    ) {
        self.clipped(bounds, |painter| {
            let rect = painter.rect(bounds);
            let ui = painter.ui;
            let size = 13. * painter.scale;
            let x = match mode {
                NativeCellText::Wrapped => rect.x,
                NativeCellText::SnappedLeft => ui.pixel_aligned_native(rect.x),
                NativeCellText::Centered => {
                    let [right, _] = painter.point(bounds.x + bounds.w, bounds.y);
                    ui.pixel_aligned_native(
                        (ui.pixel_aligned_native(rect.x) + ui.pixel_aligned_native(right)
                            - ui.text_width_native(1, size, text))
                            / 2.,
                    )
                }
            };
            let y = rect.y
                + ui.pixel_aligned_native((rect.height - ui.text_line_height_native(1, size)) / 2.);
            let width = if matches!(mode, NativeCellText::Wrapped) {
                rect.width
            } else {
                0.
            };
            ui.text_at_native(1, x, y, size, width, 0., r, g, b, a, text);
        });
    }

    pub fn label(self, bounds: Rect, text: &str, gray: f32, centered: bool) {
        self.draw_label(bounds, text, gray, centered, !centered);
    }

    pub fn single_line_label(self, bounds: Rect, text: &str, gray: f32) {
        self.draw_label(bounds, text, gray, false, false);
    }

    pub(super) fn font_label(
        self,
        [x, y]: [f32; 2],
        width: f32,
        font: i32,
        [r, g, b, a]: [f32; 4],
        text: &str,
    ) {
        let [x, y] = self.point(x, y);
        self.ui.text_at_native(
            font,
            x,
            y,
            13. * self.scale,
            width * self.scale,
            0.,
            r,
            g,
            b,
            a,
            text,
        );
    }

    pub(super) fn signed_delta(self, offset: [f32; 2], delta: i32) {
        let color = match delta.cmp(&0) {
            std::cmp::Ordering::Greater => [20. / 255., 84. / 255., 208. / 255., 1.],
            std::cmp::Ordering::Less => [204. / 255., 48. / 255., 0., 1.],
            std::cmp::Ordering::Equal => return,
        };
        self.font_label(offset, 0., 0, color, &format!("{delta:+}"));
    }

    fn draw_label(self, bounds: Rect, text: &str, gray: f32, centered: bool, wrap: bool) {
        let offset = if centered {
            ((bounds.w - self.ui.text_width_native(1, 13., text)) / 2.).max(0.)
        } else {
            0.
        };
        self.clipped(bounds, |painter| {
            painter.font_label(
                [bounds.x + offset, bounds.y],
                if wrap { bounds.w } else { 0. },
                1,
                [gray, gray, gray, 1.],
                text,
            );
        });
    }
}

pub(super) struct NativeAuthoredLabel {
    pub bounds: Rect,
    font: i32,
    alignment: f32,
    color: [f32; 4],
}

impl NativeAuthoredLabel {
    pub fn from_layout(art: &NativeLayout, name: &str) -> Self {
        Self {
            bounds: art.rect(name),
            font: i32::from(art.property(name, "Font") != "systemBold"),
            alignment: match art.property(name, "HorzFormatting").as_str() {
                "RightAligned" => 1.,
                "HorzCentred" => 0.5,
                _ => 0.,
            },
            color: std::array::from_fn(|i| art.color(name, i as i32)),
        }
    }

    pub fn paint(&self, painter: NativePainter<'_>, text: &str) {
        self.paint_in(painter, self.bounds, text);
    }

    pub fn paint_in(&self, painter: NativePainter<'_>, bounds: Rect, text: &str) {
        let Self {
            font,
            alignment,
            color,
            ..
        } = *self;
        if bounds.w <= 0. || bounds.h <= 0. {
            return;
        }
        let width = painter.ui.text_width_native(font, 13., text);
        let x = bounds.x + ((bounds.w - width) * alignment).max(0.);
        painter.clipped(bounds, |painter| {
            painter.font_label([x, bounds.y], 0., font, color, text);
        });
    }
}

#[derive(Clone, Copy)]
pub(super) struct NativeTextBlock {
    pub bounds: Rect,
    font: i32,
    spacing: f32,
}

impl NativeTextBlock {
    pub fn new(bounds: Rect, font: i32, spacing: f32) -> Self {
        Self {
            bounds,
            font,
            spacing,
        }
    }

    pub fn from_layout(art: &NativeLayout, name: &str, spacing: f32) -> Self {
        Self {
            bounds: art.rect(name),
            font: if art.property(name, "Font") == "systemBold" {
                0
            } else {
                1
            },
            spacing,
        }
    }

    pub fn paint_node(
        ui: &ComRc<IUiHost>,
        ctx: UiPaintContext,
        font: i32,
        spacing: f32,
        text: &str,
        scroll: f32,
    ) {
        let [w, h] = ctx.logical_size;
        Self::new(
            Rect {
                w,
                h,
                ..Rect::default()
            },
            font,
            spacing,
        )
        .paint_content(NativePainter::for_node(ui, ctx), text, scroll);
    }

    pub fn paint_retained(&self, ui: &ComRc<IUiHost>, ctx: UiPaintContext, text: &str) {
        Self::paint_node(ui, ctx, self.font, self.spacing, text, 0.);
    }

    pub fn height(&self, painter: NativePainter<'_>, text: &str) -> f32 {
        let scale = painter.scale;
        if scale <= 0. {
            return 0.;
        }
        painter.ui.text_height_native_sc(
            self.font,
            13. * scale,
            self.bounds.w * scale,
            self.spacing * scale,
            text,
        ) / scale
    }

    #[cfg(test)]
    fn paint_scrolled(&self, painter: NativePainter<'_>, text: &str, scroll: f32) {
        painter.clipped(self.bounds, |painter| {
            self.paint_content(painter, text, scroll)
        });
    }

    fn paint_content(&self, painter: NativePainter<'_>, text: &str, scroll: f32) {
        let [x, y] = painter.point(self.bounds.x, self.bounds.y - scroll);
        let scale = painter.scale;
        painter.ui.text_at_native_sc(
            self.font,
            x,
            y,
            13. * scale,
            self.bounds.w * scale,
            self.spacing * scale,
            0.,
            0.,
            0.,
            1.,
            text,
        );
    }
}

pub(super) fn paint_region(id: u32, name: &str, bounds: Rect) -> UiNode {
    let mut node = UiNode::new(
        id,
        name,
        UiRect::new(bounds.x, bounds.y, bounds.w, bounds.h),
        ControlKind::Panel,
    );
    node.custom_paint = true;
    node.clip_custom_paint = true;
    node
}

#[derive(Default)]
pub(super) struct MenuScreenResult {
    pub action: Option<MenuScreenAction>,
    /// Preview of the model painted this frame. `None` leaves preview state alone.
    pub preview: Option<MenuPreview>,
}

pub(super) enum MenuScreenAction {
    CycleRole(i32),
    SelectLeader(i32),
    Magic(super::magic_menu::MagicAction),
}

impl MenuScreenResult {
    pub fn role_delta(&self) -> i32 {
        match self.action {
            Some(MenuScreenAction::CycleRole(delta)) => delta,
            _ => 0,
        }
    }
}

pub(super) enum MenuPreview {
    Show { item: i32, area: Rect },
    Reset,
}

pub(super) fn hit_button(id: u32, name: &str, rect: Rect) -> UiNode {
    UiNode::new(
        id,
        name,
        UiRect::new(rect.x, rect.y, rect.w, rect.h),
        ControlKind::Button {
            selected: false,
            hover_sound: None,
            click_sound: None,
        },
    )
}

/// Resolved against the flat CEGUI draw list and its retained control roots at
/// installation. Neither root list may be reordered without rebuilding it.
pub(super) struct ArtworkBindings {
    bindings: Vec<(usize, usize)>,
}

impl ArtworkBindings {
    pub(super) fn new<'a>(
        layout_name: &str,
        artwork: &UiTree,
        controls: &UiTree,
        required: impl IntoIterator<Item = &'a str>,
    ) -> Self {
        let mut bindings = Vec::new();
        for (art, node) in artwork.roots().iter().enumerate() {
            let mut matching = controls
                .roots()
                .iter()
                .enumerate()
                .filter(|(_, control)| control.name == node.name);
            if let Some((control, _)) = matching.next() {
                if matching.next().is_some() {
                    log::warn!(
                        "PAL4 {layout_name}: ambiguous artwork control '{}'",
                        node.name
                    );
                }
                bindings.push((art, control));
            }
        }
        for name in required {
            if !bindings
                .iter()
                .any(|&(art, _)| artwork.roots()[art].name == name)
            {
                log::warn!("PAL4 {layout_name}: missing artwork binding for '{name}'");
            }
        }
        Self { bindings }
    }

    pub(super) fn prepare(
        &self,
        mut artwork: UiTree,
        origin: [f32; 2],
        scale: f32,
        controls: &UiTree,
        frame: &UiTreeFrame,
    ) -> PreparedMenuArtwork {
        let mut hovered = None;
        let mut pressed = None;
        for &(art, control) in &self.bindings {
            let node = &mut artwork.roots_mut()[art];
            if !node.visible {
                continue;
            }
            let state = frame.root_control_state(&controls.roots()[control]);
            if !state.visible {
                node.visible = false;
                continue;
            }
            node.enabled = state.enabled;
            node.focused = state.focused;
            node.set_selected(state.selected);
            if state.hovered {
                hovered = Some(node.id);
            }
            if state.pressed {
                pressed = Some(node.id);
            }
        }
        let resolved = artwork.artwork_frame(origin, scale, hovered, pressed);
        PreparedMenuArtwork { artwork, resolved }
    }
}

pub(super) struct PreparedMenuArtwork {
    artwork: UiTree,
    resolved: UiTreeFrame,
}

impl PreparedMenuArtwork {
    pub(super) fn paint(&self, ui: &ComRc<IUiHost>) {
        self.artwork.paint_frame(ui, &self.resolved);
    }
}

pub(super) fn build_title_tree(layout: &ComRc<IUiLayoutHandle>, dynamic: &str) -> UiTree {
    let tree = build_ui_tree(layout);
    let mut nodes = tree.roots().to_vec();
    for id in 0..layout.window_count() {
        let name = layout.window_name(id);
        if tree.node(id as u32).is_some() {
            continue;
        }
        let background = ["olBackgroundImage", "BackgroundImage"]
            .iter()
            .find_map(|prop| parse_image_ref(layout.window_property(id, prop)));
        if name != dynamic && background.is_none() {
            continue;
        }
        let mut parent = id;
        let mut hidden = false;
        while parent >= 0 {
            hidden |= layout
                .window_property(parent, "Visible")
                .eq_ignore_ascii_case("false");
            parent = layout.window_parent(parent);
        }
        if hidden && name != dynamic {
            continue;
        }
        let mut node = UiNode::new(
            id as u32,
            name,
            UiRect::new(
                layout.window_rect(id, 0),
                layout.window_rect(id, 1),
                layout.window_rect(id, 2),
                layout.window_rect(id, 3),
            ),
            ControlKind::Static,
        );
        node.visible = !hidden;
        if let Some(reference) = background {
            node.visual = layout_visual(layout, &reference.set, &reference.image);
        }
        node.caption_style.color = std::array::from_fn(|i| layout.window_text_color(id, i as i32));
        nodes.push(node);
    }
    // The draw list omits empty placeholders; place them back at their XML depth and z-order.
    nodes.sort_by_cached_key(|node| {
        let mut order = Vec::new();
        let mut id = node.id as i32;
        while id >= 0 {
            order.push((
                layout
                    .window_property(id, "AlwaysOnTop")
                    .eq_ignore_ascii_case("true"),
                id,
            ));
            id = layout.window_parent(id);
        }
        order.reverse();
        order
    });
    UiTree::from_roots(nodes)
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn relative_to(self, parent: Self) -> Self {
        Self {
            x: self.x - parent.x,
            y: self.y - parent.y,
            ..self
        }
    }

    pub fn contains(self, x: f32, y: f32) -> bool {
        self.w > 0.
            && self.h > 0.
            && x >= self.x
            && x < self.x + self.w
            && y >= self.y
            && y < self.y + self.h
    }

    pub fn fit(self, width: f32, height: f32) -> (Self, f32) {
        if self.w <= 0. || self.h <= 0. || width <= 0. || height <= 0. {
            return (Self::default(), 0.);
        }
        let scale = (self.w / width).min(self.h / height);
        (
            Self {
                x: self.x + (self.w - width * scale) * 0.5,
                y: self.y + (self.h - height * scale) * 0.5,
                w: width * scale,
                h: height * scale,
            },
            scale,
        )
    }

    pub fn viewport(ui: &ComRc<IUiHost>) -> Self {
        Self {
            x: 0.,
            y: 0.,
            w: ui.display_size_x() as f32,
            h: ui.display_size_y() as f32,
        }
    }
}

pub(super) const MENU_LIST_ROW_HEIGHT: f32 = 27.;

#[derive(Clone, Copy)]
pub(super) struct MenuListGeometry {
    pub viewport: Rect,
    pub body: Rect,
    row_height: f32,
    wheel_step: f32,
}

impl MenuListGeometry {
    pub fn pointer_in_group(self, group: &UiNode, pointer: UiPointer) -> UiPointer {
        UiPointer {
            x: pointer.x - (group.rect.x - self.viewport.x),
            y: pointer.y - (group.rect.y - self.viewport.y),
            wheel: if group.visible && group.enabled {
                pointer.wheel
            } else {
                0.
            },
            ..pointer
        }
    }

    pub fn relative_to(self, parent: Rect) -> Self {
        Self {
            viewport: self.viewport.relative_to(parent),
            body: self.body.relative_to(parent),
            ..self
        }
    }

    pub fn new(viewport: Rect, header_height: f32) -> Self {
        let body = Rect {
            x: viewport.x + 2.,
            y: viewport.y + 4. + header_height,
            w: (viewport.w - 34.).max(0.),
            h: (viewport.h - 6. - header_height).max(0.),
        };
        Self::with_body(viewport, body, MENU_LIST_ROW_HEIGHT, (body.h * 0.1).max(1.))
    }

    pub fn with_body(viewport: Rect, body: Rect, row_height: f32, wheel_step: f32) -> Self {
        Self {
            viewport,
            body,
            row_height,
            wheel_step,
        }
    }

    pub fn slots(self) -> u32 {
        (self.body.h / self.row_height).ceil() as u32 + 1
    }

    pub fn visible(self, scroll: f32, count: usize) -> std::ops::Range<usize> {
        let first = ((scroll / self.row_height).floor() as usize).min(count);
        let end = (((scroll + self.body.h) / self.row_height).ceil() as usize).min(count);
        first..end
    }

    pub fn top(self, index: usize, scroll: f32) -> f32 {
        self.body.y + index as f32 * self.row_height - scroll
    }

    pub fn clipped(self, index: usize, scroll: f32) -> UiRect {
        let body = self.body;
        let top = self.top(index, scroll);
        let y = top.max(body.y);
        UiRect::new(
            body.x,
            y,
            body.w,
            ((top + self.row_height).min(body.y + body.h) - y).max(0.),
        )
    }

    fn scrollbar_bounds(self) -> UiRect {
        let list = self.viewport;
        UiRect::new(list.x + list.w - 34., list.y, 34., list.h)
    }

    pub fn install_scrollbar(
        self,
        tree: &mut UiTree,
        layout: &ComRc<IUiLayoutHandle>,
        id: u32,
        name: &str,
        style_window: &str,
    ) {
        attach_pal4_scrollbar(
            tree,
            layout,
            id,
            name,
            style_window,
            self.scrollbar_bounds(),
            29.,
            Some((15., 5.)),
            Some((11., 12.)),
            11.,
            self.row_height,
        );
    }

    pub fn sync_scrollbar(
        self,
        tree: &mut UiTree,
        name: &str,
        count: i32,
        scroll: f32,
        visible: bool,
    ) {
        sync_pal4_scrollbar(
            tree,
            name,
            self.scrollbar_bounds(),
            self.page(),
            self.content_height(count),
            scroll,
            visible && self.body.w > 0. && self.viewport.h > 58.,
        );
    }

    fn page(self) -> f32 {
        self.body.h.max(1.)
    }

    pub fn content_height(self, count: i32) -> f32 {
        count as f32 * self.row_height
    }
}

#[derive(Default)]
pub(super) struct MenuListState {
    pub selected: i32,
    pub scroll: f32,
}

impl MenuListState {
    pub fn navigate(&mut self, geometry: MenuListGeometry, count: i32, up: bool, down: bool) {
        let previous = self.selected;
        self.step_selection(count, up, down);
        let scroll = if self.selected != previous {
            let top = geometry.content_height(self.selected);
            let page = geometry.page().max(geometry.row_height);
            self.scroll.min(top).max(top + geometry.row_height - page)
        } else {
            self.scroll
        };
        self.set_scroll(geometry, count, scroll);
    }

    pub fn step_selection(&mut self, count: i32, up: bool, down: bool) -> bool {
        self.clamp_selection(count);
        let previous = self.selected;
        if up && self.selected > 0 {
            self.selected -= 1;
        }
        if down && self.selected + 1 < count {
            self.selected += 1;
        }
        self.selected != previous
    }

    pub fn update_pointer(&mut self, geometry: MenuListGeometry, count: i32, pointer: UiPointer) {
        self.clamp_selection(count);
        let wheel = if pointer.wheel.is_finite() && geometry.viewport.contains(pointer.x, pointer.y)
        {
            pointer.wheel
        } else {
            0.
        };
        self.set_scroll(geometry, count, self.scroll - wheel * geometry.wheel_step);
    }

    pub fn set_scroll(&mut self, geometry: MenuListGeometry, count: i32, scroll: f32) {
        let limit = (geometry.content_height(count) - geometry.page()).max(0.);
        self.scroll = scroll.clamp(0., limit);
    }

    fn clamp_selection(&mut self, count: i32) {
        self.selected = self.selected.clamp(0, (count - 1).max(0));
    }
}

#[derive(Clone, Default)]
pub(crate) struct Sprite {
    texture: i32,
    uv: [f32; 4],
}

impl Sprite {
    pub fn texture(&self) -> i32 {
        self.texture
    }

    pub fn from_parts(texture: i32, uv: [f32; 4]) -> Self {
        Self { texture, uv }
    }

    pub fn to_ui_visual(&self) -> radiance::ui::UiVisual {
        if self.texture == 0 {
            radiance::ui::UiVisual::None
        } else {
            radiance::ui::UiVisual::Sprite(radiance::ui::UiSprite {
                texture_id: self.texture,
                uv: self.uv,
            })
        }
    }

    pub fn draw(&self, ui: &ComRc<IUiHost>, r: Rect, ox: f32, oy: f32, scale: f32) {
        if self.texture != 0 {
            ui.image_rect(
                self.texture,
                ox + r.x * scale,
                oy + r.y * scale,
                ox + (r.x + r.w) * scale,
                oy + (r.y + r.h) * scale,
                self.uv[0],
                self.uv[1],
                self.uv[2],
                self.uv[3],
            );
        }
    }

    pub fn draw_tinted(
        &self,
        ui: &ComRc<IUiHost>,
        r: Rect,
        ox: f32,
        oy: f32,
        scale: f32,
        color: [f32; 3],
    ) {
        if self.texture != 0 {
            ui.image_rect_tinted(
                self.texture,
                ox + r.x * scale,
                oy + r.y * scale,
                ox + (r.x + r.w) * scale,
                oy + (r.y + r.h) * scale,
                self.uv[0],
                self.uv[1],
                self.uv[2],
                self.uv[3],
                color[0],
                color[1],
                color[2],
                1.,
            );
        }
    }
}

pub(crate) struct NativeLayout(pub Option<ComRc<IUiLayoutHandle>>);

pub(super) fn group_nodes(
    nodes: &mut Vec<UiNode>,
    id: u32,
    name: &str,
    bounds: Rect,
    belongs: impl Fn(&UiNode) -> bool,
) {
    let first = nodes.iter().position(&belongs).unwrap_or(nodes.len());
    let mut group = UiNode::new(
        id,
        name,
        UiRect::new(bounds.x, bounds.y, bounds.w, bounds.h),
        ControlKind::Panel,
    );
    nodes.retain_mut(|node| {
        if !belongs(node) {
            return true;
        }
        node.rect.x -= bounds.x;
        node.rect.y -= bounds.y;
        group.children.push(node.clone());
        false
    });
    nodes.insert(first, group);
}

impl NativeLayout {
    pub fn is_under(&self, id: u32, ancestor: i32) -> bool {
        let Some(layout) = &self.0 else {
            return false;
        };
        let mut id = id as i32;
        while id >= 0 && id < layout.window_count() {
            if id == ancestor {
                return true;
            }
            id = layout.window_parent(id);
        }
        false
    }

    pub fn find(&self, name: &str) -> Option<i32> {
        let handle = self.0.as_ref()?;
        (0..handle.window_count()).find(|&i| handle.window_name(i) == name)
    }

    pub fn rect(&self, name: &str) -> Rect {
        let Some(handle) = &self.0 else {
            return Rect::default();
        };
        let Some(id) = self.find(name) else {
            return Rect::default();
        };
        Rect {
            x: handle.window_rect(id, 0),
            y: handle.window_rect(id, 1),
            w: handle.window_rect(id, 2),
            h: handle.window_rect(id, 3),
        }
    }

    pub fn draw_rect(&self, name: &str) -> Option<Rect> {
        let handle = self.0.as_ref()?;
        (0..handle.draw_count()).find_map(|i| {
            if handle.window_name(handle.draw_window_id(i)) != name {
                return None;
            }
            Some(Rect {
                x: handle.draw_x(i),
                y: handle.draw_y(i),
                w: handle.draw_w(i),
                h: handle.draw_h(i),
            })
        })
    }

    pub fn property(&self, name: &str, property: &str) -> String {
        let Some(id) = self.find(name) else {
            return String::new();
        };
        self.0.as_ref().map_or_else(String::new, |handle| {
            handle.window_property(id, property).to_owned()
        })
    }

    pub fn color(&self, name: &str, component: i32) -> f32 {
        let Some(id) = self.find(name) else {
            return if component == 3 { 1. } else { 0. };
        };
        self.0
            .as_ref()
            .map_or(if component == 3 { 1. } else { 0. }, |handle| {
                handle.window_text_color(id, component)
            })
    }

    pub fn image(&self, name: &str, state: i32, set: &str, image: &str) {
        if let (Some(handle), Some(id)) = (&self.0, self.find(name)) {
            handle.set_window_image(id, state, set, image);
        }
    }

    pub fn sprite(&self, set: &str, image: &str) -> Sprite {
        let Some(handle) = &self.0 else {
            return Sprite::default();
        };
        let texture = handle.image_texture(set, image);
        if texture == 0 {
            return Sprite::default();
        }
        Sprite {
            texture,
            uv: [
                handle.image_uv(set, image, 0),
                handle.image_uv(set, image, 1),
                handle.image_uv(set, image, 2),
                handle.image_uv(set, image, 3),
            ],
        }
    }

    pub fn property_sprite(&self, name: &str, property: &str) -> Sprite {
        let value = self.property(name, property);
        let Some(refr) = parse_image_ref(&value) else {
            return Sprite::default();
        };
        self.sprite(&refr.set, &refr.image)
    }

    pub fn bitmap_font(&self, name: &str) -> Vec<(Sprite, f32, f32)> {
        let Some(handle) = &self.0 else {
            return Vec::new();
        };
        let texture = handle.bitmap_font_texture(name);
        if texture == 0 {
            return Vec::new();
        }
        let mut glyphs = Vec::new();
        for digit in 0..10 {
            let codepoint = 48 + digit;
            let w = handle.bitmap_font_glyph(name, codepoint, 0);
            let h = handle.bitmap_font_glyph(name, codepoint, 1);
            if w <= 0. || h <= 0. {
                return Vec::new();
            }
            glyphs.push((
                Sprite::from_parts(
                    texture,
                    [
                        handle.bitmap_font_glyph(name, codepoint, 2),
                        handle.bitmap_font_glyph(name, codepoint, 3),
                        handle.bitmap_font_glyph(name, codepoint, 4),
                        handle.bitmap_font_glyph(name, codepoint, 5),
                    ],
                ),
                w,
                h,
            ));
        }
        glyphs
    }
}

pub(crate) fn bitmap_level(
    glyphs: &[(Sprite, f32, f32)],
    ui: &ComRc<IUiHost>,
    value: i32,
    rect: Rect,
    ox: f32,
    oy: f32,
    scale: f32,
) -> bool {
    if glyphs.len() != 10 || rect.w <= 0. || rect.h <= 0. {
        return false;
    }
    let rows: &[i32] = match level_digits(value) {
        [0, -1, _] => &[0],
        [digit, -1, _] => &[digit, -1, -1],
        [tens, 0, -1] => &[tens, -1, 0, -1, -1],
        [tens, zero, ones] => &[tens, zero, ones, -1, -1],
    };
    let height = glyphs.iter().map(|(_, _, h)| *h).fold(0_f32, f32::max);
    let y = rect.y + (rect.h - height * rows.len() as f32) / 2.;
    for (row, digit) in rows.iter().enumerate() {
        if *digit < 0 {
            continue;
        }
        let (sprite, w, h) = &glyphs[*digit as usize];
        sprite.draw(
            ui,
            Rect {
                x: rect.x + (rect.w - w) / 2.,
                y: y + row as f32 * height,
                w: *w,
                h: *h,
            },
            ox,
            oy,
            scale,
        );
    }
    true
}

fn level_digits(value: i32) -> [i32; 3] {
    match value {
        1..=9 => [value, -1, -1],
        10..=99 if value % 10 == 0 => [value / 10, 0, -1],
        10..=99 => [value / 10, 0, value % 10],
        _ => [0, -1, -1],
    }
}

pub(super) fn bitmap_level_line(
    glyphs: &[(Sprite, f32, f32)],
    ui: &ComRc<IUiHost>,
    value: i32,
    rect: Rect,
    scale: f32,
) {
    if glyphs.len() != 10 {
        return;
    }
    let mut x = 0.;
    for digit in level_digits(value)
        .into_iter()
        .take_while(|digit| *digit >= 0)
    {
        let (sprite, w, h) = &glyphs[digit as usize];
        sprite.draw_tinted(
            ui,
            Rect {
                x,
                y: (rect.h - h) / 2.,
                w: *w,
                h: *h,
            },
            rect.x,
            rect.y,
            scale,
            [251. / 255., 1., 216. / 255.],
        );
        x += w;
    }
}

pub(super) fn confirmation_text(painter: NativePainter<'_>, r: Rect, prefix: &str, name: &str) {
    if r.w <= 0. || r.h <= 0. || painter.scale <= 0. {
        return;
    }
    let line_height = painter.ui.text_line_height_native(0, 13.);
    if line_height <= 0. {
        return;
    }
    painter.clipped(r, |painter| {
        let (mut x, mut y) = (0., 0.);
        for (index, value) in [prefix, name, "吗？"].into_iter().enumerate() {
            let color = if index == 1 {
                [1., 187. / 255., 0., 1.]
            } else {
                [1.; 4]
            };
            let (mut run, mut width) = (String::new(), 0.);
            for ch in value.chars() {
                let mut glyph = [0; 4];
                let advance = painter
                    .ui
                    .text_width_native(0, 13., ch.encode_utf8(&mut glyph));
                if ch == '\n' || (x + width > 0. && x + width + advance > r.w) {
                    if !run.is_empty() {
                        painter.font_label([r.x + x, r.y + y], 0., 0, color, &run);
                    }
                    x = 0.;
                    y += line_height;
                    run.clear();
                    width = 0.;
                }
                if y >= r.h {
                    break;
                }
                if ch != '\n' {
                    run.push(ch);
                    width += advance;
                }
            }
            if !run.is_empty() {
                painter.font_label([r.x + x, r.y + y], 0., 0, color, &run);
            }
            x += width;
        }
    });
}

#[derive(Clone, Default)]
pub(crate) struct ListChrome {
    pub row_sep: Sprite,
    pub selection: Sprite,
    pub hover: Sprite,
    pub col_sep: Sprite,
    pub track: Sprite,
    pub up: [Sprite; 3],
    pub down: [Sprite; 3],
    pub thumb: [Sprite; 3],
    pub thumb_hover: [Sprite; 3],
}

impl ListChrome {
    /// Resolves all list & vertical-scrollbar sprites from an
    /// `OiramLook/MultiColumnList` window's declared XML `ol*` properties.
    pub fn from_window(art: &NativeLayout, window: &str) -> Self {
        let prop = |name: &str| art.property_sprite(window, name);
        Self {
            row_sep: prop("olRowSegImage"),
            selection: prop("olSelectionBrushImage"),
            hover: prop("olHoverRowImage"),
            col_sep: prop("olColumnSegImage"),
            track: prop("olxVertScrollbarBodyImage"),
            up: [
                prop("olxVertScrollbarxUpButtonNormalImage"),
                prop("olxVertScrollbarxUpButtonHighlightImage"),
                prop("olxVertScrollbarxUpButtonPushedImage"),
            ],
            down: [
                prop("olxVertScrollbarxDownButtonNormalImage"),
                prop("olxVertScrollbarxDownButtonHighlightImage"),
                prop("olxVertScrollbarxDownButtonPushedImage"),
            ],
            thumb: [
                prop("olxVertScrollbarxThumbNormalTopImage"),
                prop("olxVertScrollbarxThumbNormalMiddleImage"),
                prop("olxVertScrollbarxThumbNormalBottomImage"),
            ],
            thumb_hover: [
                prop("olxVertScrollbarxThumbHighlightTopImage"),
                prop("olxVertScrollbarxThumbHighlightMiddleImage"),
                prop("olxVertScrollbarxThumbHighlightBottomImage"),
            ],
        }
    }

    pub fn draw_thumb(
        &self,
        ui: &ComRc<IUiHost>,
        thumb: Rect,
        cap_h: f32,
        hovered: bool,
        ox: f32,
        oy: f32,
        scale: f32,
    ) {
        let parts = if hovered {
            &self.thumb_hover
        } else {
            &self.thumb
        };
        let mid_h = (thumb.h - cap_h * 2.).max(0.);
        parts[0].draw(ui, Rect { h: cap_h, ..thumb }, ox, oy, scale);
        if mid_h > 0. {
            parts[1].draw(
                ui,
                Rect {
                    y: thumb.y + cap_h,
                    h: mid_h,
                    ..thumb
                },
                ox,
                oy,
                scale,
            );
        }
        parts[2].draw(
            ui,
            Rect {
                y: thumb.y + thumb.h - cap_h,
                h: cap_h,
                ..thumb
            },
            ox,
            oy,
            scale,
        );
    }
}

#[derive(Clone, Default)]
pub(crate) struct SaveRows {
    frames: Vec<Sprite>,
    portraits: Vec<Sprite>,
    arrows: Vec<Sprite>,
}

#[derive(Clone, Copy)]
pub(super) struct SaveRowWindow {
    pub bounds: Rect,
    pub page: i32,
    pub first: i32,
    pub selected: i32,
}

pub(super) struct SaveRow {
    pub slot: i32,
    pub selected: bool,
    pub bounds: Rect,
}

pub(super) struct PreparedSaveRows {
    bounds: Rect,
    rows: Vec<(SaveRow, SaveRowContent)>,
}

enum SaveRowContent {
    Empty,
    Unreadable,
    Readable {
        leader: i32,
        level: String,
        details: [String; 4],
        thumbnail: Option<ComRc<ISprite>>,
    },
}

impl SaveRowWindow {
    pub fn row(self, visible: i32) -> Option<SaveRow> {
        let index = self.first + visible;
        (0..10).contains(&index).then(|| SaveRow {
            slot: self.page * 10 + index + 1,
            selected: self.selected == index,
            bounds: SaveRows::row(self.bounds, visible),
        })
    }

    pub fn hit_bounds(self, mut rect: Rect) -> UiRect {
        rect.h = rect.h.min((self.bounds.y + self.bounds.h - rect.y).max(0.));
        UiRect::new(rect.x, rect.y, rect.w, rect.h)
    }
}

impl SaveRows {
    pub fn new(handle: Option<ComRc<IUiLayoutHandle>>, mask: &str) -> Self {
        let art = NativeLayout(handle);
        let frames = vec![
            art.sprite("kuang0", "kuang21"),
            art.sprite("kuang20", "kuang21"),
            art.sprite("gy0", "xuanzhekuang2"),
        ];
        let portraits = (1..=4)
            .map(|role| art.sprite("gy0", &format!("tou{role}")))
            .collect();
        let arrows = vec![
            art.sprite("gy0", "fangjiao"),
            art.sprite("gy0", "fangjiaob"),
        ];
        art.image(mask, 0, "gy0", "touming");
        Self {
            frames,
            portraits,
            arrows,
        }
    }

    pub fn row(list: Rect, visible: i32) -> Rect {
        Rect {
            x: list.x + 2.,
            y: list.y + 26. + visible as f32 * 91.,
            w: 601_f32.min(list.w - 34.),
            h: 91.,
        }
    }

    pub fn arrow(list: Rect, direction: i32) -> Rect {
        Rect {
            x: list.x + list.w - 32.,
            y: if direction == 0 {
                list.y
            } else {
                list.y + list.h - 23.
            },
            w: 32.,
            h: 23.,
        }
    }

    pub fn paint(
        &self,
        painter: NativePainter<'_>,
        slots: &ComRc<IPal4SaveSlots>,
        window: SaveRowWindow,
    ) {
        self.present(painter, &Self::prepare(slots, window));
    }

    pub(super) fn prepare(
        slots: &ComRc<IPal4SaveSlots>,
        window: SaveRowWindow,
    ) -> PreparedSaveRows {
        let rows = (0..4)
            .filter_map(|index| window.row(index))
            .map(|row| {
                let slot = row.slot;
                let content = match slots.status(slot) {
                    1 => SaveRowContent::Readable {
                        leader: slots.leader(slot),
                        level: format!("{}级", slots.level(slot)),
                        details: std::array::from_fn(|i| slots.detail(slot, i as i32).to_owned()),
                        thumbnail: slots.thumbnail(slot),
                    },
                    2 => SaveRowContent::Unreadable,
                    _ => SaveRowContent::Empty,
                };
                (row, content)
            })
            .collect();
        PreparedSaveRows {
            bounds: window.bounds,
            rows,
        }
    }

    pub(super) fn present(&self, painter: NativePainter<'_>, page: &PreparedSaveRows) {
        painter.clipped(page.bounds, |painter| {
            self.paint_content(painter, page, Rect::default());
        });
        self.paint_arrows(painter, page.bounds);
    }

    pub(super) fn paint_node(&self, painter: NativePainter<'_>, page: &PreparedSaveRows) {
        self.paint_content(painter, page, page.bounds);
    }

    fn paint_content(&self, painter: NativePainter<'_>, page: &PreparedSaveRows, origin: Rect) {
        let text = |x, y, width, value: &str| {
            painter.clipped_label(
                Rect {
                    x,
                    y,
                    w: width,
                    h: 20.,
                },
                value,
            )
        };
        for (row, content) in &page.rows {
            let SaveRow {
                slot,
                selected,
                bounds,
            } = *row;
            let r = bounds.relative_to(origin);
            if self.frames.len() == 3 {
                let readable = matches!(content, SaveRowContent::Readable { .. });
                painter.sprite(&self.frames[usize::from(readable)], r);
                if selected {
                    painter.sprite(&self.frames[2], r);
                }
            }
            text(r.x + 7., r.y + 35., 26., &slot.to_string());
            if let SaveRowContent::Readable {
                leader,
                level,
                details,
                thumbnail,
            } = content
            {
                if let Some(portrait) = usize::try_from(*leader)
                    .ok()
                    .and_then(|i| self.portraits.get(i))
                {
                    painter.sprite(
                        portrait,
                        Rect {
                            x: r.x + 26.,
                            y: r.y + 4.,
                            w: 53.,
                            h: 65.,
                        },
                    );
                }
                text(r.x + 42., r.y + 73., 90., level);
                text(r.x + 258., r.y + 10., 228., &details[0]);
                text(r.x + 258., r.y + 37., 65., &details[2]);
                text(r.x + 324., r.y + 37., 162., &details[1]);
                text(r.x + 258., r.y + 64., 228., &details[3]);
                if let Some(image) = thumbnail {
                    painter.texture(
                        image.com_id(),
                        Rect {
                            x: r.x + 495.,
                            y: r.y + 7.,
                            w: 98.,
                            h: 75.,
                        },
                    );
                }
            } else if matches!(content, SaveRowContent::Unreadable) {
                text(r.x + 258., r.y + 37., 228., "存档损坏或无法读取");
            }
        }
    }

    pub(super) fn paint_arrows(&self, painter: NativePainter<'_>, bounds: Rect) {
        if self.arrows.len() == 2 {
            for (direction, arrow) in self.arrows.iter().enumerate() {
                painter.sprite(arrow, Self::arrow(bounds, direction as i32));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scrolled_text_block_shares_scaled_wrapping_and_keeps_its_viewport_fixed() {
        use radiance_scripting::services::ui_host_recording::{RecordingUiHost, UiCall};

        let (recording, ui) = RecordingUiHost::create();
        let painter = NativePainter::new(&ui, [17., 23.], 1.5);
        let block = NativeTextBlock::new(
            Rect {
                x: 10.,
                y: 20.,
                w: 13.,
                h: 35.,
            },
            1,
            8.,
        );
        let text = String::from("ABC\nD");
        assert_eq!(block.height(painter, &text), 55.);
        block.paint_scrolled(painter, &text, 10.);
        let calls = recording.calls.borrow();
        assert!(matches!(
            calls.first(),
            Some(UiCall::ClipRect {
                x0: 32.,
                y0: 53.,
                x1: 51.5,
                y1: 105.5,
            })
        ));
        let lines: Vec<_> = calls
            .iter()
            .filter_map(|call| match call {
                UiCall::TextAt { x, y, s, .. } => Some((*x, *y, s.as_str())),
                _ => None,
            })
            .collect();
        assert_eq!(
            lines,
            [(32., 38., "AB"), (32., 69.5, "C"), (32., 101., "D")]
        );
    }

    #[test]
    fn installed_artwork_uses_live_control_state_in_authored_order() {
        use radiance::ui::{StateVisuals, UiPointer, UiSprite, UiVisual};
        use radiance_scripting::services::ui_host_recording::{RecordingUiHost, UiCall};

        let rect = Rect {
            x: 0.,
            y: 0.,
            w: 40.,
            h: 20.,
        };
        let sprite = |texture_id| {
            UiVisual::Sprite(UiSprite {
                texture_id,
                uv: [0., 0., 1., 1.],
            })
        };
        let mut controls = UiTree::from_roots(vec![hit_button(0, "button", rect)]);
        let mut button = hit_button(42, "button", rect);
        button.state_visuals = Some(StateVisuals {
            normal: sprite(2),
            pressed: sprite(3),
            disabled: sprite(4),
            ..StateVisuals::default()
        });
        let mut backing = UiNode::new(1, "backing", button.rect, ControlKind::Static);
        backing.visual = sprite(1);
        let mut artwork = UiTree::from_roots(vec![backing, button]);
        let bindings = ArtworkBindings::new("fixture", &artwork, &controls, ["button"]);
        artwork.roots_mut()[1].name = "renamed after installation".into();

        let (recording, ui) = RecordingUiHost::create();
        let textures = || {
            recording
                .calls
                .borrow()
                .iter()
                .filter_map(|call| match call {
                    UiCall::ImageRect { texture_com_id, .. } => Some(*texture_com_id),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let (frame, _) = controls.update_frame(
            &ui,
            [0.; 2],
            [1.; 2],
            UiPointer::new([10., 10.], true, true),
            None,
        );
        bindings
            .prepare(artwork.clone(), [0.; 2], 1., &controls, &frame)
            .paint(&ui);
        assert_eq!(textures(), [1, 3]);

        recording.calls.borrow_mut().clear();
        controls.root_mut().enabled = false;
        let (frame, _) = controls.update_frame(&ui, [0.; 2], [1.; 2], UiPointer::disabled(), None);
        bindings
            .prepare(artwork.clone(), [0.; 2], 1., &controls, &frame)
            .paint(&ui);
        assert_eq!(textures(), [1, 4]);

        artwork.roots_mut()[1].custom_paint = true;
        let paint = |surface: &dyn UiSurface, ctx: UiPaintContext| {
            assert!(!ctx.enabled);
            surface.draw_texture(5, ctx.bounds);
        };
        for (control_visible, art_visible, expected) in [
            (false, true, &[1][..]),
            (true, false, &[1][..]),
            (true, true, &[1, 4, 5][..]),
        ] {
            recording.calls.borrow_mut().clear();
            controls.root_mut().visible = control_visible;
            artwork.roots_mut()[1].visible = art_visible;
            let (frame, _) =
                controls.update_frame(&ui, [0.; 2], [1.; 2], UiPointer::disabled(), None);
            let prepared = bindings.prepare(artwork.clone(), [0.; 2], 1., &controls, &frame);
            prepared
                .artwork
                .paint_frame_with(&ui, &prepared.resolved, &paint);
            assert_eq!(textures(), expected);
            assert_eq!(artwork.roots()[1].visible, art_visible);
        }
    }

    #[test]
    fn native_ui_fit_hit_tests_and_save_rows() {
        let (fitted, scale) = Rect {
            x: 0.,
            y: 0.,
            w: 1200.,
            h: 600.,
        }
        .fit(800., 600.);
        assert_eq!(
            (fitted.x, fitted.y, fitted.w, fitted.h, scale),
            (200., 0., 800., 600., 1.)
        );
        assert!(!fitted.contains(200., 600.));
        assert!(fitted.contains(200., 599.));
        let list = Rect {
            x: 10.,
            y: 20.,
            w: 640.,
            h: 400.,
        };
        assert_eq!(
            SaveRows::row(list, 0),
            Rect {
                x: 12.,
                y: 46.,
                w: 601.,
                h: 91.
            }
        );
        assert_eq!(
            SaveRows::arrow(list, 1),
            Rect {
                x: 618.,
                y: 397.,
                w: 32.,
                h: 23.
            }
        );
    }
}
