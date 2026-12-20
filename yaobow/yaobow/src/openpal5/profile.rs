use std::{collections::BTreeSet, fs, io::ErrorKind, path::Path};

use anyhow::{Context, Result, ensure};
use serde::Serialize;
use shared::GameType;

use super::context::Pal5ScriptContext;

const FIRST_CYCLE: u32 = 1;

#[cfg(all(test, windows))]
thread_local! {
    pub(super) static TEST_PROFILE_DIR: std::cell::RefCell<Option<std::path::PathBuf>> =
        const { std::cell::RefCell::new(None) };
}

fn profile_path(file: &str) -> std::path::PathBuf {
    #[cfg(all(test, windows))]
    if let Some(path) = TEST_PROFILE_DIR.with_borrow(|dir| dir.as_ref().map(|dir| dir.join(file))) {
        return path;
    }
    Pal5ScriptContext::save_slot_path(GameType::PAL5Q, 0).with_file_name(file)
}

fn read(path: &Path) -> Result<u32> {
    match fs::read(path) {
        Ok(bytes) => {
            let cycle = serde_json::from_slice(&bytes).context("invalid game cycle")?;
            ensure!(cycle >= FIRST_CYCLE, "game cycle must be positive");
            Ok(cycle)
        }
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(FIRST_CYCLE),
        Err(error) => Err(error.into()),
    }
}

fn write(path: &Path, value: &impl Serialize) -> Result<()> {
    let parent = path.parent().context("missing PAL5Q profile directory")?;
    fs::create_dir_all(parent)?;
    let staging = path.with_extension(format!("{}.tmp", std::process::id()));
    fs::write(&staging, serde_json::to_vec(value)?)?;
    fs::rename(staging, path)?;
    Ok(())
}

pub(super) fn game_cycle(game: GameType) -> u32 {
    if game != GameType::PAL5Q {
        return FIRST_CYCLE;
    }
    let path = profile_path("game_cycle.json");
    read(&path).unwrap_or_else(|error| {
        log::warn!(
            "PAL5Q: cannot read game cycle at {}: {error:#}",
            path.display()
        );
        FIRST_CYCLE
    })
}

fn read_soundtrack(path: &Path) -> Result<BTreeSet<u32>> {
    match fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).context("invalid soundtrack progress"),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(BTreeSet::new()),
        Err(error) => Err(error.into()),
    }
}

fn unlock_soundtrack_at(path: &Path, id: u32) -> Result<()> {
    if matches!(id, 151..=170 | 61..=71 | 113..=120 | 221..=224) {
        let mut tracks = read_soundtrack(path)?;
        if tracks.insert(id) {
            write(path, &tracks)?;
        }
    }
    Ok(())
}

pub(super) fn unlocked_soundtrack() -> BTreeSet<u32> {
    let path = profile_path("soundtrack.json");
    read_soundtrack(&path).unwrap_or_else(|error| {
        log::warn!(
            "PAL5Q: cannot read soundtrack at {}: {error:#}",
            path.display()
        );
        BTreeSet::new()
    })
}

pub(super) fn unlock_soundtrack(id: u32) {
    let path = profile_path("soundtrack.json");
    if let Err(error) = unlock_soundtrack_at(&path, id) {
        log::error!(
            "PAL5Q: cannot unlock track {id} at {}: {error:#}",
            path.display()
        );
    }
}

impl Pal5ScriptContext {
    pub(super) fn global_get_game_cycle(&mut self) -> f64 {
        f64::from(self.game_cycle)
    }

    pub(super) fn global_set_game_cycle(&mut self, value: f64) {
        if !(f64::from(FIRST_CYCLE)..=f64::from(u32::MAX)).contains(&value) || value.fract() != 0.0
        {
            log::warn!("PAL5Q: invalid game cycle {value}");
            return;
        }

        let cycle = value as u32;
        let path = profile_path("game_cycle.json");
        if let Err(error) = write(&path, &cycle) {
            log::error!(
                "PAL5Q: cannot write game cycle to {}: {error:#}",
                path.display()
            );
            return;
        }
        self.game_cycle = cycle;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn game_cycle_defaults_to_one_and_survives_profile_reopen() {
        let dir = std::env::temp_dir().join(format!("yaobow-pal5q-profile-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let path = dir.join("game_cycle.json");
        assert_eq!(read(&path).unwrap(), FIRST_CYCLE);
        write(&path, &2).unwrap();
        assert_eq!(read(&path).unwrap(), 2);
        write(&path, &3).unwrap();
        assert_eq!(read(&path).unwrap(), 3);
        fs::write(&path, b"0").unwrap();
        assert!(read(&path).is_err());
        fs::remove_file(path).unwrap();
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn soundtrack_persists_only_gallery_tracks_across_reopens() {
        let dir =
            std::env::temp_dir().join(format!("yaobow-pal5q-soundtrack-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let path = dir.join("soundtrack.json");
        assert!(read_soundtrack(&path).unwrap().is_empty());
        for id in [299, 150, 171, 72, 112, 121, 220, 225] {
            unlock_soundtrack_at(&path, id).unwrap();
        }
        assert!(!path.exists());
        for id in [151, 170, 61, 71, 113, 120, 221, 224, 151] {
            unlock_soundtrack_at(&path, id).unwrap();
        }
        assert_eq!(
            read_soundtrack(&path).unwrap(),
            BTreeSet::from([61, 71, 113, 120, 151, 170, 221, 224])
        );
        fs::remove_file(path).unwrap();
        fs::remove_dir(dir).unwrap();
    }
}
