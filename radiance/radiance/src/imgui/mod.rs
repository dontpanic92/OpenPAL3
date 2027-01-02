mod cached_text;
#[cfg_attr(
    any(android, ios, vita, ohos, wgpu_web),
    path = "clipboard_nop.rs"
)]
mod clipboard;

pub mod additive;
pub mod backend;
mod mouse;
#[cfg(windows)]
pub(crate) mod native_cursor;
mod platform;
mod surface;
mod texture_resolver;
mod theme;

pub use self::mouse::{MouseInput, SyntheticMouseInput};
#[cfg(windows)]
pub use self::native_cursor::NativeCursor;
pub use self::surface::{ImguiFrameHost, ImguiUiSurface, frame_input};
pub use self::texture_resolver::TextureResolver;
pub use self::theme::{DEFAULT_THEME, available_themes, menu_item_padding, register_theme};

use self::theme::{apply_theme as apply_named_theme, resolve_theme_name, scale_menu_item_padding};

mod cached_widgets;

pub use cached_widgets::CachedWidgets;

use crate::application::Platform;
use imgui::*;
use platform::ImguiPlatform;
use std::{
    cell::{Cell, RefCell, RefMut},
    rc::Rc,
};

pub struct FontIndex;

/// ImGui draw list used for positioned primitives.
#[derive(Clone, Copy, Debug, Default)]
pub enum PositionedDrawLayer {
    #[default]
    Background,
    Foreground,
    Window,
}

impl PositionedDrawLayer {
    pub fn draw_list(self, ui: &Ui) -> DrawListMut<'_> {
        match self {
            Self::Background => ui.get_background_draw_list(),
            Self::Foreground => ui.get_foreground_draw_list(),
            Self::Window => ui.get_window_draw_list(),
        }
    }

    /// # Safety
    /// The current ImGui context must have an open frame and, for `Window`,
    /// an active window.
    pub unsafe fn raw_draw_list(self) -> *mut sys::ImDrawList {
        unsafe {
            match self {
                Self::Background => sys::igGetBackgroundDrawList_Nil(),
                Self::Foreground => sys::igGetForegroundDrawList_Nil(),
                Self::Window => sys::igGetWindowDrawList(),
            }
        }
    }
}
impl FontIndex {
    pub const LARGE_FONT: usize = 0;

    #[cfg(not(vita))]
    pub const SMALL_FONT: usize = 1;

    #[cfg(vita)]
    pub const SMALL_FONT: usize = 0;
}

/// Size slots for the optional per-game font registered via
/// [`ImguiContext::add_game_font`]. They mirror the bundled
/// [`FontIndex::LARGE_FONT`] / [`FontIndex::SMALL_FONT`] sizes so in-game
/// widgets can pick a matching scale.
pub struct GameFontSize;
impl GameFontSize {
    pub const LARGE: usize = 0;
    pub const SMALL: usize = 1;
}

pub struct ImguiContext {
    context: Rc<RefCell<Context>>,
    cached_text: RefCell<Option<cached_text::CachedText>>,
    platform: Option<Rc<RefCell<ImguiPlatform>>>,
    dpi_scale: f32,
    current_theme: RefCell<String>,
    pending_theme: RefCell<Option<String>>,
    /// Set when the font atlas has been mutated after the renderer built
    /// it (e.g. a game font was appended) and the GPU atlas texture needs
    /// to be rebuilt. Drained by the renderer via [`take_atlas_dirty`].
    atlas_dirty: Cell<bool>,
    /// Game font registration deferred to the top of the next
    /// frame (raw TTF/TTC bytes + extra scale). `create_director`
    /// registers the game font from inside `director.update`, which the
    /// engine runs while the UI frame holds the `Context` borrow;
    /// applying it immediately would re-enter that borrow and panic
    /// ("RefCell already borrowed"). Mirrors `pending_theme`.
    pending_game_font: RefCell<Option<(Vec<u8>, f32)>>,
    pending_native_game_fonts: RefCell<Vec<(usize, Vec<u8>, f32, Option<&'static [u32]>)>>,
    minimal_atlas: bool,
    mouse_input: Rc<RefCell<SyntheticMouseInput>>,
}

/// Whether the compact baked atlas is explicitly requested.
pub fn minimal_imgui_atlas() -> bool {
    minimal_imgui_atlas_with_default(false)
}

fn minimal_imgui_atlas_with_default(default: bool) -> bool {
    match std::env::var("YAOBOW_MINIMAL_IMGUI_ATLAS").as_deref() {
        Ok("1") => true,
        Ok("0") => false,
        _ => default,
    }
}

thread_local! {
    /// `FontId`s of the optional game-shipped font, one per
    /// [`GameFontSize`] slot. Kept in a thread-local (imgui runs on the
    /// single game thread) so in-game render sites that only hold an
    /// `imgui::Ui` — e.g. SCE dialog-selection commands — can reach the
    /// game font without threading a `UiManager` through. Empty until
    /// [`ImguiContext::add_game_font`] is called.
    static GAME_FONTS: RefCell<Vec<imgui::FontId>> = const { RefCell::new(Vec::new()) };
    static NATIVE_GAME_FONTS: RefCell<Vec<Option<(imgui::FontId, f32, f32, f32)>>> = const { RefCell::new(Vec::new()) };
}

/// `FontId` of the registered game font for the given [`GameFontSize`]
/// slot, or `None` if no game font has been registered. Free function so
/// render sites with only an `imgui::Ui` can query it.
pub fn game_font(size: usize) -> Option<imgui::FontId> {
    GAME_FONTS.with(|f| f.borrow().get(size).copied())
}

pub fn regular_game_font(ui: &imgui::Ui) -> imgui::FontId {
    game_font(GameFontSize::LARGE).unwrap_or_else(|| ui.fonts().fonts()[0])
}

/// Native game UI face and its imgui size in design pixels (before canvas scaling).
pub fn native_game_font() -> Option<(imgui::FontId, f32)> {
    native_game_font_at(0).map(|(id, size, _, _)| (id, size))
}

/// Face ID, imgui span, native em size and native line height in design pixels.
pub fn native_game_font_at(slot: usize) -> Option<(imgui::FontId, f32, f32, f32)> {
    NATIVE_GAME_FONTS.with(|fonts| fonts.borrow().get(slot).copied().flatten())
}

impl ImguiContext {
    pub fn new(platform: &mut Platform) -> Self {
        Self::with_atlas_preference(platform, false)
    }

    pub(crate) fn with_atlas_preference(platform: &mut Platform, minimal_default: bool) -> Self {
        #[cfg(target_os = "ios")]
        let dpi_scale = 1.;
        #[cfg(not(target_os = "ios"))]
        let dpi_scale = platform.dpi_scale();
        Self::with_platform(
            Some(platform),
            dpi_scale,
            minimal_imgui_atlas_with_default(minimal_default),
        )
    }

    pub(crate) fn new_headless() -> Self {
        Self::with_platform(None, 1., minimal_imgui_atlas())
    }

    /// Headless ImGui context whose baked atlas contains basic Latin glyphs
    /// only (no eager CJK ranges), matching `YAOBOW_MINIMAL_IMGUI_ATLAS=1`.
    pub fn new_headless_minimal_atlas() -> Self {
        Self::with_platform(None, 1., true)
    }

    pub fn minimal_atlas(&self) -> bool {
        self.minimal_atlas
    }

    fn with_platform(platform: Option<&mut Platform>, dpi_scale: f32, minimal_atlas: bool) -> Self {
        let mut context = Context::create();
        NATIVE_GAME_FONTS.with(|f| f.borrow_mut().clear());
        context.set_ini_filename(None);
        let applied = apply_named_theme(&mut context, DEFAULT_THEME);

        context.style_mut().scale_all_sizes(dpi_scale);
        scale_menu_item_padding(dpi_scale);
        #[cfg(not(vita))]
        {
            add_font_with_lucide(&mut context, 28. * dpi_scale, minimal_atlas);
            add_font_with_lucide(&mut context, 18. * dpi_scale, minimal_atlas);
        }

        #[cfg(vita)]
        context.fonts().add_font(&[FontSource::TtfData {
            data: radiance_assets::FONT_LXGW_NEOXIHEI_SCREEN,
            size_pixels: 18. * dpi_scale,
            config: Some(FontConfig {
                rasterizer_multiply: 1.,
                glyph_ranges: if minimal_atlas {
                    FontGlyphRanges::default()
                } else {
                    FontGlyphRanges::chinese_simplified_common()
                },
                ..FontConfig::default()
            }),
        }]);

        context.io_mut().config_flags |= imgui::ConfigFlags::DOCKING_ENABLE;

        #[cfg(not(wgpu_web))]
        if platform.is_some() {
            match clipboard::init() {
                Some(backend) => context.set_clipboard_backend(backend),
                None => log::error!("Failed to initialize clipboard support"),
            }
        }

        let context = Rc::new(RefCell::new(context));
        let platform = platform.map(|platform| ImguiPlatform::new(context.clone(), platform));
        Self {
            context,
            cached_text: RefCell::new(None),
            platform,
            dpi_scale,
            current_theme: RefCell::new(applied.to_string()),
            pending_theme: RefCell::new(None),
            atlas_dirty: Cell::new(false),
            pending_game_font: RefCell::new(None),
            pending_native_game_fonts: RefCell::new(Vec::new()),
            minimal_atlas,
            mouse_input: Rc::new(RefCell::new(SyntheticMouseInput::default())),
        }
    }

    /// Enable the Radiance-owned cached text service. Must be called before
    /// drawing and before registering game fonts.
    pub fn enable_cached_text(&self, factory: Rc<dyn crate::rendering::ComponentFactory>) {
        let mut cache = self.cached_text.borrow_mut();
        if cache.is_some() {
            return;
        }
        let mut text = cached_text::CachedText::new(factory);
        #[cfg(not(vita))]
        let bundled = radiance_assets::FONT_SOURCE_HAN_SERIF;
        #[cfg(vita)]
        let bundled = radiance_assets::FONT_LXGW_NEOXIHEI_SCREEN;
        if let Some(bundled_face) =
            text.register(self.context.borrow_mut().fonts().fonts(), bundled)
        {
            text.push_fallback(bundled_face);
        }
        #[cfg(not(vita))]
        text.register_fallback(radiance_assets::FONT_LUCIDE);
        *cache = Some(text);
    }

    /// Draw positioned text with the currently pushed ImGui font. Returns false
    /// without emitting geometry when the caller must use the legacy draw path.
    pub fn draw_cached_text(
        &self,
        ui: &Ui,
        layer: PositionedDrawLayer,
        position: [f32; 2],
        size: f32,
        wrap_width: f32,
        color: [f32; 4],
        text: &str,
    ) -> bool {
        self.cached_text
            .borrow_mut()
            .as_mut()
            .is_some_and(|cache| cache.draw(ui, layer, position, size, wrap_width, color, text))
    }

    /// Measure positioned text from its font outlines, without touching the GPU atlas.
    /// `None` leaves unregistered faces and unsupported glyphs on the legacy path.
    pub fn measure_cached_text(
        &self,
        font: FontId,
        size: f32,
        wrap_width: f32,
        text: &str,
    ) -> Option<[f32; 2]> {
        self.cached_text
            .borrow()
            .as_ref()?
            .measure(font, size, wrap_width, text)
    }
    /// Append a game-shipped font (raw TTF/TTC bytes) to the atlas as a
    /// large + small face pair, mirroring the bundled font sizes, and mark
    /// the atlas dirty so the renderer rebuilds the GPU texture. Replaces
    /// any previously registered game font. The `FontId`s are exposed via
    /// [`game_font`]; the bundled [`FontIndex`] slots are left untouched so
    /// the editor and title selector keep their font.
    ///
    /// The game font's pixel size is normalized so its ideographs render at
    /// the same visual height as the bundled font. imgui sizes fonts by
    /// their `ascender - descender` span, but CJK fonts differ widely in how
    /// much of that span their glyphs fill (e.g. SimSun's ideographs fill
    /// ~0.91 of the span vs Source Han Serif's ~0.64), so registering a game
    /// font at the bundled nominal size would render it noticeably larger.
    ///
    /// `data` only needs to outlive this call — imgui copies the bytes into
    /// the atlas. No-op on the Vita build, which uses a fixed bitmap font.
    #[cfg(not(vita))]
    pub fn add_game_font(&self, data: &[u8], extra_scale: f32) {
        // Defer the actual atlas mutation out of the imgui frame
        // (mirrors `apply_theme`). The sole caller is each game's
        // `create_director`, which the engine reaches from
        // `director.update` *inside* the `draw_ui` closure while it holds
        // the `Context` borrow — applying the font here would double the
        // borrow and panic ("RefCell already borrowed"). The request is
        // applied by `apply_pending_game_font`, called from
        // `CoreRadianceEngine::update` between frames (before the atlas
        // rebuild + the next `NewFrame`).
        *self.pending_game_font.borrow_mut() = Some((data.to_vec(), extra_scale));
    }

    /// Queue an em-sized UI font without the regular game font's visual-height
    /// normalization. Rasterized at design resolution; the game scales its canvas.
    #[cfg(not(vita))]
    pub fn add_native_game_font(&self, data: &[u8], pixel_size: f32) {
        self.add_native_game_font_at(0, data, pixel_size);
    }

    #[cfg(not(vita))]
    pub fn add_native_game_font_at(&self, slot: usize, data: &[u8], pixel_size: f32) {
        self.queue_native_game_font(slot, data, pixel_size, None);
    }

    #[cfg(not(vita))]
    pub fn add_native_game_font_with_ranges(
        &self,
        data: &[u8],
        pixel_size: f32,
        ranges: &'static [u32],
    ) {
        self.queue_native_game_font(0, data, pixel_size, Some(ranges));
    }

    #[cfg(not(vita))]
    fn queue_native_game_font(
        &self,
        slot: usize,
        data: &[u8],
        pixel_size: f32,
        ranges: Option<&'static [u32]>,
    ) {
        let mut pending = self.pending_native_game_fonts.borrow_mut();
        pending.retain(|(index, ..)| *index != slot);
        pending.push((slot, data.to_vec(), pixel_size, ranges));
    }

    /// Apply a deferred [`add_game_font`] request, if any, into the
    /// imgui `Context`. MUST be called between frames — specifically
    /// before the engine's atlas-rebuild check and the next `NewFrame`
    /// — so the appended font faces get a fresh atlas texture before
    /// `NewFrame` asserts the atlas is built. Marks the atlas dirty so
    /// the renderer rebuilds the GPU texture. No-op when nothing is
    /// pending.
    #[cfg(not(vita))]
    pub fn apply_pending_game_font(&self) {
        let pending = self.pending_game_font.borrow_mut().take();
        if let Some((data, extra_scale)) = pending {
            let dpi = self.dpi_scale;
            let scale = game_font_size_scale(&data) * extra_scale;
            log::info!(
                "Registering game font (size normalization scale {scale:.3}, extra {extra_scale:.3})"
            );
            let mut context = self.context.borrow_mut();
            let large =
                add_game_font_face(&mut context, &data, 28. * dpi * scale, self.minimal_atlas);
            let small =
                add_game_font_face(&mut context, &data, 18. * dpi * scale, self.minimal_atlas);
            if let Some(cache) = self.cached_text.borrow_mut().as_mut() {
                cache.register(vec![large, small], &data);
            }
            GAME_FONTS.with(|f| *f.borrow_mut() = vec![large, small]);
            NATIVE_GAME_FONTS.with(|f| f.borrow_mut().clear());
            self.atlas_dirty.set(true);
        }
        for (slot, data, pixel_size, ranges) in self.pending_native_game_fonts.take() {
            let mut context = self.context.borrow_mut();
            match add_native_game_font_face(
                &mut context,
                &data,
                pixel_size,
                ranges,
                self.minimal_atlas,
            ) {
                Some(font) => {
                    if let Some(cache) = self.cached_text.borrow_mut().as_mut() {
                        cache.register(vec![font.0], &data);
                    }
                    log::info!("Registering native game UI font ({pixel_size}px em)");
                    NATIVE_GAME_FONTS.with(|f| {
                        let mut fonts = f.borrow_mut();
                        let len = fonts.len().max(slot + 1);
                        fonts.resize(len, None);
                        fonts[slot] = Some((font.0, font.1, pixel_size, font.2));
                    });
                    self.atlas_dirty.set(true);
                }
                None => log::warn!("Invalid native game UI font"),
            }
        }
    }

    #[cfg(vita)]
    pub fn apply_pending_game_font(&self) {}

    #[cfg(vita)]
    pub fn add_game_font(&self, _data: &[u8], _extra_scale: f32) {}

    #[cfg(vita)]
    pub fn add_native_game_font(&self, _data: &[u8], _pixel_size: f32) {}

    #[cfg(vita)]
    pub fn add_native_game_font_at(&self, _slot: usize, _data: &[u8], _pixel_size: f32) {}

    /// Returns whether the font atlas needs a GPU rebuild and clears the
    /// flag. Called by the renderer once per frame.
    pub fn take_atlas_dirty(&self) -> bool {
        self.atlas_dirty.replace(false)
    }

    /// Request a theme switch. The actual style mutation is deferred to
    /// the next `draw_ui` so callers reached from inside the current
    /// imgui frame (e.g. a script-driven menu item) don't re-enter the
    /// `Context` borrow that `draw_ui` holds. Returns the name that
    /// will be applied (falls back to [`DEFAULT_THEME`] on unknown
    /// names).
    pub fn apply_theme(&self, name: &str) -> &'static str {
        let resolved = resolve_theme_name(name);
        *self.pending_theme.borrow_mut() = Some(resolved.to_string());
        resolved
    }

    fn drain_pending_theme(&self, context: &mut Context) {
        let pending = self.pending_theme.borrow_mut().take();
        if let Some(name) = pending {
            let applied = apply_named_theme(context, &name);
            context.style_mut().scale_all_sizes(self.dpi_scale);
            scale_menu_item_padding(self.dpi_scale);
            *self.current_theme.borrow_mut() = applied.to_string();
        }
    }

    /// Name of the theme currently applied to this context.
    pub fn current_theme(&self) -> String {
        self.current_theme.borrow().clone()
    }

    pub(crate) fn run_frame<F: FnOnce(&Ui)>(&self, delta_sec: f32, draw: F) -> ImguiFrame {
        struct FinishTextFrame<'a>(&'a RefCell<Option<cached_text::CachedText>>);
        impl Drop for FinishTextFrame<'_> {
            fn drop(&mut self) {
                if let Some(cache) = self.0.borrow_mut().as_mut() {
                    cache.finish_frame();
                }
            }
        }

        additive::take_images();
        additive::take_inline_images();
        self.update_delta_time(delta_sec);
        if let Some(platform) = &self.platform {
            platform.borrow_mut().new_frame();
        }

        let mut context = self.context.borrow_mut();
        // Apply any theme switch requested from the previous frame
        // before `frame()` snapshots the style for the new draw pass.
        self.drain_pending_theme(&mut context);
        self.mouse_input.borrow_mut().apply_frame(context.io_mut());
        let ui = context.frame();
        if let Some(cache) = self.cached_text.borrow_mut().as_mut() {
            cache.begin_frame();
        }
        #[cfg(windows)]
        native_cursor::begin_frame();

        {
            let _finish_text = FinishTextFrame(&self.cached_text);
            draw(ui);
        }

        if let Some(platform) = &self.platform {
            platform.borrow_mut().prepare_render(ui);
        }

        ImguiFrame { frame_begun: true }
    }

    #[cfg(any(test, feature = "test-support"))]
    /// Drive an isolated backend frame in a test fixture.
    pub fn draw_ui(&self, delta_sec: f32, draw: impl FnOnce(&Ui)) -> ImguiFrame {
        self.run_frame(delta_sec, draw)
    }

    pub(crate) fn raw_context_mut(&self) -> RefMut<'_, Context> {
        self.context.borrow_mut()
    }

    #[cfg(any(test, feature = "test-support"))]
    /// Inspect or configure a test fixture's raw ImGui context.
    pub fn context_mut(&self) -> RefMut<'_, Context> {
        self.raw_context_mut()
    }

    pub fn mouse_input(&self) -> Rc<RefCell<SyntheticMouseInput>> {
        self.mouse_input.clone()
    }

    fn update_delta_time(&self, delta_sec: f32) {
        let mut context = self.context.borrow_mut();
        let io = context.io_mut();
        io.update_delta_time(std::time::Duration::from_secs_f32(delta_sec));
    }
}

/// Glyph ranges for every registered CJK font face.
///
/// ImGui 1.89 bakes the *entire* range eagerly into the atlas at each
/// registered size. `chinese_full` spans the whole CJK Unified Ideographs
/// block (20 902 codepoints); together with the two bundled faces and the
/// game font's two large faces it balloons to >130M pixels, i.e. an
/// 8192×16384 atlas — above the 8192 maxImageDimension2D of the OHOS GPU
/// (and 512MB of RGBA). imgui then packs past the device limit and text
/// renders blank. On OHOS we restrict to GB2312 (the charset PAL3 scripts
/// are authored in: 6763 hanzi + symbols) so the atlas stays small enough
/// to fit a legal power-of-two texture.
#[cfg(target_os = "ios")]
fn cjk_glyph_ranges() -> FontGlyphRanges {
    FontGlyphRanges::chinese_simplified_common()
}

#[cfg(any(target_env = "ohos", wgpu_web))]
fn cjk_glyph_ranges() -> FontGlyphRanges {
    FontGlyphRanges::from_slice(gb2312_glyph_ranges())
}

#[cfg(any(target_env = "ohos", wgpu_web))]
fn gb2312_glyph_ranges() -> &'static [u32] {
    use std::sync::OnceLock;
    static RANGES: OnceLock<&'static [u32]> = OnceLock::new();
    *RANGES.get_or_init(|| {
        let mut codepoints: Vec<u32> = Vec::with_capacity(8192);
        codepoints.extend(0x20..=0x7E); // Basic Latin
        codepoints.extend(0xA0..=0xFF); // Latin-1 Supplement
        codepoints.extend(0x2000..=0x206F); // General Punctuation
        codepoints.extend(0x2190..=0x21FF); // Arrows
        codepoints.extend(0x3000..=0x303F); // CJK Symbols and Punctuation
        codepoints.extend(0xFF00..=0xFFEF); // Halfwidth and Fullwidth Forms
        // GB2312 rows 1-9 (symbols) and 16-87 (6763 hanzi), decoded through
        // GBK to Unicode.
        for &(first_row, last_row) in &[(0xA1u8, 0xA9u8), (0xB0u8, 0xF7u8)] {
            for hi in first_row..=last_row {
                for lo in 0xA1u8..=0xFE {
                    let bytes = [hi, lo];
                    let (decoded, _, had_errors) = encoding_rs::GBK.decode(&bytes);
                    if had_errors {
                        continue;
                    }
                    let mut chars = decoded.chars();
                    if let (Some(ch), None) = (chars.next(), chars.next()) {
                        let cp = ch as u32;
                        if cp > 0x20 {
                            codepoints.push(cp);
                        }
                    }
                }
            }
        }
        codepoints.sort_unstable();
        codepoints.dedup();
        let mut ranges: Vec<u32> = Vec::with_capacity(4096);
        let mut iter = codepoints.into_iter();
        if let Some(first) = iter.next() {
            let mut start = first;
            let mut end = first;
            for cp in iter {
                if cp == end + 1 {
                    end = cp;
                } else {
                    ranges.push(start);
                    ranges.push(end);
                    start = cp;
                    end = cp;
                }
            }
            ranges.push(start);
            ranges.push(end);
        }
        ranges.push(0);
        let leaked: &'static [u32] = Box::leak(ranges.into_boxed_slice());
        leaked
    })
}

#[cfg(all(
    not(any(target_os = "ios", wgpu_web)),
    not(target_env = "ohos")
))]
fn cjk_glyph_ranges() -> FontGlyphRanges {
    // ImGui's full Chinese preset omits box drawing and geometric shapes.
    FontGlyphRanges::from_slice(&[
        0x0020, 0x00FF, 0x2000, 0x206F, 0x2500, 0x25FF, 0x3000, 0x30FF, 0x31F0, 0x31FF, 0x4E00,
        0x9FAF, 0xFF00, 0xFFEF, 0xFFFD, 0xFFFD, 0,
    ])
}

/// Base `FontConfig` for CJK faces. Default `oversample_h` is 3, which
/// triples every glyph's atlas footprint horizontally; on OHOS, where the
/// atlas is dominated by several thousand CJK glyphs at several sizes,
/// that alone is the difference between a legal 8192×2048 and an oversized
/// 8192×16384 texture. 1x rasterization with pixel-snapped advances looks
/// identical at the 29-45px sizes the game uses.
fn cjk_base_font_config() -> FontConfig {
    #[cfg(any(target_env = "ohos", wgpu_web))]
    {
        FontConfig {
            oversample_h: 1,
            oversample_v: 1,
            pixel_snap_h: true,
            ..FontConfig::default()
        }
    }
    #[cfg(not(any(target_env = "ohos", wgpu_web)))]
    {
        FontConfig::default()
    }
}

#[cfg(not(vita))]
fn add_font_with_lucide(context: &mut Context, size_pixels: f32, minimal_atlas: bool) {
    let text = FontSource::TtfData {
        data: radiance_assets::FONT_SOURCE_HAN_SERIF,
        size_pixels,
        config: Some(FontConfig {
            rasterizer_multiply: 1.75,
            glyph_ranges: if minimal_atlas {
                FontGlyphRanges::default()
            } else {
                cjk_glyph_ranges()
            },
            glyph_offset: [0.0, -size_pixels * 0.06],
            ..cjk_base_font_config()
        }),
    };
    if minimal_atlas {
        context.fonts().add_font(&[text]);
        return;
    }
    // imgui-rs flips `MergeMode` for every FontSource after the first
    // in a single `add_font` call. Listing Source Han Serif first and
    // Lucide second merges Lucide PUA glyphs into the same font slot,
    // so editor scripts can interpolate icons directly into widget
    // labels. `glyph_min_advance_x` keeps each icon a fixed square
    // next to the surrounding CJK text.
    context.fonts().add_font(&[
        text,
        FontSource::TtfData {
            data: radiance_assets::FONT_LUCIDE,
            size_pixels,
            config: Some(FontConfig {
                glyph_ranges: FontGlyphRanges::from_slice(&[0xE000, 0xF8FF, 0]),
                glyph_min_advance_x: size_pixels,
                // Lucide glyphs are authored on a metrics box whose baseline
                // sits higher than Source Han Serif, so without this nudge the
                // merged icons render above the surrounding text line. Push
                // them down by a fraction of the font size (scales for every
                // size add_font_with_lucide is called with, already DPI-scaled
                // by the caller) to share the text baseline.
                glyph_offset: [0.0, size_pixels * 0.12],
                ..cjk_base_font_config()
            }),
        },
    ]);
}

/// Ideograph-height ÷ vertical-span ratio of the bundled font
/// (`SourceHanSerif-Regular`), measured on the reference glyph 永 (U+6C38):
/// `glyph_bbox_height / (ascender - descender) = 911 / 1437`. Used as the
/// normalization target for game fonts (see [`game_font_size_scale`]).
/// Hard-coded rather than measured at runtime since the bundled font is
/// fixed. Recompute with `ttf-parser` if the bundled font is ever changed.
#[cfg(not(vita))]
const BUNDLED_IDEOGRAPH_RATIO: f32 = 0.634;

/// Scale factor to apply to a game font's nominal pixel size so its
/// ideographs render at the same visual height as the bundled font.
///
/// imgui/stb scales a font so that `ascender - descender` maps to the
/// requested `size_pixels`; the fraction of that span an ideograph fills
/// varies per font (e.g. SimSun ~0.90 vs the bundled font ~0.63), so a
/// same-`size_pixels` swap would render larger or smaller. We measure that
/// fraction for the game font and return [`BUNDLED_IDEOGRAPH_RATIO`] over
/// it. Falls back to `1.0` when the font can't be parsed, and clamps to a
/// sane range so a pathological face can't shrink or enlarge text
/// unreasonably.
#[cfg(not(vita))]
fn game_font_size_scale(game_data: &[u8]) -> f32 {
    match ideograph_span_ratio(game_data) {
        Some(g) if g > 0.0 => (BUNDLED_IDEOGRAPH_RATIO / g).clamp(0.5, 1.5),
        _ => 1.0,
    }
}

/// Ratio of the reference ideograph 永's height to the font's vertical
/// span (`ascender - descender`, the metric imgui/stb sizes by). 永 is the
/// canonical CJK metric glyph (it spans the full em box); a single
/// reference keeps the measurement consistent across faces — averaging or
/// taking the max over several glyphs skews fonts whose glyphs vary in
/// height (e.g. Kai). Falls back to a couple of other full-box glyphs only
/// if 永 is absent. Returns `None` if the font can't be parsed or has no
/// usable glyph.
#[cfg(not(vita))]
fn ideograph_span_ratio(data: &[u8]) -> Option<f32> {
    let face = ttf_parser::Face::parse(data, 0).ok()?;
    let span = (face.ascender() as i32 - face.descender() as i32) as f32;
    if span <= 0.0 {
        return None;
    }
    for ch in ['永', '国', '中'] {
        if let Some(gid) = face.glyph_index(ch) {
            if let Some(bbox) = face.glyph_bounding_box(gid) {
                let h = (bbox.y_max - bbox.y_min) as f32;
                if h > 0.0 {
                    return Some(h / span);
                }
            }
        }
    }
    None
}

/// Append a single game-font face at `size_pixels` to the atlas and return
/// its `FontId`. Loads only the CJK range (no Lucide merge — in-game text
/// doesn't use editor icons). `.ttc` collections load their first face,
/// which is the regular font we want (SimSun / MingLiU / Kai).
#[cfg(not(vita))]
fn add_game_font_face(
    context: &mut Context,
    data: &[u8],
    size_pixels: f32,
    minimal_atlas: bool,
) -> imgui::FontId {
    if minimal_atlas {
        return context.fonts().add_font(&[FontSource::TtfData {
            data,
            size_pixels,
            config: Some(FontConfig {
                rasterizer_multiply: 1.75,
                glyph_ranges: FontGlyphRanges::default(),
                glyph_offset: [0.0, -size_pixels * 0.06],
                ..cjk_base_font_config()
            }),
        }]);
    }
    static ARROW_RANGES: [u32; 3] = [0x2190, 0x2193, 0];
    context.fonts().add_font(&[
        FontSource::TtfData {
            data,
            size_pixels,
            config: Some(FontConfig {
                rasterizer_multiply: 1.75,
                glyph_ranges: cjk_glyph_ranges(),
                glyph_offset: [0.0, -size_pixels * 0.06],
                ..cjk_base_font_config()
            }),
        },
        FontSource::TtfData {
            data,
            size_pixels,
            config: Some(FontConfig {
                rasterizer_multiply: 1.75,
                glyph_ranges: FontGlyphRanges::from_slice(&ARROW_RANGES),
                glyph_offset: [0.0, -size_pixels * 0.06],
                ..cjk_base_font_config()
            }),
        },
    ])
}

#[cfg(not(vita))]
fn add_native_game_font_face(
    context: &mut Context,
    data: &[u8],
    pixel_size: f32,
    ranges: Option<&'static [u32]>,
    minimal_atlas: bool,
) -> Option<(imgui::FontId, f32, f32)> {
    let face = ttf_parser::Face::parse(data, 0).ok()?;
    if !pixel_size.is_finite() || pixel_size <= 0. {
        return None;
    }
    let ascent = f32::from(face.ascender()) * pixel_size / f32::from(face.units_per_em());
    // stb sizes by the ascender/descender span; native CEGUI sizes the em.
    let size = (f32::from(face.ascender()) - f32::from(face.descender())) * pixel_size
        / f32::from(face.units_per_em());
    if size <= 0. {
        return None;
    }
    let glyph_ranges = if minimal_atlas {
        FontGlyphRanges::default()
    } else {
        ranges
            .map(FontGlyphRanges::from_slice)
            .unwrap_or_else(cjk_glyph_ranges)
    };
    static ARROW_RANGES: [u32; 3] = [0x2190, 0x2193, 0];
    let primary_config = FontConfig {
        oversample_h: 1,
        oversample_v: 1,
        pixel_snap_h: true,
        glyph_ranges,
        glyph_offset: [0., ascent - ascent.ceil()],
        ..cjk_base_font_config()
    };
    let mut sources = vec![FontSource::TtfData {
        data,
        size_pixels: size,
        config: Some(primary_config),
    }];
    if ranges.is_none() && !minimal_atlas {
        sources.push(FontSource::TtfData {
            data,
            size_pixels: size,
            config: Some(FontConfig {
                oversample_h: 1,
                oversample_v: 1,
                pixel_snap_h: true,
                glyph_ranges: FontGlyphRanges::from_slice(&ARROW_RANGES),
                glyph_offset: [0., ascent - ascent.ceil()],
                ..cjk_base_font_config()
            }),
        });
    }
    let id = context.fonts().add_font(&sources);
    let hhea = face.tables().hhea;
    let line_height = (f32::from(hhea.ascender) - f32::from(hhea.descender)
        + f32::from(hhea.line_gap))
        * pixel_size
        / f32::from(face.units_per_em());
    Some((id, size, line_height))
}

#[cfg(all(test, not(vita)))]
mod native_font_tests {
    use super::*;

    #[cfg(not(wgpu_web))]
    #[test]
    fn minimal_atlas_stays_small_with_game_fonts_at_retina_scale() {
        let context = ImguiContext::with_platform(None, 2., true);
        let mut imgui = context.context_mut();
        for size in [84., 54.] {
            add_game_font_face(
                &mut imgui,
                radiance_assets::FONT_SOURCE_HAN_SERIF,
                size,
                true,
            );
        }
        let atlas = imgui.fonts().build_rgba32_texture();
        assert!(
            atlas.data.len() <= 8 * 1024 * 1024,
            "minimal atlas: {}x{}",
            atlas.width,
            atlas.height
        );
    }

    #[cfg(all(not(any(target_os = "ios", wgpu_web)), not(target_env = "ohos")))]
    #[test]
    fn bundled_ui_font_bakes_box_drawing_and_geometric_symbols() {
        let mut context = Context::create();
        add_font_with_lucide(&mut context, 18., false);
        let atlas = context.fonts();
        atlas.build_alpha8_texture();
        let font = atlas.get_font(atlas.fonts()[0]).unwrap();
        for ch in ['\u{2500}', '\u{25cb}'] {
            let glyph = unsafe {
                sys::ImFont_FindGlyphNoFallback(font as *const Font as *mut sys::ImFont, ch as u32)
            };
            assert!(!glyph.is_null(), "missing U+{:04X} in UI atlas", ch as u32);
        }
    }

    #[test]
    #[ignore = "requires original fonts; set NATIVE_GAME_FONT_TEST_PATH and NATIVE_SYSTEM_FONT_TEST_PATH"]
    fn original_fonts_match_native_em_advances_and_baseline() {
        let data = std::fs::read(std::env::var("NATIVE_GAME_FONT_TEST_PATH").unwrap()).unwrap();
        let system = std::fs::read(std::env::var("NATIVE_SYSTEM_FONT_TEST_PATH").unwrap()).unwrap();
        let mut context = Context::create();
        let (id, size, _) =
            add_native_game_font_face(&mut context, &data, 13., None, false).unwrap();
        let (system_id, system_size, line_height) =
            add_native_game_font_face(&mut context, &system, 13., None, false).unwrap();
        context.fonts().build_rgba32_texture();
        let font = context.fonts().get_font(id).unwrap();
        for (text, expected) in [
            ("\u{5b9d}\u{7bb1}\u{5df2}\u{9501}", 52.),
            ("\u{77ff}\u{77f3}\u{4e0d}\u{53ef}\u{6316}\u{53d6}", 78.),
            ("A0 x3", 33.),
            (" ().,", 17.),
        ] {
            for scale in [1., 1.6, 2.] {
                let mut measured = sys::ImVec2::default();
                unsafe {
                    sys::ImFont_CalcTextSizeA(
                        &mut measured,
                        font as *const Font as *mut sys::ImFont,
                        size * scale,
                        f32::MAX,
                        0.,
                        text.as_ptr().cast(),
                        text.as_ptr().add(text.len()).cast(),
                        std::ptr::null_mut(),
                    );
                }
                let width = measured.x;
                assert!((width - expected * scale).abs() < 0.01, "{text}: {width}");
            }
        }
        let glyph =
            unsafe { &*sys::ImFont_FindGlyph(font as *const Font as *mut sys::ImFont, 0x5b9d) };
        assert!(
            (glyph.Y0 - 0.73046875).abs() < 0.001,
            "glyph top: {}",
            glyph.Y0
        );
        assert_eq!(system_size, 13.);
        assert_eq!(line_height, 14.828125);
        let font = context.fonts().get_font(system_id).unwrap();
        let glyph =
            unsafe { &*sys::ImFont_FindGlyph(font as *const Font as *mut sys::ImFont, 0x5b9d) };
        assert_eq!(glyph.AdvanceX, 13.);
    }
}

pub struct ImguiFrame {
    pub frame_begun: bool,
}

impl Default for ImguiFrame {
    fn default() -> Self {
        Self { frame_begun: false }
    }
}

impl Drop for ImguiFrame {
    fn drop(&mut self) {
        if self.frame_begun {
            unsafe {
                sys::igEndFrame();
            }
        }
    }
}
