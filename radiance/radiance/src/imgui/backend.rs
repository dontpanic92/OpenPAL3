//! Raw ImGui integration for backend adapters, not game UI.

use std::rc::Rc;

use crate::radiance::UiManager;
use crate::ui::VideoFrameHandle;

use super::ImguiContext;

/// Access the active frame within a backend callback. Panics outside a frame.
///
/// ```compile_fail
/// use radiance::{imgui::backend, radiance::UiManager};
/// fn escape(manager: &UiManager) -> &imgui::Ui {
///     backend::with_current_ui(manager, |ui| ui)
/// }
/// ```
pub fn with_current_ui<R>(manager: &UiManager, body: impl FnOnce(&imgui::Ui) -> R) -> R {
    manager.with_active_ui(body)
}

/// Get the ImGui context for backend configuration and text services.
pub fn context(manager: &UiManager) -> Rc<ImguiContext> {
    manager.backend_context()
}

/// Configure the raw context outside an active frame.
pub fn with_context_mut<R>(manager: &UiManager, body: impl FnOnce(&mut imgui::Context) -> R) -> R {
    body(&mut manager.backend_context().raw_context_mut())
}

pub fn video_frame_texture(frame: VideoFrameHandle) -> imgui::TextureId {
    frame.0
}
