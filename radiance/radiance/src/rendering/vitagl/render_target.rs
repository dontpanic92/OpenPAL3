use std::{ffi::CStr, ptr, rc::Rc};

use vitagl_sys::*;

use crate::{
    math::Mat44,
    rendering::{RenderTarget, RenderTargetError, VertexComponents},
};

use super::{
    preview_viewport::PreviewViewport,
    render_object::VitaGlResourceOwner,
    shader::{MATERIAL_TEXTURE_UNITS, VitaGLShader, cg_source, has_uniform},
};

const STATE_FLAGS: [u32; 5] = [
    GL_BLEND,
    GL_CULL_FACE,
    GL_DEPTH_TEST,
    GL_SCISSOR_TEST,
    GL_STENCIL_TEST,
];
const RESOLVE_VERT: &CStr = cg_source(concat!(include_str!("shaders/preview_resolve.vert"), "\0"));
const RESOLVE_FRAG: &CStr = cg_source(concat!(include_str!("shaders/preview_resolve.frag"), "\0"));

pub struct VitaGLRenderTarget {
    owner: Rc<VitaGlResourceOwner>,
    viewport: PreviewViewport,
    clear_color: [f32; 4],
    scene: ColorFramebuffer,
    image: ColorFramebuffer,
    resolve: Rc<PreviewResolve>,
}

impl VitaGLRenderTarget {
    pub(super) fn new(
        owner: Rc<VitaGlResourceOwner>,
        width: u32,
        height: u32,
        resolve: Option<&Rc<PreviewResolve>>,
    ) -> Result<Self, RenderTargetError> {
        let viewport = Self::checked_viewport(width, height)?;
        let (scene, image) = Self::allocate(&viewport)?;
        Ok(Self {
            owner,
            viewport,
            clear_color: [0., 0., 0., 1.],
            scene,
            image,
            resolve: match resolve {
                Some(resolve) => resolve.clone(),
                None => Rc::new(PreviewResolve::new()?),
            },
        })
    }

    fn checked_viewport(width: u32, height: u32) -> Result<PreviewViewport, RenderTargetError> {
        PreviewViewport::new(width, height, integer(GL_MAX_TEXTURE_SIZE))
    }

    fn allocate(
        viewport: &PreviewViewport,
    ) -> Result<(ColorFramebuffer, ColorFramebuffer), RenderTargetError> {
        let (width, height) = viewport.extent;
        let scene = ColorFramebuffer::new(width, height, GL_NEAREST)?;
        let image = ColorFramebuffer::new(width, height, GL_LINEAR)?;
        Ok((scene, image))
    }

    pub(super) fn resolver(&self) -> &Rc<PreviewResolve> {
        &self.resolve
    }

    pub(super) fn belongs_to(&self, owner: &Rc<VitaGlResourceOwner>) -> bool {
        Rc::ptr_eq(&self.owner, owner)
    }

    pub(super) fn adjust_projection(&self, projection: &Mat44) -> Mat44 {
        self.viewport.adjust_projection(projection)
    }

    pub(super) fn bind_scene(&self) -> PreviewDrawState {
        let state = PreviewDrawState::capture();
        let [r, g, b, a] = self.clear_color.map(|x| x.clamp(0., 1.));
        let (w, h) = self.viewport.native_extent;
        unsafe {
            let _ = glGetError();
            glBindFramebuffer(GL_DRAW_FRAMEBUFFER, self.scene.framebuffer);
            glBindVertexArray(self.resolve.vao);
            glViewport(0, 0, w, h);
            glDisable(GL_SCISSOR_TEST);
            glDisable(GL_STENCIL_TEST);
            glClearColor(r * a, g * a, b * a, a);
        }
        state
    }

    pub(super) fn resolve(&self) -> Result<(), RenderTargetError> {
        let (x, y) = self.viewport.resolve_uv_scale();
        unsafe {
            // FBO GXM scenes do not have a sync object to fence subsequent sampling.
            glFinish();
            check_gl("draw VitaGL preview scene")?;
            glBindFramebuffer(GL_DRAW_FRAMEBUFFER, self.image.framebuffer);
            for flag in STATE_FLAGS {
                glDisable(flag);
            }
            glColorMask(1, 1, 1, 1);
            glDepthMask(0);
            glUseProgram(self.resolve.shader.program());
            glUniform2f(self.resolve.scale, x, y);
            glActiveTexture(GL_TEXTURE0);
            glBindTexture(GL_TEXTURE_2D, self.scene.texture.0);
            glBindBuffer(GL_ARRAY_BUFFER, self.resolve.triangle);
            for slot in 1..super::shader::ATTRIBUTES.len() as u32 {
                glDisableVertexAttribArray(slot);
            }
            glEnableVertexAttribArray(0);
            glVertexAttribPointer(0, 3, GL_FLOAT, 0, 0, ptr::null());
            glDrawArrays(GL_TRIANGLES, 0, 3);
            glFinish();
            check_gl("resolve VitaGL preview image")
        }
    }
}

impl RenderTarget for VitaGLRenderTarget {
    fn clear_color(&self) -> [f32; 4] {
        self.clear_color
    }

    fn set_clear_color(&mut self, color: [f32; 4]) {
        self.clear_color = color;
    }

    fn extent(&self) -> (u32, u32) {
        self.viewport.extent
    }

    fn resize(&mut self, width: u32, height: u32) {
        if let Err(error) = self.try_resize(width, height) {
            log::warn!("resize VitaGL preview target: {error}");
        }
    }

    fn try_resize(&mut self, width: u32, height: u32) -> Result<(), RenderTargetError> {
        if self.viewport.extent != (width, height) {
            let viewport = Self::checked_viewport(width, height)?;
            (self.scene, self.image) = Self::allocate(&viewport)?;
            self.viewport = viewport;
        }
        Ok(())
    }

    fn imgui_texture_id(&self) -> u64 {
        u64::from(self.image.texture.0)
    }

    fn as_vitagl_mut(&mut self) -> Option<&mut Self> {
        Some(self)
    }
}

pub(super) struct ColorFramebuffer {
    pub(super) framebuffer: u32,
    pub(super) texture: ColorTexture,
}

impl ColorFramebuffer {
    pub(super) fn new(width: u32, height: u32, filter: u32) -> Result<Self, RenderTargetError> {
        let texture = ColorTexture::new(width, height, filter)?;
        let mut color = Self {
            framebuffer: 0,
            texture,
        };
        unsafe {
            glGenFramebuffers(1, &mut color.framebuffer);
        }
        require_name(color.framebuffer, "allocate VitaGL color framebuffer")?;
        color.attach(&color.texture)?;
        Ok(color)
    }

    pub(super) fn attach(&self, texture: &ColorTexture) -> Result<(), RenderTargetError> {
        let prev_framebuffer = integer(GL_FRAMEBUFFER_BINDING);
        let status = unsafe {
            glBindFramebuffer(GL_DRAW_FRAMEBUFFER, self.framebuffer);
            // VitaGL creates the matching depth surface on first use of the color attachment.
            glFramebufferTexture2D(
                GL_DRAW_FRAMEBUFFER,
                GL_COLOR_ATTACHMENT0,
                GL_TEXTURE_2D,
                texture.0,
                0,
            );
            let status = glCheckFramebufferStatus(GL_DRAW_FRAMEBUFFER);
            glBindFramebuffer(GL_DRAW_FRAMEBUFFER, prev_framebuffer);
            status
        };
        check_gl("attach VitaGL color texture")?;
        if status != GL_FRAMEBUFFER_COMPLETE {
            return Err(RenderTargetError::backend(
                "attach VitaGL color texture",
                format!("incomplete framebuffer ({status:#x})"),
            ));
        }
        Ok(())
    }
}

impl Drop for ColorFramebuffer {
    fn drop(&mut self) {
        if self.framebuffer != 0 {
            unsafe { glDeleteFramebuffers(1, &self.framebuffer) };
        }
    }
}

pub(super) struct ColorTexture(pub(super) u32);

impl ColorTexture {
    pub(super) fn new(width: u32, height: u32, filter: u32) -> Result<Self, RenderTargetError> {
        let mut color = Self(0);
        let prev_texture = integer(GL_TEXTURE_BINDING_2D);
        let result = (|| unsafe {
            let _ = glGetError();
            glGenTextures(1, &mut color.0);
            require_name(color.0, "allocate VitaGL color texture")?;
            glBindTexture(GL_TEXTURE_2D, color.0);
            glTexImage2D(
                GL_TEXTURE_2D,
                0,
                GL_RGBA as i32,
                width as i32,
                height as i32,
                0,
                GL_RGBA,
                GL_UNSIGNED_BYTE,
                ptr::null(),
            );
            check_gl("allocate VitaGL color storage")?;
            if vglGetTexDataPointer(GL_TEXTURE_2D).is_null() {
                return Err(RenderTargetError::backend(
                    "allocate VitaGL color storage",
                    "VitaGL did not allocate texture data",
                ));
            }
            for param in [GL_TEXTURE_MAG_FILTER, GL_TEXTURE_MIN_FILTER] {
                glTexParameteri(GL_TEXTURE_2D, param, filter as i32);
            }
            for param in [GL_TEXTURE_WRAP_S, GL_TEXTURE_WRAP_T] {
                glTexParameteri(GL_TEXTURE_2D, param, GL_CLAMP_TO_EDGE as i32);
            }

            check_gl("set VitaGL color texture sampler")
        })();
        unsafe {
            glBindTexture(GL_TEXTURE_2D, prev_texture);
        }
        result.map(|()| color)
    }
}

impl Drop for ColorTexture {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe { glDeleteTextures(1, &self.0) };
        }
    }
}

pub(super) struct PreviewResolve {
    shader: VitaGLShader,
    scale: i32,
    triangle: u32,
    vao: u32,
}

impl PreviewResolve {
    fn new() -> Result<Self, RenderTargetError> {
        let previous_program = integer(GL_CURRENT_PROGRAM);
        let shader = VitaGLShader::from_cg(
            "VitaGL preview resolve",
            RESOLVE_VERT,
            RESOLVE_FRAG,
            VertexComponents::POSITION,
        );
        unsafe { glUseProgram(previous_program) };
        let shader = shader.map_err(|error| {
            RenderTargetError::backend("compile VitaGL preview resolve program", error)
        })?;
        let scale = unsafe { glGetUniformLocation(shader.program(), c"viewportScale".as_ptr()) };
        if !has_uniform(scale) {
            return Err(RenderTargetError::backend(
                "prepare VitaGL preview resolve",
                "missing viewport scale uniform",
            ));
        }
        let mut resolve = Self {
            shader,
            scale,
            triangle: 0,
            vao: 0,
        };
        let previous_array_buffer = integer(GL_ARRAY_BUFFER_BINDING);
        let vertices = [[-1_f32, -1., 0.], [3., -1., 0.], [-1., 3., 0.]];
        unsafe {
            glGenVertexArrays(1, &mut resolve.vao);
            require_name(resolve.vao, "allocate VitaGL preview vertex array")?;
            glGenBuffers(1, &mut resolve.triangle);
            require_name(resolve.triangle, "allocate VitaGL preview vertex buffer")?;
            glBindBuffer(GL_ARRAY_BUFFER, resolve.triangle);
            glBufferData(
                GL_ARRAY_BUFFER,
                size_of_val(&vertices) as i32,
                vertices.as_ptr().cast(),
                GL_STATIC_DRAW,
            );
            glBindBuffer(GL_ARRAY_BUFFER, previous_array_buffer);
            check_gl("upload VitaGL preview resolve triangle")?;
        }
        Ok(resolve)
    }
}

impl Drop for PreviewResolve {
    fn drop(&mut self) {
        unsafe {
            if self.vao != 0 {
                glDeleteVertexArrays(1, &self.vao);
            }
            if self.triangle != 0 {
                glDeleteBuffers(1, &self.triangle);
            }
        }
    }
}

pub(super) struct PreviewDrawState {
    framebuffer: u32,
    viewport: [i32; 4],
    clear_color: [f32; 4],
    color_mask: [u8; 4],
    depth_mask: u8,
    depth_range: [f32; 2],
    depth_func: u32,
    cull_face: u32,
    blend: [u32; 4],
    blend_equation: [u32; 2],
    enabled: [u8; STATE_FLAGS.len()],
    program: u32,
    array_buffer: u32,
    active_texture: u32,
    textures: [u32; MATERIAL_TEXTURE_UNITS],
}

impl PreviewDrawState {
    pub(super) fn capture() -> Self {
        unsafe {
            let mut viewport = [0; 4];
            glGetIntegerv(GL_VIEWPORT, viewport.as_mut_ptr());
            let mut clear_color = [0.; 4];
            glGetFloatv(GL_COLOR_CLEAR_VALUE, clear_color.as_mut_ptr());
            let mut color_mask = [0; 4];
            glGetBooleanv(GL_COLOR_WRITEMASK, color_mask.as_mut_ptr());
            let mut depth_range = [0.; 2];
            glGetFloatv(GL_DEPTH_RANGE, depth_range.as_mut_ptr());
            let mut depth_mask = 0;
            glGetBooleanv(GL_DEPTH_WRITEMASK, &mut depth_mask);
            let active_texture = integer(GL_ACTIVE_TEXTURE);
            let textures = std::array::from_fn(|unit| {
                glActiveTexture(GL_TEXTURE0 + unit as u32);
                integer(GL_TEXTURE_BINDING_2D)
            });
            glActiveTexture(active_texture);
            Self {
                framebuffer: integer(GL_FRAMEBUFFER_BINDING),
                viewport,
                clear_color,
                color_mask,
                depth_mask,
                depth_range,
                depth_func: integer(GL_DEPTH_FUNC),
                cull_face: integer(GL_CULL_FACE_MODE),
                blend: [
                    GL_BLEND_SRC_RGB,
                    GL_BLEND_DST_RGB,
                    GL_BLEND_SRC_ALPHA,
                    GL_BLEND_DST_ALPHA,
                ]
                .map(integer),
                blend_equation: [GL_BLEND_EQUATION_RGB, GL_BLEND_EQUATION_ALPHA].map(integer),
                enabled: STATE_FLAGS.map(|flag| glIsEnabled(flag)),
                program: integer(GL_CURRENT_PROGRAM),
                array_buffer: integer(GL_ARRAY_BUFFER_BINDING),
                active_texture,
                textures,
            }
        }
    }
}

impl Drop for PreviewDrawState {
    fn drop(&mut self) {
        unsafe {
            glBindFramebuffer(GL_DRAW_FRAMEBUFFER, self.framebuffer);
            let [x, y, w, h] = self.viewport;
            glViewport(x, y, w, h);
            let [r, g, b, a] = self.clear_color;
            glClearColor(r, g, b, a);
            let [r, g, b, a] = self.color_mask;
            glColorMask(r, g, b, a);
            glDepthMask(self.depth_mask);
            glDepthFunc(self.depth_func);
            glDepthRangef(self.depth_range[0], self.depth_range[1]);
            glCullFace(self.cull_face);
            glBlendEquationSeparate(self.blend_equation[0], self.blend_equation[1]);
            let [sr, dr, sa, da] = self.blend;
            glBlendFuncSeparate(sr, dr, sa, da);
            for (flag, enabled) in STATE_FLAGS.into_iter().zip(self.enabled) {
                if enabled != 0 {
                    glEnable(flag);
                } else {
                    glDisable(flag);
                }
            }
            glUseProgram(self.program);
            // Scene and ImGui submission use VitaGL's default vertex array.
            glBindVertexArray(0);
            glBindBuffer(GL_ARRAY_BUFFER, self.array_buffer);
            for (unit, texture) in self.textures.into_iter().enumerate() {
                glActiveTexture(GL_TEXTURE0 + unit as u32);
                glBindTexture(GL_TEXTURE_2D, texture);
            }
            glActiveTexture(self.active_texture);
        }
    }
}

pub(super) fn integer(parameter: u32) -> u32 {
    let mut value = 0;
    unsafe { glGetIntegerv(parameter, &mut value) };
    value as u32
}

pub(super) fn check_gl(operation: &'static str) -> Result<(), RenderTargetError> {
    let error = unsafe { glGetError() };
    if error != GL_NO_ERROR {
        return Err(RenderTargetError::backend(
            operation,
            format!("GL error {error:#x}"),
        ));
    }
    Ok(())
}

pub(super) fn require_name(name: u32, operation: &'static str) -> Result<(), RenderTargetError> {
    check_gl(operation)?;
    if name == 0 {
        return Err(RenderTargetError::backend(
            operation,
            "VitaGL returned a zero handle",
        ));
    }
    Ok(())
}
