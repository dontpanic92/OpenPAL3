use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use serde::{Deserialize, Serialize};

use crate::scripting::lua50_32::LuaValue;

/// Total number of save slots matching SWDHC's `scroLoad` (`maxRange = 96` + 3 visible rows).
pub const SWD5_SAVE_SLOT_COUNT: usize = 99;

const SAVE_FORMAT_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "value")]
pub enum SavedLuaValue {
    Bool(bool),
    Number(f64),
    Str(String),
}

impl SavedLuaValue {
    pub fn from_lua(val: &LuaValue) -> Option<Self> {
        match val {
            LuaValue::Bool(b) => Some(Self::Bool(*b)),
            LuaValue::Number(n) if n.is_finite() => Some(Self::Number(*n)),
            LuaValue::Str(s) => Some(Self::Str(s.clone())),
            LuaValue::Nil | LuaValue::Number(_) | LuaValue::Other(_) => None,
        }
    }

    pub fn to_lua(&self) -> LuaValue {
        match self {
            Self::Bool(b) => LuaValue::Bool(*b),
            Self::Number(n) => LuaValue::Number(*n),
            Self::Str(s) => LuaValue::Str(s.clone()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Swd5SaveData {
    pub version: u32,
    pub map_id: i32,
    pub map_name: String,
    pub play_seconds: u32,
    pub main_role_id: i32,
    pub player_pos: [f32; 3],
    pub player_yaw: f32,
    pub follow_cam_yaw: f32,
    pub follow_cam_pitch: f32,
    pub follow_cam_dist: f32,
    pub camera_mode: i32,
    pub player_locked: bool,
    pub current_music_id: Option<i32>,
    pub gold: i32,
    pub fight_team: Vec<i32>,
    pub flags: Vec<i32>,
    pub role_locations: Vec<(i32, i32, [f32; 3])>,
    pub inventory: Vec<(i32, i32)>,
    pub role_weapons: Vec<(i32, i32)>,
    pub lua_globals: Vec<(String, SavedLuaValue)>,
}

impl Swd5SaveData {
    pub fn current_version() -> u32 {
        SAVE_FORMAT_VERSION
    }

    pub fn summary(&self, slot: usize) -> SaveSlotSummary {
        SaveSlotSummary {
            slot,
            map_id: self.map_id,
            map_name: self.map_name.clone(),
            play_seconds: self.play_seconds,
            fight_team: self.fight_team.clone(),
            gold: self.gold,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SaveSlotSummary {
    /// 1-based slot index (`1..=SWD5_SAVE_SLOT_COUNT`).
    pub slot: usize,
    pub map_id: i32,
    pub map_name: String,
    pub play_seconds: u32,
    pub fight_team: Vec<i32>,
    pub gold: i32,
}

impl SaveSlotSummary {
    pub fn formatted_play_time(&self) -> String {
        let h = self.play_seconds / 3600;
        let m = (self.play_seconds % 3600) / 60;
        let s = self.play_seconds % 60;
        format!("{h:02}:{m:02}:{s:02}")
    }
}

pub fn save_directory(app_name: &str) -> PathBuf {
    crate::ydirs::save_dir().join(app_name).join("Save")
}

pub fn slot_path_in(dir: &Path, slot: usize) -> anyhow::Result<PathBuf> {
    if slot == 0 || slot > SWD5_SAVE_SLOT_COUNT {
        bail!(
            "save slot {} out of range (1..={})",
            slot,
            SWD5_SAVE_SLOT_COUNT
        );
    }
    Ok(dir.join(format!("{slot}.json")))
}

pub fn write_slot(app_name: &str, slot: usize, data: &Swd5SaveData) -> anyhow::Result<PathBuf> {
    write_slot_in(&save_directory(app_name), slot, data)
}

pub fn write_slot_in(dir: &Path, slot: usize, data: &Swd5SaveData) -> anyhow::Result<PathBuf> {
    let path = slot_path_in(dir, slot)?;
    std::fs::create_dir_all(dir)
        .with_context(|| format!("creating save directory {}", dir.display()))?;
    let json = serde_json::to_string_pretty(data).context("serializing SWD5 save data")?;
    std::fs::write(&path, json).with_context(|| format!("writing save file {}", path.display()))?;
    Ok(path)
}

pub fn read_slot(app_name: &str, slot: usize) -> anyhow::Result<Swd5SaveData> {
    read_slot_in(&save_directory(app_name), slot)
}

pub fn read_slot_in(dir: &Path, slot: usize) -> anyhow::Result<Swd5SaveData> {
    let path = slot_path_in(dir, slot)?;
    let raw = std::fs::read_to_string(&path)
        .with_context(|| format!("reading save file {}", path.display()))?;
    let data: Swd5SaveData = serde_json::from_str(&raw)
        .with_context(|| format!("parsing save file {}", path.display()))?;
    if data.version != SAVE_FORMAT_VERSION {
        bail!(
            "unsupported SWD5 save version {} in {}",
            data.version,
            path.display()
        );
    }
    Ok(data)
}

pub fn list_slots(app_name: &str) -> Vec<Option<SaveSlotSummary>> {
    list_slots_in(&save_directory(app_name))
}

pub fn list_slots_in(dir: &Path) -> Vec<Option<SaveSlotSummary>> {
    (1..=SWD5_SAVE_SLOT_COUNT)
        .map(|slot| {
            let path = dir.join(format!("{slot}.json"));
            if !path.exists() {
                return None;
            }
            read_slot_in(dir, slot).ok().map(|data| data.summary(slot))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_save() -> Swd5SaveData {
        Swd5SaveData {
            version: Swd5SaveData::current_version(),
            map_id: 1,
            map_name: "子午谷".to_string(),
            play_seconds: 3725,
            main_role_id: 1,
            player_pos: [12.5, 0.0, -48.25],
            player_yaw: 135.0,
            follow_cam_yaw: 20.0,
            follow_cam_pitch: 22.0,
            follow_cam_dist: 45.0,
            camera_mode: 0,
            player_locked: false,
            current_music_id: Some(7),
            gold: 1250,
            fight_team: vec![1, 2, 3],
            flags: vec![1, 5, 42],
            role_locations: vec![(1, 1, [12.5, 0.0, -48.25]), (2, 1, [15.0, 0.0, -50.0])],
            inventory: vec![(101, 4), (205, 1)],
            role_weapons: vec![(1, 500)],
            lua_globals: vec![
                ("chapter".to_string(), SavedLuaValue::Number(1.0)),
                ("intro_done".to_string(), SavedLuaValue::Bool(true)),
                ("tag".to_string(), SavedLuaValue::Str("漢之雲".to_string())),
            ],
        }
    }

    #[test]
    fn round_trip_save_and_list_slots() {
        let dir = PathBuf::from("target").join(format!(
            "yaobow_swd5_save_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));

        let save = sample_save();
        write_slot_in(&dir, 3, &save).expect("write slot 3");
        let loaded = read_slot_in(&dir, 3).expect("read slot 3");
        assert_eq!(loaded, save);

        let slots = list_slots_in(&dir);
        assert_eq!(slots.len(), SWD5_SAVE_SLOT_COUNT);
        assert!(slots[0].is_none());
        let summary = slots[2].as_ref().expect("slot 3 summary");
        assert_eq!(summary.slot, 3);
        assert_eq!(summary.map_name, "子午谷");
        assert_eq!(summary.formatted_play_time(), "01:02:05");
        assert_eq!(summary.fight_team, vec![1, 2, 3]);

        assert!(slot_path_in(&dir, 0).is_err());
        assert!(slot_path_in(&dir, SWD5_SAVE_SLOT_COUNT + 1).is_err());
        assert!(write_slot_in(&dir, 0, &save).is_err());
        assert!(write_slot_in(&dir, SWD5_SAVE_SLOT_COUNT + 1, &save).is_err());
        assert!(read_slot_in(&dir, 0).is_err());
        assert!(read_slot_in(&dir, SWD5_SAVE_SLOT_COUNT + 1).is_err());
        assert!(read_slot_in(&dir, 1).is_err());

        write_slot_in(&dir, SWD5_SAVE_SLOT_COUNT, &save).expect("write last slot");
        let mut updated = save.clone();
        updated.gold = 3000;
        write_slot_in(&dir, SWD5_SAVE_SLOT_COUNT, &updated).expect("overwrite last slot");
        assert_eq!(read_slot_in(&dir, SWD5_SAVE_SLOT_COUNT).unwrap(), updated);
        std::fs::write(dir.join("1.json"), "invalid save").unwrap();
        updated.version += 1;
        write_slot_in(&dir, 2, &updated).expect("write unsupported version");
        assert!(read_slot_in(&dir, 1).is_err());
        assert!(read_slot_in(&dir, 2).is_err());
        let slots = list_slots_in(&dir);
        assert!(slots[0].is_none());
        assert!(slots[1].is_none());
        assert_eq!(slots[98].as_ref().unwrap().gold, 3000);

        std::fs::remove_dir_all(&dir).expect("clean save test directory");
    }

    #[test]
    fn saved_globals_preserve_supported_values_only() {
        for value in [
            SavedLuaValue::Bool(false),
            SavedLuaValue::Number(12.5),
            SavedLuaValue::Str("漢之雲".to_string()),
        ] {
            assert_eq!(SavedLuaValue::from_lua(&value.to_lua()), Some(value));
        }
        for value in [
            LuaValue::Nil,
            LuaValue::Number(f64::NAN),
            LuaValue::Number(f64::INFINITY),
            LuaValue::Other("table"),
        ] {
            assert_eq!(SavedLuaValue::from_lua(&value), None);
        }
    }
}
