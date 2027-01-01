//! HarmonyOS native window handle carried from XComponent surfaceId.

#[derive(Copy, Clone, Debug)]
pub struct Window {
    /// OHNativeWindow* obtained via OH_NativeWindow_CreateNativeWindowFromSurfaceId.
    pub native_window: *mut std::ffi::c_void,
    pub width: u32,
    pub height: u32,
}

// The underlying OHNativeWindow is owned by the host NAPI layer for the
// entire lifetime of the engine; Rust only borrows it.
unsafe impl Send for Window {}
unsafe impl Sync for Window {}

impl Window {
    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }
}
