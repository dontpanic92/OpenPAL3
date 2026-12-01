use std::{
    cell::{RefCell, RefMut},
    rc::Rc,
};

use imgui::TextureId;

use super::{
    ComponentFactory, MaterialDef, RenderObject, RenderObjectHandle, RenderTarget,
    RenderingComponent, RenderingEngine, Texture, TextureDef, VertexBuffer, VideoPlayer,
};
use crate::{comdef::IScene, imgui::ImguiFrame, scene::Viewport};
use crosscom::ComRc;

pub struct Ps2RenderingEngine {
    factory: Rc<Ps2ComponentFactory>,
}

impl Ps2RenderingEngine {
    pub fn new() -> Self {
        Self {
            factory: Rc::new(Ps2ComponentFactory),
        }
    }
}

impl RenderingEngine for Ps2RenderingEngine {
    fn begin_frame(&mut self) {}

    fn end_frame(&mut self) {}

    fn render(
        &mut self,
        _scene: Option<ComRc<IScene>>,
        _viewport: Viewport,
        _ui_frame: ImguiFrame,
    ) {
    }

    fn view_extent(&self) -> (u32, u32) {
        (640, 448)
    }

    fn component_factory(&self) -> Rc<dyn ComponentFactory> {
        self.factory.clone()
    }

    fn render_scene_to_target(&mut self, _scene: ComRc<IScene>, _target: &mut dyn RenderTarget) {}
}

struct Ps2ComponentFactory;

impl ComponentFactory for Ps2ComponentFactory {
    fn create_texture(&self, _texture_def: &TextureDef) -> Box<dyn Texture> {
        Box::new(Ps2Texture::default())
    }

    fn create_imgui_texture(
        &self,
        _buffer: &[u8],
        _row_length: u32,
        width: u32,
        height: u32,
        _texture_id: Option<TextureId>,
    ) -> (Box<dyn Texture>, TextureId) {
        (
            Box::new(Ps2Texture { width, height }),
            TextureId::new(0),
        )
    }

    fn remove_imgui_texture(&self, _texture_id: Option<TextureId>) {}

    fn create_render_object(
        &self,
        vertices: VertexBuffer,
        _indices: Vec<u32>,
        _material_def: &MaterialDef,
        _host_dynamic: bool,
    ) -> RenderObjectHandle {
        RenderObjectHandle::from_dyn(Rc::new(Ps2RenderObject {
            vertices: RefCell::new(vertices),
        }))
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

#[derive(Default)]
struct Ps2Texture {
    width: u32,
    height: u32,
}

impl Texture for Ps2Texture {
    fn width(&self) -> u32 {
        self.width
    }

    fn height(&self) -> u32 {
        self.height
    }
}

struct Ps2RenderObject {
    vertices: RefCell<VertexBuffer>,
}

impl RenderObject for Ps2RenderObject {
    fn update_vertices(&self, updater: &dyn Fn(RefMut<VertexBuffer>)) {
        updater(self.vertices.borrow_mut());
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
