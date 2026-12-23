//! Shared OIRAMLOOK UI runtime for PAL5 / PAL5Q menus and in-game overlays:
//! XML dialog/control parsing (`xml`), reusable widgets (`widgets`), and the
//! retained hierarchical control tree (`tree`).

pub mod tree;
pub mod widgets;
pub mod xml;

use std::collections::HashMap;

use crosscom::ComRc;
use fileformats::pal5::uvlist::UvListFile;
use mini_fs::MiniFs;
use radiance::comdef::IUiHost;
use radiance::radiance::UiManager;
use common::store_ext::StoreExt2;

use self::widgets::{Pointer, draw_panel_text};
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

/// Drawing and sound surface passed to generic OIRAMLOOK widgets so they do
/// not depend on any specific director (start menu, pause menu, dialog, etc.).
pub struct UiCanvas<'a> {
    pub host: Option<&'a ComRc<IUiHost>>,
    pub manager: &'a UiManager,
    draw_sprite_fn: &'a dyn Fn(u32, Rect),
    play_sound_fn: &'a dyn Fn(u32),
}

impl<'a> UiCanvas<'a> {
    pub fn new(
        host: &'a ComRc<IUiHost>,
        manager: &'a UiManager,
        draw_sprite_fn: &'a dyn Fn(u32, Rect),
        play_sound_fn: &'a dyn Fn(u32),
    ) -> Self {
        Self {
            host: Some(host),
            manager,
            draw_sprite_fn,
            play_sound_fn,
        }
    }

    pub fn without_host(
        manager: &'a UiManager,
        draw_sprite_fn: &'a dyn Fn(u32, Rect),
        play_sound_fn: &'a dyn Fn(u32),
    ) -> Self {
        Self {
            host: None,
            manager,
            draw_sprite_fn,
            play_sound_fn,
        }
    }

    pub fn dpi_scale(&self) -> f32 {
        self.manager.dpi_scale()
    }

    pub fn delta_time(&self) -> f32 {
        self.manager.ui().io().delta_time
    }

    pub fn draw_sprite(&self, id: u32, rect: Rect) {
        (self.draw_sprite_fn)(id, rect);
    }

    pub fn play_sound(&self, id: u32) {
        if id != 0 {
            (self.play_sound_fn)(id);
        }
    }

    pub fn button<T: Copy + PartialEq>(
        &self,
        pointer: &mut Pointer<T>,
        rect: Rect,
        target: T,
        enabled: bool,
        sound: u32,
    ) -> bool {
        let hovered = pointer.button(rect, target, enabled, 0);
        if hovered && pointer.clicked && sound != 0 {
            self.play_sound(sound);
        }
        hovered
    }

    pub fn draw_text(
        &self,
        rect: Rect,
        text: &str,
        size: f32,
        centered: bool,
        scroll: f32,
        color: Option<[f32; 4]>,
    ) {
        draw_panel_text(self.manager, rect, text, size, centered, scroll, color);
    }
}
