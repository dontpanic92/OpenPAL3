use std::{
    cell::{RefCell, RefMut},
    collections::HashMap,
    ptr::{null, null_mut},
    rc::Rc,
};

use crosscom::ComRc;
use imgui::TextureId;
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
            glClear(GL_COLOR_BUFFER_BIT | GL_DEPTH_BUFFER_BIT);
        }
    }

    fn end_frame(&mut self) {}

    fn render(
        &mut self,
        scene: Option<ComRc<IScene>>,
        _viewport: Viewport,
        _ui_frame: ImguiFrame,
    ) {
        unsafe {
            if let Some(scene) = scene {
                let camera = scene.camera();
                let view = Mat44::inversed(camera.transform().matrix());
                let projection = Mat44::transposed(camera.projection_matrix());
                let view = Mat44::transposed(&view);
                glMatrixMode(GL_PROJECTION);
                glLoadMatrixf(projection.floats().as_ptr().cast());
                glMatrixMode(GL_MODELVIEW);

                for entity in scene.visible_entities() {
                    let Some(component) = entity.get_rendering_component() else {
                        continue;
                    };
                    let model = *entity.world_transform().matrix();
                    for object in component.ps2_render_objects() {
                        object.draw(&view, &model, &self.factory);
                    }
                }
            }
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
}

impl Drop for Ps2RenderingEngine {
    fn drop(&mut self) {}
}

#[derive(Default)]
struct Ps2ComponentFactory {
    textures: RefCell<HashMap<String, Rc<Ps2Texture>>>,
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
        let texture = Ps2Texture::upload_rgba(buffer, row_length, width, height);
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
        Self::upload_rgba(image.as_raw(), image.width(), image.width(), image.height())
    }

    fn upload_rgba(buffer: &[u8], row_length: u32, width: u32, height: u32) -> Self {
        let mut id = 0;
        let row_length = if row_length == 0 { width } else { row_length };
        unsafe {
            glGenTextures(1, &mut id);
            glBindTexture(GL_TEXTURE_2D, id);
            glPixelStorei(GL_UNPACK_ALIGNMENT, 1);
            if row_length == width {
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
            glTexParameterf(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR as f32);
            glTexParameterf(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR as f32);
            glTexParameterf(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_REPEAT as f32);
            glTexParameterf(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_REPEAT as f32);
        }
        Self { width, height, id }
    }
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

    unsafe fn draw(
        &self,
        view: &Mat44,
        model: &Mat44,
        factory: &Ps2ComponentFactory,
    ) {
        configure_material(&self.material);
        if let Some(texture_def) = self.material.textures().first() {
            let texture = factory.texture(texture_def);
            glEnable(GL_TEXTURE_2D);
            glBindTexture(GL_TEXTURE_2D, texture.id);
        } else {
            glDisable(GL_TEXTURE_2D);
        }

        let vertices = self.vertices.borrow();
        let stride = vertices.layout().size() as GLsizei;
        glMatrixMode(GL_MODELVIEW);
        let model = Mat44::transposed(model);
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
                .add(vertices.layout().get_offset(VertexComponents::POSITION).unwrap_or(0))
                .cast(),
        );
        if let Some(offset) = vertices.layout().get_offset(VertexComponents::NORMAL) {
            glEnableClientState(GL_NORMAL_ARRAY);
            glNormalPointer(GL_FLOAT, stride, vertices.data().as_ptr().add(offset).cast());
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
    }
}

impl RenderObject for Ps2RenderObject {
    fn update_vertices(&self, updater: &dyn Fn(RefMut<VertexBuffer>)) {
        updater(self.vertices.borrow_mut());
    }

    fn local_centroid(&self) -> [f32; 3] {
        self.aabb.map_or([0.0; 3], |(min, max)| [
            (min[0] + max[0]) * 0.5,
            (min[1] + max[1]) * 0.5,
            (min[2] + max[2]) * 0.5,
        ])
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
            glBlendFunc(GL_SRC_ALPHA, GL_ONE_MINUS_SRC_ALPHA);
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
