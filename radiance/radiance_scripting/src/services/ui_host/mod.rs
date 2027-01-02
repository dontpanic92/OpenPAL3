//! `ImguiUiHost` — production `IUiHostImpl` backed by imgui-rs.
//!
//! The ComObject itself is stateless: every method routes through a
//! thread-local `ImguiFrameState` pointer that the host (typically
//! `ImguiUiFrameRenderer::render_frame`) sets up at the start of each frame and
//! tears down at the end via `with_imgui_frame`. This mirrors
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
use std::collections::HashSet;
use std::rc::Rc;

use crosscom::ComRc;
use radiance::comdef::IUiHost;

mod frame;
mod text;
mod widgets;

#[cfg(not(any(test, feature = "test-support")))]
pub(crate) use frame::{ImguiFrameState, with_imgui_frame};
#[cfg(any(test, feature = "test-support"))]
pub use frame::{ImguiFrameState, with_imgui_frame};
pub use frame::{
    UiManagerImmediateExt, draw_overlay_image, draw_ui_inspector_in_space,
    draw_ui_inspector_passive, ui_frame_want_capture_mouse, ui_framebuffer_scale,
    with_ui_frame_host, with_ui_host,
};
pub(crate) use text::native_text_lines;
pub(crate) use text::spaced_text_height;
pub use text::{DefaultRichTextFormatter, RichTextFormatter, RichTextRun};

use text::TextBufferRegistry;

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
    input_text_result: RefCell<String>,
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
    /// Pluggable text-layout and pixel-alignment policy shared with
    /// [`crate::services::ui_host_recording::RecordingUiHost`].
    rich_text_formatter: Rc<dyn RichTextFormatter>,
}

ComObject_UiHost!(super::ImguiUiHost);

impl ImguiUiHost {
    pub fn create() -> ComRc<IUiHost> {
        Self::create_with_formatter(Rc::new(DefaultRichTextFormatter))
    }

    pub fn create_with_formatter(rich_text_formatter: Rc<dyn RichTextFormatter>) -> ComRc<IUiHost> {
        ComRc::<IUiHost>::from_object(ImguiUiHost {
            dock_layouts_built: RefCell::new(HashSet::new()),
            text_buffers: RefCell::new(TextBufferRegistry::default()),
            input_text_result: RefCell::new(String::new()),
            press_latch: Cell::new(NO_PRESS),
            rich_text_formatter,
        })
    }
}
