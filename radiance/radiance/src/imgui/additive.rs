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
    static INLINE_IMAGES: RefCell<Vec<OverlayImage>> = const { RefCell::new(Vec::new()) };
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

pub(crate) fn take_inline_images() -> Vec<OverlayImage> {
    INLINE_IMAGES.with(|images| std::mem::take(&mut *images.borrow_mut()))
}

pub(super) fn add_inline_image(layer: super::PositionedDrawLayer, image: OverlayImage) {
    let index = INLINE_IMAGES.with(|images| {
        let mut images = images.borrow_mut();
        images.push(image);
        images.len() - 1
    });
    // ImGui sorts draw lists and table channels after submission. The callback
    // is a marker in that final order; its data is an index, not a pointer.
    unsafe {
        imgui::sys::ImDrawList_AddCallback(
            layer.raw_draw_list(),
            Some(inline_image_marker),
            std::ptr::without_provenance_mut(index + 1),
        );
    }
}

unsafe extern "C" fn inline_image_marker(
    _: *const imgui::sys::ImDrawList,
    _: *const imgui::sys::ImDrawCmd,
) {
    log::warn!("inline UI blend command executed by an unsupported renderer");
}

#[cfg(not(vita))]
pub(crate) unsafe fn inline_image_command(
    callback: unsafe extern "C" fn(*const imgui::sys::ImDrawList, *const imgui::sys::ImDrawCmd),
    command: *const imgui::sys::ImDrawCmd,
) -> Option<(usize, [f32; 4])> {
    // The command comes from the active frame's DrawData and outlives this read.
    let marker: unsafe extern "C" fn(*const imgui::sys::ImDrawList, *const imgui::sys::ImDrawCmd) =
        inline_image_marker;
    if std::ptr::fn_addr_eq(callback, marker) {
        let command = unsafe { &*command };
        let index = command.UserCallbackData.addr().checked_sub(1)?;
        let clip = command.ClipRect;
        Some((index, [clip.x, clip.y, clip.z, clip.w]))
    } else {
        None
    }
}
