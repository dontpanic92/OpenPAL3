use std::{
    cell::{RefCell, RefMut},
    collections::HashMap,
    ptr::{null, null_mut},
    rc::Rc,
};

use crosscom::ComRc;
use imgui::{DrawCmd, DrawData, TextureId};
use ps2_gles::*;

use super::{
    BlendMode, ComponentFactory, CullMode, DepthMode, MaterialDef, RenderObject,
    RenderObjectHandle, RenderTarget, RenderingComponent, RenderingEngine, Texture, TextureDef,
    VertexBuffer, VertexComponents, VideoPlayer,
};
use crate::{
    comdef::{IEntityExt, IScene, ISceneExt},
    imgui::ImguiFrame,
    math::Mat44,
    scene::Viewport,
};

fn gl_column_major(matrix: &Mat44) -> Mat44 {
    let mut result = Mat44::new_zero();
    for row in 0..4 {
        for column in 0..4 {
            result[row][column] = matrix[column][row];
        }
    }
    result
}

pub struct Ps2RenderingEngine {
    display: EGLDisplay,
    surface: EGLSurface,
    factory: Rc<Ps2ComponentFactory>,
}

impl Ps2RenderingEngine {
    pub fn new() -> Self {
        unsafe {
            let display = eglGetDisplay(EGL_DEFAULT_DISPLAY);
            eglInitialize(display, null_mut(), null_mut());
            let attributes = [EGL_RED_SIZE, 8, EGL_DEPTH_SIZE, 16, EGL_NONE];
            let (mut config, mut count) = (0, 0);
            eglChooseConfig(display, attributes.as_ptr(), &mut config, 1, &mut count);
            let surface = eglCreateWindowSurface(display, config, PS2_WINDOW_NTSC, null());
            let context = eglCreateContext(display, config, EGL_NO_CONTEXT, null());
            eglMakeCurrent(display, surface, surface, context);
            glClearColor(0.0, 0.0, 0.0, 1.0);
            glEnable(GL_DEPTH_TEST);
            glDepthFunc(GL_LESS);
            glEnableClientState(GL_VERTEX_ARRAY);
            glMatrixMode(GL_PROJECTION);
            glLoadIdentity();
            glFrustumf(-0.74, 0.74, -0.55, 0.55, 0.5, 2000.0);
            Self {
                display,
                surface,
                factory: Rc::new(Ps2ComponentFactory::default()),
            }
        }
    }
}

impl RenderingEngine for Ps2RenderingEngine {
    fn begin_frame(&mut self) {
        unsafe {
            glDepthMask(GL_TRUE);
            glClear(GL_COLOR_BUFFER_BIT | GL_DEPTH_BUFFER_BIT);
        }
    }

    fn end_frame(&mut self) {}

    fn render(&mut self, scene: Option<ComRc<IScene>>, viewport: Viewport, ui_frame: ImguiFrame) {
        unsafe {
            if let Some(scene) = scene {
                match viewport {
                    Viewport::FullExtent(rect) | Viewport::CustomViewport(rect) => {
                        glViewport(
                            rect.x as i32,
                            rect.y as i32,
                            rect.width as i32,
                            rect.height as i32,
                        );
                    }
                }
                glDisable(GL_SCISSOR_TEST);
                let camera = scene.camera();
                let view = Mat44::inversed(camera.transform().matrix());
                let projection = gl_column_major(camera.projection_matrix());
                let view = gl_column_major(&view);
                glMatrixMode(GL_PROJECTION);
                glLoadMatrixf(projection.floats().as_ptr().cast());
                glMatrixMode(GL_MODELVIEW);

                for entity in scene.visible_entities() {
                    let Some(component) = entity.get_rendering_component() else {
                        continue;
                    };
                    let model = *entity.world_transform().matrix();
                    for object in component.ps2_render_objects() {
                        object.draw(view, &model, &self.factory);
                    }
                }
            }
            self.render_ui(ui_frame);
            eglSwapBuffers(self.display, self.surface);
        }
    }

    fn view_extent(&self) -> (u32, u32) {
        (640, 448)
    }

    fn component_factory(&self) -> Rc<dyn ComponentFactory> {
        self.factory.clone()
    }

    fn render_scene_to_target(&mut self, _scene: ComRc<IScene>, _target: &mut dyn RenderTarget) {}

    fn update_imgui_font_atlas(&mut self, context: &crate::imgui::ImguiContext) {
        let mut context = context.context_mut();
        let atlas = context.fonts().build_rgba32_texture();
        let (texture, id) = self.factory.create_imgui_texture(
            atlas.data,
            atlas.width,
            atlas.width,
            atlas.height,
            None,
        );
        self.factory.imgui_font_texture.replace(Some(texture));
        context.fonts().tex_id = id;
        let error = glGetError();
        if error != GL_NO_ERROR {
            log::error!("PS2 ImGui font atlas upload error: {error:#x}");
        }
    }
}

impl Drop for Ps2RenderingEngine {
    fn drop(&mut self) {}
}

#[derive(Default)]
struct Ps2ComponentFactory {
    textures: RefCell<HashMap<String, Rc<Ps2Texture>>>,
    imgui_font_texture: RefCell<Option<Box<dyn Texture>>>,
}

impl ComponentFactory for Ps2ComponentFactory {
    fn create_texture(&self, texture_def: &TextureDef) -> Box<dyn Texture> {
        Box::new((*self.texture(texture_def)).clone())
    }

    fn create_imgui_texture(
        &self,
        buffer: &[u8],
        row_length: u32,
        width: u32,
        height: u32,
        texture_id: Option<TextureId>,
    ) -> (Box<dyn Texture>, TextureId) {
        let texture = Ps2Texture::upload_rgba(buffer, row_length, width, height, 256);
        let id = texture_id.unwrap_or_else(|| TextureId::new(texture.id as usize));
        (Box::new(texture), id)
    }

    fn remove_imgui_texture(&self, texture_id: Option<TextureId>) {
        if let Some(id) = texture_id {
            unsafe {
                let name = id.id() as GLuint;
                glDeleteTextures(1, &name);
            }
        }
    }

    fn create_render_object(
        &self,
        vertices: VertexBuffer,
        indices: Vec<u32>,
        material_def: &MaterialDef,
        _host_dynamic: bool,
    ) -> RenderObjectHandle {
        if material_def.program() == super::ShaderProgram::TexturedLightmap {
            if let Some(lightmap) = material_def.textures().first() {
                self.scaled_texture(lightmap, material_def.params().intensity * 1.5);
            }
            for texture in material_def.textures().iter().skip(1) {
                self.texture(texture);
            }
        } else {
            for texture in material_def.textures() {
                self.texture(texture);
            }
        }
        RenderObjectHandle::from_ps2(Rc::new(Ps2RenderObject::new(
            vertices,
            indices,
            material_def.clone(),
        )))
    }

    fn create_rendering_component(&self, objects: Vec<RenderObjectHandle>) -> RenderingComponent {
        let mut component = RenderingComponent::new();
        for object in objects {
            component.push_render_object(object);
        }
        component
    }

    fn create_video_player(&self) -> Box<VideoPlayer> {
        Box::new(VideoPlayer::new())
    }

    fn create_render_target(&self, width: u32, height: u32) -> Box<dyn RenderTarget> {
        Box::new(Ps2RenderTarget { width, height })
    }
}

impl Ps2ComponentFactory {
    fn texture(&self, def: &TextureDef) -> Rc<Ps2Texture> {
        if let Some(texture) = self.textures.borrow().get(def.cache_key()).cloned() {
            return texture;
        }
        let texture = Rc::new(Ps2Texture::from_def(def));
        self.textures
            .borrow_mut()
            .insert(def.cache_key().to_string(), texture.clone());
        texture
    }

    fn scaled_texture(&self, def: &TextureDef, scale: f32) -> Rc<Ps2Texture> {
        let cache_key = format!("{}:{}", def.cache_key(), scale.to_bits());
        if let Some(texture) = self.textures.borrow().get(&cache_key).cloned() {
            return texture;
        }
        let texture = Rc::new(Ps2Texture::from_def_scaled(def, scale));
        self.textures
            .borrow_mut()
            .insert(cache_key, texture.clone());
        texture
    }
}

impl Ps2RenderingEngine {
    unsafe fn render_ui(&self, frame: ImguiFrame) {
        if !frame.frame_begun {
            return;
        }
        let data = unsafe {
            imgui::sys::igRender();
            &*(imgui::sys::igGetDrawData() as *mut DrawData)
        };
        if data.total_idx_count == 0 || data.display_size[0] <= 0.0 || data.display_size[1] <= 0.0 {
            return;
        }
        let display_pos = data.display_pos;
        let display_size = data.display_size;
        let framebuffer_width = (display_size[0] * data.framebuffer_scale[0]) as i32;
        let framebuffer_height = (display_size[1] * data.framebuffer_scale[1]) as i32;
        glViewport(0, 0, framebuffer_width, framebuffer_height);
        glMatrixMode(GL_PROJECTION);
        glLoadIdentity();
        glOrthof(
            display_pos[0],
            display_pos[0] + display_size[0],
            display_pos[1] + display_size[1],
            display_pos[1],
            -1.0,
            1.0,
        );
        glMatrixMode(GL_MODELVIEW);
        glLoadIdentity();
        glDisable(GL_DEPTH_TEST);
        glDepthMask(false as GLboolean);
        glDisable(GL_ALPHA_TEST);
        glEnable(GL_BLEND);
        glBlendFunc(GL_SRC_ALPHA, GL_ONE_MINUS_SRC_ALPHA);
        glColor4f(1.0, 1.0, 1.0, 1.0);
        glEnable(GL_SCISSOR_TEST);
        glEnable(GL_TEXTURE_2D);
        glTexEnvf(GL_TEXTURE_ENV, GL_TEXTURE_ENV_MODE, GL_MODULATE as f32);
        glEnableClientState(GL_VERTEX_ARRAY);
        glEnableClientState(GL_TEXTURE_COORD_ARRAY);
        glEnableClientState(GL_COLOR_ARRAY);
        glDisableClientState(GL_NORMAL_ARRAY);
        glBindBuffer(GL_ARRAY_BUFFER, 0);
        glBindBuffer(GL_ELEMENT_ARRAY_BUFFER, 0);

        for draw_list in data.draw_lists() {
            let vertices = draw_list.vtx_buffer();
            let indices = draw_list.idx_buffer();
            if vertices.is_empty() || indices.is_empty() {
                continue;
            }
            let stride = std::mem::size_of_val(&vertices[0]) as GLsizei;

            for command in draw_list.commands() {
                let DrawCmd::Elements { count, cmd_params } = command else {
                    continue;
                };
                if count == 0 || cmd_params.vtx_offset >= vertices.len() {
                    continue;
                }
                let command_vertices = vertices.as_ptr().add(cmd_params.vtx_offset);
                glVertexPointer(2, GL_FLOAT, stride, command_vertices.cast());
                glTexCoordPointer(2, GL_FLOAT, stride, command_vertices.byte_add(8).cast());
                glColorPointer(
                    4,
                    GL_UNSIGNED_BYTE,
                    stride,
                    command_vertices.byte_add(16).cast(),
                );
                let clip_x = (cmd_params.clip_rect[0] - display_pos[0]) * data.framebuffer_scale[0];
                let clip_y = (cmd_params.clip_rect[3] - display_pos[1]) * data.framebuffer_scale[1];
                let clip_w =
                    (cmd_params.clip_rect[2] - cmd_params.clip_rect[0]) * data.framebuffer_scale[0];
                let clip_h =
                    (cmd_params.clip_rect[3] - cmd_params.clip_rect[1]) * data.framebuffer_scale[1];
                if clip_w <= 0.0 || clip_h <= 0.0 {
                    continue;
                }
                glScissor(
                    clip_x.max(0.0) as GLint,
                    framebuffer_height - clip_y as GLint,
                    clip_w.min(framebuffer_width as f32) as GLsizei,
                    clip_h.min(framebuffer_height as f32) as GLsizei,
                );
                let texture_id = cmd_params.texture_id.id() as GLuint;
                if texture_id == 0 {
                    glDisable(GL_TEXTURE_2D);
                } else {
                    glEnable(GL_TEXTURE_2D);
                    glBindTexture(GL_TEXTURE_2D, texture_id);
                }
                glDrawElements(
                    GL_TRIANGLES,
                    count as GLsizei,
                    GL_UNSIGNED_SHORT,
                    indices.as_ptr().add(cmd_params.idx_offset).cast(),
                );
            }
        }

        glDisable(GL_SCISSOR_TEST);
        glDepthMask(true as GLboolean);
        glEnable(GL_DEPTH_TEST);
    }
}

#[derive(Clone, Default)]
struct Ps2Texture {
    width: u32,
    height: u32,
    id: GLuint,
}

impl Ps2Texture {
    fn from_def(def: &TextureDef) -> Self {
        let Some(image) = def.take_image() else {
            return Self::default();
        };
        Self::upload_rgba(
            image.as_raw(),
            image.width(),
            image.width(),
            image.height(),
            64,
        )
    }

    fn from_def_scaled(def: &TextureDef, scale: f32) -> Self {
        let Some(mut image) = def.take_image() else {
            return Self::default();
        };
        for pixel in image.pixels_mut() {
            for channel in 0..3 {
                pixel.0[channel] = (f32::from(pixel.0[channel]) * scale).min(255.0) as u8;
            }
        }
        Self::upload_rgba(
            image.as_raw(),
            image.width(),
            image.width(),
            image.height(),
            64,
        )
    }

    fn upload_rgba(
        buffer: &[u8],
        row_length: u32,
        width: u32,
        height: u32,
        max_extent: u32,
    ) -> Self {
        let mut id = 0;
        let row_length = if row_length == 0 { width } else { row_length };
        unsafe {
            glGenTextures(1, &mut id);
            glBindTexture(GL_TEXTURE_2D, id);
            glPixelStorei(GL_UNPACK_ALIGNMENT, 1);
            if width > max_extent || height > max_extent {
                let (upload_width, upload_height, rgba) =
                    reduce_rgba(buffer, row_length, width, height, max_extent);
                glTexImage2D(
                    GL_TEXTURE_2D,
                    0,
                    GL_RGBA as GLint,
                    upload_width as i32,
                    upload_height as i32,
                    0,
                    GL_RGBA,
                    GL_UNSIGNED_BYTE,
                    rgba.as_ptr().cast(),
                );
            } else if row_length == width {
                glTexImage2D(
                    GL_TEXTURE_2D,
                    0,
                    GL_RGBA as GLint,
                    width as i32,
                    height as i32,
                    0,
                    GL_RGBA,
                    GL_UNSIGNED_BYTE,
                    buffer.as_ptr().cast(),
                );
            } else {
                let mut packed = Vec::with_capacity((width * height * 4) as usize);
                let row_bytes = row_length as usize * 4;
                for row in 0..height as usize {
                    let start = row * row_bytes;
                    packed.extend_from_slice(&buffer[start..start + width as usize * 4]);
                }
                glTexImage2D(
                    GL_TEXTURE_2D,
                    0,
                    GL_RGBA as GLint,
                    width as i32,
                    height as i32,
                    0,
                    GL_RGBA,
                    GL_UNSIGNED_BYTE,
                    packed.as_ptr().cast(),
                );
            }
            glTexParameterf(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_NEAREST as f32);
            glTexParameterf(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_NEAREST as f32);
            glTexParameterf(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE as f32);
            glTexParameterf(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE as f32);
        }
        Self { width, height, id }
    }
}

fn reduce_rgba(
    buffer: &[u8],
    row_length: u32,
    width: u32,
    height: u32,
    max_extent: u32,
) -> (u32, u32, Vec<u8>) {
    let (mut upload_width, mut upload_height) = (width, height);
    while upload_width > max_extent || upload_height > max_extent {
        upload_width = (upload_width / 2).max(1);
        upload_height = (upload_height / 2).max(1);
    }

    let mut rgba = Vec::with_capacity(upload_width as usize * upload_height as usize * 4);
    let row_bytes = row_length as usize * 4;
    for y in 0..upload_height as usize {
        let source_y = ((y * height as usize) / upload_height as usize).min(height as usize - 1);
        for x in 0..upload_width as usize {
            let source_x = ((x * width as usize) / upload_width as usize).min(width as usize - 1);
            let offset = source_y * row_bytes + source_x * 4;
            rgba.extend_from_slice(&buffer[offset..offset + 4]);
        }
    }
    (upload_width, upload_height, rgba)
}

impl Texture for Ps2Texture {
    fn width(&self) -> u32 {
        self.width
    }

    fn height(&self) -> u32 {
        self.height
    }
}

pub struct Ps2RenderObject {
    vertices: RefCell<VertexBuffer>,
    indices: Vec<u16>,
    material: MaterialDef,
    aabb: Option<([f32; 3], [f32; 3])>,
}

impl Ps2RenderObject {
    fn new(vertices: VertexBuffer, indices: Vec<u32>, material: MaterialDef) -> Self {
        let aabb = if let Some(offset) = vertices.layout().get_offset(VertexComponents::POSITION) {
            let stride = vertices.layout().size();
            let mut min = [f32::INFINITY; 3];
            let mut max = [f32::NEG_INFINITY; 3];
            for vertex in vertices.data().chunks_exact(stride) {
                for axis in 0..3 {
                    let start = offset + axis * 4;
                    let value = f32::from_ne_bytes(vertex[start..start + 4].try_into().unwrap());
                    min[axis] = min[axis].min(value);
                    max[axis] = max[axis].max(value);
                }
            }
            Some((min, max))
        } else {
            None
        };
        let indices = indices
            .into_iter()
            .map(|index| u16::try_from(index).expect("PS2 render object exceeds 65535 vertices"))
            .collect();
        Self {
            vertices: RefCell::new(vertices),
            indices,
            material,
            aabb,
        }
    }

    unsafe fn draw(&self, view: Mat44, model: &Mat44, factory: &Ps2ComponentFactory) {
        configure_material(&self.material);
        let is_lightmapped = self.material.program() == super::ShaderProgram::TexturedLightmap;
        let texture_def = if is_lightmapped {
            self.material.textures().get(1)
        } else {
            self.material.textures().first()
        };
        if let Some(texture_def) = texture_def {
            let texture = factory.texture(texture_def);
            glEnable(GL_TEXTURE_2D);
            glBindTexture(GL_TEXTURE_2D, texture.id);
            glTexEnvf(GL_TEXTURE_ENV, GL_TEXTURE_ENV_MODE, GL_REPLACE as f32);
        } else {
            glDisable(GL_TEXTURE_2D);
        }
        glColor4f(1.0, 1.0, 1.0, 1.0);
        let vertices = self.vertices.borrow();
        let stride = vertices.layout().size() as GLsizei;
        glMatrixMode(GL_MODELVIEW);
        let model = gl_column_major(model);
        glLoadMatrixf(view.floats().as_ptr().cast());
        glMultMatrixf(model.floats().as_ptr().cast());
        glBindBuffer(GL_ARRAY_BUFFER, 0);
        glEnableClientState(GL_VERTEX_ARRAY);
        glVertexPointer(
            3,
            GL_FLOAT,
            stride,
            vertices
                .data()
                .as_ptr()
                .add(
                    vertices
                        .layout()
                        .get_offset(VertexComponents::POSITION)
                        .unwrap_or(0),
                )
                .cast(),
        );
        if let Some(offset) = vertices.layout().get_offset(VertexComponents::NORMAL) {
            glEnableClientState(GL_NORMAL_ARRAY);
            glNormalPointer(
                GL_FLOAT,
                stride,
                vertices.data().as_ptr().add(offset).cast(),
            );
        } else {
            glDisableClientState(GL_NORMAL_ARRAY);
        }

        if let Some(offset) = vertices.layout().get_offset(VertexComponents::TEXCOORD) {
            glEnableClientState(GL_TEXTURE_COORD_ARRAY);
            glTexCoordPointer(
                2,
                GL_FLOAT,
                stride,
                vertices.data().as_ptr().add(offset).cast(),
            );
        } else {
            glDisableClientState(GL_TEXTURE_COORD_ARRAY);
        }
        glDisableClientState(GL_COLOR_ARRAY);
        glBindBuffer(GL_ELEMENT_ARRAY_BUFFER, 0);
        glDrawElements(
            GL_TRIANGLES,
            self.indices.len() as GLsizei,
            GL_UNSIGNED_SHORT,
            self.indices.as_ptr().cast(),
        );

        if is_lightmapped
            && self.material.blend() == BlendMode::Opaque
            && self.material.textures().len() > 1
        {
            let lightmap = factory.scaled_texture(
                &self.material.textures()[0],
                self.material.params().intensity * 1.5,
            );
            let Some(lightmap_uv_offset) =
                vertices.layout().get_offset(VertexComponents::TEXCOORD2)
            else {
                return;
            };
            glBindTexture(GL_TEXTURE_2D, lightmap.id);
            glTexCoordPointer(
                2,
                GL_FLOAT,
                stride,
                vertices.data().as_ptr().add(lightmap_uv_offset).cast(),
            );
            glEnable(GL_BLEND);
            glBlendFunc(GL_ZERO, GL_SRC_COLOR);
            glDisable(GL_ALPHA_TEST);
            glDepthMask(GL_FALSE);
            glDepthFunc(GL_LEQUAL);
            glDrawElements(
                GL_TRIANGLES,
                self.indices.len() as GLsizei,
                GL_UNSIGNED_SHORT,
                self.indices.as_ptr().cast(),
            );
            glDepthFunc(GL_LESS);
        }
    }
}

impl RenderObject for Ps2RenderObject {
    fn update_vertices(&self, updater: &dyn Fn(RefMut<VertexBuffer>)) {
        updater(self.vertices.borrow_mut());
    }

    fn local_centroid(&self) -> [f32; 3] {
        self.aabb.map_or([0.0; 3], |(min, max)| {
            [
                (min[0] + max[0]) * 0.5,
                (min[1] + max[1]) * 0.5,
                (min[2] + max[2]) * 0.5,
            ]
        })
    }

    fn local_aabb(&self) -> Option<([f32; 3], [f32; 3])> {
        self.aabb
    }

    fn material_debug_name(&self) -> Option<&str> {
        None
    }
}

unsafe fn configure_material(material: &MaterialDef) {
    match material.depth() {
        DepthMode::TestWrite => {
            glEnable(GL_DEPTH_TEST);
            glDepthMask(GL_TRUE);
        }
        DepthMode::TestOnly => {
            glEnable(GL_DEPTH_TEST);
            glDepthMask(GL_FALSE);
        }
        DepthMode::Disabled => {
            glDisable(GL_DEPTH_TEST);
            glDepthMask(GL_FALSE);
        }
    }
    match material.blend() {
        BlendMode::Opaque | BlendMode::AlphaTest => {
            glDisable(GL_BLEND);
            if material.blend() == BlendMode::AlphaTest {
                glEnable(GL_ALPHA_TEST);
                glAlphaFunc(GL_GEQUAL, material.params().alpha_ref);
            } else {
                glDisable(GL_ALPHA_TEST);
            }
        }
        BlendMode::AlphaBlend => {
            glDisable(GL_ALPHA_TEST);
            glEnable(GL_BLEND);
            glBlendFunc(GL_ONE, GL_ONE_MINUS_SRC_ALPHA);
        }
        BlendMode::Additive => {
            glDisable(GL_ALPHA_TEST);
            glEnable(GL_BLEND);
            glBlendFunc(GL_ONE, GL_ONE);
        }
        BlendMode::Multiply => {
            glDisable(GL_ALPHA_TEST);
            glEnable(GL_BLEND);
            glBlendFunc(GL_DST_COLOR, GL_ZERO);
        }
    }
    match material.cull() {
        CullMode::None | CullMode::Back | CullMode::Front => glDisable(GL_CULL_FACE),
    }
}

struct Ps2RenderTarget {
    width: u32,
    height: u32,
}

impl RenderTarget for Ps2RenderTarget {
    fn extent(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    fn resize(&mut self, width: u32, height: u32) {
        self.width = width;
        self.height = height;
    }

    fn imgui_texture_id(&self) -> u64 {
        0
    }
}
