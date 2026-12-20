use common::store_ext::StoreExt2;
use crosscom::ComRc;
use radiance::radiance::UiManager;
use radiance_scripting::{
    UiManagerImmediateExt, comdef::services::ISprite, services::sprite::SpriteUploader,
};

use crate::openpal3::asset_manager::AssetManager;

#[derive(Default)]
pub(super) struct ScreenFrame {
    uploader: Option<SpriteUploader>,
    sprite: Option<ComRc<ISprite>>,
    checked: bool,
}

impl ScreenFrame {
    pub(super) fn set_uploader(&mut self, uploader: SpriteUploader) {
        self.uploader = Some(uploader);
        self.sprite = None;
        self.checked = false;
    }

    pub(super) fn render(&mut self, ui: &UiManager, assets: &AssetManager, enabled: bool) {
        if !enabled {
            return;
        }
        if !self.checked
            && let Some(uploader) = &self.uploader
        {
            self.checked = true;
            self.sprite = load_frame(assets.vfs()).and_then(|image| {
                let (width, height) = image.dimensions();
                uploader.upload(image.into_raw(), width, height)
            });
        }
        let Some(sprite) = &self.sprite else { return };
        ui.with_ui_host(|host| {
            let (w, h) = (host.display_size_x() as f32, host.display_size_y() as f32);
            if w > 0. && h > 0. {
                host.image_rect(
                    sprite.com_id(),
                    0.,
                    0.,
                    w,
                    h,
                    sprite.u0(),
                    sprite.v0(),
                    sprite.u1(),
                    sprite.v1(),
                );
            }
        });
    }
}

fn load_frame(vfs: &mini_fs::MiniFs) -> Option<image::RgbaImage> {
    for path in [
        "/basedata/basedata/effectscn/frame.tga",
        "/basedata/basedata/effectscn/frame.dds",
    ] {
        match vfs.read_to_end(path) {
            Ok(bytes) => match image::load_from_memory(&bytes)
                .or_else(|_| image::load_from_memory_with_format(&bytes, image::ImageFormat::Tga))
            {
                Ok(image) => return Some(image.to_rgba8()),
                Err(error) => log::warn!("Cannot decode PAL3 screen frame {path}: {error}"),
            },
            Err(error) => log::debug!("PAL3 screen frame {path}: {error}"),
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH and PAL3A_ASSET_PATH"]
    fn shipped_screen_frame_is_present_only_in_pal3() {
        for (variable, present) in [("PAL3_ASSET_PATH", true), ("PAL3A_ASSET_PATH", false)] {
            let vfs = packfs::init_virtual_fs(std::env::var(variable).unwrap(), None);
            assert_eq!(load_frame(&vfs).is_some(), present);
        }
    }
}
