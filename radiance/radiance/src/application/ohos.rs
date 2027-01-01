//! HarmonyOS platform host for radiance.
//!
//! The ArkTS/NAPI layer owns the XComponent surface and pushes an
//! `OHNativeWindow*` via `radiance_ohos_set_window`. The engine thread
//! picks up that window in `run_event_loop`, fires the one-shot window-ready
//! callback (which bootstraps the Vulkan rendering engine), and then drives
//! the standard radiance `on_updating` / `update` ticks at 30 fps.

use crate::rendering::Window;
use std::cell::{Cell, RefCell};
use std::ffi::{CString, c_char, c_void};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

pub type WindowReadyCallback = Box<dyn FnOnce(&Rc<Window>)>;

/// Normalized touch event pushed by the NAPI/C++ input bridge.
/// `phase`: 0 = Down, 1 = Move, 2 = Up, 3 = Cancel.
/// `x`/`y` are normalized to `[0.0, 1.0]` relative to the XComponent extent.
#[derive(Clone, Copy, Debug)]
pub struct OhosTouchEvent {
    pub phase: i32,
    pub x: f32,
    pub y: f32,
    pub id: u64,
}

pub type TouchCallback = Box<dyn FnMut(&[OhosTouchEvent])>;

/// Physical mouse event pushed by the NAPI/C++ input bridge.
/// `kind`: 0 = move, 1 = left down, 2 = left up, 3 = right down,
/// 4 = right up, 5 = middle down, 6 = middle up, 7 = wheel.
/// `x`/`y` are normalized to `[0.0, 1.0]` until dispatched by the event loop,
/// where they are scaled to the logical window extent like touch events.
/// `value` is the wheel delta (`kind == 7`), positive = wheel up.
#[derive(Clone, Copy, Debug)]
pub struct OhosMouseEvent {
    pub kind: i32,
    pub x: f32,
    pub y: f32,
    pub value: f32,
}

pub const OHOS_MOUSE_MOVE: i32 = 0;
pub const OHOS_MOUSE_LEFT_DOWN: i32 = 1;
pub const OHOS_MOUSE_LEFT_UP: i32 = 2;
pub const OHOS_MOUSE_RIGHT_DOWN: i32 = 3;
pub const OHOS_MOUSE_RIGHT_UP: i32 = 4;
pub const OHOS_MOUSE_MIDDLE_DOWN: i32 = 5;
pub const OHOS_MOUSE_MIDDLE_UP: i32 = 6;
pub const OHOS_MOUSE_WHEEL: i32 = 7;

pub type MouseCallback = Box<dyn FnMut(&[OhosMouseEvent])>;
/// Notified with the new physical extent when the XComponent surface is resized
/// (fullscreen/window toggle, PC window drag or screen rotation).
pub type ResizeCallback = Box<dyn FnMut(u32, u32)>;

static PENDING_WINDOW: Mutex<Option<Window>> = Mutex::new(None);
static PENDING_TOUCHES: Mutex<Vec<OhosTouchEvent>> = Mutex::new(Vec::new());
static PENDING_MOUSES: Mutex<Vec<OhosMouseEvent>> = Mutex::new(Vec::new());
static PENDING_RESIZE: Mutex<Option<(u32, u32)>> = Mutex::new(None);
static EXIT_REQUESTED: AtomicBool = AtomicBool::new(false);

#[link(name = "hilog_ndk.z")]
unsafe extern "C" {
    fn OH_LOG_Print(
        log_type: i32,
        level: i32,
        domain: u32,
        tag: *const c_char,
        fmt: *const c_char,
        ...
    ) -> i32;
}

struct OhosLogger;

impl log::Log for OhosLogger {
    fn enabled(&self, _: &log::Metadata) -> bool {
        true
    }

    fn log(&self, record: &log::Record) {
        let Ok(tag) = CString::new("PAL3/Engine") else {
            return;
        };
        let Ok(fmt) = CString::new("%{public}s") else {
            return;
        };
        let Ok(msg) = CString::new(format!("[{}] {}", record.level(), record.args())) else {
            return;
        };
        let level = match record.level() {
            log::Level::Error => 6,
            log::Level::Warn => 5,
            log::Level::Info => 4,
            log::Level::Debug | log::Level::Trace => 3,
        };
        unsafe {
            OH_LOG_Print(0, level, 0x0000, tag.as_ptr(), fmt.as_ptr(), msg.as_ptr());
        }
    }

    fn flush(&self) {}
}

static OHOS_LOGGER: OhosLogger = OhosLogger;

/// Route `log` crate output (including Rust panic backtraces) into OHOS hilog.
pub fn init_logger() {
    let _ = log::set_logger(&OHOS_LOGGER);
    log::set_max_level(log::LevelFilter::Trace);
    install_crash_handler();
}

/// Log a fatal signal with the failing PC/LR and the module-relative offset so
/// the crash can be symbolized offline with `llvm-addr2line` against
/// `libyaobow_lib.so`. The default action is restored and the signal re-raised
/// afterwards, so the system still records its own crash dump.
#[cfg(all(target_env = "ohos", target_arch = "aarch64"))]
pub fn install_crash_handler() {
    use std::sync::atomic::AtomicBool;
    static INSTALLED: AtomicBool = AtomicBool::new(false);
    if INSTALLED.swap(true, Ordering::SeqCst) {
        return;
    }
    unsafe {
        let mut action: libc::sigaction = std::mem::zeroed();
        action.sa_sigaction = ohos_crash_handler as usize;
        action.sa_flags = libc::SA_SIGINFO;
        libc::sigemptyset(&mut action.sa_mask);
        libc::sigaction(libc::SIGSEGV, &action, std::ptr::null_mut());
        libc::sigaction(libc::SIGBUS, &action, std::ptr::null_mut());
        libc::sigaction(libc::SIGABRT, &action, std::ptr::null_mut());
        libc::sigaction(libc::SIGILL, &action, std::ptr::null_mut());
    }
}

#[cfg(not(all(target_env = "ohos", target_arch = "aarch64")))]
pub fn install_crash_handler() {}

#[cfg(all(target_env = "ohos", target_arch = "aarch64"))]
mod ohos_crash {
    use super::*;
    use core::fmt::Write;
    use std::ffi::CStr;

    #[repr(C)]
    struct DlInfo {
        dli_fname: *const c_char,
        dli_fbase: *mut c_void,
        dli_sname: *const c_char,
        dli_saddr: *mut c_void,
    }

    unsafe extern "C" {
        fn dladdr(addr: *const c_void, info: *mut DlInfo) -> i32;
    }

    struct StackBuf {
        buf: [u8; 1280],
        len: usize,
    }

    impl Write for StackBuf {
        fn write_str(&mut self, s: &str) -> core::fmt::Result {
            let bytes = s.as_bytes();
            let space = self.buf.len().saturating_sub(1).saturating_sub(self.len);
            let n = bytes.len().min(space);
            self.buf[self.len..self.len + n].copy_from_slice(&bytes[..n]);
            self.len += n;
            Ok(())
        }
    }

    /// `(offset-in-module, module base, module basename, symbol name)`
    /// for the module containing `addr`. Empty strings / 0 when unknown.
    fn module_offset(addr: u64) -> (u64, u64, &'static str, &'static str) {
        if addr == 0 {
            return (0, 0, "?", "?");
        }
        unsafe {
            let mut info: DlInfo = std::mem::zeroed();
            if dladdr(addr as *const c_void, &mut info) != 0 && !info.dli_fbase.is_null() {
                let full = if info.dli_fname.is_null() {
                    "?"
                } else {
                    CStr::from_ptr(info.dli_fname).to_str().unwrap_or("?")
                };
                let base = full.rsplit('/').next().unwrap_or(full);
                let sym = if info.dli_sname.is_null() {
                    ""
                } else {
                    CStr::from_ptr(info.dli_sname).to_str().unwrap_or("")
                };
                (
                    addr.wrapping_sub(info.dli_fbase as u64),
                    info.dli_fbase as u64,
                    base,
                    sym,
                )
            } else {
                (addr, 0, "?", "?")
            }
        }
    }

    fn crash_log(msg: &str) {
        if let Ok(tag) = CString::new("PAL3/Crash") {
            let fmt = b"%{public}s\0";
            let mut buf: Vec<u8> = Vec::with_capacity(msg.len() + 1);
            buf.extend_from_slice(msg.as_bytes());
            buf.push(0);
            unsafe {
                OH_LOG_Print(
                    0,
                    6,
                    0x0000,
                    tag.as_ptr(),
                    fmt.as_ptr() as *const c_char,
                    buf.as_ptr() as *const c_char,
                );
            }
        }
    }

    /// Dump code words around `pc` and stack words at `sp` directly (the
    /// sandbox blocks `/proc/self/mem`, but the code/stack mappings are
    /// readable from inside the process).
    unsafe fn log_crash_memory(pc: u64, sp: u64) {
        use core::fmt::Write as _;
        let start = (pc as usize).saturating_sub(0x80) & !3usize;
        for k in 0..6 {
            let base = start + k * 64;
            let mut s = String::with_capacity(160);
            let _ = write!(s, "CODE {:+#x}:", (base as u64).wrapping_sub(pc));
            for j in 0..16 {
                let p = (base + j * 4) as *const u32;
                let w = core::ptr::read_unaligned(p);
                let _ = write!(s, " {:08x}", w);
            }
            crash_log(&s);
        }
        for k in 0..4 {
            let base = sp as usize + k * 64;
            let mut s = String::with_capacity(200);
            let _ = write!(s, "STK +0x{:x}:", k * 64);
            for j in 0..8 {
                let p = (base + j * 8) as *const u64;
                let w = core::ptr::read_unaligned(p);
                let _ = write!(s, " {:016x}", w);
            }
            crash_log(&s);
        }
    }

    fn log_module_maps() {
        if let Ok(text) = std::fs::read_to_string("/proc/self/maps") {
            for line in text.lines() {
                if line.contains("bisheng")
                    || line.contains("gpucompiler")
                    || line.contains("libvulkan")
                    || line.contains("tahoe")
                {
                    crash_log(&format!("MAP {}", line));
                }
            }
        }
    }

    fn write_all(fd: i32, mut data: &[u8]) {
        while !data.is_empty() {
            let n = unsafe { libc::write(fd, data.as_ptr() as *const c_void, data.len()) };
            if n <= 0 {
                break;
            }
            data = &data[n as usize..];
        }
    }

    /// Write crash artifacts into the app's sandbox files dir so they can be
    /// pulled off-device with `hdc file recv`:
    ///   crash_diag.txt   - /proc/self/maps snapshot
    ///   crash_code.bin   - 16 KiB of code around the faulting PC
    ///   crash_stack.bin  - 2 KiB of stack at SP
    unsafe fn dump_crash_artifacts(mc: &libc::mcontext_t, base_dir: &str) {
        let diag_path = format!("{base_dir}/crash_diag.txt");
        let Ok(c_diag) = CString::new(diag_path) else {
            return;
        };
        let fd = libc::open(
            c_diag.as_ptr(),
            libc::O_WRONLY | libc::O_CREAT | libc::O_TRUNC,
            0o600,
        );
        if fd >= 0 {
            write_all(fd, b"CRASH DIAG\n");
            let Ok(c_maps) = CString::new("/proc/self/maps") else {
                return;
            };
            let maps_fd = libc::open(c_maps.as_ptr(), libc::O_RDONLY);
            if maps_fd >= 0 {
                let mut buf = [0u8; 4096];
                loop {
                    let n = libc::read(maps_fd, buf.as_mut_ptr() as *mut c_void, buf.len());
                    if n <= 0 {
                        break;
                    }
                    write_all(fd, &buf[..n as usize]);
                }
                libc::close(maps_fd);
            }
            libc::close(fd);
        }

        let pc = mc.pc as u64;
        let sp = mc.sp as u64;
        let code_start = (pc & !0xfff).saturating_sub(0x2000);
        let Ok(c_mem) = CString::new("/proc/self/mem") else {
            return;
        };
        let mem_fd = libc::open(c_mem.as_ptr(), libc::O_RDONLY);
        if mem_fd < 0 {
            return;
        }
        // Code window around PC.
        if let Ok(c_code) = CString::new(format!("{base_dir}/crash_code.bin")) {
            let out = libc::open(
                c_code.as_ptr(),
                libc::O_WRONLY | libc::O_CREAT | libc::O_TRUNC,
                0o600,
            );
            if out >= 0 {
                let mut off = code_start;
                let end = code_start + 0x4000;
                let mut buf = [0u8; 4096];
                while off < end {
                    if libc::lseek(mem_fd, off as i64, libc::SEEK_SET) < 0 {
                        break;
                    }
                    let n = libc::read(mem_fd, buf.as_mut_ptr() as *mut c_void, buf.len());
                    if n <= 0 {
                        break;
                    }
                    write_all(out, &buf[..n as usize]);
                    off += n as u64;
                }
                libc::close(out);
            }
        }
        // Stack snapshot.
        if libc::lseek(mem_fd, sp as i64, libc::SEEK_SET) >= 0
            && let Ok(c_stack) = CString::new(format!("{base_dir}/crash_stack.bin"))
        {
            let out = libc::open(
                c_stack.as_ptr(),
                libc::O_WRONLY | libc::O_CREAT | libc::O_TRUNC,
                0o600,
            );
            if out >= 0 {
                let mut buf = [0u8; 2048];
                let n = libc::read(mem_fd, buf.as_mut_ptr() as *mut c_void, buf.len());
                if n > 0 {
                    write_all(out, &buf[..n as usize]);
                }
                libc::close(out);
            }
        }
        libc::close(mem_fd);
    }

    /// Writable directory for crash dumps. Inside the HarmonyOS sandbox the only
    /// writable location is the app files dir, passed by the host via
    /// `PAL3_DATA_DIR` or as the parent of `PAL3_ASSET_PATH`.
    fn crash_dump_dir() -> PathBuf {
        if let Some(dir) = std::env::var_os("PAL3_DATA_DIR") {
            if !dir.is_empty() {
                return PathBuf::from(dir);
            }
        }
        if let Some(asset) = std::env::var_os("PAL3_ASSET_PATH") {
            if let Some(parent) = PathBuf::from(asset).parent() {
                if !parent.as_os_str().is_empty() {
                    return parent.to_path_buf();
                }
            }
        }
        PathBuf::from("/data/storage/el2/base/haps/entry/files")
    }

    pub(super) extern "C" fn ohos_crash_handler(
        sig: i32,
        _info: *mut libc::siginfo_t,
        ctx: *mut c_void,
    ) {
        if ctx.is_null() {
            return;
        }
        let mc = unsafe { &(*(ctx as *const libc::ucontext_t)).uc_mcontext };
        unsafe {
            let crash_dir = crash_dump_dir();
            dump_crash_artifacts(mc, &crash_dir.to_string_lossy());
            log_module_maps();
            log_crash_memory(mc.pc as u64, mc.sp as u64);
        }
        let pc = mc.pc as u64;
        let lr = mc.regs[30] as u64;
        let sp = mc.sp as u64;
        let fault = mc.fault_address as u64;
        let fp = mc.regs[29] as u64;
        let (pc_off, base, pc_mod, pc_sym) = module_offset(pc);
        let (lr_off, _, lr_mod, lr_sym) = module_offset(lr);
        let mut msg = StackBuf {
            buf: [0u8; 1280],
            len: 0,
        };
        let _ = write!(
            msg,
            "CRASH sig={} pc=0x{:x} pc_off=0x{:x} pc_mod={} pc_sym={} lr=0x{:x} lr_off=0x{:x} lr_mod={} lr_sym={} sp=0x{:x} fp=0x{:x} fault=0x{:x} base=0x{:x} x0=0x{:x} x1=0x{:x} x8=0x{:x}",
            sig,
            pc,
            pc_off,
            pc_mod,
            pc_sym,
            lr,
            lr_off,
            lr_mod,
            lr_sym,
            sp,
            fp,
            fault,
            base,
            mc.regs[0] as u64,
            mc.regs[1] as u64,
            mc.regs[8] as u64
        );
        // Best-effort frame-pointer walk (only when the crash chain keeps a
        // valid fp): prints return addresses of the upper frames so at least
        // the caller side lands in the log even if pc is inside a system lib.
        unsafe {
            let mut frame = fp;
            for depth in 0..6 {
                if frame == 0
                    || frame < sp
                    || frame.saturating_sub(sp) > 0x200000
                    || (frame & 7) != 0
                {
                    break;
                }
                let next = *(frame as *const u64);
                let ret = *((frame + 8) as *const u64);
                if ret == 0 {
                    break;
                }
                let (off, _, m, s) = module_offset(ret);
                let _ = write!(
                    msg,
                    " f{}={}+0x{:x}({}{})",
                    depth,
                    m,
                    off,
                    if s.is_empty() { "" } else { s },
                    if s.is_empty() { "" } else { " " }
                );
                if next <= frame {
                    break;
                }
                frame = next;
            }
        }
        msg.buf[msg.len] = 0;
        unsafe {
            let Ok(tag) = CString::new("PAL3/Crash") else {
                return;
            };
            let fmt = b"%{public}s\0";
            OH_LOG_Print(
                0,
                6,
                0x0000,
                tag.as_ptr(),
                fmt.as_ptr() as *const c_char,
                msg.buf.as_ptr() as *const c_char,
            );
            // Second line: full GPR dump (x0..x30) to see the operands of the
            // faulting instruction when the crash is inside a vendor library.
            let mut regs_msg = StackBuf {
                buf: [0u8; 1280],
                len: 0,
            };
            let _ = write!(regs_msg, "REGS");
            for i in 0..31 {
                let _ = write!(regs_msg, " x{}=0x{:x}", i, mc.regs[i] as u64);
            }
            regs_msg.buf[regs_msg.len] = 0;
            OH_LOG_Print(
                0,
                6,
                0x0000,
                tag.as_ptr(),
                fmt.as_ptr() as *const c_char,
                regs_msg.buf.as_ptr() as *const c_char,
            );
            libc::signal(sig, libc::SIG_DFL);
            libc::raise(sig);
        }
    }
}

#[cfg(all(target_env = "ohos", target_arch = "aarch64"))]
use ohos_crash::ohos_crash_handler;

/// Called by the NAPI host when `XComponentController.onSurfaceCreated` fires.
/// `window` is an `OHNativeWindow*` valid until `radiance_ohos_request_exit`.
#[unsafe(no_mangle)]
pub extern "C" fn radiance_ohos_set_window(window: *mut c_void, width: u32, height: u32) {
    init_logger();
    if window.is_null() {
        return;
    }
    if let Ok(mut slot) = PENDING_WINDOW.lock() {
        *slot = Some(Window {
            native_window: window,
            width,
            height,
        });
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn radiance_ohos_request_exit() {
    EXIT_REQUESTED.store(true, Ordering::Relaxed);
}

/// Called by EngineBridge on the NAPI thread for each ArkTS `onTouch` event.
/// Coordinates are normalized to `[0.0, 1.0]` by the C++ host.
#[unsafe(no_mangle)]
pub extern "C" fn radiance_ohos_touch(phase: i32, x: f32, y: f32, id: u64) {
    if !x.is_finite() || !y.is_finite() {
        return;
    }
    if let Ok(mut queue) = PENDING_TOUCHES.lock() {
        // Cap backlog so a stalled engine thread never accumulates unbounded events.
        if queue.len() < 256 {
            queue.push(OhosTouchEvent { phase, x, y, id });
        }
    }
}

/// Called by the NAPI host when `XComponentController.onSurfaceChanged` fires
/// for the active surface: the window was resized (fullscreen/window toggle,
/// PC window resize, rotation). Queued for the engine thread, which updates the
/// logical extent, input scaling, ImGui display size and rebuilds the swapchain.
#[unsafe(no_mangle)]
pub extern "C" fn radiance_ohos_surface_resize(width: u32, height: u32) {
    if width == 0 || height == 0 {
        return;
    }
    if let Ok(mut slot) = PENDING_RESIZE.lock() {
        *slot = Some((width, height));
    }
}

/// Called by EngineBridge on the NAPI thread for each ArkTS `onMouse` event.
/// Coordinates are normalized to `[0.0, 1.0]` by the C++ host.
#[unsafe(no_mangle)]
pub extern "C" fn radiance_ohos_mouse(kind: i32, x: f32, y: f32, value: f32) {
    if !x.is_finite() || !y.is_finite() || !value.is_finite() {
        return;
    }
    if let Ok(mut queue) = PENDING_MOUSES.lock() {
        if queue.len() < 256 {
            queue.push(OhosMouseEvent { kind, x, y, value });
        }
    }
}

fn take_pending_window() -> Option<Window> {
    PENDING_WINDOW.lock().ok()?.take()
}

fn take_pending_touches() -> Vec<OhosTouchEvent> {
    PENDING_TOUCHES
        .lock()
        .ok()
        .map(|mut q| q.drain(..).collect())
        .unwrap_or_default()
}

fn take_pending_mouses() -> Vec<OhosMouseEvent> {
    PENDING_MOUSES
        .lock()
        .ok()
        .map(|mut q| q.drain(..).collect())
        .unwrap_or_default()
}

fn take_pending_resize() -> Option<(u32, u32)> {
    PENDING_RESIZE.lock().ok()?.take()
}

pub struct Platform {
    window: Rc<RefCell<Option<Rc<Window>>>>,
    window_ready: RefCell<Option<WindowReadyCallback>>,
    touch_callbacks: RefCell<Vec<TouchCallback>>,
    mouse_callbacks: RefCell<Vec<MouseCallback>>,
    resize_callbacks: RefCell<Vec<ResizeCallback>>,
    // Current physical surface extent (updated on XComponent surface changes).
    extent: Cell<(u32, u32)>,
    dpi_scale: Cell<f32>,
    quit_requested: Cell<bool>,
}

impl Platform {
    pub fn new() -> Self {
        EXIT_REQUESTED.store(false, Ordering::Relaxed);
        Self {
            window: Rc::new(RefCell::new(None)),
            window_ready: RefCell::new(None),
            touch_callbacks: RefCell::new(Vec::new()),
            mouse_callbacks: RefCell::new(Vec::new()),
            resize_callbacks: RefCell::new(Vec::new()),
            extent: Cell::new((0, 0)),
            dpi_scale: Cell::new(1.0),
            quit_requested: Cell::new(false),
        }
    }

    pub fn show_error_dialog(title: &str, msg: &str) {
        log::error!("OHOS error dialog: {title}: {msg}");
    }

    pub fn initialize(&self) {}

    pub fn set_window_ready_callback(&mut self, callback: WindowReadyCallback) {
        *self.window_ready.borrow_mut() = Some(callback);
    }

    pub fn add_touch_callback(&self, callback: TouchCallback) {
        self.touch_callbacks.borrow_mut().push(callback);
    }

    pub fn add_mouse_callback(&self, callback: MouseCallback) {
        self.mouse_callbacks.borrow_mut().push(callback);
    }

    pub fn add_resize_callback(&self, callback: ResizeCallback) {
        self.resize_callbacks.borrow_mut().push(callback);
    }

    /// Current physical surface extent (falls back to the initial window
    /// size before the first resize notification).
    pub fn window_size(&self) -> Option<(u32, u32)> {
        let extent = self.extent.get();
        if extent.0 > 0 && extent.1 > 0 {
            return Some(extent);
        }
        self.window.borrow().as_ref().map(|w| w.size())
    }

    pub fn get_window(&self) -> Rc<Window> {
        self.window
            .borrow()
            .as_ref()
            .expect("Platform::get_window() called before the OHOS window is set")
            .clone()
    }

    pub fn dpi_scale(&self) -> f32 {
        self.dpi_scale.get()
    }

    pub fn logical_inner_extent(&self) -> Option<(u32, u32)> {
        self.window_size()
    }

    pub fn set_title(&self, _title: &str) {}

    pub fn request_exit(&self) {
        self.quit_requested.set(true);
        EXIT_REQUESTED.store(true, Ordering::Relaxed);
    }

    /// Runs on the engine thread until the host requests exit.
    /// Kept as a thin wrapper for API symmetry with other platform backends.
    pub fn run_event_loop<F1: 'static + FnMut()>(&self, update_engine: F1) {
        // The OHOS loop must be driven from `run_ohos_event_loop(&Rc<RefCell<Platform>>, ...)`
        // so no `RefCell` borrow is held while the window-ready callback bootstraps
        // the rendering engine (which calls `platform.borrow_mut()`).
        let _ = update_engine;
    }
}

/// Drives the OHOS event loop with short, non-overlapping `RefCell` borrows.
pub fn run_ohos_event_loop<F1: 'static + FnMut()>(
    platform: &Rc<RefCell<Platform>>,
    mut update_engine: F1,
) {
    let frame_interval = Duration::from_millis(33); // 30 fps cap on mobile GPU
    while !EXIT_REQUESTED.load(Ordering::Relaxed) {
        let mut ready_callback = None;
        let has_window = {
            let p = platform.borrow_mut();
            if p.window.borrow().is_none() {
                if let Some(native) = take_pending_window() {
                    p.extent.set(native.size());
                    let rc = Rc::new(native);
                    *p.window.borrow_mut() = Some(rc.clone());
                    ready_callback = p.window_ready.borrow_mut().take().map(|cb| (cb, rc));
                }
            }
            p.window.borrow().is_some()
        };
        // All platform RefCell borrows are released before bootstrapping the
        // engine, which itself mutably borrows `platform`.
        if let Some((callback, rc)) = ready_callback {
            callback(&rc);
        }
        // Surface resized (fullscreen/window toggle, PC window resize, rotation):
        // update the stored extent first so touch/mouse scaling uses the new
        // size, then notify rendering + ImGui listeners.
        if let Some((w, h)) = take_pending_resize() {
            let (prev, mut callbacks) = {
                let p = platform.borrow();
                let prev = p.extent.replace((w, h));
                let callbacks = std::mem::take(&mut *p.resize_callbacks.borrow_mut());
                (prev, callbacks)
            };
            if prev != (w, h) {
                log::info!("OHOS surface resized {}x{}", w, h);
                for cb in &mut callbacks {
                    cb(w, h);
                }
            }
            let p = platform.borrow();
            p.resize_callbacks.borrow_mut().extend(callbacks);
        }
        // Dispatch queued touch events to ImGui and CoreInputEngine with
        // short, non-overlapping borrows (listeners may borrow `platform`).
        let raw_touches = take_pending_touches();
        if !raw_touches.is_empty() && has_window {
            let extent = {
                let p = platform.borrow();
                p.window_size()
            };
            if let Some((w, h)) = extent {
                let pixel_touches: Vec<OhosTouchEvent> = raw_touches
                    .iter()
                    .map(|t| OhosTouchEvent {
                        phase: t.phase,
                        x: t.x * w as f32,
                        y: t.y * h as f32,
                        id: t.id,
                    })
                    .collect();
                let mut callbacks = {
                    let p = platform.borrow();
                    std::mem::take(&mut *p.touch_callbacks.borrow_mut())
                };
                for cb in &mut callbacks {
                    cb(&pixel_touches);
                }
                let p = platform.borrow();
                p.touch_callbacks.borrow_mut().extend(callbacks);
            }
        }
        // Dispatch queued physical mouse events to ImGui and CoreInputEngine.
        let raw_mouses = take_pending_mouses();
        if !raw_mouses.is_empty() && has_window {
            let extent = {
                let p = platform.borrow();
                p.window_size()
            };
            if let Some((w, h)) = extent {
                let pixel_mouses: Vec<OhosMouseEvent> = raw_mouses
                    .iter()
                    .map(|m| OhosMouseEvent {
                        kind: m.kind,
                        x: m.x * w as f32,
                        y: m.y * h as f32,
                        value: m.value,
                    })
                    .collect();
                let mut callbacks = {
                    let p = platform.borrow();
                    std::mem::take(&mut *p.mouse_callbacks.borrow_mut())
                };
                for cb in &mut callbacks {
                    cb(&pixel_mouses);
                }
                let p = platform.borrow();
                p.mouse_callbacks.borrow_mut().extend(callbacks);
            }
        }
        if has_window {
            update_engine();
        }
        std::thread::sleep(frame_interval);
    }
}
