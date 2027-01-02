//! PAL5 / PAL5Q OIRAMLOOK UI adapter on top of the shared `radiance::ui`
//! retained UI runtime: XML dialog/control parsing (`xml`), atlas cropping,
//! and the `UiCanvas` (`UiSurface`) bridge.

pub mod xml;

use std::collections::HashMap;

use common::store_ext::StoreExt2;
use crosscom::ComRc;
use fileformats::pal5::uvlist::UvListFile;
use mini_fs::MiniFs;
use radiance::comdef::IUiHost;
pub use radiance::ui::{
    CaptionStyle, ControlKind, ScrollTextMetrics, StateVisuals, ThumbVisual, UiEvent, UiNode,
    UiPointer, UiRect, UiSurface, UiTree, UiVisual,
};

use self::xml::Rect;

/// Loads an RGBA atlas image from the VFS by stem (trying `.dds`, then `.tga`).
pub fn read_atlas_image(vfs: &MiniFs, stem: &str) -> anyhow::Result<image::RgbaImage> {
    let (bytes, format) = match vfs.read_to_end(&format!("{stem}.dds")) {
        Ok(bytes) => (bytes, image::ImageFormat::Dds),
        Err(dds_error) => (
            vfs.read_to_end(&format!("{stem}.tga"))
                .map_err(|tga_error| {
                    anyhow::anyhow!("could not read DDS ({dds_error}) or TGA ({tga_error})")
                })?,
            image::ImageFormat::Tga,
        ),
    };
    Ok(image::load_from_memory_with_format(&bytes, format)?.to_rgba8())
}

/// Crops the first frame of a `uvlist` sprite entry into an RGBA image,
/// caching decoded atlas pages in `decoded`.
pub fn sprite_pixels(
    vfs: &MiniFs,
    uvlist: &UvListFile,
    id: u32,
    decoded: &mut HashMap<String, image::RgbaImage>,
) -> Option<image::RgbaImage> {
    let frame = uvlist.entries.get(&id)?.frames.first()?;
    let path = format!(
        "/Texture/{}",
        frame.atlas.replace('\\', "/").trim_start_matches('/')
    );
    let image = match decoded.entry(path) {
        std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
        std::collections::hash_map::Entry::Vacant(entry) => {
            let image = read_atlas_image(vfs, entry.key()).ok()?;
            entry.insert(image)
        }
    };
    let x = (frame.u0 * image.width() as f32).round() as u32;
    let y = (frame.v0 * image.height() as f32).round() as u32;
    let right = (frame.u1 * image.width() as f32).round() as u32;
    let bottom = (frame.v1 * image.height() as f32).round() as u32;
    (x < right && y < bottom && right <= image.width() && bottom <= image.height())
        .then(|| image::imageops::crop_imm(image, x, y, right - x, bottom - y).to_image())
}

/// Drawing and sound surface bridging PAL5's sprite/sound tables onto
/// `radiance::ui::UiSurface`.
pub struct UiCanvas<'a> {
    host: &'a ComRc<IUiHost>,
    draw_sprite_fn: &'a dyn Fn(u32, Rect),
    play_sound_fn: &'a dyn Fn(u32),
}

impl<'a> UiCanvas<'a> {
    pub fn new(
        host: &'a ComRc<IUiHost>,
        draw_sprite_fn: &'a dyn Fn(u32, Rect),
        play_sound_fn: &'a dyn Fn(u32),
    ) -> Self {
        Self {
            host,
            draw_sprite_fn,
            play_sound_fn,
        }
    }
}

impl UiSurface for UiCanvas<'_> {
    fn dpi_scale(&self) -> f32 {
        UiSurface::dpi_scale(self.host)
    }

    fn delta_time(&self) -> f32 {
        UiSurface::delta_time(self.host)
    }

    fn draw_sprite(&self, sprite: radiance::ui::UiSprite, rect: UiRect) {
        UiSurface::draw_sprite(self.host, sprite, rect);
    }

    fn draw_symbol(&self, id: u32, rect: UiRect) {
        (self.draw_sprite_fn)(id, rect);
    }

    fn draw_texture(&self, texture_id: i32, rect: UiRect) {
        UiSurface::draw_texture(self.host, texture_id, rect);
    }

    fn clip_rect(&self, rect: UiRect, body: &mut dyn FnMut()) {
        UiSurface::clip_rect(self.host, rect, body);
    }

    fn text_width(&self, size: f32, text: &str) -> f32 {
        UiSurface::text_width(self.host, size, text)
    }

    fn text_height(&self, size: f32, wrap_width: f32, text: &str) -> f32 {
        UiSurface::text_height(self.host, size, wrap_width, text)
    }

    fn draw_text(&self, x: f32, y: f32, size: f32, wrap_width: f32, color: [f32; 4], text: &str) {
        UiSurface::draw_text(self.host, x, y, size, wrap_width, color, text);
    }

    fn play_sound(&self, sound_id: u32) {
        if sound_id != 0 {
            (self.play_sound_fn)(sound_id);
        }
    }
}
