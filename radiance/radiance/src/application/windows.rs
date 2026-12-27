use std::ptr::null_mut;
use windows_sys::Win32::Foundation::{
    FARPROC, GetLastError, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM,
};
use windows_sys::Win32::Graphics::Gdi as wingdi;
use windows_sys::Win32::System::LibraryLoader as libloaderapi;
use windows_sys::Win32::UI::WindowsAndMessaging as winuser;

fn utf16_z<T: AsRef<str>>(s: T) -> Vec<u16> {
    s.as_ref()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect()
}

/// Dynamically resolve a function from a system DLL.
///
/// `dll_name` and `proc_name` must be NUL-terminated. Returns `None` if the
/// DLL cannot be loaded or the export is missing — used so we can call
/// Windows-version-gated APIs without preventing the binary from loading on
/// older OS versions.
unsafe fn load_proc<F: Copy>(dll_name: &str, proc_name: &str) -> Option<F> {
    debug_assert!(dll_name.ends_with('\0'));
    debug_assert!(proc_name.ends_with('\0'));
    debug_assert_eq!(std::mem::size_of::<F>(), std::mem::size_of::<FARPROC>());
    let dll_w: Vec<u16> = dll_name.encode_utf16().collect();
    // SAFETY: caller passes NUL-terminated names; both Win32 calls accept
    // pointers to NUL-terminated buffers, and `transmute_copy` is safe
    // because the function-pointer size is debug-asserted to match FARPROC.
    unsafe {
        let module = libloaderapi::LoadLibraryW(dll_w.as_ptr());
        if module.is_null() {
            return None;
        }
        let addr = libloaderapi::GetProcAddress(module, proc_name.as_ptr())?;
        Some(std::mem::transmute_copy::<_, F>(&addr))
    }
}

const WM_CLOSE_WINDOW: u32 = winuser::WM_USER + 1;
pub type MessageCallback = Box<dyn Fn(&winuser::MSG)>;

pub struct Platform {
    instance: HINSTANCE,
    hwnd: HWND,
    dpi_scale: f32,
    msg_callbacks: Vec<MessageCallback>,
    quit_requested: std::rc::Rc<std::cell::Cell<bool>>,
}

impl Platform {
    pub fn new() -> Self {
        Self::set_dpi_awareness();
        let instance = unsafe { libloaderapi::GetModuleHandleW(std::ptr::null()) };
        let hwnd = Platform::create_window(instance, "Radiance");
        if hwnd.is_null() {
            println!("{}", unsafe { GetLastError() });
        }

        let dpi_scale = get_dpi(hwnd).0 as f32 / 96.;
        Self {
            instance,
            hwnd,
            dpi_scale,
            msg_callbacks: vec![],
            quit_requested: std::rc::Rc::new(std::cell::Cell::new(false)),
        }
    }

    pub fn show_error_dialog(title: &str, msg: &str) {
        let msg_w = utf16_z(msg);
        let title_w = utf16_z(title);
        unsafe {
            winuser::MessageBoxW(
                null_mut(),
                msg_w.as_ptr(),
                title_w.as_ptr(),
                winuser::MB_OK | winuser::MB_ICONERROR,
            );
        }
    }

    pub fn initialize(&self) {
        unsafe {
            winuser::ShowWindow(self.hwnd, winuser::SW_SHOW);
            // Asset loading can block before the swapchain's first presentation.
            let mut rect = std::mem::zeroed();
            winuser::GetClientRect(self.hwnd, &mut rect);
            let dc = wingdi::GetDC(self.hwnd);
            if !dc.is_null() {
                wingdi::FillRect(dc, &rect, wingdi::GetStockObject(wingdi::BLACK_BRUSH) as _);
                wingdi::ReleaseDC(self.hwnd, dc);
            }
        }
    }

    pub fn add_message_callback(&mut self, callback: MessageCallback) {
        self.msg_callbacks.push(callback);
    }

    pub fn process_message(&self) -> bool {
        unsafe {
            let mut msg = winuser::MSG {
                hwnd: null_mut(),
                message: 0,
                wParam: 0,
                lParam: 0,
                time: 0,
                pt: POINT { x: 0, y: 0 },
            };
            loop {
                let has_msg =
                    winuser::PeekMessageW(&mut msg, null_mut(), 0, 0, winuser::PM_REMOVE) != 0;
                if !has_msg {
                    return true;
                }

                if msg.message == WM_CLOSE_WINDOW {
                    return false;
                }

                for cb in &self.msg_callbacks {
                    cb(&msg);
                }

                if msg.message != winuser::WM_SYSKEYDOWN {
                    winuser::TranslateMessage(&msg);
                    winuser::DispatchMessageW(&msg);
                }
            }
        }
    }

    pub fn run_event_loop<F: FnMut()>(&self, mut update_engine: F) {
        loop {
            if self.quit_requested.get() {
                break;
            }
            if !self.process_message() {
                break;
            }

            update_engine();
        }
    }

    pub fn request_exit(&self) {
        self.quit_requested.set(true);
    }

    pub fn hinstance(&self) -> HINSTANCE {
        self.instance
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    pub fn dpi_scale(&self) -> f32 {
        self.dpi_scale
    }

    /// Logical pixel extent of the window's inner client area. On
    /// Win32 we divide the client rect by the cached DPI scale —
    /// returns the same value as `size()` when scale is 1.0.
    pub fn logical_inner_extent(&self) -> Option<(u32, u32)> {
        let mut rc: RECT = unsafe { std::mem::zeroed() };
        let ok = unsafe { winuser::GetClientRect(self.hwnd, &mut rc) };
        if ok == 0 || rc.right <= rc.left || rc.bottom <= rc.top {
            return None;
        }
        let scale = (self.dpi_scale as f64).max(0.0001);
        let w = (((rc.right - rc.left) as f64) / scale).round() as u32;
        let h = (((rc.bottom - rc.top) as f64) / scale).round() as u32;
        Some((w.max(1), h.max(1)))
    }

    pub fn set_title(&self, title: &str) {
        let title_w = utf16_z(title);
        unsafe {
            winuser::SetWindowTextW(self.hwnd, title_w.as_ptr());
        }
    }

    fn set_dpi_awareness() {
        // Resolve DPI-awareness APIs at runtime so the binary still loads on
        // Windows 7/8/8.1/early-10, which lack SetProcessDpiAwarenessContext.
        unsafe {
            // 1. user32!SetProcessDpiAwarenessContext (Windows 10, 1607+)
            type SetProcessDpiAwarenessContextFn = unsafe extern "system" fn(isize) -> i32;
            const DPI_AWARENESS_CONTEXT_SYSTEM_AWARE: isize = -2;
            if let Some(f) = load_proc::<SetProcessDpiAwarenessContextFn>(
                "user32.dll\0",
                "SetProcessDpiAwarenessContext\0",
            ) {
                if f(DPI_AWARENESS_CONTEXT_SYSTEM_AWARE) != 0 {
                    return;
                }
            }

            // 2. shcore!SetProcessDpiAwareness (Windows 8.1+)
            type SetProcessDpiAwarenessFn = unsafe extern "system" fn(u32) -> i32;
            const PROCESS_SYSTEM_DPI_AWARE: u32 = 1;
            const S_OK: i32 = 0;
            if let Some(f) =
                load_proc::<SetProcessDpiAwarenessFn>("shcore.dll\0", "SetProcessDpiAwareness\0")
            {
                if f(PROCESS_SYSTEM_DPI_AWARE) == S_OK {
                    return;
                }
            }

            // 3. user32!SetProcessDPIAware (Windows Vista/7)
            type SetProcessDpiAwareFn = unsafe extern "system" fn() -> i32;
            if let Some(f) =
                load_proc::<SetProcessDpiAwareFn>("user32.dll\0", "SetProcessDPIAware\0")
            {
                let _ = f();
            }
        }
    }

    fn create_window(instance: HINSTANCE, title: &str) -> HWND {
        let class_name_w = utf16_z(WINDOW_CLASS_NAME);
        let title_w = utf16_z(title);
        unsafe {
            let wnd_class = winuser::WNDCLASSW {
                style: winuser::CS_HREDRAW | winuser::CS_VREDRAW,
                lpfnWndProc: Some(Platform::window_proc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: instance,
                hIcon: winuser::LoadIconW(null_mut(), winuser::IDI_APPLICATION),
                hCursor: winuser::LoadCursorW(null_mut(), winuser::IDC_ARROW),
                hbrBackground: null_mut(),
                lpszMenuName: null_mut(),
                lpszClassName: class_name_w.as_ptr(),
            };

            winuser::RegisterClassW(&wnd_class);
            winuser::CreateWindowExW(
                winuser::WS_EX_OVERLAPPEDWINDOW,
                class_name_w.as_ptr(),
                title_w.as_ptr(),
                winuser::WS_OVERLAPPEDWINDOW,
                winuser::CW_USEDEFAULT,
                winuser::CW_USEDEFAULT,
                1280,
                960,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                instance,
                std::ptr::null_mut(),
            )
        }
    }

    extern "system" fn window_proc(
        hwnd: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match message {
            winuser::WM_SETCURSOR
                if lparam as u16 == winuser::HTCLIENT as u16
                    && crate::imgui::native_cursor::apply(hwnd) =>
            {
                1
            }
            winuser::WM_NCDESTROY => {
                crate::imgui::native_cursor::clear(hwnd);
                unsafe { winuser::DefWindowProcW(hwnd, message, wparam, lparam) }
            }
            winuser::WM_ERASEBKGND => 1,
            winuser::WM_CLOSE => {
                unsafe { winuser::PostMessageW(hwnd, WM_CLOSE_WINDOW, 0, 0) };
                1
            }
            _ => unsafe { winuser::DefWindowProcW(hwnd, message, wparam, lparam) },
        }
    }
}

const WINDOW_CLASS_NAME: &str = "RADIANCE_WINDOW";

fn get_dpi(hwnd: HWND) -> (i32, i32) {
    let _ = hwnd;
    unsafe {
        let dc = wingdi::GetDC(null_mut());
        let x = wingdi::GetDeviceCaps(dc, wingdi::LOGPIXELSX as i32);
        let y = wingdi::GetDeviceCaps(dc, wingdi::LOGPIXELSY as i32);
        wingdi::ReleaseDC(null_mut(), dc);

        (x, y)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires a Windows desktop; uses only a one-pixel, non-activating owned window"]
    fn startup_replaces_unpresented_client_contents_with_black() {
        let platform = Platform::new();
        unsafe {
            winuser::SetWindowLongPtrW(
                platform.hwnd,
                winuser::GWL_EXSTYLE,
                (winuser::WS_EX_NOACTIVATE | winuser::WS_EX_TOOLWINDOW) as isize,
            );
            winuser::SetWindowLongPtrW(
                platform.hwnd,
                winuser::GWL_STYLE,
                winuser::WS_POPUP as isize,
            );
            winuser::SetWindowPos(
                platform.hwnd,
                winuser::HWND_TOPMOST,
                0,
                0,
                1,
                1,
                winuser::SWP_NOACTIVATE | winuser::SWP_FRAMECHANGED,
            );
            winuser::ShowWindow(platform.hwnd, winuser::SW_SHOWNOACTIVATE);
            let dc = wingdi::GetDC(platform.hwnd);
            assert!(!dc.is_null());
            let mut rect = std::mem::zeroed();
            winuser::GetClientRect(platform.hwnd, &mut rect);
            wingdi::FillRect(dc, &rect, wingdi::GetStockObject(wingdi::WHITE_BRUSH) as _);
            assert_eq!(wingdi::GetPixel(dc, 0, 0), 0x00ff_ffff);
            platform.initialize();
            assert_eq!(wingdi::GetPixel(dc, 0, 0), 0);
            assert_ne!(winuser::GetForegroundWindow(), platform.hwnd);
            wingdi::ReleaseDC(platform.hwnd, dc);
            winuser::DestroyWindow(platform.hwnd);
        }
    }
}
