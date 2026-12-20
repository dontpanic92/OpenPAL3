use std::rc::Rc;

use common::store_ext::StoreExt2;
use crosscom::ComRc;
use imgui::Ui;
use radiance::radiance::UiManager;
use radiance_scripting::{
    UiManagerImmediateExt, comdef::services::ISprite, services::sprite::SpriteUploader,
};

use crate::{
    GameType,
    openpal3::{asset_manager::AssetManager, loaders::sce_loader::SceFile},
};

#[derive(Debug, Clone, PartialEq, Eq)]
struct Destination {
    id: i32,
    proc: u32,
    name: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum WorldMapChoice {
    Cancel,
    Destination(u32),
}

pub(super) struct WorldMapState {
    pub(super) sce: Rc<SceFile>,
    destinations: Vec<Destination>,
    pending: Option<WorldMapChoice>,
    uploader: Option<SpriteUploader>,
    artwork: Option<ComRc<ISprite>>,
    checked: bool,
}

impl WorldMapState {
    pub(super) fn new(sce: SceFile) -> Self {
        let mut destinations = Vec::new();
        for header in &sce.proc_headers {
            if !(100..=137).contains(&header.id) {
                continue;
            }
            if !sce
                .procs
                .get(&header.id)
                .is_some_and(|proc| !proc.inst.is_empty())
            {
                continue;
            }
            let name = header
                .name
                .strip_prefix("从大地图进入")
                .unwrap_or(&header.name);
            destinations.push(Destination {
                id: (header.id - 100) as i32,
                proc: header.id,
                name: name.to_string(),
            });
        }
        destinations.sort_by_key(|destination| destination.id);
        Self {
            sce: Rc::new(sce),
            destinations,
            pending: None,
            uploader: None,
            artwork: None,
            checked: false,
        }
    }

    pub(super) fn set_uploader(&mut self, uploader: SpriteUploader) {
        self.uploader = Some(uploader);
        self.artwork = None;
        self.checked = false;
    }

    pub(super) fn render_artwork(&mut self, ui: &UiManager, assets: &AssetManager) {
        if !self.checked
            && let Some(uploader) = &self.uploader
        {
            self.checked = true;
            self.artwork = load_artwork(assets.vfs(), assets.game()).and_then(|image| {
                let (width, height) = image.dimensions();
                uploader.upload(image.into_raw(), width, height)
            });
        }
        let Some(sprite) = &self.artwork else { return };
        ui.with_ui_host(|host| {
            let (w, h) = (host.display_size_x() as f32, host.display_size_y() as f32);
            if w <= 0. || h <= 0. {
                return;
            }
            let area = if w >= 760. { w - 360. } else { w };
            let scale = (area / sprite.width() as f32).min(h / sprite.height() as f32);
            let width = sprite.width() as f32 * scale;
            let height = sprite.height() as f32 * scale;
            let x = (area - width) * 0.5;
            let y = (h - height) * 0.5;
            host.image_rect(
                sprite.com_id(),
                x,
                y,
                x + width,
                y + height,
                sprite.u0(),
                sprite.v0(),
                sprite.u1(),
                sprite.v1(),
            );
        });
    }

    pub(super) fn choose(
        &mut self,
        selection: &str,
        enabled: impl Fn(i32) -> bool,
    ) -> Result<(), String> {
        if selection.eq_ignore_ascii_case("cancel") || selection.eq_ignore_ascii_case("exit") {
            self.pending = Some(WorldMapChoice::Cancel);
            return Ok(());
        }
        let destination = self.destinations.iter().find(|destination| {
            destination.name.eq_ignore_ascii_case(selection)
                || destination.id.to_string() == selection
                || destination.proc.to_string() == selection
        });
        let Some(destination) = destination else {
            return Err(format!("unknown PAL3 world-map destination {selection}"));
        };
        if !enabled(destination.id) {
            return Err(format!(
                "PAL3 world-map destination {selection} is not enabled"
            ));
        }
        self.pending = Some(WorldMapChoice::Destination(destination.proc));
        Ok(())
    }

    pub(super) fn advance(
        &mut self,
        ui: &Ui,
        enabled: impl Fn(i32) -> bool,
    ) -> Option<WorldMapChoice> {
        if let Some(choice) = self.pending.take() {
            return Some(choice);
        }
        let mut choice = None;
        let size = ui.io().display_size;
        let x = if size[0] >= 760. {
            size[0] - 370.
        } else {
            ((size[0] - 360.).max(0.)) * 0.5
        };
        ui.window("大地图")
            .position(
                [x, ((size[1] - 420.).max(0.)) * 0.5],
                imgui::Condition::Always,
            )
            .size([360., 420.], imgui::Condition::Always)
            .build(|| {
                let mut available = false;
                for destination in &self.destinations {
                    if enabled(destination.id) {
                        available = true;
                        if ui.button(format!(
                            "{}##world-map-{}",
                            destination.name, destination.id
                        )) {
                            choice = Some(WorldMapChoice::Destination(destination.proc));
                        }
                    }
                }
                if !available {
                    ui.text("暂无可用地点");
                }
                if ui.button("返回") {
                    choice = Some(WorldMapChoice::Cancel);
                }
            });
        choice
    }
}

fn load_image(vfs: &mini_fs::MiniFs, path: &str) -> anyhow::Result<image::RgbaImage> {
    let bytes = vfs.read_to_end(path)?;
    let image = image::load_from_memory(&bytes)
        .or_else(|_| image::load_from_memory_with_format(&bytes, image::ImageFormat::Tga))?;
    Ok(image.to_rgba8())
}

fn load_artwork(vfs: &mini_fs::MiniFs, game: GameType) -> Option<image::RgbaImage> {
    let result = match game {
        GameType::PAL3 => (|| -> anyhow::Result<image::RgbaImage> {
            let mut image = image::RgbaImage::new(1536, 1024);
            for index in 0..24 {
                let path = format!("/basedata/basedata/ui/bigmap/map/bigmap{index}.tga");
                let tile = load_image(vfs, &path)?;
                anyhow::ensure!(
                    tile.width() == 256 && tile.height() == 256,
                    "invalid world-map tile {index}"
                );
                image::imageops::replace(&mut image, &tile, (index % 6) * 256, (index / 6) * 256);
            }
            Ok(image)
        })(),
        GameType::PAL3A => load_image(vfs, "/basedata/basedata/ui/bigmap/map/dadituditu-d.tga")
            .or_else(|_| load_image(vfs, "/basedata/basedata/ui/bigmap/map/dadituditu-x.tga")),
        _ => return None,
    };
    match result {
        Ok(image) => Some(image),
        Err(error) => {
            log::warn!("Cannot load PAL3-family world-map artwork: {error:#}");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::openpal3::loaders::sce_loader::{SceProc, SceProcHeader};
    use std::collections::HashMap;

    fn file() -> SceFile {
        let headers = [
            (100, "从大地图进入唐家堡"),
            (101, "empty"),
            (102, "从大地图进入蜀山"),
        ];
        SceFile {
            proc_num: headers.len() as u16,
            proc_headers: headers
                .iter()
                .map(|(id, name)| SceProcHeader {
                    id: *id,
                    offset: 0,
                    name: (*name).into(),
                })
                .collect(),
            procs: HashMap::from(headers.map(|(id, name)| {
                (
                    id,
                    SceProc {
                        id,
                        name: name.into(),
                        local_vars: vec![],
                        inst: if id == 101 { vec![] } else { vec![1] },
                    },
                )
            })),
        }
    }

    #[test]
    fn world_map_filters_empty_native_procs_and_accepts_id_name_or_cancel() {
        let mut map = WorldMapState::new(file());
        assert_eq!(map.destinations.len(), 2);
        assert!(map.choose("101", |_| true).is_err());
        assert!(map.choose("2", |_| false).is_err());
        assert!(map.choose("蜀山", |id| id == 2).is_ok());
        assert_eq!(map.pending, Some(WorldMapChoice::Destination(102)));
        assert!(map.choose("100", |_| true).is_ok());
        assert_eq!(map.pending, Some(WorldMapChoice::Destination(100)));
        assert!(map.choose("cancel", |_| false).is_ok());
        assert_eq!(map.pending, Some(WorldMapChoice::Cancel));
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH and PAL3A_ASSET_PATH"]
    fn shipped_world_map_scripts_supply_native_destination_procedures() {
        use crate::openpal3::loaders::sce_loader::sce_load_from_file;
        for (variable, game, count, id, name, dimensions) in [
            (
                "PAL3_ASSET_PATH",
                GameType::PAL3,
                38,
                131,
                "唐家堡",
                (1536, 1024),
            ),
            (
                "PAL3A_ASSET_PATH",
                GameType::PAL3A,
                11,
                100,
                "唐家堡",
                (1024, 1024),
            ),
        ] {
            let vfs = packfs::init_virtual_fs(std::env::var(variable).unwrap(), None);
            let sce = sce_load_from_file(&vfs, "/basedata/basedata/ui/bigmap/bigmap.sce");
            let mut map = WorldMapState::new(sce);
            assert_eq!(map.destinations.len(), count);
            assert!(map.choose(name, |_| true).is_ok());
            assert_eq!(map.pending, Some(WorldMapChoice::Destination(id)));
            assert_eq!(load_artwork(&vfs, game).unwrap().dimensions(), dimensions);
        }
    }
}
