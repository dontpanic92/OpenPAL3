use std::{collections::HashMap, rc::Rc};

use common::store_ext::StoreExt2;
use fileformats::pal5::uvlist::UvListFile;
use mini_fs::MiniFs;
use radiance::imgui::additive::{OverlayBlend, OverlayImage, add_image};
use radiance::rendering::{ComponentFactory, Sprite};

use super::super::flash::{
    FRAME_INTERVAL_SEC, FlashTrack, advance_dissolve_age, advance_dissolve_threshold,
    flash_file_for_id, masked_alpha, parse_tracks, sample_track,
};
use super::super::ui::sprite_pixels;
use super::Pal5ScriptContext;

pub(super) struct SceneTitle {
    elapsed: f32,
    tracks: Vec<SceneTitleTrack>,
}

struct SceneTitleTrack {
    delay: f32,
    track: FlashTrack,
    sprite: Rc<Sprite>,
    dissolve: Option<(u32, f32)>,
}

impl SceneTitleTrack {
    fn new(delay: f32, track: FlashTrack, sprite: Rc<Sprite>) -> Self {
        Self {
            delay,
            track,
            sprite,
            dissolve: None,
        }
    }
}

fn track_blend(track: &FlashTrack, dissolve: &mut Option<(u32, f32)>, dt: f32) -> OverlayBlend {
    if track.cutout {
        let threshold = match dissolve {
            Some((age_ms, threshold)) => {
                if *threshold > 0.0 && track.dissolve_rate > 0.0 {
                    advance_dissolve_age(age_ms, dt);
                    *threshold =
                        advance_dissolve_threshold(*threshold, *age_ms, track.dissolve_rate);
                }
                *threshold
            }
            state @ None => {
                *state = Some((0, 1.0));
                1.0
            }
        };
        OverlayBlend::Dissolve {
            threshold,
            mask: None,
        }
    } else if track.additive {
        OverlayBlend::Additive
    } else {
        OverlayBlend::Alpha
    }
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
        let active = title.draw([w, h], scale, delta_sec);
        title.elapsed += delta_sec.max(0.0);
        if !active {
            self.scene_title = None;
        }
    }
}

impl SceneTitle {
    fn draw(&mut self, [w, h]: [f32; 2], scale: f32, delta_sec: f32) -> bool {
        let mut active = false;
        for layer in &mut self.tracks {
            let age = self.elapsed - layer.delay;
            let frame = (age / FRAME_INTERVAL_SEC).round() + 1.0;
            if layer
                .track
                .frames
                .last()
                .is_none_or(|last| frame > last.frame)
            {
                continue;
            }
            active = true;
            if frame < 1.0 || (layer.track.cutout && age < 0.0) {
                continue;
            }
            let blend = track_blend(&layer.track, &mut layer.dissolve, delta_sec);
            let Some(frame) = sample_track(&layer.track, frame).filter(|frame| frame.alpha > 0.0)
            else {
                continue;
            };
            // D3D9 samples these authored rectangles on integer pixel centers.
            let x = |v| (w + 1.0) * 0.5 + v * scale;
            let y = |v| (h + 1.0) * 0.5 + v * scale;
            add_image(OverlayImage {
                texture: layer.sprite.imgui_texture_id(),
                rect: [x(frame.x0), y(frame.y0), x(frame.x1), y(frame.y1)],
                uv: [0.0, 0.0, 1.0, 1.0],
                color: [1.0, 1.0, 1.0, frame.alpha],
                rotation: frame.rotation,
                blend,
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
                    tracks.push(SceneTitleTrack::new(delay, track, sprite.clone()));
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
                tracks.push(SceneTitleTrack::new(delay, track, sprite));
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

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn mode_three_scene_title_reveals_low_alpha_pixels() {
            let tracks = parse_tracks(
                "title$1$3;512;128;0;1;100;0;100;100;(redOffset=30)\n128\n0\n512\n0",
                1,
            )
            .unwrap();
            let mut state = None;
            let mut threshold_at_next_update = |dt| match track_blend(&tracks[0], &mut state, dt) {
                OverlayBlend::Dissolve {
                    threshold,
                    mask: None,
                } => threshold,
                blend => panic!("expected unmasked dissolve, got {blend:?}"),
            };
            assert_eq!(threshold_at_next_update(0.05), 1.0);
            for _ in 0..7 {
                threshold_at_next_update(0.05);
            }
            assert!((threshold_at_next_update(0.05) - 0.97882354).abs() < 1e-6);
            for _ in 0..60 {
                threshold_at_next_update(0.05);
            }
            assert_eq!(threshold_at_next_update(0.05), 0.0);
        }
    }
    let record = fileformats::pal5::special_effect::indexed_record(table, id)?;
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
