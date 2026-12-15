//! `ImguiUiHost` — production `IUiHostImpl` backed by imgui-rs.
//!
//! The ComObject itself is stateless: every method routes through a
//! thread-local `ImguiFrameState` pointer that the host (typically
//! `ImguiUiFrameRenderer::render_frame`) sets up at the start of each frame and
//! tears down at the end via [`with_imgui_frame`]. This mirrors
//! `crosscom_protosept::scope_context` and keeps the `ComRc<IUiHost>`
//! itself a 'static value the script can intern once and re-use
//! across frames.
//!
//! ## Re-entrancy
//!
//! Each `IUiHostImpl` method enters imgui via `&imgui::Ui`. imgui-rs's
//! `Ui` is `Cell`-backed internally, so aliased `&Ui` borrows that
//! cross the script/host boundary mid-`begin/end` are safe. Texture
//! and per-frame counter state lives in `Cell` / `RefCell` for the
//! same reason — a body closure that re-enters the script and the
//! script calls another `ui.*` method must not deadlock.
//!
//! ## Body closures
//!
//! Pairing widgets receive `body: ComRc<IAction>`. The Rust impl runs
//! `body.invoke()` *inside* the imgui-rs scope guard (which fires
//! `End*` via `Drop` even if the body panics or short-circuits),
//! preserving begin/end pairing safety by construction. Errors from
//! `invoke` already surface to `eprintln!` in `proto_ccw.rs`.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::ffi::CString;

use crosscom::{ComRc, IAction};

use crate::services::texture_resolver::TextureResolver;
use radiance::comdef::{IUiHost, IUiHostImpl};

pub(crate) fn native_text_lines(
    text: &str,
    width: f32,
    advance: impl Fn(char) -> f32,
) -> Vec<String> {
    let mut lines = vec![String::new()];
    let mut used = 0.;
    for ch in text.chars().filter(|&ch| ch != '\r') {
        if ch == '\n' {
            lines.push(String::new());
            used = 0.;
            continue;
        }
        let step = advance(ch);
        if width > 0. && used + step > width && !lines.last().unwrap().is_empty() {
            lines.push(String::new());
            used = 0.;
        }
        lines.last_mut().unwrap().push(ch);
        used += step;
    }
    lines
}

pub(crate) struct NativeScRun {
    pub x: f32,
    pub text: String,
    pub color: [f32; 4],
}

fn parse_colour_tag(inner: &str, current: [f32; 4]) -> Option<[f32; 4]> {
    let mut color = [current[0], current[1], current[2], 1.0];
    let mut matched = false;
    for token in inner.split_whitespace().skip(1) {
        let Some((key, raw)) = token.split_once('=') else {
            continue;
        };
        let Ok(val) = raw.trim_matches('"').parse::<f32>() else {
            continue;
        };
        let channel = (val / 255.0).clamp(0.0, 1.0);
        match key.to_ascii_lowercase().as_str() {
            "red" => {
                color[0] = channel;
                matched = true;
            }
            "green" => {
                color[1] = channel;
                matched = true;
            }
            "blue" => {
                color[2] = channel;
                matched = true;
            }
            "alpha" => {
                color[3] = channel;
                matched = true;
            }
            _ => {}
        }
    }
    matched.then_some(color)
}

fn parse_native_sc_chars(text: &str, default_color: [f32; 4]) -> Vec<(char, [f32; 4])> {
    if !text.contains('<') {
        return text
            .chars()
            .filter(|&ch| ch != '\r')
            .map(|ch| (ch, default_color))
            .collect();
    }
    let mut out = Vec::with_capacity(text.len());
    let mut stack = vec![default_color];
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let current = *stack.last().unwrap_or(&default_color);
        if bytes[i] == b'<' {
            if let Some(rel_end) = text[i + 1..].find('>') {
                let inner = text[i + 1..i + 1 + rel_end].trim();
                let lower = inner.to_ascii_lowercase();
                if lower == "br" || lower == "br/" {
                    out.push(('\n', current));
                    i += rel_end + 2;
                    continue;
                }
                if lower.starts_with("colour ") || lower.starts_with("colour\t") {
                    if let Some(next_color) = parse_colour_tag(inner, current) {
                        stack.push(next_color);
                        i += rel_end + 2;
                        continue;
                    }
                }
                if lower == "/colour" {
                    if stack.len() > 1 {
                        stack.pop();
                    }
                    i += rel_end + 2;
                    continue;
                }
                if lower.starts_with("dc")
                    && lower.len() >= 3
                    && lower[2..].chars().all(|c| c.is_ascii_digit())
                {
                    stack.push(default_color);
                    i += rel_end + 2;
                    continue;
                }
                if lower.starts_with("/dc")
                    && lower.len() >= 4
                    && lower[3..].chars().all(|c| c.is_ascii_digit())
                {
                    if stack.len() > 1 {
                        stack.pop();
                    }
                    i += rel_end + 2;
                    continue;
                }
                if lower == "/font" || lower.starts_with("font ") || lower.starts_with("font\t") {
                    i += rel_end + 2;
                    continue;
                }
            }
        }
        let ch = text[i..].chars().next().unwrap();
        if ch != '\r' {
            out.push((ch, current));
        }
        i += ch.len_utf8();
    }
    out
}

pub(crate) fn native_sc_text_runs(
    text: &str,
    width: f32,
    default_color: [f32; 4],
    advance: impl Fn(char) -> f32,
) -> Vec<Vec<NativeScRun>> {
    struct Line {
        chars: Vec<(char, [f32; 4])>,
        reserved_width: f32,
        hard_break: bool,
        suffix: Option<(char, [f32; 4])>,
    }

    // Oiram RichTextFrame's authored sets, not general Unicode line-break classes.
    const LEADING_FORBIDDEN: &str = "，；、～！。\"”？）》…－·’：'」』";
    const TRAILING_FORBIDDEN: &str = "“\"《（「『";
    let chars = parse_native_sc_chars(text, default_color);
    let mut lines = Vec::new();
    let (mut start, mut cursor, mut used) = (0, 0, 0.);
    while cursor < chars.len() {
        let ch = chars[cursor].0;
        if ch == '\n' {
            lines.push(Line {
                chars: chars[start..cursor].to_vec(),
                reserved_width: used,
                hard_break: true,
                suffix: None,
            });
            cursor += 1;
            start = cursor;
            used = 0.;
            continue;
        }
        let step = advance(ch);
        if width > 0. && used + step > width && cursor > start {
            let mut split = cursor;
            // procSplitGlyph repairs twice and reserves the original prefix width.
            for _ in 0..2 {
                if split - start <= 1
                    || !(TRAILING_FORBIDDEN.contains(chars[split - 1].0)
                        || LEADING_FORBIDDEN.contains(chars[split].0))
                {
                    break;
                }
                split -= 1;
            }
            lines.push(Line {
                chars: chars[start..split].to_vec(),
                reserved_width: used,
                hard_break: false,
                suffix: None,
            });
            start = split;
            cursor = split;
            used = 0.;
            continue;
        }
        cursor += 1;
        used += step;
    }
    lines.push(Line {
        chars: chars[start..].to_vec(),
        reserved_width: used,
        hard_break: false,
        suffix: None,
    });
    for index in 1..lines.len() {
        let Some(&(ch, color)) = lines[index].chars.first() else {
            continue;
        };
        if width > 0.
            && !lines[index - 1].hard_break
            && LEADING_FORBIDDEN.contains(ch)
            && lines[index - 1].reserved_width + advance(ch) <= width
        {
            lines[index].chars.remove(0);
            lines[index - 1].suffix = Some((ch, color));
        }
    }
    lines
        .into_iter()
        .map(|line| {
            let count = line.chars.len();
            let measured: f32 = line.chars.iter().map(|&(ch, _)| advance(ch)).sum();
            // StableWidthText distributes surplus after every character, not just spaces.
            let extra = (line.reserved_width - measured).max(0.) / count.max(1) as f32;
            let mut runs = if extra > 0. {
                let mut x = 0.;
                line.chars
                    .into_iter()
                    .map(|(ch, color)| {
                        let run = NativeScRun {
                            x,
                            text: ch.to_string(),
                            color,
                        };
                        x += advance(ch) + extra;
                        run
                    })
                    .collect()
            } else if line.chars.is_empty() {
                vec![NativeScRun {
                    x: 0.,
                    text: String::new(),
                    color: default_color,
                }]
            } else {
                let mut grouped: Vec<NativeScRun> = Vec::new();
                let mut x = 0.;
                for (ch, color) in line.chars {
                    if let Some(last) = grouped.last_mut().filter(|run| run.color == color) {
                        last.text.push(ch);
                    } else {
                        grouped.push(NativeScRun {
                            x,
                            text: ch.to_string(),
                            color,
                        });
                    }
                    x += advance(ch);
                }
                grouped
            };
            if let Some((ch, color)) = line.suffix {
                runs.push(NativeScRun {
                    x: line.reserved_width,
                    text: ch.to_string(),
                    color,
                });
            }
            runs
        })
        .collect()
}

pub(super) fn native_pixel_alignment(value: f32, dpi_scale: f32) -> f32 {
    let scale = if dpi_scale.is_finite() && dpi_scale > 0. {
        dpi_scale
    } else {
        1.
    };
    (value * scale + 0.5).trunc() / scale
}

fn native_text_font(ui: &imgui::Ui, font_idx: i32, size: f32) -> (imgui::FontId, f32, f32) {
    let native = usize::try_from(font_idx)
        .ok()
        .and_then(radiance::imgui::native_game_font_at);
    let font = native.map(|(id, _, _, _)| id).unwrap_or_else(|| {
        radiance::imgui::game_font(radiance::imgui::GameFontSize::LARGE)
            .unwrap_or_else(|| ui.fonts().fonts()[0])
    });
    (
        font,
        native.map_or(size, |(_, span, em, _)| span * size / em),
        native.map_or(size, |(_, _, em, height)| height * size / em),
    )
}

/// Per-frame backing state shared by every `IUiHost` call. Constructed
/// by the renderer for the duration of a single `render` traversal
/// and parked in a thread-local cell so the ComObject method bodies
/// can recover it.
pub struct ImguiFrameState<'a> {
    pub ui: &'a imgui::Ui,
    pub textures: RefCell<&'a mut dyn TextureResolver>,
    pub fonts: &'a [imgui::FontId],
    pub dpi_scale: f32,
    fullscreen_window_depth: Cell<u32>,
    table_counter: Cell<u32>,
    multiline_counter: Cell<u32>,
    /// Current row index inside an active `list_clipped(...)` body,
    /// or `-1` when no clipper body is on the stack. Scripts read this
    /// via `IUiHost.list_clipped_index()`. A single cell is enough
    /// because clippers are not nested (the body is a flat row
    /// renderer); if a body invokes `list_clipped` recursively the
    /// outer index would be clobbered, which we treat as a misuse.
    list_clipped_index: Cell<i32>,
}

fn submit_image_batch(
    f: &ImguiFrameState<'_>,
    kinds: &[i32],
    texture_com_ids: &[i32],
    commands: &[f32],
) {
    let scale = if f.dpi_scale > 0.0 { f.dpi_scale } else { 1.0 };
    let alpha = unsafe { (*imgui::sys::igGetStyle()).Alpha };
    for (index, (&kind, &texture_com_id)) in kinds.iter().zip(texture_com_ids).enumerate() {
        let c = &commands[index * 12..index * 12 + 12];
        let texture_id = f
            .textures
            .borrow_mut()
            .resolve(texture_com_id as i64)
            .or_else(|| {
                (texture_com_id >= 0).then(|| imgui::TextureId::new(texture_com_id as usize))
            });
        let Some(texture_id) = texture_id else {
            continue;
        };
        if kind == 0 {
            f.ui.get_background_draw_list()
                .add_image(
                    texture_id,
                    [c[0] * scale, c[1] * scale],
                    [c[2] * scale, c[3] * scale],
                )
                .uv_min([c[4], c[5]])
                .uv_max([c[6], c[7]])
                .col([1.0, 1.0, 1.0, alpha * c[11]])
                .build();
        } else {
            let (sin, cos) = c[10].sin_cos();
            let point = |x: f32, y: f32| {
                [
                    (c[8] + (x - c[8]) * cos - (y - c[9]) * sin) * scale,
                    (c[9] + (x - c[8]) * sin + (y - c[9]) * cos) * scale,
                ]
            };
            f.ui.get_background_draw_list()
                .add_image_quad(
                    texture_id,
                    point(c[0], c[1]),
                    point(c[2], c[1]),
                    point(c[2], c[3]),
                    point(c[0], c[3]),
                )
                .uv([c[4], c[5]], [c[6], c[5]], [c[6], c[7]], [c[4], c[7]])
                .build();
        }
    }
}

impl<'a> ImguiFrameState<'a> {
    pub fn new(
        ui: &'a imgui::Ui,
        textures: &'a mut dyn TextureResolver,
        fonts: &'a [imgui::FontId],
        dpi_scale: f32,
    ) -> Self {
        Self {
            ui,
            textures: RefCell::new(textures),
            fonts,
            dpi_scale,
            fullscreen_window_depth: Cell::new(0),
            table_counter: Cell::new(0),
            multiline_counter: Cell::new(0),
            list_clipped_index: Cell::new(-1),
        }
    }

    fn scaled_size(&self, w: f32, h: f32) -> [f32; 2] {
        [
            scale_script_dimension(w, self.dpi_scale),
            scale_script_dimension(h, self.dpi_scale),
        ]
    }
}

fn scale_script_dimension(value: f32, dpi_scale: f32) -> f32 {
    if value > 0.0 {
        value * dpi_scale
    } else {
        value
    }
}

thread_local! {
    /// Type-erased pointer to the currently-active `ImguiFrameState`.
    /// Stored as `*mut ImguiFrameState<'static>` because the real
    /// lifetime is tied to the dynamic extent of [`with_imgui_frame`].
    static FRAME: Cell<*mut ImguiFrameState<'static>> = const { Cell::new(std::ptr::null_mut()) };
}

/// Extra width (in scaled pixels) added to dropdown menu popups, taken
/// from the active theme's `menuItemPadding` (`x` component). `None` /
/// non-positive means "no extra width".
///
/// imgui sizes vertical menu items to their text columns (`min_w`) with
/// `SpanAvailWidth`, and the menu popup is `AlwaysAutoResize`, so the
/// only way to make items visually wider (Blender-style, with the
/// highlight extending past the label) is to widen the popup itself and
/// let the `SpanAvailWidth` selectables fill it.
fn menu_popup_extra_width() -> Option<f32> {
    radiance::imgui::menu_item_padding()
        .map(|[x, _]| x)
        .filter(|x| *x > 0.0)
}

/// imgui window size-constraint callback: adds the caller-provided extra
/// width (a `*const f32` in `UserData`) to the popup's desired width.
unsafe extern "C" fn add_popup_extra_width(data: *mut imgui::sys::ImGuiSizeCallbackData) {
    unsafe {
        let extra = *((*data).UserData as *const f32);
        (*data).DesiredSize.x += extra;
    }
}

/// Queue a size constraint that widens the next window (the popup a menu
/// is about to open) by `*extra` pixels. `extra` must stay alive across
/// the following `begin_menu` call, during which imgui invokes the
/// callback synchronously. When the menu does not open, imgui clears the
/// queued constraint itself, so this never leaks onto an unrelated
/// window.
fn widen_next_menu_popup(extra: &f32) {
    unsafe {
        imgui::sys::igSetNextWindowSizeConstraints(
            imgui::sys::ImVec2 { x: 0.0, y: 0.0 },
            imgui::sys::ImVec2 {
                x: f32::MAX,
                y: f32::MAX,
            },
            Some(add_popup_extra_width),
            extra as *const f32 as *mut std::os::raw::c_void,
        );
    }
}

/// Install `frame` as the active per-frame state for the duration of
/// `body`. Nested calls are stacked: the previous pointer is restored
/// on exit (including on panic via the RAII guard).
pub fn with_imgui_frame<'a, R>(frame: &mut ImguiFrameState<'a>, body: impl FnOnce() -> R) -> R {
    // SAFETY: we lifetime-erase the frame for the thread-local but
    // restore the previous value on scope exit (Guard::drop), so the
    // erased pointer never outlives the borrow.
    let raw = frame as *mut ImguiFrameState<'a> as *mut ImguiFrameState<'static>;
    let prev = FRAME.with(|cell| cell.replace(raw));
    struct Guard {
        prev: *mut ImguiFrameState<'static>,
        frame: *mut ImguiFrameState<'static>,
    }
    impl Drop for Guard {
        fn drop(&mut self) {
            // Recover from a script error/panic between explicit begin/end
            // calls so the next frame never inherits an unclosed ImGui window.
            let frame = unsafe { &*self.frame };
            while frame.fullscreen_window_depth.get() > 0 {
                unsafe {
                    imgui::sys::igEnd();
                    imgui::sys::igPopStyleVar(3);
                }
                frame
                    .fullscreen_window_depth
                    .set(frame.fullscreen_window_depth.get() - 1);
            }
            FRAME.with(|cell| cell.set(self.prev));
        }
    }
    let _guard = Guard { prev, frame: raw };
    body()
}

/// Immediate-mode UI composition: drive a `ComRc<IUiHost>` body that
/// draws directly onto the engine's current imgui frame from within an
/// update tick. This is the **peer** of the retained
/// [`UiLayerStack`](radiance::radiance::UiLayerStack): both compose onto
/// the same open imgui frame through one shared [`ImguiFrameState`], and
/// in fact the production [`UiFrameRenderer`](radiance::radiance::UiFrameRenderer)
/// is built on the same `with_imgui_frame` machinery this uses. The
/// retained stack is for persistent surfaces drawn once per frame before
/// scene update; this immediate primitive is for UI that a command must
/// read input for and draw in the *same* update tick (e.g. the PAL3 SCE
/// `dlg` command driving the scripted dialog box). Neither path is
/// coupled to a director.
///
/// Sets up an [`ImguiFrameState`] from the live `UiManager` (its current
/// imgui `Ui`, font table and dpi) plus the caller-supplied
/// `TextureResolver`, parks it via [`with_imgui_frame`], and invokes
/// `body` with a fresh stateless [`ImguiUiHost`]. The `IUiHost` calls
/// the body issues (including the background-draw-list primitives)
/// therefore land on the same imgui frame the engine is about to
/// present.
///
/// Must be called on the game thread while the engine's imgui frame is
/// open (i.e. from within a director `update`), and not nested inside
/// the renderer's own `with_imgui_frame` scope (the inner frame would
/// shadow the outer one for the duration of `body`).
pub fn with_ui_host<R>(
    ui_manager: &radiance::radiance::UiManager,
    textures: &mut dyn TextureResolver,
    body: impl FnOnce(&ComRc<IUiHost>) -> R,
) -> R {
    let ui = ui_manager.ui();
    let fonts: Vec<imgui::FontId> = ui.fonts().fonts().to_vec();
    let mut frame = ImguiFrameState::new(ui, textures, &fonts, ui_manager.dpi_scale());
    let ui_host = ImguiUiHost::create();
    with_imgui_frame(&mut frame, || body(&ui_host))
}

/// Ergonomic immediate-mode UI composition on the engine-owned texture
/// cache. Brings the [`with_ui_host`](UiManagerImmediateExt::with_ui_host)
/// method into scope so render sites can compose imgui mid-update without
/// threading their own [`TextureResolver`]:
///
/// ```ignore
/// use radiance_scripting::UiManagerImmediateExt;
/// ui_manager.with_ui_host(|ui_host| {
///     ui_host.text("hello");
/// });
/// ```
///
/// Resolves textures through the engine-owned cache installed by
/// [`install_imgui_ui_renderer`](crate::install_imgui_ui_renderer) — the
/// same cache the retained layer renderer uses — so callers no longer own
/// a per-instance `ImguiTextureCache`.
pub trait UiManagerImmediateExt {
    /// Compose imgui onto the engine's current frame via a stateless
    /// [`ImguiUiHost`], resolving textures through the engine-owned
    /// cache. Returns `None` (dropping `body`) if no UI frame renderer
    /// has been installed yet (no texture cache to resolve through); see
    /// the lower-level [`with_ui_host`] free function for explicit-cache
    /// callers.
    ///
    /// Same constraints as [`with_ui_host`]: call on the game thread
    /// while the engine's imgui frame is open (from within a director
    /// `update`), not nested inside the renderer's own frame scope.
    fn with_ui_host<R>(&self, body: impl FnOnce(&ComRc<IUiHost>) -> R) -> Option<R>;
}

impl UiManagerImmediateExt for radiance::radiance::UiManager {
    fn with_ui_host<R>(&self, body: impl FnOnce(&ComRc<IUiHost>) -> R) -> Option<R> {
        let resolver = self.texture_resolver()?;
        let mut guard = resolver.borrow_mut();
        Some(with_ui_host(self, &mut *guard, body))
    }
}

fn with_frame<R>(label: &str, body: impl FnOnce(&ImguiFrameState<'_>) -> R) -> Option<R> {
    let raw = FRAME.with(|cell| cell.get());
    if raw.is_null() {
        eprintln!(
            "ImguiUiHost::{}: called outside with_imgui_frame; script call dropped",
            label
        );
        return None;
    }
    // SAFETY: `raw` is non-null only while `with_imgui_frame` is on
    // the stack, which keeps the underlying `ImguiFrameState` alive
    // and borrowable as `&`. imgui-rs uses interior mutability so
    // aliased `&Ui` is safe; the texture resolver is gated by a
    // RefCell to make script re-entrancy at the script-impl method
    // boundary observable rather than UB.
    Some(body(unsafe { &*(raw as *const ImguiFrameState<'_>) }))
}

/// A registered read-only text buffer owned by the host. The content is
/// copied in once (via `set_text_buffer`) and the per-line byte ranges
/// are precomputed, so each `show_text_buffer` frame only pays for the
/// lines a clipper scrolls into view.
struct TextBuffer {
    content: String,
    /// `(start, end)` byte offsets per line; `end` excludes the trailing
    /// `\r`/`\n`. Indexed by line number for O(1) clipper lookups.
    line_ranges: Vec<(u32, u32)>,
    /// Monotonic stamp of the last `set`/`show`, used to evict the
    /// least-recently-shown buffer when the registry is full.
    last_shown: u64,
}

/// Keyed registry of read-only text buffers for `set_text_buffer` /
/// `show_text_buffer`. Bounded by `TEXT_BUFFER_CAP`; the least-recently
/// shown buffer is evicted when a new key is inserted at capacity, so
/// closed content tabs do not accumulate.
#[derive(Default)]
struct TextBufferRegistry {
    buffers: HashMap<i32, TextBuffer>,
    tick: u64,
}

/// Upper bound on simultaneously-registered text buffers. A handful of
/// content tabs are open at once in practice; this is generous headroom.
const TEXT_BUFFER_CAP: usize = 64;

/// Split `content` into per-line `(start, end)` byte ranges, dropping the
/// trailing `\r` of any CRLF pair so it does not render as a stray glyph.
/// Mirrors `str::split('\n')` (a trailing newline yields a final empty
/// line). This is O(content length) and is the work we cache so it runs
/// only when a buffer's text changes, never per frame.
fn compute_line_ranges(content: &str, out: &mut Vec<(u32, u32)>) {
    out.clear();
    let bytes = content.as_bytes();
    let mut start = 0usize;
    for (i, &b) in bytes.iter().enumerate() {
        if b == b'\n' {
            let mut end = i;
            if end > start && bytes[end - 1] == b'\r' {
                end -= 1;
            }
            out.push((start as u32, end as u32));
            start = i + 1;
        }
    }
    let mut end = bytes.len();
    if end > start && bytes[end - 1] == b'\r' {
        end -= 1;
    }
    out.push((start as u32, end as u32));
}

/// Render `content` as a read-only, scrollable line viewer inside a child
/// window, submitting only the lines an `ImGuiListClipper` scrolls into
/// view. `ranges` are the precomputed per-line byte offsets.
fn render_clipped_lines(
    f: &ImguiFrameState<'_>,
    id: &str,
    w: f32,
    h: f32,
    content: &str,
    ranges: &[(u32, u32)],
) {
    f.ui.child_window(id)
        .size([w, h])
        .flags(imgui::WindowFlags::HORIZONTAL_SCROLLBAR)
        .build(|| {
            let clipper = imgui::ListClipper::new(ranges.len() as i32);
            let tok = clipper.begin(f.ui);
            for row in tok.iter() {
                let (s, e) = ranges[row as usize];
                f.ui.text(&content[s as usize..e as usize]);
            }
        });
}

/// "Nothing is pressed" sentinel for [`ImguiUiHost::press_latch`]. Mirrors
/// `radiance_scripting.ui.NO_PRESS` on the script side.
const NO_PRESS: i32 = -1;

/// Stateless production `IUiHost` ComObject. Construct once per
/// scripting session and intern via `ScriptHost::intern` so scripts
/// can hold a stable `&IUiHost` reference across frames.
pub struct ImguiUiHost {
    /// Tracks which `dock_layout_once(root_id, ...)` invocations have
    /// already seeded their dock-builder layout this session, so the
    /// helper is idempotent when scripts call it every frame.
    dock_layouts_built: RefCell<HashSet<String>>,
    /// Keyed read-only text buffers for `set_text_buffer` /
    /// `show_text_buffer` (see `TextBufferRegistry`).
    text_buffers: RefCell<TextBufferRegistry>,
    /// Cross-frame press latch for script-drawn interactive widgets
    /// (`press_latch` / `set_press_latch`).
    ///
    /// This lives on the host, not in the script's `UiCtx`, because it must
    /// survive between frames. Several screens build their paint context
    /// inside `render` — with script-side storage those screens silently
    /// reset the latch every frame, so a press could never be observed on
    /// the following release frame and `on_click` would never fire.
    /// Anchoring it here makes that class of bug impossible to write.
    ///
    /// Seeded with the scripts' `NO_PRESS` sentinel.
    press_latch: Cell<i32>,
}

ComObject_UiHost!(super::ImguiUiHost);

impl ImguiUiHost {
    pub fn create() -> ComRc<IUiHost> {
        ComRc::<IUiHost>::from_object(ImguiUiHost {
            dock_layouts_built: RefCell::new(HashSet::new()),
            text_buffers: RefCell::new(TextBufferRegistry::default()),
            press_latch: Cell::new(NO_PRESS),
        })
    }
}

impl IUiHostImpl for ImguiUiHost {
    fn window(&self, title: &str, w: f32, h: f32, flags: i32, body: ComRc<IAction>) {
        with_frame("window", |f| {
            let [w, h] = f.scaled_size(w, h);
            f.ui.window(title)
                .size([w, h], imgui::Condition::FirstUseEver)
                .flags(imgui::WindowFlags::from_bits_truncate(flags as u32))
                .build(|| {
                    body.invoke();
                });
        });
    }

    fn window_centered(&self, title: &str, w: f32, h: f32, body: ComRc<IAction>) {
        with_frame("window_centered", |f| {
            let [w, h] = f.scaled_size(w, h);
            let [display_w, display_h] = f.ui.io().display_size;
            let cx = (display_w - w) / 2.0;
            let cy = (display_h - h) / 2.0;
            f.ui.window(title)
                .size([w, h], imgui::Condition::Always)
                .position([cx, cy], imgui::Condition::Always)
                .movable(false)
                .title_bar(false)
                .build(|| {
                    body.invoke();
                });
        });
    }

    fn window_centered_closable(&self, title: &str, w: f32, h: f32, body: ComRc<IAction>) -> bool {
        with_frame("window_centered_closable", |f| {
            let [w, h] = f.scaled_size(w, h);
            let [display_w, display_h] = f.ui.io().display_size;
            let cx = (display_w - w) / 2.0;
            let cy = (display_h - h) / 2.0;
            let mut open = true;
            f.ui.window(title)
                .size([w, h], imgui::Condition::Always)
                .position([cx, cy], imgui::Condition::Always)
                .movable(false)
                .collapsible(false)
                .opened(&mut open)
                .build(|| {
                    body.invoke();
                });
            !open
        })
        .unwrap_or(false)
    }

    fn window_fullscreen(&self, title: &str, flags: i32, body: ComRc<IAction>) {
        with_frame("window_fullscreen", |f| {
            let display = f.ui.io().display_size;
            let chrome = imgui::WindowFlags::NO_TITLE_BAR
                | imgui::WindowFlags::NO_RESIZE
                | imgui::WindowFlags::NO_MOVE
                | imgui::WindowFlags::NO_COLLAPSE
                | imgui::WindowFlags::NO_BRING_TO_FRONT_ON_FOCUS
                | imgui::WindowFlags::NO_NAV_FOCUS
                | imgui::WindowFlags::NO_SCROLLBAR
                | imgui::WindowFlags::NO_SCROLL_WITH_MOUSE;
            let extra = imgui::WindowFlags::from_bits_truncate(flags as u32);
            let pad_token =
                f.ui.push_style_var(imgui::StyleVar::WindowPadding([0.0, 0.0]));
            let rounding_token = f.ui.push_style_var(imgui::StyleVar::WindowRounding(0.0));
            let border_token = f.ui.push_style_var(imgui::StyleVar::WindowBorderSize(0.0));
            f.ui.window(title)
                .position([0.0, 0.0], imgui::Condition::Always)
                .size(display, imgui::Condition::Always)
                .flags(chrome | extra)
                .build(|| {
                    body.invoke();
                });
            border_token.pop();
            rounding_token.pop();
            pad_token.pop();
        });
    }

    fn begin_window_fullscreen(&self, title: &str, flags: i32) {
        with_frame("begin_window_fullscreen", |f| {
            let display = f.ui.io().display_size;
            let chrome = imgui::WindowFlags::NO_TITLE_BAR
                | imgui::WindowFlags::NO_RESIZE
                | imgui::WindowFlags::NO_MOVE
                | imgui::WindowFlags::NO_COLLAPSE
                | imgui::WindowFlags::NO_BRING_TO_FRONT_ON_FOCUS
                | imgui::WindowFlags::NO_NAV_FOCUS
                | imgui::WindowFlags::NO_SCROLLBAR
                | imgui::WindowFlags::NO_SCROLL_WITH_MOUSE;
            let extra = imgui::WindowFlags::from_bits_truncate(flags as u32);
            let title = CString::new(title).expect("window title cannot contain NUL");
            unsafe {
                imgui::sys::igPushStyleVar_Vec2(
                    imgui::sys::ImGuiStyleVar_WindowPadding as i32,
                    imgui::sys::ImVec2 { x: 0.0, y: 0.0 },
                );
                imgui::sys::igPushStyleVar_Float(
                    imgui::sys::ImGuiStyleVar_WindowRounding as i32,
                    0.0,
                );
                imgui::sys::igPushStyleVar_Float(
                    imgui::sys::ImGuiStyleVar_WindowBorderSize as i32,
                    0.0,
                );
                imgui::sys::igSetNextWindowPos(
                    imgui::sys::ImVec2 { x: 0.0, y: 0.0 },
                    imgui::sys::ImGuiCond_Always as i32,
                    imgui::sys::ImVec2 { x: 0.0, y: 0.0 },
                );
                imgui::sys::igSetNextWindowSize(
                    imgui::sys::ImVec2 {
                        x: display[0],
                        y: display[1],
                    },
                    imgui::sys::ImGuiCond_Always as i32,
                );
                imgui::sys::igBegin(
                    title.as_ptr(),
                    std::ptr::null_mut(),
                    (chrome | extra).bits() as imgui::sys::ImGuiWindowFlags,
                );
            }
            f.fullscreen_window_depth
                .set(f.fullscreen_window_depth.get() + 1);
        });
    }

    fn end_window_fullscreen(&self) {
        with_frame("end_window_fullscreen", |f| {
            if f.fullscreen_window_depth.get() == 0 {
                log::error!("end_window_fullscreen called without a matching begin");
                return;
            }
            unsafe {
                imgui::sys::igEnd();
                imgui::sys::igPopStyleVar(3);
            }
            f.fullscreen_window_depth
                .set(f.fullscreen_window_depth.get() - 1);
        });
    }

    fn child_window(&self, id: &str, w: f32, h: f32, body: ComRc<IAction>) {
        with_frame("child_window", |f| {
            let [w, h] = f.scaled_size(w, h);
            f.ui.child_window(id).size([w, h]).build(|| {
                body.invoke();
            });
        });
    }

    fn table(&self, id: &str, cols: i32, body: ComRc<IAction>) {
        with_frame("table", |f| {
            // Disambiguate against repeat table ids per imgui's
            // BeginTable invariant (same id requires same column
            // count). Per-frame monotonic counter scoped to this
            // frame's IUiHost.
            let n = f.table_counter.get();
            f.table_counter.set(n + 1);
            let table_id = format!("{}##ui_host_table_{}", id, n);
            if let Some(_t) = f.ui.begin_table(&table_id, cols as usize) {
                body.invoke();
            }
        });
    }

    fn tab_bar(&self, id: &str, body: ComRc<IAction>) {
        with_frame("tab_bar", |f| {
            let bar = imgui::TabBar::new(id).flags(
                imgui::TabBarFlags::REORDERABLE
                    | imgui::TabBarFlags::FITTING_POLICY_DEFAULT
                    | imgui::TabBarFlags::AUTO_SELECT_NEW_TABS,
            );
            bar.build(f.ui, || {
                body.invoke();
            });
        });
    }

    fn tree_node(&self, label: &str, body: ComRc<IAction>) {
        with_frame("tree_node", |f| {
            if let Some(_node) =
                f.ui.tree_node_config(label)
                    .flags(imgui::TreeNodeFlags::SPAN_FULL_WIDTH)
                    .push()
            {
                body.invoke();
            }
        });
    }

    fn group(&self, body: ComRc<IAction>) {
        with_frame("group", |f| {
            f.ui.group(|| {
                body.invoke();
            });
        });
    }

    fn style_alpha(&self, alpha: f32, body: ComRc<IAction>) {
        with_frame("style_alpha", |f| {
            let token = f.ui.push_style_var(imgui::StyleVar::Alpha(alpha));
            body.invoke();
            token.pop();
        });
    }

    fn clip_rect(&self, x0: f32, y0: f32, x1: f32, y1: f32, body: ComRc<IAction>) {
        let _ = with_frame("clip_rect", |f| {
            let s = if f.dpi_scale > 0.0 { f.dpi_scale } else { 1.0 };
            let min = imgui::sys::ImVec2 {
                x: x0 * s,
                y: y0 * s,
            };
            let max = imgui::sys::ImVec2 {
                x: x1 * s,
                y: y1 * s,
            };

            // The script UI layer draws through two lists: cursor-positioned
            // widgets land on the current window's list, while absolutely
            // placed art (`image_rect` / `text_at`) goes on the background
            // list. `igPushClipRect` only covers the former, so the
            // background list needs its own push or overhanging art would
            // escape the region.
            //
            // Both pushes use raw `imgui-sys` rather than the safe
            // `DrawListMut::with_clip_rect_intersect`. That wrapper holds a
            // `DrawListMut` token for the duration of its closure, and
            // imgui-rs allows only ONE live instance of the background draw
            // list — so any widget inside `body` that calls `image_rect` /
            // `text_at` (which re-acquire it) panics with "The DrawListMut
            // instance for the background draw list is already loaded!".
            // That is precisely what a clipped `Sprite` does, so the safe
            // form aborts the process on the first clipped frame. Pushing
            // and popping around the body keeps no token alive while script
            // code runs.
            //
            // `intersect_with_current_clip_rect = true` on both, so nesting
            // composes and a child region can never widen its parent's.
            unsafe {
                let bg = imgui::sys::igGetBackgroundDrawList_Nil();
                // PushClipRect marks the current window as written. Absolute
                // canvases must not activate imgui's implicit "Debug" window.
                let window = imgui::sys::igGetCurrentWindowRead();
                let clip_window = !window.is_null() && !(*window).IsFallbackWindow;
                if clip_window {
                    imgui::sys::igPushClipRect(min, max, true);
                }
                if !bg.is_null() {
                    imgui::sys::ImDrawList_PushClipRect(bg, min, max, true);
                }

                body.invoke();

                if !bg.is_null() {
                    imgui::sys::ImDrawList_PopClipRect(bg);
                }
                if clip_window {
                    imgui::sys::igPopClipRect();
                }
            }
        });
    }

    fn with_font(&self, font_idx: i32, body: ComRc<IAction>) {
        with_frame("with_font", |f| {
            let font = f
                .fonts
                .get(font_idx as usize)
                .copied()
                .unwrap_or_else(|| f.ui.fonts().fonts()[0]);
            let token = f.ui.push_font(font);
            body.invoke();
            token.pop();
        });
    }
    fn tab_item(&self, label: &str, closable: bool, body: ComRc<IAction>) -> bool {
        with_frame("tab_item", |f| {
            let mut opened = true;
            let item = if closable {
                imgui::TabItem::new(label).opened(&mut opened)
            } else {
                imgui::TabItem::new(label)
            };
            item.build(f.ui, || {
                body.invoke();
            });
            // `opened` is set to false by imgui-rs when the user
            // clicks the close button on this frame. If the script
            // declared the tab as non-closable, never report a close.
            closable && !opened
        })
        .unwrap_or(false)
    }

    fn same_line(&self) {
        let _ = with_frame("same_line", |f| f.ui.same_line());
    }

    fn dummy(&self, w: f32, h: f32) {
        let _ = with_frame("dummy", |f| {
            let [w, h] = f.scaled_size(w, h);
            f.ui.dummy([w, h]);
        });
    }

    fn spacer(&self, w: f32, h: f32) {
        let _ = with_frame("spacer", |f| {
            let [w, h] = f.scaled_size(w, h);
            f.ui.dummy([w, h]);
        });
    }

    fn table_next_column(&self) {
        let _ = with_frame("table_next_column", |f| f.ui.table_next_column());
    }

    fn text(&self, s: &str) {
        let _ = with_frame("text", |f| f.ui.text(s));
    }

    fn text_with_font(&self, font_idx: i32, s: &str) {
        let _ = with_frame("text_with_font", |f| {
            let font = f
                .fonts
                .get(font_idx as usize)
                .copied()
                .unwrap_or_else(|| f.ui.fonts().fonts()[0]);
            let token = f.ui.push_font(font);
            f.ui.text(s);
            token.pop();
        });
    }

    fn button(&self, label: &str, w: f32, h: f32) -> bool {
        with_frame("button", |f| {
            let [w, h] = f.scaled_size(w, h);
            f.ui.button_with_size(label, [w, h])
        })
        .unwrap_or(false)
    }

    fn button_enabled(&self, label: &str, w: f32, h: f32, enabled: bool) -> bool {
        with_frame("button_enabled", |f| {
            let [w, h] = f.scaled_size(w, h);
            let _disabled = f.ui.begin_disabled(!enabled);
            f.ui.button_with_size(label, [w, h])
        })
        .unwrap_or(false)
    }

    fn checkbox(&self, label: &str, value: bool) -> bool {
        with_frame("checkbox", |f| {
            let mut v = value;
            f.ui.checkbox(label, &mut v);
            v
        })
        .unwrap_or(value)
    }

    fn slider_int(&self, label: &str, value: i32, min: i32, max: i32) -> i32 {
        with_frame("slider_int", |f| {
            let (lo, hi) = if min <= max { (min, max) } else { (max, min) };
            let mut v = value.clamp(lo, hi);
            f.ui.slider_config(label, lo, hi).build(&mut v);
            v
        })
        .unwrap_or(value)
    }

    fn set_next_item_width(&self, w: f32) {
        let _ = with_frame("set_next_item_width", |f| {
            let scaled = if w >= 0.0 {
                f.scaled_size(w, 0.0)[0]
            } else {
                w
            };
            f.ui.set_next_item_width(scaled);
        });
    }

    fn image(&self, texture_com_id: i32, w: f32, h: f32) {
        let _ = with_frame("image", |f| {
            let [w, h] = f.scaled_size(w, h);
            let id = f.textures.borrow_mut().resolve(texture_com_id as i64);
            match id {
                Some(texture_id) => imgui::Image::new(texture_id, [w, h]).build(f.ui),
                None if texture_com_id >= 0 => {
                    imgui::Image::new(imgui::TextureId::new(texture_com_id as usize), [w, h])
                        .build(f.ui)
                }
                None => f.ui.text("[missing texture]"),
            }
        });
    }

    fn image_fit(&self, texture_com_id: i32, src_w: f32, src_h: f32) {
        let _ = with_frame("image_fit", |f| {
            if src_w <= 0.0 || src_h <= 0.0 {
                return;
            }
            let texture_id = f
                .textures
                .borrow_mut()
                .resolve(texture_com_id as i64)
                .or_else(|| {
                    (texture_com_id >= 0).then(|| imgui::TextureId::new(texture_com_id as usize))
                });
            let Some(texture_id) = texture_id else {
                f.ui.text("[missing texture]");
                return;
            };
            let [avail_w, avail_h] = f.ui.content_region_avail();
            if avail_w <= 0.0 || avail_h <= 0.0 {
                return;
            }
            let scale = (avail_w / src_w).min(avail_h / src_h);
            let target = [src_w * scale, src_h * scale];
            let cursor = f.ui.cursor_pos();
            f.ui.set_cursor_pos([
                cursor[0] + (avail_w - target[0]) * 0.5,
                cursor[1] + (avail_h - target[1]) * 0.5,
            ]);
            imgui::Image::new(texture_id, target).build(f.ui);
        });
    }

    fn image_uv(&self, texture_com_id: i32, w: f32, h: f32, u0: f32, v0: f32, u1: f32, v1: f32) {
        let _ = with_frame("image_uv", |f| {
            let [w, h] = f.scaled_size(w, h);
            let id = f.textures.borrow_mut().resolve(texture_com_id as i64);
            let texture_id = match id {
                Some(id) => id,
                None if texture_com_id >= 0 => imgui::TextureId::new(texture_com_id as usize),
                None => {
                    f.ui.text("[missing texture]");
                    return;
                }
            };
            imgui::Image::new(texture_id, [w, h])
                .uv0([u0, v0])
                .uv1([u1, v1])
                .build(f.ui);
        });
    }

    fn multiline_text(&self, content: &str, w: f32, h: f32) {
        let _ = with_frame("multiline_text", |f| {
            let n = f.multiline_counter.get();
            f.multiline_counter.set(n + 1);
            let id = format!("##ui_host_multi_{}", n);
            let [w, h] = f.scaled_size(w, h);
            // Uncached read-only viewer: recomputes line offsets every
            // frame, so it is O(content length) per frame and only
            // suitable for small/transient text. For large or persistent
            // content (file dumps, logs, structured JSON) callers MUST
            // use `set_text_buffer` (once) + `show_text_buffer` (per
            // frame) instead — that path keeps the big string off the
            // per-frame FFI boundary and caches the line offsets.
            radiance::perf::time("editor.multiline_text_us", || {
                let mut ranges = Vec::new();
                compute_line_ranges(content, &mut ranges);
                render_clipped_lines(f, &id, w, h, content, &ranges);
            });
        });
    }

    fn set_text_buffer(&self, key: i32, content: &str) {
        // Copies the (possibly multi-MB) string across the FFI boundary
        // once and precomputes its line offsets. Scripts call this only
        // when a buffer's content changes — never per frame — so this
        // O(content length) work happens once per open/switch, not per
        // frame.
        radiance::perf::time("editor.text_buffer_set_us", || {
            let mut reg = self.text_buffers.borrow_mut();
            reg.tick += 1;
            let tick = reg.tick;

            // Evict the least-recently-shown buffer before inserting a
            // brand-new key at capacity, so closed tabs don't pile up.
            if !reg.buffers.contains_key(&key) && reg.buffers.len() >= TEXT_BUFFER_CAP {
                if let Some(victim) = reg
                    .buffers
                    .iter()
                    .min_by_key(|(_, b)| b.last_shown)
                    .map(|(k, _)| *k)
                {
                    reg.buffers.remove(&victim);
                }
            }

            let entry = reg.buffers.entry(key).or_insert_with(|| TextBuffer {
                content: String::new(),
                line_ranges: Vec::new(),
                last_shown: tick,
            });
            if entry.content.as_str() != content {
                entry.content.clear();
                entry.content.push_str(content);
                compute_line_ranges(&entry.content, &mut entry.line_ranges);
            }
            entry.last_shown = tick;
        });
    }

    fn show_text_buffer(&self, key: i32, w: f32, h: f32) -> bool {
        with_frame("show_text_buffer", |f| {
            let n = f.multiline_counter.get();
            f.multiline_counter.set(n + 1);
            let id = format!("##ui_host_textbuf_{}", n);
            let [w, h] = f.scaled_size(w, h);
            radiance::perf::time("editor.text_buffer_show_us", || {
                let mut reg = self.text_buffers.borrow_mut();
                reg.tick += 1;
                let tick = reg.tick;
                if let Some(buf) = reg.buffers.get_mut(&key) {
                    buf.last_shown = tick;
                    render_clipped_lines(f, &id, w, h, &buf.content, &buf.line_ranges);
                    true
                } else {
                    false
                }
            })
        })
        .unwrap_or(false)
    }

    fn copy_text_buffer(&self, key: i32) {
        // The clipped viewer renders non-selectable `ui.text` lines (the
        // trade-off for O(visible-lines) rendering), so this is how the
        // user copies the full content. The buffer is already host-side,
        // so nothing large crosses the FFI boundary.
        let _ = with_frame("copy_text_buffer", |f| {
            let reg = self.text_buffers.borrow();
            if let Some(buf) = reg.buffers.get(&key) {
                f.ui.set_clipboard_text(&buf.content);
            }
        });
    }

    fn tree_leaf(&self, label: &str, selected: bool) -> bool {
        with_frame("tree_leaf", |f| {
            let _node =
                f.ui.tree_node_config(label)
                    .flags(imgui::TreeNodeFlags::SPAN_FULL_WIDTH)
                    .leaf(true)
                    .selected(selected)
                    .push();
            f.ui.is_item_clicked()
        })
        .unwrap_or(false)
    }

    fn tree_leaf_colored(
        &self,
        label: &str,
        selected: bool,
        r: f32,
        g: f32,
        b: f32,
        a: f32,
    ) -> bool {
        with_frame("tree_leaf_colored", |f| {
            let _color = f.ui.push_style_color(imgui::StyleColor::Text, [r, g, b, a]);
            let _node =
                f.ui.tree_node_config(label)
                    .flags(imgui::TreeNodeFlags::SPAN_FULL_WIDTH)
                    .leaf(true)
                    .selected(selected)
                    .push();
            f.ui.is_item_clicked()
        })
        .unwrap_or(false)
    }

    fn list_clipped(&self, count: i32, body: ComRc<IAction>) {
        with_frame("list_clipped", |f| {
            if count <= 0 {
                return;
            }
            // Time the full clipped section (begin + per-row body
            // invocations + end). Cheap when perf is disabled (no
            // syscalls/allocations).
            radiance::perf::time("editor.tree.render_us", || {
                let prev = f.list_clipped_index.replace(-1);
                let clipper = imgui::ListClipper::new(count);
                let tok = clipper.begin(f.ui);
                let mut visible: u64 = 0;
                for row in tok.iter() {
                    f.list_clipped_index.set(row);
                    body.invoke();
                    visible = visible.saturating_add(1);
                }
                f.list_clipped_index.set(prev);
                radiance::perf::count("editor.ui.list_clipped.rows", visible);
            });
        });
    }

    fn list_clipped_index(&self) -> i32 {
        with_frame("list_clipped_index", |f| f.list_clipped_index.get()).unwrap_or(-1)
    }

    fn tree_node_open(&self, label: &str) -> bool {
        with_frame("tree_node_open", |f| {
            let token =
                f.ui.tree_node_config(label)
                    .flags(imgui::TreeNodeFlags::SPAN_FULL_WIDTH)
                    .push();
            let is_open = token.is_some();
            // Defuse the RAII drop guard: the matching `tree_pop`
            // (called by the script after rendering the body) issues
            // the real `igTreePop`. Dropping the token here would
            // pop the imgui scope before the body widgets are
            // submitted, which is exactly what we don't want.
            std::mem::forget(token);
            is_open
        })
        .unwrap_or(false)
    }

    fn tree_node_open_colored(&self, label: &str, r: f32, g: f32, b: f32, a: f32) -> bool {
        with_frame("tree_node_open_colored", |f| {
            let color = f.ui.push_style_color(imgui::StyleColor::Text, [r, g, b, a]);
            let token =
                f.ui.tree_node_config(label)
                    .flags(imgui::TreeNodeFlags::SPAN_FULL_WIDTH)
                    .push();
            drop(color);
            let is_open = token.is_some();
            std::mem::forget(token);
            is_open
        })
        .unwrap_or(false)
    }

    fn tree_pop(&self) {
        let _ = with_frame("tree_pop", |_f| {
            // imgui-rs only exposes TreePop via the RAII token, but
            // it's a thin wrapper over `igTreePop`. We invoke the
            // sys binding directly so callers can pair manually.
            unsafe { imgui::sys::igTreePop() }
        });
    }

    fn is_item_hovered(&self) -> bool {
        with_frame("is_item_hovered", |f| f.ui.is_item_hovered()).unwrap_or(false)
    }

    fn mouse_down(&self, button: i32) -> bool {
        with_frame("mouse_down", |f| {
            f.ui.is_mouse_down(map_mouse_button(button))
        })
        .unwrap_or(false)
    }

    fn mouse_clicked(&self, button: i32) -> bool {
        with_frame("mouse_clicked", |f| {
            f.ui.is_mouse_clicked(map_mouse_button(button))
        })
        .unwrap_or(false)
    }

    fn time_milliseconds(&self) -> i32 {
        with_frame("time_milliseconds", |f| {
            ((f.ui.time() * 1000.) as u64 & 0x7fffffff) as i32
        })
        .unwrap_or(0)
    }

    fn mouse_drag_delta_x(&self, button: i32) -> f32 {
        with_frame("mouse_drag_delta_x", |f| {
            f.ui.mouse_drag_delta_with_button(map_mouse_button(button))[0]
        })
        .unwrap_or(0.0)
    }

    fn mouse_drag_delta_y(&self, button: i32) -> f32 {
        with_frame("mouse_drag_delta_y", |f| {
            f.ui.mouse_drag_delta_with_button(map_mouse_button(button))[1]
        })
        .unwrap_or(0.0)
    }

    fn reset_mouse_drag_delta(&self, button: i32) {
        let _ = with_frame("reset_mouse_drag_delta", |f| {
            f.ui.reset_mouse_drag_delta(map_mouse_button(button))
        });
    }

    fn mouse_wheel(&self) -> f32 {
        with_frame("mouse_wheel", |f| f.ui.io().mouse_wheel).unwrap_or(0.0)
    }

    fn mouse_pos_x(&self) -> f32 {
        with_frame("mouse_pos_x", |f| {
            let x = f.ui.io().mouse_pos[0];
            if f.dpi_scale > 0.0 {
                x / f.dpi_scale
            } else {
                x
            }
        })
        .unwrap_or(0.0)
    }

    fn mouse_pos_y(&self) -> f32 {
        with_frame("mouse_pos_y", |f| {
            let y = f.ui.io().mouse_pos[1];
            if f.dpi_scale > 0.0 {
                y / f.dpi_scale
            } else {
                y
            }
        })
        .unwrap_or(0.0)
    }

    fn content_region_avail_x(&self) -> i32 {
        with_frame("content_region_avail_x", |f| {
            let [w, _] = f.ui.content_region_avail();
            // Return in script-side (unscaled) units to match how
            // widgets accept sizes; the value is meant to be fed back
            // into `image(...)` (which scales it via `scaled_size`) or
            // `IRenderTarget.resize(int, int)`.
            let logical = if f.dpi_scale > 0.0 {
                w / f.dpi_scale
            } else {
                w
            };
            logical.max(0.0) as i32
        })
        .unwrap_or(0)
    }

    fn content_region_avail_y(&self) -> i32 {
        with_frame("content_region_avail_y", |f| {
            let [_, h] = f.ui.content_region_avail();
            let logical = if f.dpi_scale > 0.0 {
                h / f.dpi_scale
            } else {
                h
            };
            logical.max(0.0) as i32
        })
        .unwrap_or(0)
    }

    fn fill_rect(&self, x0: f32, y0: f32, x1: f32, y1: f32, r: f32, g: f32, b: f32, a: f32) {
        let _ = with_frame("fill_rect", |f| {
            let s = if f.dpi_scale > 0.0 { f.dpi_scale } else { 1.0 };
            let color = imgui::ImColor32::from_rgba_f32s(r, g, b, a);
            f.ui.get_background_draw_list()
                .add_rect([x0 * s, y0 * s], [x1 * s, y1 * s], color)
                .filled(true)
                .build();
        });
    }

    fn image_rect(
        &self,
        texture_com_id: i32,
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        u0: f32,
        v0: f32,
        u1: f32,
        v1: f32,
    ) {
        self.image_rect_tinted(
            texture_com_id,
            x0,
            y0,
            x1,
            y1,
            u0,
            v0,
            u1,
            v1,
            1.,
            1.,
            1.,
            1.,
        );
    }

    fn image_rect_tinted(
        &self,
        texture_com_id: i32,
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        u0: f32,
        v0: f32,
        u1: f32,
        v1: f32,
        r: f32,
        g: f32,
        b: f32,
        a: f32,
    ) {
        let _ = with_frame("image_rect_tinted", |f| {
            let texture_id = f
                .textures
                .borrow_mut()
                .resolve(texture_com_id as i64)
                .or_else(|| {
                    (texture_com_id >= 0).then(|| imgui::TextureId::new(texture_com_id as usize))
                });
            let Some(texture_id) = texture_id else {
                return;
            };
            let s = if f.dpi_scale > 0.0 { f.dpi_scale } else { 1.0 };
            f.ui.get_background_draw_list()
                .add_image(texture_id, [x0 * s, y0 * s], [x1 * s, y1 * s])
                .uv_min([u0, v0])
                .uv_max([u1, v1])
                .col([r, g, b, a * unsafe { (*imgui::sys::igGetStyle()).Alpha }])
                .build();
        });
    }

    fn image_rotated(
        &self,
        texture_com_id: i32,
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        pivot_x: f32,
        pivot_y: f32,
        radians: f32,
        u0: f32,
        v0: f32,
        u1: f32,
        v1: f32,
    ) {
        let _ = with_frame("image_rotated", |f| {
            let texture_id = f
                .textures
                .borrow_mut()
                .resolve(texture_com_id as i64)
                .or_else(|| {
                    (texture_com_id >= 0).then(|| imgui::TextureId::new(texture_com_id as usize))
                });
            let Some(texture_id) = texture_id else {
                return;
            };
            let scale = if f.dpi_scale > 0.0 { f.dpi_scale } else { 1.0 };
            let (sin, cos) = radians.sin_cos();
            let point = |x: f32, y: f32| {
                [
                    (pivot_x + (x - pivot_x) * cos - (y - pivot_y) * sin) * scale,
                    (pivot_y + (x - pivot_x) * sin + (y - pivot_y) * cos) * scale,
                ]
            };
            f.ui.get_background_draw_list()
                .add_image_quad(
                    texture_id,
                    point(x0, y0),
                    point(x1, y0),
                    point(x1, y1),
                    point(x0, y1),
                )
                .uv([u0, v0], [u1, v0], [u1, v1], [u0, v1])
                .build();
        });
    }

    fn image_batch(&self, kinds: &[i32], texture_com_ids: &[i32], commands: &[f32]) {
        if kinds.len() != texture_com_ids.len() || commands.len() != kinds.len() * 12 {
            log::warn!(
                "IUiHost::image_batch rejected mismatched lengths: kinds={}, textures={}, commands={}",
                kinds.len(),
                texture_com_ids.len(),
                commands.len()
            );
            return;
        }
        if kinds.iter().any(|kind| !matches!(kind, 0 | 1)) {
            log::warn!("IUiHost::image_batch rejected an unknown command kind");
            return;
        }
        let _ = with_frame("image_batch", |f| {
            submit_image_batch(f, kinds, texture_com_ids, commands);
        });
    }

    fn image_batch_clipped(
        &self,
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        kinds: &[i32],
        texture_com_ids: &[i32],
        commands: &[f32],
    ) {
        if kinds.len() != texture_com_ids.len() || commands.len() != kinds.len() * 12 {
            log::warn!("IUiHost::image_batch_clipped rejected mismatched lengths");
            return;
        }
        if kinds.iter().any(|kind| !matches!(kind, 0 | 1)) {
            log::warn!("IUiHost::image_batch_clipped rejected an unknown command kind");
            return;
        }
        let _ = with_frame("image_batch_clipped", |f| {
            let scale = if f.dpi_scale > 0.0 { f.dpi_scale } else { 1.0 };
            let min = imgui::sys::ImVec2 {
                x: x0 * scale,
                y: y0 * scale,
            };
            let max = imgui::sys::ImVec2 {
                x: x1 * scale,
                y: y1 * scale,
            };
            unsafe {
                let bg = imgui::sys::igGetBackgroundDrawList_Nil();
                if !bg.is_null() {
                    imgui::sys::ImDrawList_PushClipRect(bg, min, max, true);
                }
                submit_image_batch(f, kinds, texture_com_ids, commands);
                if !bg.is_null() {
                    imgui::sys::ImDrawList_PopClipRect(bg);
                }
            }
        });
    }

    fn image_rect_additive(
        &self,
        texture_com_id: i32,
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        u0: f32,
        v0: f32,
        u1: f32,
        v1: f32,
        r: f32,
        g: f32,
        b: f32,
        a: f32,
    ) {
        let _ = with_frame("image_rect_additive", |f| {
            let texture = f
                .textures
                .borrow_mut()
                .resolve(texture_com_id as i64)
                .or_else(|| {
                    (texture_com_id >= 0).then(|| imgui::TextureId::new(texture_com_id as usize))
                });
            let Some(texture) = texture else { return };
            let s = if f.dpi_scale > 0.0 { f.dpi_scale } else { 1.0 };
            radiance::imgui::additive::add_image(radiance::imgui::additive::AdditiveImage {
                texture,
                rect: [x0 * s, y0 * s, x1 * s, y1 * s],
                uv: [u0, v0, u1, v1],
                color: [r, g, b, a],
            });
        });
    }

    fn text_at(&self, x: f32, y: f32, r: f32, g: f32, b: f32, a: f32, s: &str) {
        let _ = with_frame("text_at", |f| {
            // Prefer the registered LARGE game font (the PAL3 in-game
            // dialog font); fall back to the default atlas font when no
            // game font was registered. The pushed font is read by the
            // draw list's `add_text` at submission time.
            let font = radiance::imgui::game_font(radiance::imgui::GameFontSize::LARGE)
                .unwrap_or_else(|| f.ui.fonts().fonts()[0]);
            let token = f.ui.push_font(font);
            let scale = if f.dpi_scale > 0.0 { f.dpi_scale } else { 1.0 };
            let color = imgui::ImColor32::from_rgba_f32s(r, g, b, a);
            f.ui.get_background_draw_list()
                .add_text([x * scale, y * scale], color, s);
            token.pop();
        });
    }

    fn game_font_size(&self) -> f32 {
        with_frame("game_font_size", |f| {
            let Some(font) = radiance::imgui::game_font(radiance::imgui::GameFontSize::LARGE)
            else {
                return 0.0;
            };
            let size =
                f.ui.fonts()
                    .get_font(font)
                    .map(|fnt| fnt.font_size)
                    .unwrap_or(0.0);
            if f.dpi_scale > 0.0 {
                size / f.dpi_scale
            } else {
                size
            }
        })
        .unwrap_or(0.0)
    }

    fn text_at_small(&self, x: f32, y: f32, r: f32, g: f32, b: f32, a: f32, s: &str) {
        let _ = with_frame("text_at_small", |f| {
            // Same as `text_at` but with the SMALL game-font face (the
            // PAL3 in-game dialog size). Falls back to the default atlas
            // font when no game font was registered.
            let font = radiance::imgui::game_font(radiance::imgui::GameFontSize::SMALL)
                .unwrap_or_else(|| f.ui.fonts().fonts()[0]);
            let token = f.ui.push_font(font);
            let scale = if f.dpi_scale > 0.0 { f.dpi_scale } else { 1.0 };
            let color = imgui::ImColor32::from_rgba_f32s(r, g, b, a);
            f.ui.get_background_draw_list()
                .add_text([x * scale, y * scale], color, s);
            token.pop();
        });
    }

    fn game_font_size_small(&self) -> f32 {
        with_frame("game_font_size_small", |f| {
            let Some(font) = radiance::imgui::game_font(radiance::imgui::GameFontSize::SMALL)
            else {
                return 0.0;
            };
            let size =
                f.ui.fonts()
                    .get_font(font)
                    .map(|fnt| fnt.font_size)
                    .unwrap_or(0.0);
            if f.dpi_scale > 0.0 {
                size / f.dpi_scale
            } else {
                size
            }
        })
        .unwrap_or(0.0)
    }

    fn text_at_size(&self, x: f32, y: f32, size: f32, r: f32, g: f32, b: f32, a: f32, s: &str) {
        if !size.is_finite() || size <= 0.0 {
            return;
        }
        with_frame("text_at_size", |f| {
            let font = radiance::imgui::game_font(radiance::imgui::GameFontSize::LARGE)
                .unwrap_or_else(|| f.ui.fonts().fonts()[0]);
            let _font = f.ui.push_font(font);
            let scale = if f.dpi_scale > 0.0 { f.dpi_scale } else { 1.0 };
            unsafe {
                imgui::sys::ImDrawList_AddText_FontPtr(
                    imgui::sys::igGetBackgroundDrawList_Nil(),
                    imgui::sys::igGetFont(),
                    size * scale,
                    imgui::sys::ImVec2 {
                        x: x * scale,
                        y: y * scale,
                    },
                    imgui::ImColor32::from_rgba_f32s(r, g, b, a).to_bits(),
                    s.as_ptr().cast(),
                    s.as_ptr().add(s.len()).cast(),
                    0.0,
                    std::ptr::null(),
                );
            }
        });
    }

    fn text_at_native(
        &self,
        font_idx: i32,
        x: f32,
        y: f32,
        size: f32,
        width: f32,
        line_space: f32,
        r: f32,
        g: f32,
        b: f32,
        a: f32,
        s: &str,
    ) {
        if ![x, y, size, width, line_space]
            .iter()
            .all(|v| v.is_finite())
            || size <= 0.
        {
            return;
        }
        with_frame("text_at_native", |f| {
            let (font, draw_size, line_height) = native_text_font(f.ui, font_idx, size);
            let _font = f.ui.push_font(font);
            let advance = |ch: char| {
                let mut buffer = [0; 4];
                f.ui.calc_text_size(ch.encode_utf8(&mut buffer))[0] * draw_size
                    / f.ui.current_font_size()
            };
            let scale = if f.dpi_scale > 0. { f.dpi_scale } else { 1. };
            for (line, text) in native_text_lines(s, width, advance).iter().enumerate() {
                unsafe {
                    imgui::sys::ImDrawList_AddText_FontPtr(
                        imgui::sys::igGetBackgroundDrawList_Nil(),
                        imgui::sys::igGetFont(),
                        draw_size * scale,
                        imgui::sys::ImVec2 {
                            x: x * scale,
                            y: (y + line as f32 * (line_height + line_space)) * scale,
                        },
                        imgui::ImColor32::from_rgba_f32s(r, g, b, a).to_bits(),
                        text.as_ptr().cast(),
                        text.as_ptr().add(text.len()).cast(),
                        0.,
                        std::ptr::null(),
                    );
                }
            }
        });
    }

    fn text_at_native_sc(
        &self,
        font_idx: i32,
        x: f32,
        y: f32,
        size: f32,
        width: f32,
        line_space: f32,
        r: f32,
        g: f32,
        b: f32,
        a: f32,
        s: &str,
    ) {
        if ![x, y, size, width, line_space]
            .iter()
            .all(|v| v.is_finite())
            || size <= 0.
        {
            return;
        }
        let formatted = with_frame("text_at_native_sc", |f| {
            let (font, draw_size, line_height) = native_text_font(f.ui, font_idx, size);
            let _font = f.ui.push_font(font);
            let lines = native_sc_text_runs(s, width, [r, g, b, a], |ch| {
                let mut buffer = [0; 4];
                f.ui.calc_text_size(ch.encode_utf8(&mut buffer))[0] * draw_size
                    / f.ui.current_font_size()
            });
            (line_height, lines)
        });
        if let Some((line_height, lines)) = formatted {
            for (line, runs) in lines.into_iter().enumerate() {
                for run in runs {
                    self.text_at_native(
                        font_idx,
                        x + run.x,
                        y + line as f32 * (line_height + line_space),
                        size,
                        0.,
                        line_space,
                        run.color[0],
                        run.color[1],
                        run.color[2],
                        run.color[3],
                        &run.text,
                    );
                }
            }
        }
    }

    fn pixel_aligned_native(&self, value: f32) -> f32 {
        with_frame("pixel_aligned_native", |f| {
            native_pixel_alignment(value, f.dpi_scale)
        })
        .unwrap_or(value)
    }

    fn text_line_height_native(&self, font_idx: i32, size: f32) -> f32 {
        if !size.is_finite() || size <= 0. {
            return 0.;
        }
        with_frame("text_line_height_native", |f| {
            native_text_font(f.ui, font_idx, size).2
        })
        .unwrap_or(0.)
    }

    fn text_width_native(&self, font_idx: i32, size: f32, s: &str) -> f32 {
        if !size.is_finite() || size <= 0. {
            return 0.;
        }
        with_frame("text_width_native", |f| {
            let (font, draw_size, _) = native_text_font(f.ui, font_idx, size);
            let _font = f.ui.push_font(font);
            s.lines()
                .map(|line| {
                    line.chars()
                        .map(|ch| {
                            let mut buffer = [0; 4];
                            f.ui.calc_text_size(ch.encode_utf8(&mut buffer))[0] * draw_size
                                / f.ui.current_font_size()
                        })
                        .sum::<f32>()
                })
                .fold(0., f32::max)
        })
        .unwrap_or(0.)
    }

    fn style_color(&self, slot: i32, r: f32, g: f32, b: f32, a: f32, body: ComRc<IAction>) {
        with_frame("style_color", |f| {
            let token = f.ui.push_style_color(map_style_color(slot), [r, g, b, a]);
            body.invoke();
            token.pop();
        });
    }

    fn set_cursor_pos(&self, x: f32, y: f32) {
        let _ = with_frame("set_cursor_pos", |f| {
            // Mirror the `scaled_size` convention used by other
            // widgets: positive values are script-logical pixels
            // multiplied by `dpi_scale`; non-positive values pass
            // through unchanged so callers can emit imgui sentinels
            // like 0.0 or negative offsets if needed.
            let sx = scale_script_dimension(x, f.dpi_scale);
            let sy = scale_script_dimension(y, f.dpi_scale);
            f.ui.set_cursor_pos([sx, sy]);
        });
    }

    fn cursor_pos_x(&self) -> f32 {
        with_frame("cursor_pos_x", |f| {
            let [x, _] = f.ui.cursor_pos();
            if f.dpi_scale > 0.0 {
                x / f.dpi_scale
            } else {
                x
            }
        })
        .unwrap_or(0.0)
    }

    fn cursor_pos_y(&self) -> f32 {
        with_frame("cursor_pos_y", |f| {
            let [_, y] = f.ui.cursor_pos();
            if f.dpi_scale > 0.0 {
                y / f.dpi_scale
            } else {
                y
            }
        })
        .unwrap_or(0.0)
    }

    fn display_size_x(&self) -> i32 {
        with_frame("display_size_x", |f| {
            let [w, _] = f.ui.io().display_size;
            let logical = if f.dpi_scale > 0.0 {
                w / f.dpi_scale
            } else {
                w
            };
            logical.max(0.0) as i32
        })
        .unwrap_or(0)
    }

    fn display_size_y(&self) -> i32 {
        with_frame("display_size_y", |f| {
            let [_, h] = f.ui.io().display_size;
            let logical = if f.dpi_scale > 0.0 {
                h / f.dpi_scale
            } else {
                h
            };
            logical.max(0.0) as i32
        })
        .unwrap_or(0)
    }

    fn calc_text_size_x(&self, s: &str) -> f32 {
        with_frame("calc_text_size_x", |f| {
            let [w, _] = f.ui.calc_text_size(s);
            if f.dpi_scale > 0.0 {
                w / f.dpi_scale
            } else {
                w
            }
        })
        .unwrap_or(0.0)
    }

    fn calc_text_size_y(&self, s: &str) -> f32 {
        with_frame("calc_text_size_y", |f| {
            let [_, h] = f.ui.calc_text_size(s);
            if f.dpi_scale > 0.0 {
                h / f.dpi_scale
            } else {
                h
            }
        })
        .unwrap_or(0.0)
    }

    fn press_latch(&self) -> i32 {
        self.press_latch.get()
    }

    fn set_press_latch(&self, key: i32) {
        self.press_latch.set(key);
    }

    fn any_key_or_mouse_down(&self) -> bool {
        with_frame("any_key_or_mouse_down", |f| {
            let io = f.ui.io();
            io.keys_down.iter().any(|&k| k) || io.mouse_down.iter().any(|&k| k)
        })
        .unwrap_or(false)
    }

    fn dock_space(&self, root_id: &str, body: ComRc<IAction>) {
        with_frame("dock_space", |f| {
            // Use the main viewport's *work* area (pos/size) rather than
            // the raw display size: imgui shrinks the work region to
            // exclude the main menu bar (and any other viewport-level
            // decorations), so the dockspace no longer sits on top of
            // `main_menu_bar`. Falls back to the full display when the
            // viewport pointer is unexpectedly null.
            let (pos, size) = unsafe {
                let vp = imgui::sys::igGetMainViewport();
                if vp.is_null() {
                    let d = f.ui.io().display_size;
                    ([0.0, 0.0], d)
                } else {
                    let work_pos = (*vp).WorkPos;
                    let work_size = (*vp).WorkSize;
                    ([work_pos.x, work_pos.y], [work_size.x, work_size.y])
                }
            };
            let pad_token =
                f.ui.push_style_var(imgui::StyleVar::WindowPadding([0.0, 0.0]));
            let rounding_token = f.ui.push_style_var(imgui::StyleVar::WindowRounding(0.0));
            let border_token = f.ui.push_style_var(imgui::StyleVar::WindowBorderSize(0.0));
            let flags = imgui::WindowFlags::NO_TITLE_BAR
                | imgui::WindowFlags::NO_COLLAPSE
                | imgui::WindowFlags::NO_RESIZE
                | imgui::WindowFlags::NO_MOVE
                | imgui::WindowFlags::NO_BRING_TO_FRONT_ON_FOCUS
                | imgui::WindowFlags::NO_NAV_FOCUS
                | imgui::WindowFlags::NO_DOCKING;
            f.ui.window(&format!("##{}_host", root_id))
                .position(pos, imgui::Condition::Always)
                .size(size, imgui::Condition::Always)
                .flags(flags)
                .build(|| {
                    // Push WindowBg=transparent for the dockspace call only,
                    // mirroring `radiance_editor::MainPageDirector` so the
                    // central node stays see-through even when populated.
                    let bg_token =
                        f.ui.push_style_color(imgui::StyleColor::WindowBg, [0.0, 0.0, 0.0, 0.0]);
                    let id = dock_string_id(root_id);
                    unsafe {
                        imgui::sys::igDockSpace(
                            id,
                            imgui::sys::ImVec2::new(0.0, 0.0),
                            imgui::sys::ImGuiDockNodeFlags::from_le(
                                imgui::sys::ImGuiDockNodeFlags_PassthruCentralNode as i32,
                            ),
                            ::std::ptr::null::<imgui::sys::ImGuiWindowClass>(),
                        );
                    }
                    bg_token.pop();
                    body.invoke();
                });
            border_token.pop();
            rounding_token.pop();
            pad_token.pop();
        });
    }

    fn window_docked(&self, title: &str, body: ComRc<IAction>) {
        with_frame("window_docked", |f| {
            f.ui.window(title).build(|| {
                body.invoke();
            });
        });
    }

    fn dock_layout_once(
        &self,
        root_id: &str,
        left_window: &str,
        right_window: &str,
        bottom_window: &str,
        center_window: &str,
        left_ratio: f32,
        right_ratio: f32,
        bottom_ratio: f32,
    ) {
        // Idempotent: only seed the layout the first time we see this root_id.
        {
            let mut built = self.dock_layouts_built.borrow_mut();
            if built.contains(root_id) {
                return;
            }
            built.insert(root_id.to_string());
        }
        // Defer to imgui-sys's dock builder. We split off Left first,
        // then Right, then Bottom from the remaining centre node so the
        // ratios are taken with respect to the shrinking centre region.
        // This matches the typical 4-pane editor layout.
        let root = dock_string_id(root_id);
        let size = with_frame("dock_layout_once.size", |f| f.ui.io().display_size)
            .unwrap_or([1280.0, 720.0]);
        unsafe {
            imgui::sys::igDockBuilderRemoveNode(root);
            imgui::sys::igDockBuilderAddNode(
                root,
                imgui::sys::ImGuiDockNodeFlags::from_le(
                    imgui::sys::ImGuiDockNodeFlags_DockSpace as i32,
                ),
            );
            imgui::sys::igDockBuilderSetNodeSize(root, imgui::sys::ImVec2::new(size[0], size[1]));

            let mut left_id: imgui::sys::ImGuiID = 0;
            let mut center_after_left: imgui::sys::ImGuiID = 0;
            imgui::sys::igDockBuilderSplitNode(
                root,
                imgui::sys::ImGuiDir_Left,
                left_ratio.clamp(0.05, 0.9),
                &mut left_id,
                &mut center_after_left,
            );

            let mut right_id: imgui::sys::ImGuiID = 0;
            let mut center_after_right: imgui::sys::ImGuiID = 0;
            // Ratio is relative to the remaining centre node, so scale
            // the user-provided fraction-of-total by 1/(1-left_ratio).
            let remaining_after_left = (1.0 - left_ratio).max(0.05);
            let right_rel = (right_ratio / remaining_after_left).clamp(0.05, 0.9);
            imgui::sys::igDockBuilderSplitNode(
                center_after_left,
                imgui::sys::ImGuiDir_Right,
                right_rel,
                &mut right_id,
                &mut center_after_right,
            );

            let mut bottom_id: imgui::sys::ImGuiID = 0;
            let mut center_id: imgui::sys::ImGuiID = 0;
            let remaining_centre = remaining_after_left * (1.0 - right_rel).max(0.05);
            let bottom_rel = if remaining_centre > 0.0 {
                (bottom_ratio / remaining_centre).clamp(0.05, 0.9)
            } else {
                0.25
            };
            imgui::sys::igDockBuilderSplitNode(
                center_after_right,
                imgui::sys::ImGuiDir_Down,
                bottom_rel,
                &mut bottom_id,
                &mut center_id,
            );

            dock_window(left_window, left_id);
            dock_window(right_window, right_id);
            dock_window(bottom_window, bottom_id);
            dock_window(center_window, center_id);

            imgui::sys::igDockBuilderFinish(root);
        }
    }

    fn dock_layout_assets_once(
        &self,
        root_id: &str,
        left_window: &str,
        right_window: &str,
        left_ratio: f32,
    ) {
        {
            let mut built = self.dock_layouts_built.borrow_mut();
            if built.contains(root_id) {
                return;
            }
            built.insert(root_id.to_string());
        }
        let root = dock_string_id(root_id);
        let size = with_frame("dock_layout_assets_once.size", |f| f.ui.io().display_size)
            .unwrap_or([1280.0, 720.0]);
        unsafe {
            imgui::sys::igDockBuilderRemoveNode(root);
            imgui::sys::igDockBuilderAddNode(
                root,
                imgui::sys::ImGuiDockNodeFlags::from_le(
                    imgui::sys::ImGuiDockNodeFlags_DockSpace as i32,
                ),
            );
            imgui::sys::igDockBuilderSetNodeSize(root, imgui::sys::ImVec2::new(size[0], size[1]));

            let mut left_id: imgui::sys::ImGuiID = 0;
            let mut right_id: imgui::sys::ImGuiID = 0;
            imgui::sys::igDockBuilderSplitNode(
                root,
                imgui::sys::ImGuiDir_Left,
                left_ratio.clamp(0.05, 0.95),
                &mut left_id,
                &mut right_id,
            );

            dock_window(left_window, left_id);
            dock_window(right_window, right_id);

            imgui::sys::igDockBuilderFinish(root);
        }
    }

    fn dock_layout_scene_once(
        &self,
        root_id: &str,
        inspector_window: &str,
        hierarchy_window: &str,
        scene_view_window: &str,
        resource_window: &str,
        preview_window: &str,
        right_ratio: f32,
        bottom_ratio: f32,
        hierarchy_ratio: f32,
        resource_ratio: f32,
    ) {
        {
            let mut built = self.dock_layouts_built.borrow_mut();
            if built.contains(root_id) {
                return;
            }
            built.insert(root_id.to_string());
        }
        let root = dock_string_id(root_id);
        let size = with_frame("dock_layout_scene_once.size", |f| f.ui.io().display_size)
            .unwrap_or([1280.0, 720.0]);
        unsafe {
            imgui::sys::igDockBuilderRemoveNode(root);
            imgui::sys::igDockBuilderAddNode(
                root,
                imgui::sys::ImGuiDockNodeFlags::from_le(
                    imgui::sys::ImGuiDockNodeFlags_DockSpace as i32,
                ),
            );
            imgui::sys::igDockBuilderSetNodeSize(root, imgui::sys::ImVec2::new(size[0], size[1]));

            // 1) Split the inspector off to the right.
            let mut right_id: imgui::sys::ImGuiID = 0;
            let mut left_col: imgui::sys::ImGuiID = 0;
            imgui::sys::igDockBuilderSplitNode(
                root,
                imgui::sys::ImGuiDir_Right,
                right_ratio.clamp(0.05, 0.9),
                &mut right_id,
                &mut left_col,
            );

            // 2) Split the left column into top (scene view) / bottom.
            let mut bottom_id: imgui::sys::ImGuiID = 0;
            let mut top_id: imgui::sys::ImGuiID = 0;
            imgui::sys::igDockBuilderSplitNode(
                left_col,
                imgui::sys::ImGuiDir_Down,
                bottom_ratio.clamp(0.05, 0.9),
                &mut bottom_id,
                &mut top_id,
            );

            // 3) Split the top into hierarchy (left) / main scene view (right).
            let mut hierarchy_id: imgui::sys::ImGuiID = 0;
            let mut scene_view_id: imgui::sys::ImGuiID = 0;
            imgui::sys::igDockBuilderSplitNode(
                top_id,
                imgui::sys::ImGuiDir_Left,
                hierarchy_ratio.clamp(0.05, 0.9),
                &mut hierarchy_id,
                &mut scene_view_id,
            );

            // 4) Split the bottom into resource (left) / preview (right).
            let mut resource_id: imgui::sys::ImGuiID = 0;
            let mut preview_id: imgui::sys::ImGuiID = 0;
            imgui::sys::igDockBuilderSplitNode(
                bottom_id,
                imgui::sys::ImGuiDir_Left,
                resource_ratio.clamp(0.05, 0.9),
                &mut resource_id,
                &mut preview_id,
            );

            dock_window(inspector_window, right_id);
            dock_window(hierarchy_window, hierarchy_id);
            dock_window(scene_view_window, scene_view_id);
            dock_window(resource_window, resource_id);
            dock_window(preview_window, preview_id);

            imgui::sys::igDockBuilderFinish(root);
        }
    }

    fn main_menu_bar(&self, body: ComRc<IAction>) {
        with_frame("main_menu_bar", |f| {
            f.ui.main_menu_bar(|| {
                body.invoke();
            });
        });
    }

    fn menu(&self, label: &str, body: ComRc<IAction>) {
        with_frame("menu", |f| {
            // Same rounded-highlight trick as `menu_item`: imgui's
            // `BeginMenu` paints its hover/open highlight via Selectable
            // (rounding hardcoded to 0). Suppress that flat rect by
            // pushing the header colors transparent for the duration of
            // the `begin_menu` call, then render our own rounded
            // background into a draw-list channel positioned behind the
            // label text.
            let (hovered_col, active_col, sel_col, rounding) = unsafe {
                let style = f.ui.style();
                (
                    style.colors[imgui::StyleColor::HeaderHovered as usize],
                    style.colors[imgui::StyleColor::HeaderActive as usize],
                    style.colors[imgui::StyleColor::Header as usize],
                    style.frame_rounding,
                )
            };
            let transparent = [0.0_f32, 0.0, 0.0, 0.0];
            let h_tok =
                f.ui.push_style_color(imgui::StyleColor::HeaderHovered, transparent);
            let ha_tok =
                f.ui.push_style_color(imgui::StyleColor::HeaderActive, transparent);
            let hd_tok =
                f.ui.push_style_color(imgui::StyleColor::Header, transparent);

            // Widen the popup this menu is about to open so its
            // `SpanAvailWidth` items fill a larger area (Blender-style,
            // with the highlight extending past the label). Affects only
            // the child popup window, never the menu-bar entry itself, so
            // top-level *File* / *View* entries keep their natural width.
            // `popup_extra` must outlive the `begin_menu` call below.
            let popup_extra = menu_popup_extra_width().unwrap_or(0.0);
            if popup_extra > 0.0 {
                widen_next_menu_popup(&popup_extra);
            }

            // Acquire the draw list, run `begin_menu` inside a
            // channel-split so we can paint a rounded bg behind the
            // label, then drop the `DrawListMut` *before* invoking the
            // body. imgui-rs guards `get_window_draw_list` with a
            // global single-instance lock; the body may open a nested
            // menu that needs to acquire the same lock for its own
            // rounded highlight, so holding the outer one across the
            // body call would panic.
            let token_opt: Option<imgui::MenuToken<'_>> = {
                let dl = f.ui.get_window_draw_list();
                let mut token: Option<imgui::MenuToken<'_>> = None;
                dl.channels_split(2, |splitter| {
                    splitter.set_current(1); // foreground: label text
                    token = f.ui.begin_menu(label);
                    let hovered = f.ui.is_item_hovered();
                    let held = f.ui.is_item_active();
                    let opened = token.is_some();
                    if hovered || opened {
                        let col = if held && hovered {
                            active_col
                        } else if hovered {
                            hovered_col
                        } else {
                            sel_col
                        };
                        let min = f.ui.item_rect_min();
                        let max = f.ui.item_rect_max();
                        splitter.set_current(0); // background fill
                        dl.add_rect(min, max, col)
                            .rounding(rounding)
                            .filled(true)
                            .build();
                    }
                });
                token
            };

            // Pop the transparent overrides *before* running the body
            // so any nested `menu_item`/`menu` inside the open popup
            // snapshots the real header colors when drawing their own
            // rounded highlights.
            hd_tok.pop();
            ha_tok.pop();
            h_tok.pop();

            if token_opt.is_some() {
                body.invoke();
            }
            // `token_opt` drops here, calling EndMenu.
        });
    }

    fn menu_item(&self, label: &str, selected: bool) -> bool {
        with_frame("menu_item", |f| render_menu_item(f, label, selected, true)).unwrap_or(false)
    }

    fn menu_item_enabled(&self, label: &str, selected: bool, enabled: bool) -> bool {
        with_frame("menu_item_enabled", |f| {
            render_menu_item(f, label, selected, enabled)
        })
        .unwrap_or(false)
    }
}

fn render_menu_item(f: &ImguiFrameState<'_>, label: &str, selected: bool, enabled: bool) -> bool {
    // imgui's Selectable (used by MenuItem) hardcodes rounding=0 in its
    // RenderFrame call. Suppress that fill and paint a rounded background.
    let (hovered_col, active_col, sel_col, rounding) = unsafe {
        let style = f.ui.style();
        (
            style.colors[imgui::StyleColor::HeaderHovered as usize],
            style.colors[imgui::StyleColor::HeaderActive as usize],
            style.colors[imgui::StyleColor::Header as usize],
            style.frame_rounding,
        )
    };
    let transparent = [0.0_f32, 0.0, 0.0, 0.0];
    let h_tok =
        f.ui.push_style_color(imgui::StyleColor::HeaderHovered, transparent);
    let ha_tok =
        f.ui.push_style_color(imgui::StyleColor::HeaderActive, transparent);
    let hd_tok =
        f.ui.push_style_color(imgui::StyleColor::Header, transparent);

    let mut activated = false;
    let dl = f.ui.get_window_draw_list();
    dl.channels_split(2, |splitter| {
        splitter.set_current(1);
        activated =
            f.ui.menu_item_config(label)
                .selected(selected)
                .enabled(enabled)
                .build();

        let hovered = f.ui.is_item_hovered();
        let held = f.ui.is_item_active();
        if enabled && (hovered || selected) {
            let col = if held && hovered {
                active_col
            } else if hovered {
                hovered_col
            } else {
                sel_col
            };
            let min = f.ui.item_rect_min();
            let max = f.ui.item_rect_max();
            splitter.set_current(0);
            dl.add_rect(min, max, col)
                .rounding(rounding)
                .filled(true)
                .build();
        }
    });

    hd_tok.pop();
    ha_tok.pop();
    h_tok.pop();
    activated
}

fn dock_string_id(s: &str) -> imgui::sys::ImGuiID {
    unsafe {
        let p = s.as_ptr() as *const std::os::raw::c_char;
        imgui::sys::igGetID_StrStr(p, p.add(s.len()))
    }
}

fn dock_window(name: &str, node_id: imgui::sys::ImGuiID) {
    if name.is_empty() {
        return;
    }
    let cstr =
        std::ffi::CString::new(name).unwrap_or_else(|_| std::ffi::CString::new("##").unwrap());
    unsafe {
        imgui::sys::igDockBuilderDockWindow(cstr.as_ptr(), node_id);
    }
}

fn map_style_color(slot: i32) -> imgui::StyleColor {
    // Mirror the IDL's documented mapping. Restricted to the slots
    // the title-page port actually needs; out-of-range values fall
    // back to `Text` so a script typo can't take down the renderer.
    match slot {
        0 => imgui::StyleColor::Text,
        2 => imgui::StyleColor::WindowBg,
        21 => imgui::StyleColor::Button,
        22 => imgui::StyleColor::ButtonHovered,
        23 => imgui::StyleColor::ButtonActive,
        _ => imgui::StyleColor::Text,
    }
}

fn map_mouse_button(button: i32) -> imgui::MouseButton {
    match button {
        0 => imgui::MouseButton::Left,
        1 => imgui::MouseButton::Right,
        2 => imgui::MouseButton::Middle,
        3 => imgui::MouseButton::Extra1,
        4 => imgui::MouseButton::Extra2,
        _ => imgui::MouseButton::Left,
    }
}
