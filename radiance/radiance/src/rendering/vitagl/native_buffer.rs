use vitagl_sys::*;

use crate::rendering::RenderTargetError;

use super::render_target::{check_gl, integer, require_name};

pub(super) struct NativeBuffer(pub(super) u32);

impl NativeBuffer {
    pub(super) fn new() -> Result<Self, RenderTargetError> {
        let mut buffer = Self(0);
        unsafe { glGenBuffers(1, &mut buffer.0) };
        require_name(buffer.0, "allocate VitaGL pass buffer")?;
        Ok(buffer)
    }

    pub(super) fn upload<T>(
        &self,
        target: u32,
        data: &[T],
        usage: u32,
    ) -> Result<(), RenderTargetError> {
        let bytes = i32::try_from(size_of_val(data))
            .map_err(|error| RenderTargetError::backend("size VitaGL pass buffer", error))?;
        let previous = integer(if target == GL_ARRAY_BUFFER {
            GL_ARRAY_BUFFER_BINDING
        } else {
            GL_ELEMENT_ARRAY_BUFFER_BINDING
        });
        unsafe {
            glBindBuffer(target, self.0);
            glBufferData(target, bytes, data.as_ptr().cast(), usage);
            glBindBuffer(target, previous);
        }
        check_gl("upload VitaGL pass buffer")
    }
}

impl Drop for NativeBuffer {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe { glDeleteBuffers(1, &self.0) };
        }
    }
}

pub(super) struct NativeVertexArray(pub(super) u32);

impl NativeVertexArray {
    pub(super) fn new() -> Result<Self, RenderTargetError> {
        let mut array = Self(0);
        unsafe { glGenVertexArrays(1, &mut array.0) };
        require_name(array.0, "allocate VitaGL pass vertex array")?;
        Ok(array)
    }
}

impl Drop for NativeVertexArray {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe { glDeleteVertexArrays(1, &self.0) };
        }
    }
}
