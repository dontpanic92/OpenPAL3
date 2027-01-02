use std::cell::{Cell, RefCell};

use crosscom::ComRc;
use radiance::comdef::IUiHost;
use radiance::imgui::PositionedDrawLayer;

use super::ImguiUiHost;
use crate::services::texture_resolver::TextureResolver;

/// Per-frame backing state shared by every `IUiHost` call. Constructed
/// by the renderer for the duration of a single `render` traversal
/// and parked in a thread-local cell so the ComObject method bodies
/// can recover it.
pub struct ImguiFrameState<'a> {
    pub ui: &'a imgui::Ui,
    pub textures: RefCell<&'a mut dyn TextureResolver>,
    pub fonts: &'a [imgui::FontId],
    pub dpi_scale: f32,
    pub(super) imgui_context: Option<std::rc::Rc<radiance::imgui::ImguiContext>>,
    pub(super) positioned_layer: PositionedDrawLayer,
    pub(super) fullscreen_window_depth: Cell<u32>,
    pub(super) table_counter: Cell<u32>,
    pub(super) multiline_counter: Cell<u32>,
    /// Current row index inside an active `list_clipped(...)` body,
    /// or `-1` when no clipper body is on the stack. Scripts read this
    /// via `IUiHost.list_clipped_index()`. A single cell is enough
    /// because clippers are not nested (the body is a flat row
    /// renderer); if a body invokes `list_clipped` recursively the
    /// outer index would be clobbered, which we treat as a misuse.
    pub(super) list_clipped_index: Cell<i32>,
}

pub(super) fn submit_image_batch(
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
            f.positioned_layer
                .draw_list(f.ui)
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
            f.positioned_layer
                .draw_list(f.ui)
                .add_image_quad(
                    texture_id,
                    point(c[0], c[1]),
                    point(c[2], c[1]),
                    point(c[2], c[3]),
                    point(c[0], c[3]),
                )
                .uv([c[4], c[5]], [c[6], c[5]], [c[6], c[7]], [c[4], c[7]])
                .col([1.0, 1.0, 1.0, alpha * c[11]])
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
            imgui_context: None,
            positioned_layer: PositionedDrawLayer::Background,
            fullscreen_window_depth: Cell::new(0),
            table_counter: Cell::new(0),
            multiline_counter: Cell::new(0),
            list_clipped_index: Cell::new(-1),
        }
    }

    pub(crate) fn with_context(
        mut self,
        context: std::rc::Rc<radiance::imgui::ImguiContext>,
    ) -> Self {
        self.imgui_context = Some(context);
        self
    }

    pub(super) fn scaled_size(&self, w: f32, h: f32) -> [f32; 2] {
        [
            scale_script_dimension(w, self.dpi_scale),
            scale_script_dimension(h, self.dpi_scale),
        ]
    }
}

pub(super) fn scale_script_dimension(value: f32, dpi_scale: f32) -> f32 {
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
pub(super) fn menu_popup_extra_width() -> Option<f32> {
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
pub(super) fn widen_next_menu_popup(extra: &f32) {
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
    with_ui_host_on_layer(
        ui_manager,
        textures,
        PositionedDrawLayer::Background,
        ui_manager.dpi_scale(),
        body,
    )
}

fn with_ui_host_on_layer<R>(
    ui_manager: &radiance::radiance::UiManager,
    textures: &mut dyn TextureResolver,
    layer: PositionedDrawLayer,
    coordinate_scale: f32,
    body: impl FnOnce(&ComRc<IUiHost>) -> R,
) -> R {
    let ui = ui_manager.ui();
    let fonts: Vec<imgui::FontId> = ui.fonts().fonts().to_vec();
    let mut frame = ImguiFrameState::new(ui, textures, &fonts, coordinate_scale)
        .with_context(ui_manager.imgui_context());
    frame.positioned_layer = layer;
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

    /// Draws positioned primitives above ImGui windows in ImGui display
    /// coordinates, with no additional DPI scaling. Window widgets and
    /// special blend passes retain their normal layering.
    fn with_foreground_ui_host<R>(&self, body: impl FnOnce(&ComRc<IUiHost>) -> R) -> Option<R>;
}

struct SharedTextureResolver(std::rc::Rc<std::cell::RefCell<dyn TextureResolver>>);

impl TextureResolver for SharedTextureResolver {
    fn resolve(&mut self, com_id: i64) -> Option<imgui::TextureId> {
        self.0.borrow_mut().resolve(com_id)
    }
}

impl UiManagerImmediateExt for radiance::radiance::UiManager {
    fn with_ui_host<R>(&self, body: impl FnOnce(&ComRc<IUiHost>) -> R) -> Option<R> {
        let mut resolver = SharedTextureResolver(self.texture_resolver()?);
        Some(with_ui_host(self, &mut resolver, body))
    }

    fn with_foreground_ui_host<R>(&self, body: impl FnOnce(&ComRc<IUiHost>) -> R) -> Option<R> {
        let mut resolver = SharedTextureResolver(self.texture_resolver()?);
        Some(with_ui_host_on_layer(
            self,
            &mut resolver,
            PositionedDrawLayer::Foreground,
            1.0,
            body,
        ))
    }
}

/// Run `body` against the active frame's backend-independent [`UiFrameHost`].
pub fn with_ui_frame_host<R>(body: impl FnOnce(&dyn radiance::ui::UiFrameHost) -> R) -> Option<R> {
    with_frame("with_ui_frame_host", |frame| {
        let mut textures = frame.textures.borrow_mut();
        let host = radiance::imgui::ImguiFrameHost::new(
            frame.ui,
            frame.imgui_context.as_deref(),
            Some(&mut **textures),
            frame.dpi_scale,
        );
        body(&host)
    })
}

/// Whether the active UI frame currently claims pointer input.
pub fn ui_frame_want_capture_mouse() -> bool {
    with_frame("ui_frame_want_capture_mouse", |frame| {
        frame.ui.io().want_capture_mouse
    })
    .unwrap_or(false)
}

/// Draw a [`radiance::ui::UiInspector`] overlay in `space` on the active UI frame.
pub fn draw_ui_inspector_in_space(
    inspector: &mut radiance::ui::UiInspector,
    snapshot: Option<&radiance::ui::UiInspectionFrame>,
    space: radiance::ui::UiInspectionSpace,
) {
    let _ = with_frame("draw_ui_inspector_in_space", |frame| {
        inspector.draw_in_space(frame.ui, snapshot, space);
    });
}

/// Draw a passive [`radiance::ui::UiInspector`] overlay on the active UI frame.
pub fn draw_ui_inspector_passive(snapshot: &radiance::ui::UiInspectionFrame) {
    let _ = with_frame("draw_ui_inspector_passive", |frame| {
        radiance::ui::UiInspector::draw_passive(frame.ui, snapshot);
    });
}

/// Scale from UI host coordinates to framebuffer pixels in the active ImGui frame.
pub fn ui_framebuffer_scale() -> Option<[f32; 2]> {
    if FRAME.with(|cell| cell.get().is_null()) {
        return None;
    }
    with_frame("ui_framebuffer_scale", |frame| {
        let dpi = if frame.dpi_scale > 0. {
            frame.dpi_scale
        } else {
            1.
        };
        frame
            .ui
            .io()
            .display_framebuffer_scale
            .map(|scale| scale * dpi)
    })
}

pub fn draw_overlay_image(
    texture_com_id: i32,
    rect: [f32; 4],
    uv: [f32; 4],
    color: [f32; 4],
    rotation: f32,
    blend: radiance::imgui::additive::OverlayBlend<i32>,
    background: bool,
) {
    use radiance::imgui::additive::{
        OverlayBlend, OverlayImage, OverlayMask, add_background_image, add_image,
    };

    with_frame("draw_overlay_image", |frame| {
        let mut textures = frame.textures.borrow_mut();
        let Some(texture) = textures.resolve(i64::from(texture_com_id)) else {
            return;
        };
        let blend = match blend {
            OverlayBlend::Additive => OverlayBlend::Additive,
            OverlayBlend::Alpha => OverlayBlend::Alpha,
            OverlayBlend::Cutout(cutoff) => OverlayBlend::Cutout(cutoff),
            OverlayBlend::Dissolve { threshold, mask } => {
                let mask = if let Some(mask) = mask {
                    let Some(texture) = textures.resolve(i64::from(mask.texture)) else {
                        return;
                    };
                    Some(OverlayMask {
                        texture,
                        uv: mask.uv,
                    })
                } else {
                    None
                };
                OverlayBlend::Dissolve { threshold, mask }
            }
        };
        let scale = if frame.dpi_scale > 0.0 {
            frame.dpi_scale
        } else {
            1.0
        };
        let image = OverlayImage {
            texture,
            rect: rect.map(|v| v * scale),
            uv,
            color,
            rotation,
            blend,
        };
        if background {
            add_background_image(image);
        } else {
            add_image(image);
        }
    });
}

pub(super) fn with_frame<R>(
    label: &str,
    body: impl FnOnce(&ImguiFrameState<'_>) -> R,
) -> Option<R> {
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
