use std::{
    collections::HashMap,
    ffi::{CStr, CString},
    rc::Rc,
};

use vitagl_sys::*;

use crate::rendering::{
    CustomFullscreenEffect, FullscreenHistory, FullscreenSource, RenderTargetError,
    VertexComponents, frame_history::Ring,
};

use super::{
    native_buffer::{NativeBuffer, NativeVertexArray},
    render_target::{ColorFramebuffer, ColorTexture, PreviewDrawState, check_gl},
    shader::{VitaGLShader, cg_source, has_uniform},
    texture::VitaGLTexture,
};

pub(super) const VERTEX: &CStr = cg_source(concat!(include_str!("shaders/fullscreen.vert"), "\0"));
const HISTORY: &CStr = cg_source(concat!(include_str!("shaders/frame_history.frag"), "\0"));

struct History {
    playback: Rc<()>,
    images: Vec<ColorTexture>,
    ring: Ring,
}

struct FullscreenGeometry {
    triangle: NativeBuffer,
    vao: NativeVertexArray,
}

#[derive(Default)]
pub(super) struct FullscreenPass {
    target: Option<ColorFramebuffer>,
    history: Option<History>,
    stock: HashMap<&'static str, Result<(VitaGLShader, Option<VitaGLTexture>), String>>,
    history_program: Option<Result<(VitaGLShader, i32), String>>,
    geometry: Option<FullscreenGeometry>,
}

impl FullscreenPass {
    pub(super) fn supports(effect: &CustomFullscreenEffect) -> bool {
        effect.push_constant_bytes == 0
            && matches!(
                effect.source,
                FullscreenSource::VitaCg { .. } | FullscreenSource::History(_)
            )
    }

    pub(super) fn reset(&mut self) {
        self.target = None;
        self.history = None;
    }

    pub(super) fn draw(
        &mut self,
        effect: &CustomFullscreenEffect,
        width: u32,
        height: u32,
    ) -> Result<(), RenderTargetError> {
        let _restore = PreviewDrawState::capture();
        unsafe {
            let _ = glGetError();
            glDisable(GL_SCISSOR_TEST);
            glDisable(GL_STENCIL_TEST);
            glColorMask(1, 1, 1, 1);
        }
        if self.geometry.is_none() {
            let triangle = NativeBuffer::new()?;
            triangle.upload(
                GL_ARRAY_BUFFER,
                &[[-1_f32, -1., 0.], [3., -1., 0.], [-1., 3., 0.]],
                GL_STATIC_DRAW,
            )?;
            self.geometry = Some(FullscreenGeometry {
                triangle,
                vao: NativeVertexArray::new()?,
            });
        }
        if self.target.is_none() {
            self.target = Some(ColorFramebuffer::new(width, height, GL_LINEAR)?);
        }
        let target = self.target.as_ref().unwrap();
        let geometry = self.geometry.as_ref().unwrap();
        match &effect.source {
            FullscreenSource::VitaCg {
                fragment,
                auxiliary,
            } => {
                if self.history.is_some() {
                    target.attach(&target.texture)?;
                    self.history = None;
                }
                let (program, auxiliary) = self
                    .stock
                    .entry(effect.id)
                    .or_insert_with(|| {
                        let source =
                            CString::new(fragment.as_ref()).map_err(|error| error.to_string())?;
                        let shader =
                            compile(effect.id, &source).map_err(|error| error.to_string())?;
                        let texture = auxiliary
                            .as_ref()
                            .map(|(image, sampler)| {
                                VitaGLTexture::try_with_sampler(
                                    image.width(),
                                    image.height(),
                                    image,
                                    *sampler,
                                )
                                .map_err(|error| error.to_string())
                            })
                            .transpose()?;
                        Ok((shader, texture))
                    })
                    .as_ref()
                    .map_err(|error| {
                        RenderTargetError::backend(
                            "prepare VitaGL fullscreen effect",
                            error.clone(),
                        )
                    })?;
                copy_display(target, width, height)?;
                geometry.bind(program, width, height);
                unsafe {
                    glDisable(GL_BLEND);
                    if let Some(texture) = auxiliary {
                        glActiveTexture(GL_TEXTURE1);
                        glBindTexture(GL_TEXTURE_2D, texture.texture_id());
                        glActiveTexture(GL_TEXTURE0);
                    }
                }
                draw_texture(&target.texture);
            }
            FullscreenSource::History(request) => {
                let (program, alpha) = self
                    .history_program
                    .get_or_insert_with(|| {
                        let shader =
                            compile("frame history", HISTORY).map_err(|error| error.to_string())?;
                        let alpha = unsafe {
                            glGetUniformLocation(shader.program(), c"historyAlpha".as_ptr())
                        };
                        if !has_uniform(alpha) {
                            return Err("missing historyAlpha uniform".into());
                        }
                        Ok((shader, alpha))
                    })
                    .as_ref()
                    .map_err(|error| {
                        RenderTargetError::backend("prepare VitaGL frame history", error.clone())
                    })?;
                let history = playback_history(&mut self.history, request);
                let mut next = history.ring;
                if let Some((slot, _)) = next.advance(request.delta_sec) {
                    if slot == history.images.len() {
                        history
                            .images
                            .push(ColorTexture::new(width, height, GL_LINEAR)?);
                    }
                    target.attach(&history.images[slot])?;
                    copy_display(target, width, height)?;
                }
                history.ring = next;
                if history.ring.draws().next().is_none() {
                    return Ok(());
                }
                geometry.bind(program, width, height);
                unsafe {
                    glEnable(GL_BLEND);
                    glBlendEquation(GL_FUNC_ADD);
                    glBlendFunc(GL_SRC_ALPHA, GL_ONE_MINUS_SRC_ALPHA);
                }
                for (slot, opacity) in history.ring.draws() {
                    unsafe { glUniform1f(*alpha, f32::from(opacity) / 255.) };
                    draw_texture(&history.images[slot]);
                }
            }
            _ => return Err(RenderTargetError::Unsupported),
        }
        check_gl("draw VitaGL fullscreen effect")
    }
}

fn playback_history<'a>(
    slot: &'a mut Option<History>,
    request: &FullscreenHistory,
) -> &'a mut History {
    if slot
        .as_ref()
        .is_none_or(|current| !Rc::ptr_eq(&current.playback, &request.playback))
    {
        *slot = Some(History {
            playback: request.playback.clone(),
            images: Vec::new(),
            ring: Ring::default(),
        });
    }
    slot.as_mut().unwrap()
}

fn compile(name: &str, fragment: &CStr) -> Result<VitaGLShader, RenderTargetError> {
    VitaGLShader::from_cg(name, VERTEX, fragment, VertexComponents::POSITION)
        .map_err(|error| RenderTargetError::backend("compile VitaGL fullscreen program", error))
}

fn copy_display(
    target: &ColorFramebuffer,
    width: u32,
    height: u32,
) -> Result<(), RenderTargetError> {
    let (width, height) = (width as i32, height as i32);
    unsafe {
        // Unlike glCopyTexSubImage2D on VitaGL, the blit stays on the GPU.
        glFinish();
        glBlitNamedFramebuffer(
            0,
            target.framebuffer,
            0,
            0,
            width,
            height,
            0,
            0,
            width,
            height,
            GL_COLOR_BUFFER_BIT,
            GL_NEAREST,
        );
        glFinish();
    }
    check_gl("copy VitaGL backbuffer to fullscreen texture")
}

impl FullscreenGeometry {
    fn bind(&self, shader: &VitaGLShader, width: u32, height: u32) {
        unsafe {
            glBindFramebuffer(GL_DRAW_FRAMEBUFFER, 0);
            glViewport(0, 0, width as i32, height as i32);
            glDisable(GL_DEPTH_TEST);
            glDisable(GL_CULL_FACE);
            glDepthMask(0);
            glUseProgram(shader.program());
            glActiveTexture(GL_TEXTURE0);
            glBindVertexArray(self.vao.0);
            glBindBuffer(GL_ARRAY_BUFFER, self.triangle.0);
            glEnableVertexAttribArray(0);
            glVertexAttribPointer(0, 3, GL_FLOAT, 0, 0, std::ptr::null());
        }
    }
}

fn draw_texture(texture: &ColorTexture) {
    unsafe {
        glBindTexture(GL_TEXTURE_2D, texture.0);
        glDrawArrays(GL_TRIANGLES, 0, 3);
    }
}
