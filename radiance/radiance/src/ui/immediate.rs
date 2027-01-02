//! Backend-independent immediate-mode UI facade for temporary Rust screens
//! and debug overlays.
//!
//! All text, buttons, combos, and selectables route through [`CachedWidgets`]
//! so screens use [`UiTextService`](crate::ui::UiTextService) automatically
//! without importing `imgui`, raw draw lists, or font handles.

use std::{cell::RefCell, rc::Rc};

use imgui::Ui;

use crate::imgui::{CachedWidgets, ImguiContext, ImguiUiSurface, TextureResolver};
use crate::rendering::{RenderTarget, Sprite};
use crate::ui::{UiDrawLayer, UiFont, UiSurface};

/// Style color slots matching `IUiHost::push_style_color`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(i32)]
pub enum UiStyleColor {
    Text = imgui::StyleColor::Text as i32,
    TextDisabled = imgui::StyleColor::TextDisabled as i32,
    WindowBg = imgui::StyleColor::WindowBg as i32,
    Button = imgui::StyleColor::Button as i32,
    ButtonHovered = imgui::StyleColor::ButtonHovered as i32,
    ButtonActive = imgui::StyleColor::ButtonActive as i32,
    Border = imgui::StyleColor::Border as i32,
}

impl UiStyleColor {
    pub(crate) fn to_imgui(self) -> imgui::StyleColor {
        match self {
            Self::Text => imgui::StyleColor::Text,
            Self::TextDisabled => imgui::StyleColor::TextDisabled,
            Self::WindowBg => imgui::StyleColor::WindowBg,
            Self::Button => imgui::StyleColor::Button,
            Self::ButtonHovered => imgui::StyleColor::ButtonHovered,
            Self::ButtonActive => imgui::StyleColor::ButtonActive,
            Self::Border => imgui::StyleColor::Border,
        }
    }
}

/// Snapshot of active style metrics and colors for custom retained controls
/// embedded inside an immediate window.
#[derive(Clone, Copy, Debug)]
pub struct ImmediateFrameMetrics {
    pub frame_padding: [f32; 2],
    pub item_spacing: [f32; 2],
    pub frame_height: f32,
    pub frame_height_with_spacing: f32,
    pub frame_rounding: f32,
    pub frame_border_size: f32,
    pub button_color: [f32; 4],
    pub button_hovered_color: [f32; 4],
    pub button_active_color: [f32; 4],
    pub border_color: [f32; 4],
    pub separator_color: [f32; 4],
    pub text_color: [f32; 4],
    pub text_disabled_color: [f32; 4],
}

/// Interaction state returned by [`ImmediateUi::invisible_button`].
#[derive(Clone, Copy, Debug, Default)]
pub struct ImmediateButtonState {
    pub clicked: bool,
    pub hovered: bool,
    pub active: bool,
}

/// Configuration for [`UiManager::with_immediate_window`](crate::radiance::UiManager::with_immediate_window).
#[derive(Clone, Copy, Debug)]
pub struct ImmediateWindowOptions {
    pub position: Option<[f32; 2]>,
    pub pivot: Option<[f32; 2]>,
    pub size: Option<[f32; 2]>,
    pub auto_resize: bool,
    pub movable: bool,
    pub resizable: bool,
    pub collapsible: bool,
    pub title_bar: bool,
    pub draw_background: bool,
    pub bg_alpha: Option<f32>,
    pub window_bg: Option<[f32; 4]>,
    pub scroll_bar: bool,
    pub save_settings: bool,
    pub no_focus_on_appearing: bool,
    pub focused: bool,
    pub no_bring_to_front_on_focus: bool,
    pub no_inputs: bool,
    pub window_padding: Option<[f32; 2]>,
    pub window_border_size: Option<f32>,
}

impl Default for ImmediateWindowOptions {
    fn default() -> Self {
        Self {
            position: None,
            pivot: None,
            size: None,
            auto_resize: false,
            movable: true,
            resizable: true,
            collapsible: true,
            title_bar: true,
            draw_background: true,
            bg_alpha: None,
            window_bg: None,
            scroll_bar: true,
            save_settings: true,
            no_focus_on_appearing: false,
            focused: false,
            no_bring_to_front_on_focus: false,
            no_inputs: false,
            window_padding: None,
            window_border_size: None,
        }
    }
}

impl ImmediateWindowOptions {
    /// Auto-sized, non-movable, titleless modal centered on `display`.
    pub fn centered_modal(display: [f32; 2]) -> Self {
        Self {
            position: Some([display[0] * 0.5, display[1] * 0.5]),
            pivot: Some([0.5, 0.5]),
            auto_resize: true,
            movable: false,
            resizable: false,
            collapsible: false,
            title_bar: false,
            bg_alpha: Some(0.92),
            ..Self::default()
        }
    }

    /// Transparent, decoration-free fullscreen overlay covering `display`.
    pub fn fullscreen_overlay(display: [f32; 2]) -> Self {
        Self {
            position: Some([0.0, 0.0]),
            size: Some(display),
            movable: false,
            resizable: false,
            collapsible: false,
            title_bar: false,
            draw_background: false,
            window_padding: Some([0.0, 0.0]),
            ..Self::default()
        }
    }

    pub fn position(mut self, pos: [f32; 2]) -> Self {
        self.position = Some(pos);
        self
    }

    pub fn auto_resize(mut self, value: bool) -> Self {
        self.auto_resize = value;
        self
    }

    pub fn movable(mut self, value: bool) -> Self {
        self.movable = value;
        self
    }

    pub fn resizable(mut self, value: bool) -> Self {
        self.resizable = value;
        self
    }

    pub fn collapsible(mut self, value: bool) -> Self {
        self.collapsible = value;
        self
    }

    pub fn title_bar(mut self, value: bool) -> Self {
        self.title_bar = value;
        self
    }

    pub fn bg_alpha(mut self, alpha: f32) -> Self {
        self.bg_alpha = Some(alpha);
        self
    }

    pub fn no_inputs(mut self, value: bool) -> Self {
        self.no_inputs = value;
        self
    }

    pub fn window_border_size(mut self, size: f32) -> Self {
        self.window_border_size = Some(size);
        self
    }
}

/// Scoped immediate-mode UI builder exposed inside
/// [`UiManager::with_immediate_window`](crate::radiance::UiManager::with_immediate_window).
/// This is a migration facade; add capabilities only to unblock existing migrations.
pub struct ImmediateUi<'a> {
    ui: &'a Ui,
    context: Option<&'a ImguiContext>,
    textures: Option<Rc<RefCell<dyn TextureResolver>>>,
    widgets: Option<CachedWidgets<'a>>,
    dpi_scale: f32,
}

impl<'a> ImmediateUi<'a> {
    /// Construct a temporary [`ImmediateUi`] backed directly by a raw `imgui::Ui`
    /// for unit tests that build an ephemeral `imgui::Context`.
    #[cfg(any(test, feature = "test-support"))]
    pub fn with_raw_ui_for_test<R>(ui: &'a Ui, body: impl FnOnce(&ImmediateUi<'a>) -> R) -> R {
        let scope = ImmediateUi {
            ui,
            context: None,
            textures: None,
            widgets: None,
            dpi_scale: 1.0,
        };
        body(&scope)
    }

    pub(crate) fn run_window<R>(
        ui: &'a Ui,
        context: &'a ImguiContext,
        textures: Option<Rc<RefCell<dyn TextureResolver>>>,
        dpi_scale: f32,
        title: &str,
        options: ImmediateWindowOptions,
        body: impl FnOnce(&ImmediateUi<'a>) -> R,
    ) -> Option<R> {
        let padding_token = options
            .window_padding
            .map(|p| ui.push_style_var(imgui::StyleVar::WindowPadding(p)));
        let border_token = options
            .window_border_size
            .map(|b| ui.push_style_var(imgui::StyleVar::WindowBorderSize(b)));
        let bg_token = options
            .window_bg
            .map(|c| ui.push_style_color(imgui::StyleColor::WindowBg, c));
        let mut window = ui
            .window(title)
            .always_auto_resize(options.auto_resize)
            .movable(options.movable)
            .resizable(options.resizable)
            .collapsible(options.collapsible)
            .title_bar(options.title_bar)
            .draw_background(options.draw_background)
            .scroll_bar(options.scroll_bar)
            .save_settings(options.save_settings)
            .focus_on_appearing(!options.no_focus_on_appearing)
            .bring_to_front_on_focus(!options.no_bring_to_front_on_focus);
        if options.focused {
            window = window.focused(true);
        }
        if options.no_inputs {
            window = window.no_inputs();
        }
        if let Some(pos) = options.position {
            window = window.position(pos, imgui::Condition::Always);
        }
        if let Some(pivot) = options.pivot {
            window = window.position_pivot(pivot);
        }
        if let Some(size) = options.size {
            window = window.size(size, imgui::Condition::Always);
        }
        if let Some(alpha) = options.bg_alpha {
            window = window.bg_alpha(alpha);
        }
        let result = window.build(|| {
            let scope = ImmediateUi {
                ui,
                context: Some(context),
                textures,
                widgets: Some(CachedWidgets::new(context, ui)),
                dpi_scale,
            };
            body(&scope)
        });
        drop(bg_token);
        drop(border_token);
        drop(padding_token);
        result
    }

    pub(crate) fn run_modal_popup<R>(
        ui: &'a Ui,
        context: &'a ImguiContext,
        textures: Option<Rc<RefCell<dyn TextureResolver>>>,
        dpi_scale: f32,
        title: &str,
        body: impl FnOnce(&ImmediateUi<'a>) -> R,
    ) -> Option<R> {
        ui.modal_popup(title, || {
            let scope = ImmediateUi {
                ui,
                context: Some(context),
                textures,
                widgets: Some(CachedWidgets::new(context, ui)),
                dpi_scale,
            };
            body(&scope)
        })
    }

    pub fn close_current_popup(&self) {
        self.ui.close_current_popup();
    }

    pub fn text(&self, text: impl AsRef<str>) {
        if let Some(widgets) = &self.widgets {
            widgets.text(text.as_ref());
        } else {
            self.ui.text(text.as_ref());
        }
    }

    pub fn text_colored(&self, color: [f32; 4], text: impl AsRef<str>) {
        if let Some(widgets) = &self.widgets {
            widgets.text_colored(color, text.as_ref());
        } else {
            self.ui.text_colored(color, text.as_ref());
        }
    }

    pub fn button(&self, id: &str, label: &str) -> bool {
        if let Some(widgets) = &self.widgets {
            widgets.button(id, label)
        } else {
            self.ui.button(label)
        }
    }

    pub fn checkbox(&self, label: &str, value: &mut bool) -> bool {
        if let Some(widgets) = &self.widgets {
            widgets.checkbox(label, value)
        } else {
            self.ui.checkbox(label, value)
        }
    }

    pub fn combo<R>(&self, id: &str, preview: &str, body: impl FnOnce() -> R) -> Option<R> {
        if let Some(widgets) = &self.widgets {
            widgets.combo(id, preview, body)
        } else {
            self.ui.begin_combo(id, preview).map(|_token| body())
        }
    }

    pub fn selectable(&self, id: &str, label: &str, selected: bool) -> bool {
        if let Some(widgets) = &self.widgets {
            widgets.selectable(id, label, selected)
        } else {
            self.ui.selectable_config(label).selected(selected).build()
        }
    }

    pub fn selectable_with_size(&self, label: &str, selected: bool, size: [f32; 2]) -> bool {
        if let Some(widgets) = &self.widgets {
            widgets.selectable_with_size(label, selected, size)
        } else {
            self.ui
                .selectable_config(label)
                .selected(selected)
                .size(size)
                .build()
        }
    }

    pub fn separator(&self) {
        self.ui.separator();
    }

    pub fn same_line(&self) {
        self.ui.same_line();
    }

    pub fn same_line_with_spacing(&self, offset_from_start_x: f32, spacing: f32) {
        self.ui.same_line_with_spacing(offset_from_start_x, spacing);
    }

    pub fn new_line(&self) {
        self.ui.new_line();
    }

    pub fn spacing(&self) {
        self.ui.spacing();
    }

    pub fn dummy(&self, size: [f32; 2]) {
        self.ui.dummy(size);
    }

    pub fn set_next_item_width(&self, width: f32) {
        self.ui.set_next_item_width(width);
    }

    pub fn cursor_pos(&self) -> [f32; 2] {
        self.ui.cursor_pos()
    }

    pub fn set_cursor_pos(&self, pos: [f32; 2]) {
        self.ui.set_cursor_pos(pos);
    }

    pub fn cursor_screen_pos(&self) -> [f32; 2] {
        self.ui.cursor_screen_pos()
    }

    pub fn is_window_hovered(&self) -> bool {
        self.ui.is_window_hovered()
    }

    pub fn current_font_size(&self) -> f32 {
        self.ui.current_font_size()
    }

    pub fn calc_text_size(&self, text: &str) -> [f32; 2] {
        self.widgets.as_ref().map_or_else(
            || self.ui.calc_text_size(text),
            |widgets| widgets.text_size(text),
        )
    }

    pub fn set_window_font_scale(&self, scale: f32) {
        self.ui.set_window_font_scale(scale);
    }

    pub fn with_disabled<R>(&self, disabled: bool, body: impl FnOnce() -> R) -> R {
        let _token = self.ui.begin_disabled(disabled);
        body()
    }

    pub fn with_id<R>(&self, id: usize, body: impl FnOnce() -> R) -> R {
        let _token = self.ui.push_id_usize(id);
        body()
    }

    pub fn with_item_spacing<R>(&self, spacing: [f32; 2], body: impl FnOnce() -> R) -> R {
        let _token = self
            .ui
            .push_style_var(imgui::StyleVar::ItemSpacing(spacing));
        body()
    }

    pub fn with_native_game_font<R>(&self, body: impl FnOnce() -> R) -> R {
        let _font = crate::imgui::native_game_font().map(|(font, _)| self.ui.push_font(font));
        body()
    }

    pub fn with_large_game_font<R>(&self, body: impl FnOnce() -> R) -> R {
        let _font = crate::imgui::game_font(crate::imgui::GameFontSize::LARGE)
            .map(|font| self.ui.push_font(font));
        body()
    }

    pub fn text_line_height(&self) -> f32 {
        self.ui.text_line_height()
    }

    pub fn with_text_wrap_pos<R>(&self, wrap_pos_x: f32, body: impl FnOnce() -> R) -> R {
        let _wrap = self.ui.push_text_wrap_pos_with_pos(wrap_pos_x);
        body()
    }

    pub fn draw_text_at(&self, pos: [f32; 2], color: [f32; 4], text: &str) {
        self.with_window_surface(|surface| {
            surface.draw_text_with_font(UiFont::Current, pos, None, 0., color, text);
        });
    }

    pub fn invisible_button(&self, id: &str, size: [f32; 2]) -> ImmediateButtonState {
        let clicked = self.ui.invisible_button(id, size);
        ImmediateButtonState {
            clicked,
            hovered: self.ui.is_item_hovered(),
            active: self.ui.is_item_active(),
        }
    }

    pub fn frame_metrics(&self) -> ImmediateFrameMetrics {
        let style = self.ui.clone_style();
        let color = |kind| {
            let mut rgba = self.ui.style_color(kind);
            rgba[3] *= style.alpha;
            rgba
        };
        ImmediateFrameMetrics {
            frame_padding: style.frame_padding,
            item_spacing: style.item_spacing,
            frame_height: self.ui.frame_height(),
            frame_height_with_spacing: self.ui.frame_height_with_spacing(),
            frame_rounding: style.frame_rounding,
            frame_border_size: style.frame_border_size,
            button_color: color(imgui::StyleColor::Button),
            button_hovered_color: color(imgui::StyleColor::ButtonHovered),
            button_active_color: color(imgui::StyleColor::ButtonActive),
            border_color: color(imgui::StyleColor::Border),
            separator_color: color(imgui::StyleColor::Separator),
            text_color: color(imgui::StyleColor::Text),
            text_disabled_color: self.ui.style_color(imgui::StyleColor::TextDisabled),
        }
    }

    pub fn draw_sprite(
        &self,
        sprite: &Sprite,
        pos: [f32; 2],
        size: [f32; 2],
        uv0: [f32; 2],
        uv1: [f32; 2],
        tint: [f32; 4],
    ) {
        let draw = self.ui.get_window_draw_list();
        draw.add_image(
            sprite.imgui_texture_id(),
            pos,
            [pos[0] + size[0], pos[1] + size[1]],
        )
        .uv_min(uv0)
        .uv_max(uv1)
        .col(tint)
        .build();
    }

    pub fn draw_render_target(&self, target: &dyn RenderTarget, pos: [f32; 2], size: [f32; 2]) {
        let texture = imgui::TextureId::new(target.imgui_texture_id() as usize);
        self.ui
            .get_window_draw_list()
            .add_image(texture, pos, [pos[0] + size[0], pos[1] + size[1]])
            .build();
    }

    pub fn button_with_size(&self, label: &str, size: [f32; 2]) -> bool {
        if let Some(widgets) = &self.widgets {
            widgets.button_with_size(label, size)
        } else {
            self.ui.button_with_size(label, size)
        }
    }

    pub fn text_wrapped(&self, text: impl AsRef<str>) {
        if let Some(widgets) = &self.widgets {
            widgets.text_wrapped(text);
        } else {
            self.ui.text_wrapped(text);
        }
    }

    pub fn image(
        &self,
        sprite: &Sprite,
        size: [f32; 2],
        uv0: [f32; 2],
        uv1: [f32; 2],
        tint: [f32; 4],
    ) {
        imgui::Image::new(sprite.imgui_texture_id(), size)
            .uv0(uv0)
            .uv1(uv1)
            .tint_col(tint)
            .build(self.ui);
    }

    pub fn with_style_color<R>(
        &self,
        color: UiStyleColor,
        value: [f32; 4],
        body: impl FnOnce() -> R,
    ) -> R {
        let _token = self.ui.push_style_color(color.to_imgui(), value);
        body()
    }

    pub fn is_item_hovered(&self) -> bool {
        self.ui.is_item_hovered()
    }

    pub fn is_item_hovered_when_disabled(&self) -> bool {
        self.ui
            .is_item_hovered_with_flags(imgui::ItemHoveredFlags::ALLOW_WHEN_DISABLED)
    }

    pub fn is_item_hovered_overlapped(&self, allow_overlapped: bool) -> bool {
        let mut flags = imgui::ItemHoveredFlags::ALLOW_WHEN_BLOCKED_BY_ACTIVE_ITEM;
        if allow_overlapped {
            flags |= imgui::ItemHoveredFlags::ALLOW_WHEN_OVERLAPPED;
        }
        self.ui.is_item_hovered_with_flags(flags)
    }

    pub fn is_window_hovered_blocked(&self) -> bool {
        self.ui.is_window_hovered_with_flags(
            imgui::WindowHoveredFlags::ALLOW_WHEN_BLOCKED_BY_ACTIVE_ITEM,
        )
    }

    pub fn is_item_active(&self) -> bool {
        self.ui.is_item_active()
    }

    pub fn is_any_item_hovered(&self) -> bool {
        self.ui.is_any_item_hovered()
    }

    pub fn is_any_item_active(&self) -> bool {
        self.ui.is_any_item_active()
    }

    pub fn is_item_clicked(&self) -> bool {
        self.ui.is_item_clicked()
    }

    pub fn is_key_pressed_no_repeat(&self, key: crate::ui::UiKey) -> bool {
        self.ui.is_key_pressed_no_repeat(key.to_imgui())
    }

    pub fn is_key_down(&self, key: crate::ui::UiKey) -> bool {
        self.ui.is_key_down(key.to_imgui())
    }

    pub fn is_mouse_button_clicked(&self, button: crate::ui::UiMouseButton) -> bool {
        self.ui.is_mouse_clicked(button)
    }

    pub fn is_mouse_button_down(&self, button: crate::ui::UiMouseButton) -> bool {
        self.ui.is_mouse_down(button)
    }

    pub fn is_mouse_button_released(&self, button: crate::ui::UiMouseButton) -> bool {
        self.ui.is_mouse_released(button)
    }

    pub fn progress_bar(&self, fraction: f32, size: [f32; 2], overlay: Option<&str>) {
        if let Some(widgets) = &self.widgets {
            widgets.progress_bar(fraction, size, overlay);
            return;
        }
        let mut bar = imgui::ProgressBar::new(fraction).size(size);
        if let Some(overlay) = overlay {
            bar = bar.overlay_text(overlay);
        }
        bar.build(self.ui);
    }

    pub fn draw_text_sized(&self, pos: [f32; 2], size: f32, color: [f32; 4], text: &str) {
        self.with_window_surface(|surface| {
            surface.draw_text_with_font(UiFont::Current, pos, Some(size), 0., color, text);
        });
    }

    pub fn window_pos(&self) -> [f32; 2] {
        self.ui.window_pos()
    }

    pub fn style_color(&self, color: UiStyleColor) -> [f32; 4] {
        self.ui.style_color(color.to_imgui())
    }

    pub fn is_mouse_clicked(&self) -> bool {
        self.ui.is_mouse_clicked(imgui::MouseButton::Left)
    }

    pub fn is_mouse_down(&self) -> bool {
        self.ui.is_mouse_down(imgui::MouseButton::Left)
    }

    pub fn mouse_pos(&self) -> [f32; 2] {
        self.ui.io().mouse_pos
    }

    pub fn mouse_delta(&self) -> [f32; 2] {
        self.ui.io().mouse_delta
    }

    pub fn mouse_wheel(&self) -> f32 {
        self.ui.io().mouse_wheel
    }

    pub fn display_size(&self) -> [f32; 2] {
        self.ui.io().display_size
    }

    pub fn measure_char_advance(&self, ch: char, size: f32) -> f32 {
        let mut utf8 = [0; 4];
        if let Some([width, _]) = self.context.and_then(|context| {
            context.measure_cached_text(
                self.ui.current_font().id(),
                size,
                0.,
                ch.encode_utf8(&mut utf8),
            )
        }) {
            return width;
        }
        unsafe {
            let font = imgui::sys::igGetFont();
            imgui::sys::ImFont_GetCharAdvance(font, ch as u32) * size / (*font).FontSize
        }
    }

    pub fn with_clip_rect<R>(
        &self,
        min: [f32; 2],
        max: [f32; 2],
        intersect: bool,
        body: impl FnOnce() -> R,
    ) -> R {
        struct ClipGuard(*mut imgui::sys::ImDrawList);
        impl Drop for ClipGuard {
            fn drop(&mut self) {
                unsafe { imgui::sys::ImDrawList_PopClipRect(self.0) };
            }
        }
        let draw_list = unsafe { imgui::sys::igGetWindowDrawList() };
        unsafe {
            imgui::sys::ImDrawList_PushClipRect(
                draw_list,
                imgui::sys::ImVec2 {
                    x: min[0],
                    y: min[1],
                },
                imgui::sys::ImVec2 {
                    x: max[0],
                    y: max[1],
                },
                intersect,
            );
        }
        let _guard = ClipGuard(draw_list);
        body()
    }

    pub fn draw_rect_filled(&self, pos: [f32; 2], size: [f32; 2], color: [f32; 4]) {
        let draw = self.ui.get_window_draw_list();
        draw.add_rect(pos, [pos[0] + size[0], pos[1] + size[1]], color)
            .filled(true)
            .build();
    }

    pub fn draw_rect(&self, pos: [f32; 2], size: [f32; 2], color: [f32; 4], thickness: f32) {
        let draw = self.ui.get_window_draw_list();
        draw.add_rect(pos, [pos[0] + size[0], pos[1] + size[1]], color)
            .thickness(thickness)
            .build();
    }

    pub fn draw_line(&self, p1: [f32; 2], p2: [f32; 2], color: [f32; 4], thickness: f32) {
        let draw = self.ui.get_window_draw_list();
        draw.add_line(p1, p2, color).thickness(thickness).build();
    }

    pub fn draw_circle_filled(&self, center: [f32; 2], radius: f32, color: [f32; 4]) {
        let draw = self.ui.get_window_draw_list();
        draw.add_circle(center, radius, color).filled(true).build();
    }

    pub fn with_window_surface<R>(&self, body: impl FnOnce(&dyn UiSurface) -> R) -> R {
        let mut textures = self.textures.clone();
        self.with_window_surface_resolver(
            textures
                .as_mut()
                .map(|resolver| resolver as &mut dyn TextureResolver),
            body,
        )
    }

    /// Present a retained tree on this window's draw list using 1-based
    /// texture IDs local to `sprites`.
    pub fn with_window_sprite_table_surface<R>(
        &self,
        sprites: &[Rc<Sprite>],
        body: impl FnOnce(&dyn UiSurface) -> R,
    ) -> R {
        struct SpriteTable<'a>(&'a [Rc<Sprite>]);
        impl TextureResolver for SpriteTable<'_> {
            fn resolve(&mut self, id: i64) -> Option<imgui::TextureId> {
                let index = usize::try_from(id.checked_sub(1)?).ok()?;
                Some(self.0.get(index)?.imgui_texture_id())
            }
        }
        self.with_window_surface_resolver(Some(&mut SpriteTable(sprites)), body)
    }

    fn with_window_surface_resolver<R>(
        &self,
        textures: Option<&mut dyn TextureResolver>,
        body: impl FnOnce(&dyn UiSurface) -> R,
    ) -> R {
        let surface = ImguiUiSurface::new(
            self.ui,
            self.context,
            textures,
            UiDrawLayer::Window,
            self.dpi_scale,
        );
        body(&surface)
    }
}
