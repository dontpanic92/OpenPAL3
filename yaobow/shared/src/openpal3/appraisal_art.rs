use common::store_ext::StoreExt2;
use crosscom::ComRc;
use radiance_scripting::{
    TextureResolver, comdef::services::ISprite, services::sprite::SpriteUploader,
};

use super::asset_manager::AssetManager;

const ROOT: &str = "/basedata/basedata/SubGame/Appraise/Do";
const FILES: [&str; 3] = ["TimeBarbk.tga", "TimeBarFo.tga", "ExhibitZoom.tga"];

pub(super) struct AppraisalArt {
    sprites: [Option<ComRc<ISprite>>; 3],
}

fn read_art(vfs: &mini_fs::MiniFs, name: &str) -> anyhow::Result<image::RgbaImage> {
    let bytes = vfs.read_to_end(&format!("{ROOT}/{name}"))?;
    Ok(image::load_from_memory_with_format(&bytes, image::ImageFormat::Tga)?.into_rgba8())
}

fn fill_fraction(seconds: u32) -> f32 {
    // The timer bar starts full at 01:00, then receives 10 * (seconds + 2)
    // with an upper bound of 620 (0x5259fb, 0x526868).
    if seconds >= 60 {
        1.
    } else {
        (seconds + 2) as f32 / 62.
    }
}

impl AppraisalArt {
    pub(super) fn load(assets: &AssetManager, uploader: &SpriteUploader) -> Self {
        Self {
            sprites: FILES.map(|name| {
                match read_art(assets.vfs(), name).and_then(|image| {
                    let (width, height) = image.dimensions();
                    uploader
                        .upload(image.into_raw(), width, height)
                        .ok_or_else(|| anyhow::anyhow!("sprite upload rejected"))
                }) {
                    Ok(sprite) => Some(sprite),
                    Err(error) => {
                        log::warn!("Cannot load PAL3 Appraisal art {name}: {error:#}");
                        None
                    }
                }
            }),
        }
    }

    pub(super) fn magnifier_texture(
        &self,
        textures: &mut dyn TextureResolver,
    ) -> Option<imgui::TextureId> {
        textures.resolve(i64::from(self.sprites[2].as_ref()?.com_id()))
    }

    pub(super) fn draw_timer(
        &self,
        ui: &imgui::Ui,
        textures: &mut dyn TextureResolver,
        seconds: u32,
    ) {
        let [Some(back), Some(fill), _] = &self.sprites else {
            return;
        };
        let (Some(back_id), Some(fill_id)) = (
            textures.resolve(i64::from(back.com_id())),
            textures.resolve(i64::from(fill.com_id())),
        ) else {
            return;
        };
        let [x, y] = ui.cursor_screen_pos();
        let width = ui.content_region_avail()[0];
        let height = width * (76. / 788.);
        let fraction = fill_fraction(seconds);
        imgui::Image::new(back_id, [width, height]).build(ui);
        ui.get_window_draw_list()
            .add_image(fill_id, [x, y], [x + width * fraction, y + height])
            .uv_max([fraction, 1.])
            .build();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appraisal_timer_art_uses_native_fill_steps() {
        assert_eq!(fill_fraction(60), 1.);
        assert_eq!(fill_fraction(59), 61. / 62.);
        assert_eq!(fill_fraction(0), 2. / 62.);
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH"]
    fn shipped_appraisal_timer_and_zoom_art_decode() {
        let vfs = packfs::init_virtual_fs(std::env::var("PAL3_ASSET_PATH").unwrap(), None);
        for name in FILES {
            let image = read_art(&vfs, name).unwrap();
            assert!(image.width() > 0 && image.height() > 0, "{name}");
            assert!(image.pixels().any(|pixel| pixel.0[3] != 0), "{name}");
        }
    }
}
