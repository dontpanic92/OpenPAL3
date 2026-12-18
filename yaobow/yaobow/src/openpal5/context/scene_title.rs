use std::{collections::HashMap, rc::Rc};

use common::store_ext::StoreExt2;
use fileformats::pal5::uvlist::UvListFile;
use mini_fs::MiniFs;
use radiance::imgui::additive::{OverlayBlend, OverlayImage, add_image};
use radiance::rendering::{ComponentFactory, Sprite};

use super::super::start_menu::{
    flash::{
        FRAME_INTERVAL_SEC, FlashTrack, flash_file_for_id, masked_alpha, parse_tracks, sample_track,
    },
    sprite_pixels,
};
use super::Pal5ScriptContext;

pub(super) struct SceneTitle {
    elapsed: f32,
    tracks: Vec<(f32, FlashTrack, Rc<Sprite>)>,
}

pub(super) type SceneTitleSprites = HashMap<(u32, Option<u32>), Rc<Sprite>>;

impl Pal5ScriptContext {
    pub fn map_create_name_se(&mut self, id: f64) {
        let id = id as u32;
        match SceneTitle::load(
            self.asset_loader.vfs(),
            &self.ui_atlas.uvlist,
            self.component_factory.as_ref(),
            id,
            &mut self.scene_title_sprites,
        ) {
            Ok(title) => self.scene_title = Some(title),
            Err(error) => log::warn!("PAL5: scene-name effect {id}: {error:#}"),
        }
    }

    pub(super) fn update_scene_title(&mut self, delta_sec: f32) {
        let Some(title) = self.scene_title.as_mut() else {
            return;
        };
        let ui = self.ui.ui();
        let [w, h] = ui.io().display_size;
        let layout = &self.dialog_layouts[super::ui::dialog_layout_index([w, h])];
        let scale = (w / layout.canvas[0]).min(h / layout.canvas[1]);
        let active = title.draw([w, h], scale);
        title.elapsed += delta_sec.max(0.0);
        if !active {
            self.scene_title = None;
        }
    }
}

impl SceneTitle {
    fn draw(&self, [w, h]: [f32; 2], scale: f32) -> bool {
        let mut active = false;
        for (delay, track, sprite) in &self.tracks {
            let frame = ((self.elapsed - delay) / FRAME_INTERVAL_SEC).round() + 1.0;
            if track.frames.last().is_none_or(|last| frame > last.frame) {
                continue;
            }
            active = true;
            if frame < 1.0 {
                continue;
            }
            let Some(frame) = sample_track(track, frame).filter(|frame| frame.alpha > 0.0) else {
                continue;
            };
            // D3D9 samples these authored rectangles on integer pixel centers.
            let x = |v| (w + 1.0) * 0.5 + v * scale;
            let y = |v| (h + 1.0) * 0.5 + v * scale;
            add_image(OverlayImage {
                texture: sprite.imgui_texture_id(),
                rect: [x(frame.x0), y(frame.y0), x(frame.x1), y(frame.y1)],
                uv: [0.0, 0.0, 1.0, 1.0],
                color: [1.0, 1.0, 1.0, frame.alpha],
                rotation: frame.rotation,
                blend: if track.cutout {
                    OverlayBlend::Cutout(42.0 / 255.0)
                } else if track.additive {
                    OverlayBlend::Additive
                } else {
                    OverlayBlend::Alpha
                },
            });
        }
        active
    }

    fn load(
        vfs: &MiniFs,
        uvlist: &UvListFile,
        factory: &dyn ComponentFactory,
        id: u32,
        sprites: &mut SceneTitleSprites,
    ) -> anyhow::Result<Self> {
        let table = vfs.read_to_end("/Config/SETable.tb")?;
        let ini = vfs.read_to_end("/Config/Data/flash.ini")?;
        let ini = String::from_utf8_lossy(&ini);
        let mut decoded = HashMap::new();
        let mut tracks = Vec::new();
        for (id, delay) in
            title_flashes(&table, id).ok_or_else(|| anyhow::anyhow!("no composite effect"))?
        {
            let Some(file) = flash_file_for_id(&ini, id) else {
                continue;
            };
            let bytes = vfs.read_to_end(format!("/flash/{file}"))?;
            for track in parse_tracks(&String::from_utf8_lossy(&bytes), id)?
                .into_iter()
                .rev()
            {
                let key = (track.sprite_id, track.mask_id);
                if let Some(sprite) = sprites.get(&key) {
                    tracks.push((delay, track, sprite.clone()));
                    continue;
                }
                let Some(mut image) = track
                    .sprite_id
                    .checked_sub(1)
                    .and_then(|id| sprite_pixels(vfs, uvlist, id, &mut decoded))
                else {
                    continue;
                };
                if let Some(mask) = track
                    .mask_id
                    .and_then(|id| id.checked_sub(1))
                    .and_then(|id| sprite_pixels(vfs, uvlist, id, &mut decoded))
                {
                    let mask = image::imageops::resize(
                        &mask,
                        image.width(),
                        image.height(),
                        image::imageops::FilterType::Triangle,
                    );
                    for (pixel, mask) in image.pixels_mut().zip(mask.pixels()) {
                        pixel[3] = masked_alpha(pixel[3], mask[3], 0);
                    }
                }
                let sprite = Rc::new(Sprite::load_from_image(image, factory));
                sprites.insert(key, sprite.clone());
                tracks.push((delay, track, sprite));
            }
        }
        anyhow::ensure!(!tracks.is_empty(), "no drawable flash tracks");
        Ok(Self {
            elapsed: 0.0,
            tracks,
        })
    }
}

fn title_flashes(table: &[u8], id: u32) -> Option<impl Iterator<Item = (u32, f32)> + '_> {
    fn word(bytes: &[u8], offset: usize) -> Option<u32> {
        Some(u32::from_le_bytes(
            bytes.get(offset..offset + 4)?.try_into().ok()?,
        ))
    }
    if !table.starts_with(b"SED\0") {
        return None;
    }
    // Like the sprite table, SETable stores script IDs as zero-based keys.
    let index = word(table, 12)? as usize;
    let key = id.checked_sub(1)?;
    let entry = table
        .get(index..table.len().checked_sub(4)?)?
        .chunks_exact(12)
        .find(|entry| word(entry, 0) == Some(key))?;
    let offset = word(entry, 4)? as usize;
    let len = word(entry, 8)? as usize;
    let record = table.get(offset..offset.checked_add(len)?)?;
    if word(record, 4)? != 7 {
        return None;
    }
    let count = word(record, 28)? as usize;
    let children = record.get(32..32usize.checked_add(count.checked_mul(24)?)?)?;
    Some(children.chunks_exact(24).filter_map(|child| {
        // Type 2 children reference flash.ini; the last field is delay in seconds.
        let id = word(child, 4)?;
        let delay = f32::from_bits(word(child, 20)?);
        (word(child, 0)? == 2 && delay.is_finite() && delay >= 0.0).then_some((id, delay))
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires PAL5_ASSET_PATH with the original PAL5 installation"]
    fn opening_name_effect_resolves_composite_and_animates_authored_sprites() {
        let path = std::env::var("PAL5_ASSET_PATH").unwrap();
        let vfs = packfs::init_virtual_fs(path, shared::GameType::PAL5.pkg_key());
        let table = vfs.read_to_end("/Config/SETable.tb").unwrap();
        let ini = vfs.read_to_end("/Config/Data/flash.ini").unwrap();
        let ini = String::from_utf8_lossy(&ini);
        let uvlist = UvListFile::read(&vfs.read_to_end("/Config/uvlist.tb").unwrap()).unwrap();
        let children: Vec<_> = title_flashes(&table, 1672).unwrap().collect();
        assert_eq!(children, [(17, 0.0), (16, 0.0), (100, 0.8)]);
        let mut pixels = HashMap::new();
        for (id, _) in children {
            let file = flash_file_for_id(&ini, id).unwrap();
            let bytes = vfs.read_to_end(format!("/flash/{file}")).unwrap();
            let tracks = parse_tracks(&String::from_utf8_lossy(&bytes), id).unwrap();
            assert!(!tracks.is_empty());
            for track in tracks {
                let sprite =
                    sprite_pixels(&vfs, &uvlist, track.sprite_id - 1, &mut pixels).unwrap();
                if let Some(mask) = track.mask_id {
                    assert!(sprite_pixels(&vfs, &uvlist, mask - 1, &mut pixels).is_some());
                }
                if id == 100 {
                    assert_eq!(sprite.dimensions(), (512, 128));
                    let start = sample_track(&track, 1.0).unwrap();
                    let settled = sample_track(&track, 60.0).unwrap();
                    assert!(start.y0 - settled.y0 > 100.0);
                    assert_eq!(settled.alpha, 1.0);
                    assert_eq!(sample_track(&track, 236.0).unwrap().alpha, 0.0);
                }
            }
        }
    }
}
