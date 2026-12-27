use std::{cell::RefCell, io, ptr, rc::Rc};

use imgui::{ConfigFlags, Ui};
use windows_sys::Win32::{
    Foundation::HWND,
    Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateBitmap, CreateDIBSection, DIB_RGB_COLORS,
        DeleteObject,
    },
    UI::WindowsAndMessaging::{
        CreateIconIndirect, DestroyCursor, GetCursor, HCURSOR, ICONINFO, IDC_ARROW, LoadCursorW,
        SetCursor,
    },
};

pub struct NativeCursor(HCURSOR);

impl NativeCursor {
    /// Creates a cursor at the artwork's pixel size, with a top-left hotspot.
    pub fn from_rgba(image: &image::RgbaImage) -> io::Result<Self> {
        let (width, height) = image.dimensions();
        if width == 0 || height == 0 || width > i32::MAX as u32 || height > i32::MAX as u32 {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let bitmap = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width as i32,
                biHeight: -(height as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..Default::default()
            },
            ..Default::default()
        };
        unsafe {
            let mut pixels = ptr::null_mut();
            let color = CreateDIBSection(
                ptr::null_mut(),
                &bitmap,
                DIB_RGB_COLORS,
                &mut pixels,
                ptr::null_mut(),
                0,
            );
            if color.is_null() {
                return Err(io::Error::last_os_error());
            }
            let pixels = std::slice::from_raw_parts_mut(pixels.cast::<u8>(), image.as_raw().len());
            let stride = (width as usize).div_ceil(16) * 2;
            let mut mask = vec![0u8; stride * height as usize];
            for (i, (src, dst)) in image.pixels().zip(pixels.chunks_exact_mut(4)).enumerate() {
                let [r, g, b, a] = src.0;
                // CreateIconIndirect/DrawIconEx apply the alpha themselves.
                dst.copy_from_slice(&[b, g, r, a]);
                if a == 0 {
                    let (x, y) = (i % width as usize, i / width as usize);
                    mask[y * stride + x / 8] |= 0x80 >> (x % 8);
                }
            }
            let mono = CreateBitmap(width as i32, height as i32, 1, 1, mask.as_ptr().cast());
            if mono.is_null() {
                let error = io::Error::last_os_error();
                DeleteObject(color);
                return Err(error);
            }
            let cursor = CreateIconIndirect(&ICONINFO {
                fIcon: 0,
                xHotspot: 0,
                yHotspot: 0,
                hbmMask: mono,
                hbmColor: color,
            });
            let result = if cursor.is_null() {
                Err(io::Error::last_os_error())
            } else {
                Ok(Self(cursor))
            };
            DeleteObject(mono);
            DeleteObject(color);
            result
        }
    }

    pub fn request(self: &Rc<Self>, ui: &Ui) -> bool {
        if !allows_native_cursor(ui) {
            return false;
        }
        FRAME_REQUEST.with_borrow_mut(|frame| {
            if let Some(request) = frame {
                *request = Some(self.clone());
                true
            } else {
                false
            }
        })
    }
}

fn allows_native_cursor(ui: &Ui) -> bool {
    !ui.io().mouse_draw_cursor
        && !ui
            .io()
            .config_flags
            .contains(ConfigFlags::NO_MOUSE_CURSOR_CHANGE)
}

impl Drop for NativeCursor {
    fn drop(&mut self) {
        unsafe {
            if GetCursor() == self.0 {
                SetCursor(LoadCursorW(ptr::null_mut(), IDC_ARROW));
            }
            DestroyCursor(self.0);
        }
    }
}

thread_local! {
    static FRAME_REQUEST: RefCell<Option<Option<Rc<NativeCursor>>>> = const { RefCell::new(None) };
    static ACTIVE: RefCell<Option<(HWND, Rc<NativeCursor>)>> = const { RefCell::new(None) };
}

pub(super) fn begin_frame() {
    FRAME_REQUEST.with_borrow_mut(|frame| *frame = Some(None));
}

pub(super) fn finish_frame(hwnd: HWND, ui: &Ui) {
    let request = FRAME_REQUEST.with_borrow_mut(Option::take).flatten();
    ACTIVE.with_borrow_mut(|active| {
        *active = request
            .filter(|_| allows_native_cursor(ui))
            .map(|cursor| (hwnd, cursor));
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::{
        Graphics::Gdi::{CreateCompatibleDC, DeleteDC, GdiFlush, SelectObject},
        UI::WindowsAndMessaging::{DI_NORMAL, DrawIconEx, GetIconInfo},
    };

    #[test]
    fn rgba_cursor_keeps_top_left_hotspot_rows_and_alpha() {
        let image = image::RgbaImage::from_fn(32, 32, |x, y| {
            image::Rgba(match (x, y) {
                (0, 0) => [240, 100, 20, 255],
                (0, 31) => [40, 100, 240, 128],
                _ => [255, 255, 255, 0],
            })
        });
        let cursor = NativeCursor::from_rgba(&image).unwrap();
        unsafe {
            let mut info = ICONINFO::default();
            assert_ne!(GetIconInfo(cursor.0, &mut info), 0);
            DeleteObject(info.hbmMask);
            DeleteObject(info.hbmColor);
            assert_eq!((info.fIcon, info.xHotspot, info.yHotspot), (0, 0, 0));

            let bitmap = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: 32,
                    biHeight: -32,
                    biPlanes: 1,
                    biBitCount: 32,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut data = ptr::null_mut();
            let target = CreateDIBSection(
                ptr::null_mut(),
                &bitmap,
                DIB_RGB_COLORS,
                &mut data,
                ptr::null_mut(),
                0,
            );
            assert!(!target.is_null());
            let dc = CreateCompatibleDC(ptr::null_mut());
            assert!(!dc.is_null());
            let previous = SelectObject(dc, target);
            data.cast::<u8>().write_bytes(0, 32 * 32 * 4);
            let drawn = DrawIconEx(dc, 0, 0, cursor.0, 32, 32, 0, ptr::null_mut(), DI_NORMAL);
            GdiFlush();
            let pixels = std::slice::from_raw_parts(data.cast::<[u8; 4]>(), 32 * 32);
            let samples = [pixels[0], pixels[1], pixels[31 * 32]];
            SelectObject(dc, previous);
            DeleteDC(dc);
            DeleteObject(target);
            assert_ne!(drawn, 0);
            assert_eq!(&samples[0][..3], &[20, 100, 240]);
            assert_eq!(&samples[1][..3], &[0, 0, 0]);
            assert_eq!(&samples[2][..3], &[120, 50, 20]);
        }
    }

    #[test]
    fn cursor_request_expires_without_a_field_frame() {
        let cursor = Rc::new(NativeCursor::from_rgba(&image::RgbaImage::new(32, 32)).unwrap());
        let mut imgui = imgui::Context::create();
        imgui.set_ini_filename(None);
        imgui.io_mut().display_size = [800., 600.];
        imgui.fonts().build_rgba32_texture();
        let ui = imgui.frame();
        let hwnd = ptr::null_mut();
        assert!(!cursor.request(ui));
        begin_frame();
        assert!(cursor.request(ui));
        finish_frame(hwnd, ui);
        assert!(ACTIVE.with_borrow(Option::is_some));
        begin_frame();
        finish_frame(hwnd, ui);
        assert!(ACTIVE.with_borrow(Option::is_none));
    }
}

pub(crate) fn apply(hwnd: HWND) -> bool {
    let cursor = ACTIVE.with_borrow(|active| {
        active
            .as_ref()
            .filter(|(owner, _)| *owner == hwnd)
            .map(|(_, cursor)| cursor.0)
    });
    if let Some(cursor) = cursor {
        unsafe { SetCursor(cursor) };
    }
    cursor.is_some()
}

pub(crate) fn clear(hwnd: HWND) {
    ACTIVE.with_borrow_mut(|active| {
        if active.as_ref().is_some_and(|(owner, _)| *owner == hwnd) {
            *active = None;
        }
    });
}
