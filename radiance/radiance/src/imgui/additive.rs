use std::cell::RefCell;

#[derive(Clone, Copy, Debug)]
pub struct OverlayImage {
    pub texture: imgui::TextureId,
    pub rect: [f32; 4],
    pub uv: [f32; 4],
    pub color: [f32; 4],
    pub rotation: f32,
    pub blend: OverlayBlend,
}

#[derive(Clone, Copy, Debug)]
pub enum OverlayBlend {
    Additive,
    Alpha,
    Cutout(f32),
}

thread_local! {
    static IMAGES: RefCell<Vec<OverlayImage>> = const { RefCell::new(Vec::new()) };
}

pub fn add_image(image: OverlayImage) {
    IMAGES.with(|images| images.borrow_mut().push(image));
}

pub fn take_images() -> Vec<OverlayImage> {
    IMAGES.with(|images| std::mem::take(&mut *images.borrow_mut()))
}
