use std::{
    collections::HashMap,
    ffi::CStr,
    mem::offset_of,
    rc::{Rc, Weak},
};

use vitagl_sys::*;

use crate::{
    math::Mat44,
    rendering::{
        AddressMode, Pal4ShadowMaskBatch, Pal4ShadowMaskVertex, Pal4ShadowReceiverVertex,
        Pal4WorldShadow, RenderTargetError, SamplerDef, VertexComponents, VitaGlProjectedMask,
    },
};

use super::{
    fullscreen,
    native_buffer::{NativeBuffer, NativeVertexArray},
    render_target::{ColorFramebuffer, PreviewDrawState, check_gl, integer},
    shader::{VitaGLShader, has_uniform},
    texture::VitaGLTexture,
};

struct MaskMesh {
    vertex: NativeBuffer,
    index: NativeBuffer,
    // Missing proxy rasters are solid, not the regular missing-texture image.
    texture: Rc<VitaGLTexture>,
    model: Mat44,
    count: i32,
}

struct ReceiverPass {
    mask: ColorFramebuffer,
    inverted: ColorFramebuffer,
    filtered: [ColorFramebuffer; 2],
    vertex: NativeBuffer,
    count: usize,
    address: AddressMode,
}

type ProxyCache = HashMap<*const Pal4ShadowMaskBatch, (Weak<[Pal4ShadowMaskBatch]>, Vec<MaskMesh>)>;

pub(super) struct ProjectedMasks {
    config: VitaGlProjectedMask,
    mask: VitaGLShader,
    receiver: VitaGLShader,
    filter: VitaGLShader,
    filter_uniforms: [i32; 2],
    filter_triangle: NativeBuffer,
    vao: NativeVertexArray,
    passes: Vec<ReceiverPass>,
    active: usize,
    proxies: ProxyCache,
    white: Rc<VitaGLTexture>,
}

impl ProjectedMasks {
    pub(super) fn new(config: VitaGlProjectedMask) -> Result<Self, RenderTargetError> {
        for extent in [config.extent, config.filter_extent] {
            if extent == 0 || extent % 2 != 0 || extent > integer(GL_MAX_TEXTURE_SIZE) {
                return Err(RenderTargetError::InvalidExtent {
                    width: extent,
                    height: extent,
                });
            }
        }
        if config.filter_offsets_half_texels.is_empty() {
            return Err(RenderTargetError::backend(
                "prepare VitaGL projection filter",
                "missing filter passes",
            ));
        }
        let _restore = PreviewDrawState::capture();
        unsafe { glActiveTexture(GL_TEXTURE0) };
        let compile = |name, [vert, frag]: [&CStr; 2], components| {
            VitaGLShader::from_cg(name, vert, frag, components).map_err(|error| {
                RenderTargetError::backend("compile VitaGL projected mask program", error)
            })
        };
        let components = VertexComponents::POSITION | VertexComponents::TEXCOORD;
        let filter = compile(
            "projected-mask filter",
            [fullscreen::VERTEX, config.filter],
            VertexComponents::POSITION,
        )?;
        let filter_uniforms = [c"sampleOffset", c"invertInput"]
            .map(|name| unsafe { glGetUniformLocation(filter.program(), name.as_ptr()) });
        if filter_uniforms
            .iter()
            .any(|&location| !has_uniform(location))
        {
            return Err(RenderTargetError::backend(
                "prepare VitaGL projection filter",
                "missing filter uniforms",
            ));
        }
        let filter_triangle = NativeBuffer::new()?;
        filter_triangle.upload(
            GL_ARRAY_BUFFER,
            &[[-1_f32, -1., 0.], [3., -1., 0.], [-1., 3., 0.]],
            GL_STATIC_DRAW,
        )?;
        Ok(Self {
            config,
            mask: compile("projected-mask", config.mask, components)?,
            receiver: compile(
                "projected-mask receiver",
                config.receiver,
                components | VertexComponents::DIFFUSE_ARGB,
            )?,
            filter,
            filter_uniforms,
            filter_triangle,
            vao: NativeVertexArray::new()?,
            passes: Vec::new(),
            active: 0,
            proxies: HashMap::new(),
            white: Rc::new(
                VitaGLTexture::try_with_sampler(1, 1, &[255; 4], SamplerDef::default()).map_err(
                    |error| {
                        RenderTargetError::backend("allocate VitaGL mask fallback texture", error)
                    },
                )?,
            ),
        })
    }

    pub(super) fn uses(&self, config: VitaGlProjectedMask) -> bool {
        self.config == config
    }

    pub(super) fn prepare(&mut self, shadows: &[Pal4WorldShadow]) -> Result<(), RenderTargetError> {
        self.active = 0;
        self.proxies.retain(|_, (key, _)| key.strong_count() != 0);
        let _restore = PreviewDrawState::capture();
        unsafe {
            let _ = glGetError();
            glBindVertexArray(self.vao.0);
            glActiveTexture(GL_TEXTURE0);
        }
        for shadow in shadows
            .iter()
            .filter(|s| !s.batches.is_empty() && !s.receivers.is_empty())
        {
            let ptr = shadow.batches.as_ptr();
            if let std::collections::hash_map::Entry::Vacant(entry) = self.proxies.entry(ptr) {
                entry.insert((
                    Rc::downgrade(&shadow.batches),
                    upload_proxy(&shadow.batches, &self.white)?,
                ));
            }
            if self.passes.len() == self.active {
                let filtered = || {
                    ColorFramebuffer::new(
                        self.config.filter_extent,
                        self.config.filter_extent,
                        GL_LINEAR,
                    )
                };
                self.passes.push(ReceiverPass {
                    mask: ColorFramebuffer::new(
                        self.config.extent,
                        self.config.extent,
                        GL_NEAREST,
                    )?,
                    inverted: ColorFramebuffer::new(
                        self.config.extent,
                        self.config.extent,
                        GL_LINEAR,
                    )?,
                    filtered: [filtered()?, filtered()?],
                    vertex: NativeBuffer::new()?,
                    count: 0,
                    address: AddressMode::Clamp,
                });
            }
            let pass = &mut self.passes[self.active];
            pass.vertex
                .upload(GL_ARRAY_BUFFER, &shadow.receivers, GL_STREAM_DRAW)?;
            pass.count = shadow.receivers.len();
            pass.address = shadow.filter_address;
            render_mask(
                &self.mask,
                &pass.mask,
                &self.proxies[&ptr].1,
                &shadow.actor_to_clip,
                self.config.extent as i32,
            )?;
            self.active += 1;
        }
        // A later scene may have fewer projectors; don't keep their GPU buffers resident.
        self.passes.truncate(self.active);
        if self.active != 0 {
            // VitaGL gives its FBO scenes no sync object for subsequent sampling.
            unsafe { glFinish() };
            check_gl("finish VitaGL projection masks")?;
            self.filter_masks()?;
        }
        Ok(())
    }

    fn filter_masks(&self) -> Result<(), RenderTargetError> {
        let extent = self.config.filter_extent;
        let [offset_location, invert_location] = self.filter_uniforms;
        unsafe {
            glDisable(GL_DEPTH_TEST);
            glDepthMask(0);
            glDisable(GL_CULL_FACE);
            glDisable(GL_BLEND);
            glUseProgram(self.filter.program());
            glBindBuffer(GL_ARRAY_BUFFER, self.filter_triangle.0);
            for slot in 1..super::shader::ATTRIBUTES.len() as u32 {
                glDisableVertexAttribArray(slot);
            }
            attribute(0, 3, 0, 0);
            glUniform2f(offset_location, 0., 0.);
            glUniform1f(invert_location, 1.);
            for pass in &self.passes[..self.active] {
                draw_filter(&pass.mask, &pass.inverted, self.config.extent, pass.address);
            }
            glFinish();
            check_gl("invert VitaGL projection masks")?;
            glUniform1f(invert_location, 0.);
            for (stage, offset) in self.config.filter_offsets_half_texels.iter().enumerate() {
                let [x, y] = offset.map(|v| f32::from(v) * 0.5 / extent as f32);
                glUniform2f(offset_location, x, y);
                for pass in &self.passes[..self.active] {
                    let source = if stage == 0 {
                        &pass.inverted
                    } else {
                        &pass.filtered[(stage - 1) % 2]
                    };
                    draw_filter(source, &pass.filtered[stage % 2], extent, pass.address);
                }
                glFinish();
                check_gl("filter VitaGL projection masks")?;
            }
        }
        Ok(())
    }

    pub(super) fn draw_receivers(&self, world_to_clip: &Mat44) {
        let previous_array_buffer = integer(GL_ARRAY_BUFFER_BINDING);
        unsafe {
            glBindVertexArray(self.vao.0);
            glEnable(GL_BLEND);
            glBlendEquation(GL_FUNC_ADD);
            glBlendFuncSeparate(GL_ZERO, GL_ONE_MINUS_SRC_COLOR, GL_ZERO, GL_ONE);
            glEnable(GL_DEPTH_TEST);
            glDepthFunc(GL_LEQUAL);
            glDepthRangef(0., 1.);
            glDepthMask(0);
            glEnable(GL_CULL_FACE);
            glCullFace(GL_BACK);
            glUseProgram(self.receiver.program());
            set_transform(&self.receiver, world_to_clip);
            glActiveTexture(GL_TEXTURE0);
            let filtered = (self.config.filter_offsets_half_texels.len() - 1) % 2;
            for pass in &self.passes[..self.active] {
                bind_mask(pass.filtered[filtered].texture.0, pass.address);
                glBindBuffer(GL_ARRAY_BUFFER, pass.vertex.0);
                const STRIDE: usize = size_of::<Pal4ShadowReceiverVertex>();
                const MAX_VERTICES: usize = u16::MAX as usize;
                for first in (0..pass.count).step_by(MAX_VERTICES) {
                    let offset = first * STRIDE;
                    attribute(0, 3, STRIDE, offset);
                    attribute(
                        1,
                        2,
                        STRIDE,
                        offset + offset_of!(Pal4ShadowReceiverVertex, uv),
                    );
                    attribute(
                        3,
                        1,
                        STRIDE,
                        offset + offset_of!(Pal4ShadowReceiverVertex, intensity),
                    );
                    glDrawArrays(
                        GL_TRIANGLES,
                        0,
                        (pass.count - first).min(MAX_VERTICES) as i32,
                    );
                }
            }
            glBindVertexArray(0);
            glBindBuffer(GL_ARRAY_BUFFER, previous_array_buffer);
        }
    }
}

unsafe fn draw_filter(
    source: &ColorFramebuffer,
    destination: &ColorFramebuffer,
    extent: u32,
    address: AddressMode,
) {
    unsafe {
        glBindFramebuffer(GL_DRAW_FRAMEBUFFER, destination.framebuffer);
        glViewport(0, 0, extent as i32, extent as i32);
        bind_mask(source.texture.0, address);
        glDrawArrays(GL_TRIANGLES, 0, 3);
    }
}

unsafe fn bind_mask(texture: u32, address: AddressMode) {
    let address = match address {
        AddressMode::Repeat => GL_REPEAT,
        AddressMode::Mirror => GL_MIRRORED_REPEAT,
        AddressMode::Clamp | AddressMode::Border => GL_CLAMP_TO_EDGE,
    };
    unsafe {
        glBindTexture(GL_TEXTURE_2D, texture);
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, address as i32);
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, address as i32);
    }
}

fn upload_proxy(
    batches: &[Pal4ShadowMaskBatch],
    white: &Rc<VitaGLTexture>,
) -> Result<Vec<MaskMesh>, RenderTargetError> {
    let mut textures = HashMap::new();
    batches
        .iter()
        .filter(|batch| !batch.indices.is_empty())
        .map(|batch| {
            let texture = if let Some(image) = &batch.texture {
                let key = (Rc::as_ptr(image), batch.sampler);
                match textures.entry(key) {
                    std::collections::hash_map::Entry::Occupied(entry) => Rc::clone(entry.get()),
                    std::collections::hash_map::Entry::Vacant(entry) => {
                        let texture = VitaGLTexture::try_with_sampler(
                            image.width(),
                            image.height(),
                            image,
                            batch.sampler,
                        )
                        .map_err(|error| {
                            RenderTargetError::backend(
                                "upload VitaGL projected mask opacity",
                                error,
                            )
                        })?;
                        entry.insert(Rc::new(texture)).clone()
                    }
                }
            } else {
                white.clone()
            };
            let vertex = NativeBuffer::new()?;
            vertex.upload(GL_ARRAY_BUFFER, &batch.vertices, GL_STATIC_DRAW)?;
            let index = NativeBuffer::new()?;
            index.upload(GL_ELEMENT_ARRAY_BUFFER, &batch.indices, GL_STATIC_DRAW)?;
            let count = i32::try_from(batch.indices.len())
                .map_err(|error| RenderTargetError::backend("size VitaGL projected mask", error))?;
            Ok(MaskMesh {
                vertex,
                index,
                texture,
                model: batch.model,
                count,
            })
        })
        .collect()
}

fn render_mask(
    shader: &VitaGLShader,
    mask: &ColorFramebuffer,
    meshes: &[MaskMesh],
    actor_to_clip: &Mat44,
    extent: i32,
) -> Result<(), RenderTargetError> {
    unsafe {
        glBindFramebuffer(GL_DRAW_FRAMEBUFFER, mask.framebuffer);
        glViewport(0, 0, extent, extent);
        glDisable(GL_SCISSOR_TEST);
        glDisable(GL_STENCIL_TEST);
        glColorMask(1, 1, 1, 1);
        glDepthMask(1);
        glDepthRangef(0., 1.);
        glClearColor(1., 1., 1., 0.);
        glClear(GL_COLOR_BUFFER_BIT | GL_DEPTH_BUFFER_BIT);
        glEnable(GL_DEPTH_TEST);
        glDepthFunc(GL_LEQUAL);
        glEnable(GL_CULL_FACE);
        glCullFace(GL_BACK);
        glEnable(GL_BLEND);
        glBlendEquation(GL_FUNC_ADD);
        glBlendFunc(GL_SRC_ALPHA, GL_ONE_MINUS_SRC_ALPHA);
        glUseProgram(shader.program());
        glActiveTexture(GL_TEXTURE0);
        glDisableVertexAttribArray(3);
        for mesh in meshes {
            set_transform(shader, &Mat44::multiplied(actor_to_clip, &mesh.model));
            glBindTexture(GL_TEXTURE_2D, mesh.texture.texture_id());
            glBindBuffer(GL_ARRAY_BUFFER, mesh.vertex.0);
            attribute(0, 3, size_of::<Pal4ShadowMaskVertex>(), 0);
            attribute(
                1,
                2,
                size_of::<Pal4ShadowMaskVertex>(),
                offset_of!(Pal4ShadowMaskVertex, uv),
            );
            glBindBuffer(GL_ELEMENT_ARRAY_BUFFER, mesh.index.0);
            glDrawElements(
                GL_TRIANGLES,
                mesh.count,
                GL_UNSIGNED_SHORT,
                std::ptr::null(),
            );
        }
    }
    check_gl("draw VitaGL projection mask")
}

unsafe fn attribute(slot: u32, count: i32, stride: usize, offset: usize) {
    unsafe {
        glEnableVertexAttribArray(slot);
        glVertexAttribPointer(slot, count, GL_FLOAT, 0, stride as i32, offset as *const _);
    }
}

unsafe fn set_transform(shader: &VitaGLShader, matrix: &Mat44) {
    unsafe {
        glUniformMatrix4fv(
            shader.uniform_projection_matrix(),
            1,
            0,
            matrix.floats().as_ptr().cast(),
        );
    }
}
