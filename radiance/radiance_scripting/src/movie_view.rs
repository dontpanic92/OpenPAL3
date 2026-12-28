use crosscom::ComRc;
use radiance::ui::{UiRect, UiSurface};

use crate::comdef::services::IVideoHandle;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MovieEnd {
    Finished,
    Dismissed,
}

#[derive(Clone, Copy, Debug)]
pub enum MovieFit {
    AspectFit,
    /// Center the native video dimensions scaled by the surrounding UI's scale.
    NativeSize {
        scale: f32,
    },
}

/// Presents an already-started video. The caller supplies bounds and decides
/// how to route input and what to do when playback ends.
#[derive(Default)]
pub struct MovieView {
    handle: Option<ComRc<IVideoHandle>>,
}

impl MovieView {
    pub fn new(handle: ComRc<IVideoHandle>) -> Self {
        Self {
            handle: Some(handle),
        }
    }

    pub fn is_active(&self) -> bool {
        self.handle.is_some()
    }

    /// Poll playback and report an end transition once, even if not drawing.
    pub fn update(&mut self, dismiss: bool) -> Option<MovieEnd> {
        let handle = self.handle.as_ref()?;
        let end = if dismiss {
            MovieEnd::Dismissed
        } else if handle.state() == 0 {
            MovieEnd::Finished
        } else {
            return None;
        };
        self.stop();
        Some(end)
    }

    pub fn stop(&mut self) {
        if let Some(handle) = self.handle.take() {
            handle.stop();
        }
    }

    pub fn draw(&self, surface: &dyn UiSurface, bounds: UiRect, fit: MovieFit) {
        let Some(handle) = &self.handle else {
            return;
        };
        let (w, h) = (handle.width() as f32, handle.height() as f32);
        if w <= 0. || h <= 0. || bounds.width <= 0. || bounds.height <= 0. {
            return;
        }
        let scale = match fit {
            MovieFit::AspectFit => (bounds.width / w).min(bounds.height / h),
            MovieFit::NativeSize { scale } => scale,
        };
        if !scale.is_finite() || scale <= 0. {
            return;
        }
        let (w, h) = (w * scale, h * scale);
        let rect = UiRect::new(
            bounds.x + (bounds.width - w) * 0.5,
            bounds.y + (bounds.height - h) * 0.5,
            w,
            h,
        );
        surface.clip_rect(bounds, &mut || {
            surface.draw_texture(handle.texture_com_id(), rect);
        });
    }
}

impl Drop for MovieView {
    fn drop(&mut self) {
        self.stop();
    }
}
