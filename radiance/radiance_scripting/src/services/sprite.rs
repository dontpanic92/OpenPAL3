//! Generic UI sprite layer — the engine-level, game-agnostic
//! replacement for per-screen Rust "scene" objects.
//!
//! - [`SpriteService`] (`ISpriteService`) is a loader bound to a single
//!   vfs (e.g. a game's mounted `.cpk`). It decodes images and uploads
//!   them to the shared [`ImguiTextureCache`], handing back opaque
//!   handles.
//! - [`AtlasPage`] (`IAtlasPage`) is one uploaded texture page; its
//!   `sprite(x,y,w,h)` carves [`Sprite`] sub-rects from it.
//! - [`Sprite`] (`ISprite`) is the leaf handle a script caches once
//!   (`com_id` + size + UV) and feeds to `IUiHost.image_rect`/`image_uv`
//!   every frame.
//!
//! Lifetime: the uploaded page's com_id lives in an [`AtlasPageInner`]
//! shared (via `Rc`) by the page handle and every sprite it mints. When
//! the last of them drops, `AtlasPageInner::drop` pushes the com_id onto
//! the cache's `pending_forgets` sink, which the cache releases through
//! its **frame-gated deletion queue** (after `DELETION_GRACE_FRAMES`
//! presented frames) — so a handle dropped mid-frame never frees a
//! texture the GPU is still sampling.

use std::cell::RefCell;
use std::io::{BufReader, Read};
use std::rc::Rc;

use crosscom::ComRc;
use mini_fs::{MiniFs, StoreExt};

use crate::comdef::services::{
    IAtlasPage, IAtlasPageImpl, ISprite, ISpriteImpl, ISpriteService, ISpriteServiceImpl,
};
use crate::services::texture_cache::{ImguiTextureCache, next_handle_com_id};

/// Shared backing of an uploaded texture page. Holds the cache com_id
/// and releases it (frame-gated) when the last owner — the `AtlasPage`
/// handle plus every `Sprite` carved from it — drops.
struct AtlasPageInner {
    com_id: i64,
    width: i32,
    height: i32,
    upload_width: i32,
    upload_height: i32,
    pending_forgets: Rc<RefCell<Vec<i64>>>,
}

impl Drop for AtlasPageInner {
    fn drop(&mut self) {
        self.pending_forgets.borrow_mut().push(self.com_id);
    }
}

/// `ISprite` — a (possibly sub-rect) view onto an uploaded page. Holds a
/// strong `Rc` to the page so the page stays uploaded for the sprite's
/// lifetime.
pub struct Sprite {
    page: Rc<AtlasPageInner>,
    width: i32,
    height: i32,
    u0: f32,
    v0: f32,
    u1: f32,
    v1: f32,
}

/// Queues CPU images without borrowing the frame's already-borrowed texture cache.
#[derive(Clone)]
pub struct SpriteUploader {
    pixels: super::texture_cache::PixelUploadQueue,
    forgets: Rc<RefCell<Vec<i64>>>,
}

impl SpriteUploader {
    pub fn new(cache: &ImguiTextureCache) -> Self {
        Self {
            pixels: cache.pending_pixels_sink(),
            forgets: cache.pending_forgets_sink(),
        }
    }

    pub fn upload(&self, rgba: Vec<u8>, width: u32, height: u32) -> Option<ComRc<ISprite>> {
        if width == 0
            || height == 0
            || width > i32::MAX as u32
            || height > i32::MAX as u32
            || u64::from(width)
                .checked_mul(u64::from(height))
                .and_then(|n| n.checked_mul(4))
                != Some(rgba.len() as u64)
        {
            return None;
        }
        let com_id = next_handle_com_id();
        self.pixels.borrow_mut().push((com_id, rgba, width, height));
        Some(Sprite::create(
            Rc::new(AtlasPageInner {
                com_id,
                width: width as i32,
                height: height as i32,
                upload_width: width as i32,
                upload_height: height as i32,
                pending_forgets: self.forgets.clone(),
            }),
            width as i32,
            height as i32,
            0.,
            0.,
            1.,
            1.,
        ))
    }
}

ComObject_Sprite!(super::Sprite);

impl Sprite {
    fn create(
        page: Rc<AtlasPageInner>,
        width: i32,
        height: i32,
        u0: f32,
        v0: f32,
        u1: f32,
        v1: f32,
    ) -> ComRc<ISprite> {
        ComRc::from_object(Self {
            page,
            width,
            height,
            u0,
            v0,
            u1,
            v1,
        })
    }
}

impl ISpriteImpl for Sprite {
    fn com_id(&self) -> i32 {
        self.page.com_id as i32
    }
    fn width(&self) -> i32 {
        self.width
    }
    fn height(&self) -> i32 {
        self.height
    }
    fn u0(&self) -> f32 {
        self.u0
    }
    fn v0(&self) -> f32 {
        self.v0
    }
    fn u1(&self) -> f32 {
        self.u1
    }
    fn v1(&self) -> f32 {
        self.v1
    }
}

/// `IAtlasPage` — an uploaded texture page sprites are carved from.
pub struct AtlasPage {
    inner: Rc<AtlasPageInner>,
}

ComObject_AtlasPage!(super::AtlasPage);

impl AtlasPage {
    fn from_inner(inner: Rc<AtlasPageInner>) -> ComRc<IAtlasPage> {
        ComRc::from_object(Self { inner })
    }
}

impl IAtlasPageImpl for AtlasPage {
    fn width(&self) -> i32 {
        self.inner.width
    }
    fn height(&self) -> i32 {
        self.inner.height
    }

    fn sprite(&self, x: i32, y: i32, w: i32, h: i32) -> ComRc<ISprite> {
        let (u0, v0, u1, v1) = sub_rect_uv(
            self.inner.width,
            self.inner.height,
            self.inner.upload_width,
            self.inner.upload_height,
            x,
            y,
            w,
            h,
        );
        Sprite::create(self.inner.clone(), w.max(0), h.max(0), u0, v0, u1, v1)
    }

    fn whole(&self) -> ComRc<ISprite> {
        // Whole-page sprite: full [0,1] UV with NO half-texel inset (no
        // neighbouring sub-rect to bleed from), so single full images
        // render edge-to-edge.
        Sprite::create(
            self.inner.clone(),
            self.inner.width,
            self.inner.height,
            0.0,
            0.0,
            1.0,
            1.0,
        )
    }
}

/// `ISpriteService` — vfs-bound loader. Decodes + uploads images into the
/// shared texture cache and wraps them as sprite handles.
pub struct SpriteService {
    vfs: Rc<MiniFs>,
    cache: Rc<RefCell<ImguiTextureCache>>,
}

ComObject_SpriteService!(super::SpriteService);

impl SpriteService {
    pub fn create(vfs: Rc<MiniFs>, cache: Rc<RefCell<ImguiTextureCache>>) -> ComRc<ISpriteService> {
        ComRc::from_object(Self { vfs, cache })
    }

    fn decode(&self, path: &str) -> Option<image::DynamicImage> {
        let format = image::ImageFormat::from_path(path).ok();
        if let Some(format) = format {
            let file = self.vfs.open(path).ok()?;
            if format == image::ImageFormat::Tga {
                if let Some(bytes) = file.into_bytes() {
                    if let Some(image) = decode_uncompressed_rgba_tga(bytes) {
                        return Some(image);
                    }
                }
            } else if let Ok(image) = image::load(BufReader::new(file), format) {
                return Some(image);
            }
            return self
                .vfs
                .open(path)
                .ok()
                .and_then(|file| image::load(BufReader::new(file), image::ImageFormat::Tga).ok());
        }

        let file = self.vfs.open(path).ok()?;
        let mut bytes = Vec::new();
        BufReader::new(file).read_to_end(&mut bytes).ok()?;
        image::load_from_memory(&bytes)
            .or_else(|_| image::load_from_memory_with_format(&bytes, image::ImageFormat::Tga))
            .ok()
    }

    /// Read + decode + upload `path`, returning the shared page backing.
    /// Decoding mirrors the rest of the loaders: `image::load_from_memory`
    /// with a headerless-TGA fallback, plus the D3D9 bottom-up `.dds`
    /// vertical flip.
    fn upload(&self, path: &str) -> Option<Rc<AtlasPageInner>> {
        let dyn_image = match self.decode(path) {
            Some(image) => image,
            None => {
                log::warn!("SpriteService: cannot read {}", path);
                return None;
            }
        };
        let mut dyn_image = dyn_image;
        if path.to_ascii_lowercase().ends_with(".dds") {
            image::imageops::flip_vertical_in_place(&mut dyn_image);
        }
        let rgba = dyn_image.into_rgba8();
        let (w, h) = rgba.dimensions();
        let pixels = rgba.into_raw();
        let (upload_pixels, upload_w, upload_h) = {
            #[cfg(target_os = "ps2")]
            {
                downsample_ps2_ui(path, pixels.as_slice(), w, h)
            }
            #[cfg(not(target_os = "ps2"))]
            {
                (pixels, w, h)
            }
        };
        let com_id = next_handle_com_id();
        let pending_forgets = {
            let mut cache = self.cache.borrow_mut();
            if cache
                .upload_pixels(com_id, &upload_pixels, upload_w, upload_h)
                .is_none()
            {
                log::warn!("SpriteService: {} upload failed (com_id={})", path, com_id);
                return None;
            }
            cache.pending_forgets_sink()
        };
        Some(Rc::new(AtlasPageInner {
            com_id,
            width: w as i32,
            height: h as i32,
            upload_width: upload_w as i32,
            upload_height: upload_h as i32,
            pending_forgets,
        }))
    }
}

impl ISpriteServiceImpl for SpriteService {
    fn load_sprite(&self, vfs_path: &str) -> Option<ComRc<ISprite>> {
        let inner = self.upload(vfs_path)?;
        Some(Sprite::create(
            inner.clone(),
            inner.width,
            inner.height,
            0.0,
            0.0,
            1.0,
            1.0,
        ))
    }

    fn load_atlas_page(&self, vfs_path: &str) -> Option<ComRc<IAtlasPage>> {
        let inner = self.upload(vfs_path)?;
        Some(AtlasPage::from_inner(inner))
    }
}

fn decode_uncompressed_rgba_tga(mut bytes: Vec<u8>) -> Option<image::DynamicImage> {
    let header = bytes.get(..18)?;
    if header[1] != 0 || header[2] != 2 || header[7] % 8 != 0 {
        return None;
    }
    let width = u32::from(u16::from_le_bytes([header[12], header[13]]));
    let height = u32::from(u16::from_le_bytes([header[14], header[15]]));
    let id_len = usize::from(header[0]);
    let color_map_len = usize::from(u16::from_le_bytes([header[5], header[6]]));
    let descriptor = header[17];
    let bits_per_pixel = header[16];
    let color_map_size = color_map_len.checked_mul(usize::from(header[7]))? / 8;
    if bits_per_pixel != 32 || width == 0 || height == 0 {
        return None;
    }
    let pixels_len = (width as usize)
        .checked_mul(height as usize)?
        .checked_mul(4)?;
    let data_start = 18usize.checked_add(id_len)?.checked_add(color_map_size)?;
    let data_end = data_start.checked_add(pixels_len)?;
    if data_end > bytes.len() {
        return None;
    }
    bytes.copy_within(data_start..data_end, 0);
    bytes.truncate(pixels_len);

    let row_len = width as usize * 4;
    if descriptor & 0x20 == 0 {
        for y in 0..height as usize / 2 {
            let top = y * row_len;
            let bottom = (height as usize - 1 - y) * row_len;
            for offset in 0..row_len {
                bytes.swap(top + offset, bottom + offset);
            }
        }
    }
    if descriptor & 0x10 != 0 {
        for row in bytes.chunks_exact_mut(row_len) {
            let half = width as usize / 2;
            for x in 0..half {
                for channel in 0..4 {
                    let left = x * 4 + channel;
                    let right = (width as usize - 1 - x) * 4 + channel;
                    row.swap(left, right);
                }
            }
        }
    }
    for pixel in bytes.chunks_exact_mut(4) {
        pixel.swap(0, 2);
    }

    image::RgbaImage::from_raw(width, height, bytes).map(image::DynamicImage::ImageRgba8)
}

/// Normalised UV for a pixel sub-rect, with a half-texel inset on every
/// edge to prevent atlas bleeding (the GPU's bilinear sampler at the
/// exact boundary otherwise picks up neighbouring atlas pixels). Mirrors
/// the legacy `Pal3StartMenuScene::resolve_sprite`.
fn sub_rect_uv(
    page_w: i32,
    page_h: i32,
    upload_w: i32,
    upload_h: i32,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
) -> (f32, f32, f32, f32) {
    let pw = page_w.max(1) as f32;
    let ph = page_h.max(1) as f32;
    let inset_u = 0.5 / upload_w.max(1) as f32;
    let inset_v = 0.5 / upload_h.max(1) as f32;
    let u0 = x as f32 / pw + inset_u;
    let v0 = y as f32 / ph + inset_v;
    let u1 = (x + w) as f32 / pw - inset_u;
    let v1 = (y + h) as f32 / ph - inset_v;
    (u0, v0, u1, v1)
}

#[cfg(target_os = "ps2")]
fn downsample_ps2_ui(path: &str, pixels: &[u8], width: u32, height: u32) -> (Vec<u8>, u32, u32) {
    let path = path.to_ascii_lowercase();
    // Pages 9-11 contain the PAL3 title cover; the other eager atlas pages
    // stay small so the three readable pages fit alongside double buffering.
    let max_extent = if path.ends_with("/9.tga")
        || path.ends_with("/9.dds")
        || path.ends_with("/10.tga")
        || path.ends_with("/10.dds")
        || path.ends_with("/11.tga")
        || path.ends_with("/11.dds")
    {
        256
    } else if path.ends_with("/8.tga") || path.ends_with("/8.dds") || path.ends_with("/zzq.tga") {
        128
    } else {
        64
    };
    let (out_width, out_height) = downsample_extent(width, height, max_extent);
    if out_width == width && out_height == height {
        return (pixels.to_vec(), width, height);
    }
    (
        downsample_rgba_box(pixels, width, height, out_width, out_height),
        out_width,
        out_height,
    )
}

fn downsample_extent(width: u32, height: u32, max_extent: u32) -> (u32, u32) {
    let (mut out_width, mut out_height) = (width.max(1), height.max(1));
    while out_width > max_extent || out_height > max_extent {
        out_width = (out_width / 2).max(1);
        out_height = (out_height / 2).max(1);
    }
    (out_width, out_height)
}

fn downsample_rgba_box(
    pixels: &[u8],
    width: u32,
    height: u32,
    out_width: u32,
    out_height: u32,
) -> Vec<u8> {
    let mut output = Vec::with_capacity(out_width as usize * out_height as usize * 4);
    let sx = width as usize / out_width as usize;
    let sy = height as usize / out_height as usize;
    for y in 0..out_height as usize {
        for x in 0..out_width as usize {
            let mut red = 0u64;
            let mut green = 0u64;
            let mut blue = 0u64;
            let mut alpha = 0u64;
            for source_y in y * sy..(y + 1) * sy {
                for source_x in x * sx..(x + 1) * sx {
                    let offset = (source_y * width as usize + source_x) * 4;
                    let a = u64::from(pixels[offset + 3]);
                    red += u64::from(pixels[offset]) * a;
                    green += u64::from(pixels[offset + 1]) * a;
                    blue += u64::from(pixels[offset + 2]) * a;
                    alpha += a;
                }
            }
            if alpha == 0 {
                output.extend_from_slice(&[0, 0, 0, 0]);
            } else {
                output.extend_from_slice(&[
                    (red / alpha) as u8,
                    (green / alpha) as u8,
                    (blue / alpha) as u8,
                    (alpha / (sx * sy) as u64) as u8,
                ]);
            }
        }
    }
    output
}

#[cfg(test)]
mod tests {
    use super::{decode_uncompressed_rgba_tga, downsample_rgba_box, sub_rect_uv};

    #[test]
    fn uncompressed_tga_is_converted_in_place_to_top_down_rgba() {
        let mut tga = vec![0; 18];
        tga[2] = 2;
        tga[12..14].copy_from_slice(&2u16.to_le_bytes());
        tga[14..16].copy_from_slice(&2u16.to_le_bytes());
        tga[16] = 32;
        tga[17] = 8;
        tga.extend_from_slice(&[
            10, 20, 30, 255, // bottom-left, BGRA
            11, 21, 31, 255, // bottom-right
            12, 22, 32, 255, // top-left
            13, 23, 33, 255, // top-right
        ]);

        let rgba = decode_uncompressed_rgba_tga(tga)
            .expect("decode")
            .to_rgba8();
        assert_eq!(
            rgba.as_raw(),
            &[
                32, 22, 12, 255, 33, 23, 13, 255, 30, 20, 10, 255, 31, 21, 11, 255
            ]
        );
    }

    #[test]
    fn sub_rect_applies_half_texel_inset() {
        // 256x256 page, the top-left 64x64 tile.
        let (u0, v0, u1, v1) = sub_rect_uv(256, 256, 256, 256, 0, 0, 64, 64);
        let texel = 0.5 / 256.0;
        assert!((u0 - texel).abs() < 1e-6);
        assert!((v0 - texel).abs() < 1e-6);
        assert!((u1 - (64.0 / 256.0 - texel)).abs() < 1e-6);
        assert!((v1 - (64.0 / 256.0 - texel)).abs() < 1e-6);
    }

    #[test]
    fn sub_rect_offset_tile() {
        // A 32x16 tile at (64, 128) of a 128x256 page.
        let (u0, v0, u1, v1) = sub_rect_uv(128, 256, 128, 256, 64, 128, 32, 16);
        assert!((u0 - (64.0 / 128.0 + 0.5 / 128.0)).abs() < 1e-6);
        assert!((v0 - (128.0 / 256.0 + 0.5 / 256.0)).abs() < 1e-6);
        assert!((u1 - (96.0 / 128.0 - 0.5 / 128.0)).abs() < 1e-6);
        assert!((v1 - (144.0 / 256.0 - 0.5 / 256.0)).abs() < 1e-6);
    }

    #[test]
    fn degenerate_page_size_does_not_divide_by_zero() {
        let (u0, v0, u1, v1) = sub_rect_uv(0, 0, 0, 0, 0, 0, 0, 0);
        for c in [u0, v0, u1, v1] {
            assert!(c.is_finite());
        }
    }

    #[test]
    fn downsample_uses_uploaded_texel_for_inset() {
        let (u0, _, u1, _) = sub_rect_uv(1024, 1024, 256, 256, 256, 0, 256, 256);
        assert!((u0 - (0.25 + 0.5 / 256.0)).abs() < 1e-6);
        assert!((u1 - (0.5 - 0.5 / 256.0)).abs() < 1e-6);
    }

    #[test]
    fn box_downsample_preserves_transparent_border_color() {
        let pixels = [255, 0, 0, 255, 0, 255, 0, 0, 0, 0, 255, 0, 0, 0, 0, 0];
        assert_eq!(downsample_rgba_box(&pixels, 2, 2, 1, 1), [255, 0, 0, 63]);
    }
}
