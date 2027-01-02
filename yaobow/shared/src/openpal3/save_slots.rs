use std::path::Path;

use crosscom::ComRc;
use fileformats::pal3::scene_names::SceneNames;
use radiance_scripting::{comdef::services::ISprite, services::sprite::SpriteUploader};

use super::{
    comdef::{IPal3SaveSlots, IPal3SaveSlotsImpl},
    states::persistent_state::PersistentState,
};

pub const SAVE_SLOT_COUNT: i32 = 36;
pub(crate) const PAL3A_COMPLETION_SLOT: i32 = 99;

pub(crate) fn is_completion_slot(app_name: &str, slot: i32) -> bool {
    app_name == crate::GameType::PAL3A.app_name() && slot == PAL3A_COMPLETION_SLOT
}

pub fn slot_count_for(app_name: &str) -> i32 {
    if app_name == crate::GameType::PAL3A.app_name() {
        PAL3A_COMPLETION_SLOT
    } else {
        SAVE_SLOT_COUNT
    }
}

fn selected_slot_in(directory: &Path, count: i32) -> i32 {
    crate::storage::read_to_string(directory.join("last-loaded-slot"))
        .ok()
        .and_then(|s| s.trim().parse::<i32>().ok())
        .unwrap_or(1)
        .clamp(1, count)
}

pub fn record_selected_slot(app_name: &str, slot: i32) -> std::io::Result<()> {
    record_selected_slot_in(
        app_name,
        &crate::ydirs::save_dir().join(app_name).join("Save"),
        slot,
    )
}

pub(super) fn record_selected_slot_in(
    app_name: &str,
    directory: &Path,
    slot: i32,
) -> std::io::Result<()> {
    if is_completion_slot(app_name, slot) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "completion save is not an ordinary save/load slot",
        ));
    }
    if !(1..=slot_count_for(app_name)).contains(&slot) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "invalid save slot",
        ));
    }
    crate::storage::create_dir_all(directory)?;
    let path = directory.join("last-loaded-slot");
    let temporary = directory.join(format!("last-loaded-slot.{}.tmp", crate::storage::process_id()));
    let result = crate::storage::write(&temporary, slot.to_string())
        .and_then(|_| crate::storage::rename(&temporary, &path));
    if result.is_err() {
        let _ = crate::storage::remove_file(temporary);
    }
    result
}

pub fn delete_slot(app_name: &str, slot: i32) -> std::io::Result<()> {
    if app_name != crate::GameType::PAL3A.app_name() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "deletion is only available for PAL3A",
        ));
    }
    delete_slot_in(&crate::ydirs::save_dir().join(app_name).join("Save"), slot)
}

fn delete_slot_in(directory: &Path, slot: i32) -> std::io::Result<()> {
    if !(1..PAL3A_COMPLETION_SLOT).contains(&slot) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "invalid or reserved save slot",
        ));
    }
    crate::storage::remove_file(directory.join(format!("{slot}.json")))
}

#[derive(Default)]
struct Slot {
    status: i32,
    scene: String,
    seconds: i32,
    money: i32,
    members: Vec<i32>,
    levels: [i32; 5],
    thumbnail: Option<ComRc<ISprite>>,
}

pub struct Pal3SaveSlots {
    slots: Vec<Slot>,
    selected: i32,
}

ComObject_Pal3SaveSlots!(super::Pal3SaveSlots);

impl Pal3SaveSlots {
    pub fn snapshot(app_name: &str) -> ComRc<IPal3SaveSlots> {
        Self::snapshot_with_thumbnails(app_name, None, None)
    }

    pub fn snapshot_with_thumbnails(
        app_name: &str,
        uploader: Option<&SpriteUploader>,
        scene_names: Option<&SceneNames>,
    ) -> ComRc<IPal3SaveSlots> {
        Self::snapshot_in_with_thumbnails(
            app_name,
            &crate::ydirs::save_dir().join(app_name).join("Save"),
            uploader,
            scene_names,
        )
    }

    #[cfg(test)]
    fn snapshot_in(app_name: &str, directory: &Path) -> ComRc<IPal3SaveSlots> {
        Self::snapshot_in_with_thumbnails(app_name, directory, None, None)
    }

    fn snapshot_in_with_thumbnails(
        app_name: &str,
        directory: &Path,
        uploader: Option<&SpriteUploader>,
        scene_names: Option<&SceneNames>,
    ) -> ComRc<IPal3SaveSlots> {
        let count = slot_count_for(app_name);
        let selected = selected_slot_in(directory, count);
        let slots = (1..=count)
            .map(|index| {
                let path = directory.join(format!("{index}.json"));
                match PersistentState::load_from_path(app_name, &path) {
                    Ok(state) => Slot {
                        status: 1,
                        scene: {
                            let scene = state.scene_name().unwrap();
                            let block = state.sub_scene_name().unwrap();
                            scene_names
                                .and_then(|names| names.lookup(&scene, &block))
                                .map(str::to_string)
                                .unwrap_or_else(|| format!("{scene} / {block}"))
                        },
                        seconds: state.play_seconds(),
                        money: state.money(),
                        members: state.party().members().collect(),
                        levels: std::array::from_fn(|role| {
                            state
                                .stats()
                                .character(role as i32)
                                .map_or(0, |c| c.level())
                        }),
                        thumbnail: uploader.and_then(|uploader| {
                            let rgba = decode_thumbnail(state.thumbnail()?)?;
                            uploader.upload(rgba.into_raw(), 160, 120)
                        }),
                    },
                    Err(_) => Slot {
                        status: if crate::storage::exists(&path) { 2 } else { 0 },
                        ..Slot::default()
                    },
                }
            })
            .collect();
        ComRc::from_object(Self { slots, selected })
    }

    fn slot(&self, slot: i32) -> Option<&Slot> {
        slot.checked_sub(1).and_then(|i| self.slots.get(i as usize))
    }
}

impl IPal3SaveSlotsImpl for Pal3SaveSlots {
    fn thumbnail(&self, slot: i32) -> Option<ComRc<ISprite>> {
        self.slot(slot).and_then(|s| s.thumbnail.clone())
    }
    fn slot_count(&self) -> i32 {
        self.slots.len() as i32
    }
    fn selected_slot(&self) -> i32 {
        self.selected
    }
    fn status(&self, slot: i32) -> i32 {
        self.slot(slot).map_or(0, |s| s.status)
    }
    fn scene(&self, slot: i32) -> &str {
        self.slot(slot).map_or("", |s| &s.scene)
    }
    fn play_seconds(&self, slot: i32) -> i32 {
        self.slot(slot).map_or(0, |s| s.seconds)
    }
    fn money(&self, slot: i32) -> i32 {
        self.slot(slot).map_or(0, |s| s.money)
    }
    fn member_role(&self, slot: i32, index: i32) -> i32 {
        self.slot(slot)
            .and_then(|s| s.members.get(index as usize))
            .copied()
            .unwrap_or(-1)
    }

    fn role_level(&self, slot: i32, role: i32) -> i32 {
        self.slot(slot)
            .and_then(|s| s.levels.get(role as usize))
            .copied()
            .unwrap_or(0)
    }
}

pub(crate) fn encode_thumbnail(frame: radiance::rendering::CapturedFrame) -> Option<Vec<u8>> {
    let image = image::RgbaImage::from_raw(frame.width, frame.height, frame.rgba)?;
    if frame.width == 0 || frame.height == 0 {
        return None;
    }
    let scale = (frame.width as f64 / 4.).min(frame.height as f64 / 3.);
    let width = (scale * 4.) as u32;
    let height = (scale * 3.) as u32;
    if width == 0 || height == 0 {
        return None;
    }
    let crop = image::imageops::crop_imm(
        &image,
        (frame.width - width) / 2,
        (frame.height - height) / 2,
        width,
        height,
    );
    let thumbnail = image::imageops::resize(
        &crop.to_image(),
        160,
        120,
        image::imageops::FilterType::Triangle,
    );
    let mut png = Vec::new();
    image::DynamicImage::ImageRgba8(thumbnail)
        .write_to(&mut png, image::ImageOutputFormat::Png)
        .ok()?;
    Some(png)
}

fn decode_thumbnail(png: &[u8]) -> Option<image::RgbaImage> {
    if png.len() > 256 * 1024 {
        return None;
    }
    let reader = image::io::Reader::with_format(std::io::Cursor::new(png), image::ImageFormat::Png);
    if reader.into_dimensions().ok()? != (160, 120) {
        return None;
    }
    Some(
        image::load_from_memory_with_format(png, image::ImageFormat::Png)
            .ok()?
            .to_rgba8(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pal3a_completion_slot_rejects_normal_save_operations_before_file_access() {
        let app = crate::GameType::PAL3A.app_name();
        let error = PersistentState::try_load(app, PAL3A_COMPLETION_SLOT)
            .err()
            .expect("reserved slot must not be loaded as a field save");
        assert!(error.to_string().contains("completion slot"));
        assert!(is_completion_slot(app, PAL3A_COMPLETION_SLOT));
        assert!(!is_completion_slot(app, PAL3A_COMPLETION_SLOT - 1));
        assert!(!is_completion_slot(
            crate::GameType::PAL3.app_name(),
            PAL3A_COMPLETION_SLOT
        ));
    }

    #[test]
    fn game_specific_slots_remember_loaded_selection_and_delete_only_normal_pal3a_slots() {
        let directory = std::env::temp_dir().join(format!(
            "pal3-browser-selection-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
        ));
        let pal3 = crate::GameType::PAL3.app_name();
        let pal3a = crate::GameType::PAL3A.app_name();
        assert_eq!(selected_slot_in(&directory, 36), 1);
        record_selected_slot_in(pal3a, &directory, 98).unwrap();
        let snapshot = Pal3SaveSlots::snapshot_in(pal3a, &directory);
        assert_eq!((snapshot.slot_count(), snapshot.selected_slot()), (99, 98));
        let snapshot = Pal3SaveSlots::snapshot_in(pal3, &directory);
        assert_eq!((snapshot.slot_count(), snapshot.selected_slot()), (36, 36));
        record_selected_slot_in(pal3, &directory, 35).unwrap();
        assert_eq!(
            selected_slot_in(&directory, 36),
            35,
            "repeated loads replace existing metadata"
        );
        assert!(record_selected_slot_in(pal3, &directory, 37).is_err());
        assert_eq!(selected_slot_in(&directory, 36), 35);
        for text in ["broken", "-1", "0"] {
            std::fs::write(directory.join("last-loaded-slot"), text).unwrap();
            assert_eq!(selected_slot_in(&directory, 36), 1);
        }
        for slot in [98, 99] {
            std::fs::write(directory.join(format!("{slot}.json")), "{}").unwrap();
        }
        for slot in [-1, 0, 99, 100] {
            assert!(delete_slot_in(&directory, slot).is_err());
        }
        delete_slot_in(&directory, 98).unwrap();
        assert!(!directory.join("98.json").exists());
        assert!(
            directory.join("99.json").exists(),
            "the reserved save is never removed"
        );
        assert!(
            delete_slot_in(&directory, 98).is_err(),
            "missing files are reported as failures"
        );
        std::fs::remove_file(directory.join("last-loaded-slot")).unwrap();
        std::fs::create_dir(directory.join("last-loaded-slot")).unwrap();
        assert!(record_selected_slot_in(pal3, &directory, 1).is_err());
        assert!(
            !directory
                .join(format!("last-loaded-slot.{}.tmp", std::process::id()))
                .exists()
        );
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn save_browser_reopens_on_the_last_successfully_saved_or_loaded_slot() {
        let root = std::env::temp_dir().join(format!(
            "pal3-browser-save-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
        ));
        let pal3 = crate::GameType::PAL3.app_name();
        let pal3a = crate::GameType::PAL3A.app_name();
        for (app, slot) in [(pal3, 12), (pal3a, 98)] {
            let directory = root.join(app).join("Save");
            let mut state = PersistentState::new(app.into());
            state.set_scene_name("test".into(), "1".into());
            assert_eq!(
                Pal3SaveSlots::snapshot_in(app, &directory).selected_slot(),
                1
            );
            state.try_save_in(&directory, slot).unwrap();
            let reopened = Pal3SaveSlots::snapshot_in(app, &directory);
            assert_eq!(reopened.selected_slot(), slot);
            assert_eq!(reopened.status(slot), 1);

            std::fs::create_dir(directory.join("2.json")).unwrap();
            assert!(state.try_save_in(&directory, 2).is_err());
            if app == pal3a {
                assert!(
                    state
                        .try_save_in(&directory, PAL3A_COMPLETION_SLOT)
                        .is_err()
                );
                assert!(record_selected_slot_in(app, &directory, PAL3A_COMPLETION_SLOT).is_err());
            }
            assert_eq!(
                Pal3SaveSlots::snapshot_in(app, &directory).selected_slot(),
                slot
            );

            state.try_save_in(&directory, 3).unwrap();
            assert_eq!(
                Pal3SaveSlots::snapshot_in(app, &directory).selected_slot(),
                3
            );
            PersistentState::load_from_path(app, &directory.join(format!("{slot}.json"))).unwrap();
            record_selected_slot_in(app, &directory, slot).unwrap();
            assert_eq!(
                Pal3SaveSlots::snapshot_in(app, &directory).selected_slot(),
                slot
            );
        }
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn thumbnails_crop_letterboxing_and_reject_invalid_or_oversized_images() {
        let mut frame = image::RgbaImage::from_pixel(800, 900, image::Rgba([0, 0, 0, 255]));
        for y in 150..750 {
            for x in 0..800 {
                frame.put_pixel(x, y, image::Rgba([40, 90, 160, 255]));
            }
        }
        let png = encode_thumbnail(radiance::rendering::CapturedFrame {
            width: 800,
            height: 900,
            rgba: frame.into_raw(),
        })
        .unwrap();
        let image = decode_thumbnail(&png).unwrap();
        assert_eq!(image.dimensions(), (160, 120));
        assert!(image.pixels().all(|p| p.0 == [40, 90, 160, 255]));
        assert!(decode_thumbnail(b"broken PNG").is_none());
        assert!(decode_thumbnail(&vec![0; 256 * 1024 + 1]).is_none());
        assert!(
            encode_thumbnail(radiance::rendering::CapturedFrame {
                width: 2,
                height: 2,
                rgba: vec![0; 3],
            })
            .is_none()
        );
        let mut wrong_size = Vec::new();
        image::DynamicImage::new_rgba8(1, 1)
            .write_to(&mut wrong_size, image::ImageOutputFormat::Png)
            .unwrap();
        assert!(decode_thumbnail(&wrong_size).is_none());
        let mut truncated = png;
        truncated.truncate(truncated.len() / 2);
        assert!(decode_thumbnail(&truncated).is_none());
    }

    #[test]
    fn save_snapshots_distinguish_empty_corrupt_and_complete_slots_and_refresh_after_overwrite() {
        let directory = std::env::temp_dir().join(format!(
            "pal3-save-browser-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
        ));
        std::fs::create_dir(&directory).unwrap();
        let path = directory.join("36.json");
        let mut state = PersistentState::new("ignored-save-app".into());
        state.set_scene_name("YZZ".into(), "AN".into());
        state.party_mut().set_in_team(1, true);
        state.add_money(321);
        state.advance_play_time(3661.0);
        let thumbnail = encode_thumbnail(radiance::rendering::CapturedFrame {
            width: 4,
            height: 3,
            rgba: vec![200; 4 * 3 * 4],
        })
        .unwrap();
        state.set_thumbnail(Some(thumbnail.clone()));
        state.save_to_path(&path).unwrap();
        std::fs::write(directory.join("1.json"), b"{broken").unwrap();
        std::fs::write(
            directory.join("2.json"),
            serde_json::to_string(&PersistentState::new("test".into())).unwrap(),
        )
        .unwrap();

        let snapshot = Pal3SaveSlots::snapshot_in("test", &directory);
        assert_eq!(snapshot.status(1), 2);
        assert_eq!(snapshot.status(2), 2);
        assert_eq!(snapshot.status(3), 0);
        assert_eq!(snapshot.status(36), 1);
        assert_eq!(snapshot.scene(36), "YZZ / AN");
        let names = SceneNames::parse("BEGIN,YZZ\ndefault $Town&\nan $Market&\nEND");
        let localized =
            Pal3SaveSlots::snapshot_in_with_thumbnails("test", &directory, None, Some(&names));
        assert_eq!(localized.scene(36), "Market");
        assert_eq!(localized.status(1), 2);
        assert_eq!(localized.scene(1), "");
        assert_eq!(
            PersistentState::load_from_path("test", &path)
                .unwrap()
                .scene_name()
                .as_deref(),
            Some("YZZ"),
            "display names must not replace saved scene identifiers"
        );
        assert_eq!(snapshot.play_seconds(36), 3661);
        assert_eq!(snapshot.member_role(36, 1), 1);
        assert_eq!(snapshot.member_role(36, -1), -1);
        assert_eq!(
            snapshot.role_level(36, 0),
            state.stats().character(0).unwrap().level()
        );
        assert_eq!(snapshot.money(36), 321);
        assert_eq!(
            PersistentState::load_from_path("test", &path)
                .unwrap()
                .thumbnail(),
            Some(thumbnail.as_slice())
        );
        assert!(
            PersistentState::load_from_path("test", &path)
                .unwrap()
                .thumbnail()
                .and_then(decode_thumbnail)
                .is_some()
        );

        state.add_money(10);
        state.set_thumbnail(None);
        state.save_to_path(&path).unwrap();
        assert_eq!(snapshot.money(36), 321);
        assert_eq!(
            Pal3SaveSlots::snapshot_in("test", &directory).money(36),
            331
        );
        let loaded = PersistentState::load_from_path("test", &path).unwrap();
        assert_eq!(loaded.app_name(), "test");
        assert_eq!(loaded.money(), 331);
        assert!(
            loaded.thumbnail().is_none(),
            "overwrites must remove stale images"
        );
        assert!(
            !std::fs::read_to_string(&path)
                .unwrap()
                .contains("thumbnail_png"),
            "legacy saves without the optional field must still load"
        );
        assert_eq!(loaded.party().members().collect::<Vec<_>>(), vec![0, 1]);
        assert!(PersistentState::load_from_path("test", &directory.join("1.json")).is_err());

        let blocked = directory.join("blocked.json");
        std::fs::create_dir(&blocked).unwrap();
        assert!(state.save_to_path(&blocked).is_err());
        assert!(blocked.is_dir());
        assert!(
            !blocked
                .with_extension(format!("json.{}.tmp", std::process::id()))
                .exists()
        );
        std::fs::remove_dir_all(&directory).unwrap();
    }
}
