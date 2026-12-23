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
use radiance::radiance::UiManager;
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
/// `radiance::ui::UiSurface` (backed by `IUiHost` when available, or
/// `UiManager` for director-owned overlays).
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

    pub fn draw_sprite(&self, id: u32, rect: Rect) {
        (self.draw_sprite_fn)(id, rect);
    }

    pub fn play_sound(&self, id: u32) {
        if id != 0 {
            (self.play_sound_fn)(id);
        }
    }
}

impl UiSurface for UiCanvas<'_> {
    fn dpi_scale(&self) -> f32 {
        self.host
            .map(|host| UiSurface::dpi_scale(host))
            .unwrap_or_else(|| self.manager.dpi_scale())
    }

    fn delta_time(&self) -> f32 {
        self.host
            .map(|host| UiSurface::delta_time(host))
            .unwrap_or_else(|| self.manager.ui().io().delta_time)
    }

    fn draw_sprite(&self, sprite: radiance::ui::UiSprite, rect: UiRect) {
        if let Some(host) = self.host {
            UiSurface::draw_sprite(host, sprite, rect);
        } else {
            self.manager
                .ui()
                .get_background_draw_list()
                .add_image(
                    imgui::TextureId::from(sprite.texture_id as usize),
                    [rect.x, rect.y],
                    [rect.x + rect.width, rect.y + rect.height],
                )
                .uv_min([sprite.uv[0], sprite.uv[1]])
                .uv_max([sprite.uv[2], sprite.uv[3]])
                .build();
        }
    }

    fn draw_symbol(&self, id: u32, rect: UiRect) {
        (self.draw_sprite_fn)(id, rect);
    }

    fn draw_texture(&self, texture_id: i32, rect: UiRect) {
        if let Some(host) = self.host {
            UiSurface::draw_texture(host, texture_id, rect);
        } else {
            self.manager
                .ui()
                .get_background_draw_list()
                .add_image(
                    imgui::TextureId::from(texture_id as usize),
                    [rect.x, rect.y],
                    [rect.x + rect.width, rect.y + rect.height],
                )
                .build();
        }
    }

    fn clip_rect(&self, rect: UiRect, body: &mut dyn FnMut()) {
        if let Some(host) = self.host {
            UiSurface::clip_rect(host, rect, body);
        } else {
            let draw_list = self.manager.ui().get_background_draw_list();
            draw_list.with_clip_rect(
                [rect.x, rect.y],
                [rect.x + rect.width, rect.y + rect.height],
                body,
            );
        }
    }

    fn text_width(&self, size: f32, text: &str) -> f32 {
        if let Some(host) = self.host {
            UiSurface::text_width(host, size, text)
        } else {
            let ui = self.manager.ui();
            let measured = ui.calc_text_size(text);
            let font_size = ui.current_font_size().max(1.0);
            measured[0] * (size / font_size)
        }
    }

    fn text_height(&self, size: f32, wrap_width: f32, text: &str) -> f32 {
        if let Some(host) = self.host {
            UiSurface::text_height(host, size, wrap_width, text)
        } else {
            let ui = self.manager.ui();
            let measured = if wrap_width > 0.0 {
                ui.calc_text_size_with_opts(text, false, wrap_width)
            } else {
                ui.calc_text_size(text)
            };
            let font_size = ui.current_font_size().max(1.0);
            measured[1] * (size / font_size)
        }
    }

    fn draw_text(&self, x: f32, y: f32, size: f32, wrap_width: f32, color: [f32; 4], text: &str) {
        if let Some(host) = self.host {
            UiSurface::draw_text(host, x, y, size, wrap_width, color, text);
        } else {
            self.manager
                .ui()
                .get_background_draw_list()
                .add_text([x, y], color, text);
        }
    }

    fn play_sound(&self, sound_id: u32) {
        if sound_id != 0 {
            (self.play_sound_fn)(sound_id);
        }
    }
}
