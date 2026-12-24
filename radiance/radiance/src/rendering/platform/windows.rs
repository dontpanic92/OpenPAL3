use windows_sys::Win32::Foundation::{HWND, RECT};
use windows_sys::Win32::UI::WindowsAndMessaging as winuser;

#[derive(Copy, Clone)]
pub struct Window {
    pub hwnd: HWND,
}

impl Window {
    pub fn size(&self) -> (u32, u32) {
        unsafe {
            let mut rc: RECT = std::mem::zeroed();
            winuser::GetWindowRect(self.hwnd, &mut rc);
            ((rc.right - rc.left) as u32, (rc.bottom - rc.top) as u32)
        }
    }
}
