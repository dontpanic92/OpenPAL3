use core::ffi::{c_char, c_int, c_void};
use std::alloc::{Layout, alloc, dealloc};

const C_ALLOC_ALIGN: usize = 16;
const C_ALLOC_HEADER: usize = C_ALLOC_ALIGN;

#[unsafe(export_name = "malloc")]
unsafe extern "C" fn malloc(size: usize) -> *mut c_void {
    allocate(size, false)
}

#[unsafe(export_name = "calloc")]
unsafe extern "C" fn calloc(count: usize, size: usize) -> *mut c_void {
    match count.checked_mul(size) {
        Some(size) => unsafe { allocate(size, true) },
        None => core::ptr::null_mut(),
    }
}

#[unsafe(export_name = "realloc")]
unsafe extern "C" fn realloc(ptr: *mut c_void, size: usize) -> *mut c_void {
    if ptr.is_null() {
        return unsafe { malloc(size) };
    }
    if size == 0 {
        unsafe { free(ptr) };
        return core::ptr::null_mut();
    }

    let old_size = unsafe { allocation_size(ptr) };
    let replacement = unsafe { malloc(size) };
    if replacement.is_null() {
        return replacement;
    }
    unsafe {
        core::ptr::copy_nonoverlapping(
            ptr.cast::<u8>(),
            replacement.cast::<u8>(),
            old_size.min(size),
        );
        free(ptr);
    }
    replacement
}

#[unsafe(export_name = "free")]
unsafe extern "C" fn free(ptr: *mut c_void) {
    if ptr.is_null() {
        return;
    }
    unsafe {
        let base = ptr.cast::<u8>().sub(C_ALLOC_HEADER);
        let size = allocation_size(ptr);
        let layout = Layout::from_size_align_unchecked(
            size.saturating_add(C_ALLOC_HEADER),
            C_ALLOC_ALIGN,
        );
        dealloc(base, layout);
    }
}

unsafe fn allocate(size: usize, zero: bool) -> *mut c_void {
    let total = match size.checked_add(C_ALLOC_HEADER) {
        Some(total) => total,
        None => return core::ptr::null_mut(),
    };
    let layout = match Layout::from_size_align(total, C_ALLOC_ALIGN) {
        Ok(layout) => layout,
        Err(_) => return core::ptr::null_mut(),
    };
    let base = unsafe { alloc(layout) };
    if base.is_null() {
        return base.cast();
    }
    unsafe {
        base.cast::<usize>().write(size);
        if zero {
            core::ptr::write_bytes(base.add(C_ALLOC_HEADER), 0, size);
        }
    }
    unsafe { base.add(C_ALLOC_HEADER).cast() }
}

unsafe fn allocation_size(ptr: *mut c_void) -> usize {
    unsafe { ptr.cast::<u8>().sub(C_ALLOC_HEADER).cast::<usize>().read() }
}

#[unsafe(export_name = "memcpy")]
unsafe extern "C" fn memcpy(dest: *mut c_void, source: *const c_void, count: usize) -> *mut c_void {
    for offset in 0..count {
        unsafe {
            let source = core::ptr::read_volatile(source.cast::<u8>().add(offset));
            core::ptr::write_volatile(dest.cast::<u8>().add(offset), source);
        }
    }
    dest
}

#[unsafe(export_name = "memmove")]
unsafe extern "C" fn memmove(dest: *mut c_void, source: *const c_void, count: usize) -> *mut c_void {
    let dest_bytes = dest.cast::<u8>();
    let source_bytes = source.cast::<u8>();
    if (dest_bytes as usize) < (source_bytes as usize) {
        for offset in 0..count {
            unsafe {
                let byte = core::ptr::read_volatile(source_bytes.add(offset));
                core::ptr::write_volatile(dest_bytes.add(offset), byte);
            }
        }
    } else {
        for offset in (0..count).rev() {
            unsafe {
                let byte = core::ptr::read_volatile(source_bytes.add(offset));
                core::ptr::write_volatile(dest_bytes.add(offset), byte);
            }
        }
    }
    dest
}

#[unsafe(export_name = "memset")]
unsafe extern "C" fn memset(dest: *mut c_void, value: c_int, count: usize) -> *mut c_void {
    for offset in 0..count {
        unsafe {
            core::ptr::write_volatile(dest.cast::<u8>().add(offset), value as u8);
        }
    }
    dest
}

#[unsafe(export_name = "memcmp")]
unsafe extern "C" fn memcmp(
    left: *const c_void,
    right: *const c_void,
    count: usize,
) -> c_int {
    let left = unsafe { core::slice::from_raw_parts(left.cast::<u8>(), count) };
    let right = unsafe { core::slice::from_raw_parts(right.cast::<u8>(), count) };
    for (left, right) in left.iter().zip(right) {
        if left != right {
            return if left < right { -1 } else { 1 };
        }
    }
    0
}

#[unsafe(export_name = "strlen")]
unsafe extern "C" fn strlen(value: *const c_char) -> usize {
    let mut length = 0;
    unsafe {
        while *value.add(length) != 0 {
            length += 1;
        }
    }
    length
}

#[unsafe(export_name = "strcmp")]
unsafe extern "C" fn strcmp(left: *const c_char, right: *const c_char) -> c_int {
    let mut offset = 0;
    loop {
        let left = unsafe { *left.add(offset) as u8 };
        let right = unsafe { *right.add(offset) as u8 };
        if left != right {
            return if left < right { -1 } else { 1 };
        }
        if left == 0 {
            return 0;
        }
        offset += 1;
    }
}

#[unsafe(export_name = "strncmp")]
unsafe extern "C" fn strncmp(
    left: *const c_char,
    right: *const c_char,
    count: usize,
) -> c_int {
    for offset in 0..count {
        let left = unsafe { *left.add(offset) as u8 };
        let right = unsafe { *right.add(offset) as u8 };
        if left != right {
            return if left < right { -1 } else { 1 };
        }
        if left == 0 {
            return 0;
        }
    }
    0
}

#[unsafe(export_name = "strncpy")]
unsafe extern "C" fn strncpy(
    dest: *mut c_char,
    source: *const c_char,
    count: usize,
) -> *mut c_char {
    unsafe {
        let mut copied = 0;
        while copied < count && *source.add(copied) != 0 {
            *dest.add(copied) = *source.add(copied);
            copied += 1;
        }
        while copied < count {
            *dest.add(copied) = 0;
            copied += 1;
        }
    }
    dest
}

#[unsafe(export_name = "strstr")]
unsafe extern "C" fn strstr(
    haystack: *const c_char,
    needle: *const c_char,
) -> *const c_char {
    unsafe {
        if *needle == 0 {
            return haystack;
        }
        let mut current = haystack;
        while *current != 0 {
            let mut left = current;
            let mut right = needle;
            while *right != 0 && *left == *right {
                left = left.add(1);
                right = right.add(1);
            }
            if *right == 0 {
                return current;
            }
            current = current.add(1);
        }
    }
    core::ptr::null()
}

#[unsafe(export_name = "memchr")]
unsafe extern "C" fn memchr(
    memory: *const c_void,
    value: c_int,
    count: usize,
) -> *const c_void {
    unsafe {
        for offset in 0..count {
            if *memory.cast::<u8>().add(offset) == value as u8 {
                return memory.cast::<u8>().add(offset).cast();
            }
        }
    }
    core::ptr::null()
}

#[unsafe(export_name = "qsort")]
unsafe extern "C" fn qsort(
    base: *mut c_void,
    count: usize,
    size: usize,
    compare: unsafe extern "C" fn(*const c_void, *const c_void) -> c_int,
) {
    if size == 0 || count < 2 {
        return;
    }
    unsafe {
        let values = core::slice::from_raw_parts_mut(base.cast::<u8>(), count * size);
        let mut scratch = vec![0u8; size];
        for cursor in 1..count {
            let mut position = cursor;
            while position > 0 {
                let previous = (position - 1) * size;
                let current = position * size;
                if compare(
                    values[previous..].as_ptr().cast(),
                    values[current..].as_ptr().cast(),
                ) <= 0
                {
                    break;
                }
                scratch.copy_from_slice(&values[current..current + size]);
                core::ptr::copy_nonoverlapping(
                    values.as_ptr().add(previous),
                    values.as_mut_ptr().add(current),
                    size,
                );
                scratch
                    .as_mut_ptr()
                    .copy_to_nonoverlapping(values.as_mut_ptr().add(previous), size);
                position -= 1;
            }
        }
    }
}

#[unsafe(export_name = "fabsf")]
extern "C" fn fabsf(value: f32) -> f32 {
    value.abs()
}

#[unsafe(export_name = "printf")]
unsafe extern "C" fn printf(_format: *const c_char, _arguments: ...) -> c_int {
    0
}

#[unsafe(export_name = "sscanf")]
unsafe extern "C" fn sscanf(
    _buffer: *const c_char,
    _format: *const c_char,
    _arguments: ...
) -> c_int {
    0
}

#[unsafe(export_name = "atof")]
unsafe extern "C" fn atof(value: *const c_char) -> f64 {
    let bytes = unsafe { core::slice::from_raw_parts(value.cast(), strlen(value)) };
    core::str::from_utf8(bytes)
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(0.0)
}

#[unsafe(export_name = "vsnprintf")]
unsafe extern "C" fn vsnprintf(
    buffer: *mut c_char,
    capacity: usize,
    format: *const c_char,
    _arguments: *mut c_void,
) -> c_int {
    if capacity == 0 || buffer.is_null() || format.is_null() {
        return 0;
    }
    unsafe {
        let length = strlen(format).min(capacity - 1);
        core::ptr::copy_nonoverlapping(format, buffer, length);
        *buffer.add(length) = 0;
        length as c_int
    }
}

#[unsafe(export_name = "fopen")]
unsafe extern "C" fn fopen(_path: *const c_char, _mode: *const c_char) -> *mut c_void {
    core::ptr::null_mut()
}

#[unsafe(export_name = "fclose")]
unsafe extern "C" fn fclose(_file: *mut c_void) -> c_int {
    0
}

#[unsafe(export_name = "fwrite")]
unsafe extern "C" fn fwrite(
    _buffer: *const c_void,
    _size: usize,
    _count: usize,
    _file: *mut c_void,
) -> usize {
    0
}

#[unsafe(export_name = "fread")]
unsafe extern "C" fn fread(
    _buffer: *mut c_void,
    _size: usize,
    _count: usize,
    _file: *mut c_void,
) -> usize {
    0
}

#[unsafe(export_name = "fseek")]
unsafe extern "C" fn fseek(_file: *mut c_void, _offset: i32, _origin: c_int) -> c_int {
    -1
}

#[unsafe(export_name = "ftell")]
unsafe extern "C" fn ftell(_file: *mut c_void) -> i32 {
    -1
}

#[unsafe(export_name = "fflush")]
unsafe extern "C" fn fflush(_file: *mut c_void) -> c_int {
    0
}

#[unsafe(export_name = "__clear_cache")]
extern "C" fn clear_cache(_start: *mut c_void, _end: *mut c_void) {
    std::os::ps2::flush_instruction_cache();
}

#[unsafe(export_name = "stdout")]
pub static mut STDOUT: usize = 1;
