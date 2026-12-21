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
pub enum OverlayBlend<T = imgui::TextureId> {
    Additive,
    Alpha,
    Cutout(f32),
    Dissolve {
        threshold: f32,
        mask: Option<OverlayMask<T>>,
    },
}

#[derive(Clone, Copy, Debug)]
pub struct OverlayMask<T> {
    pub texture: T,
    pub uv: [f32; 4],
}

impl<T: Copy> OverlayBlend<T> {
    pub fn mask(self) -> Option<OverlayMask<T>> {
        match self {
            Self::Dissolve { mask, .. } => mask,
            _ => None,
        }
    }
}

thread_local! {
    static IMAGES: RefCell<[Vec<OverlayImage>; 2]> = const { RefCell::new([Vec::new(), Vec::new()]) };
}

pub fn add_image(image: OverlayImage) {
    IMAGES.with(|images| images.borrow_mut()[1].push(image));
}

pub fn add_background_image(image: OverlayImage) {
    IMAGES.with(|images| images.borrow_mut()[0].push(image));
}

pub fn take_images() -> [Vec<OverlayImage>; 2] {
    IMAGES.with(|images| std::mem::take(&mut *images.borrow_mut()))
}
